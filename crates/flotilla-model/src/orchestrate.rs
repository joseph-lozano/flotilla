//! Agents handing work to other agents, or asking the user: the requests their tools make
//! (`flotilla_core::server_agents`), and the messages that carry a hand-off's task and answer,
//! written and read back (`flotilla_core::orchestrate` carries the requests out).

use flotilla_proto::Message;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Longest child answer passed on to its parent.
const MAX_ANSWER: usize = 20_000;

/// What an agent asked for, with an id of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Request {
    Delegate {
        id: String,
        #[serde(default)]
        agent: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        title: String,
        task: String,
    },
    /// Another agent in the same VM: another conversation there.
    Agent {
        id: String,
        #[serde(default)]
        agent: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        title: String,
        task: String,
    },
    Message {
        id: String,
        to: String,
        text: String,
    },
    Cancel {
        id: String,
        to: String,
    },
    /// A thread of its own (the `new_thread` tool), started as the user starts one from the
    /// app: top-level, its own VM and branch, and no parent, so it isn't a hand-off and never
    /// answers back. `thread` is whole, its agent, model and project already picked; its id is
    /// the request's.
    #[serde(rename = "new_thread")]
    NewThread {
        id: String,
        thread: Box<flotilla_proto::NewThread>,
    },
    /// A question for the user (the `ask` tool): its card in the thread, answered as Codex's
    /// own ask tool is (`flotilla_core::asks`).
    Ask {
        id: String,
        questions: Vec<flotilla_proto::ask::Question>,
    },
}

impl Request {
    pub fn id(&self) -> &str {
        match self {
            Request::Delegate { id, .. }
            | Request::Agent { id, .. }
            | Request::Message { id, .. }
            | Request::Cancel { id, .. }
            | Request::NewThread { id, .. }
            | Request::Ask { id, .. } => id,
        }
    }
}

/// What the `agent` and `delegate` tools answer (`op`, the tool's name) for request `id`.
pub fn started_text(op: &str, id: &str) -> String {
    if op == "agent" {
        format!(
            "Started {id} in this VM. It answers with the other agents you start this turn, in one message starting with [flotilla] once all of them have, and you get a new turn then. Start any others now; don't wait or poll: do other work, or end your turn. Tell the user what you handed off, not its id."
        )
    } else {
        format!(
            "Delegated as {id}: it runs in a VM of its own. When it finishes, Flotilla puts its answer here as a new message starting with [flotilla], and you get a new turn then. Don't wait or poll: do other work, or end your turn now with one line on what you handed off (not its id)."
        )
    }
}

/// The agent a finished `agent` or `delegate` tool call started, read back from what it
/// answered ([`started_text`]): the request's id (the child thread's, or the agent's in the
/// VM), and the task it was given.
pub fn started(m: &Message) -> Option<(String, String)> {
    if m.kind != "tool"
        || m.pending
        || m.is_error
        || !matches!(m.tool_name.as_deref(), Some("agent" | "delegate"))
    {
        return None;
    }
    let result: Value = serde_json::from_str(m.tool_result_json.as_deref()?).ok()?;
    let said = match &result {
        Value::String(s) => s.as_str(),
        r => r.get("output").and_then(Value::as_str)?,
    };
    let id = said
        .strip_prefix("Delegated as ")
        .and_then(|r| r.split_once(':'))
        .or_else(|| said.strip_prefix("Started ")?.split_once(' '))
        .map(|(id, _)| id)
        .filter(|id| !id.is_empty())?;
    let task = m
        .tool_input_json
        .as_deref()
        .and_then(|i| serde_json::from_str::<Value>(i).ok())
        .and_then(|i| i.get("task").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    Some((id.to_string(), task))
}

/// What Flotilla's own messages to an agent start with: a child's answer, a start that failed,
/// the agents' report, a request it couldn't read.
pub const MARK: &str = "[flotilla] ";

/// A prompt or steer is Flotilla's own, not yours: it starts with [`MARK`].
pub fn by_flotilla(text: &str) -> bool {
    text.starts_with(MARK)
}

/// What a child's first prompt ends with, after the task.
pub const CHILD_NOTE: &str =
    "\n\n(Another agent handed you this task; your final message goes back to it.)";

/// A child's first prompt: the task, and who its answer is for.
pub fn child_prompt(task: &str) -> String {
    format!("{}{CHILD_NOTE}", task.trim_end())
}

/// What a parent is sent when its child's turn ends (`how`: finished, was stopped, failed):
/// `answer` is the child's last reply, or `None` if the turn ended without one.
pub fn wake_text(
    child_id: &str,
    title: &str,
    branch: Option<&str>,
    answer: Option<&str>,
    how: &str,
) -> String {
    let on = branch.map(|b| format!(", branch {b}")).unwrap_or_default();
    match answer.map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => {
            let a = if a.len() > MAX_ANSWER {
                let cut = (0..=MAX_ANSWER)
                    .rev()
                    .find(|i| a.is_char_boundary(*i))
                    .unwrap_or(0);
                format!("{}\n\n[…cut short]", &a[..cut])
            } else {
                a.to_string()
            };
            format!("[flotilla] \"{title}\" ({child_id}{on}) {how}:\n\n{a}")
        }
        None => format!("[flotilla] \"{title}\" ({child_id}{on}) {how} without an answer."),
    }
}

/// A child's answer as its parent got it (`wake_text`), on one line or several: the child's
/// title, its id, how its turn ended, and the answer.
pub fn parse_answer(text: &str) -> Option<(&str, &str, &str, &str)> {
    let rest = text.strip_prefix("[flotilla] \"")?;
    let (title, rest) = rest.split_once("\" (")?;
    let (inside, rest) = rest.split_once(") ")?;
    let id = inside.split(',').next()?.trim();
    let (how, answer) = match rest.split_once(':') {
        Some((how, answer)) => (how, answer),
        None => (rest.trim_end_matches('.'), ""),
    };
    Some((title, id, how.trim(), answer.trim()))
}

/// What a thread is told when a thread it asked for couldn't start: the child's title, the id
/// it asked with, and why.
pub fn couldnt_start_text(title: &str, id: &str, error: &str) -> String {
    format!("[flotilla] Couldn't start \"{title}\" ({id}): {error}")
}

/// A [`couldnt_start_text`]: the title, the id and why.
pub fn parse_couldnt_start(text: &str) -> Option<(&str, &str, &str)> {
    let rest = text.strip_prefix("[flotilla] Couldn't start \"")?;
    let (title, rest) = rest.split_once("\" (")?;
    let (id, error) = rest.split_once("): ")?;
    Some((title, id, error.trim()))
}

/// What a thread was told when a request of its (a line the `flotilla` command printed, before
/// requests came through the agent's tools) was cut short in boat's events and its copy in the
/// VM couldn't be read either: still read back, in threads from then.
pub fn unreadable_text(id: &str) -> String {
    format!(
        "[flotilla] Couldn't read your request {id}: it was cut short, and its copy in the VM couldn't be read. Make it again."
    )
}

/// An [`unreadable_text`]: the request's id.
pub fn parse_unreadable(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("[flotilla] Couldn't read your request ")?;
    let (id, _) = rest.split_once(": it was cut short")?;
    Some(id)
}

/// A child's task as its parent handed it, without the note for the agent.
pub fn task_of(text: &str) -> Option<&str> {
    text.strip_suffix(CHILD_NOTE).or_else(|| {
        text.strip_suffix(CHILD_NOTE.trim_start())
            .map(str::trim_end)
    })
}

/// The text a delegate's child thread is called: its title, or the task's first words.
pub fn child_title(title: &str, task: &str) -> String {
    let t = title.trim();
    if !t.is_empty() {
        return crate::util::ellipsize(t, 80);
    }
    let first = task
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Delegated task")
        .trim();
    crate::util::ellipsize(first, 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A finished call of the `flotilla` MCP server's tool `name`, as the thread keeps it.
    fn tool(name: &str, input: Value, said: &str) -> Message {
        Message {
            kind: "tool".into(),
            tool_name: Some(name.into()),
            tool_input_json: Some(input.to_string()),
            tool_result_json: Some(
                serde_json::json!({"type": "generic_tool", "pending": false, "toolName": name, "output": said, "error": false})
                    .to_string(),
            ),
            ..Default::default()
        }
    }

    const ID: &str = "7c11d703-6d90-4aba-a93a-a86fd03a90f7";

    #[test]
    fn the_agent_a_call_started_reads_back() {
        let input = serde_json::json!({"task": "Write tests.\nReport.", "title": "Add tests"});
        for op in ["agent", "delegate"] {
            let m = tool(op, input.clone(), &started_text(op, ID));
            assert_eq!(
                started(&m),
                Some((ID.to_string(), "Write tests.\nReport.".to_string())),
                "{op}"
            );
            let mut pending = m.clone();
            pending.pending = true;
            let mut failed = m.clone();
            failed.is_error = true;
            let other = Message {
                tool_name: Some("vm_bash".into()),
                ..m.clone()
            };
            for m in [pending, failed, other] {
                assert_eq!(started(&m), None);
            }
        }
        assert_eq!(started(&tool("delegate", input, "task is required")), None);
    }

    #[test]
    fn answers_read_back() {
        let w = wake_text(
            "c1",
            "Add tests",
            Some("b"),
            Some("Added 4 tests.\nAll pass."),
            "finished",
        );
        assert_eq!(
            parse_answer(&w),
            Some(("Add tests", "c1", "finished", "Added 4 tests.\nAll pass."))
        );
        let one_line = crate::util::one_line(&w);
        assert_eq!(
            parse_answer(&one_line).map(|a| (a.0, a.2)),
            Some(("Add tests", "finished"))
        );
        assert_eq!(
            parse_answer("[flotilla] \"X\" (c1) was stopped without an answer."),
            Some(("X", "c1", "was stopped without an answer", ""))
        );
        assert_eq!(task_of(&child_prompt("Fix it")), Some("Fix it"));
        assert_eq!(
            task_of(&crate::util::one_line(&child_prompt("Fix it"))),
            Some("Fix it")
        );
        assert_eq!(task_of("Fix it"), None);
    }

    #[test]
    fn a_hand_off_that_couldnt_start_reads_back() {
        let text = couldnt_start_text("Add tests", "c1", "boat said 402");
        assert_eq!(
            text,
            "[flotilla] Couldn't start \"Add tests\" (c1): boat said 402"
        );
        assert_eq!(
            parse_couldnt_start(&text),
            Some(("Add tests", "c1", "boat said 402"))
        );
        assert_eq!(
            parse_couldnt_start("[flotilla] \"Add tests\" (c1) finished."),
            None
        );
        assert_eq!(parse_answer(&text), None);
    }

    /// Each of Flotilla's own messages is marked as its, and a request it couldn't read reads
    /// back; what you write isn't, even quoting one.
    #[test]
    fn flotillas_own_messages_are_marked() {
        let unreadable = unreadable_text("c1");
        assert_eq!(parse_unreadable(&unreadable), Some("c1"));
        assert_eq!(
            (parse_answer(&unreadable), parse_couldnt_start(&unreadable)),
            (None, None)
        );
        for text in [
            wake_text("c1", "X", None, Some("Done."), "finished"),
            couldnt_start_text("X", "c1", "no"),
            unreadable,
        ] {
            assert!(by_flotilla(&text), "{text}");
        }
        for text in [
            "Fix it",
            "Why did it say [flotilla] \"X\" (c1) finished?",
            "[flotilla]",
        ] {
            assert!(!by_flotilla(text), "{text}");
        }
    }

    #[test]
    fn wake_and_titles() {
        let w = wake_text(
            "c1",
            "Add tests",
            Some("flotilla/add-tests"),
            Some("Added 4 tests.\n"),
            "finished",
        );
        assert_eq!(
            w,
            "[flotilla] \"Add tests\" (c1, branch flotilla/add-tests) finished:\n\nAdded 4 tests."
        );
        assert_eq!(
            wake_text("c1", "X", None, None, "was stopped"),
            "[flotilla] \"X\" (c1) was stopped without an answer."
        );
        assert_eq!(
            wake_text("c1", "X", None, Some("Halfway."), "was stopped"),
            "[flotilla] \"X\" (c1) was stopped:\n\nHalfway."
        );
        assert!(
            wake_text("c1", "X", None, Some(&"é".repeat(MAX_ANSWER)), "finished")
                .ends_with("[…cut short]")
        );
        assert_eq!(
            child_title("", "\n  Fix the login bug in auth.rs\nthen test"),
            "Fix the login bug in auth.rs"
        );
        assert_eq!(child_title(" Tests ", "x"), "Tests");
    }
}
