//! Claude Code on the server: how it's started, and how what it prints (`--output-format
//! stream-json`) becomes events in boat's shape, which the rest of Flotilla already reads
//! (`normalize`): a `prompt` event per turn, and a `response` event per reply of the agent's,
//! with its text and its tool calls (each `use` with its `result` once it's back).

use super::{Attachment, ThreadVm, images};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
#[cfg(any(test, feature = "testing"))]
use std::sync::OnceLock;

/// The built-in tools that run nothing on the server: subagents (`Task`), skills, and web
/// search (run by Anthropic). Everything else (files, shell, web fetch from the server's own
/// network) is off: the agent's tools are the `flotilla` MCP server's.
pub const BUILT_IN_TOOLS: &str = "Task,Skill,WebSearch";

/// The MCP server's name, as Claude Code prefixes its tools (`mcp__flotilla__vm_bash`).
pub const MCP_SERVER: &str = "flotilla";

/// All of the server's environment an agent gets: nothing of its secrets.
pub const PASSED_ENV: &[&str] = &["PATH", "HOME", "USER", "LANG", "LC_ALL", "TMPDIR", "TERM"];

pub struct Launch<'a> {
    pub model: &'a str,
    pub effort: Option<&'a str>,
    /// Claude Code's session to resume, after the conversation's first turn.
    pub session: Option<&'a str>,
    pub mcp_url: String,
    pub mcp_token: &'a str,
    pub system_prompt: String,
    /// The agent's working folder on the server: empty, as the repo is in the VM.
    pub work: &'a Path,
    /// Claude Code's settings for agents on the server, apart from anyone's own.
    pub config_dir: &'a Path,
    /// The `claude setup-token` token the server keeps, if one is.
    pub token: Option<String>,
}

/// Flotilla's model names as Claude Code takes them: its own aliases as they are, the rest
/// with `claude-` in front (`opus-5-5` → `claude-opus-5-5`).
pub fn model_arg(model: &str) -> String {
    const ALIASES: &[&str] = &["sonnet", "opus", "haiku", "opusplan", "default"];
    if model.starts_with("claude-") || ALIASES.contains(&model) || model.contains('.') {
        model.to_string()
    } else {
        format!("claude-{model}")
    }
}

/// The MCP config that gives the agent the `flotilla` MCP server, and nothing else.
pub fn mcp_config(url: &str, token: &str) -> String {
    json!({"mcpServers": {MCP_SERVER: {
        "type": "http",
        "url": url,
        "headers": {"Authorization": format!("Bearer {token}")},
        // A build or test run in the VM can be quiet for minutes: Claude Code would give up
        // on a call that's said nothing for 5.
        "timeout": 900_000,
    }}})
    .to_string()
}

/// The `claude` to run: `FLOTILLA_CLAUDE`, else the one the setup checks find (on `PATH`, and
/// for the app the usual install places too: `crate::summarize::find_claude`), else `claude`
/// on `PATH`. Tests never run Claude
/// Code (this crate's, and other crates' with its `testing` feature on): theirs is
/// [`stand_in`].
pub(crate) fn claude_bin() -> String {
    #[cfg(any(test, feature = "testing"))]
    {
        stand_in()
    }
    #[cfg(not(any(test, feature = "testing")))]
    {
        std::env::var("FLOTILLA_CLAUDE")
            .ok()
            .or_else(|| crate::summarize::find_claude().map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "claude".into())
    }
}

/// What tests run for `claude`: a script that prints what Claude Code would for each message
/// it's sent (`--output-format stream-json`): its session, a reply (`Answered: ` and the
/// message's text), and that the message was answered. A message with `[slow]` in it takes
/// a minute first, to be interrupted. It's written once, to a folder of its own.
#[cfg(any(test, feature = "testing"))]
pub fn stand_in() -> String {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "flotilla-claude-stand-in-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let path = dir.join("claude");
        let script = r#"#!/bin/sh
# A stand-in for Claude Code, for tests (see `server_agents::claude::stand_in`).
s='"session_id":"stand-in-session"'
printf '{"type":"system","subtype":"init",%s}\n' "$s"
n=0
while IFS= read -r line; do
  n=$((n + 1))
  text=$(printf '%s\n' "$line" | sed -E 's/.*"text":"(([^"\\]|\\.)*)".*/\1/')
  case $text in *'[slow]'*) sleep 60 < /dev/null > /dev/null 2>&1 ;; esac
  printf '{"type":"assistant",%s,"message":{"id":"msg_%s_%s","model":"stand-in","content":[{"type":"text","text":"Answered: %s"}]}}\n' "$s" "$$" "$n" "$text"
  printf '{"type":"result","subtype":"success","is_error":false,%s}\n' "$s"
done
"#;
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, script))
            .and_then(|()| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            });
        match written {
            Ok(()) => path.to_string_lossy().into_owned(),
            // Never the real one: one that ends at once without answering.
            Err(_) => "true".into(),
        }
    })
    .clone()
}

pub fn command(l: &Launch) -> Command {
    let mut c = Command::new(claude_bin());
    c.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--tools",
        BUILT_IN_TOOLS,
        "--allowed-tools",
        &format!("mcp__{MCP_SERVER} {}", BUILT_IN_TOOLS.replace(',', " ")),
        "--strict-mcp-config",
        "--mcp-config",
        &mcp_config(&l.mcp_url, l.mcp_token),
        // `project`: the repo's skills, commands and subagents, which are all its working
        // folder holds (its settings never are).
        "--setting-sources",
        "user,project",
        "--model",
        &model_arg(l.model),
        "--append-system-prompt",
        &l.system_prompt,
    ]);
    if let Some(e) = l.effort {
        c.args(["--effort", e]);
    }
    if let Some(s) = l.session {
        c.args(["--resume", s]);
    }
    // Its environment is only what it needs: nothing of the server's own secrets.
    c.env_clear();
    for k in PASSED_ENV {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c.env("CLAUDE_CONFIG_DIR", l.config_dir)
        .env("DISABLE_AUTOUPDATER", "1")
        // A tool call in the VM can take minutes (a build, a test run), and waits for its
        // answer: not moved to the background after 2.
        .env("MCP_TOOL_TIMEOUT", "900000")
        .env("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS", "0");
    if let Some(t) = &l.token {
        c.env("CLAUDE_CODE_OAUTH_TOKEN", t);
    }
    c.current_dir(l.work);
    c
}

/// What an agent that may hand work on is told about it (`hand_offs`), after where it works.
pub const HAND_OFF_INSTRUCTIONS: &str = "\
## Getting help from other agents

When you're asked for a second opinion, a review by another agent, or to ask another agent \
anything, hand it off with the `flotilla` MCP tools below. Never run `codex`, \
`claude` or `opencode` in the VM for it.

An answer that comes after this turn ends is how hand-offs work: the other agent keeps going, \
and when it answers, Flotilla (the app the user is talking to you in) puts its answer in this \
conversation as a new message starting with `[flotilla]`. You get a new turn then, to tell the \
user what it says. So hand off and end your turn; don't do the work yourself instead.

Besides your own subagents, there are two ways:

- `agent` starts another agent working in this same VM, on these same files: a second opinion \
or review from another model, or parallel work that doesn't need ports, a database or a branch \
of its own. The agents you start in one turn answer together, in one message, once all of them \
have.
- `delegate` starts an agent in a VM of its own, with its own copy of the repo on its own \
branch: work that needs its own ports, database or checkout, or that runs long. Each one answers \
on its own.

Give each the whole task in `task`, and a short `title`; `agent` and `model` choose another \
(otherwise it's the same agent and model as you). Each returns at once with the agent's id, so \
start several with one call each.

- Don't wait or poll: do other work, or end your turn with one line on what you handed off. \
Tell the user what you handed off and to which agent, never its id or the `[flotilla]` marker: \
those are for you.
- `message` sends one a follow-up (`to`: its id), answered the same way; `cancel` stops it.
- The other agent sees only the task you write, so make it stand alone. Ask a delegated one to \
commit and push its branch when you need its changes.

## Asking the user

When you need the user to choose or confirm something before you go on, ask with the `ask` \
tool, not in your reply or with an ask tool of your own: they get your question with its \
options here, and on their phone. Give 2 to 4 options, the one you recommend first, and no \
\"Other\" (they can always write their own); set `multi` when they may pick several, and ask \
up to 3 questions at once. Then end your turn, without asking it again in your reply: their \
answer comes as your next message. When another agent asked you for this, ask in your final \
message instead.
";

/// What the agent is told about where it works (and, if it may, about handing work on; and,
/// while the thread's setup is still running in the VM, how to wait for it), then your
/// instructions from Settings, then the repo's own.
pub fn system_prompt(
    vm: &ThreadVm,
    hand_offs: bool,
    setup_running: bool,
    yours: &str,
    instructions: &str,
) -> String {
    let repo = vm
        .repo
        .as_deref()
        .map(|r| format!("~/{r}"))
        .unwrap_or_else(|| "the home folder".into());
    let mut s = format!(
        "You are running on the Flotilla server, not on the machine with the code. The repo is \
         in the thread's VM, in {repo}. You have no tools that touch this computer: use the \
         `flotilla` MCP tools, which run in the VM. vm_bash runs a shell command there (from \
         the repo folder), vm_read reads a file with line numbers, vm_write writes one, vm_edit \
         replaces exact text in one, vm_grep searches, and vm_glob lists files. Paths are in \
         the VM, relative to the repo folder unless absolute. read_thread reads another \
         Flotilla thread by its id."
    );
    if hand_offs {
        s.push_str("\n\n");
        s.push_str(HAND_OFF_INSTRUCTIONS);
    } else {
        s.push_str(
            " Another agent asked you for this task: do it yourself, with these tools, and \
             don't hand it on.",
        );
    }
    if setup_running {
        s.push_str("\n\n");
        s.push_str(crate::thread_setup::AGENT_NOTE);
    }
    if !yours.trim().is_empty() {
        s.push_str("\n\n# Your user's instructions (from Flotilla's Settings)\n\n");
        s.push_str(yours.trim());
    }
    if !instructions.trim().is_empty() {
        s.push_str("\n\n# The repo's instructions\n\n");
        s.push_str(instructions.trim());
    }
    s
}

/// One user message, as `--input-format stream-json` takes it: the text, and the images.
pub fn user_line(text: &str, attachments: &[Attachment]) -> String {
    let mut content = Vec::new();
    for a in images(attachments) {
        content.push(json!({"type": "image", "source": {
            "type": "base64", "media_type": a.mime_type, "data": a.base64_data,
        }}));
    }
    let others: Vec<&str> = attachments
        .iter()
        .filter(|a| !a.mime_type.starts_with("image/"))
        .map(|a| a.filename.as_str())
        .collect();
    let text = if others.is_empty() {
        text.to_string()
    } else {
        format!(
            "{text}\n\n(Files attached, not readable here: {})",
            others.join(", ")
        )
    };
    content.push(json!({"type": "text", "text": text}));
    json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
}

/// What one line of the agent's output changed.
#[derive(Debug, Default)]
pub struct Applied {
    /// Events to keep, each a new event or a new version of one.
    pub events: Vec<Value>,
    /// Claude Code's session id, once it says it.
    pub session: Option<String>,
    /// A user message was answered (`result`): whether it went well.
    pub answered: Option<bool>,
}

/// Turns one turn's output into events.
pub struct Turn {
    conversation_id: String,
    prompt_id: String,
    /// Each reply's event, by Claude's message id.
    replies: HashMap<String, Value>,
    /// Which reply each tool call is in.
    calls: HashMap<String, String>,
}

/// The tool's name as shown: the `flotilla` MCP server's tools by their own name.
pub fn tool_name(name: &str) -> &str {
    name.strip_prefix(MCP_PREFIX).unwrap_or(name)
}

/// What Claude Code puts before the `flotilla` MCP server's tools' names.
const MCP_PREFIX: &str = "mcp__flotilla__";

/// A tool result's text, from Claude's `content` (a string, or blocks).
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| match b.get("type").and_then(Value::as_str) {
                Some("text") => b.get("text").and_then(Value::as_str).map(str::to_string),
                Some("image") => Some("[image]".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A tool result in boat's shape: `content` is JSON in a string, with its own `type`.
pub fn result(name: &str, input: &Value, text: &str, is_error: bool, use_id: &str) -> Value {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    let inner = match tool_name(name) {
        "vm_bash" => json!({"type": "bash_output", "pending": false, "command": s("command"),
            "content": text, "error": is_error}),
        "vm_read" => json!({"type": "file_content", "pending": false, "filePath": s("path"),
            "content": text, "error": is_error}),
        "vm_write" => json!({"type": "file_write", "pending": false, "filePath": s("path"),
            "content": text, "error": is_error}),
        "vm_edit" => json!({"type": "file_edit", "pending": false, "filePath": s("path"),
            "content": text, "error": is_error}),
        other => json!({"type": "generic_tool", "pending": false, "toolName": other,
            "output": text, "error": is_error}),
    };
    json!({"content": inner.to_string(), "is_error": is_error, "tool_use_id": use_id, "type": "tool_result"})
}

impl Turn {
    pub fn new(conversation_id: &str, prompt_id: &str) -> Turn {
        Turn {
            conversation_id: conversation_id.to_string(),
            prompt_id: prompt_id.to_string(),
            replies: HashMap::new(),
            calls: HashMap::new(),
        }
    }

    fn reply(&mut self, id: &str, model: Option<&str>, now: i64) -> &mut Value {
        let (conv, prompt) = (self.conversation_id.clone(), self.prompt_id.clone());
        self.replies.entry(id.to_string()).or_insert_with(|| {
            json!({
                "id": id, "type": "response", "timestamp": now, "taskId": prompt,
                "conversationId": conv,
                "data": {"content": "", "model": model, "tools": [], "is_reverted": false},
            })
        })
    }

    /// One line of output.
    pub fn apply(&mut self, line: &Value, now: i64) -> Applied {
        let mut out = Applied {
            session: line
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            ..Default::default()
        };
        match line.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                let Some(msg) = line.get("message") else {
                    return out;
                };
                let id = msg
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("reply")
                    .to_string();
                let model = msg.get("model").and_then(Value::as_str);
                let blocks = msg
                    .get("content")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut calls = Vec::new();
                let reply = self.reply(&id, model, now);
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let t = b.get("text").and_then(Value::as_str).unwrap_or("");
                            let c = reply["data"]["content"].as_str().unwrap_or("").to_string();
                            reply["data"]["content"] = json!(if c.is_empty() {
                                t.to_string()
                            } else {
                                format!("{c}\n\n{t}")
                            });
                        }
                        Some("tool_use") => {
                            let use_id = b.get("id").and_then(Value::as_str).unwrap_or("");
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                            calls.push(use_id.to_string());
                            if let Some(tools) = reply["data"]["tools"].as_array_mut() {
                                tools.push(json!({"use": {
                                    "id": use_id, "name": tool_name(name), "type": "tool_use",
                                    "input": b.get("input").cloned().unwrap_or(Value::Null),
                                    "mcpName": name,
                                }, "result": null}));
                            }
                        }
                        _ => {}
                    }
                }
                let event = reply.clone();
                for c in calls {
                    self.calls.insert(c, id.clone());
                }
                out.events.push(event);
            }
            Some("user") => {
                let blocks = line
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let use_id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                    let Some(reply_id) = self.calls.get(use_id).cloned() else {
                        continue;
                    };
                    let Some(reply) = self.replies.get_mut(&reply_id) else {
                        continue;
                    };
                    let is_error = b.get("is_error").and_then(Value::as_bool) == Some(true);
                    let text = result_text(b.get("content").unwrap_or(&Value::Null));
                    if let Some(t) = reply["data"]["tools"]
                        .as_array_mut()
                        .and_then(|ts| ts.iter_mut().find(|t| t["use"]["id"] == use_id))
                    {
                        let name = t["use"]["mcpName"].as_str().unwrap_or("").to_string();
                        let input = t["use"]["input"].clone();
                        t["result"] = result(&name, &input, &text, is_error, use_id);
                    }
                    out.events.push(reply.clone());
                }
            }
            Some("result") => {
                let ok = line.get("is_error").and_then(Value::as_bool) != Some(true)
                    && line.get("subtype").and_then(Value::as_str) == Some("success");
                // A failure it explains only here (a sign-in that lapsed, a model it can't
                // use): said in the thread.
                if !ok
                    && let Some(why) = line
                        .get("result")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                {
                    let id = format!("{}.result.{now}", self.prompt_id);
                    let reply = self.reply(&id, None, now);
                    reply["data"]["content"] = json!(why);
                    out.events.push(reply.clone());
                }
                out.answered = Some(ok);
            }
            _ => {}
        }
        out
    }
}

/// Claude Code's own settings for agents on the server (`settings.json` in its folder), kept
/// as they must be: a skill's `` !`command` `` never runs (the repo's skills come from the VM,
/// which the agent controls; without `Bash` it's refused anyway, and this keeps it so).
pub fn ensure_settings(config_dir: &Path) {
    let path = config_dir.join("settings.json");
    let mut settings: serde_json::Map<String, Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if settings.get("disableSkillShellExecution") == Some(&Value::Bool(true)) {
        return;
    }
    settings.insert("disableSkillShellExecution".into(), Value::Bool(true));
    let _ = std::fs::create_dir_all(config_dir);
    let _ = std::fs::write(&path, Value::Object(settings).to_string());
}
