//! Subagents as Claude Code itself records them on the server. Its stream shows a subagent's
//! calls as the thread's own, with nothing linking them to it; it keeps the links in the
//! session's `subagents` folder ([`read`]), read with the thread's context
//! (`crate::meter::read_on_server`).

use crate::error::Result;
use crate::server_agents::sessions::Session;
use crate::store::Store;
use crate::util::iso_to_ms;
use serde_json::Value;

pub use flotilla_proto::{Lineage, Subagent as Child};

pub use flotilla_model::lineage::reads;

/// A session's subagents: each `agent-<id>.meta.json` in its `subagents` folder (the call
/// that started it, its name and kind, whether it's finished or in the background), with what
/// `agent-<id>.jsonl` says it did: its model, when it started and finished, its own tool calls'
/// ids and its texts. Files may be mid-write: lines that don't parse yet are skipped, and a
/// subagent whose meta doesn't is left for the next read. None recorded: an empty list.
pub fn read(session: &Session) -> Lineage {
    let dir = session.subagents();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Lineage::default();
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            Some(
                name.strip_prefix("agent-")?
                    .strip_suffix(".meta.json")?
                    .to_string(),
            )
        })
        .collect();
    ids.sort();
    let subagents = ids
        .into_iter()
        .filter_map(|id| {
            let meta: Value =
                match std::fs::read_to_string(dir.join(format!("agent-{id}.meta.json"))) {
                    Ok(t) if t.trim().is_empty() => Value::Object(Default::default()),
                    Ok(t) => serde_json::from_str(&t).ok()?,
                    Err(_) => return None,
                };
            let lines: Vec<Value> = std::fs::read_to_string(dir.join(format!("agent-{id}.jsonl")))
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            Some(subagent(id, &meta, &lines))
        })
        .collect();
    Lineage { subagents }
}

fn subagent(id: String, m: &Value, lines: &[Value]) -> Child {
    let said: Vec<&Value> = lines
        .iter()
        .filter(|l| l["type"].as_str() == Some("assistant"))
        .collect();
    let times: Vec<&str> = lines
        .iter()
        .filter_map(|l| l["timestamp"].as_str())
        .collect();
    let finished = m["finished"].as_bool().unwrap_or(false);
    let blocks = || {
        said.iter()
            .flat_map(|l| l["message"]["content"].as_array().into_iter().flatten())
    };
    let s = |v: &Value| v.as_str().map(str::to_string);
    Child {
        id,
        parent_call: s(&m["toolUseId"]),
        name: s(&m["description"]).unwrap_or_else(|| "Subagent".into()),
        kind: s(&m["agentType"]),
        model: said.iter().rev().find_map(|l| s(&l["message"]["model"])),
        running: !finished,
        background: m["requestShape"].as_str() == Some("background"),
        started_ms: times.first().and_then(|t| iso_to_ms(t)),
        finished_ms: times.last().filter(|_| finished).and_then(|t| iso_to_ms(t)),
        calls: blocks()
            .filter(|b| b["type"].as_str() == Some("tool_use"))
            .filter_map(|b| s(&b["id"]))
            .collect(),
        texts: blocks()
            .filter(|b| b["type"].as_str() == Some("text"))
            .filter_map(|b| s(&b["text"]))
            .collect(),
        ..Child::default()
    }
}

fn key(thread_id: &str) -> String {
    format!("lineage:{thread_id}")
}

/// What was last read for a thread.
pub fn stored(store: &Store, thread_id: &str) -> Option<Lineage> {
    store
        .kv_get(&key(thread_id))
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok())
}

/// Keep what was read; whether it changed.
pub fn store(store: &Store, thread_id: &str, lineage: &Lineage) -> Result<bool> {
    if stored(store, thread_id).as_ref() == Some(lineage) {
        return Ok(false);
    }
    store.kv_set(&key(thread_id), &serde_json::to_string(lineage)?)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/server");
    const SESSION: &str = "a1ba490d-5359-4bfc-a174-265fd7496167";
    const AGENT: &str = "a685e604dab9a82d4";

    /// A config dir with the session recorded on the server on 2026-12-04 (Haiku 5.5, a
    /// turn that ran one subagent).
    fn session(name: &str) -> (std::path::PathBuf, Session) {
        let root = std::env::temp_dir().join(format!(
            "flotilla-lineage-{name}-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        let project = root.join("claude/projects/-work");
        let subagents = project.join(SESSION).join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        std::fs::copy(
            format!("{DATA}/{SESSION}.jsonl"),
            project.join(format!("{SESSION}.jsonl")),
        )
        .unwrap();
        for f in [
            format!("agent-{AGENT}.jsonl"),
            format!("agent-{AGENT}.meta.json"),
        ] {
            std::fs::copy(
                format!("{DATA}/{SESSION}/subagents/{f}"),
                subagents.join(&f),
            )
            .unwrap();
        }
        let s = Session {
            id: SESSION.into(),
            file: project.join(format!("{SESSION}.jsonl")),
        };
        (root, s)
    }

    #[test]
    fn reads_a_sessions_subagents_on_the_server() {
        let (root, s) = session("read");
        let l = read(&s);
        assert_eq!(
            l.subagents,
            [Child {
                id: AGENT.into(),
                parent_call: Some("toolu_01BjUMa7gSrCY9F5YK2P8BKh".into()),
                name: "Count to three".into(),
                kind: Some("general-purpose".into()),
                model: Some("claude-haiku-5-5".into()),
                running: false,
                background: false,
                started_ms: iso_to_ms("2026-12-04T20:05:44.332Z"),
                finished_ms: iso_to_ms("2026-12-04T20:05:45.268Z"),
                calls: vec![],
                texts: vec!["1 2 3".into()],
                ..Child::default()
            }]
        );
        // One still running, its meta being written, and a line half written: what's whole.
        let dir = s.subagents();
        std::fs::write(
            dir.join("agent-b2.meta.json"),
            r#"{"agentType":"Explore","description":"Look around","toolUseId":"toolu_2","requestShape":"background"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("agent-b2.jsonl"),
            concat!(
                r#"{"type":"user","timestamp":"2026-12-04T20:06:00.000Z"}"#,
                "\n",
                r#"{"type":"assistant","timestamp":"2026-12-04T20:06:01.000Z","message":{"model":"claude-haiku-5-5","content":[{"type":"tool_use","id":"toolu_3"}]}}"#,
                "\n",
                r#"{"type":"assistant","timest"#
            ),
        )
        .unwrap();
        std::fs::write(dir.join("agent-c3.meta.json"), r#"{"agentType":"#).unwrap();
        let l = read(&s);
        assert_eq!(l.subagents.len(), 2);
        let b = &l.subagents[1];
        assert_eq!(
            (
                b.name.as_str(),
                b.running,
                b.background,
                b.finished_ms,
                b.calls.as_slice()
            ),
            (
                "Look around",
                true,
                true,
                None,
                ["toolu_3".to_string()].as_slice()
            )
        );
        assert_eq!(b.started_ms, iso_to_ms("2026-12-04T20:06:00.000Z"));
        // No subagents folder: none.
        let none = Session {
            id: "other".into(),
            file: s.project().join("other.jsonl"),
        };
        assert_eq!(read(&none), Lineage::default());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keeps_and_reports_changes() {
        let store = Store::open_in_memory().unwrap();
        let l = Lineage {
            subagents: vec![Child {
                id: "a".into(),
                ..Default::default()
            }],
        };
        assert!(store_fn(&store, &l));
        assert!(!store_fn(&store, &l));
        assert_eq!(stored(&store, "t1"), Some(l));
    }

    fn store_fn(s: &Store, l: &Lineage) -> bool {
        store(s, "t1", l).unwrap()
    }
}
