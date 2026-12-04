//! Where Claude Code keeps a conversation's sessions on the server, for what reads them there:
//! its context and the account's limits (`crate::meter`), its subagents (`crate::lineage`),
//! what it spent (`crate::spend`) and its built-in skills (`crate::mentions`).
//!
//! Claude Code keeps each session's transcript in its config dir at
//! `projects/<working folder, each character but a letter or digit made '-'>/<session>.jsonl`,
//! and that session's subagents' beside it, in `<session>/subagents/`. Every conversation on the
//! server has a working folder of its own ([`super::ServerAgents::work_dir`]), so its folder
//! under `projects/` holds its sessions and no one else's, though the config dir is shared.

use std::path::{Path, PathBuf};

/// One Claude Code session's transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    /// `<projects folder>/<id>.jsonl`.
    pub file: PathBuf,
}

impl Session {
    /// The folder of its conversation's working folder: every session of that conversation
    /// (and their subagents), and nothing else.
    pub fn project(&self) -> &Path {
        self.file.parent().unwrap_or_else(|| Path::new("."))
    }

    /// Its subagents' records: `agent-<id>.jsonl`, and `agent-<id>.meta.json` for each.
    pub fn subagents(&self) -> PathBuf {
        self.project().join(&self.id).join("subagents")
    }
}

/// The name Claude Code gives a working folder's folder under `projects/`.
pub fn project_name(work: &Path) -> String {
    work.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// A session id that can only name a file in its folder.
fn safe(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Session `id`'s transcript, in the config dir `config`, for the working folder `work`: in
/// that folder's own, or else in whichever has it (Claude Code shortens a long path's name its
/// own way). None before it has written one.
pub fn find(config: &Path, work: &Path, id: &str) -> Option<Session> {
    if !safe(id) {
        return None;
    }
    let projects = config.join("projects");
    let name = format!("{id}.jsonl");
    let own = projects.join(project_name(work)).join(&name);
    let file = if own.is_file() {
        own
    } else {
        std::fs::read_dir(&projects)
            .ok()?
            .flatten()
            .map(|e| e.path().join(&name))
            .find(|f| f.is_file())?
    };
    Some(Session {
        id: id.to_string(),
        file,
    })
}

/// The newest transcript of any conversation in the config dir `config`.
pub fn newest(config: &Path) -> Option<PathBuf> {
    std::fs::read_dir(config.join("projects"))
        .ok()?
        .flatten()
        .filter_map(|d| std::fs::read_dir(d.path()).ok())
        .flatten()
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .max()
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_session_by_its_working_folder_or_anywhere() {
        let root = std::env::temp_dir().join(format!(
            "flotilla-sessions-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        let work = root.join("server-agents/server-1/work");
        // As Claude Code named it in a real run.
        assert_eq!(
            project_name(Path::new("/tmp/scratch-cc/work/server-abc_1/work")),
            "-tmp-scratch-cc-work-server-abc-1-work"
        );
        let config = root.join("claude");
        let own = config.join("projects").join(project_name(&work));
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("s1.jsonl"), "{}\n").unwrap();
        let s = find(&config, &work, "s1").unwrap();
        assert_eq!(s.project(), own);
        assert_eq!(s.subagents(), own.join("s1/subagents"));
        // Under a name of Claude Code's own.
        let other = config.join("projects/-shortened-1234");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("s2.jsonl"), "{}\n").unwrap();
        assert_eq!(find(&config, &work, "s2").unwrap().project(), other);
        assert_eq!(find(&config, &work, "s3"), None);
        assert_eq!(find(&config, &work, "../s1"), None);
        assert!(newest(&config).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }
}
