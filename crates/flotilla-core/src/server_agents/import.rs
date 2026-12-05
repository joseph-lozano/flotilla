//! `flotilla import` for the agents on the server: a database's threads come with their agents'
//! conversations (`server-agents/<conversation>/`) and Claude Code's sessions for them
//! (`server-agents/claude/projects/…`), so each agent carries on where it was, and its usage,
//! context, spend and subagents read as before.
//!
//! Claude Code names a session's folder under `projects/` after the absolute path it ran in,
//! which is another on the new machine. Its `--resume` finds a session by id in any folder
//! there (Claude Code 2.1, tried with the whole folder moved: it resumed, and wrote on to the
//! session where it was), and so does [`super::sessions::find`]. Each conversation's sessions
//! are put under the name its new path gives all the same, where Claude Code would have put
//! them. Nothing in them is rewritten: the paths they record are what happened.
//!
//! Only those come. Claude Code's sign-in, settings and skills don't: the server has its own.

use super::{dir_beside, read_meta, safe_id, sessions};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// What came of the agents' folder.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Imported {
    /// Conversations copied.
    pub conversations: usize,
    /// Of those, the ones whose Claude Code sessions came too.
    pub sessions: usize,
    /// Conversations already here (the same database imported before), kept as they are: the
    /// copy here may have gone on since.
    pub kept: usize,
    /// Conversations that didn't copy whole, and were left out.
    pub failed: Vec<String>,
}

/// The conversations on a server (`server-…`) that the threads in database `db` have and
/// whose folder isn't beside it, in `server-agents/`. Those threads' agents would start over:
/// the import is refused while the whole folder is missing (see `flotilla import`).
pub fn missing(db: &Path) -> crate::Result<Vec<String>> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut st = conn.prepare(
        "SELECT conversation_id FROM threads WHERE conversation_id IS NOT NULL ORDER BY conversation_id",
    )?;
    let ids = st
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let dir = dir_beside(db);
    Ok(ids
        .into_iter()
        .filter(|c| super::owns(c) && (!safe_id(c) || read_meta(&dir, c).is_none()))
        .collect())
}

/// Copy the agents' conversations beside database `source` (another Flotilla's) into the
/// folder beside `target`, with their Claude Code sessions. Never changes the source.
pub fn import(source: &Path, target: &Path) -> Imported {
    let mut got = Imported::default();
    let from = dir_beside(source);
    let to = dir_beside(&std::path::absolute(target).unwrap_or_else(|_| target.to_path_buf()));
    let mut names: Vec<String> = std::fs::read_dir(&from)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| safe_id(n))
        .collect();
    names.sort();
    for id in names {
        let Some(meta) = read_meta(&from, &id) else {
            continue;
        };
        let dest = to.join(&id);
        if dest.exists() {
            got.kept += 1;
            continue;
        }
        // Made whole beside it, then moved in: a cut-off copy is never taken for one.
        let part = to.join(format!(".importing-{id}"));
        let _ = std::fs::remove_dir_all(&part);
        let copied = copy_tree(&from.join(&id), &part).and_then(|()| std::fs::rename(&part, &dest));
        if copied.is_err() {
            let _ = std::fs::remove_dir_all(&part);
            got.failed.push(id);
            continue;
        }
        got.conversations += 1;
        let Some(found) = meta
            .session
            .as_deref()
            .and_then(|s| sessions::find(&from.join("claude"), &from.join(&id).join("work"), s))
        else {
            continue;
        };
        let into = to
            .join("claude")
            .join("projects")
            .join(sessions::project_name(&dest.join("work")));
        if copy_tree(found.project(), &into).is_ok() {
            got.sessions += 1;
        }
    }
    got
}

/// Copy the folder `from` into `to`: its folders and files, not links, and no file already
/// there.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (kind, there) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy_tree(&entry.path(), &there)?;
        } else if kind.is_file() && !there.exists() {
            std::fs::copy(entry.path(), &there)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use serde_json::json;
    use std::path::PathBuf;

    /// A conversation's folder as the agents leave it, for thread `thread`, with Claude Code's
    /// session `session` under the name of the path it ran in, `ran_in`.
    fn conversation(dir: &Path, id: &str, thread: &str, session: &str, ran_in: &str) {
        let conv = dir.join(id);
        std::fs::create_dir_all(conv.join("work/.claude/skills/x")).unwrap();
        std::fs::write(conv.join("work/.claude/skills/x/SKILL.md"), "x").unwrap();
        std::fs::write(
            conv.join("meta.json"),
            json!({"vm": {"thread_id": thread, "sandbox_id": "bx_1", "repo": null},
                "provider": "claude-code", "session": session})
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            conv.join("events.jsonl"),
            format!(
                "{}\n",
                json!({"id": format!("{id}.p1"), "type": "prompt", "timestamp": 1,
                    "data": {"prompt": "hi", "status": "finished"}})
            ),
        )
        .unwrap();
        let project = dir
            .join("claude/projects")
            .join(sessions::project_name(Path::new(ran_in)));
        std::fs::create_dir_all(project.join(session).join("subagents")).unwrap();
        std::fs::write(project.join(format!("{session}.jsonl")), "{}\n").unwrap();
        std::fs::write(
            project.join(session).join("subagents/agent-a.jsonl"),
            "{}\n",
        )
        .unwrap();
    }

    fn thread(id: &str, conversation: Option<&str>) -> crate::store::Thread {
        crate::store::Thread {
            id: id.into(),
            environment_id: None,
            environment_name: None,
            title: "t".into(),
            sandbox_id: Some(format!("bx_{id}")),
            conversation_id: conversation.map(str::to_string),
            provider: "claude-code".into(),
            model: "haiku".into(),
            effort: None,
            fast: false,
            state: crate::store::ThreadState::Idle,
            keep_running: false,
            archive_after: None,
            last_stopped_at: None,
            data_expired_at: None,
            created_at: crate::util::now_iso(),
            updated_at: crate::util::now_iso(),
            branch: None,
            repo_project_id: None,
            base_sha: None,
        }
    }

    #[test]
    fn conversations_and_their_sessions_move_under_the_new_paths_name() {
        let root: PathBuf =
            std::env::temp_dir().join(format!("flotilla-agents-import-{}", uuid::Uuid::new_v4()));
        let (mac_db, box_db) = (root.join("mac/flotilla.db"), root.join("box/flotilla.db"));
        {
            let mac = Store::open(&mac_db).unwrap();
            mac.insert_thread(&thread("t1", Some("server-a"))).unwrap();
            mac.insert_thread(&thread("t2", Some("server-gone")))
                .unwrap();
            // From before agents ran on the server: nothing of it is beside the database.
            mac.insert_thread(&thread("t3", Some("conv_boat"))).unwrap();
        }
        let (from, to) = (dir_beside(&mac_db), dir_beside(&box_db));
        // Without the folder, every conversation on the server is missing.
        assert_eq!(missing(&mac_db).unwrap(), ["server-a", "server-gone"]);
        // Run on the Mac, under its own path.
        conversation(
            &from,
            "server-a",
            "t1",
            "s-a",
            "/Users/me/Library/Application Support/Flotilla/server-agents/server-a/work",
        );
        // One already on the box, from an earlier import, gone on since.
        conversation(&from, "server-b", "t9", "s-b", "/Users/me/x/server-b/work");
        std::fs::create_dir_all(to.join("server-b")).unwrap();
        std::fs::write(to.join("server-b/events.jsonl"), "newer\n").unwrap();
        // Claude Code's own files on the Mac don't come.
        std::fs::write(from.join("claude/.claude.json"), "{}").unwrap();
        std::fs::write(from.join("claude/settings.json"), "{}").unwrap();
        assert_eq!(missing(&mac_db).unwrap(), ["server-gone"]);

        let got = import(&mac_db, &box_db);
        assert_eq!(
            got,
            Imported {
                conversations: 1,
                sessions: 1,
                kept: 1,
                failed: vec![]
            }
        );
        assert!(to.join("server-a/events.jsonl").is_file());
        assert!(to.join("server-a/work/.claude/skills/x/SKILL.md").is_file());
        assert_eq!(
            std::fs::read_to_string(to.join("server-b/events.jsonl")).unwrap(),
            "newer\n"
        );
        assert!(!to.join("claude/.claude.json").exists());
        assert!(!to.join("claude/settings.json").exists());
        // Under the name Claude Code gives the box's path, with its subagents.
        let work = std::path::absolute(&to).unwrap().join("server-a/work");
        let own = to
            .join("claude/projects")
            .join(sessions::project_name(&work));
        assert!(own.join("s-a.jsonl").is_file());
        assert!(own.join("s-a/subagents/agent-a.jsonl").is_file());
        let found = sessions::find(&to.join("claude"), &work, "s-a").unwrap();
        assert_eq!(found.project(), own);
        // The source is as it was.
        assert!(from.join("server-a/events.jsonl").is_file());
        // Again: nothing more comes, nothing is overwritten.
        let again = import(&mac_db, &box_db);
        assert_eq!((again.conversations, again.kept), (0, 2));
        let _ = std::fs::remove_dir_all(&root);
    }
}
