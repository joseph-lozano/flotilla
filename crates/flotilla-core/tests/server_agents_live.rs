//! An agent on the server, for real: Claude Code runs here, and its tools run in a "VM" that's
//! a folder on this machine, behind a stand-in for boat's exec API. Needs the `claude` CLI and
//! a Claude sign-in (`CLAUDE_CODE_OAUTH_TOKEN`, as `claude setup-token` makes), so it's
//! ignored unless asked for:
//!
//!   cargo test -p flotilla-core --test server_agents_live -- --ignored --nocapture

use flotilla_core::boat::BoatClient;
use flotilla_core::server_agents::{self, ThreadVm};
use flotilla_core::server_agents::{EventsPage, PromptRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// boat's `POST /sandboxes/{id}/commands` and `GET /sandboxes/{id}/commands/{pid}`, running
/// each command with `home` as its `$HOME`.
fn fake_boat(home: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let done: Arc<Mutex<HashMap<i64, Value>>> = Arc::default();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let (home, done) = (home.clone(), done.clone());
            std::thread::spawn(move || {
                let mut w = stream.try_clone().unwrap();
                let mut r = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut parts = line.split_whitespace();
                    let (method, path) = (
                        parts.next().unwrap_or("").to_string(),
                        parts.next().unwrap_or("").to_string(),
                    );
                    let mut len = 0;
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        let h = h.trim_end();
                        if h.is_empty() {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0; len];
                    r.read_exact(&mut body).unwrap();
                    let answer = if method == "POST" && path.ends_with("/commands") {
                        let req: Value = serde_json::from_slice(&body).unwrap();
                        let out = Command::new("bash")
                            .arg("-c")
                            .arg(req["command"].as_str().unwrap())
                            .env("HOME", &home)
                            .current_dir(&home)
                            .output()
                            .unwrap();
                        let result = json!({
                            "exitCode": out.status.code(),
                            "stdout": String::from_utf8_lossy(&out.stdout),
                            "stderr": String::from_utf8_lossy(&out.stderr),
                            "timedOut": false,
                        });
                        if req["detached"].as_bool() == Some(true) {
                            let mut d = done.lock().unwrap();
                            let pid = d.len() as i64 + 100;
                            d.insert(pid, result);
                            json!({"processId": pid})
                        } else {
                            result
                        }
                    } else if method == "GET" && path.contains("/commands/") {
                        let pid: i64 = path
                            .rsplit('/')
                            .next()
                            .and_then(|p| p.split('?').next())
                            .and_then(|p| p.parse().ok())
                            .unwrap_or(0);
                        let mut r = done.lock().unwrap().get(&pid).cloned().unwrap_or(json!({}));
                        r["running"] = json!(false);
                        // Each read gives what's new: all of it the first time.
                        if path.contains("stdoutOffset=0") {
                            r
                        } else {
                            json!({"running": false, "exitCode": r["exitCode"], "stdout": "", "stderr": ""})
                        }
                    } else {
                        json!({"ok": true})
                    };
                    let body = answer.to_string();
                    let _ = write!(
                        w,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
        }
    });
    url
}

fn scratch() -> PathBuf {
    let p = std::env::temp_dir().join(format!("flotilla-live-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn wait(agents: &server_agents::ServerAgents, prompt_id: &str) -> String {
    let start = Instant::now();
    loop {
        let run = agents.prompt_status(prompt_id).unwrap();
        if run.done {
            return run.status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(240),
            "the turn didn't end"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn events(agents: &server_agents::ServerAgents, conv: &str) -> Vec<Value> {
    let EventsPage::Page { events, .. } = agents.events_page(conv, None, 500, None).unwrap() else {
        panic!("a page")
    };
    events.into_iter().map(|e| e.raw).collect()
}

fn tools_used(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| e.pointer("/data/tools").and_then(Value::as_array))
        .flatten()
        .filter_map(|t| t.pointer("/use/name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

#[test]
#[ignore = "runs Claude Code for real: needs the claude CLI and a sign-in"]
fn claude_on_the_server_works_in_the_vm() {
    let root = scratch();
    let home = root.join("vm-home");
    let repo = home.join("demo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();
    assert!(
        Command::new("git")
            .arg("init")
            .arg("-q")
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );

    let url = fake_boat(home.clone());
    let boat = BoatClient::with_base("test-key".into(), &url, &url).unwrap();
    let agents = server_agents::shared(&root.join("flotilla.db"), &boat);
    let vm = ThreadVm {
        thread_id: "t1".into(),
        sandbox_id: "bx_local".into(),
        repo: Some("demo".into()),
    };
    let model = std::env::var("FLOTILLA_LIVE_MODEL").unwrap_or_else(|_| "haiku".into());

    let first = agents
        .prompt(
            vm.clone(),
            &PromptRequest {
                provider: "claude-code",
                model: &model,
                reasoning_effort: None,
                fast: false,
                conversation_id: None,
                prompt: "Read notes.txt with vm_read, change beta to BETA in it with vm_edit, then run `cat notes.txt` with vm_bash and reply with what it printed.",
                attachments: &[],
            },
        )
        .unwrap();
    let status = wait(&agents, &first.prompt_id);
    let evs = events(&agents, &first.conversation_id);
    for e in &evs {
        println!("{}", serde_json::to_string(e).unwrap());
    }
    assert_eq!(status, "finished");
    assert_eq!(
        std::fs::read_to_string(repo.join("notes.txt")).unwrap(),
        "alpha\nBETA\ngamma\n"
    );
    let used = tools_used(&evs);
    for t in ["vm_read", "vm_edit", "vm_bash"] {
        assert!(used.iter().any(|u| u == t), "{t} wasn't used: {used:?}");
    }

    // The next turn resumes the same conversation.
    let second = agents
        .prompt(
            vm,
            &PromptRequest {
                provider: "claude-code",
                model: &model,
                reasoning_effort: None,
                fast: false,
                conversation_id: Some(&first.conversation_id),
                prompt: "Which word did you change, and to what? Answer in one line, without using tools.",
                attachments: &[],
            },
        )
        .unwrap();
    assert_eq!(second.conversation_id, first.conversation_id);
    assert_eq!(wait(&agents, &second.prompt_id), "finished");
    let evs = events(&agents, &first.conversation_id);
    let last: String = evs
        .iter()
        .filter(|e| e["taskId"] == second.prompt_id.as_str() && e["type"] == "response")
        .filter_map(|e| e.pointer("/data/content").and_then(Value::as_str))
        .collect();
    println!("second reply: {last}");
    assert!(last.contains("BETA"), "it didn't remember: {last}");
    let _ = std::fs::remove_dir_all(&root);
    let _ = Path::new("");
}

/// A "VM" with a repo, the stand-in boat, and the server's agents for it.
fn setup() -> (
    PathBuf,
    PathBuf,
    Arc<server_agents::ServerAgents>,
    ThreadVm,
    String,
) {
    let root = scratch();
    let home = root.join("vm-home");
    let repo = home.join("demo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();
    assert!(
        Command::new("git")
            .arg("init")
            .arg("-q")
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let url = fake_boat(home);
    let boat = BoatClient::with_base("test-key".into(), &url, &url).unwrap();
    let agents = server_agents::shared(&root.join("flotilla.db"), &boat);
    let vm = ThreadVm {
        thread_id: "t1".into(),
        sandbox_id: "bx_local".into(),
        repo: Some("demo".into()),
    };
    let model = std::env::var("FLOTILLA_LIVE_MODEL").unwrap_or_else(|_| "haiku".into());
    (root, repo, agents, vm, model)
}

fn ask<'a>(model: &'a str, conv: Option<&'a str>, prompt: &'a str) -> PromptRequest<'a> {
    PromptRequest {
        provider: "claude-code",
        model,
        reasoning_effort: None,
        fast: false,
        conversation_id: conv,
        prompt,
        attachments: &[],
    }
}

#[test]
#[ignore = "runs Claude Code for real: needs the claude CLI and a sign-in"]
fn a_subagent_uses_the_vm_tools_too() {
    let (root, _repo, agents, vm, model) = setup();
    let r = agents
        .prompt(
            vm,
            &ask(
                &model,
                None,
                "Use the Task tool to start one subagent (general-purpose) whose job is: run `wc -l notes.txt` with the vm_bash tool and report the number. Then reply with the number it reported.",
            ),
        )
        .unwrap();
    assert_eq!(wait(&agents, &r.prompt_id), "finished");
    let evs = events(&agents, &r.conversation_id);
    let used = tools_used(&evs);
    println!("tools used: {used:?}");
    // Claude Code calls its subagent tool `Agent` (`Task` in `--tools`).
    assert!(
        used.iter().any(|u| u == "Agent" || u == "Task"),
        "no subagent: {used:?}"
    );
    assert!(
        used.iter().any(|u| u == "vm_bash"),
        "the subagent didn't reach the VM: {used:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "runs Claude Code for real: needs the claude CLI and a sign-in"]
fn interrupt_then_carry_on() {
    let (root, _repo, agents, vm, model) = setup();
    let r = agents
        .prompt(
            vm.clone(),
            &ask(
                &model,
                None,
                "Run `sleep 60 && echo done` with vm_bash (timeout_seconds 120), then reply with what it printed.",
            ),
        )
        .unwrap();
    // Until its tool call is under way.
    let start = Instant::now();
    while !tools_used(&events(&agents, &r.conversation_id))
        .iter()
        .any(|u| u == "vm_bash")
    {
        assert!(start.elapsed() < Duration::from_secs(60), "no tool call");
        std::thread::sleep(Duration::from_millis(300));
    }
    agents.interrupt(&r.conversation_id).unwrap();
    assert_eq!(wait(&agents, &r.prompt_id), "interrupted");

    let next = agents
        .prompt(
            vm,
            &ask(
                &model,
                Some(&r.conversation_id),
                "Reply with just the word: ready",
            ),
        )
        .unwrap();
    assert_eq!(wait(&agents, &next.prompt_id), "finished");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "runs Claude Code for real: needs the claude CLI and a sign-in"]
fn a_steer_is_answered_in_the_same_turn() {
    let (root, _repo, agents, vm, model) = setup();
    let r = agents
        .prompt(
            vm,
            &ask(
                &model,
                None,
                "Run `sleep 8 && echo first` with vm_bash, then reply with what it printed.",
            ),
        )
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let steer = agents
        .steer(
            &r.conversation_id,
            "Also, after that, reply with the word: STEERED",
        )
        .unwrap();
    assert_eq!(steer.mode.as_deref(), Some("queued"));
    assert_eq!(wait(&agents, &r.prompt_id), "finished");
    let evs = events(&agents, &r.conversation_id);
    assert!(evs.iter().any(|e| e["type"] == "steer"));
    let said: String = evs
        .iter()
        .filter(|e| e["type"] == "response")
        .filter_map(|e| e.pointer("/data/content").and_then(Value::as_str))
        .collect();
    println!("said: {said}");
    assert!(
        said.contains("STEERED"),
        "the steer wasn't answered: {said}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
