//! What a composer offers after `/` or `@`: the skills and commands the thread's agent can run,
//! and the files in its repo, and how each goes into a prompt.
//!
//! The agent runs on the server (`crate::server_agents`), so its own skills and commands are
//! the server's, in Claude Code's config dir there (`skills/`, `commands/`), and its built-in
//! skills are those its session's transcript lists; the repo's own skills and commands, and its
//! files, are in the thread's VM (`mentions.sh`).

use crate::boat::BoatClient;
use crate::error::{Error, Result};
use crate::store::Store;
use crate::util::ellipsize;
use serde_json::Value;
use std::io::BufRead;
use std::path::{Path, PathBuf};

const SCRIPT: &str = include_str!("mentions.sh");

/// Files listed at most, so a huge repo stays quick to read and search.
pub const MAX_FILES: usize = 20_000;

/// The agent that can run what's listed.
const HARNESS: &str = "claude-code";

pub use flotilla_proto::{Entry, Mentions};

pub use flotilla_model::mentions::{file_mention, guard_slash, leads_prompt};

/// Read what a thread's agent is offered: from its VM (it must be up), the repo's own skills and
/// commands and its files (`repo`: the project's folder under ~, if any); from the server, its
/// own in Claude Code's config dir (`config`), and the built-in skills a transcript lists
/// (`transcript`: the thread's session's, or else any).
pub fn read(
    boat: &BoatClient,
    sandbox: &str,
    repo: Option<&str>,
    config: &Path,
    transcript: Option<&Path>,
) -> Result<Mentions> {
    let command = format!(
        "REPO={} MAX_FILES={MAX_FILES} bash -c {}",
        crate::setup::sh_quote(repo.unwrap_or("")),
        crate::setup::sh_quote(SCRIPT)
    );
    let res = boat.exec(sandbox, &command, None, 30)?;
    if !res.ok() {
        return Err(Error::Invalid(format!(
            "couldn't list the thread's skills and files: {}",
            ellipsize(res.stderr.trim(), 200)
        )));
    }
    Ok(with_server(parse(&res.stdout), config, transcript))
}

/// The repo's skills and commands (`in_repo`, as the VM listed them) with the server's own and
/// the built-ins, in Claude Code's order: the server's skills, the repo's, the server's
/// commands, the repo's, then the built-ins it hasn't one of already. One with a name already
/// listed is shadowed: Claude Code uses the first.
pub fn with_server(in_repo: Mentions, config: &Path, transcript: Option<&Path>) -> Mentions {
    let (repo_skills, repo_commands): (Vec<Entry>, Vec<Entry>) = in_repo
        .entries
        .into_iter()
        .filter(|e| e.harness == HARNESS)
        .partition(|e| e.kind == "skill");
    let mut all: Vec<Entry> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let lists = [
        skills(&config.join("skills")),
        repo_skills,
        commands(&config.join("commands")),
        repo_commands,
    ];
    for mut e in lists.into_iter().flatten() {
        e.shadowed = !seen.insert(e.name.clone());
        all.push(e);
    }
    let compact = entry(
        "command",
        "compact",
        "Summarise the conversation to free context",
    );
    let listed = transcript.map(built_in).unwrap_or_default();
    for e in std::iter::once(compact).chain(listed) {
        if seen.insert(e.name.clone()) {
            all.push(e);
        }
    }
    Mentions {
        entries: all,
        ..in_repo
    }
}

fn entry(kind: &str, name: &str, description: &str) -> Entry {
    Entry {
        kind: kind.into(),
        name: name.into(),
        description: description.into(),
        harness: HARNESS.into(),
        insert: format!("/{name}"),
        shadowed: false,
    }
}

/// The skills in `dir`: each `<name>/SKILL.md`, named by its folder.
fn skills(dir: &Path) -> Vec<Entry> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    folders.sort();
    folders
        .into_iter()
        .filter_map(|f| {
            let text = std::fs::read_to_string(f.join("SKILL.md")).ok()?;
            let front = front_matter(&text);
            let name = f.file_name()?.to_string_lossy().into_owned();
            (!front.hidden).then(|| entry("skill", &name, &front.description))
        })
        .collect()
}

/// The commands under `dir`: each `.md`, by its path in it (`a/b.md` is `a:b`).
fn commands(dir: &Path) -> Vec<Entry> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "md") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort();
    files
        .into_iter()
        .filter_map(|f| {
            let text = std::fs::read_to_string(&f).ok()?;
            let front = front_matter(&text);
            let rel = f.strip_prefix(dir).ok()?.with_extension("");
            let name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join(":");
            let description = if front.description.is_empty() {
                front.first_line
            } else {
                front.description
            };
            (!front.hidden).then(|| entry("command", &name, &description))
        })
        .collect()
}

/// What a skill's or command's front matter says, as `mentions.sh` reads it.
#[derive(Debug, Default, PartialEq)]
struct Front {
    description: String,
    /// `user-invocable: false`: not for the user to run.
    hidden: bool,
    /// The first line of its text that isn't a heading.
    first_line: String,
}

fn front_matter(text: &str) -> Front {
    let unquote = |s: &str| {
        let s = s.trim();
        let q = s.chars().next();
        match q {
            Some(q @ ('"' | '\'')) if s.len() >= 2 && s.ends_with(q) => {
                s[1..s.len() - 1].to_string()
            }
            _ => s.to_string(),
        }
    };
    let mut f = Front::default();
    let (mut inside, mut block) = (false, false);
    for (i, line) in text.lines().enumerate() {
        let fence = line.trim_end() == "---";
        if i == 0 && fence {
            inside = true;
            continue;
        }
        if inside {
            if fence {
                inside = false;
                continue;
            }
            // A folded or literal description goes on while it's indented.
            if block && line.starts_with([' ', '\t']) && !line.trim().is_empty() {
                let more = line.trim();
                f.description = if f.description.is_empty() {
                    more.to_string()
                } else {
                    format!("{} {more}", f.description)
                };
                continue;
            }
            block = false;
            if let Some(v) = line.strip_prefix("description:") {
                let v = v.trim();
                block = matches!(v.trim_end_matches(['-', '+']), ">" | "|");
                f.description = if block { String::new() } else { unquote(v) };
            } else if let Some(v) = line.strip_prefix("user-invocable:") {
                f.hidden |= v.trim_start().starts_with("false");
            }
            continue;
        }
        if !line.trim().is_empty() && !line.starts_with('#') {
            f.first_line = line.to_string();
            break;
        }
    }
    f.description = f.description.replace('\t', " ").replace('\r', "");
    f
}

/// Claude Code's built-in skills (they live in its binary), as the first list of skills in a
/// transcript says (`- name: what it does`, or `- name (where): …`).
fn built_in(transcript: &Path) -> Vec<Entry> {
    let Ok(f) = std::fs::File::open(transcript) else {
        return Vec::new();
    };
    let listing = std::io::BufReader::new(f)
        .lines()
        .map_while(std::result::Result::ok)
        .filter(|l| l.contains("\"skill_listing\""))
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
        .find(|v| v.pointer("/attachment/type").and_then(Value::as_str) == Some("skill_listing"));
    let Some(content) = listing
        .as_ref()
        .and_then(|v| v.pointer("/attachment/content"))
        .and_then(Value::as_str)
    else {
        return Vec::new();
    };
    content
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("- ")?;
            let end = rest.find([':', ' '])?;
            let (name, mut rest) = rest.split_at(end);
            if name.is_empty() {
                return None;
            }
            if let Some(r) = rest.strip_prefix(" (") {
                rest = &r[r.find(')')? + 1..];
            }
            let description = rest.strip_prefix(": ")?;
            Some(entry("skill", name, description))
        })
        .collect()
}

/// `mentions.sh`'s output; lines it can't read are skipped.
pub fn parse(out: &str) -> Mentions {
    let mut m = Mentions::default();
    for line in out.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("kind").and_then(Value::as_str) == Some("files") {
            m.root = v
                .get("repo")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            m.files = v
                .get("files")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        } else if let Ok(e) = serde_json::from_value::<Entry>(v)
            && !e.name.is_empty()
        {
            m.entries.push(e);
        }
    }
    m
}

fn key(thread_id: &str) -> String {
    format!("mentions:{thread_id}")
}

fn project_key(project_id: &str) -> String {
    format!("mentions:project:{project_id}")
}

/// What was last read for a thread.
pub fn stored(store: &Store, thread_id: &str) -> Option<Mentions> {
    store
        .kv_get(&key(thread_id))
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok())
}

/// What was last read in any thread of a project, for New thread's composer.
pub fn stored_for_project(store: &Store, project_id: &str) -> Option<Mentions> {
    store
        .kv_get(&project_key(project_id))
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok())
}

/// Keep what was read for a thread (and its project); whether it changed.
pub fn store(
    store: &Store,
    thread_id: &str,
    project_id: Option<&str>,
    mentions: &Mentions,
) -> Result<bool> {
    let json = serde_json::to_string(mentions)?;
    if let Some(p) = project_id {
        store.kv_set(&project_key(p), &json)?;
    }
    if store.kv_get(&key(thread_id))?.as_deref() == Some(json.as_str()) {
        return Ok(false);
    }
    store.kv_set(&key(thread_id), &json)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_script() {
        let out = r#"{"kind":"skill","name":"boat","description":"Use boat","harness":"claude-code","dir":"/home/user/.claude/skills","path":"/home/user/.claude/skills/boat/SKILL.md","insert":"/boat","shadowed":false}
{"kind":"skill","name":"sandbox","description":"Use boat","harness":"codex","dir":"/home/user/.codex/skills","path":"/x","insert":"$sandbox","shadowed":false}
not json
{"kind":"command","name":"","harness":"opencode","insert":"/"}
{"kind":"files","repo":"/home/user/app","truncated":false,"files":["src/main.rs","README.md"]}"#;
        let m = parse(out);
        assert_eq!(
            m.entries
                .iter()
                .map(|e| e.insert.as_str())
                .collect::<Vec<_>>(),
            ["/boat", "$sandbox"]
        );
        assert_eq!(m.root, "/home/user/app");
        assert_eq!(m.files, ["src/main.rs", "README.md"]);
        assert_eq!(
            parse(r#"{"kind":"files","repo":null,"truncated":false,"files":[]}"#).root,
            ""
        );
    }

    const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/server");

    #[test]
    fn lists_the_servers_own_the_repos_and_the_built_ins() {
        let root = std::env::temp_dir().join(format!(
            "flotilla-mentions-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        // Claude Code's config dir on the server, with a skill and a command of its own (as
        // in the real run recorded beside them), and one hidden from the user.
        let config = root.join("claude");
        for f in ["skills/greet/SKILL.md", "commands/ops/deploy.md"] {
            let to = config.join(f);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(format!("{DATA}/{f}"), to).unwrap();
        }
        std::fs::create_dir_all(config.join("skills/quiet")).unwrap();
        std::fs::write(
            config.join("skills/quiet/SKILL.md"),
            "---\nname: quiet\nuser-invocable: false\n---\n",
        )
        .unwrap();
        // The repo's, as the VM listed them: a skill with the server's name, and a command.
        let in_repo = parse(
            r#"{"kind":"skill","name":"greet","description":"The repo's","harness":"claude-code","dir":"/home/user/app/.claude/skills","path":"/home/user/app/.claude/skills/greet/SKILL.md","insert":"/greet","shadowed":false}
{"kind":"command","name":"test","description":"Run the tests","harness":"claude-code","insert":"/test","shadowed":false}
{"kind":"files","repo":"/home/user/app","truncated":false,"files":["README.md"]}"#,
        );
        let transcript = format!("{DATA}/a1ba490d-5359-4bfc-a174-265fd7496167.jsonl");
        let m = with_server(in_repo, &config, Some(Path::new(&transcript)));
        let shown: Vec<(&str, &str, &str, bool)> = m
            .entries
            .iter()
            .map(|e| {
                (
                    e.kind.as_str(),
                    e.insert.as_str(),
                    e.description.as_str(),
                    e.shadowed,
                )
            })
            .collect();
        assert_eq!(
            shown[..5],
            [
                ("skill", "/greet", "Say hello nicely", false),
                ("skill", "/greet", "The repo's", true),
                ("command", "/ops:deploy", "Deploy the app", false),
                ("command", "/test", "Run the tests", false),
                (
                    "command",
                    "/compact",
                    "Summarise the conversation to free context",
                    false
                ),
            ]
        );
        // Then Claude Code's built-in skills, as the session's transcript lists them: not
        // those it lists from the files above again.
        let built_in: Vec<&str> = m.entries[5..].iter().map(|e| e.name.as_str()).collect();
        assert!(built_in.contains(&"code-review") && built_in.contains(&"init"));
        assert!(!built_in.contains(&"greet") && !built_in.contains(&"ops:deploy"));
        assert!(
            m.entries
                .iter()
                .all(|e| e.harness == "claude-code" && e.name != "quiet")
        );
        assert_eq!(
            (m.root.as_str(), m.files.as_slice()),
            ("/home/user/app", ["README.md".to_string()].as_slice())
        );
        // No transcript yet: the files' and /compact.
        let m = with_server(Mentions::default(), &config, None);
        assert_eq!(m.entries.len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_front_matter_as_the_script_does() {
        let f = front_matter(
            "---\nname: x\ndescription: >-\n  Folded\n  over lines\nuser-invocable: false\n---\n# Title\n\nBody\n",
        );
        assert_eq!(
            f,
            Front {
                description: "Folded over lines".into(),
                hidden: true,
                first_line: "Body".into()
            }
        );
        assert_eq!(
            front_matter("description: 'Quoted'\n").first_line,
            "description: 'Quoted'"
        );
        assert_eq!(
            front_matter("---\ndescription: \"Quoted\"\n---\n").description,
            "Quoted"
        );
    }
}
