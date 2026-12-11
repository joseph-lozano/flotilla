//! A project thread's setup as it starts: the project's scripts, then the repo's
//! `.agents/setup`, run in the thread's VM as one chain ([`chain`]) that Flotilla follows.
//!
//! The first prompt waits for setup only up to [`WAIT`]. If setup is done by then, nothing is
//! different: each script was a stage on the start card, and a failure is on the thread's
//! header. If it isn't, the prompt goes anyway and setup goes on in the VM. Flotilla keeps
//! following it in the background ([`follow_to_end`]), showing it on the thread as a row
//! (`agents::Hook::Setup`) and recording a failure or timeout as it would have
//! (`setup::set_thread_setup_failure`). Meanwhile its agent is told ([`AGENT_NOTE`]).
//!
//! Why one chain in the VM rather than one command per script from Flotilla: the rest of setup
//! still runs, in order and within its time limits, if Flotilla quits or restarts meanwhile;
//! and one lock covers all of it. The chain holds [`LOCK`] with `flock` from its first script
//! to its end, however it ends (a lock dies with its process), so the agent waits for setup
//! with [`WAIT_COMMAND`], which gives up after [`AGENT_WAIT_SECONDS`] whatever happens to
//! Flotilla. Scripts don't inherit the lock (`flock -o`), so a daemon a script leaves running
//! doesn't keep holding it.

use crate::agents::{self, Hook, HookRun};
use crate::boat::{BoatClient, CommandStatus};
use crate::setup::{ScriptFailure, sh_quote};
use crate::store::Store;
use crate::util::now_iso;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long a thread's first prompt waits for its setup. A setup with nothing to do (an update
/// whose installs and builds are cached) is done well within it, so its start doesn't change;
/// one still going at 15 s is doing real work (installing, building) that takes minutes, which
/// the agent can spend reading the repo and planning instead of waiting. 15 s is also about as
/// long as a start can pause on one stage before it looks stuck.
pub const WAIT: Duration = Duration::from_secs(15);

/// The lock the chain holds in the VM while setup runs.
pub const LOCK: &str = "~/.cache/flotilla/setup.lock";
/// How setup ended, in a line, once it has. It says setup stopped before it finished until the
/// chain writes its end, so one cut short (its VM restarted) doesn't read as running.
pub const STATUS: &str = "~/.cache/flotilla/setup.status";
/// Every script's output, in order (`.agents/setup`'s is in `setup.log` too).
pub const LOG: &str = "~/.cache/flotilla/logs/thread-setup.log";
/// How long [`WAIT_COMMAND`] waits: under the agent's 600 s limit on one command.
pub const AGENT_WAIT_SECONDS: u32 = 590;
/// What the agent runs to wait for setup: it prints how setup ended, or that it's still
/// running after [`AGENT_WAIT_SECONDS`].
pub const WAIT_COMMAND: &str = "if flock -s -w 590 ~/.cache/flotilla/setup.lock true; then cat ~/.cache/flotilla/setup.status; else echo 'Setup is still running.'; fi";

/// What the launcher says in a VM without `flock`.
const NO_FLOCK: &str = "'flotilla: setup needs flock (util-linux) in the VM'";
/// How the chain marks a script's start and end in its output: a line of its own, starting
/// with a unit separator no script prints.
const MARK: &str = "\u{1f}flotilla-setup ";
/// How much of the output to keep for the thread's row, and for a failure.
const OUTPUT_CHARS: usize = 2000;
/// How long command reads may keep failing before Flotilla stops following.
const LOOK_GRACE: Duration = Duration::from_secs(30);
/// Beyond the scripts' own limits (which the chain enforces): Flotilla stops following then.
const LIMIT_MARGIN: Duration = Duration::from_secs(120);

/// What a thread's run of its setup adds to the row when Flotilla quit while following it.
pub const QUIT_NOTE: &str = "\n(Flotilla quit while it followed setup. Setup may have gone on in the VM: its output is in ~/.cache/flotilla/logs/thread-setup.log.)";

/// What the agent is told, in its system prompt, on a turn that starts while setup is running.
pub const AGENT_NOTE: &str = "\
# Setup is still running

The project's setup (its setup scripts, then the repo's `.agents/setup`) was still running in \
the VM when this turn started: Flotilla sent your prompt without waiting for it to finish. \
Until it's done, dependencies may be missing and builds half done. Its output so far is in \
~/.cache/flotilla/logs/thread-setup.log. Reading and editing code needn't wait, but before you \
install, build, test or run anything, wait for setup with this command (as one vm_bash call, \
with timeout_seconds 600): it prints how setup ended, or \"Setup is still running.\" after \
about 10 minutes, and then you run it again.

    if flock -s -w 590 ~/.cache/flotilla/setup.lock true; then cat ~/.cache/flotilla/setup.status; else echo 'Setup is still running.'; fi

If setup failed, its output says why: fix what your task needs, and tell the user.";

/// One script of a thread's setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// What it's called on the start card and in a failure: `npm ci`, `.agents/setup`.
    pub label: String,
    /// The shell line it runs (for `bash -lc`).
    pub command: String,
    /// It's stopped after this long.
    pub timeout: Duration,
}

/// The bash script that runs `scripts` in order from the repo's folder, each with its time
/// limit, stopping at the first that fails. Each script's output (stdout and stderr together)
/// goes to [`LOG`], which `tail --pid` copies to the chain's own output until the script ends;
/// around each, a [`MARK`] line says which started and how it ended (`end <i> <exit code> <1 if
/// it timed out>`). [`STATUS`] says how it ended.
///
/// Not `script | tee`: a pipe stays open while anything the script left running (a daemon, a
/// watcher) holds it, and `tee` would wait for that, holding up setup until its time limit.
/// boat itself doesn't wait for such leftovers, and neither does the chain.
pub fn chain(scripts: &[Script]) -> String {
    let mut s = format!(
        "log={LOG}; status={STATUS}\n\
         mkdir -p ~/.cache/flotilla/logs\n\
         : > \"$log\"\n\
         echo 'Setup stopped before it finished.' > \"$status\"\n\
         step() {{\n  \
           printf '$ %s\\n' \"$2\" | tee -a \"$log\"\n  \
           printf '{m}start %s\\n' \"$1\"\n  \
           s=$SECONDS\n  \
           from=$(( $(wc -c < \"$log\") + 1 ))\n  \
           timeout -k 10 \"$3\" bash -lc \"$4\" < /dev/null >> \"$log\" 2>&1 &\n  \
           p=$!\n  \
           tail -c \"+$from\" -f --pid=\"$p\" \"$log\"\n  \
           wait \"$p\"\n  \
           code=$?\n  \
           t=0\n  \
           if [ \"$code\" -ge 124 ] && [ $((SECONDS - s)) -ge \"$3\" ]; then t=1; fi\n  \
           printf '{m}end %s %s %s\\n' \"$1\" \"$code\" \"$t\"\n  \
           if [ \"$code\" != 0 ]; then\n    \
             if [ \"$t\" = 1 ]; then echo \"Setup timed out at $2. Its output: $log\" > \"$status\"\n    \
             else echo \"Setup failed (exit $code) at $2. Its output: $log\" > \"$status\"; fi\n    \
             exit \"$code\"\n  \
           fi\n\
         }}\n",
        m = MARK.replace('\u{1f}', "\\037"),
    );
    for (i, sc) in scripts.iter().enumerate() {
        s.push_str(&format!(
            "step {i} {} {} {}\n",
            sh_quote(&sc.label),
            sc.timeout.as_secs().max(1),
            sh_quote(&sc.command)
        ));
    }
    s.push_str("echo \"Setup finished. Its output: $log\" > \"$status\"\n");
    s
}

/// The command (for boat's detached exec, from the repo's folder) that runs [`chain`] holding
/// [`LOCK`] until it ends. Setup needs `flock` (util-linux, in every Debian and Ubuntu image):
/// without it no script runs, and the start says why, as a setup that failed at its first
/// script. Running without the lock instead would leave the agent's [`WAIT_COMMAND`] nothing
/// to wait on.
pub fn launcher(chain: &str) -> String {
    let inner = format!(
        "mkdir -p ~/.cache/flotilla\n\
         command -v flock > /dev/null 2>&1 || {{ echo {NO_FLOCK} >&2; exit 127; }}\n\
         exec flock -o {LOCK} bash -c {}",
        sh_quote(chain)
    );
    format!("bash -lc {}", sh_quote(&inner))
}

/// What one look at the chain found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// The scripts that started since the last look, by index.
    pub started: Vec<usize>,
    /// Setup ended: all done, or how it failed.
    pub end: Option<Result<(), ScriptFailure>>,
    /// Its output, step or end changed (the row needs saving).
    pub changed: bool,
}

/// A thread's setup chain running in its VM, as Flotilla follows it.
#[derive(Debug, Clone)]
pub struct Follow {
    pub sandbox: String,
    pub pid: i64,
    pub started_at: String,
    labels: Vec<String>,
    limit: Duration,
    started: Instant,
    out_at: u64,
    err_at: u64,
    /// Output not yet a whole line that may hold the start of a mark.
    pending: String,
    /// The script running, by index.
    current: Option<usize>,
    /// How many ended well.
    ok: usize,
    /// The end of the running script's output, for a failure.
    tail: String,
    /// The end of everything it printed, for the row.
    pub output: String,
    failing_since: Option<Instant>,
}

impl Follow {
    /// Start `scripts` in the VM. A failure to start says so as the first script's.
    pub fn start(
        boat: &BoatClient,
        sandbox: &str,
        dir: &str,
        scripts: &[Script],
    ) -> Result<Follow, ScriptFailure> {
        let label = scripts.first().map(|s| s.label.clone()).unwrap_or_default();
        let pid = boat
            .exec_detached(sandbox, &launcher(&chain(scripts)), Some(dir))
            .map_err(|e| ScriptFailure {
                label,
                exit_code: None,
                timed_out: false,
                output: e.to_string(),
            })?;
        Ok(Follow::new(sandbox, pid, scripts))
    }

    fn new(sandbox: &str, pid: i64, scripts: &[Script]) -> Follow {
        Follow {
            sandbox: sandbox.to_string(),
            pid,
            started_at: now_iso(),
            labels: scripts.iter().map(|s| s.label.clone()).collect(),
            limit: scripts.iter().map(|s| s.timeout).sum::<Duration>() + LIMIT_MARGIN,
            started: Instant::now(),
            out_at: 0,
            err_at: 0,
            pending: String::new(),
            current: None,
            ok: 0,
            tail: String::new(),
            output: String::new(),
            failing_since: None,
        }
    }

    /// The script it's at (the running one, or the next to start).
    pub fn step(&self) -> Option<&str> {
        self.labels
            .get(self.current.unwrap_or(self.ok))
            .map(String::as_str)
    }

    pub fn label(&self, i: usize) -> &str {
        self.labels.get(i).map(String::as_str).unwrap_or_default()
    }

    fn failure(&self, exit_code: Option<i64>, timed_out: bool, why: &str) -> ScriptFailure {
        let mut output = self.tail.clone();
        output.push_str(why);
        agents::keep_end(&mut output, OUTPUT_CHARS);
        ScriptFailure {
            label: self.step().unwrap_or(agents::SETUP).to_string(),
            exit_code,
            timed_out,
            output,
        }
    }

    fn print(&mut self, text: &str) {
        self.tail.push_str(text);
        self.output.push_str(text);
        agents::keep_end(&mut self.tail, OUTPUT_CHARS);
        agents::keep_end(&mut self.output, OUTPUT_CHARS);
    }

    /// Fold the chain's stdout into what's known, mark by mark. `flush`: it has ended, so a
    /// last line without its newline counts too.
    fn absorb(&mut self, text: &str, flush: bool, look: &mut Look) {
        self.pending.push_str(text);
        while let Some(nl) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=nl).collect();
            self.line(&line, look);
        }
        if flush || !self.pending.contains('\u{1f}') {
            let rest = std::mem::take(&mut self.pending);
            if !rest.is_empty() {
                self.line(&rest, look);
            }
        }
    }

    fn line(&mut self, line: &str, look: &mut Look) {
        let Some(at) = line.find(MARK) else {
            self.print(line);
            return;
        };
        // A script's last line without its newline: the mark follows it.
        self.print(&line[..at]);
        let words: Vec<&str> = line[at + MARK.len()..].split_whitespace().collect();
        match words.as_slice() {
            ["start", i] => {
                if let Ok(i) = i.parse() {
                    self.current = Some(i);
                    self.tail.clear();
                    look.started.push(i);
                    look.changed = true;
                }
            }
            ["end", i, code, timed] => {
                let (Ok(i), Ok(code)) = (i.parse::<usize>(), code.parse::<i64>()) else {
                    return;
                };
                look.changed = true;
                self.current = Some(i);
                if code == 0 {
                    self.ok = i + 1;
                    self.current = None;
                    if self.ok >= self.labels.len() && look.end.is_none() {
                        look.end = Some(Ok(()));
                    }
                } else if look.end.is_none() {
                    let timed_out = *timed == "1";
                    look.end = Some(Err(self.failure(
                        (!timed_out).then_some(code),
                        timed_out,
                        "",
                    )));
                }
            }
            _ => {}
        }
    }

    /// Fold one read of the command into what's known.
    fn fold(&mut self, st: &CommandStatus) -> Look {
        let mut look = Look::default();
        let before = self.output.len();
        agents::read_past(&mut self.out_at, &mut self.err_at, st);
        self.absorb(&st.stdout, !st.running, &mut look);
        // The chain's own errors (scripts' stderr is in their stdout).
        if !st.stderr.is_empty() {
            self.print(&st.stderr);
        }
        if look.end.is_none() && !st.running && st.exit_code == Some(0) {
            // Its last end mark got lost: the chain exits non-zero on every failure.
            look.end = Some(Ok(()));
        } else if look.end.is_none() && !st.running {
            // It ended without saying how the script it was at did: stopped, or out of memory.
            let why = if st.oom_killed {
                "\n(It ran out of memory.)"
            } else {
                ""
            };
            look.end = Some(Err(self.failure(
                st.exit_code.filter(|c| *c != 0),
                false,
                why,
            )));
        }
        look.changed |= self.output.len() != before || look.end.is_some();
        look
    }

    /// Read what the chain did since the last look.
    pub fn look(&mut self, boat: &BoatClient) -> Look {
        if self.started.elapsed() > self.limit {
            let _ = boat.stop_command(&self.sandbox, self.pid);
            return Look {
                end: Some(Err(self.failure(None, true, ""))),
                changed: true,
                ..Look::default()
            };
        }
        match boat.command_status(&self.sandbox, self.pid, self.out_at, self.err_at) {
            Ok(st) => {
                self.failing_since = None;
                self.fold(&st)
            }
            Err(e) => {
                // The VM stopped (the user stopped or archived the thread, or it was deleted):
                // nothing more will run.
                let gone = match boat.get_sandbox(&self.sandbox) {
                    Ok(sb) => !sb.is_up(),
                    Err(e) => e.status() == Some(404),
                };
                if gone {
                    return Look {
                        end: Some(Err(self.failure(
                            None,
                            false,
                            "\n(The VM stopped before setup finished.)",
                        ))),
                        changed: true,
                        ..Look::default()
                    };
                }
                let since = *self.failing_since.get_or_insert_with(Instant::now);
                if since.elapsed() > LOOK_GRACE {
                    return Look {
                        end: Some(Err(self.failure(
                            None,
                            false,
                            &format!("\n(Flotilla couldn't follow setup any more: {e})"),
                        ))),
                        changed: true,
                        ..Look::default()
                    };
                }
                Look::default()
            }
        }
    }

    /// The thread's row for it: `state` `running`, or how it ended.
    pub fn row(&self, end: Option<&Result<(), ScriptFailure>>) -> HookRun {
        let (state, exit_code) = match end {
            None => ("running", None),
            Some(Ok(())) => ("done", Some(0)),
            Some(Err(f)) if f.timed_out => ("timed_out", None),
            Some(Err(f)) => ("failed", f.exit_code),
        };
        HookRun {
            sandbox: self.sandbox.clone(),
            pid: self.pid,
            started_at: self.started_at.clone(),
            state: state.into(),
            exit_code,
            output: self.output.clone(),
            out_at: self.out_at,
            err_at: self.err_at,
            step: self.step().map(str::to_string),
            finished_at: end.map(|_| now_iso()),
        }
    }
}

/// How the first wait went.
#[derive(Debug)]
pub enum Waited {
    /// Setup ended within it: all done, or how it failed.
    Ended(Result<(), ScriptFailure>),
    /// Still running when the time was up.
    Running(Follow),
}

/// Start `scripts` in the VM and follow them up to `wait`, calling `stage` with each script's
/// label as it starts (the first as it's started).
pub fn run(
    boat: &BoatClient,
    sandbox: &str,
    dir: &str,
    scripts: &[Script],
    wait: Duration,
    stage: &mut dyn FnMut(&str),
) -> Waited {
    let Some(first) = scripts.first() else {
        return Waited::Ended(Ok(()));
    };
    stage(&first.label);
    let mut follow = match Follow::start(boat, sandbox, dir, scripts) {
        Ok(f) => f,
        Err(failure) => return Waited::Ended(Err(failure)),
    };
    let until = Instant::now() + wait;
    loop {
        sleep(Duration::from_millis(500));
        let look = follow.look(boat);
        for i in look.started.iter().filter(|i| **i > 0) {
            stage(follow.label(*i));
        }
        if let Some(end) = look.end {
            return Waited::Ended(end);
        }
        if Instant::now() >= until {
            return Waited::Running(follow);
        }
    }
}

/// Whether `thread_id`'s setup row is still this run's (not one a later start replaced, nor
/// gone with the thread).
fn still_ours(store: &Store, thread_id: &str, f: &Follow) -> bool {
    store.thread(thread_id).ok().flatten().is_some()
        && agents::hook_run(store, Hook::Setup, thread_id)
            .ok()
            .flatten()
            .is_some_and(|r| r.pid == f.pid && r.sandbox == f.sandbox)
}

/// Show `follow` on the thread as running (its first prompt is going without it).
pub fn going_on(store: &Store, thread_id: &str, follow: &Follow) -> crate::Result<()> {
    agents::save(store, Hook::Setup, thread_id, Some(&follow.row(None)))
}

/// Write `row` as `thread_id`'s setup only if the row is still `follow`'s, in one statement (a
/// Try again or the thread's deletion may clear it at any moment). Whether it did.
fn save_ours(
    store: &Store,
    thread_id: &str,
    follow: &Follow,
    row: &HookRun,
) -> crate::Result<bool> {
    store.kv_replace_run(
        &agents::key(Hook::Setup, thread_id),
        &serde_json::to_string(row)?,
        &follow.sandbox,
        follow.pid,
    )
}

/// `f`, tried again a few times while the database is busy (another connection writing).
fn retried<T>(mut f: impl FnMut() -> crate::Result<T>) -> crate::Result<T> {
    let mut tries = 0;
    loop {
        match f() {
            Err(e) if tries < 5 => {
                tries += 1;
                eprintln!("[setup] couldn't save a thread's setup, trying again: {e}");
                sleep(Duration::from_millis(500));
            }
            r => return r,
        }
    }
}

/// Record how `follow` ended (`end`), if its row is still its own. Whether it was.
fn finish(
    store: &Store,
    thread_id: &str,
    follow: &Follow,
    end: &Result<(), ScriptFailure>,
) -> bool {
    let row = follow.row(Some(end));
    if !retried(|| save_ours(store, thread_id, follow, &row)).unwrap_or(false) {
        return false;
    }
    if let Err(failure) = end {
        let _ = retried(|| crate::setup::set_thread_setup_failure(store, thread_id, Some(failure)));
    }
    true
}

/// Follow a setup the first prompt didn't wait for to its end, keeping the thread's row up to
/// date, then record how it ended as a start's setup does. `notify` is called when the row
/// changes, at most every couple of seconds while only its output does. Stops, writing
/// nothing more, if a later start took the row over or the thread is gone. Returns whether it
/// ended still the row's owner (so the VM's auto-stop is its to put back).
pub fn follow_to_end(
    boat: &BoatClient,
    store: &Store,
    thread_id: &str,
    mut follow: Follow,
    notify: &dyn Fn(),
) -> bool {
    let mut told = Instant::now();
    loop {
        sleep(Duration::from_secs(1));
        let look = follow.look(boat);
        if !still_ours(store, thread_id, &follow) {
            return false;
        }
        if let Some(end) = look.end {
            let ours = finish(store, thread_id, &follow, &end);
            notify();
            return ours;
        }
        if look.changed {
            if let Ok(false) = save_ours(store, thread_id, &follow, &follow.row(None)) {
                return false;
            }
            if !look.started.is_empty() || told.elapsed() > Duration::from_secs(2) {
                notify();
                told = Instant::now();
            }
        }
    }
}

/// What a follow that can't go on does with the VM once its row is settled: the caller puts
/// its auto-stop back (`lifecycle`'s `reset_ttl`), given the thread and the VM.
pub type Done = fn(&BoatClient, &Store, &str, &str);

/// Follow `follow` to its end on a thread of its own, with its own connection to `store`'s
/// database, calling `done` if it ends still the row's owner. If it can't (a database in
/// memory, one that won't open again, no thread to be had), the row is marked failed here
/// rather than left running until a restart.
pub fn follow_in_background(
    boat: &BoatClient,
    store: &Store,
    thread_id: &str,
    follow: Follow,
    notify: Option<crate::lifecycle::Progress>,
    done: Done,
) {
    let give_up = |follow: &Follow, why: &str| {
        let end = Err(follow.failure(
            None,
            false,
            &format!("\n(Flotilla couldn't follow setup: {why})"),
        ));
        if finish(store, thread_id, follow, &end) {
            done(boat, store, thread_id, &follow.sandbox);
        }
        if let Some(f) = &notify {
            f();
        }
    };
    let Some(db) = store.path().map(std::path::Path::to_path_buf) else {
        return give_up(&follow, "its database is in memory");
    };
    let theirs = match Store::open(&db) {
        Ok(s) => s,
        Err(e) => return give_up(&follow, &e.to_string()),
    };
    // Kept to say so if the thread can't be had: `follow` goes into it.
    let stand_in = follow.clone();
    let (boat2, thread, notify2) = (boat.clone(), thread_id.to_string(), notify.clone());
    let spawned = std::thread::Builder::new()
        .name("flotilla-setup".into())
        .spawn(move || {
            let sb = follow.sandbox.clone();
            let ours = follow_to_end(&boat2, &theirs, &thread, follow, &|| {
                if let Some(f) = &notify2 {
                    f();
                }
            });
            if ours {
                done(&boat2, &theirs, &thread, &sb);
            }
        });
    if let Err(e) = spawned {
        give_up(&stand_in, &e.to_string());
    }
}

/// Whether the agent of `thread_id`, working in VM `sandbox`, should be told setup is still
/// running ([`AGENT_NOTE`]).
pub fn running(store: &Store, thread_id: &str, sandbox: &str) -> bool {
    agents::hook_run(store, Hook::Setup, thread_id)
        .ok()
        .flatten()
        .is_some_and(|r| r.state == "running" && r.sandbox == sandbox)
}

#[cfg(test)]
mod tests;
