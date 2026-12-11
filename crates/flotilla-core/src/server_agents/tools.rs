//! The `flotilla` MCP server's tools. The `vm_*` tools run in the thread's VM, from its repo
//! folder, through boat's exec API (for now: a runner in the VM will take this over), and
//! `read_thread` reads another thread from the server's database. The hand-off tools
//! (`agent`, `delegate`, `message`, `cancel`), `new_thread` and `ask` only make a request, which
//! the engine carries out ([`super::Requested`], `crate::orchestrate`); each answers at once.
//!
//! The `vm_*` tools wake a VM that isn't running, once for a call (`Tools::on_vm`), for the
//! thread's agent, an agent another one started in its VM, and a delegate alike: they all call
//! these tools. It runs on the tool's own thread, so it builds a `Core` as the engine's actions
//! do, from the boat client and the database `Tools` already holds, and goes through
//! `Core::wake_for_agent`. A request for the engine to carry out ([`super::Requests`]) would
//! need the call to wait on the engine's poll for an answer, and a second wake path would drift
//! from the app's.

use super::mcp::Session;
use super::{Requested, Requests, ThreadVm};
use crate::boat::BoatClient;
use crate::orchestrate::Request;
use crate::setup::sh_quote;
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::HashMap;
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

/// The tools, as `tools/list` gives them: with the hand-off tools, `new_thread` and `ask`, or
/// without.
pub fn list(hand_offs: bool) -> Value {
    let mut tools = vm_tools();
    if hand_offs && let (Some(all), Value::Array(more)) = (tools.as_array_mut(), hand_off_tools()) {
        all.extend(more);
    }
    tools
}

/// What `agent` and `delegate` take.
fn start_schema() -> Value {
    json!({"type": "object", "properties": {
        "task": {"type": "string", "description": "The whole task: what to do, and what to report back. The other agent sees only this, so make it stand alone."},
        "title": {"type": "string", "description": "A short title"},
        "agent": {"type": "string", "description": "The agent to run: claude-code (the only one on this server for now). Default: yours."},
        "model": {"type": "string", "description": "Its model's id. Default: yours (for your agent), else that agent's default."}},
      "required": ["task"]})
}

fn hand_off_tools() -> Value {
    let option = json!({"anyOf": [
        {"type": "string"},
        {"type": "object", "properties": {
            "label": {"type": "string"},
            "description": {"type": "string"}},
         "required": ["label"]}]});
    json!([
        {"name": "agent", "description": "Start another agent in this same VM, working on these same files: a second opinion or review from another model, or parallel work that doesn't need ports, a database or a branch of its own. It returns at once with the agent's id; the agents you start in one turn answer together, in one message starting with [flotilla], once all of them have. Start several with one call each.",
         "inputSchema": start_schema()},
        {"name": "delegate", "description": "Start an agent in a VM of its own, with its own copy of the repo on its own branch: work that needs its own ports, database or checkout, or that runs long. It returns at once with the agent's id; its answer comes as a new message starting with [flotilla]. Ask it to commit and push its branch when you need its changes.",
         "inputSchema": start_schema()},
        {"name": "new_thread", "description": "Start a thread of its own for the user, as if they'd started it from the app: its own row in their sidebar, its own VM and branch. It isn't a hand-off: it never reports back here, and message and cancel don't reach it. Use it only when the user asks for a separate or standalone thread they'll follow themselves; for work whose result you need, use delegate. It returns at once with the thread's id and title: tell the user, and read it later with read_thread.",
         "inputSchema": {"type": "object", "properties": {
            "prompt": {"type": "string", "description": "The thread's first prompt. Its agent sees only this, not this conversation, so make it stand alone."},
            "project": {"type": "string", "description": "The project: owner/repo, or none for a blank VM. Default: this thread's."},
            "agent": {"type": "string", "description": "The agent to run: claude-code (the only one on this server for now). Default: yours."},
            "model": {"type": "string", "description": "Its model's id. Default: yours (for your agent), else that agent's default."},
            "effort": {"type": "string", "description": "One of the model's efforts. Default: yours (on your model), else the model's."},
            "machine_size": {"type": "string", "description": "small, medium, large or xl. Default: the project's, else medium."},
            "title": {"type": "string", "description": "A short title. Default: one written from the prompt."}},
          "required": ["prompt"]}},
        {"name": "message", "description": "Send an agent you started (with agent or delegate) a follow-up. Its answer comes as a new message starting with [flotilla].",
         "inputSchema": {"type": "object", "properties": {
            "to": {"type": "string", "description": "The agent's id, as agent or delegate gave it"},
            "text": {"type": "string"}},
          "required": ["to", "text"]}},
        {"name": "cancel", "description": "Stop an agent you started (with agent or delegate).",
         "inputSchema": {"type": "object", "properties": {
            "to": {"type": "string", "description": "The agent's id, as agent or delegate gave it"}},
          "required": ["to"]}},
        {"name": "ask", "description": "Ask the user to choose or confirm something before you go on: they get your question with its options in this thread, and on their phone. 1 to 3 questions, each with 2 to 4 options, the one you recommend first, and no \"Other\" (they can always write their own). Then end your turn, without asking it again in your reply: their answer comes as your next message.",
         "inputSchema": {"type": "object", "properties": {
            "questions": {"type": "array", "minItems": 1, "maxItems": crate::asks::MAX_QUESTIONS, "items": {
                "type": "object", "properties": {
                    "question": {"type": "string"},
                    "header": {"type": "string", "description": "A short label above it"},
                    "options": {"type": "array", "items": option},
                    "multi": {"type": "boolean", "description": "The user may pick several"}},
                "required": ["question", "options"]}}},
          "required": ["questions"]}},
    ])
}

fn vm_tools() -> Value {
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

/// The most times one turn's tool calls wake its VM (each a start spent), so a VM that keeps
/// stopping isn't started again and again.
pub const MAX_WAKES_PER_TURN: u32 = 3;

/// What one VM has been woken for in a turn: the calls that find it stopped take turns.
#[derive(Default)]
struct Spent {
    turn: String,
    wakes: u32,
}

/// One tool call: its session, and whether it has woken the VM already (it may once).
struct Run<'a> {
    session: &'a Session,
    woke: std::cell::Cell<bool>,
    /// The VM was started again for it: its result says so.
    restarted: std::cell::Cell<bool>,
}

impl Run<'_> {
    fn vm(&self) -> &ThreadVm {
        &self.session.vm
    }
}

/// What a result says when the VM was started again for the call: the files are on its disk, the
/// processes are gone.
pub const RESTARTED: &str = "[The VM had stopped and was started again for this call. Its files are as they were on disk, but everything that was running in it is gone: dev servers, builds, anything started with background: true. Start again what you still need.]";

pub struct Tools {
    boat: BoatClient,
    db: PathBuf,
    requests: std::sync::Arc<Requests>,
    /// The VMs a call is waking, or woke this turn, by VM: one wake at a time, so calls that
    /// find it stopped together wake it once.
    wakes: std::sync::Mutex<HashMap<String, std::sync::Arc<std::sync::Mutex<Spent>>>>,
}

impl Tools {
    pub fn new(boat: BoatClient, db: PathBuf, requests: std::sync::Arc<Requests>) -> Tools {
        Tools {
            boat,
            db,
            requests,
            wakes: Default::default(),
        }
    }

    /// Run tool `name` for `session`; `call` is the agent's id for the call, if it gave one.
    pub fn call(&self, session: &Session, name: &str, args: &Value, call: Option<&str>) -> Output {
        let vm = &session.vm;
        let run = Run {
            session,
            woke: Default::default(),
            restarted: Default::default(),
        };
        let out = match name {
            "vm_bash" => self.bash(&run, args),
            "vm_read" => self.read(&run, args),
            "vm_write" => self.write(&run, args),
            "vm_edit" => self.edit(&run, args),
            "vm_grep" => self.grep(&run, args),
            "vm_glob" => self.glob(&run, args),
            "read_thread" => self.read_thread(args),
            "new_thread" if session.hand_offs => match self.new_thread(vm, &session.turn, args) {
                Ok((request, said)) => {
                    self.requests.push(Requested {
                        thread_id: vm.thread_id.clone(),
                        request,
                        turn: session.turn.clone(),
                        call: call.map(str::to_string),
                        at: crate::util::now_ms(),
                    });
                    ok(said)
                }
                Err(why) => fail(why),
            },
            "agent" | "delegate" | "message" | "cancel" | "ask" if session.hand_offs => {
                match request(name, args) {
                    Ok((request, said)) => {
                        self.requests.push(Requested {
                            thread_id: vm.thread_id.clone(),
                            request,
                            turn: session.turn.clone(),
                            call: call.map(str::to_string),
                            at: crate::util::now_ms(),
                        });
                        ok(said)
                    }
                    Err(why) => fail(why),
                }
            }
            other => fail(format!("There's no tool called {other}")),
        };
        if run.restarted.get() {
            return Output {
                text: format!("{}\n\n{RESTARTED}", out.text.trim_end()),
                ..out
            };
        }
        out
    }

    /// Run `op` against the VM. If boat says the VM isn't running (`machine_not_running`, or it's
    /// stopping, stopped or archived), wake it once and run `op` again: the call goes on as if
    /// it hadn't stopped, and its result says it restarted. Not woken for what the user meant
    /// (their Stop VM, an archive or delete, an expired VM), nor more than once for a call or
    /// [`MAX_WAKES_PER_TURN`] times in a turn: the call fails at once, with the reason.
    /// `what`: what `op` does, for the words of a failure ("run it").
    fn on_vm<T>(
        &self,
        run: &Run,
        what: &str,
        op: impl Fn() -> Result<T, crate::error::BoatError>,
    ) -> Result<T, Output> {
        let first = match op() {
            Ok(v) => return Ok(v),
            Err(e) if self.not_running(run.vm(), &e) => e,
            Err(e) => return Err(fail(format!("Couldn't {what} in the VM: {e}"))),
        };
        if run.woke.get() {
            return Err(fail(format!(
                "The VM stopped again right after it was started again for this call, so it isn't started again for it ({first}). Try again, or tell the user."
            )));
        }
        run.woke.set(true);
        if let Err(why) = self.wake(run) {
            return Err(fail(why));
        }
        run.restarted.set(true);
        match op() {
            Ok(v) => Ok(v),
            Err(e) if self.not_running(run.vm(), &e) => Err(fail(format!(
                "The VM stopped again right after it was started again for this call, so it isn't started again for it ({e}). Try again, or tell the user."
            ))),
            Err(e) => Err(fail(format!("Couldn't {what} in the VM: {e}"))),
        }
    }

    /// Whether `e` says the VM isn't running: boat's `machine_not_running`, or any other refusal
    /// while boat has the VM stopping, stopped, archived or on its way up (not up, and not gone
    /// or failed, which a wake can't mend).
    fn not_running(&self, vm: &ThreadVm, e: &crate::error::BoatError) -> bool {
        if e.is("machine_not_running") {
            return true;
        }
        e.api().is_some()
            && e.status() != Some(404)
            && self
                .boat
                .get_sandbox(&vm.sandbox_id)
                .is_ok_and(|sb| !sb.is_up() && !matches!(sb.state.as_str(), "error" | "cancelled"))
    }

    /// Wake the call's VM through the app's own path (`Core::wake_for_agent`: `.agents/resume`,
    /// the idle auto-stop, the thread's state). It runs here, on the tool's own thread, with a
    /// `Core` of its own made as the engine makes one for each action: a boat client and the
    /// database, which both are. One wake at a time for a VM, so a call that waited finds it up.
    fn wake(&self, run: &Run) -> Result<(), String> {
        let vm = run.vm();
        let slot = self
            .wakes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(vm.sandbox_id.clone())
            .or_default()
            .clone();
        let mut spent = slot.lock().unwrap_or_else(|e| e.into_inner());
        if spent.turn != run.session.turn {
            *spent = Spent {
                turn: run.session.turn.clone(),
                wakes: 0,
            };
        }
        let store = crate::store::Store::open(&self.db).map_err(|e| {
            format!("The thread's VM isn't running, and couldn't be started again: {e}")
        })?;
        let mut core = crate::lifecycle::Core::new(self.boat.clone(), store);
        let (wakes, spent_now) = (
            spent.wakes,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let started = spent_now.clone();
        core.waking = Some(Box::new(move |_| {
            if wakes >= MAX_WAKES_PER_TURN {
                return Err(crate::error::Error::NotNow(format!(
                    "The thread's VM has been started again {MAX_WAKES_PER_TURN} times this turn and stopped each time, so it isn't started again. Tell the user."
                )));
            }
            started.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }));
        let woke = core.wake_for_agent(&vm.thread_id, &vm.sandbox_id);
        if spent_now.load(std::sync::atomic::Ordering::SeqCst) {
            spent.wakes += 1;
        }
        woke.map(|_| ())
    }

    fn exec(
        &self,
        run: &Run,
        script: &str,
        timeout: u32,
    ) -> Result<crate::boat::ExecResult, Output> {
        let vm = run.vm();
        let script = in_repo(vm.repo.as_deref(), script);
        self.on_vm(run, "run it", || {
            self.boat.exec(&vm.sandbox_id, &script, None, timeout)
        })
    }

    fn bash(&self, run: &Run, args: &Value) -> Output {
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
            let vm = run.vm();
            let script = in_repo(vm.repo.as_deref(), &script);
            return match self.on_vm(run, "start it", || {
                self.boat.exec_detached(&vm.sandbox_id, &script, None)
            }) {
                Ok(pid) => ok(format!(
                    "Started in the background (process {pid}). Its output goes to {log}: read it with vm_bash, e.g. `tail -n 50 {log}`."
                )),
                Err(o) => o,
            };
        }
        let timeout = n(args, "timeout_seconds").unwrap_or(120).clamp(1, 600) as u32;
        let script = format!("exec bash -lc {} 2>&1", sh_quote(command));
        match self.exec(run, &script, timeout) {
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

    fn read(&self, run: &Run, args: &Value) -> Output {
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
        match self.exec(run, &script, 30) {
            Err(o) => o,
            Ok(r) if r.exit_code == Some(0) => ok(clip(&r.stdout)),
            Ok(r) => fail(format!("{}{}", r.stdout, r.stderr).trim().to_string()),
        }
    }

    /// Write `bytes` to `path`, a piece at a time.
    fn put(&self, run: &Run, path: &str, bytes: &[u8]) -> Result<(), Output> {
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
            let r = self.exec(run, &script, 30)?;
            if r.exit_code != Some(0) {
                return Err(fail(format!(
                    "Couldn't write {path}: {}{}",
                    r.stdout, r.stderr
                )));
            }
        }
        Ok(())
    }

    fn write(&self, run: &Run, args: &Value) -> Output {
        let (Some(path), Some(content)) = (s(args, "path"), s(args, "content")) else {
            return fail("path and content are required");
        };
        match self.put(run, path, content.as_bytes()) {
            Ok(()) => ok(format!("Wrote {} bytes to {path}", content.len())),
            Err(o) => o,
        }
    }

    fn edit(&self, run: &Run, args: &Value) -> Output {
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
        let r = match self.exec(run, &script, 30) {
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
        match self.put(run, path, edited.as_bytes()) {
            Ok(()) => ok(format!(
                "Edited {path} ({} replacement{})",
                if all { count } else { 1 },
                if all && count != 1 { "s" } else { "" }
            )),
            Err(o) => o,
        }
    }

    fn grep(&self, run: &Run, args: &Value) -> Output {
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
        match self.exec(run, &script, 60) {
            Err(o) => o,
            Ok(r) if r.stdout.trim().is_empty() => ok("No matches"),
            Ok(r) => ok(clip(&r.stdout)),
        }
    }

    fn glob(&self, run: &Run, args: &Value) -> Output {
        let Some(pattern) = s(args, "pattern") else {
            return fail("pattern is required");
        };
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
        match self.exec(run, &script, 60) {
            Err(o) => o,
            Ok(r) if r.stdout.trim().is_empty() => ok("No files match"),
            Ok(r) => ok(clip(&r.stdout)),
        }
    }

    /// The request `new_thread` makes, its thread whole (agent, model, project and size picked
    /// as `flotilla mcp`'s `start_thread` picks them), and what the tool answers; or why not, at
    /// once, for the agent to put right.
    fn new_thread(
        &self,
        vm: &ThreadVm,
        turn: &str,
        args: &Value,
    ) -> Result<(Request, String), String> {
        use flotilla_model::new_thread as pick;
        let named = |k: &str| s(args, k).map(str::trim).filter(|v| !v.is_empty());
        let prompt = s(args, "prompt").unwrap_or("").trim().to_string();
        if prompt.is_empty() {
            return Err(
                "prompt is required: the thread's first prompt, for an agent that sees only it"
                    .into(),
            );
        }
        let store =
            crate::store::Store::open(&self.db).map_err(|e| format!("Couldn't start it: {e}"))?;
        let me = store
            .thread(&vm.thread_id)
            .map_err(|e| format!("Couldn't start it: {e}"))?
            .ok_or("Couldn't start it: this thread is gone")?;
        crate::orchestrate::thread_room(&store, &vm.thread_id, turn)?;
        let catalog = self.catalog(&store)?;
        let offered = match named("agent") {
            Some(a) => catalog
                .providers
                .iter()
                .find(|p| pick::agent_is(p, a) && super::supports(&p.key))
                .ok_or_else(|| {
                    format!(
                        "{a} can't run on this server yet: only {} can (leave agent out for your own)",
                        catalog
                            .providers
                            .iter()
                            .map(|p| p.key.as_str())
                            .collect::<Vec<_>>()
                            .join(" and ")
                    )
                })?,
            None => catalog
                .provider(&me.provider)
                .ok_or_else(|| format!("{} isn't available on this server", me.provider))?,
        };
        let models = || {
            offered
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let model = match named("model") {
            Some(m) => pick::pick_model(&catalog, Some(&offered.key), m)
                .map(|(_, m)| m)
                .ok_or_else(|| {
                    format!(
                        "No model {m:?} for {}: its models are {}",
                        offered.key,
                        models()
                    )
                })?,
            None if offered.key == me.provider => {
                pick::pick_model(&catalog, Some(&offered.key), &me.model)
                    .map(|(_, m)| m)
                    .ok_or_else(|| {
                        format!(
                            "Your model, {}, isn't offered for {} any more: name one with model (its models are {})",
                            me.model,
                            offered.key,
                            models()
                        )
                    })?
            }
            None => offered
                .default_model
                .as_deref()
                .and_then(|d| offered.models.iter().find(|m| m.id == d))
                .or_else(|| offered.models.first())
                .ok_or_else(|| format!("{} has no models", offered.key))?,
        };
        let yours = offered.key == me.provider && model.id == me.model;
        let effort = match named("effort") {
            Some(e) => pick::pick_effort(model, Some(e))?,
            None if yours => me
                .effort
                .clone()
                .filter(|e| pick::pick_effort(model, Some(e)).is_ok()),
            None => None,
        };
        let fast = yours && me.fast && model.fast_mode;
        let model = model.id.clone();
        let project = match named("project") {
            None => match &me.repo_project_id {
                Some(id) => Some(store.project(id).ok().flatten().ok_or(
                    "This thread's project was removed: name another for project, or none for a blank VM",
                )?),
                None => None,
            },
            Some(q) if ["none", "no project", "blank"].iter().any(|n| q.eq_ignore_ascii_case(n)) => None,
            Some(q) => {
                let projects = store.projects().map_err(|e| format!("Couldn't read the projects: {e}"))?;
                let names: Vec<String> = projects.iter().map(|p| p.full_name()).collect();
                let hint = if names.is_empty() {
                    "this server has no projects (leave project out, or say none, for a blank VM)".to_string()
                } else {
                    format!("this server's are {}", names.join(", "))
                };
                Some(pick::pick_project(&projects, q, &hint)?.clone())
            }
        };
        let environment = match (&project, &me.repo_project_id, &me.environment_name) {
            (Some(p), _, _) => p.environment_name.clone(),
            (None, None, Some(e)) => e.clone(),
            (None, _, _) => store
                .environments()
                .ok()
                .and_then(|es| es.into_iter().find(|e| e.is_default))
                .map(|e| e.name)
                .ok_or(
                    "This server has no default boat environment for a thread with no project",
                )?,
        };
        if store.environment(&environment).ok().flatten().is_none() {
            return Err(format!(
                "There's no boat environment {environment:?} on this server for it: name another project for project, or none for a blank VM"
            ));
        }
        let machine_type = named("machine_size")
            .map(pick::pick_machine_size)
            .transpose()?
            .map(str::to_string);
        let title = named("title").map(crate::util::one_line);
        let id = uuid::Uuid::new_v4().to_string();
        catalog
            .validate(&offered.key, &model, effort.as_deref(), fast)
            .map_err(|e| format!("Couldn't start it: {e}"))?;
        let thread = crate::lifecycle::NewThread {
            environment,
            project_id: project.as_ref().map(|p| p.id.clone()),
            provider: offered.key.clone(),
            model,
            effort,
            fast,
            title,
            machine_type,
            prompt,
            attachments: Vec::new(),
            wait_ready: false,
            on_branch: None,
            id: Some(id.clone()),
            parent: None,
            branch_tag: None,
        };
        let said = format!(
            "Started thread {id} \"{}\" ({}, {} {}). It's a thread of its own, not a hand-off: it's in the user's sidebar, and it never reports back here. Tell the user you started it, by its title{}. Read it later with read_thread {id}. If its VM can't start (boat at its limits, say), its own row shows why, with Try again.",
            crate::lifecycle::new_title(&thread),
            project
                .as_ref()
                .map(|p| p.full_name())
                .unwrap_or_else(|| "no project, a blank VM".into()),
            thread.provider,
            thread.model,
            if thread.title.is_none() {
                " (a short one written from the prompt replaces it soon)"
            } else {
                ""
            },
        );
        Ok((
            Request::NewThread {
                id,
                thread: Box::new(thread),
            },
            said,
        ))
    }

    /// The models, as the server keeps them, else from boat: only the agents that run on it.
    fn catalog(&self, store: &crate::store::Store) -> Result<crate::catalog::Catalog, String> {
        let kept = store
            .kv_get("catalog")
            .ok()
            .flatten()
            .and_then(|c| serde_json::from_str::<Value>(&c).ok());
        let raw = match kept {
            Some(v) => v,
            None => self
                .boat
                .provider_models()
                .map_err(|e| format!("Couldn't read the models: {e}"))?,
        };
        crate::catalog::Catalog::from_value(&super::offered(&raw))
            .map_err(|e| format!("Couldn't read the models: {e}"))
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

/// The request a hand-off tool or `ask` makes (with a new id), and what the tool answers; or why
/// not, for the agent to put right.
pub fn request(name: &str, args: &Value) -> Result<(Request, String), String> {
    use crate::orchestrate as orch;
    let id = uuid::Uuid::new_v4().to_string();
    let text = |k: &str| s(args, k).map(str::trim).unwrap_or("").to_string();
    match name {
        "agent" | "delegate" => {
            let task = s(args, "task").unwrap_or("").trim_end().to_string();
            if task.trim().is_empty() {
                return Err(
                    "task is required: the whole task, for an agent that sees only it".into(),
                );
            }
            let agent = text("agent");
            if !agent.is_empty() && !super::supports(&agent) {
                return Err(format!(
                    "{agent} can't run on this server yet: only claude-code can (leave agent out for your own)"
                ));
            }
            let (model, title) = (text("model"), text("title"));
            let said = orch::started_text(name, &id);
            let request = if name == "agent" {
                Request::Agent {
                    id,
                    agent,
                    model,
                    title,
                    task,
                }
            } else {
                Request::Delegate {
                    id,
                    agent,
                    model,
                    title,
                    task,
                }
            };
            Ok((request, said))
        }
        "message" => {
            let (to, body) = (text("to"), s(args, "text").unwrap_or("").to_string());
            if to.is_empty() || body.trim().is_empty() {
                return Err("to and text are required".into());
            }
            let said = format!(
                "Sent to {to}. Its answer will arrive here as a new message starting with [flotilla]."
            );
            Ok((Request::Message { id, to, text: body }, said))
        }
        "cancel" => {
            let to = text("to");
            if to.is_empty() {
                return Err("to is required: the id of the agent to stop".into());
            }
            let said = format!("Stopping {to}.");
            Ok((Request::Cancel { id, to }, said))
        }
        "ask" => {
            let questions = crate::asks::checked(questions(args)?)?;
            Ok((Request::Ask { id, questions }, ASKED.to_string()))
        }
        other => Err(format!("There's no tool called {other}")),
    }
}

/// What `ask` answers.
const ASKED: &str = "Asked: the user sees your question and its options in this conversation, and on their phone. End your turn now. Don't repeat or reword the question or its options in your reply (they'd see it twice): a few words at most, like \"Waiting for your answer.\" Don't answer it yourself or go on as if they had: their answer comes as your next message.";

/// `ask`'s questions, as its schema has them or close to it (as Claude Code's and Codex's own
/// ask tools take them): checked after (`crate::asks::checked`).
fn questions(args: &Value) -> Result<Vec<flotilla_proto::ask::Question>, String> {
    use flotilla_proto::ask::{Choice, Question};
    let one_line = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let given = match args.get("questions") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None if args.get("question").is_some() => json!([args]),
        None => Value::Null,
    };
    let Value::Array(given) = given else {
        return Err("questions is required: a list of 1 to 3 questions".into());
    };
    Ok(given
        .iter()
        .map(|q| match q {
            Value::String(text) => Question {
                header: None,
                question: text.trim().to_string(),
                options: Vec::new(),
                multi: false,
            },
            q => {
                let first = |keys: &[&str]| keys.iter().find_map(|k| q.get(*k));
                let options = q
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|os| {
                        os.iter()
                            .map(|o| match o {
                                Value::String(label) => Choice {
                                    label: one_line(Some(&json!(label))),
                                    description: None,
                                },
                                o => Choice {
                                    label: one_line(
                                        ["label", "title", "value"].iter().find_map(|k| o.get(*k)),
                                    ),
                                    description: Some(one_line(o.get("description")))
                                        .filter(|d| !d.is_empty()),
                                },
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Question {
                    header: Some(one_line(q.get("header"))).filter(|h| !h.is_empty()),
                    question: first(&["question", "title", "text"])
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    options,
                    multi: first(&["multi", "multiSelect", "multi_select", "multiple"])
                        .and_then(Value::as_bool)
                        == Some(true),
                }
            }
        })
        .collect())
}

/// The repo's own instructions for agents (`AGENTS.md`, `CLAUDE.md`), read from the VM.
pub fn repo_instructions(boat: &BoatClient, vm: &ThreadVm) -> String {
    let script = "for f in AGENTS.md CLAUDE.md; do [ -f \"$f\" ] && { printf '\\n## %s\\n\\n' \"$f\"; head -c 20000 \"$f\"; }; done; true";
    boat.exec(
        &vm.sandbox_id,
        &in_repo(vm.repo.as_deref(), script),
        None,
        20,
    )
    .ok()
    .filter(|r| r.exit_code == Some(0))
    .map(|r| r.stdout)
    .unwrap_or_default()
}

/// The folders of the repo's own that Claude Code on the server reads from its working folder:
/// skills, commands and subagents. Never settings, hooks or MCP servers.
pub const REPO_CLAUDE_DIRS: &[&str] = &[".claude/skills", ".claude/commands", ".claude/agents"];
/// The most of them copied to the server: files, and bytes in all.
const REPO_CLAUDE_FILES: usize = 500;
const REPO_CLAUDE_BYTES: usize = 8 * 1024 * 1024;

/// The repo's skills, commands and subagents, read from the VM: each regular file (symlinks
/// aren't followed) as `path\tbase64`, one a line.
pub fn repo_claude_files(boat: &BoatClient, vm: &ThreadVm) -> Vec<(String, Vec<u8>)> {
    let dirs: Vec<String> = REPO_CLAUDE_DIRS.iter().map(|d| sh_quote(d)).collect();
    let script = format!(
        "for x in {}; do [ -d \"$x\" ] && find \"$x\" -type f -size -1024k; done | head -n {REPO_CLAUDE_FILES} | \
         while IFS= read -r f; do printf '%s\\t%s\\n' \"$f\" \"$(base64 -w0 < \"$f\")\"; done; true",
        dirs.join(" ")
    );
    let Ok(out) = boat.exec(
        &vm.sandbox_id,
        &in_repo(vm.repo.as_deref(), &script),
        None,
        30,
    ) else {
        return Vec::new();
    };
    parse_repo_claude_files(&out.stdout)
}

/// [`repo_claude_files`]'s lines, keeping only what's safe to write on the server: relative
/// paths under [`REPO_CLAUDE_DIRS`], nothing but plain names in them, within the limits. The
/// VM is the agent's to change, so none of this is trusted.
pub fn parse_repo_claude_files(listing: &str) -> Vec<(String, Vec<u8>)> {
    use std::path::{Component, Path};
    let mut out = Vec::new();
    let mut total = 0;
    for line in listing.lines() {
        let Some((path, b64)) = line.split_once('\t') else {
            continue;
        };
        let safe = REPO_CLAUDE_DIRS
            .iter()
            .any(|d| path.starts_with(&format!("{d}/")))
            && path
                .split('/')
                .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
            && Path::new(path)
                .components()
                .all(|c| matches!(c, Component::Normal(_)));
        if !safe || out.len() >= REPO_CLAUDE_FILES {
            continue;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
            continue;
        };
        total += bytes.len();
        if total > REPO_CLAUDE_BYTES {
            break;
        }
        out.push((path.to_string(), bytes));
    }
    out
}
