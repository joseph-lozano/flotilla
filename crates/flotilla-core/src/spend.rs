//! What the agents spent: every request's tokens, as Claude Code records them in each
//! conversation's sessions on the server, read the way T3 Code's Usage reads them on a Mac (its
//! Claude Code reader, ported): replies by message and request id (each content block repeats
//! its reply's usage; advisor calls are their own model's).
//!
//! [`read`] reads only what's new since the last read of each file of the thread's
//! conversation (its folder under Claude Code's `projects/`: its sessions and their subagents,
//! and no other thread's, though every thread's are in the same config dir), with a cursor per
//! thread, kept for its conversation: another conversation reads from the start. It rides the
//! read of the thread's subagents (`meter::read_records`). Each request is counted once, by its
//! key, however often it's read, in whichever file: a hash of every key counted is kept as long
//! as the totals ([`KEEP_DAYS`]). The totals are kept by the quarter hour (UTC: [`BUCKET_MS`]),
//! agent, model, speed and context tier (decided as each request is counted: a row of requests
//! can't be split again), with the cache writes kept an hour apart, so each client adds them up
//! into its own days; they're priced when the view is made (`crate::prices`), as T3 prices them
//! when asked.

use crate::error::Result;
use crate::prices::RateTable;
use crate::store::Store;
use crate::util::iso_to_ms;
use flotilla_proto::{AgentUsage, Speed, TokenTotals, UsageHour};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const DAY_MS: i64 = 86_400_000;
/// What a row of the totals covers: a quarter hour, so every time zone's days (some are half
/// or three quarters of an hour off UTC) begin at one. (The column is still `hour`.)
const BUCKET_MS: i64 = 15 * 60_000;
/// How long the totals, and what was counted, are kept: as T3's scan cache keeps them.
pub const KEEP_DAYS: i64 = 92;
/// The days the view sends: T3's default period (30 days), and one more so every time zone's
/// 30 days are in it.
pub const VIEW_DAYS: i64 = 31;
/// The bytes at a file's start that tell it from another made again at its path.
const ID_BYTES: u64 = 512;
const READ_KEY: &str = "spend:read_ms";

/// One request: its tokens, model and speed, and what makes it this request and no other.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub provider: &'static str,
    pub at_ms: i64,
    pub model: String,
    pub tokens: TokenTotals,
    /// Of `tokens.cache_write`, the writes kept for an hour (Claude's), at a higher rate.
    pub cache_write_1h: u64,
    pub speed: Speed,
    /// The cost the harness gave, if it gave one.
    pub reported_usd: Option<f64>,
    pub key: String,
}

/// Where a thread's last read of its conversation's records stopped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cursor {
    /// The conversation these are for: another starts again.
    #[serde(default)]
    pub conversation: String,
    /// Each file read, by its path.
    #[serde(default)]
    pub files: BTreeMap<String, FileAt>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FileAt {
    /// A hash of its first bytes: another file at the same path starts again.
    pub id: String,
    /// Bytes read (whole lines).
    pub at: u64,
}

fn cursor_key(thread: &str) -> String {
    format!("spend_cursor:{thread}")
}

/// A thread's cursor for its conversation: empty for another conversation, or none yet.
pub fn cursor(store: &Store, thread: &str, conversation: &str) -> Cursor {
    let kept: Option<Cursor> = store
        .kv_get(&cursor_key(thread))
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok());
    match kept {
        Some(c) if c.conversation == conversation => c,
        _ => Cursor {
            conversation: conversation.to_string(),
            ..Cursor::default()
        },
    }
}

/// What a read found: every file of the conversation, with what's new in each.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub files: Vec<FileRead>,
}

/// One file, read from `from` to `to` (whole lines: one still being written waits for the next
/// read), and its replies' lines in that.
#[derive(Debug, Clone, PartialEq)]
pub struct FileRead {
    pub path: String,
    pub id: String,
    pub from: u64,
    pub to: u64,
    pub lines: Vec<Value>,
}

/// Every transcript under `dir`, sessions and subagents, in order.
fn transcripts(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(t) = e.file_type() else { continue };
        let path = e.path();
        if t.is_dir() {
            transcripts(&path, out);
        } else if t.is_file() && path.extension().is_some_and(|x| x == "jsonl") {
            out.push(path);
        }
    }
}

/// A file's id: a hash of its first bytes.
fn file_id(f: &mut std::fs::File) -> Option<String> {
    let mut head = Vec::new();
    f.by_ref().take(ID_BYTES).read_to_end(&mut head).ok()?;
    Some(format!("{:016x}", fnv(&head)))
}

/// What's new in a conversation's records since `cursor`: every transcript in its folder
/// under `projects/` (`project`), each from where the cursor has it (from its start if it's
/// new, or another file at its path), to its last whole line, and of those lines its replies
/// that carry their usage.
pub fn read(project: &Path, cursor: &Cursor) -> Reading {
    let mut paths = Vec::new();
    transcripts(project, &mut paths);
    let files = paths
        .into_iter()
        .filter_map(|path| read_file(&path, cursor))
        .collect();
    Reading { files }
}

fn read_file(path: &Path, cursor: &Cursor) -> Option<FileRead> {
    let name = path.to_string_lossy().into_owned();
    let mut f = std::fs::File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    let id = file_id(&mut f)?;
    let from = cursor
        .files
        .get(&name)
        .filter(|k| k.id == id && k.at <= size)
        .map_or(0, |k| k.at);
    let mut read = FileRead {
        path: name,
        id,
        from,
        to: from,
        lines: Vec::new(),
    };
    if from == size {
        return Some(read);
    }
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut r = std::io::BufReader::new(f.take(size - from));
    let mut line = Vec::new();
    loop {
        line.clear();
        match r.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            // Still being written: the next read starts with it.
            Ok(_) if line.last() != Some(&b'\n') => break,
            Ok(n) => read.to += n as u64,
        }
        if !line.windows(7).any(|w| w == b"\"usage\"") {
            continue;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&line)
            && v["type"].as_str() == Some("assistant")
            && v["message"]["usage"].is_object()
        {
            read.lines.push(v);
        }
    }
    Some(read)
}

/// The records in what was read, and the cursor moved on past them: it keeps the files there
/// are now, and lets go of those gone.
pub fn records(reading: &Reading, mut cursor: Cursor) -> (Vec<Record>, Cursor) {
    let mut out = Vec::new();
    let mut files = BTreeMap::new();
    for f in &reading.files {
        for line in &f.lines {
            out.extend(claude(line));
        }
        files.insert(
            f.path.clone(),
            FileAt {
                id: f.id.clone(),
                at: f.to,
            },
        );
    }
    cursor.files = files;
    (out, cursor)
}

/// A count as T3 takes one: a positive number, whole; anything else is none.
fn count(v: &Value) -> u64 {
    v.as_f64()
        .filter(|n| n.is_finite() && *n > 0.)
        .map(|n| n.trunc() as u64)
        .unwrap_or(0)
}

/// Claude Code's placeholder for a reply that never reached the API.
const SYNTHETIC: &str = "<synthetic>";

/// A Claude Code reply's usage (one line per content block, each the whole reply's: counted
/// once by its key), and each advisor call it made, at the advisor's model.
pub fn claude(v: &Value) -> Vec<Record> {
    let msg = &v["message"];
    let usage = &msg["usage"];
    if !usage.is_object() {
        return vec![];
    }
    let Some(at_ms) = v["timestamp"].as_str().and_then(iso_to_ms) else {
        return vec![];
    };
    let model = msg["model"].as_str().unwrap_or("");
    if model.is_empty() || model == SYNTHETIC {
        return vec![];
    }
    let tokens = |u: &Value| TokenTotals {
        input: count(&u["input_tokens"]),
        cache_read: count(&u["cache_read_input_tokens"]),
        cache_write: count(&u["cache_creation_input_tokens"]),
        output: count(&u["output_tokens"]),
        // Anthropic counts thinking in output and doesn't give it apart.
        reasoning: 0,
    };
    // Of the cache writes, those kept an hour.
    let hour = |u: &Value, t: &TokenTotals| {
        count(&u["cache_creation"]["ephemeral_1h_input_tokens"]).min(t.cache_write)
    };
    let counted_tokens = tokens(usage);
    let speed = if usage["speed"].as_str() == Some("fast") {
        Speed::Fast
    } else {
        Speed::Standard
    };
    let key = match (msg["id"].as_str(), v["requestId"].as_str()) {
        (None, None) => format!(
            "claude:{}:{at_ms}:{}",
            v["sessionId"].as_str().unwrap_or(""),
            signature(&counted_tokens)
        ),
        (id, request) => format!("claude:{}:{}", id.unwrap_or(""), request.unwrap_or("")),
    };
    let reported_usd = v["costUSD"].as_f64().filter(|c| c.is_finite());
    let mut out = vec![Record {
        provider: "claude-code",
        at_ms,
        model: model.to_string(),
        tokens: counted_tokens,
        cache_write_1h: hour(usage, &counted_tokens),
        speed,
        reported_usd,
        key: key.clone(),
    }];
    for (i, it) in usage["iterations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if it["type"].as_str() != Some("advisor_message") {
            continue;
        }
        let model = it["model"].as_str().unwrap_or("");
        if model.is_empty() || model == SYNTHETIC {
            continue;
        }
        let t = tokens(it);
        out.push(Record {
            provider: "claude-code",
            at_ms,
            model: model.to_string(),
            tokens: t,
            cache_write_1h: hour(it, &t),
            speed,
            reported_usd: None,
            key: format!("{key}:advisor:{i}"),
        });
    }
    out
}

fn signature(t: &TokenTotals) -> String {
    format!(
        "{}/{}/{}/{}",
        t.input, t.cache_read, t.cache_write, t.output
    )
}

/// A key's hash, as kept: FNV-1a, the same on every machine and version.
fn hash(key: &str) -> i64 {
    fnv(key.as_bytes()) as i64
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Count what a read of thread `thread`'s records found and keep its cursor, in one transaction: a
/// request already counted isn't counted again, and one older than [`KEEP_DAYS`] isn't
/// counted. Each request is kept at its context tier by `rates` (the prices as they are). How
/// many requests were new.
pub fn keep(
    store: &Store,
    thread: &str,
    records: &[Record],
    cursor: &Cursor,
    rates: &RateTable,
    now_ms: i64,
) -> Result<usize> {
    let cutoff = now_ms - KEEP_DAYS * DAY_MS;
    let tx = store.write()?;
    let mut new = 0;
    for r in records.iter().filter(|r| r.at_ms >= cutoff) {
        if tx.execute(
            "INSERT OR IGNORE INTO agent_usage_seen (key, at) VALUES (?1, ?2)",
            params![hash(&r.key), r.at_ms],
        )? == 0
        {
            continue;
        }
        new += 1;
        let t = &r.tokens;
        let tier = rates.tier(&r.model, t.input + t.cache_read + t.cache_write);
        tx.execute(
            "INSERT INTO agent_usage (hour, provider, model, speed, reported, tier, input, cache_read, cache_write, cache_write_1h, output, reasoning, requests, reported_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1, ?13)
             ON CONFLICT(hour, provider, model, speed, reported, tier) DO UPDATE SET
               input = input + excluded.input, cache_read = cache_read + excluded.cache_read, cache_write = cache_write + excluded.cache_write,
               cache_write_1h = cache_write_1h + excluded.cache_write_1h, output = output + excluded.output, reasoning = reasoning + excluded.reasoning,
               requests = requests + 1, reported_usd = reported_usd + excluded.reported_usd",
            params![
                r.at_ms - r.at_ms.rem_euclid(BUCKET_MS),
                r.provider,
                r.model,
                r.speed.as_str(),
                r.reported_usd.is_some(),
                tier as i64,
                t.input as i64,
                t.cache_read as i64,
                t.cache_write as i64,
                r.cache_write_1h.min(t.cache_write) as i64,
                t.output as i64,
                t.reasoning as i64,
                r.reported_usd.unwrap_or(0.)
            ],
        )?;
    }
    tx.execute("DELETE FROM agent_usage_seen WHERE at < ?1", [cutoff])?;
    tx.execute(
        "DELETE FROM agent_usage WHERE hour < ?1",
        [cutoff - cutoff.rem_euclid(BUCKET_MS)],
    )?;
    let now = crate::util::now_iso();
    for (key, value) in [
        (cursor_key(thread), serde_json::to_string(cursor)?),
        (READ_KEY.to_string(), now_ms.to_string()),
    ] {
        tx.execute(
            "INSERT INTO kv (key, value, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![key, value, now],
        )?;
    }
    tx.commit()?;
    Ok(new)
}

/// When an agent's records were last read.
pub fn read_ms(store: &Store) -> Option<i64> {
    store
        .kv_get(READ_KEY)
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
}

/// The view: the last [`VIEW_DAYS`] days' hours, each priced with `rates` (an hour's model and
/// speed in a row of its own for each context tier, and for a cost the harness gave). Rows
/// kept before tiers and hour-long cache writes were (migration 16) are at the base rates.
pub fn view(
    store: &Store,
    rates: &RateTable,
    prices_ms: Option<i64>,
    now_ms: i64,
) -> Result<AgentUsage> {
    let since = now_ms - VIEW_DAYS * DAY_MS;
    let mut st = store.conn().prepare(
        "SELECT hour, provider, model, speed, reported, input, cache_read, cache_write, output, reasoning, requests, reported_usd, tier, cache_write_1h
         FROM agent_usage WHERE hour >= ?1 ORDER BY hour, provider, model, speed, reported, tier",
    )?;
    let rows = st.query_map([since - since.rem_euclid(BUCKET_MS)], |r| {
        let n = |i: usize| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
        let tokens = TokenTotals {
            input: n(5)?,
            cache_read: n(6)?,
            cache_write: n(7)?,
            output: n(8)?,
            reasoning: n(9)?,
        };
        let speed = Speed::parse(&r.get::<_, String>(3)?);
        let model: String = r.get(2)?;
        let reported = r.get::<_, bool>(4)?.then_some(r.get::<_, f64>(11)?);
        let cost = crate::prices::price(rates, &model, speed, n(12)?, &tokens, n(13)?, reported);
        Ok(UsageHour {
            hour_ms: r.get(0)?,
            provider: r.get(1)?,
            cost,
            model,
            speed,
            tokens,
            requests: n(10)?,
        })
    })?;
    Ok(AgentUsage {
        hours: rows.collect::<rusqlite::Result<_>>()?,
        read_ms: read_ms(store),
        prices_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prices::RateTable;
    use flotilla_proto::UsageCost;
    use serde_json::json;

    const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata");
    const NOW: i64 = 1_793_540_000_000;
    /// A session recorded in a VM on 2026-11-01: four replies, and one being written as it
    /// was copied.
    const CLAUDE: &str = "meter/claude/2b36a76d-03f9-4adb-aa05-4433cafe85c8.jsonl";
    const SESSION: &str = "2b36a76d-03f9-4adb-aa05-4433cafe85c8.jsonl";

    /// Claude Code's config dir on the server, which every thread's agent shares, each
    /// conversation in its own folder under `projects/`; and thread t1's reads of its own
    /// conversation, kept in a store.
    struct Server {
        root: PathBuf,
        store: Store,
        conversation: String,
        rates: RateTable,
    }

    impl Server {
        fn new(name: &str) -> Server {
            let root = std::env::temp_dir().join(format!(
                "flotilla-spend-{name}-{}-{}",
                std::process::id(),
                crate::util::now_ms()
            ));
            std::fs::create_dir_all(root.join("claude/projects")).unwrap();
            Server {
                root,
                store: Store::open_in_memory().unwrap(),
                conversation: "server-1".into(),
                rates: prices(),
            }
        }

        /// A conversation's folder, as Claude Code names it for its working folder.
        fn project(&self, conversation: &str) -> PathBuf {
            let work = self
                .root
                .join("server-agents")
                .join(conversation)
                .join("work");
            self.root
                .join("claude/projects")
                .join(crate::server_agents::sessions::project_name(&work))
        }

        fn at(&self, conversation: &str, file: &str) -> PathBuf {
            let to = self.project(conversation).join(file);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            to
        }

        fn put(&self, conversation: &str, file: &str, from: &str) {
            std::fs::copy(format!("{DATA}/{from}"), self.at(conversation, file)).unwrap();
        }

        fn write(&self, conversation: &str, file: &str, text: &str) {
            std::fs::write(self.at(conversation, file), text).unwrap();
        }

        fn append(&self, conversation: &str, file: &str, text: &str) {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(self.at(conversation, file))
                .unwrap();
            f.write_all(text.as_bytes()).unwrap();
        }

        /// Thread t1's read of its conversation, as the engine reads it: what it read, and
        /// how many requests were new.
        fn read_all(&self) -> (Reading, usize) {
            let c = cursor(&self.store, "t1", &self.conversation);
            let reading = read(&self.project(&self.conversation), &c);
            let (records, c) = records(&reading, c);
            let new = keep(&self.store, "t1", &records, &c, &self.rates, NOW).unwrap();
            (reading, new)
        }

        fn read(&self) -> usize {
            self.read_all().1
        }

        /// The totals kept, by agent and model: (requests, tokens).
        fn totals(&self) -> Vec<(String, String, u64, TokenTotals)> {
            let v = view(&self.store, &RateTable::default(), None, NOW).unwrap();
            let mut by: BTreeMap<(String, String), (u64, TokenTotals)> = BTreeMap::new();
            for h in v.hours {
                let e = by.entry((h.provider, h.model)).or_default();
                e.0 += h.requests;
                e.1.add(&h.tokens);
            }
            by.into_iter()
                .map(|((p, m), (n, t))| (p, m, n, t))
                .collect()
        }

        /// What the requests cost, at the recorded prices.
        fn cost(&self) -> f64 {
            view(&self.store, &self.rates, None, NOW)
                .unwrap()
                .hours
                .iter()
                .map(|h| h.cost.unwrap().total())
                .sum()
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn haiku(requests: u64, tokens: TokenTotals) -> Vec<(String, String, u64, TokenTotals)> {
        vec![(
            "claude-code".into(),
            "claude-haiku-5-5".into(),
            requests,
            tokens,
        )]
    }

    /// Recorded in a live VM on 2026-11-01 (long strings cut to 160 characters): Claude Code
    /// on Haiku 5.5, a turn with a subagent then another with another subagent (its own
    /// files). Read as the server reads them: once each turn ended (the session's first half,
    /// then the rest), then again with nothing new. It matches what the server kept.
    #[test]
    fn replays_a_live_run_turn_by_turn() {
        const MAIN: &str = "325da5b9-e855-4d34-8eda-abafe637b1a2.jsonl";
        const SUB1: &str =
            "325da5b9-e855-4d34-8eda-abafe637b1a2/subagents/agent-a0e55082b7c440057.jsonl";
        const SUB2: &str =
            "325da5b9-e855-4d34-8eda-abafe637b1a2/subagents/agent-a40088612877b828d.jsonl";
        let from = |f: &str| format!("spend/claude/-home-user/{f}");
        let server = Server::new("live");
        let conv = server.conversation.clone();
        let text = std::fs::read_to_string(format!("{DATA}/{}", from(MAIN))).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let half = lines.len() / 2;
        // The first turn: half of the session, the first subagent.
        server.write(&conv, MAIN, &(lines[..half].join("\n") + "\n"));
        server.put(&conv, SUB1, &from(SUB1));
        let first = server.read();
        assert!(first > 0);
        // The second turn: the rest, and the second subagent.
        server.append(&conv, MAIN, &(lines[half..].join("\n") + "\n"));
        server.put(&conv, SUB2, &from(SUB2));
        assert_eq!(first + server.read(), 8);
        assert_eq!(server.read(), 0);
        assert_eq!(server.totals(), haiku(8, t(16, 107_961, 30_589, 788, 0)));
        // Of the 30,589 cache writes, 11,756 were kept an hour ($0.20 a million, not five
        // minutes' $0.125): $0.006181, not the $0.005299 all at five minutes' rate.
        let claude: f64 = 16. * 0.1e-6
            + 107_961. * 0.01e-6
            + (30_589. - 11_756.) * 0.125e-6
            + 11_756. * 0.2e-6
            + 788. * 0.5e-6;
        assert!((server.cost() - claude).abs() < 1e-12, "{}", server.cost());
    }

    /// Every thread's sessions are in the one config dir: a thread's read counts its own
    /// conversation's (its session and its subagents'), and no other thread's.
    #[test]
    fn counts_only_the_threads_own_sessions() {
        const RUN: &str = "a1ba490d-5359-4bfc-a174-265fd7496167";
        let server = Server::new("own");
        let conv = server.conversation.clone();
        // Recorded on the server on 2026-12-04: three replies of its own, one of a subagent's.
        server.put(
            &conv,
            &format!("{RUN}.jsonl"),
            &format!("server/{RUN}.jsonl"),
        );
        let sub = format!("{RUN}/subagents/agent-a685e604dab9a82d4.jsonl");
        server.put(&conv, &sub, &format!("server/{sub}"));
        // Another thread's conversation.
        server.put("server-2", SESSION, CLAUDE);
        let (reading, new) = server.read_all();
        assert_eq!(new, 4);
        let own = server.project(&conv);
        assert_eq!(reading.files.len(), 2);
        assert!(
            reading
                .files
                .iter()
                .all(|f| Path::new(&f.path).starts_with(&own))
        );
        // 2 + 2 + 2 in (and the subagent's 2), 5,993 + 6,329 read from the cache, 5,993 + 336 +
        // 3,883 (an hour) + 3,207 (five minutes, the subagent's) written to it, 138 out.
        assert_eq!(server.totals(), haiku(4, t(8, 12_322, 13_419, 138, 0)));
        let hour_writes = 5_993. + 336. + 3_883.;
        let want = 8. * 0.1e-6
            + 12_322. * 0.01e-6
            + (13_419. - hour_writes) * 0.125e-6
            + hour_writes * 0.2e-6
            + 138. * 0.5e-6;
        assert!((server.cost() - want).abs() < 1e-12, "{}", server.cost());
        // The other thread's read counts its own: four replies (each line a content block,
        // its usage repeated).
        let c = cursor(&server.store, "t2", "server-2");
        let (records, c) = records(&read(&server.project("server-2"), &c), c);
        assert_eq!(
            keep(&server.store, "t2", &records, &c, &server.rates, NOW).unwrap(),
            4
        );
        // A conversation with no records yet: nothing.
        assert_eq!(
            read(&server.project("server-3"), &Cursor::default()),
            Reading::default()
        );
    }

    fn t(
        input: u64,
        cache_read: u64,
        cache_write: u64,
        output: u64,
        reasoning: u64,
    ) -> TokenTotals {
        TokenTotals {
            input,
            cache_read,
            cache_write,
            output,
            reasoning,
        }
    }

    /// LiteLLM's prices for the models recorded here, as fetched on 2026-11-01.
    fn prices() -> RateTable {
        RateTable::parse(
            &serde_json::from_str(
                &std::fs::read_to_string(format!("{DATA}/prices/litellm.json")).unwrap(),
            )
            .unwrap(),
        )
    }

    #[test]
    fn reads_each_request_once() {
        let server = Server::new("each");
        let conv = server.conversation.clone();
        server.put(&conv, SESSION, CLAUDE);
        // Four replies, each written once per content block (its usage repeated), and the
        // reply being written as it was copied is left for the next read.
        assert_eq!(server.read(), 4);
        let want = haiku(4, t(8, 80_006, 7_855, 1_254, 0));
        assert_eq!(server.totals(), want);
        // Read again: nothing has grown, so nothing's read or counted.
        assert_eq!(server.read(), 0);
        assert_eq!(server.totals(), want);
        // The line being written is finished, and another reply follows half written: the
        // finished one counts, once.
        server.append(&conv, SESSION, r#"ens":1,"cache_read_input_tokens":2,"cache_creation_input_tokens":3,"output_tokens":4},"id":"msg_mid"},"timestamp":"2026-11-01T13:25:21.000Z"}"#);
        server.append(&conv, SESSION, "\n{\"type\":\"assistant\",\"message\":{\"model\":\"claude-haiku-5-5\",\"id\":\"msg_next\",\"usa");
        assert_eq!(server.read(), 1);
        assert_eq!(server.totals(), haiku(5, t(9, 80_008, 7_858, 1_258, 0)));
    }

    /// The recorded Claude Code session (Haiku 5.5, four replies, every cache write kept an
    /// hour) priced as LiteLLM's table prices it, worked out by hand: 8 tokens in at $0.10 a
    /// million, 80,006 read from the cache at $0.01, 7,855 written to it for an hour at $0.20
    /// (not five minutes' $0.125), 1,254 out at $0.50.
    #[test]
    fn prices_a_recorded_session_as_billed() {
        let server = Server::new("billed");
        let conv = server.conversation.clone();
        server.put(&conv, SESSION, CLAUDE);
        assert_eq!(server.read(), 4);
        let v = view(&server.store, &server.rates, None, NOW).unwrap();
        let mut cost = UsageCost {
            premium: Some(0.),
            ..UsageCost::default()
        };
        for h in &v.hours {
            cost.add(&h.cost.unwrap());
        }
        let want: f64 = 8. * 0.1e-6 + 80_006. * 0.01e-6 + 7_855. * 0.2e-6 + 1_254. * 0.5e-6;
        assert!((want - 0.002_998_86).abs() < 1e-12);
        assert!(
            (cost.total() - want).abs() < 1e-12
                && (cost.cache_write - 7_855. * 0.2e-6).abs() < 1e-12,
            "{cost:?}"
        );
    }

    #[test]
    fn nothing_is_counted_before_there_are_prices() {
        let server = Server::new("no-prices");
        let conv = server.conversation.clone();
        server.write(
            &conv,
            "long.jsonl",
            "{\"type\":\"assistant\",\"timestamp\":\"2026-11-01T10:00:00Z\",\"requestId\":\"req_l\",\"message\":{\"id\":\"msg_l\",\"model\":\"claude-haiku-5-5\",\"usage\":{\"input_tokens\":200000,\"output_tokens\":1000}}}\n",
        );
        let prices = crate::prices::for_db(&server.root.join("flotilla.db"));
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{DATA}/prices/litellm.json")).unwrap(),
        )
        .unwrap();
        // A read with the first fetch failing: read, but nothing counted or moved on.
        let c = cursor(&server.store, "t1", &conv);
        assert_eq!(records(&read(&server.project(&conv), &c), c).0.len(), 1);
        assert!(prices.for_counting_with(NOW, || None).is_none());
        assert_eq!(
            cursor(&server.store, "t1", &conv),
            Cursor {
                conversation: conv.clone(),
                ..Cursor::default()
            }
        );
        // The next read, a minute on, with the prices fetched: counted, at Haiku 5.5's 100k tier.
        let rates = prices
            .for_counting_with(NOW + 60_000, || Some(doc.clone()))
            .unwrap();
        let mut server = server;
        server.rates = (*rates).clone();
        assert_eq!(server.read(), 1);
        assert!((server.cost() - 0.1025).abs() < 1e-12, "{}", server.cost());
        // Fetched, the table is used as it is.
        assert!(
            prices
                .for_counting_with(NOW + 120_000, || panic!("fetched again"))
                .is_some()
        );
    }

    #[test]
    fn a_conversation_started_again_counts_nothing_twice() {
        let mut server = Server::new("again");
        server.put("server-1", SESSION, CLAUDE);
        assert_eq!(server.read(), 4);
        let before = server.totals();
        // The thread's next conversation, with a session resumed from the last one (its
        // replies copied): read from the start, and none of it is new.
        server.conversation = "server-2".into();
        server.put("server-2", SESSION, CLAUDE);
        server.put("server-2", "resumed.jsonl", CLAUDE);
        assert_eq!(server.read(), 0);
        assert_eq!(
            cursor(&server.store, "t1", "server-2").files.len(),
            2,
            "the last conversation's files are let go"
        );
        // A file made again at the same path, with other replies, is read from its start.
        server.write("server-2", SESSION, "{\"type\":\"assistant\",\"timestamp\":\"2026-11-01T13:30:00Z\",\"message\":{\"model\":\"claude-haiku-5-5\",\"id\":\"msg_new\",\"usage\":{\"input_tokens\":5,\"output_tokens\":6}}}\n");
        assert_eq!(server.read(), 1);
        assert_eq!(server.totals()[0].2, before[0].2 + 1);
        // A file gone is let go.
        std::fs::remove_file(server.project("server-2").join("resumed.jsonl")).unwrap();
        assert_eq!(server.read(), 0);
        assert_eq!(cursor(&server.store, "t1", "server-2").files.len(), 1);
    }

    /// Each request's context tier is decided as it's counted: two requests below Haiku 5.5's
    /// 100k threshold in an hour stay at the base rates however much they come to together,
    /// and one past it is kept apart, at its tier's.
    #[test]
    fn a_long_prompt_is_kept_and_priced_at_its_tier() {
        let store = Store::open_in_memory().unwrap();
        let rates = prices();
        let rec = |key: &str, input: u64, cache_read: u64| Record {
            provider: "claude-code",
            at_ms: NOW - 1,
            model: "claude-haiku-5-5[1m]".into(),
            tokens: t(input, cache_read, 0, 1_000, 0),
            cache_write_1h: 0,
            speed: Speed::Standard,
            reported_usd: None,
            key: key.into(),
        };
        let all = [
            rec("a", 60_000, 0),
            rec("b", 20_000, 40_000),
            rec("c", 150_000, 50_000),
        ];
        assert_eq!(
            keep(&store, "t1", &all, &Cursor::default(), &rates, NOW).unwrap(),
            3
        );
        let v = view(&store, &rates, None, NOW).unwrap();
        let rows: Vec<(u64, u64, f64)> = v
            .hours
            .iter()
            .map(|h| {
                (
                    h.requests,
                    h.tokens.input + h.tokens.cache_read,
                    h.cost.unwrap().total(),
                )
            })
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        // Base: 80k in at $0.10, 40k from the cache at $0.01, 2k out at $0.50 a million.
        assert_eq!((rows[0].0, rows[0].1), (2, 120_000));
        assert!(
            (rows[0].2 - (80_000. * 0.1e-6 + 40_000. * 0.01e-6 + 2_000. * 0.5e-6)).abs() < 1e-12,
            "{rows:?}"
        );
        // Past 100k: 150k in at $0.50, 50k from the cache at $0.05, 1k out at $2.50.
        assert_eq!((rows[1].0, rows[1].1), (1, 200_000));
        assert!(
            (rows[1].2 - (150_000. * 0.5e-6 + 50_000. * 0.05e-6 + 1_000. * 2.5e-6)).abs() < 1e-12,
            "{rows:?}"
        );
    }

    /// Before there are prices (the first fetch failed), nothing is counted and the cursor
    /// stays: once they're fetched, the same records are read again and a long prompt is at
    /// its tier, not kept for good at the base rates.
    #[test]
    fn claude_counts_advisors_at_their_model_and_skips_placeholders() {
        let v = json!({"timestamp": "2026-11-01T10:00:00Z", "requestId": "req_1", "sessionId": "s", "message": {"id": "msg_1", "model": "claude-opus-5-5", "usage": {
            "input_tokens": 10, "cache_read_input_tokens": 20, "cache_creation_input_tokens": 30, "output_tokens": 40, "speed": "fast",
            "cache_creation": {"ephemeral_5m_input_tokens": 18, "ephemeral_1h_input_tokens": 12},
            "iterations": [{"type": "advisor_message", "model": "claude-fable-5-1", "input_tokens": 1, "output_tokens": 2, "cache_creation_input_tokens": 3, "cache_creation": {"ephemeral_1h_input_tokens": 9}}, {"type": "other"}]}}});
        let r = claude(&v);
        assert_eq!(r.len(), 2);
        assert_eq!(
            (
                r[0].key.as_str(),
                r[0].speed,
                r[0].tokens,
                r[0].cache_write_1h
            ),
            ("claude:msg_1:req_1", Speed::Fast, t(10, 20, 30, 40, 0), 12)
        );
        // An hour's writes are no more than the writes.
        assert_eq!(
            (
                r[1].model.as_str(),
                r[1].key.as_str(),
                r[1].tokens,
                r[1].cache_write_1h
            ),
            (
                "claude-fable-5-1",
                "claude:msg_1:req_1:advisor:0",
                t(1, 0, 3, 2, 0),
                3
            )
        );
        let mut synthetic = v.clone();
        synthetic["message"]["model"] = json!("<synthetic>");
        assert!(claude(&synthetic).is_empty());
    }

    /// The view prices each hour as T3 does; a model with no known price has tokens and no
    /// cost; what's older than kept is dropped.
    #[test]
    fn the_view_prices_what_it_can() {
        let store = Store::open_in_memory().unwrap();
        let rates = prices();
        let rec = |key: &str, model: &str, at_ms: i64| Record {
            provider: "claude-code",
            at_ms,
            model: model.into(),
            tokens: t(50_000, 0, 0, 50_000, 0),
            cache_write_1h: 0,
            speed: Speed::Standard,
            reported_usd: None,
            key: key.into(),
        };
        let old = NOW - (KEEP_DAYS + 1) * DAY_MS;
        let all = [
            rec("a", "claude-haiku-5-5", NOW - 1),
            rec("b", "mystery-1", NOW - 2),
            rec("a", "claude-haiku-5-5", NOW - 1),
            rec("c", "claude-haiku-5-5", old),
        ];
        assert_eq!(
            keep(&store, "t1", &all, &Cursor::default(), &rates, NOW).unwrap(),
            2
        );
        let v = view(&store, &rates, Some(5), NOW).unwrap();
        assert_eq!(
            (v.read_ms, v.prices_ms, v.hours.len()),
            (Some(NOW), Some(5), 2)
        );
        let haiku = v
            .hours
            .iter()
            .find(|h| h.model == "claude-haiku-5-5")
            .unwrap();
        assert_eq!((haiku.requests, haiku.hour_ms % BUCKET_MS), (1, 0));
        // 50k in at $0.10 and out at $0.50 a million (below its 100k tier).
        assert!((haiku.cost.unwrap().total() - 0.03).abs() < 1e-9);
        assert_eq!(
            v.hours
                .iter()
                .find(|h| h.model == "mystery-1")
                .unwrap()
                .cost,
            None
        );
        // Deleting the thread keeps what it spent.
        store.delete_thread("t1").unwrap();
        assert_eq!(view(&store, &rates, None, NOW).unwrap().hours.len(), 2);
        assert_eq!(
            cursor(&store, "t1", "server-1"),
            Cursor {
                conversation: "server-1".into(),
                ..Cursor::default()
            }
        );
    }

    /// Where a time zone is half or three quarters of an hour off UTC (India, Nepal, Chatham),
    /// a request just after local midnight is that day's, and one just before is the day
    /// before's, however close: as each client adds them up into its own days.
    #[test]
    fn a_request_counts_on_its_own_local_day_in_every_time_zone() {
        let rates = prices();
        let rec = |key: &str, at_ms: i64| Record {
            provider: "claude-code",
            at_ms,
            model: "claude-x".into(),
            tokens: t(1, 0, 0, 0, 0),
            cache_write_1h: 0,
            speed: Speed::Standard,
            reported_usd: None,
            key: key.into(),
        };
        let min = 60_000;
        let day = (NOW / DAY_MS - 3) * DAY_MS;
        for offset in [
            5 * 60 + 30,
            5 * 60 + 45,
            12 * 60 + 45,
            -(3 * 60 + 30),
            -(9 * 60 + 30),
        ] {
            let offset_ms = offset * min;
            // Local midnight, in UTC.
            let midnight = day + DAY_MS - offset_ms;
            let store = Store::open_in_memory().unwrap();
            keep(
                &store,
                "t1",
                &[
                    rec("before", midnight - 5 * min),
                    rec("after", midnight + 5 * min),
                    rec("late", midnight + 14 * min),
                ],
                &Cursor::default(),
                &rates,
                NOW,
            )
            .unwrap();
            let v = view(&store, &rates, None, NOW).unwrap();
            let day_of = |ms: i64| (ms + offset_ms).div_euclid(DAY_MS);
            let today = day_of(NOW);
            let s = flotilla_model::spend::summarize(&v, today, day_of, None);
            let on = |d: i64| s.days.iter().find(|x| x.day == d).map_or(0, |x| x.tokens);
            let local = day_of(midnight);
            assert_eq!(
                (on(local - 1), on(local)),
                (1, 2),
                "UTC{:+}:{:02}",
                offset / 60,
                (offset % 60).abs()
            );
        }
    }
}
