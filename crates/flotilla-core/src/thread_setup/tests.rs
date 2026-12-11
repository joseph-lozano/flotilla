use super::*;
use crate::store::{Thread, ThreadState};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A folder of its own for a test, removed after it.
struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p =
            std::env::temp_dir().join(format!("flotilla-thread-setup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn script(label: &str, command: &str, secs: u64) -> Script {
    Script {
        label: label.into(),
        command: command.into(),
        timeout: Duration::from_secs(secs),
    }
}

fn status(running: bool, exit_code: Option<i64>, stdout: &str) -> CommandStatus {
    CommandStatus {
        running,
        exit_code,
        stdout: stdout.into(),
        stderr: String::new(),
        stdout_next_offset: None,
        stderr_next_offset: None,
        oom_killed: false,
        signal: None,
    }
}

fn m(rest: &str) -> String {
    format!("{MARK}{rest}\n")
}

fn has(cmd: &str) -> bool {
    std::process::Command::new("bash")
        .args(["-c", &format!("command -v {cmd}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// The chain's tools as a VM has them: GNU `timeout`, and `tail` that follows a process.
fn gnu_tools() -> bool {
    std::process::Command::new("bash")
        .args([
            "-c",
            "true & p=$!; wait $p; timeout 5 tail -n 0 -f --pid=$p /dev/null",
        ])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Run `command` with bash in `home` (its HOME and folder), returning its stdout and exit code.
fn bash(home: &Path, command: &str) -> (String, Option<i32>) {
    let out = std::process::Command::new("bash")
        .args(["-c", command])
        .current_dir(home)
        .env("HOME", home)
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into(),
        out.status.code(),
    )
}

#[test]
fn marks_are_read_across_reads_and_after_a_line_without_its_newline() {
    let scripts = [
        script("npm ci", "npm ci", 60),
        script(".agents/setup", "x", 60),
    ];
    let mut f = Follow::new("bx_1", 7, &scripts);
    let start = m("start 0");
    // A mark split across two reads.
    let (a, b) = start.split_at(6);
    let look = f.fold(&status(true, None, &format!("$ npm ci\n{a}")));
    assert_eq!(look.started, Vec::<usize>::new());
    let look = f.fold(&status(true, None, &format!("{b}added 3 packages")));
    assert_eq!(look.started, [0]);
    assert_eq!(f.step(), Some("npm ci"));
    // The script's last line has no newline: the end mark follows it on the same line.
    let look = f.fold(&status(
        true,
        None,
        &format!(
            "{}$ .agents/setup\n{}Compiling\n",
            m("end 0 0 0"),
            m("start 1")
        ),
    ));
    assert_eq!((look.started, look.end), (vec![1], None));
    assert_eq!(f.step(), Some(".agents/setup"));
    let look = f.fold(&status(false, Some(0), &format!("done{}", m("end 1 0 0"))));
    assert_eq!(look.end, Some(Ok(())));
    // The marks never show in the output.
    assert_eq!(
        f.output,
        "$ npm ci\nadded 3 packages$ .agents/setup\nCompiling\ndone"
    );
}

#[test]
fn a_failure_keeps_its_scripts_output_and_how_it_ended() {
    let scripts = [
        script("npm ci", "npm ci", 60),
        script(".agents/setup", "x", 60),
    ];
    let mut f = Follow::new("bx_1", 7, &scripts);
    f.fold(&status(
        true,
        None,
        &format!("{}ok\n{}", m("start 0"), m("end 0 0 0")),
    ));
    let look = f.fold(&status(
        false,
        Some(2),
        &format!("{}error: boom\n{}", m("start 1"), m("end 1 2 0")),
    ));
    let failure = look.end.unwrap().unwrap_err();
    assert_eq!(
        failure,
        ScriptFailure {
            label: ".agents/setup".into(),
            exit_code: Some(2),
            timed_out: false,
            output: "error: boom\n".into(),
        }
    );
    assert_eq!(failure.summary(), "Setup failed (exit 2) at .agents/setup");
    let row = f.row(Some(&Err(failure)));
    assert_eq!(
        (row.state.as_str(), row.exit_code, row.step.as_deref()),
        ("failed", Some(2), Some(".agents/setup"))
    );
    assert!(row.finished_at.is_some());

    // Timed out: no exit code, as when Flotilla stopped it.
    let mut f = Follow::new("bx_1", 7, &scripts);
    let look = f.fold(&status(
        false,
        Some(124),
        &format!("{}{}", m("start 0"), m("end 0 124 1")),
    ));
    let failure = look.end.unwrap().unwrap_err();
    assert_eq!((failure.exit_code, failure.timed_out), (None, true));
    assert_eq!(f.row(Some(&Err(failure))).state, "timed_out");

    // Stopped without saying how its script ended.
    let mut f = Follow::new("bx_1", 7, &scripts);
    let look = f.fold(&status(false, None, &format!("{}half", m("start 0"))));
    let failure = look.end.unwrap().unwrap_err();
    assert_eq!(
        (
            failure.label.as_str(),
            failure.exit_code,
            failure.output.as_str()
        ),
        ("npm ci", None, "half")
    );
}

#[test]
fn the_chain_runs_each_script_in_order_and_stops_at_a_failure() {
    if !gnu_tools() {
        eprintln!("skipped: no GNU `timeout` and `tail` here");
        return;
    }
    let home = Tmp::new();
    let scripts = [
        script("first", "echo one; printf 'no newline'", 60),
        script("second", "echo two >&2; exit 3", 60),
        script("third", "echo never", 60),
    ];
    let (out, code) = bash(home.path(), &chain(&scripts));
    assert_eq!(code, Some(3));
    let mut f = Follow::new("bx_1", 7, &scripts);
    let look = f.fold(&status(false, Some(3), &out));
    assert_eq!(look.started, [0, 1]);
    let failure = look.end.unwrap().unwrap_err();
    assert_eq!(
        (
            failure.label.as_str(),
            failure.exit_code,
            failure.output.as_str()
        ),
        ("second", Some(3), "two\n")
    );
    let file = |p: &str| std::fs::read_to_string(home.path().join(p)).unwrap();
    assert_eq!(
        file(".cache/flotilla/logs/thread-setup.log"),
        "$ first\none\nno newline$ second\ntwo\n"
    );
    assert!(
        file(".cache/flotilla/setup.status")
            .starts_with("Setup failed (exit 3) at second. Its output: "),
        "{}",
        file(".cache/flotilla/setup.status")
    );

    let (out, code) = bash(home.path(), &chain(&scripts[..1]));
    assert_eq!(code, Some(0));
    let mut f = Follow::new("bx_1", 7, &scripts[..1]);
    assert_eq!(f.fold(&status(false, Some(0), &out)).end, Some(Ok(())));
    assert!(file(".cache/flotilla/setup.status").starts_with("Setup finished."));
}

#[test]
fn a_script_past_its_time_is_stopped_and_says_so() {
    if !gnu_tools() {
        eprintln!("skipped: no GNU `timeout` and `tail` here");
        return;
    }
    let home = Tmp::new();
    let scripts = [
        script("slow", "sleep 30", 1),
        script("next", "echo never", 60),
    ];
    let started = Instant::now();
    let (out, _) = bash(home.path(), &chain(&scripts));
    assert!(started.elapsed() < Duration::from_secs(15));
    let mut f = Follow::new("bx_1", 7, &scripts);
    let failure = f
        .fold(&status(false, Some(124), &out))
        .end
        .unwrap()
        .unwrap_err();
    assert_eq!((failure.label.as_str(), failure.timed_out), ("slow", true));
    assert_eq!(failure.summary(), "Setup timed out at slow");
}

#[test]
fn the_agent_waits_on_the_lock_the_chain_holds_until_it_ends() {
    if !gnu_tools() || !has("flock") {
        eprintln!("skipped: no GNU `timeout` and `tail`, or no `flock`, here");
        return;
    }
    let home = Tmp::new();
    // A script that leaves something running (its output still open) holds up neither the
    // chain nor the lock.
    let scripts = [script("build", "sleep 30 & sleep 2; echo built", 60)];
    let launch = launcher(&chain(&scripts));
    let h = home.path().to_path_buf();
    let run = std::thread::spawn(move || bash(&h, &launch));
    sleep(Duration::from_millis(700));
    let (still, _) = bash(home.path(), &WAIT_COMMAND.replace("-w 590", "-w 0"));
    assert_eq!(still.trim(), "Setup is still running.");
    let started = Instant::now();
    let (said, _) = bash(home.path(), WAIT_COMMAND);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(said.starts_with("Setup finished."), "{said}");
    let (out, code) = run.join().unwrap();
    assert_eq!(code, Some(0));
    assert!(out.contains("built"), "{out}");
}

/// A stand-in for boat running one setup chain in VM `bx_1` (process 7): each read of the
/// command answers the next of `reads` (the last again once they're all read). Returns its base
/// URL and the requests it saw.
fn boat_running_setup(reads: Vec<Value>) -> (String, Arc<Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        let mut next = 0;
        for mut conn in listener.incoming().flatten() {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head, body_len) = loop {
                let n = conn.read(&mut chunk).unwrap_or(0);
                buf.extend_from_slice(&chunk[..n]);
                if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..end]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    break (head, end + 4 + len);
                }
                if n == 0 {
                    break (String::new(), 0);
                }
            };
            while buf.len() < body_len {
                match conn.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let line = head.lines().next().unwrap_or_default().to_string();
            log.lock().unwrap().push(line.clone());
            let body = if line.starts_with("POST /api/v1/sandboxes/bx_1/commands ") {
                json!({"processId": 7})
            } else if line.starts_with("GET /api/v1/sandboxes/bx_1/commands/7?") {
                let r = reads[next.min(reads.len() - 1)].clone();
                next += 1;
                r
            } else {
                json!({"id": "bx_1", "state": "running"})
            };
            let body = body.to_string();
            let _ = write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, seen)
}

fn read(running: bool, exit_code: Option<i64>, stdout: &str) -> Value {
    json!({"running": running, "exitCode": exit_code, "stdout": stdout, "stderr": ""})
}

fn thread(id: &str) -> Thread {
    Thread {
        id: id.into(),
        environment_id: None,
        environment_name: None,
        title: "t".into(),
        sandbox_id: Some("bx_1".into()),
        conversation_id: None,
        provider: "claude-code".into(),
        model: "haiku".into(),
        effort: None,
        fast: false,
        state: ThreadState::Running,
        keep_running: false,
        archive_after: None,
        last_stopped_at: None,
        data_expired_at: None,
        created_at: now_iso(),
        updated_at: now_iso(),
        branch: Some("add-x".into()),
        repo_project_id: None,
        base_sha: None,
    }
}

fn boat(base: &str) -> BoatClient {
    BoatClient::with_base("key".into(), base, &format!("{base}/provider-models")).unwrap()
}

#[test]
fn a_setup_done_within_the_wait_is_one_stage_per_script() {
    let (base, seen) = boat_running_setup(vec![
        read(
            true,
            None,
            &format!("$ npm ci\n{}added\n{}", m("start 0"), m("end 0 0 0")),
        ),
        read(
            false,
            Some(0),
            &format!("$ .agents/setup\n{}built\n{}", m("start 1"), m("end 1 0 0")),
        ),
    ]);
    let scripts = [
        script("npm ci", "npm ci", 60),
        script(".agents/setup", "x", 60),
    ];
    let mut stages = Vec::new();
    let waited = run(
        &boat(&base),
        "bx_1",
        "flotilla",
        &scripts,
        Duration::from_secs(30),
        &mut |l| stages.push(l.to_string()),
    );
    assert!(matches!(waited, Waited::Ended(Ok(()))), "{waited:?}");
    assert_eq!(stages, ["npm ci", ".agents/setup"]);
    // One command for the whole chain, under the lock.
    let posts: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("POST"))
        .cloned()
        .collect();
    assert_eq!(posts.len(), 1, "{posts:?}");
}

#[test]
fn a_setup_past_the_wait_goes_on_and_its_failure_is_recorded() {
    let (base, _) = boat_running_setup(vec![
        read(true, None, &format!("$ npm ci\n{}added\n", m("start 0"))),
        read(
            true,
            None,
            &format!(
                "{}$ .agents/setup\n{}Compiling",
                m("end 0 0 0"),
                m("start 1")
            ),
        ),
        read(
            false,
            Some(2),
            &format!(" x\nerror: boom\n{}", m("end 1 2 0")),
        ),
    ]);
    let boat = boat(&base);
    let dir = Tmp::new();
    let store = Store::open(&dir.path().join("flotilla.db")).unwrap();
    store.insert_thread(&thread("t1")).unwrap();
    let scripts = [
        script("npm ci", "npm ci", 60),
        script(".agents/setup", "x", 60),
    ];
    let mut stages = Vec::new();
    let waited = run(
        &boat,
        "bx_1",
        "flotilla",
        &scripts,
        Duration::ZERO,
        &mut |l| stages.push(l.to_string()),
    );
    let Waited::Running(follow) = waited else {
        panic!("{waited:?}")
    };
    assert_eq!(stages, ["npm ci"]);
    // The thread shows it running, and its agent is told.
    going_on(&store, "t1", &follow).unwrap();
    let row = agents::hook_run(&store, Hook::Setup, "t1")
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.state.as_str(), row.step.as_deref()),
        ("running", Some("npm ci"))
    );
    assert!(running(&store, "t1", "bx_1"));
    assert!(!running(&store, "t1", "bx_other"));

    let notified = std::sync::atomic::AtomicUsize::new(0);
    let ours = follow_to_end(&boat, &store, "t1", follow, &|| {
        notified.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    assert!(ours);
    assert!(notified.load(std::sync::atomic::Ordering::Relaxed) > 0);
    let row = agents::hook_run(&store, Hook::Setup, "t1")
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.state.as_str(), row.exit_code, row.step.as_deref()),
        ("failed", Some(2), Some(".agents/setup"))
    );
    assert!(row.finished_at.is_some());
    assert!(!running(&store, "t1", "bx_1"));
    // As a failure within the wait would be: the header's "Setup failed at …".
    let failure = crate::setup::thread_setup_failure(&store, "t1")
        .unwrap()
        .unwrap();
    assert_eq!(failure.summary(), "Setup failed (exit 2) at .agents/setup");
    assert_eq!(failure.output, "Compiling x\nerror: boom\n");
}

#[test]
fn a_follower_whose_row_was_taken_over_stops_without_writing() {
    let (base, _) = boat_running_setup(vec![read(
        false,
        Some(0),
        &format!("{}{}", m("start 0"), m("end 0 0 0")),
    )]);
    let dir = Tmp::new();
    let store = Store::open(&dir.path().join("flotilla.db")).unwrap();
    store.insert_thread(&thread("t1")).unwrap();
    let scripts = [script("npm ci", "npm ci", 60)];
    let follow = Follow::new("bx_1", 7, &scripts);
    // Try again started setup over: another process holds the row.
    let mut other = Follow::new("bx_1", 8, &scripts).row(None);
    other.output = "theirs".into();
    agents::save(&store, Hook::Setup, "t1", Some(&other)).unwrap();
    assert!(!follow_to_end(&boat(&base), &store, "t1", follow, &|| {}));
    assert_eq!(
        agents::hook_run(&store, Hook::Setup, "t1").unwrap(),
        Some(other)
    );
}

#[test]
fn a_setup_followed_when_flotilla_quit_is_marked_as_such() {
    let store = Store::open_in_memory().unwrap();
    let scripts = [script(".agents/setup", "x", 60)];
    let mut row = Follow::new("bx_1", 7, &scripts).row(None);
    row.started_at = "2026-01-01T00:00:00.000Z".into();
    agents::save(&store, Hook::Setup, "t1", Some(&row)).unwrap();
    agents::interrupt_stale_hooks(&store, "2026-06-01T00:00:00.000Z").unwrap();
    let row = agents::hook_run(&store, Hook::Setup, "t1")
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "failed");
    assert!(row.output.contains("Flotilla quit"), "{}", row.output);
    assert!(!running(&store, "t1", "bx_1"));
    let failure = crate::setup::thread_setup_failure(&store, "t1")
        .unwrap()
        .unwrap();
    assert_eq!(failure.label, ".agents/setup");
    assert!(failure.output.contains("thread-setup.log"));
}

#[test]
fn the_agents_wait_command_is_the_one_its_note_gives() {
    assert!(AGENT_NOTE.contains(WAIT_COMMAND));
    assert!(AGENT_NOTE.contains(LOG));
    assert!(WAIT_COMMAND.contains(&format!("-w {AGENT_WAIT_SECONDS} {LOCK}")));
    assert!(WAIT_COMMAND.contains(STATUS));
}

#[test]
fn a_vm_stays_up_for_a_setup_that_goes_on() {
    use crate::boat::Ttl;
    use crate::lifecycle::idle_ttl;
    let store = Store::open_in_memory().unwrap();
    let t = thread("t1");
    store.insert_thread(&t).unwrap();
    let idle = idle_ttl(&store, &t);
    assert_ne!(idle, Ttl::Seconds(crate::setup::RUN_TTL_SECONDS));
    let scripts = [script(".agents/setup", "x", 60)];
    let follow = Follow::new("bx_1", 7, &scripts);
    going_on(&store, "t1", &follow).unwrap();
    // A turn's end, or a sync, sets this: not the idle stop while setup runs.
    assert_eq!(
        idle_ttl(&store, &t),
        Ttl::Seconds(crate::setup::RUN_TTL_SECONDS)
    );
    // Keep running still wins.
    let kept = Thread {
        keep_running: true,
        ..t.clone()
    };
    assert_eq!(idle_ttl(&store, &kept), Ttl::Never);
    agents::save(&store, Hook::Setup, "t1", Some(&follow.row(Some(&Ok(()))))).unwrap();
    assert_eq!(idle_ttl(&store, &t), idle);
}

#[test]
fn a_chain_that_exits_0_is_done_even_if_its_last_mark_got_lost() {
    let scripts = [script("npm ci", "npm ci", 60)];
    let mut f = Follow::new("bx_1", 7, &scripts);
    let look = f.fold(&status(false, Some(0), &format!("{}added\n", m("start 0"))));
    assert_eq!(look.end, Some(Ok(())));
}

#[test]
fn setup_needs_flock_and_says_so() {
    let l = launcher("true");
    assert!(l.contains("command -v flock"), "{l}");
    assert!(l.contains("setup needs flock"), "{l}");
    assert!(!l.contains("else exec bash"), "{l}");
}

#[test]
fn a_row_cleared_or_taken_over_is_never_written_back() {
    let store = Store::open_in_memory().unwrap();
    let scripts = [script("npm ci", "npm ci", 60)];
    let f = Follow::new("bx_1", 7, &scripts);
    going_on(&store, "t1", &f).unwrap();
    let mut row = f.row(None);
    row.output = "more".into();
    assert!(save_ours(&store, "t1", &f, &row).unwrap());
    // Try again (or the thread's deletion) cleared it.
    agents::save(&store, Hook::Setup, "t1", None).unwrap();
    assert!(!save_ours(&store, "t1", &f, &row).unwrap());
    assert_eq!(agents::hook_run(&store, Hook::Setup, "t1").unwrap(), None);
    // A later start's row.
    let later = Follow::new("bx_1", 8, &scripts);
    going_on(&store, "t1", &later).unwrap();
    assert!(!save_ours(&store, "t1", &f, &row).unwrap());
    assert_eq!(
        agents::hook_run(&store, Hook::Setup, "t1")
            .unwrap()
            .unwrap()
            .pid,
        8
    );
}

/// The threads `done` was called for by background follows (`follow_in_background`).
static DONE: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn done(_: &BoatClient, _: &Store, thread_id: &str, _: &str) {
    DONE.lock().unwrap().push(thread_id.to_string());
}

fn was_done(thread_id: &str) -> bool {
    DONE.lock().unwrap().iter().any(|t| t == thread_id)
}

#[test]
fn a_background_follow_records_the_end_and_puts_the_auto_stop_back() {
    let (base, _) = boat_running_setup(vec![read(
        false,
        Some(0),
        &format!("{}built\n{}", m("start 0"), m("end 0 0 0")),
    )]);
    let dir = Tmp::new();
    let store = Store::open(&dir.path().join("flotilla.db")).unwrap();
    store.insert_thread(&thread("bg-done")).unwrap();
    let scripts = [script(".agents/setup", "x", 60)];
    let follow = Follow::new("bx_1", 7, &scripts);
    going_on(&store, "bg-done", &follow).unwrap();
    follow_in_background(&boat(&base), &store, "bg-done", follow, None, done);
    let started = Instant::now();
    while !was_done("bg-done") {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "it never ended"
        );
        sleep(Duration::from_millis(100));
    }
    let row = agents::hook_run(&store, Hook::Setup, "bg-done")
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "done");
}

#[test]
fn an_old_follow_whose_setup_was_started_again_leaves_the_auto_stop_alone() {
    // The old chain runs on a while, then ends.
    let (base, _) = boat_running_setup(vec![
        read(true, None, &format!("{}building\n", m("start 0"))),
        read(true, None, "more\n"),
        read(false, Some(0), &m("end 0 0 0")),
    ]);
    let dir = Tmp::new();
    let store = Store::open(&dir.path().join("flotilla.db")).unwrap();
    store.insert_thread(&thread("bg-old")).unwrap();
    let scripts = [script(".agents/setup", "x", 60)];
    let old = Follow::new("bx_1", 7, &scripts);
    going_on(&store, "bg-old", &old).unwrap();
    follow_in_background(&boat(&base), &store, "bg-old", old, None, done);
    // Try again: a new setup, with its own row.
    let new = Follow::new("bx_1", 8, &scripts);
    going_on(&store, "bg-old", &new).unwrap();
    sleep(Duration::from_secs(5));
    assert!(!was_done("bg-old"));
    let row = agents::hook_run(&store, Hook::Setup, "bg-old")
        .unwrap()
        .unwrap();
    assert_eq!((row.pid, row.state.as_str()), (8, "running"));
}

#[test]
fn a_follow_that_cant_go_on_in_the_background_is_marked_failed_not_left_running() {
    let store = Store::open_in_memory().unwrap();
    store.insert_thread(&thread("bg-mem")).unwrap();
    let scripts = [script(".agents/setup", "x", 60)];
    let follow = Follow::new("bx_1", 7, &scripts);
    going_on(&store, "bg-mem", &follow).unwrap();
    let base = "http://127.0.0.1:9/api/v1";
    follow_in_background(&boat(base), &store, "bg-mem", follow, None, done);
    let row = agents::hook_run(&store, Hook::Setup, "bg-mem")
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "failed");
    assert!(!running(&store, "bg-mem", "bx_1"));
    let failure = crate::setup::thread_setup_failure(&store, "bg-mem")
        .unwrap()
        .unwrap();
    assert!(
        failure.output.contains("couldn't follow setup"),
        "{}",
        failure.output
    );
    assert!(was_done("bg-mem"));
}
