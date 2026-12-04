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

fn agents(dir: &Path) -> Arc<ServerAgents> {
    Arc::new(ServerAgents::new(
        &dir.join("flotilla.db"),
        BoatClient::new("test-key".into()).unwrap(),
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

    // And `normalize` reads them as it reads boat's.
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
    let conv = a.new_conv(vm, "claude-code").unwrap();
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
        // A newer version of an event replaces it.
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

    // Read back from its folder.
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
    let conv = a.new_conv(ThreadVm::default(), "claude-code").unwrap();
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
    let conv = a.new_conv(ThreadVm::default(), "claude-code").unwrap();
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
    // A skill folder, packed as a client packs it.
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
    // Claude Code's own skill of another name is left alone; one removed in Settings goes.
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
        // Anything else of the repo's, or a way out of the working folder, isn't written.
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
