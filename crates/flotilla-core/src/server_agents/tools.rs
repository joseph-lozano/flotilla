//! The `flotilla` MCP server's tools. The `vm_*` tools run in the thread's VM, from its repo
//! folder, through boat's exec API (for now: a runner in the VM will take this over), and
//! `read_thread` reads another thread from the server's database.

use super::Place;
use super::mcp::Session;
use crate::boat::BoatClient;
use crate::setup::sh_quote;
use base64::Engine as _;
use serde_json::{Value, json};
use std::path::PathBuf;

/// What a tool call gives back.
pub struct Output {
    pub text: String,
    pub is_error: bool,
}

fn ok(text: impl Into<String>) -> Output {
    Output {
        text: text.into(),
        is_error: false,
    }
}

fn fail(text: impl Into<String>) -> Output {
    Output {
        text: text.into(),
        is_error: true,
    }
}

/// The most of a command's output that goes back: its start and its end.
const MAX_OUTPUT: usize = 30_000;
/// A file written in pieces this big (base64), each well under a command line's limit.
const CHUNK: usize = 60_000;

/// The shell that finds the repo folder (as `mentions.sh` does) and goes into it.
fn in_repo(repo: Option<&str>, script: &str) -> String {
    let pre = format!(
        "H=$HOME; R={}; D=; \
         if [ -n \"$R\" ] && [ -d \"$H/$R/.git\" ]; then D=$H/$R; else \
         for g in \"$H\"/*/.git; do [ -e \"$g\" ] && {{ [ -z \"$D\" ] && D=${{g%/.git}} || D=MANY; }}; done; \
         [ \"$D\" = MANY ] && D=; fi; cd \"${{D:-$H}}\" || exit 97\n",
        sh_quote(repo.unwrap_or(""))
    );
    format!("bash -c {}", sh_quote(&format!("{pre}{script}")))
}

fn clip(s: &str) -> String {
    if s.len() <= MAX_OUTPUT {
        return s.to_string();
    }
    let head_end = s.floor_char_boundary(MAX_OUTPUT / 3);
    let tail_start = s.ceil_char_boundary(s.len() - MAX_OUTPUT * 2 / 3);
    format!(
        "{}\n\n[… {} bytes left out …]\n\n{}",
        &s[..head_end],
        tail_start - head_end,
        &s[tail_start..]
    )
}

fn s<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
    args.get(k).and_then(Value::as_str)
}

fn n(args: &Value, k: &str) -> Option<u64> {
    args.get(k).and_then(Value::as_u64)
}

/// The tools, as `tools/list` gives them.
pub fn list() -> Value {
    json!([
        {"name": "vm_bash", "description": "Run a shell command in the thread's VM, from the repo folder (bash -lc). Long builds and tests are fine: set timeout_seconds (up to 600). For a dev server or anything that keeps running, set background: true; its output goes to a log file you can read later.",
         "inputSchema": {"type": "object", "properties": {
            "command": {"type": "string", "description": "The command to run"},
            "description": {"type": "string", "description": "What it does, in a few words"},
            "timeout_seconds": {"type": "integer", "description": "Default 120, at most 600"},
            "background": {"type": "boolean", "description": "Start it and return at once"}},
          "required": ["command"]}},
        {"name": "vm_read", "description": "Read a file in the VM, with line numbers. Paths are relative to the repo folder unless absolute.",
         "inputSchema": {"type": "object", "properties": {
            "path": {"type": "string"},
            "offset": {"type": "integer", "description": "The first line to read (from 1)"},
            "limit": {"type": "integer", "description": "How many lines (default 2000)"}},
          "required": ["path"]}},
        {"name": "vm_write", "description": "Write a file in the VM, replacing it if it's there (folders are made as needed).",
         "inputSchema": {"type": "object", "properties": {
            "path": {"type": "string"}, "content": {"type": "string"}},
          "required": ["path", "content"]}},
        {"name": "vm_edit", "description": "Replace exact text in a file in the VM. old_string must appear exactly once, unless replace_all is set. Read the file first.",
         "inputSchema": {"type": "object", "properties": {
            "path": {"type": "string"},
            "old_string": {"type": "string"},
            "new_string": {"type": "string"},
            "replace_all": {"type": "boolean"}},
          "required": ["path", "old_string", "new_string"]}},
        {"name": "vm_grep", "description": "Search file contents in the VM with ripgrep (or grep): matching lines with their file and line number.",
         "inputSchema": {"type": "object", "properties": {
            "pattern": {"type": "string", "description": "A regular expression"},
            "path": {"type": "string", "description": "A file or folder (default: the repo)"},
            "glob": {"type": "string", "description": "Only files matching this, e.g. *.rs"},
            "ignore_case": {"type": "boolean"}},
          "required": ["pattern"]}},
        {"name": "vm_glob", "description": "List files in the VM matching a glob, e.g. src/**/*.rs.",
         "inputSchema": {"type": "object", "properties": {"pattern": {"type": "string"}},
          "required": ["pattern"]}},
        {"name": "read_thread", "description": "Read another Flotilla thread on this server by its id (the first 8 characters are enough): what was asked, what its agent said and did.",
         "inputSchema": {"type": "object", "properties": {
            "thread": {"type": "string", "description": "The thread's id"}},
          "required": ["thread"]}},
    ])
}

pub struct Tools {
    boat: BoatClient,
    db: PathBuf,
}

impl Tools {
    pub fn new(boat: BoatClient, db: PathBuf) -> Tools {
        Tools { boat, db }
    }

    pub fn call(&self, session: &Session, name: &str, args: &Value) -> Output {
        match name {
            "vm_bash" => self.bash(session, args),
            "vm_read" => self.read(session, args),
            "vm_write" => self.write(session, args),
            "vm_edit" => self.edit(session, args),
            "vm_grep" => self.grep(session, args),
            "vm_glob" => self.glob(session, args),
            "read_thread" => self.read_thread(args),
            other => fail(format!("There's no tool called {other}")),
        }
    }

    fn exec(
        &self,
        session: &Session,
        script: &str,
        timeout: u32,
    ) -> Result<crate::boat::ExecResult, Output> {
        self.boat
            .exec(
                &session.sandbox_id,
                &in_repo(session.repo.as_deref(), script),
                None,
                timeout,
            )
            .map_err(|e| fail(format!("Couldn't run it in the VM: {e}")))
    }

    fn bash(&self, session: &Session, args: &Value) -> Output {
        let Some(command) = s(args, "command").filter(|c| !c.trim().is_empty()) else {
            return fail("command is required");
        };
        if args.get("background").and_then(Value::as_bool) == Some(true) {
            let log = format!(
                "/tmp/flotilla-bg-{}.log",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            );
            let script = format!(
                "exec bash -lc {} > {} 2>&1",
                sh_quote(command),
                sh_quote(&log)
            );
            return match self.boat.exec_detached(
                &session.sandbox_id,
                &in_repo(session.repo.as_deref(), &script),
                None,
            ) {
                Ok(pid) => ok(format!(
                    "Started in the background (process {pid}). Its output goes to {log}: read it with vm_bash, e.g. `tail -n 50 {log}`."
                )),
                Err(e) => fail(format!("Couldn't start it in the VM: {e}")),
            };
        }
        let timeout = n(args, "timeout_seconds").unwrap_or(120).clamp(1, 600) as u32;
        let script = format!("exec bash -lc {} 2>&1", sh_quote(command));
        match self.exec(session, &script, timeout) {
            Err(o) => o,
            Ok(r) => {
                let mut text = clip(&format!("{}{}", r.stdout, r.stderr));
                if r.timed_out {
                    text.push_str(&format!("\n\n[stopped after {timeout} s]"));
                }
                let code = r.exit_code.unwrap_or(-1);
                if code != 0 && !r.timed_out {
                    text.push_str(&format!("\n\n[exit code {code}]"));
                }
                Output {
                    text,
                    is_error: code != 0 || r.timed_out,
                }
            }
        }
    }

    fn read(&self, session: &Session, args: &Value) -> Output {
        let Some(path) = s(args, "path") else {
            return fail("path is required");
        };
        let from = n(args, "offset").unwrap_or(1).max(1);
        let count = n(args, "limit").unwrap_or(2000).clamp(1, 5000);
        let script = format!(
            "f={}; [ -f \"$f\" ] || {{ echo \"No such file: $f\"; exit 2; }}; \
             awk -v s={from} -v n={count} 'NR>=s && NR<s+n {{ l=$0; if (length(l)>2000) l=substr(l,1,2000) \"…\"; printf \"%6d\\t%s\\n\", NR, l }}' \"$f\"; \
             t=$(wc -l < \"$f\"); [ $(({from}+{count}-1)) -lt \"$t\" ] && echo \"(… $t lines in all)\"; true",
            sh_quote(path)
        );
        match self.exec(session, &script, 30) {
            Err(o) => o,
            Ok(r) if r.exit_code == Some(0) => ok(clip(&r.stdout)),
            Ok(r) => fail(format!("{}{}", r.stdout, r.stderr).trim().to_string()),
        }
    }

    /// Write `bytes` to `path`, a piece at a time.
    fn put(&self, session: &Session, path: &str, bytes: &[u8]) -> Result<(), Output> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let pieces: Vec<&str> = if b64.is_empty() {
            vec![""]
        } else {
            b64.as_bytes()
                .chunks(CHUNK)
                .map(|c| std::str::from_utf8(c).unwrap_or(""))
                .collect()
        };
        for (i, piece) in pieces.iter().enumerate() {
            let script = if i == 0 {
                format!(
                    "f={}; mkdir -p -- \"$(dirname -- \"$f\")\" && printf %s {} | base64 -d > \"$f\"",
                    sh_quote(path),
                    sh_quote(piece)
                )
            } else {
                format!(
                    "f={}; printf %s {} | base64 -d >> \"$f\"",
                    sh_quote(path),
                    sh_quote(piece)
                )
            };
            let r = self.exec(session, &script, 30)?;
            if r.exit_code != Some(0) {
                return Err(fail(format!(
                    "Couldn't write {path}: {}{}",
                    r.stdout, r.stderr
                )));
            }
        }
        Ok(())
    }

    fn write(&self, session: &Session, args: &Value) -> Output {
        let (Some(path), Some(content)) = (s(args, "path"), s(args, "content")) else {
            return fail("path and content are required");
        };
        match self.put(session, path, content.as_bytes()) {
            Ok(()) => ok(format!("Wrote {} bytes to {path}", content.len())),
            Err(o) => o,
        }
    }

    fn edit(&self, session: &Session, args: &Value) -> Output {
        let (Some(path), Some(old), Some(new)) = (
            s(args, "path"),
            s(args, "old_string"),
            s(args, "new_string"),
        ) else {
            return fail("path, old_string and new_string are required");
        };
        if old.is_empty() {
            return fail("old_string can't be empty: use vm_write to make a file");
        }
        let script = format!(
            "f={}; [ -f \"$f\" ] || {{ echo \"No such file: $f\"; exit 2; }}; base64 -w0 -- \"$f\"",
            sh_quote(path)
        );
        let r = match self.exec(session, &script, 30) {
            Err(o) => return o,
            Ok(r) if r.exit_code != Some(0) => {
                return fail(format!("{}{}", r.stdout, r.stderr).trim().to_string());
            }
            Ok(r) => r,
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(r.stdout.trim()) else {
            return fail(format!("Couldn't read {path}"));
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return fail(format!("{path} isn't text: edit it with vm_bash instead"));
        };
        let count = text.matches(old).count();
        let all = args.get("replace_all").and_then(Value::as_bool) == Some(true);
        match count {
            0 => {
                return fail(format!(
                    "old_string isn't in {path}: read the file and copy the text exactly"
                ));
            }
            c if c > 1 && !all => {
                return fail(format!(
                    "old_string is in {path} {c} times: give more of the surrounding text, or set replace_all"
                ));
            }
            _ => {}
        }
        let edited = if all {
            text.replace(old, new)
        } else {
            text.replacen(old, new, 1)
        };
        match self.put(session, path, edited.as_bytes()) {
            Ok(()) => ok(format!(
                "Edited {path} ({} replacement{})",
                if all { count } else { 1 },
                if all && count != 1 { "s" } else { "" }
            )),
            Err(o) => o,
        }
    }

    fn grep(&self, session: &Session, args: &Value) -> Output {
        let Some(pattern) = s(args, "pattern") else {
            return fail("pattern is required");
        };
        let path = s(args, "path").unwrap_or(".");
        let i = args.get("ignore_case").and_then(Value::as_bool) == Some(true);
        let glob = s(args, "glob");
        let script = format!(
            "p={}; d={}; if command -v rg >/dev/null 2>&1; then rg --line-number --no-heading --color never {}{} -e \"$p\" -- \"$d\"; \
             else grep -rnI {}{} -e \"$p\" -- \"$d\"; fi | head -n 500",
            sh_quote(pattern),
            sh_quote(path),
            if i { "-i " } else { "" },
            glob.map(|g| format!("--glob {} ", sh_quote(g)))
                .unwrap_or_default(),
            if i { "-i " } else { "" },
            glob.map(|g| format!("--include={} ", sh_quote(g)))
                .unwrap_or_default(),
        );
        match self.exec(session, &script, 60) {
            Err(o) => o,
            Ok(r) if r.stdout.trim().is_empty() => ok("No matches"),
            Ok(r) => ok(clip(&r.stdout)),
        }
    }

    fn glob(&self, session: &Session, args: &Value) -> Output {
        let Some(pattern) = s(args, "pattern") else {
            return fail("pattern is required");
        };
        // Expanded by the shell, so only what a glob is made of.
        if pattern.is_empty()
            || !pattern
                .chars()
                .all(|c| c.is_alphanumeric() || "_./*?{},-[]~@+=".contains(c))
        {
            return fail(
                "Only letters, digits and _ . / * ? { } , - [ ] ~ @ + = may be in a glob here",
            );
        }
        let script = format!(
            "shopt -s globstar nullglob dotglob; n=0; for f in {pattern}; do printf '%s\\n' \"$f\"; n=$((n+1)); [ $n -ge 1000 ] && break; done"
        );
        match self.exec(session, &script, 60) {
            Err(o) => o,
            Ok(r) if r.stdout.trim().is_empty() => ok("No files match"),
            Ok(r) => ok(clip(&r.stdout)),
        }
    }

    fn read_thread(&self, args: &Value) -> Output {
        let Some(want) = s(args, "thread").map(str::trim).filter(|t| t.len() >= 8) else {
            return fail("thread is required: its id, or at least its first 8 characters");
        };
        let store = match crate::store::Store::open(&self.db) {
            Ok(s) => s,
            Err(e) => return fail(format!("Couldn't read the threads: {e}")),
        };
        let threads = match store.threads() {
            Ok(t) => t,
            Err(e) => return fail(format!("Couldn't read the threads: {e}")),
        };
        let found: Vec<_> = threads.iter().filter(|t| t.id.starts_with(want)).collect();
        let t = match found.as_slice() {
            [t] => *t,
            [] => return fail(format!("No thread {want} on this server")),
            _ => {
                return fail(format!(
                    "More than one thread starts with {want}: give more of its id"
                ));
            }
        };
        let messages = match store.messages(&t.id) {
            Ok(m) => m,
            Err(e) => return fail(format!("Couldn't read {}: {e}", t.id)),
        };
        let mut out = format!(
            "Thread {} \"{}\" ({}, {} {})\n",
            t.id,
            t.title,
            t.provider,
            t.model,
            t.branch
                .as_deref()
                .map(|b| format!("on {b}"))
                .unwrap_or_default()
        );
        let skip = messages.len().saturating_sub(200);
        if skip > 0 {
            out.push_str(&format!("(the first {skip} messages left out)\n"));
        }
        for m in &messages[skip..] {
            let line = match m.kind.as_str() {
                "tool" => format!(
                    "[tool {}] {}",
                    m.tool_name.as_deref().unwrap_or(""),
                    m.tool_summary.as_deref().unwrap_or("")
                ),
                kind => format!(
                    "[{kind}] {}",
                    crate::util::ellipsize(m.text.as_deref().unwrap_or(""), 4000)
                ),
            };
            out.push_str(&line);
            out.push('\n');
        }
        ok(clip(&out))
    }
}

/// The repo's own instructions for agents (`AGENTS.md`, `CLAUDE.md`), read from the VM.
pub fn repo_instructions(boat: &BoatClient, place: &Place) -> String {
    let script = "for f in AGENTS.md CLAUDE.md; do [ -f \"$f\" ] && { printf '\\n## %s\\n\\n' \"$f\"; head -c 20000 \"$f\"; }; done; true";
    boat.exec(
        &place.sandbox_id,
        &in_repo(place.repo.as_deref(), script),
        None,
        20,
    )
    .ok()
    .filter(|r| r.exit_code == Some(0))
    .map(|r| r.stdout)
    .unwrap_or_default()
}
