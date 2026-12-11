//! Agents on the server: every thread's agent (Claude Code; Codex and OpenCode come back in
//! 0.2.x) runs on the Flotilla server itself, and every tool it uses runs on a runner (the
//! thread's VM) through the server's MCP server ([`mcp`]).
//!
//! A conversation's id says it lives here ([`owns`]). A thread whose conversation was on boat,
//! from before agents ran on the server, isn't carried over: its history stays as it was, and
//! its next prompt starts a new conversation here.
//!
//! To the rest of Flotilla this looks like boat's agent API: prompts, steers and interrupts
//! go in, and the same events come out ([`ServerAgents::events_page`]), so syncing, messages,
//! asks and hand-offs work as they do for an agent in a VM. Each conversation's events are
//! kept in its own folder (`server-agents/<conversation>/`), newest version of each event
//! last, so a restart reads them back.
//!
//! The agent can't run anything on the server: Claude Code's own tools are off except the
//! ones that run nothing here (subagents, skills, web search), its settings are its own
//! (`CLAUDE_CONFIG_DIR`, so no one's hooks or plugins), and its working folder holds only the
//! repo's skills, commands and subagents, copied from the VM each turn (never its settings).
//! Its only way to touch files or run commands is the `flotilla` MCP server, which runs each
//! call in the thread's VM.
//!
//! The same MCP server hands work on and asks the user: its `agent`, `delegate`, `message`,
//! `cancel` and `ask` tools each make a request ([`Requested`]), kept here for the engine to
//! carry out ([`ServerAgents::take_requests`], `crate::orchestrate`), and answer at once. An
//! agent another one started in the thread's VM (`crate::side`, [`ServerAgents::prompt_side`])
//! is a conversation here too, on the same VM, without them: it does its task itself.
//!
//! boat doesn't see these turns, so it doesn't keep the VM up for them: while one runs, the
//! server renews its VM's auto-stop itself ([`auto_stop`]).
//!
//! A VM can still stop under a turn (boat failing or recovering the machine). A `vm_*` call that
//! finds it not running wakes it once through the app's own path (`Core::wake_for_agent`, which
//! `ensure_up` is) and goes on, and its result says the VM restarted; not for what the user
//! meant (their Stop VM, an archive, a delete, an expired VM), and not past boat's limits
//! (`tools::Tools::on_vm`).

mod api;
pub mod auto_stop;
pub use api::{
    Attachment, Conversation, EventsPage, PromptRequest, PromptResponse, PromptRun, SteerResponse,
};
mod claude;
pub mod import;
mod mcp;
pub mod sessions;
mod tools;

pub(crate) use claude::{PASSED_ENV, claude_bin};

use crate::boat::BoatClient;
use crate::error::{ApiError, BoatError};
use crate::event::{RawEvent, decode_cursor, encode_cursor, is_terminal_status};
use crate::orchestrate::Request;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Every conversation and prompt made here has an id starting with this.
pub const ID_PREFIX: &str = "server-";

/// Whether this conversation (or prompt) is one of ours.
pub fn owns(id: &str) -> bool {
    id.starts_with(ID_PREFIX)
}

/// The agents that can run on the server: Claude Code. (Codex and OpenCode come back in
/// 0.2.x, on the server too.)
pub fn supports(provider: &str) -> bool {
    provider == "claude-code"
}

/// boat's model catalog with only the agents that run on the server ([`supports`]).
pub fn offered(catalog: &Value) -> Value {
    match catalog.as_object() {
        Some(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| supports(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        None => catalog.clone(),
    }
}

/// The agents' folder for the database at `db`, beside it: each conversation's folder, and
/// Claude Code's own (`claude/`). Kept, backed up and moved with the database.
pub fn dir_beside(db: &Path) -> PathBuf {
    db.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("server-agents")
}

/// Whether `id` can only name a folder of the agents' folder (one of ours, no `/` or `..`).
fn safe_id(id: &str) -> bool {
    owns(id) && !id.contains(['/', '\\']) && !id.contains("..")
}

/// A conversation's `meta.json` in the agents' folder `dir`, if it has one.
fn read_meta(dir: &Path, id: &str) -> Option<Meta> {
    std::fs::read_to_string(dir.join(id).join("meta.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// The one [`ServerAgents`] for the database at `db` (each database is one Flotilla).
pub fn shared(db: &Path, boat: &BoatClient) -> Arc<ServerAgents> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<ServerAgents>>>> = OnceLock::new();
    let mut all = ALL
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    all.entry(db.to_path_buf())
        .or_insert_with(|| Arc::new(ServerAgents::new(db, boat.clone())))
        .clone()
}

/// A thread and its VM, where its agent's tools run (the VM is the thread's hosted runner),
/// with the repo folder in it. An MCP token is for one of these.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadVm {
    pub thread_id: String,
    pub sandbox_id: String,
    /// The project's folder under ~ in the VM, if the thread has a project.
    pub repo: Option<String>,
}

/// What's kept of a conversation besides its events.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Meta {
    vm: ThreadVm,
    provider: String,
    /// Claude Code's own session id, to resume it on the next turn.
    session: Option<String>,
    /// An agent another one started in the thread's VM (`crate::side`): it doesn't hand work
    /// on or ask the user.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    side: bool,
}

/// A request an agent made with its tools: a hand-off, or a question for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requested {
    /// The thread whose agent made it.
    pub thread_id: String,
    pub request: Request,
    /// The turn it was made in (its prompt id): the agents started in one turn answer
    /// together, and a turn starts or asks only so much.
    pub turn: String,
    /// The tool call that made it (Claude Code's id for it), which a question stands in for.
    pub call: Option<String>,
    /// When it was made (ms).
    pub at: i64,
}

/// What a new request wakes: given the thread it's for.
type OnRequest = Box<dyn Fn(&str) + Send + Sync>;

/// The requests made and not yet taken, and who to tell of a new one.
#[derive(Default)]
pub struct Requests {
    made: Mutex<Vec<Requested>>,
    on_request: Mutex<Option<OnRequest>>,
}

impl Requests {
    pub fn push(&self, r: Requested) {
        let thread = r.thread_id.clone();
        self.made.lock().unwrap_or_else(|e| e.into_inner()).push(r);
        if let Some(tell) = self
            .on_request
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            tell(&thread);
        }
    }
}

/// A turn whose agent is running now.
struct Running {
    prompt_id: String,
    stdin: Option<ChildStdin>,
    child: Arc<Mutex<Child>>,
    /// User messages written (the prompt, then each steer), and replies to them seen.
    sent: usize,
    answered: usize,
    interrupted: bool,
    /// When it last printed anything, and when it last answered.
    last_output: Instant,
    last_answer: Option<Instant>,
}

/// After an answer, how long it may stay quiet before it's taken to be done: Claude Code may
/// fold a steer into the turn it's in, answering once for both.
const QUIET_AFTER_ANSWER: Duration = Duration::from_secs(5);
/// How long a new prompt waits for a turn that's ending.
const ENDING_WAIT: Duration = Duration::from_secs(20);

struct Conv {
    id: String,
    dir: PathBuf,
    meta: Meta,
    /// Every event, its newest version, in the order they were first seen.
    events: Vec<Value>,
    index: HashMap<String, usize>,
    running: Option<Running>,
    /// The last timestamp handed out, so each new event sorts after the last.
    last_ts: i64,
}

impl Conv {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn stamp(&mut self) -> i64 {
        let now = crate::util::now_ms().max(self.last_ts + 1);
        self.last_ts = now;
        now
    }

    /// Keep this version of an event (new, or replacing the one with its id).
    fn put(&mut self, event: Value) {
        let Some(id) = event.get("id").and_then(Value::as_str).map(str::to_string) else {
            return;
        };
        if let Some(ts) = event.get("timestamp").and_then(Value::as_i64) {
            self.last_ts = self.last_ts.max(ts);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path("events.jsonl"))
        {
            let _ = writeln!(f, "{event}");
        }
        match self.index.get(&id) {
            Some(&i) => self.events[i] = event,
            None => {
                self.index.insert(id, self.events.len());
                self.events.push(event);
            }
        }
    }

    fn event(&self, id: &str) -> Option<&Value> {
        self.index.get(id).map(|&i| &self.events[i])
    }

    fn save_meta(&self) {
        if let Ok(s) = serde_json::to_string_pretty(&self.meta) {
            let _ = std::fs::write(self.path("meta.json"), s);
        }
    }

    fn set_status(&mut self, prompt_id: &str, status: &str) {
        if let Some(mut e) = self.event(prompt_id).cloned() {
            if e.pointer("/data/status").and_then(Value::as_str) == Some(status) {
                return;
            }
            e["data"]["status"] = json!(status);
            self.put(e);
        }
    }

    fn prompt_ids(&self) -> impl Iterator<Item = &str> {
        self.events
            .iter()
            .filter(|e| e.get("type").and_then(Value::as_str) == Some("prompt"))
            .filter_map(|e| e.get("id").and_then(Value::as_str))
    }
}

/// The agents running on this server, one conversation each.
pub struct ServerAgents {
    dir: PathBuf,
    db: PathBuf,
    boat: BoatClient,
    convs: Mutex<HashMap<String, Arc<Mutex<Conv>>>>,
    mcp: OnceLock<std::result::Result<mcp::Endpoint, String>>,
    /// Held while your skills are put in Claude Code's folder, so two turns starting at once
    /// don't both do it.
    skills: Mutex<()>,
    requests: Arc<Requests>,
    /// How often a running turn renews its VM's auto-stop ([`auto_stop::RENEW_EVERY`]).
    renew_every: Duration,
}

type BoatResult<T> = std::result::Result<T, BoatError>;

/// An error in boat's shape, so callers treat it as they would boat's.
fn err(status: u16, code: &str, message: impl Into<String>) -> BoatError {
    BoatError::Api(Box::new(ApiError {
        status,
        code: code.into(),
        message: message.into(),
        details: Value::Null,
        request_id: None,
        retry_after_seconds: None,
    }))
}

impl ServerAgents {
    fn new(db: &Path, boat: BoatClient) -> ServerAgents {
        ServerAgents {
            dir: dir_beside(db),
            db: db.to_path_buf(),
            boat,
            convs: Mutex::new(HashMap::new()),
            mcp: OnceLock::new(),
            skills: Mutex::new(()),
            requests: Arc::default(),
            renew_every: auto_stop::RENEW_EVERY,
        }
    }

    /// The requests the agents made with their tools since this was last asked, oldest first.
    /// Each is taken once: the engine carries it out.
    pub fn take_requests(&self) -> Vec<Requested> {
        std::mem::take(&mut *self.requests.made.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Keep a request to be taken, as an agent's tool call does.
    pub fn request(&self, r: Requested) {
        self.requests.push(r);
    }

    /// Run `tell` (given the thread) on each new request, so it's carried out at once rather
    /// than on the next poll. Replaces the one before.
    pub fn on_request(&self, tell: impl Fn(&str) + Send + Sync + 'static) {
        *self
            .requests
            .on_request
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Box::new(tell));
    }

    /// Claude Code's own folder for agents on the server (`CLAUDE_CONFIG_DIR`): its settings,
    /// skills, and each session's transcript under `projects/`.
    pub fn claude_config_dir(&self) -> PathBuf {
        self.dir.join("claude")
    }

    /// The folder a conversation's agent works in on the server (empty: the repo's in the
    /// VM). Claude Code keeps its session under `projects/` by this path.
    pub fn work_dir(&self, conversation_id: &str) -> PathBuf {
        self.dir.join(conversation_id).join("work")
    }

    /// Your skills from Settings, in Claude Code's folder on the server (`skills/`): put there
    /// again only when they've changed. The ones Flotilla put there before are listed in
    /// `flotilla-skills.txt` and cleared first; a skill of the same name already there (Claude
    /// Code's own) is left alone, as provisioning a VM did.
    pub fn put_skills(&self, store: &crate::store::Store) -> std::result::Result<(), String> {
        let _held = self.skills.lock().unwrap_or_else(|e| e.into_inner());
        let config = self.claude_config_dir();
        let dir = config.join("skills");
        let (list, stamp_file) = (
            config.join("flotilla-skills.txt"),
            config.join("flotilla-skills.stamp"),
        );
        let chosen = crate::skills::chosen(store);
        let stamp: String = chosen
            .iter()
            .map(|s| format!("{} {}\n", s.name, s.blob))
            .collect();
        if std::fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp.as_str()) {
            return Ok(());
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for n in std::fs::read_to_string(&list).unwrap_or_default().lines() {
            if crate::skills::valid_name(n) {
                let _ = std::fs::remove_dir_all(dir.join(n));
            }
        }
        let _ = std::fs::write(&list, "");
        let new = config.join("skills.new");
        let _ = std::fs::remove_dir_all(&new);
        std::fs::create_dir_all(&new).map_err(|e| e.to_string())?;
        let blobs = crate::blobs::Blobs::beside(&self.db);
        let mut why = None;
        for s in &chosen {
            let bytes = match blobs.read(&s.blob) {
                Ok(b) => b,
                Err(e) => {
                    why.get_or_insert(format!("{}: {e}", s.name));
                    continue;
                }
            };
            let mut tar = std::process::Command::new("tar")
                .args(["-xzf", "-", "-C"])
                .arg(&new)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("tar: {e}"))?;
            if let Some(mut w) = tar.stdin.take() {
                let _ = w.write_all(&bytes);
            }
            if !tar.wait().is_ok_and(|s| s.success()) {
                why.get_or_insert(format!("{}: couldn't unpack it", s.name));
            }
        }
        let mut put = String::new();
        for entry in std::fs::read_dir(&new)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().to_string();
            if !entry.path().is_dir()
                || !crate::skills::valid_name(&name)
                || dir.join(&name).exists()
            {
                continue;
            }
            // Listed first: one that fails to move is still ours to clear next time.
            put.push_str(&name);
            put.push('\n');
            let _ = std::fs::write(&list, &put);
            let _ = std::fs::rename(entry.path(), dir.join(&name));
        }
        let _ = std::fs::remove_dir_all(&new);
        match why {
            Some(w) => Err(w),
            None => std::fs::write(&stamp_file, stamp).map_err(|e| e.to_string()),
        }
    }

    /// The Claude Code session a conversation runs in, once its first turn has started. One
    /// not in memory is read from its `meta.json` alone, not loaded.
    pub fn session_of(&self, conversation_id: &str) -> Option<String> {
        if !safe_id(conversation_id) {
            return None;
        }
        let loaded = self
            .convs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(conversation_id)
            .cloned();
        if let Some(conv) = loaded {
            let c = conv.lock().unwrap_or_else(|e| e.into_inner());
            return c.meta.session.clone();
        }
        read_meta(&self.dir, conversation_id)?.session
    }

    /// Whether the conversation is here: in memory, or in its folder. One whose folder is gone
    /// (a database restored without the agents' folder) can't carry on.
    pub fn has(&self, conversation_id: &str) -> bool {
        safe_id(conversation_id)
            && (self
                .convs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(conversation_id)
                || self.dir.join(conversation_id).join("meta.json").is_file())
    }

    /// Each thread's conversation here, by thread, read from the conversations' folders: what a
    /// rebuild's threads, which come back from their VMs without one, find theirs by. Only
    /// one Claude Code ran in: not one whose first prompt failed to start it (the send failed,
    /// and the thread never kept it), nor the agents other agents started in a thread's VM. A
    /// thread with more than one gets the one written to last.
    pub fn by_thread(&self) -> HashMap<String, String> {
        let mut newest: HashMap<String, (std::time::SystemTime, String)> = HashMap::new();
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let id = entry.file_name().to_string_lossy().to_string();
            if !safe_id(&id) {
                continue;
            }
            let Some(meta) = read_meta(&self.dir, &id) else {
                continue;
            };
            if meta.side || meta.session.is_none() || meta.vm.thread_id.is_empty() {
                continue;
            }
            let written = ["events.jsonl", "meta.json"]
                .iter()
                .find_map(|f| entry.path().join(f).metadata().ok()?.modified().ok())
                .unwrap_or(std::time::UNIX_EPOCH);
            match newest.get(&meta.vm.thread_id) {
                Some((at, _)) if *at >= written => {}
                _ => {
                    newest.insert(meta.vm.thread_id, (written, id));
                }
            }
        }
        newest.into_iter().map(|(t, (_, c))| (t, c)).collect()
    }

    /// The transcript of the Claude Code session a conversation runs in, once it has one.
    pub fn session(&self, conversation_id: &str) -> Option<sessions::Session> {
        let id = self.session_of(conversation_id)?;
        sessions::find(
            &self.claude_config_dir(),
            &self.work_dir(conversation_id),
            &id,
        )
    }

    fn endpoint(&self) -> BoatResult<&mcp::Endpoint> {
        self.mcp
            .get_or_init(|| {
                let tools =
                    tools::Tools::new(self.boat.clone(), self.db.clone(), self.requests.clone());
                mcp::Endpoint::start(tools).map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| {
                err(
                    500,
                    "mcp_unavailable",
                    format!("Couldn't start the MCP server: {e}"),
                )
            })
    }

    /// A conversation, read back from its folder the first time it's asked for.
    fn conv(&self, id: &str) -> BoatResult<Arc<Mutex<Conv>>> {
        if !safe_id(id) {
            return Err(err(404, "conversation_not_found", "No such conversation"));
        }
        let mut convs = self.convs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = convs.get(id) {
            return Ok(c.clone());
        }
        let dir = self.dir.join(id);
        let meta = read_meta(&self.dir, id)
            .ok_or_else(|| err(404, "conversation_not_found", "No such conversation"))?;
        let mut conv = Conv {
            id: id.to_string(),
            dir,
            meta,
            events: Vec::new(),
            index: HashMap::new(),
            running: None,
            last_ts: 0,
        };
        if let Ok(f) = std::fs::File::open(conv.path("events.jsonl")) {
            for line in BufReader::new(f).lines().map_while(std::result::Result::ok) {
                let Ok(e) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(eid) = e.get("id").and_then(Value::as_str).map(str::to_string) else {
                    continue;
                };
                if let Some(ts) = e.get("timestamp").and_then(Value::as_i64) {
                    conv.last_ts = conv.last_ts.max(ts);
                }
                match conv.index.get(&eid) {
                    Some(&i) => conv.events[i] = e,
                    None => {
                        conv.index.insert(eid, conv.events.len());
                        conv.events.push(e);
                    }
                }
            }
        }
        // Nothing runs a turn after a restart: one left running was cut off.
        let unfinished: Vec<String> = conv
            .events
            .iter()
            .filter(|e| e.get("type").and_then(Value::as_str) == Some("prompt"))
            .filter(|e| {
                !e.pointer("/data/status")
                    .and_then(Value::as_str)
                    .is_some_and(is_terminal_status)
            })
            .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        for p in unfinished {
            conv.set_status(&p, "interrupted");
        }
        let conv = Arc::new(Mutex::new(conv));
        convs.insert(id.to_string(), conv.clone());
        Ok(conv)
    }

    fn new_conv(&self, vm: ThreadVm, provider: &str, side: bool) -> BoatResult<Arc<Mutex<Conv>>> {
        let id = format!("{ID_PREFIX}{}", uuid::Uuid::new_v4());
        let dir = self.dir.join(&id);
        std::fs::create_dir_all(dir.join("work"))
            .map_err(|e| err(500, "io", format!("Couldn't make {}: {e}", dir.display())))?;
        let conv = Conv {
            id: id.clone(),
            dir,
            meta: Meta {
                vm,
                provider: provider.to_string(),
                session: None,
                side,
            },
            events: Vec::new(),
            index: HashMap::new(),
            running: None,
            last_ts: 0,
        };
        conv.save_meta();
        let conv = Arc::new(Mutex::new(conv));
        self.convs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, conv.clone());
        Ok(conv)
    }

    /// Start a turn: in `req.conversation_id`, or a new conversation for `vm`.
    pub fn prompt(
        self: &Arc<Self>,
        vm: ThreadVm,
        req: &PromptRequest,
    ) -> BoatResult<PromptResponse> {
        self.prompt_as(vm, req, false)
    }

    /// Start an agent another one asked for in the thread's VM (`crate::side`): a new
    /// conversation for `vm`, whose tools run in the same VM, without the tools that hand work
    /// on or ask the user. Its follow-ups go to [`ServerAgents::prompt`], in its conversation.
    pub fn prompt_side(
        self: &Arc<Self>,
        vm: ThreadVm,
        req: &PromptRequest,
    ) -> BoatResult<PromptResponse> {
        self.prompt_as(
            vm,
            &PromptRequest {
                conversation_id: None,
                ..*req
            },
            true,
        )
    }

    fn prompt_as(
        self: &Arc<Self>,
        vm: ThreadVm,
        req: &PromptRequest,
        side: bool,
    ) -> BoatResult<PromptResponse> {
        if !supports(req.provider) {
            return Err(err(
                400,
                "provider_not_supported",
                format!("{} can't run on the server yet", req.provider),
            ));
        }
        // Its tools run in the VM: one that can't run anything fails the send (kept, to try
        // again) rather than starting a turn that can do nothing.
        if let Err(e) = self.boat.exec(&vm.sandbox_id, "true", None, 20) {
            return Err(err(
                503,
                "vm_unreachable",
                format!("The thread's VM can't run commands: {e}"),
            ));
        }
        let conv = match req.conversation_id {
            Some(id) => self.conv(id)?,
            None => self.new_conv(vm, req.provider, side)?,
        };
        let mut c = ending(&conv)?;
        let prompt_id = format!("{}.{}", c.id, uuid::Uuid::new_v4().simple());
        let ts = c.stamp();
        let files: Vec<Value> = req
            .attachments
            .iter()
            .map(|a| json!({"filename": a.filename, "mimeType": a.mime_type}))
            .collect();
        let conv_id = c.id.clone();
        c.put(json!({
            "id": prompt_id, "type": "prompt", "timestamp": ts, "taskId": prompt_id,
            "conversationId": conv_id,
            "data": {"prompt": req.prompt, "status": "running", "attachments": files, "is_reverted": false},
        }));
        let launched = self.launch(&mut c, &prompt_id, req);
        if let Err(e) = launched {
            c.set_status(&prompt_id, "failed");
            let ts = c.stamp();
            c.put(json!({
                "id": format!("{prompt_id}.error"), "type": "response", "timestamp": ts,
                "taskId": prompt_id, "conversationId": conv_id,
                "data": {"content": format!("The agent couldn't start on the server: {e}"), "is_reverted": false},
            }));
            return Err(err(500, "agent_not_started", e));
        }
        Ok(PromptResponse {
            prompt_id,
            conversation_id: conv_id,
            prompt_run: Some(PromptRun {
                status: "running".into(),
                done: false,
                conversation_id: None,
                error: None,
            }),
            status: Some("running".into()),
        })
    }

    /// Start the agent for a turn and follow it on a thread of its own.
    fn launch(
        self: &Arc<Self>,
        c: &mut Conv,
        prompt_id: &str,
        req: &PromptRequest,
    ) -> std::result::Result<(), String> {
        let endpoint = self.endpoint().map_err(|e| e.to_string())?;
        let vm = c.meta.vm.clone();
        let hand_offs = !c.meta.side;
        let token = endpoint.open(mcp::Session {
            vm: vm.clone(),
            turn: prompt_id.to_string(),
            hand_offs,
        });
        let instructions = tools::repo_instructions(&self.boat, &vm);
        // The repo's own skills, commands and subagents, fresh each turn, in its working folder
        // (where Claude Code reads a project's): written here, never anything else of the repo's.
        let work = c.path("work");
        let _ = std::fs::remove_dir_all(work.join(".claude"));
        for (path, bytes) in tools::repo_claude_files(&self.boat, &vm) {
            let to = work.join(&path);
            if let Some(dir) = to.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&to, bytes);
        }
        // Yours from Settings: your instructions in its prompt, your skills in its folder. And
        // whether the thread's setup is still running in the VM (its first prompt didn't wait
        // for all of it), which this turn is told.
        let (yours, setup_running) = match crate::store::Store::open(&self.db) {
            Ok(store) => {
                if let Err(e) = self.put_skills(&store) {
                    eprintln!("[server-agents] couldn't put your skills in place: {e}");
                }
                (
                    crate::skills::instructions(&store),
                    crate::thread_setup::running(&store, &vm.thread_id, &vm.sandbox_id),
                )
            }
            Err(_) => (String::new(), false),
        };
        let launch = claude::Launch {
            model: req.model,
            effort: req.reasoning_effort,
            session: c.meta.session.as_deref(),
            mcp_url: endpoint.url(),
            mcp_token: &token,
            system_prompt: claude::system_prompt(
                &vm,
                hand_offs,
                setup_running,
                &yours,
                &instructions,
            ),
            work: &c.path("work"),
            config_dir: &self.claude_config_dir(),
            token: crate::secrets::claude_token().ok().flatten(),
        };
        let _ = std::fs::create_dir_all(launch.work);
        let _ = std::fs::create_dir_all(launch.config_dir);
        claude::ensure_settings(launch.config_dir);
        let mut child = claude::command(&launch)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                endpoint.close(&token);
                format!("couldn't run `claude` (is Claude Code installed on the server?): {e}")
            })?;
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        // An agent that quit before reading it (a bad flag, no sign-in) fails its turn with
        // its own words (see `follow`), not the send.
        if let Some(w) = stdin.as_mut()
            && writeln!(w, "{}", claude::user_line(req.prompt, req.attachments)).is_err()
        {
            stdin = None;
        }
        let child = Arc::new(Mutex::new(child));
        c.running = Some(Running {
            prompt_id: prompt_id.to_string(),
            stdin,
            child: child.clone(),
            sent: 1,
            answered: 0,
            interrupted: false,
            last_output: Instant::now(),
            last_answer: None,
        });
        // Its input closes once it has answered and gone quiet, so it can end.
        let watched = self
            .convs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&c.id)
            .cloned();
        // boat doesn't see this turn, so it wouldn't keep the VM up for it: until it ends, the
        // server renews the VM's auto-stop itself.
        if let Some(watched) = watched.clone() {
            let (boat, every) = (self.boat.clone(), self.renew_every);
            let (sandbox_id, turn) = (vm.sandbox_id.clone(), prompt_id.to_string());
            let renewing = std::thread::Builder::new()
                .name("flotilla-agent-auto-stop".into())
                .spawn(move || {
                    auto_stop::keep_up(&boat, &sandbox_id, every, || {
                        let c = watched.lock().unwrap_or_else(|e| e.into_inner());
                        c.running.as_ref().is_some_and(|r| r.prompt_id == turn)
                    })
                });
            if let Err(e) = renewing {
                eprintln!("[server-agents] the VM's auto-stop won't be renewed this turn: {e}");
            }
        }
        if let Some(watched) = watched {
            let _ = std::thread::Builder::new()
                .name("flotilla-agent-quiet".into())
                .spawn(move || {
                    loop {
                        std::thread::sleep(Duration::from_millis(500));
                        let mut c = watched.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(r) = c.running.as_mut() else {
                            return;
                        };
                        if r.stdin.is_some()
                            && r.last_answer.is_some_and(|a| {
                                r.last_output <= a && a.elapsed() >= QUIET_AFTER_ANSWER
                            })
                        {
                            r.stdin = None;
                        }
                    }
                });
        }
        let errors = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = stderr {
            let errors = errors.clone();
            let _ = std::thread::Builder::new()
                .name("flotilla-agent-stderr".into())
                .spawn(move || {
                    for line in BufReader::new(stderr)
                        .lines()
                        .map_while(std::result::Result::ok)
                    {
                        let mut e = errors.lock().unwrap_or_else(|e| e.into_inner());
                        if e.len() < 8000 {
                            e.push_str(&line);
                            e.push('\n');
                        }
                    }
                });
        }
        let this = self.clone();
        let conv_id = c.id.clone();
        let prompt_id = prompt_id.to_string();
        let kept = token.clone();
        let followed = std::thread::Builder::new()
            .name("flotilla-agent".into())
            .spawn(move || {
                this.follow(&conv_id, &prompt_id, stdout, child, errors);
                if let Ok(e) = this.endpoint() {
                    e.close(&token);
                }
            });
        // Not followed, it would never end: stop it, so nothing keeps its VM up for it.
        if let Err(e) = followed {
            if let Some(r) = c.running.take() {
                let _ = r.child.lock().unwrap_or_else(|e| e.into_inner()).kill();
            }
            endpoint.close(&kept);
            return Err(e.to_string());
        }
        Ok(())
    }

    /// Read the agent's output until it ends, turning it into events.
    fn follow(
        &self,
        conv_id: &str,
        prompt_id: &str,
        stdout: Option<std::process::ChildStdout>,
        child: Arc<Mutex<Child>>,
        errors: Arc<Mutex<String>>,
    ) {
        let Ok(conv) = self.conv(conv_id) else {
            return;
        };
        let mut turn = claude::Turn::new(conv_id, prompt_id);
        let mut failed = false;
        if let Some(out) = stdout {
            for line in BufReader::new(out)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let mut c = conv.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(r) = c.running.as_mut() {
                    r.last_output = Instant::now();
                }
                let now = c.stamp();
                let out = turn.apply(&v, now);
                if let Some(s) = out.session
                    && c.meta.session.as_deref() != Some(s.as_str())
                {
                    c.meta.session = Some(s);
                    c.save_meta();
                }
                for e in out.events {
                    c.put(e);
                }
                if let Some(ok) = out.answered {
                    failed |= !ok;
                    let close = match c.running.as_mut() {
                        Some(r) => {
                            r.answered += 1;
                            r.last_answer = Some(Instant::now());
                            r.answered >= r.sent
                        }
                        None => true,
                    };
                    // Every message it was sent is answered: let it end.
                    if close && let Some(r) = c.running.as_mut() {
                        r.stdin = None;
                    }
                }
            }
        }
        let status = child.lock().unwrap_or_else(|e| e.into_inner()).wait().ok();
        let mut c = conv.lock().unwrap_or_else(|e| e.into_inner());
        let interrupted = c.running.as_ref().is_some_and(|r| r.interrupted);
        let answered = c.running.as_ref().is_some_and(|r| r.answered > 0);
        c.running = None;
        let final_status = if interrupted {
            "interrupted"
        } else if failed || !answered || !status.is_some_and(|s| s.success()) {
            "failed"
        } else {
            "finished"
        };
        if final_status == "failed" && !answered {
            let why = errors.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let ts = c.stamp();
            let why = crate::util::ellipsize(why.trim(), 2000);
            c.put(json!({
                "id": format!("{prompt_id}.error"), "type": "response", "timestamp": ts,
                "taskId": prompt_id, "conversationId": conv_id,
                "data": {"content": if why.is_empty() {
                    "The agent stopped before it answered.".to_string()
                } else {
                    format!("The agent stopped before it answered:\n\n{why}")
                }, "is_reverted": false},
            }));
        }
        c.set_status(prompt_id, final_status);
    }

    /// Send a running turn another message. Without one running, boat's `no_running_turn`,
    /// so the caller sends a prompt instead.
    pub fn steer(&self, conversation_id: &str, message: &str) -> BoatResult<SteerResponse> {
        let conv = self.conv(conversation_id)?;
        let mut c = conv.lock().unwrap_or_else(|e| e.into_inner());
        let no_turn = || err(409, "no_running_turn", "No turn is running");
        let Some(r) = c.running.as_mut() else {
            return Err(no_turn());
        };
        let Some(stdin) = r.stdin.as_mut() else {
            return Err(no_turn());
        };
        writeln!(stdin, "{}", claude::user_line(message, &[]))
            .map_err(|e| err(500, "steer_failed", e.to_string()))?;
        r.sent += 1;
        let prompt_id = r.prompt_id.clone();
        let steer_id = format!("{}.{}", c.id, uuid::Uuid::new_v4().simple());
        let ts = c.stamp();
        let conv_id = c.id.clone();
        c.put(json!({
            "id": format!("steer-{steer_id}"), "type": "steer", "timestamp": ts,
            "taskId": steer_id, "conversationId": conv_id,
            "data": {"message": message, "mode": "queued", "native": false, "turn": prompt_id},
        }));
        Ok(SteerResponse {
            prompt_id: steer_id,
            native: Some(false),
            mode: Some("queued".into()),
        })
    }

    /// Stop the conversation's running turn, if one is.
    pub fn interrupt(&self, conversation_id: &str) -> BoatResult<()> {
        let conv = self.conv(conversation_id)?;
        let mut c = conv.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = c.running.as_mut() {
            r.interrupted = true;
            r.stdin = None;
            let _ = r.child.lock().unwrap_or_else(|e| e.into_inner()).kill();
        }
        Ok(())
    }

    /// A prompt's status, as boat's `prompt_status` gives it.
    pub fn prompt_status(&self, prompt_id: &str) -> BoatResult<PromptRun> {
        // A turn on boat left unsettled: nothing runs it now.
        if !owns(prompt_id) {
            return Ok(PromptRun {
                status: "interrupted".into(),
                done: true,
                conversation_id: None,
                error: None,
            });
        }
        let conv_id = prompt_id.split('.').next().unwrap_or(prompt_id);
        let conv = self.conv(conv_id)?;
        let c = conv.lock().unwrap_or_else(|e| e.into_inner());
        let status = c
            .event(prompt_id)
            .and_then(|e| e.pointer("/data/status"))
            .and_then(Value::as_str)
            .ok_or_else(|| err(404, "prompt_not_found", "No such prompt"))?
            .to_string();
        Ok(PromptRun {
            done: is_terminal_status(&status),
            status,
            conversation_id: Some(c.id.clone()),
            error: None,
        })
    }

    /// A page of a conversation's events after `cursor`, oldest first, as boat pages them.
    pub fn events_page(
        &self,
        conversation_id: &str,
        cursor: Option<&str>,
        limit: u32,
        if_none_match: Option<&str>,
    ) -> BoatResult<EventsPage> {
        // One left on boat: its history is kept already, and nothing new comes to it.
        if !owns(conversation_id) {
            return Ok(EventsPage::Page {
                events: Vec::new(),
                next_cursor: None,
                has_more: false,
                etag: None,
            });
        }
        let conv = self.conv(conversation_id)?;
        let c = conv.lock().unwrap_or_else(|e| e.into_inner());
        let after = cursor.and_then(decode_cursor);
        let mut all: Vec<(i64, &str, &Value)> = c
            .events
            .iter()
            .filter_map(|e| Some((e.get("timestamp")?.as_i64()?, e.get("id")?.as_str()?, e)))
            .filter(|(ts, id, _)| {
                after
                    .as_ref()
                    .is_none_or(|(ats, aid)| (*ts, *id) > (*ats, aid.as_str()))
            })
            .collect();
        all.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        let limit = limit.max(1) as usize;
        let has_more = all.len() > limit;
        all.truncate(limit);
        let etag = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for (_, _, e) in &all {
                e.to_string().hash(&mut h);
            }
            format!("\"{:x}\"", h.finish())
        };
        if if_none_match == Some(etag.as_str()) {
            return Ok(EventsPage::NotModified);
        }
        let next_cursor = all.last().map(|(ts, id, _)| encode_cursor(*ts, id));
        Ok(EventsPage::Page {
            events: all
                .into_iter()
                .map(|(_, _, e)| RawEvent::from_value(e.clone()))
                .collect(),
            next_cursor,
            has_more,
            etag: Some(etag),
        })
    }

    /// The conversation, as boat lists a sandbox's conversations.
    pub fn conversation(&self, conversation_id: &str) -> BoatResult<Conversation> {
        let conv = self.conv(conversation_id)?;
        let c = conv.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Conversation {
            id: c.id.clone(),
            created_at: None,
            last_prompt_at: None,
            prompts: c.prompt_ids().count() as i64,
            running: c.running.is_some(),
            last_harness: Some(c.meta.provider.clone()),
            last_model: None,
            last_prompt_preview: None,
            current: true,
        })
    }
}

/// The conversation, once no turn runs in it: a turn that's ending (its input closed) is
/// waited for; one still running is boat's `turn_running`.
fn ending(conv: &Mutex<Conv>) -> BoatResult<MutexGuard<'_, Conv>> {
    let start = Instant::now();
    loop {
        let c = conv.lock().unwrap_or_else(|e| e.into_inner());
        match &c.running {
            None => return Ok(c),
            Some(r) if r.stdin.is_some() || start.elapsed() > ENDING_WAIT => {
                return Err(err(
                    409,
                    "turn_running",
                    "A turn is running: steer it, or wait for it to end",
                ));
            }
            Some(_) => {}
        }
        drop(c);
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// What a sync asks boat's agent API, answered by the server's agents.
pub struct Route<'a> {
    pub boat: &'a BoatClient,
    pub server: Arc<ServerAgents>,
}

impl crate::sync::PollApi for Route<'_> {
    fn events_page(
        &self,
        _sandbox_id: &str,
        conversation_id: &str,
        cursor: Option<&str>,
        limit: u32,
        if_none_match: Option<&str>,
    ) -> BoatResult<EventsPage> {
        self.server
            .events_page(conversation_id, cursor, limit, if_none_match)
    }

    fn prompt_status(&self, _sandbox_id: &str, prompt_id: &str) -> BoatResult<PromptRun> {
        self.server.prompt_status(prompt_id)
    }

    /// boat's look through a VM's other conversations for a failed turn's reply: the server's
    /// agents say why a turn failed in the turn itself.
    fn recent_events_page(
        &self,
        _sandbox_id: &str,
        _cursor: Option<&str>,
        _limit: u32,
    ) -> BoatResult<EventsPage> {
        Ok(EventsPage::Page {
            events: Vec::new(),
            next_cursor: None,
            has_more: false,
            etag: None,
        })
    }

    fn after_turn(&self, store: &crate::store::Store, thread_id: &str) -> crate::Result<()> {
        crate::lifecycle::after_turn(self.boat, store, thread_id)
    }

    fn conversations_by_thread(&self) -> HashMap<String, String> {
        self.server.by_thread()
    }
}

/// Attachments the agent can see as images; the rest are named in the prompt.
fn images(attachments: &[Attachment]) -> impl Iterator<Item = &Attachment> {
    attachments
        .iter()
        .filter(|a| a.mime_type.starts_with("image/"))
}

#[cfg(test)]
mod tests;
