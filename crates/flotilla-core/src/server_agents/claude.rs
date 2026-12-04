//! Claude Code on the server: how it's started, and how what it prints (`--output-format
//! stream-json`) becomes events in boat's shape, which the rest of Flotilla already reads
//! (`normalize`): a `prompt` event per turn, and a `response` event per reply of the agent's,
//! with its text and its tool calls (each `use` with its `result` once it's back).

use super::{Attachment, ThreadVm, images};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

/// The built-in tools that run nothing on the server: subagents (`Task`), skills, and web
/// search (run by Anthropic). Everything else (files, shell, web fetch from the server's own
/// network) is off: the agent's tools are the `flotilla` MCP server's.
pub const BUILT_IN_TOOLS: &str = "Task,Skill,WebSearch";

/// The MCP server's name, as Claude Code prefixes its tools (`mcp__flotilla__vm_bash`).
pub const MCP_SERVER: &str = "flotilla";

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
    }}})
    .to_string()
}

/// The `claude` to run: `FLOTILLA_CLAUDE`, else the one on `PATH`. This crate's own tests
/// never run Claude Code: theirs ends at once without answering.
pub(crate) fn claude_bin() -> String {
    if cfg!(test) {
        return "true".into();
    }
    std::env::var("FLOTILLA_CLAUDE").unwrap_or_else(|_| "claude".into())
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
    for k in ["PATH", "HOME", "USER", "LANG", "LC_ALL", "TMPDIR", "TERM"] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c.env("CLAUDE_CONFIG_DIR", l.config_dir)
        .env("DISABLE_AUTOUPDATER", "1")
        // A tool call in the VM can take minutes (a build, a test run).
        .env("MCP_TOOL_TIMEOUT", "900000");
    if let Some(t) = &l.token {
        c.env("CLAUDE_CODE_OAUTH_TOKEN", t);
    }
    c.current_dir(l.work);
    c
}

/// What the agent is told about where it works, then the repo's own instructions.
pub fn system_prompt(vm: &ThreadVm, yours: &str, instructions: &str) -> String {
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
         Flotilla thread by its id. The `flotilla` command in the VM (run with vm_bash) still \
         asks the user, hands work to other agents and so on."
    );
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
