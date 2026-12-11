use super::claude::{self, Turn};
use super::*;
use serde_json::json;

/// A folder of its own for a test, removed after it.
struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p =
            std::env::temp_dir().join(format!("flotilla-server-agents-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A stand-in for boat whose VMs run every command and print nothing.
fn vm_that_answers() -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(std::result::Result::ok) {
                std::thread::spawn(move || {
                    let mut w = stream.try_clone().unwrap();
                    let mut r = BufReader::new(stream);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let mut len = 0;
                        loop {
                            let mut h = String::new();
                            if r.read_line(&mut h).unwrap_or(0) == 0 {
                                return;
                            }
                            let h = h.trim_end().to_ascii_lowercase();
                            if h.is_empty() {
                                break;
                            }
                            if let Some(v) = h.strip_prefix("content-length:") {
                                len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut body = vec![0; len];
                        let _ = r.read_exact(&mut body);
                        let out = r#"{"exitCode":0,"stdout":"","stderr":""}"#;
                        let _ = write!(
                            w,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}",
                            out.len()
                        );
                    }
                });
            }
        });
        url
    })
    .clone()
}

fn agents(dir: &Path) -> Arc<ServerAgents> {
    let url = vm_that_answers();
    Arc::new(ServerAgents::new(
        &dir.join("flotilla.db"),
        BoatClient::with_base("test-key".into(), &url, &url).unwrap(),
    ))
}

#[test]
fn ids_say_where_a_conversation_lives() {
    assert!(owns("server-1234"));
    assert!(owns("server-1234.abcd"));
    assert!(!owns("6b6d0659-0cd7-4113-b4af-62a5a6db5805"));
}

#[test]
fn model_names_as_claude_code_takes_them() {
    assert_eq!(claude::model_arg("sonnet"), "sonnet");
    assert_eq!(claude::model_arg("opus-5-5"), "claude-opus-5-5");
    assert_eq!(claude::model_arg("claude-haiku-5-5"), "claude-haiku-5-5");
    assert_eq!(
        claude::model_arg("us.anthropic.claude-opus-5"),
        "us.anthropic.claude-opus-5"
    );
}

#[test]
fn a_prompt_with_an_image_and_a_file() {
    let line = claude::user_line(
        "look",
        &[
            Attachment {
                filename: "a.png".into(),
                mime_type: "image/png".into(),
                base64_data: "iVBORw0K".into(),
            },
            Attachment {
                filename: "notes.txt".into(),
                mime_type: "text/plain".into(),
                base64_data: "aGk=".into(),
            },
        ],
    );
    let v: Value = serde_json::from_str(&line).unwrap();
    let content = v.pointer("/message/content").unwrap().as_array().unwrap();
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["source"]["data"], "iVBORw0K");
    assert!(content[1]["text"].as_str().unwrap().contains("notes.txt"));
}

/// What Claude Code prints for a turn with one tool call, as `--output-format stream-json`.
fn turn_lines() -> Vec<Value> {
    vec![
        json!({"type": "system", "subtype": "init", "session_id": "sess-1", "tools": ["Task"]}),
        json!({"type": "assistant", "session_id": "sess-1", "message": {"id": "msg_1", "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": "Let me look."}]}}),
        json!({"type": "assistant", "session_id": "sess-1", "message": {"id": "msg_1", "model": "claude-opus-5-5",
            "content": [{"type": "tool_use", "id": "toolu_1", "name": "mcp__flotilla__vm_bash",
                "input": {"command": "ls"}}]}}),
        json!({"type": "user", "session_id": "sess-1", "message": {"content": [{"type": "tool_result",
            "tool_use_id": "toolu_1", "content": [{"type": "text", "text": "Cargo.toml\nsrc"}], "is_error": false}]}}),
        json!({"type": "assistant", "session_id": "sess-1", "message": {"id": "msg_2", "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": "Two entries."}]}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "session_id": "sess-1"}),
    ]
}

#[test]
fn a_turn_becomes_boat_shaped_events() {
    let mut turn = Turn::new("server-c", "server-c.p1");
    let mut events: HashMap<String, Value> = HashMap::new();
    let mut answered = None;
    let mut session = None;
    for (i, line) in turn_lines().iter().enumerate() {
        let out = turn.apply(line, 1_000 + i as i64);
        for e in out.events {
            events.insert(e["id"].as_str().unwrap().to_string(), e);
        }
        answered = answered.or(out.answered);
        session = session.or(out.session);
    }
    assert_eq!(session.as_deref(), Some("sess-1"));
    assert_eq!(answered, Some(true));
    let first = &events["msg_1"];
    assert_eq!(first["type"], "response");
    assert_eq!(first["taskId"], "server-c.p1");
    assert_eq!(first["data"]["content"], "Let me look.");
    let tool = &first["data"]["tools"][0];
    assert_eq!(tool["use"]["name"], "vm_bash");
    let inner: Value = serde_json::from_str(tool["result"]["content"].as_str().unwrap()).unwrap();
    assert_eq!(inner["type"], "bash_output");
    assert_eq!(inner["command"], "ls");
    assert_eq!(inner["content"], "Cargo.toml\nsrc");
    assert_eq!(events["msg_2"]["data"]["content"], "Two entries.");

    let mut raw: Vec<RawEvent> = events.into_values().map(RawEvent::from_value).collect();
    raw.sort_by_key(|e| e.timestamp);
    let messages = crate::normalize::normalize("t1", &raw, &[]);
    let tool = messages.iter().find(|m| m.kind == "tool").unwrap();
    assert_eq!(tool.tool_name.as_deref(), Some("vm_bash"));
    assert_eq!(tool.tool_summary.as_deref(), Some("ls"));
    assert!(!tool.pending);
    assert!(
        messages
            .iter()
            .any(|m| m.text.as_deref() == Some("Two entries."))
    );
}

#[test]
fn a_failed_turn_says_why() {
    let mut turn = Turn::new("server-c", "server-c.p1");
    let out = turn.apply(
        &json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
            "result": "Invalid API key · Please run /login"}),
        5,
    );
    assert_eq!(out.answered, Some(false));
    assert_eq!(out.events.len(), 1);
    assert!(
        out.events[0]["data"]["content"]
            .as_str()
            .unwrap()
            .contains("/login")
    );
}

#[test]
fn events_page_like_boat_and_survive_a_restart() {
    let dir = Tmp::new();
    let a = agents(dir.path());
    let vm = ThreadVm {
        thread_id: "t1".into(),
        sandbox_id: "bx_1".into(),
        repo: Some("flotilla".into()),
    };
    let conv = a.new_conv(vm, "claude-code", false).unwrap();
    let conv_id = {
        let mut c = conv.lock().unwrap();
        for i in 0..5 {
            let ts = c.stamp();
            let id = format!("e{i}");
            c.put(
                json!({"id": id, "type": "response", "timestamp": ts, "taskId": "p",
                "data": {"content": format!("reply {i}")}}),
            );
        }
        let mut e = c.event("e1").unwrap().clone();
        e["data"]["content"] = json!("reply 1, again");
        c.put(e);
        c.id.clone()
    };
    let EventsPage::Page {
        events,
        has_more,
        next_cursor,
        etag,
    } = a.events_page(&conv_id, None, 3, None).unwrap()
    else {
        panic!("a page")
    };
    assert_eq!(events.len(), 3);
    assert!(has_more);
    assert_eq!(events[1].data["content"], "reply 1, again");
    assert!(matches!(
        a.events_page(&conv_id, None, 3, etag.as_deref()).unwrap(),
        EventsPage::NotModified
    ));
    let EventsPage::Page {
        events, has_more, ..
    } = a
        .events_page(&conv_id, next_cursor.as_deref(), 3, None)
        .unwrap()
    else {
        panic!("a page")
    };
    assert_eq!(events.len(), 2);
    assert!(!has_more);

    let again = agents(dir.path());
    let EventsPage::Page { events, .. } = again.events_page(&conv_id, None, 10, None).unwrap()
    else {
        panic!("a page")
    };
    assert_eq!(events.len(), 5);
    assert_eq!(events[1].data["content"], "reply 1, again");
}

#[test]
fn a_turn_cut_off_by_a_restart_reads_back_interrupted() {
    let dir = Tmp::new();
    let a = agents(dir.path());
    let conv = a
        .new_conv(ThreadVm::default(), "claude-code", false)
        .unwrap();
    let (conv_id, prompt_id) = {
        let mut c = conv.lock().unwrap();
        let ts = c.stamp();
        let p = format!("{}.p1", c.id);
        c.put(
            json!({"id": p, "type": "prompt", "timestamp": ts, "taskId": p,
            "data": {"prompt": "hi", "status": "running"}}),
        );
        (c.id.clone(), p)
    };
    let again = agents(dir.path());
    let run = again.prompt_status(&prompt_id).unwrap();
    assert_eq!(run.status, "interrupted");
    assert!(run.done);
    assert_eq!(run.conversation_id.as_deref(), Some(conv_id.as_str()));
}

#[test]
fn no_running_turn_to_steer_or_unknown_conversation() {
    let dir = Tmp::new();
    let a = agents(dir.path());
    let conv = a
        .new_conv(ThreadVm::default(), "claude-code", false)
        .unwrap();
    let id = conv.lock().unwrap().id.clone();
    assert!(a.steer(&id, "and also").unwrap_err().is("no_running_turn"));
    assert!(
        a.events_page("server-nope", None, 10, None)
            .unwrap_err()
            .is("conversation_not_found")
    );
    assert!(
        a.events_page("server-../../etc", None, 10, None)
            .unwrap_err()
            .is("conversation_not_found")
    );
}

#[test]
fn only_the_agents_that_run_on_the_server_are_offered() {
    let catalog = json!({
        "claude-code": {"models": [{"id": "sonnet"}]},
        "codex": {"models": [{"id": "gpt-6.1-sol"}]},
        "opencode": {"models": [{"id": "claude-sonnet-5"}]},
    });
    let offered = offered(&catalog);
    assert_eq!(
        offered.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["claude-code"]
    );
}

#[test]
fn your_skills_go_in_claude_codes_folder_and_change_with_settings() {
    let dir = Tmp::new();
    let db = dir.path().join("flotilla.db");
    let store = crate::store::Store::open(&db).unwrap();
    let a = Arc::new(ServerAgents::new(&db, BoatClient::new("k".into()).unwrap()));
    let pack = |name: &str, body: &str| {
        let src = dir.path().join(format!("src-{name}"));
        std::fs::create_dir_all(src.join(name)).unwrap();
        std::fs::write(src.join(name).join("SKILL.md"), body).unwrap();
        let out = std::process::Command::new("tar")
            .args(["-czf", "-", "-C"])
            .arg(&src)
            .arg(name)
            .output()
            .unwrap();
        let blob = crate::blobs::Blobs::beside(&db).put(&out.stdout).unwrap();
        crate::skills::put(
            &store,
            crate::skills::UserSkill {
                name: name.into(),
                description: String::new(),
                blob: blob.id,
                size: out.stdout.len() as u64,
                folder: src,
                from: None,
                from_name: String::new(),
                added_ms: 0,
            },
        )
        .unwrap();
    };
    pack("deploy", "# Deploy");
    a.put_skills(&store).unwrap();
    let skills = a.claude_config_dir().join("skills");
    assert_eq!(
        std::fs::read_to_string(skills.join("deploy/SKILL.md")).unwrap(),
        "# Deploy"
    );
    std::fs::create_dir_all(skills.join("mine")).unwrap();
    crate::skills::remove(&store, "deploy").unwrap();
    pack("review", "# Review");
    a.put_skills(&store).unwrap();
    assert!(!skills.join("deploy").exists());
    assert!(skills.join("review/SKILL.md").exists());
    assert!(skills.join("mine").exists());
}

#[test]
fn only_the_repos_skills_commands_and_subagents_come_from_the_vm() {
    use base64::Engine as _;
    let b = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    let listing = [
        format!(".claude/skills/deploy/SKILL.md\t{}", b("# Deploy")),
        format!(".claude/commands/ping.md\t{}", b("ping")),
        format!(".claude/agents/reviewer.md\t{}", b("review")),
        format!(".claude/settings.json\t{}", b("{\"hooks\":{}}")),
        format!(".claude/skills/../../../../etc/x\t{}", b("no")),
        format!("/etc/passwd\t{}", b("no")),
        format!(".claude/skills/./x/SKILL.md\t{}", b("no")),
        "garbage without a tab".to_string(),
    ]
    .join("\n");
    let files = super::tools::parse_repo_claude_files(&listing);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            ".claude/skills/deploy/SKILL.md",
            ".claude/commands/ping.md",
            ".claude/agents/reviewer.md"
        ]
    );
    assert_eq!(files[0].1, b"# Deploy");
}

/// What an agent's turn may call, for a thread: its tools, and the requests they keep.
fn session(hand_offs: bool) -> mcp::Session {
    mcp::Session {
        vm: ThreadVm {
            thread_id: "t1".into(),
            sandbox_id: "bx_1".into(),
            repo: None,
        },
        turn: "server-c.p1".into(),
        hand_offs,
    }
}

/// A `tools/call` as Claude Code sends it, naming its tool call in `_meta`.
fn call(
    tools: &tools::Tools,
    session: &mcp::Session,
    name: &str,
    args: Value,
    use_id: &str,
) -> (String, bool) {
    let m = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
        "name": name, "arguments": args, "_meta": {"claudecode/toolUseId": use_id}}});
    let a = mcp::answer(&m, session, tools).unwrap();
    (
        a.pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .unwrap()
            .to_string(),
        a.pointer("/result/isError").and_then(Value::as_bool) == Some(true),
    )
}

fn with_tools() -> (Tmp, Arc<ServerAgents>, tools::Tools) {
    let dir = Tmp::new();
    let a = agents(dir.path());
    let t = tools::Tools::new(a.boat.clone(), a.db.clone(), a.requests.clone());
    (dir, a, t)
}

/// Each hand-off tool, and `ask`, keeps the request it makes (with an id of its own), for the
/// thread and the turn its token is for, with the call that made it, and answers at once with
/// what the `flotilla` command printed.
#[test]
fn hand_off_tools_make_requests() {
    use crate::orchestrate::Request;
    let (_dir, a, tools) = with_tools();
    let s = session(true);
    let (said, err) = call(
        &tools,
        &s,
        "delegate",
        json!({"task": "Add tests\n", "title": "Tests", "agent": "claude-code", "model": "opus"}),
        "toolu_1",
    );
    assert!(!err, "{said}");
    let (said_agent, _) = call(&tools, &s, "agent", json!({"task": "Review it"}), "toolu_2");
    let (said_message, _) = call(
        &tools,
        &s,
        "message",
        json!({"to": "c1", "text": "and the docs"}),
        "toolu_3",
    );
    let (said_cancel, _) = call(&tools, &s, "cancel", json!({"to": "c1"}), "toolu_4");
    let (said_ask, err) = call(
        &tools,
        &s,
        "ask",
        json!({"questions": [{"header": "Name", "question": "Which name?",
            "options": ["alpha  (recommended)", {"label": "beta", "description": "the\nsecond"}],
            "multiSelect": true}]}),
        "toolu_5",
    );
    assert!(!err, "{said_ask}");
    let made = a.take_requests();
    assert_eq!(made.len(), 5);
    assert!(a.take_requests().is_empty(), "taken once");
    for (r, call) in made
        .iter()
        .zip(["toolu_1", "toolu_2", "toolu_3", "toolu_4", "toolu_5"])
    {
        assert_eq!(
            (r.thread_id.as_str(), r.turn.as_str(), r.call.as_deref()),
            ("t1", "server-c.p1", Some(call))
        );
        assert!(uuid::Uuid::parse_str(r.request.id()).is_ok());
        assert!(r.at > 0);
    }
    let Request::Delegate {
        id,
        agent,
        model,
        title,
        task,
    } = &made[0].request
    else {
        panic!("{:?}", made[0])
    };
    assert_eq!(
        (
            agent.as_str(),
            model.as_str(),
            title.as_str(),
            task.as_str()
        ),
        ("claude-code", "opus", "Tests", "Add tests")
    );
    assert_eq!(said, crate::orchestrate::started_text("delegate", id));
    assert!(said.contains("new message starting with [flotilla]"));
    let Request::Agent {
        id, agent, task, ..
    } = &made[1].request
    else {
        panic!("{:?}", made[1])
    };
    assert_eq!((agent.as_str(), task.as_str()), ("", "Review it"));
    assert_eq!(said_agent, crate::orchestrate::started_text("agent", id));
    assert!(matches!(&made[2].request,
        Request::Message { to, text, .. } if to == "c1" && text == "and the docs"));
    assert!(said_message.starts_with("Sent to c1."));
    assert!(matches!(&made[3].request, Request::Cancel { to, .. } if to == "c1"));
    assert_eq!(said_cancel, "Stopping c1.");
    let Request::Ask { questions, .. } = &made[4].request else {
        panic!("{:?}", made[4])
    };
    assert_eq!(questions.len(), 1);
    let q = &questions[0];
    assert_eq!(
        (q.header.as_deref(), q.question.as_str(), q.multi),
        (Some("Name"), "Which name?", true)
    );
    assert_eq!(
        q.options
            .iter()
            .map(|o| (o.label.as_str(), o.description.as_deref()))
            .collect::<Vec<_>>(),
        [("alpha (recommended)", None), ("beta", Some("the second"))]
    );
    assert!(said_ask.contains("End your turn now"));
}

/// What a request can't be made with is said to the agent at once, and nothing is kept: no
/// task, an agent that can't run here, questions past the limits.
#[test]
fn a_request_that_doesnt_hold_is_refused_at_once() {
    let (_dir, a, tools) = with_tools();
    let s = session(true);
    for (name, args, why) in [
        ("delegate", json!({"task": "  "}), "task is required"),
        (
            "agent",
            json!({"task": "Review", "agent": "codex"}),
            "codex can't run on this server yet",
        ),
        ("message", json!({"to": "c1"}), "to and text are required"),
        ("cancel", json!({}), "to is required"),
        (
            "ask",
            json!({"questions": [{"question": "Only one?", "options": ["a"]}]}),
            "needs 2 to 4 options, not 1",
        ),
        ("ask", json!({}), "questions is required"),
    ] {
        let (said, err) = call(&tools, &s, name, args, "toolu_1");
        assert!(err && said.contains(why), "{name}: {said}");
    }
    assert!(a.take_requests().is_empty());
}

/// An agent another one started in the thread's VM does its task itself: it isn't given the
/// hand-off tools, `new_thread` or `ask`, and can't call them.
#[test]
fn an_agent_in_the_vm_has_no_hand_off_tools() {
    let (_dir, a, tools) = with_tools();
    let names = |hand_offs: bool| -> Vec<String> {
        let m = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        mcp::answer(&m, &session(hand_offs), &tools).unwrap()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    let all = names(true);
    for t in [
        "agent",
        "delegate",
        "new_thread",
        "message",
        "cancel",
        "ask",
        "vm_bash",
        "read_thread",
    ] {
        assert!(all.iter().any(|n| n == t), "{t}: {all:?}");
    }
    let side = names(false);
    assert!(side.iter().any(|n| n == "vm_bash"));
    for t in [
        "agent",
        "delegate",
        "new_thread",
        "message",
        "cancel",
        "ask",
    ] {
        assert!(!side.iter().any(|n| n == t), "{t}: {side:?}");
        let (said, err) = call(
            &tools,
            &session(false),
            t,
            json!({"task": "x", "prompt": "x"}),
            "toolu_1",
        );
        assert!(err && said.contains("no tool called"), "{said}");
    }
    assert!(a.take_requests().is_empty());
}

/// The server's database as `new_thread` reads it: the models, a default environment, project
/// acme/web, and thread t1 (the session's) in it on claude-code with opus-5-5, max effort, fast.
fn a_project_thread(a: &ServerAgents) -> crate::store::Store {
    let store = crate::store::Store::open(&a.db).unwrap();
    let catalog = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../m0-samples/provider-models.json"
    ))
    .unwrap();
    store.kv_set("catalog", &catalog).unwrap();
    store
        .replace_environments(&[
            crate::boat::Environment {
                id: "e1".into(),
                name: "base".into(),
                is_default: true,
            },
            crate::boat::Environment {
                id: "e2".into(),
                name: "acme-web".into(),
                is_default: false,
            },
        ])
        .unwrap();
    store
        .insert_project(
            &crate::store::Project {
                id: "p1".into(),
                owner: "acme".into(),
                repo: "web".into(),
                default_branch: "main".into(),
                environment_name: "acme-web".into(),
                created_at: "2026-12-01T00:00:00Z".into(),
                template_sandbox_id: None,
                template_sha: None,
                template_built_at: None,
                prev_template_sandbox_id: None,
                head_sha: None,
                head_etag: None,
                checked_at: None,
                machine_type: None,
            },
            &[],
        )
        .unwrap();
    store.insert_thread(&on_server("t1", Some("p1"))).unwrap();
    store
}

/// A thread on claude-code with opus-5-5, max effort and fast: in project `project` (with its
/// environment, acme-web), or a blank VM in environment base.
fn on_server(id: &str, project: Option<&str>) -> crate::store::Thread {
    let env = if project.is_some() {
        "acme-web"
    } else {
        "base"
    };
    crate::store::Thread {
        id: id.into(),
        environment_id: None,
        environment_name: Some(env.into()),
        title: "Docs".into(),
        sandbox_id: Some(format!("bx_{id}")),
        conversation_id: None,
        provider: "claude-code".into(),
        model: "opus-5-5".into(),
        effort: Some("max".into()),
        fast: true,
        state: crate::store::ThreadState::Idle,
        keep_running: false,
        archive_after: None,
        last_stopped_at: None,
        data_expired_at: None,
        created_at: "2026-12-01T00:00:00Z".into(),
        updated_at: "2026-12-01T00:00:00Z".into(),
        repo_project_id: project.map(str::to_string),
        branch: project.map(|_| "docs".to_string()),
        base_sha: None,
    }
}

/// [`session`] for thread `id`.
fn session_for(id: &str) -> mcp::Session {
    let mut s = session(true);
    s.vm.thread_id = id.into();
    s
}

/// The thread a `new_thread` call made its request for, and what it answered.
fn new_thread_of(
    tools: &tools::Tools,
    a: &ServerAgents,
    s: &mcp::Session,
    args: Value,
) -> (crate::lifecycle::NewThread, String) {
    let (said, err) = call(tools, s, "new_thread", args, "toolu_1");
    assert!(!err, "{said}");
    let made = a.take_requests();
    match &made[..] {
        [r] => match &r.request {
            crate::orchestrate::Request::NewThread { thread, .. } => ((**thread).clone(), said),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// `new_thread` starts a thread of its own, as New thread does: its request carries the whole
/// thread, on this thread's project, agent, model and effort unless it names others, with no
/// parent; and the thread it's written as is top-level, not a hand-off. It answers at once with
/// the thread's id and title.
#[test]
fn new_thread_starts_a_thread_with_no_parent() {
    use crate::orchestrate::{self as orch, Request};
    let (_dir, a, tools) = with_tools();
    let store = a_project_thread(&a);
    let s = session(true);
    let (said, err) = call(
        &tools,
        &s,
        "new_thread",
        json!({"prompt": "Write the setup docs\n"}),
        "toolu_1",
    );
    assert!(!err, "{said}");
    let made = a.take_requests();
    assert_eq!(made.len(), 1);
    assert_eq!(
        (
            made[0].thread_id.as_str(),
            made[0].turn.as_str(),
            made[0].call.as_deref()
        ),
        ("t1", "server-c.p1", Some("toolu_1"))
    );
    let Request::NewThread { id, thread } = &made[0].request else {
        panic!("{:?}", made[0])
    };
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert_eq!(thread.id.as_deref(), Some(id.as_str()));
    assert_eq!(thread.parent, None);
    assert_eq!(
        (
            thread.project_id.as_deref(),
            thread.environment.as_str(),
            thread.provider.as_str(),
            thread.model.as_str(),
            thread.effort.as_deref(),
            thread.fast,
        ),
        (
            Some("p1"),
            "acme-web",
            "claude-code",
            "opus-5-5",
            Some("max"),
            true
        )
    );
    assert_eq!(
        (thread.title.as_deref(), thread.machine_type.as_deref()),
        (None, None)
    );
    assert_eq!(thread.prompt, "Write the setup docs");
    assert!(
        said.starts_with(&format!(
            "Started thread {id} \"Write the setup docs\" (acme/web, claude-code opus-5-5)."
        )),
        "{said}"
    );
    assert!(said.contains("never reports back here"), "{said}");
    assert!(said.contains(&format!("read_thread {id}")), "{said}");

    let catalog = tools_catalog(&store);
    let (t, _) = crate::lifecycle::begin_thread(&store, &catalog, thread).unwrap();
    assert_eq!(t.id, *id);
    assert_eq!(t.repo_project_id.as_deref(), Some("p1"));
    assert!(t.branch.is_some(), "a branch of its own");
    assert_eq!(orch::parent(&store, id), None);
    assert!(!orch::parents(&store).contains_key(id));
    assert_eq!(orch::awaiting(&store, id), None);

    let (said, err) = call(
        &tools,
        &s,
        "new_thread",
        json!({"prompt": "Try a spike", "project": "none", "model": "claude-sonnet-5-5",
            "effort": "LOW", "machine_size": "Large", "title": "Spike"}),
        "toolu_2",
    );
    assert!(!err, "{said}");
    let made = a.take_requests();
    let Request::NewThread { thread, .. } = &made[0].request else {
        panic!("{:?}", made[0])
    };
    assert_eq!(
        (
            thread.project_id.as_deref(),
            thread.environment.as_str(),
            thread.model.as_str(),
            thread.effort.as_deref(),
            thread.fast,
            thread.machine_type.as_deref(),
            thread.title.as_deref(),
            thread.parent.as_deref(),
        ),
        (
            None,
            "base",
            "claude-sonnet-5-5",
            Some("low"),
            false,
            Some("large"),
            Some("Spike"),
            None
        )
    );
    assert!(said.contains("\"Spike\" (no project, a blank VM"), "{said}");
    let (said, err) = call(
        &tools,
        &s,
        "new_thread",
        json!({"prompt": "Go", "project": "acme/web"}),
        "toolu_3",
    );
    assert!(!err, "{said}");
    assert!(matches!(&a.take_requests()[0].request,
        Request::NewThread { thread, .. } if thread.project_id.as_deref() == Some("p1")));
}

fn tools_catalog(store: &crate::store::Store) -> crate::catalog::Catalog {
    let raw: Value = serde_json::from_str(&store.kv_get("catalog").unwrap().unwrap()).unwrap();
    crate::catalog::Catalog::from_value(&offered(&raw)).unwrap()
}

/// What `new_thread` takes when it isn't named, besides this thread's project and model: a
/// blank VM like this one's, the agent by any of its names, and of this thread's settings only
/// what its model still takes.
#[test]
fn new_thread_defaults_hold_now() {
    let (_dir, a, tools) = with_tools();
    let store = a_project_thread(&a);
    store.insert_thread(&on_server("blank", None)).unwrap();
    let (t, said) = new_thread_of(&tools, &a, &session_for("blank"), json!({"prompt": "Go"}));
    assert_eq!((t.project_id, t.environment.as_str()), (None, "base"));
    assert!(said.contains("no project, a blank VM"), "{said}");
    for name in ["claude", "Claude-Code"] {
        let (t, _) = new_thread_of(
            &tools,
            &a,
            &session(true),
            json!({"prompt": "Go", "agent": name}),
        );
        assert_eq!(
            (t.provider.as_str(), t.model.as_str()),
            ("claude-code", "opus-5-5")
        );
    }
    let mut plain = on_server("plain", Some("p1"));
    plain.model = "haiku".into();
    store.insert_thread(&plain).unwrap();
    let (t, _) = new_thread_of(&tools, &a, &session_for("plain"), json!({"prompt": "Go"}));
    assert_eq!((t.model.as_str(), t.effort, t.fast), ("haiku", None, false));
}

/// What `new_thread` can't start with is said to the agent at once, and nothing is kept.
#[test]
fn a_new_thread_that_doesnt_hold_is_refused_at_once() {
    let (_dir, a, tools) = with_tools();
    let store = a_project_thread(&a);
    let s = session(true);
    for (args, why) in [
        (json!({"prompt": "  "}), "prompt is required"),
        (
            json!({"prompt": "Go", "agent": "codex"}),
            "codex can't run on this server yet",
        ),
        (
            json!({"prompt": "Go", "model": "gpt-9"}),
            "No model \"gpt-9\" for claude-code: its models are claude-fable-5-1, ",
        ),
        (
            json!({"prompt": "Go", "project": "nope"}),
            "No project \"nope\": this server's are acme/web",
        ),
        (
            json!({"prompt": "Go", "machine_size": "huge"}),
            "No machine size \"huge\"",
        ),
        (
            json!({"prompt": "Go", "effort": "ludicrous"}),
            "opus-5-5 takes effort low, medium, high, xhigh, max",
        ),
        (
            json!({"prompt": "Go", "model": "haiku", "effort": "low"}),
            "haiku has no effort setting",
        ),
    ] {
        let (said, err) = call(&tools, &s, "new_thread", args.clone(), "toolu_1");
        assert!(err && said.contains(why), "{args}: {said}");
    }
    let mut retired = on_server("retired", Some("p1"));
    retired.model = "claude-opus-3".into();
    let removed = on_server("removed", Some("gone"));
    let mut lost = on_server("lost", None);
    lost.environment_name = Some("old-env".into());
    for (t, why) in [
        (
            retired,
            "Your model, claude-opus-3, isn't offered for claude-code any more: name one with model",
        ),
        (removed, "This thread's project was removed"),
        (
            lost,
            "There's no boat environment \"old-env\" on this server",
        ),
    ] {
        store.insert_thread(&t).unwrap();
        let (said, err) = call(
            &tools,
            &session_for(&t.id),
            "new_thread",
            json!({"prompt": "Go"}),
            "toolu_1",
        );
        assert!(err && said.contains(why), "{}: {said}", t.id);
    }
    for _ in 0..crate::orchestrate::MAX_PER_TURN {
        let _ = crate::orchestrate::this_turn(&store, "t1", &s.turn);
    }
    let (said, err) = call(&tools, &s, "new_thread", json!({"prompt": "Go"}), "toolu_1");
    assert!(
        err && said.starts_with("one turn can start at most"),
        "{said}"
    );
    assert!(a.take_requests().is_empty());
}

/// Each request made wakes whoever asked to know (the engine), with its thread.
#[test]
fn a_request_wakes_the_engine() {
    let (_dir, a, tools) = with_tools();
    let woken = Arc::new(Mutex::new(Vec::new()));
    let w = woken.clone();
    a.on_request(move |t| w.lock().unwrap().push(t.to_string()));
    call(
        &tools,
        &session(true),
        "cancel",
        json!({"to": "c1"}),
        "toolu_1",
    );
    assert_eq!(*woken.lock().unwrap(), ["t1"]);
}

/// A turn on the server with the stand-in for Claude Code tests run: it answers, and ends.
/// An agent started in the VM gets a conversation of its own, kept as one.
fn wait_done(a: &ServerAgents, prompt_id: &str) -> String {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let run = a.prompt_status(prompt_id).unwrap();
        if run.done || Instant::now() > until {
            return run.status;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn tests_run_a_stand_in_for_claude_code() {
    let dir = Tmp::new();
    let a = agents(dir.path());
    let vm = ThreadVm {
        thread_id: "t1".into(),
        sandbox_id: "bx_1".into(),
        repo: None,
    };
    let req = PromptRequest {
        provider: "claude-code",
        model: "haiku",
        reasoning_effort: None,
        fast: false,
        conversation_id: None,
        prompt: "Say \"hi\"",
        attachments: &[],
    };
    let main = a.prompt(vm.clone(), &req).unwrap();
    let side = a.prompt_side(vm, &req).unwrap();
    assert_ne!(main.conversation_id, side.conversation_id);
    for r in [&main, &side] {
        assert_eq!(wait_done(&a, &r.prompt_id), "finished");
        let EventsPage::Page { events, .. } =
            a.events_page(&r.conversation_id, None, 50, None).unwrap()
        else {
            panic!("a page")
        };
        assert!(
            events
                .iter()
                .any(|e| e.data["content"] == "Answered: Say \"hi\""),
            "{events:?}"
        );
    }
    let side_of = |id: &str| a.conv(id).unwrap().lock().unwrap().meta.side;
    assert!(!side_of(&main.conversation_id) && side_of(&side.conversation_id));
}

#[test]
fn a_skills_shell_commands_never_run_on_the_server() {
    let dir = Tmp::new();
    let config = dir.path().join("claude");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.json"), r#"{"model": "sonnet"}"#).unwrap();
    claude::ensure_settings(&config);
    let s: Value =
        serde_json::from_str(&std::fs::read_to_string(config.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(s["disableSkillShellExecution"], true);
    assert_eq!(s["model"], "sonnet", "what else was there stays");
}

#[test]
fn quiet_tool_calls_have_time_to_finish() {
    let c: Value =
        serde_json::from_str(&claude::mcp_config("http://127.0.0.1:1/mcp", "t")).unwrap();
    assert_eq!(c["mcpServers"]["flotilla"]["timeout"], 900_000);
}

/// A stand-in for boat with one VM, `bx_1`, up with the auto-stop `ttl` (`null`: none): it
/// runs every command, answers for the VM, and sets its auto-stop as asked. Any other VM is
/// gone. Each request is
/// logged: its method and path, and a PATCH's body.
fn boat_with_a_vm(ttl: Value) -> (String, Arc<Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let ttl = Arc::new(Mutex::new(ttl));
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(std::result::Result::ok) {
            let (seen, ttl) = (seen.clone(), ttl.clone());
            std::thread::spawn(move || {
                let mut w = stream.try_clone().unwrap();
                let mut r = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut len = 0;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 {
                            return;
                        }
                        let h = h.trim_end().to_ascii_lowercase();
                        if h.is_empty() {
                            break;
                        }
                        if let Some(v) = h.strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0; len];
                    let _ = r.read_exact(&mut body);
                    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                    let mut parts = line.split(' ');
                    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                    let mut status = "200 OK";
                    let out = if path == "/sandboxes/bx_1" {
                        let mut t = ttl.lock().unwrap();
                        if method == "PATCH" {
                            seen.lock().unwrap().push(format!("PATCH {path} {body}"));
                            *t = body["ttlSeconds"].clone();
                        } else {
                            seen.lock().unwrap().push(format!("{method} {path}"));
                        }
                        json!({"sandbox": {"id": "bx_1", "state": "idle", "ttlSeconds": *t}})
                    } else if !path.contains("/commands") {
                        seen.lock().unwrap().push(format!("{method} {path}"));
                        status = "404 Not Found";
                        json!({"ok": false, "status": 404, "code": "not_found", "message": "Sandbox not found"})
                    } else {
                        json!({"exitCode": 0, "stdout": "", "stderr": ""})
                    }
                    .to_string();
                    let _ = write!(
                        w,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}",
                        out.len()
                    );
                }
            });
        }
    });
    (url, log)
}

fn patches(log: &Mutex<Vec<String>>) -> Vec<String> {
    let log = log.lock().unwrap();
    log.iter()
        .filter(|l| l.starts_with("PATCH"))
        .cloned()
        .collect()
}

/// boat doesn't see a turn on the server, so it wouldn't keep the VM up for it: the turn
/// renews the VM's auto-stop as it starts and every so often until it ends, setting the one
/// the VM has again (so the deadline is that far from now), and stops once it's over.
#[test]
fn a_turn_keeps_its_vm_up_until_it_ends() {
    let dir = Tmp::new();
    let (url, log) = boat_with_a_vm(json!(600));
    let mut a = ServerAgents::new(
        &dir.path().join("flotilla.db"),
        BoatClient::with_base("test-key".into(), &url, &url).unwrap(),
    );
    a.renew_every = Duration::from_millis(100);
    let a = Arc::new(a);
    let vm = ThreadVm {
        thread_id: "t1".into(),
        sandbox_id: "bx_1".into(),
        repo: None,
    };
    let req = PromptRequest {
        provider: "claude-code",
        model: "haiku",
        reasoning_effort: None,
        fast: false,
        conversation_id: None,
        prompt: "Build it all [slow]",
        attachments: &[],
    };
    let turn = a.prompt(vm, &req).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while patches(&log).len() < 3 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let renewed = patches(&log);
    assert!(renewed.len() >= 3, "{:?}", log.lock().unwrap());
    assert!(
        renewed
            .iter()
            .all(|p| p == r#"PATCH /sandboxes/bx_1 {"ttlSeconds":600}"#),
        "{renewed:?}"
    );

    a.interrupt(&turn.conversation_id).unwrap();
    assert_eq!(wait_done(&a, &turn.prompt_id), "interrupted");
    std::thread::sleep(Duration::from_millis(700));
    let after = patches(&log).len();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        patches(&log).len(),
        after,
        "no renewals once the turn is over"
    );
}

/// A renewal keeps the auto-stop the VM has: none (Keep running) is left as it is.
#[test]
fn a_renewal_keeps_the_vms_own_auto_stop() {
    let (url, log) = boat_with_a_vm(Value::Null);
    let boat = BoatClient::with_base("test-key".into(), &url, &url).unwrap();
    assert!(auto_stop::renew(&boat, "bx_1", || true).unwrap().is_none());
    assert_eq!(*log.lock().unwrap(), ["GET /sandboxes/bx_1"]);

    let (url, log) = boat_with_a_vm(json!(7200));
    let boat = BoatClient::with_base("test-key".into(), &url, &url).unwrap();
    let sb = auto_stop::renew(&boat, "bx_1", || true).unwrap().unwrap();
    assert_eq!(sb.ttl_seconds, Some(7200));
    assert_eq!(
        patches(&log),
        [r#"PATCH /sandboxes/bx_1 {"ttlSeconds":7200}"#]
    );
}

/// A turn that ended between reading the auto-stop and setting it leaves it alone (its end
/// set it), and a VM that's gone has nothing to renew: neither is an error.
#[test]
fn nothing_to_renew_once_the_turn_is_over_or_the_vm_is_gone() {
    let (url, log) = boat_with_a_vm(json!(7200));
    let boat = BoatClient::with_base("test-key".into(), &url, &url).unwrap();
    assert!(auto_stop::renew(&boat, "bx_1", || false).unwrap().is_none());
    assert!(
        auto_stop::renew(&boat, "bx_gone", || true)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        *log.lock().unwrap(),
        ["GET /sandboxes/bx_1", "GET /sandboxes/bx_gone"]
    );
}

#[test]
fn a_turn_that_starts_while_setup_runs_is_told_how_to_wait_for_it() {
    let vm = ThreadVm {
        thread_id: "t1".into(),
        sandbox_id: "bx_1".into(),
        repo: Some("flotilla".into()),
    };
    let told = claude::system_prompt(&vm, true, true, "", "");
    assert!(told.contains(crate::thread_setup::AGENT_NOTE));
    let not = claude::system_prompt(&vm, true, false, "", "");
    assert!(!not.contains("Setup is still running"));
}

/// One VM in [`Stand`].
#[derive(Default)]
struct StandVm {
    /// boat's state: `idle`, `archiving` (stopping), `archived` (stopped).
    state: String,
    /// Each resume brings it up, and the next command finds it stopped again.
    dies_after_resume: bool,
    dying: bool,
}

/// A stand-in for boat whose VMs can stop. A command to a VM that isn't up is refused with
/// `409 machine_not_running`; a resume brings it up (after a moment, so calls that find it
/// stopped together overlap), and every request is logged: `EXEC <vm> <command>`,
/// `RESUME <vm> <body>`, `LIMITS`.
struct Stand {
    url: String,
    log: Arc<Mutex<Vec<String>>>,
    vms: Arc<Mutex<HashMap<String, StandVm>>>,
    /// What `GET /limits` says.
    limits: Arc<Mutex<Value>>,
    /// What a resume answers instead of starting the VM: status, code, message.
    refuse_resume: Arc<Mutex<Option<(u16, String, String)>>>,
}

impl Stand {
    fn new(vms: &[(&str, &str)]) -> Stand {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stand = Stand {
            url,
            log: Arc::default(),
            vms: Arc::new(Mutex::new(
                vms.iter()
                    .map(|(id, state)| {
                        (
                            id.to_string(),
                            StandVm {
                                state: state.to_string(),
                                ..Default::default()
                            },
                        )
                    })
                    .collect(),
            )),
            limits: Arc::new(Mutex::new(
                json!({"canStart": true, "starts": {"unlimited": true}}),
            )),
            refuse_resume: Arc::default(),
        };
        let (log, vms, limits, refuse) = (
            stand.log.clone(),
            stand.vms.clone(),
            stand.limits.clone(),
            stand.refuse_resume.clone(),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(std::result::Result::ok) {
                let (log, vms, limits, refuse) =
                    (log.clone(), vms.clone(), limits.clone(), refuse.clone());
                std::thread::spawn(move || {
                    let mut w = stream.try_clone().unwrap();
                    let mut r = BufReader::new(stream);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let mut len = 0;
                        loop {
                            let mut h = String::new();
                            if r.read_line(&mut h).unwrap_or(0) == 0 {
                                return;
                            }
                            let h = h.trim_end().to_ascii_lowercase();
                            if h.is_empty() {
                                break;
                            }
                            if let Some(v) = h.strip_prefix("content-length:") {
                                len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut body = vec![0; len];
                        let _ = r.read_exact(&mut body);
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let mut parts = line.split(' ');
                        let (method, path) =
                            (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                        let path = path.split('?').next().unwrap_or("");
                        let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
                        let mut status = 200;
                        let mut out = json!({});
                        match (method, segs.as_slice()) {
                            ("GET", ["limits"]) => {
                                log.lock().unwrap().push("LIMITS".into());
                                out = limits.lock().unwrap().clone();
                            }
                            (m, ["sandboxes", id, rest @ ..]) => {
                                let mut all = vms.lock().unwrap();
                                let Some(vm) = all.get_mut(*id) else {
                                    status = 404;
                                    out = json!({"ok": false, "status": 404, "code": "not_found", "message": "Sandbox not found"});
                                    write_answer(&mut w, status, &out);
                                    continue;
                                };
                                let up = vm.state == "idle";
                                match (m, rest) {
                                    ("GET" | "PATCH", []) => {
                                        let shown = vm.state.clone();
                                        if shown == "archiving" {
                                            vm.state = "archived".into();
                                        }
                                        out = json!({"sandbox": {"id": id, "state": shown, "ttlSeconds": 600}});
                                    }
                                    ("POST", ["resume"]) => {
                                        log.lock().unwrap().push(format!("RESUME {id} {body}"));
                                        if let Some((s, code, message)) =
                                            refuse.lock().unwrap().clone()
                                        {
                                            status = s;
                                            out = json!({"ok": false, "status": s, "code": code, "message": message});
                                        } else {
                                            std::thread::sleep(Duration::from_millis(150));
                                            vm.state = "idle".into();
                                            vm.dying = vm.dies_after_resume;
                                        }
                                    }
                                    ("POST", ["commands"]) => {
                                        let command = body["command"].as_str().unwrap_or("");
                                        log.lock().unwrap().push(format!("EXEC {id} {command}"));
                                        if vm.dying {
                                            vm.dying = false;
                                            vm.state = "archived".into();
                                        }
                                        if !up || vm.state != "idle" {
                                            status = 409;
                                            out = json!({"ok": false, "status": 409, "code": "machine_not_running", "message": "The machine isn't running"});
                                        } else if body["detached"] == true {
                                            out = json!({"processId": 42});
                                        } else {
                                            out = json!({"exitCode": 0, "stdout": "done", "stderr": ""});
                                        }
                                    }
                                    ("GET", ["commands", _]) => {
                                        out = json!({"running": false, "exitCode": 0, "stdout": "ok", "stderr": ""});
                                    }
                                    _ => {
                                        status = 404;
                                        out = json!({"ok": false, "status": 404, "code": "not_found", "message": "No such route"});
                                    }
                                }
                            }
                            _ => {
                                status = 404;
                                out = json!({"ok": false, "status": 404, "code": "not_found", "message": "No such route"});
                            }
                        }
                        write_answer(&mut w, status, &out);
                    }
                });
            }
        });
        fn write_answer(w: &mut std::net::TcpStream, status: u16, out: &Value) {
            let out = out.to_string();
            let _ = write!(
                w,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}",
                out.len()
            );
        }
        stand
    }

    fn boat(&self) -> BoatClient {
        BoatClient::with_base("test-key".into(), &self.url, &self.url).unwrap()
    }

    /// Stop `vm` as boat does when it fails or recovers a machine.
    fn stop(&self, vm: &str, state: &str) {
        self.vms.lock().unwrap().get_mut(vm).unwrap().state = state.into();
    }

    fn state(&self, vm: &str) -> String {
        self.vms.lock().unwrap()[vm].state.clone()
    }

    fn count(&self, what: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with(what))
            .count()
    }
}

/// The thread's row as the engine keeps it, with its VM `sandbox`.
fn a_thread(id: &str, sandbox: &str, state: crate::store::ThreadState) -> crate::store::Thread {
    crate::store::Thread {
        id: id.into(),
        environment_id: None,
        environment_name: None,
        title: id.into(),
        sandbox_id: Some(sandbox.into()),
        conversation_id: None,
        provider: "claude-code".into(),
        model: "sonnet".into(),
        effort: None,
        fast: false,
        state,
        keep_running: false,
        archive_after: None,
        last_stopped_at: None,
        data_expired_at: None,
        created_at: crate::util::now_iso(),
        updated_at: crate::util::now_iso(),
        repo_project_id: None,
        branch: None,
        base_sha: None,
    }
}

/// The agents and tools for a database in `dir` with `stand` as boat, and the database.
fn tools_on(dir: &Tmp, stand: &Stand) -> (Arc<ServerAgents>, tools::Tools, crate::store::Store) {
    let db = dir.path().join("flotilla.db");
    let a = Arc::new(ServerAgents::new(&db, stand.boat()));
    let t = tools::Tools::new(a.boat.clone(), a.db.clone(), a.requests.clone());
    (a, t, crate::store::Store::open(&db).unwrap())
}

fn session_on(thread: &str, sandbox: &str, turn: &str, hand_offs: bool) -> mcp::Session {
    mcp::Session {
        vm: ThreadVm {
            thread_id: thread.into(),
            sandbox_id: sandbox.into(),
            repo: None,
        },
        turn: turn.into(),
        hand_offs,
    }
}

fn a_call(tools: &tools::Tools, s: &mcp::Session) -> (String, bool) {
    call(tools, s, "vm_bash", json!({"command": "ls"}), "toolu_1")
}

use crate::store::ThreadState;

/// A VM that stopped under a tool call is woken once and the call goes on: every tool that
/// runs in the VM, the background `vm_bash` too, answers as it would have, and its result
/// says the VM restarted. The wake is the app's own: boat resumed it with the idle auto-stop,
/// and the thread's row is no longer stopped.
#[test]
fn a_stopped_vm_is_woken_and_the_call_retried() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "archived")]);
    let (_a, tools, store) = tools_on(&dir, &stand);
    store
        .insert_thread(&a_thread("t1", "bx_1", ThreadState::Idle))
        .unwrap();
    let s = session_on("t1", "bx_1", "server-c.p1", true);

    let (said, err) = a_call(&tools, &s);
    assert!(!err, "{said}");
    assert!(said.starts_with("ok\n\n[The VM had stopped"), "{said}");
    assert!(said.contains(tools::RESTARTED));
    assert!(said.contains("anything started with background: true"));
    assert_eq!(stand.count("EXEC bx_1"), 2);
    assert_eq!(stand.count("RESUME bx_1"), 1);
    assert!(
        stand
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l == r#"RESUME bx_1 {"ttlSeconds":600}"#),
        "resumed with the idle auto-stop: {:?}",
        stand.log.lock().unwrap()
    );
    assert_eq!(stand.state("bx_1"), "idle");
    assert_eq!(
        store.thread("t1").unwrap().unwrap().state,
        ThreadState::Idle
    );

    let (said, err) = a_call(&tools, &s);
    assert!(!err && said == "ok", "{said}");
    assert_eq!(stand.count("RESUME"), 1);

    for (name, args) in [
        ("vm_read", json!({"path": "a.txt"})),
        ("vm_write", json!({"path": "a.txt", "content": "hi"})),
        ("vm_grep", json!({"pattern": "x"})),
        ("vm_glob", json!({"pattern": "*.rs"})),
        (
            "vm_bash",
            json!({"command": "npm run dev", "background": true}),
        ),
    ] {
        stand.stop("bx_1", "archived");
        let s = session_on("t1", "bx_1", &format!("server-c.{name}"), true);
        let (said, err) = call(&tools, &s, name, args, "toolu_2");
        assert!(!err, "{name}: {said}");
        assert!(said.ends_with(tools::RESTARTED), "{name}: {said}");
    }
    assert_eq!(stand.count("RESUME"), 6);
}

/// A VM stopping when the call comes (boat says `archiving`) is woken once it's through.
#[test]
fn a_stopping_vm_is_woken_too() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "archiving")]);
    let (_a, tools, store) = tools_on(&dir, &stand);
    store
        .insert_thread(&a_thread("t1", "bx_1", ThreadState::Stopping))
        .unwrap();
    let (said, err) = a_call(&tools, &session_on("t1", "bx_1", "server-c.p1", true));
    assert!(!err && said.ends_with(tools::RESTARTED), "{said}");
    assert_eq!(stand.count("RESUME bx_1"), 1);
}

/// What the user meant stays: after Stop VM (while it stops, or once it has), for an archived
/// thread, one being deleted, an expired VM or a thread that's gone, the call fails at once with
/// the reason, and the VM isn't started.
#[test]
fn a_vm_the_user_meant_to_stop_is_not_woken() {
    use crate::lifecycle::{deleting_key, stopped_by_user_key};
    type Setup = fn(&crate::store::Store);
    let cases: [(&str, Setup, &str); 7] = [
        (
            "stopped, as boat has it",
            |s| s.kv_set(&stopped_by_user_key("t1"), "stopped 1 2").unwrap(),
            "stopped by the user; it can't run commands until they resume it",
        ),
        (
            "stopping",
            |s| s.kv_set(&stopped_by_user_key("t1"), "stopping -").unwrap(),
            "stopped by the user; it can't run commands until they resume it",
        ),
        (
            "archived",
            |s| s.set_archived("t1", true).unwrap(),
            "The thread is archived",
        ),
        (
            "being deleted",
            |s| s.kv_set(&deleting_key("t1"), "1").unwrap(),
            "being deleted",
        ),
        (
            "expired",
            |s| s.set_thread_state("t1", ThreadState::Expired).unwrap(),
            "gone (it expired)",
        ),
        (
            "deleted",
            |s| s.delete_thread("t1").unwrap(),
            "The thread was deleted",
        ),
        (
            "has another VM",
            |s| {
                let mut t = s.thread("t1").unwrap().unwrap();
                t.sandbox_id = Some("bx_other".into());
                s.update_thread(&t).unwrap();
            },
            "another VM",
        ),
    ];
    for (name, set_up, why) in cases {
        let dir = Tmp::new();
        let stand = Stand::new(&[("bx_1", "archived")]);
        let (_a, tools, store) = tools_on(&dir, &stand);
        store
            .insert_thread(&a_thread("t1", "bx_1", ThreadState::Stopped))
            .unwrap();
        set_up(&store);
        for hand_offs in [true, false] {
            let (said, err) = a_call(&tools, &session_on("t1", "bx_1", "server-c.p1", hand_offs));
            assert!(err && said.contains(why), "{name}: {said}");
            assert!(!said.contains(tools::RESTARTED), "{name}: {said}");
        }
        assert_eq!(stand.count("RESUME"), 0, "{name}");
        assert_eq!(stand.count("EXEC"), 2, "{name}: one try each, none again");
        assert_eq!(stand.state("bx_1"), "archived", "{name}");
    }
}

/// The user's Stop VM stays theirs even when the VM stopped before they pressed it, and a stop
/// that boat later undid (the VM up again, started elsewhere) is no longer theirs: the sync
/// ends it (`seen_vm`), and then a call wakes the VM.
#[test]
fn a_stop_that_was_undone_is_not_the_users_any_more() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "archived")]);
    let (_a, tools, store) = tools_on(&dir, &stand);
    store
        .insert_thread(&a_thread("t1", "bx_1", ThreadState::Stopped))
        .unwrap();
    let s = session_on("t1", "bx_1", "server-c.p1", true);
    let key = crate::lifecycle::stopped_by_user_key("t1");
    store.kv_set(&key, "stopped 1 2").unwrap();
    assert!(a_call(&tools, &s).1);
    assert_eq!(stand.count("RESUME"), 0);
    store.kv_delete(&key).unwrap();
    let (said, err) = a_call(&tools, &s);
    assert!(!err && said.ends_with(tools::RESTARTED), "{said}");
    assert_eq!(stand.count("RESUME"), 1);
}

/// A call wakes the VM once: if it stops again right after, the call fails with that (it isn't
/// woken again for it), and a turn wakes it so many times, however its calls come.
#[test]
fn a_vm_that_keeps_stopping_is_woken_once_per_call_and_a_few_times_per_turn() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "archived")]);
    stand
        .vms
        .lock()
        .unwrap()
        .get_mut("bx_1")
        .unwrap()
        .dies_after_resume = true;
    let (_a, tools, store) = tools_on(&dir, &stand);
    store
        .insert_thread(&a_thread("t1", "bx_1", ThreadState::Idle))
        .unwrap();
    let s = session_on("t1", "bx_1", "server-c.p1", true);

    let (said, err) = a_call(&tools, &s);
    assert!(err && said.contains("stopped again right after"), "{said}");
    assert_eq!(stand.count("EXEC bx_1"), 2);
    assert_eq!(stand.count("RESUME"), 1);

    for n in 2..=tools::MAX_WAKES_PER_TURN as usize {
        let (said, err) = a_call(&tools, &s);
        assert!(err && said.contains("stopped again"), "{said}");
        assert_eq!(stand.count("RESUME"), n);
    }
    let (said, err) = a_call(&tools, &s);
    assert!(
        err && said.contains("started again 3 times this turn"),
        "{said}"
    );
    assert_eq!(stand.count("RESUME"), 3);
    let (said, _) = a_call(&tools, &session_on("t1", "bx_1", "server-c.p2", true));
    assert!(said.contains("stopped again"), "{said}");
    assert_eq!(stand.count("RESUME"), 4);
}

/// Calls that find the VM stopped together (an agent may call several tools at once) wake it
/// once: the others find it up, and say it restarted.
#[test]
fn calls_at_once_wake_a_vm_once() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "archived")]);
    let (_a, tools, store) = tools_on(&dir, &stand);
    store
        .insert_thread(&a_thread("t1", "bx_1", ThreadState::Idle))
        .unwrap();
    let s = session_on("t1", "bx_1", "server-c.p1", true);
    let said: Vec<(String, bool)> = std::thread::scope(|sc| {
        let calls: Vec<_> = (0..4).map(|_| sc.spawn(|| a_call(&tools, &s))).collect();
        calls.into_iter().map(|c| c.join().unwrap()).collect()
    });
    for (text, err) in &said {
        assert!(!err && text.ends_with(tools::RESTARTED), "{text}");
    }
    assert_eq!(stand.count("RESUME"), 1);
}

/// A wake spends one of boat's VM starts, so it needs starts to spare, as a scheduled prompt
/// does; a start boat refuses is said as boat said it. Either way the call fails, once.
#[test]
fn a_start_boat_wont_give_is_said_clearly() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "archived")]);
    let (_a, tools, store) = tools_on(&dir, &stand);
    store
        .insert_thread(&a_thread("t1", "bx_1", ThreadState::Idle))
        .unwrap();
    let s = session_on("t1", "bx_1", "server-c.p1", true);

    *stand.limits.lock().unwrap() = json!({"canStart": true, "starts": {"hour": {"remaining": 2}}});
    let (said, err) = a_call(&tools, &s);
    assert!(err && said.contains("no VM starts to spare"), "{said}");
    assert_eq!(stand.count("RESUME"), 0);

    *stand.limits.lock().unwrap() =
        json!({"canStart": false, "startBlockedReason": "Payment failed"});
    let (said, err) = a_call(&tools, &s);
    assert!(err && said.contains("Payment failed"), "{said}");
    assert_eq!(stand.count("RESUME"), 0);

    *stand.limits.lock().unwrap() = json!({"canStart": true, "starts": {"unlimited": true}});
    *stand.refuse_resume.lock().unwrap() = Some((
        429,
        "start_limit_reached".into(),
        "You've used all your starts this hour".into(),
    ));
    let (said, err) = a_call(&tools, &s);
    assert!(
        err && said.contains("boat didn't start the thread's VM again")
            && said.contains("used all your starts"),
        "{said}"
    );
    assert_eq!(stand.count("RESUME"), 1);
    assert_eq!(stand.state("bx_1"), "archived");
}

/// A project thread's wake runs the repo's `.agents/resume`, as a send to a stopped thread does.
#[test]
fn a_woken_project_thread_runs_agents_resume() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "archived")]);
    let (_a, tools, store) = tools_on(&dir, &stand);
    store
        .insert_project(
            &crate::store::Project {
                id: "p1".into(),
                owner: "acme".into(),
                repo: "web".into(),
                default_branch: "main".into(),
                environment_name: "base".into(),
                created_at: crate::util::now_iso(),
                template_sandbox_id: None,
                template_sha: None,
                template_built_at: None,
                prev_template_sandbox_id: None,
                head_sha: None,
                head_etag: None,
                checked_at: None,
                machine_type: None,
            },
            &[],
        )
        .unwrap();
    let mut t = a_thread("t1", "bx_1", ThreadState::Idle);
    t.repo_project_id = Some("p1".into());
    store.insert_thread(&t).unwrap();
    let (said, err) = a_call(&tools, &session_on("t1", "bx_1", "server-c.p1", true));
    assert!(!err && said.ends_with(tools::RESTARTED), "{said}");
    assert!(
        stand
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("EXEC bx_1") && l.contains(".agents/resume")),
        "{:?}",
        stand.log.lock().unwrap()
    );
}

/// An agent another one started in the thread's VM (`prompt_side`) and a delegate's thread use
/// the same tools, and so the same rules: one is woken, one whose user stopped its VM isn't,
/// and the other's VM is left as it is.
#[test]
fn an_agent_started_in_the_vm_and_a_delegate_wake_it_the_same_way() {
    let dir = Tmp::new();
    let stand = Stand::new(&[("bx_1", "idle"), ("bx_2", "idle")]);
    let (a, tools, store) = tools_on(&dir, &stand);
    for (t, sb) in [("t1", "bx_1"), ("t2", "bx_2")] {
        store
            .insert_thread(&a_thread(t, sb, ThreadState::Running))
            .unwrap();
    }
    let req = PromptRequest {
        provider: "claude-code",
        model: "haiku",
        reasoning_effort: None,
        fast: false,
        conversation_id: None,
        prompt: "Review it [slow]",
        attachments: &[],
    };
    let vm = |t: &str, sb: &str| ThreadVm {
        thread_id: t.into(),
        sandbox_id: sb.into(),
        repo: None,
    };
    let side = a.prompt_side(vm("t1", "bx_1"), &req).unwrap();
    let delegate = a.prompt(vm("t2", "bx_2"), &req).unwrap();
    let session_of = |r: &PromptResponse| {
        let c = a.conv(&r.conversation_id).unwrap();
        let c = c.lock().unwrap();
        mcp::Session {
            vm: c.meta.vm.clone(),
            turn: r.prompt_id.clone(),
            hand_offs: !c.meta.side,
        }
    };
    let (side_s, delegate_s) = (session_of(&side), session_of(&delegate));
    assert!(!side_s.hand_offs && delegate_s.hand_offs);

    stand.stop("bx_1", "archived");
    stand.stop("bx_2", "archived");
    store
        .kv_set(&crate::lifecycle::stopped_by_user_key("t2"), "stopped 1 2")
        .unwrap();
    let (said, err) = a_call(&tools, &side_s);
    assert!(!err && said.ends_with(tools::RESTARTED), "{said}");
    let (said, err) = a_call(&tools, &delegate_s);
    assert!(err && said.contains("stopped by the user"), "{said}");
    assert_eq!(stand.count("RESUME bx_1"), 1);
    assert_eq!(stand.count("RESUME bx_2"), 0);
    assert_eq!(stand.state("bx_2"), "archived");

    store
        .kv_delete(&crate::lifecycle::stopped_by_user_key("t2"))
        .unwrap();
    let (said, err) = a_call(&tools, &delegate_s);
    assert!(!err && said.ends_with(tools::RESTARTED), "{said}");
    assert_eq!(stand.count("RESUME bx_2"), 1);

    for r in [&side, &delegate] {
        a.interrupt(&r.conversation_id).unwrap();
        wait_done(&a, &r.prompt_id);
    }
}
