//! How full a thread's context is, and its agent account's usage limits, from Claude Code's
//! own records on the server. Its stream carries each reply's token counts, and so does its
//! session's transcript, which [`read`] reads with the thread's subagents and what it spent
//! ([`read_records`]): the server's own files, nothing asked of the VM.
//!
//! Two things are slower and asked for only when due ([`Ask`]): the model's window (Claude
//! Code answers its `/context` in seconds, on settings of its own, so only between turns, then
//! kept for the model: [`known_window`]), and the account's limits as Anthropic tells them now
//! (a request with the server's Claude Code token; at most once a minute per account). Both
//! are asked through [`Asking`], which tests answer with recordings.

use crate::error::Result;
use crate::lineage::Lineage;
use crate::server_agents::sessions::Session;
use crate::store::Store;
use crate::util::iso_to_ms;
use chrono::SecondsFormat;
use flotilla_proto::{AccountLimits, ContextUse, LimitReading, LimitWindow};
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

/// What a read should do besides the counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ask {
    /// The model's window as already known (see [`known_window`]): Claude Code isn't asked.
    pub window: Option<u64>,
    /// Ask Claude Code for the model's window. Only between turns.
    pub probe: bool,
    /// Ask the account's service for its limits now.
    pub limits: bool,
}

/// What the records say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    pub context: Option<ContextUse>,
    /// The window Claude Code was asked for ([`Ask::probe`]), to keep for the thread's model.
    pub probed: Option<u64>,
    pub limits: Option<AccountLimits>,
}

/// The account whose limits an agent spends, where Flotilla reads them: Claude Code's Claude
/// login.
pub fn account_of(provider: &str) -> Option<&'static str> {
    match provider {
        "claude-code" => Some("claude"),
        _ => None,
    }
}

/// Asks Claude Code for its answer to `/context` for a model (`--output-format json`).
pub type AskContext = Box<dyn Fn(&str) -> Option<String>>;
/// Asks for Claude's `/api/oauth/usage` for the account, now.
pub type AskUsage = Box<dyn Fn() -> Option<Value>>;

/// How the slower questions are asked ([`Ask`]).
pub struct Asking {
    pub context: AskContext,
    pub usage: AskUsage,
}

impl Asking {
    /// Asked on the server: `claude` (`FLOTILLA_CLAUDE`) and Anthropic, with the token the
    /// server keeps (`crate::secrets::claude_token`). Without one, no limits are asked.
    pub fn on_server() -> Asking {
        let token = || crate::secrets::claude_token().ok().flatten();
        Asking {
            context: Box::new(move |model| ask_context(model, token())),
            usage: Box::new(move || ask_usage(&token()?)),
        }
    }
}

/// How long Claude Code may take to answer `/context`.
const CONTEXT_WAIT: Duration = Duration::from_secs(30);

/// `claude -p /context` for `model`, on settings of its own in a folder of its own, thrown
/// away after (Claude Code rewrites its settings as it runs, and the agents' own may be in use
/// by a turn starting now). Kept nowhere.
fn ask_context(model: &str, token: Option<String>) -> Option<String> {
    let dir = std::env::temp_dir().join(format!("flotilla-context-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).ok()?;
    let mut c = std::process::Command::new(crate::server_agents::claude_bin());
    c.args([
        "-p",
        "/context",
        "--model",
        model,
        "--no-session-persistence",
        "--output-format",
        "json",
    ])
    .env_clear();
    for k in ["PATH", "HOME", "USER", "LANG", "LC_ALL", "TMPDIR"] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c.env("CLAUDE_CONFIG_DIR", &dir)
        .env("DISABLE_AUTOUPDATER", "1")
        .current_dir(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    if let Some(t) = token {
        c.env("CLAUDE_CODE_OAUTH_TOKEN", t);
    }
    let out = c.spawn().ok().and_then(|mut child| {
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stdout.read_to_string(&mut s);
            s
        });
        let began = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if began.elapsed() < CONTEXT_WAIT => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        reader.join().ok()
    });
    let _ = std::fs::remove_dir_all(&dir);
    out.filter(|o| !o.trim().is_empty())
}

/// Claude's `/api/oauth/usage` with the server's Claude Code token.
fn ask_usage(token: &str) -> Option<Value> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?
        .get("https://api.anthropic.com/api/oauth/usage")
        .bearer_auth(token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .ok()
}

/// What one read of a conversation's records found ([`read_records`]).
#[derive(Debug, Clone, Default)]
pub struct Records {
    pub lineage: Lineage,
    pub reading: Option<Reading>,
    /// What its agents spent since `spend`'s cursor, when asked for.
    pub spent: Option<crate::spend::Reading>,
}

/// A conversation's subagents, how full its context is (and what `ask` asks for besides), and
/// with a `spend` cursor, what its agents spent since it: all from its Claude Code session on
/// the server (`ServerAgents::session`). Before it has one, nothing.
pub fn read_records(
    session: Option<&Session>,
    ask: &Ask,
    spend: Option<&crate::spend::Cursor>,
    asking: &Asking,
) -> Records {
    let Some(session) = session else {
        return Records::default();
    };
    Records {
        lineage: crate::lineage::read(session),
        reading: read(session, ask, asking, crate::util::now_ms()),
        spent: spend.map(|c| crate::spend::read(session.project(), c)),
    }
}

/// How much of a transcript's end is read for its latest reply.
const TAIL_BYTES: u64 = 4 << 20;
/// Of its newest replies' lines, how many are looked through for one of its own.
const NEWEST_REPLIES: usize = 40;

/// The newest whole lines of a file, newest first: at most [`TAIL_BYTES`] of its end. A line
/// still being written (no newline yet) is left out.
fn newest_lines(path: &std::path::Path) -> Vec<String> {
    let Ok(mut f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(TAIL_BYTES);
    if f.seek(SeekFrom::Start(from)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if f.take(TAIL_BYTES).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let Some(end) = text.rfind('\n') else {
        return Vec::new();
    };
    let mut lines: Vec<&str> = text[..end].split('\n').collect();
    // Begun before what was read: not whole.
    if from > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    lines.into_iter().rev().map(str::to_string).collect()
}

/// How full a session's context is, from its own latest reply (not a subagent's, nor one
/// Claude Code wrote itself), and what `ask` asks for besides. None before it has replied.
pub fn read(session: &Session, ask: &Ask, asking: &Asking, now_ms: i64) -> Option<Reading> {
    let last = newest_lines(&session.file)
        .iter()
        .filter(|l| l.contains("\"type\":\"assistant\""))
        .take(NEWEST_REPLIES)
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| {
            v["isSidechain"].as_bool() != Some(true)
                && v["message"]["usage"].is_object()
                && v["message"]["model"].as_str() != Some("<synthetic>")
        })?;
    let model = last["requestedModel"]
        .as_str()
        .or(last["message"]["model"].as_str())
        .map(str::to_string);
    let u = &last["message"]["usage"];
    let window_text = match (&model, ask.window) {
        (Some(m), None) if ask.probe && !m.is_empty() => {
            (asking.context)(m).and_then(|out| window_text(&out))
        }
        _ => None,
    };
    let usage = if ask.limits { (asking.usage)() } else { None };
    let v = json!({
        "harness": "claude-code",
        "at": last["timestamp"],
        "model": model,
        "usage": {
            "input_tokens": u["input_tokens"],
            "cache_creation_input_tokens": u["cache_creation_input_tokens"],
            "cache_read_input_tokens": u["cache_read_input_tokens"],
            "output_tokens": u["output_tokens"],
        },
        "window": ask.window,
        "window_text": window_text,
        "claude_usage": usage,
    });
    Some(reading(&v, ask, now_ms))
}

/// The window in Claude Code's answer to `/context` ("**Tokens:** 14k / 1m (1%)": "1m").
fn window_text(out: &str) -> Option<String> {
    let v: Value = serde_json::from_str(out).ok()?;
    let result = v["result"].as_str()?;
    let line = &result[result.find("Tokens:")?..];
    let line = line.lines().next()?;
    let after = line[line.find('/')? + 1..].trim_start();
    let n = after
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(after.len());
    let unit = after[n..]
        .chars()
        .next()
        .filter(|c| matches!(c, 'k' | 'K' | 'm' | 'M'));
    let text = format!(
        "{}{}",
        &after[..n],
        unit.map(String::from).unwrap_or_default()
    );
    (n > 0).then_some(text)
}

/// What the records say, as [`read`] gathers it: Claude Code's latest reply (`at`, `model`,
/// `usage`), the window known (`window`) or Claude Code's (`window_text`), and the account's
/// limits (`claude_usage`). `now_ms`: when it was read (the limits a service gave now).
pub fn reading(v: &Value, ask: &Ask, now_ms: i64) -> Reading {
    let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    if v.get("harness").and_then(Value::as_str) != Some("claude-code") {
        return Reading::default();
    }
    let at_ms = match v.get("at") {
        Some(Value::String(t)) => iso_to_ms(t),
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    };
    let window = v.get("window").and_then(Value::as_u64).filter(|w| *w > 0);
    let used = v.get("usage").filter(|u| u.is_object()).map(|u| {
        n(u, "input_tokens")
            + n(u, "cache_creation_input_tokens")
            + n(u, "cache_read_input_tokens")
            + n(u, "output_tokens")
    });
    let text = v
        .get("window_text")
        .and_then(Value::as_str)
        .and_then(tokens_text);
    let limits = v
        .get("claude_usage")
        .filter(|u| u.is_object())
        .map(|u| claude_limits(u, now_ms));
    let context = used.filter(|u| *u > 0).map(|used| ContextUse {
        used,
        window: window.or(text),
        model: s("model"),
        account: Some("claude".to_string()),
        at_ms,
    });
    Reading {
        context,
        probed: text.filter(|_| ask.window.is_none()),
        limits: limits.filter(|l| !l.windows.is_empty()),
    }
}

/// "200k", "1m", "1.5m" (Claude Code's `/context`) as a count.
fn tokens_text(t: &str) -> Option<u64> {
    let t = t.trim().to_ascii_lowercase();
    let (num, scale) = match t.chars().last()? {
        'k' => (&t[..t.len() - 1], 1_000.),
        'm' => (&t[..t.len() - 1], 1_000_000.),
        _ => (t.as_str(), 1.),
    };
    let n: f64 = num.parse().ok()?;
    (n > 0.).then(|| (n * scale).round() as u64)
}

/// A share used, in whole percent, rounded down: only an allowance all used up reads 100.
fn percent(v: &Value) -> Option<u8> {
    v.as_f64()
        .filter(|p| p.is_finite())
        .map(|p| p.clamp(0., 100.).floor() as u8)
}

/// A reset time as RFC 3339 in UTC, to the second.
fn rfc3339(t: &str) -> Option<String> {
    crate::util::parse_iso(t).map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true))
}

/// Claude's `/api/oauth/usage`: the 5-hour and weekly windows, the
/// weekly ones for one model (Opus, Sonnet, and those its `limits` list names), each with
/// its use (0 to 100) and reset.
pub fn claude_limits(u: &Value, now_ms: i64) -> AccountLimits {
    let mut windows: Vec<LimitWindow> = Vec::new();
    let mut add = |id: String,
                   label: String,
                   minutes: u32,
                   scope: Option<&str>,
                   used: Option<u8>,
                   resets: Option<&str>| {
        if let Some(used) = used
            && !windows.iter().any(|w| w.id == id)
        {
            let scope = scope.map(str::to_string);
            windows.push(LimitWindow {
                id,
                label,
                used,
                resets_at: resets.and_then(rfc3339),
                minutes: Some(minutes),
                scope,
                earlier: None,
            });
        }
    };
    let legacy = [
        ("five_hour", "5-hour", 300, None),
        ("seven_day", "Weekly", 10080, None),
        ("seven_day_opus", "Weekly · Opus", 10080, Some("Opus")),
        ("seven_day_sonnet", "Weekly · Sonnet", 10080, Some("Sonnet")),
    ];
    for (key, label, minutes, scope) in legacy {
        let w = &u[key];
        add(
            key.into(),
            label.into(),
            minutes,
            scope,
            w.get("utilization").and_then(percent),
            w.get("resets_at").and_then(Value::as_str),
        );
    }
    for l in u
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (base, label, minutes) = match l.get("group").and_then(Value::as_str) {
            Some("weekly") => ("seven_day", "Weekly", 10080),
            Some("session" | "five_hour") => ("five_hour", "5-hour", 300),
            _ => continue,
        };
        // The model it's for: its name, or as Anthropic gives it, `{model: {display_name}}`.
        let scope = l
            .get("scope")
            .and_then(|s| {
                s.as_str()
                    .or_else(|| s.pointer("/model/display_name")?.as_str())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (id, label) = match scope {
            Some(model) => (
                format!("{base}_{}", slug(model)),
                format!("{label} · {model}"),
            ),
            None => (base.to_string(), label.to_string()),
        };
        add(
            id,
            label,
            minutes,
            scope,
            l.get("percent").and_then(percent),
            l.get("resets_at").and_then(Value::as_str),
        );
    }
    AccountLimits {
        account: "claude".into(),
        plan: None,
        windows,
        read_ms: now_ms,
    }
}

fn slug(s: &str) -> String {
    s.to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn context_key(thread_id: &str) -> String {
    format!("context:{thread_id}")
}

/// What was last read for a thread.
pub fn stored_context(store: &Store, thread_id: &str) -> Option<ContextUse> {
    store
        .kv_get(&context_key(thread_id))
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok())
}

/// Keep a thread's context (an older record than the one kept is left); whether it changed.
pub fn store_context(store: &Store, thread_id: &str, c: &ContextUse) -> Result<bool> {
    let old = stored_context(store, thread_id);
    if old.as_ref() == Some(c)
        || old
            .as_ref()
            .and_then(|o| o.at_ms)
            .zip(c.at_ms)
            .is_some_and(|(o, n)| n < o)
    {
        return Ok(false);
    }
    store.kv_set(&context_key(thread_id), &serde_json::to_string(c)?)?;
    Ok(true)
}

fn window_key(provider: &str, model: &str) -> String {
    format!("context_window:{provider}:{model}")
}

/// A model's window, as its harness gave it once.
pub fn known_window(store: &Store, provider: &str, model: &str) -> Option<u64> {
    store
        .kv_get(&window_key(provider, model))
        .ok()
        .flatten()
        .and_then(|w| w.parse().ok())
}

pub fn keep_window(store: &Store, provider: &str, model: &str, window: u64) -> Result<()> {
    store.kv_set(&window_key(provider, model), &window.to_string())
}

/// Every account's limits as last read, by name.
pub fn all_limits(store: &Store) -> Vec<AccountLimits> {
    let mut all: Vec<AccountLimits> = store
        .kv_with_prefix("limits:")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, j)| serde_json::from_str(&j).ok())
        .collect();
    for l in &mut all {
        let log = limits_log(store, &l.account);
        for w in &mut l.windows {
            w.earlier = earlier(&log, w, l.read_ms);
        }
    }
    all.sort_by(|a, b| a.account.cmp(&b.account));
    all
}

/// Keep an account's limits, unless those kept were read later; whether they changed. Each
/// is logged too (see [`Logged`]), for the pace over the last day.
pub fn store_limits(store: &Store, l: &AccountLimits) -> Result<bool> {
    let key = format!("limits:{}", l.account);
    let old: Option<AccountLimits> = store
        .kv_get(&key)?
        .and_then(|j| serde_json::from_str(&j).ok());
    if old
        .as_ref()
        .is_some_and(|o| o.read_ms > l.read_ms || o == l)
    {
        return Ok(false);
    }
    store.kv_set(&key, &serde_json::to_string(l)?)?;
    log_limits(store, l)?;
    Ok(true)
}

/// How long one window's pace looks back: the last day.
pub const PACE_SPAN_MS: i64 = 86_400_000;
/// Readings logged at most this often; the rest in between are let go.
const LOG_EVERY_MS: i64 = 30 * 60_000;
/// Readings kept this long: a week's window and a day over.
const LOG_KEEP_MS: i64 = 8 * 86_400_000;
/// Two readings are of the same window if their resets are this close (a service may round).
const SAME_RESET_MS: i64 = 3_600_000;

/// An account's limits as read at a moment, as logged: each window's id, use and reset (ms).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Logged {
    at: i64,
    windows: Vec<(String, u8, Option<i64>)>,
}

fn log_key(account: &str) -> String {
    format!("limits-log:{account}")
}

fn limits_log(store: &Store, account: &str) -> Vec<Logged> {
    store
        .kv_get(&log_key(account))
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default()
}

/// Log `l` if the latest logged is [`LOG_EVERY_MS`] older, letting go of what's past
/// [`LOG_KEEP_MS`].
fn log_limits(store: &Store, l: &AccountLimits) -> Result<()> {
    let mut log = limits_log(store, &l.account);
    if log
        .last()
        .is_some_and(|last| l.read_ms - last.at < LOG_EVERY_MS)
    {
        return Ok(());
    }
    log.retain(|e| e.at > l.read_ms - LOG_KEEP_MS);
    log.push(Logged {
        at: l.read_ms,
        windows: l
            .windows
            .iter()
            .map(|w| {
                let resets = w.resets_at.as_deref().and_then(iso_to_ms);
                (w.id.clone(), w.used, resets)
            })
            .collect(),
    });
    store.kv_set(&log_key(&l.account), &serde_json::to_string(&log)?)
}

/// `w`'s latest logged reading from [`PACE_SPAN_MS`] or more before `read_ms`, of this same
/// window (one reset about when it does: not the window before).
fn earlier(log: &[Logged], w: &LimitWindow, read_ms: i64) -> Option<LimitReading> {
    let resets = w.resets_at.as_deref().and_then(iso_to_ms)?;
    log.iter()
        .rev()
        .filter(|e| e.at <= read_ms - PACE_SPAN_MS)
        .find_map(|e| {
            e.windows
                .iter()
                .find(|(id, _, r)| {
                    id == &w.id && r.is_some_and(|r| (r - resets).abs() < SAME_RESET_MS)
                })
                .map(|(_, used, _)| LimitReading {
                    used: *used,
                    at_ms: e.at,
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use std::path::PathBuf;

    const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata");
    const NOW: i64 = 1_793_540_000_000;

    fn printed(name: &str) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(format!("{DATA}/meter/printed/{name}.json")).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn reads_what_was_gathered() {
        // Recorded on 2026-11-01 after a thread's second turn, asked for the window and limits.
        let ask = Ask {
            probe: true,
            limits: true,
            ..Ask::default()
        };
        let r = reading(&printed("claude"), &ask, NOW);
        let c = r.context.unwrap();
        // The latest reply's input (2 + 1,252 written to the cache + 22,218 read from it) and output.
        assert_eq!(
            (c.used, c.window, c.account.as_deref(), c.model.as_deref()),
            (
                23_767,
                Some(1_000_000),
                Some("claude"),
                Some("claude-haiku-5-5")
            )
        );
        assert_eq!(c.at_ms, iso_to_ms("2026-11-01T13:25:20.284Z"));
        assert_eq!(r.probed, Some(1_000_000));
        let l = r.limits.unwrap();
        assert_eq!(
            (l.account.as_str(), l.plan.as_deref(), l.read_ms),
            ("claude", None, NOW)
        );
        let shown: Vec<(&str, &str, u8, Option<&str>)> = l
            .windows
            .iter()
            .map(|w| {
                (
                    w.id.as_str(),
                    w.label.as_str(),
                    w.used,
                    w.resets_at.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("seven_day", "Weekly", 93, Some("2026-11-01T15:00:00Z")),
                (
                    "seven_day_fable",
                    "Weekly · Fable",
                    26,
                    Some("2026-11-01T14:59:59Z")
                )
            ]
        );
        // A window already known isn't kept again.
        assert_eq!(
            reading(
                &printed("claude"),
                &Ask {
                    window: Some(1_000_000),
                    ..ask
                },
                NOW
            )
            .probed,
            None
        );
        assert_eq!(reading(&json!({}), &ask, NOW), Reading::default());
    }

    #[test]
    fn reads_each_services_limits() {
        // Claude's 5-hour and per-model weekly windows, and none twice.
        let u = serde_json::json!({
            "five_hour": {"utilization": 12.5, "resets_at": "2026-11-01T17:00:00.5+00:00"},
            "seven_day": {"utilization": 40.0, "resets_at": "2026-11-05T15:00:00+00:00"},
            "seven_day_opus": {"utilization": 3.0, "resets_at": null},
            "limits": [
                {"kind": "weekly_all", "group": "weekly", "percent": 40, "resets_at": "2026-11-05T15:00:00+00:00", "scope": null},
                {"kind": "weekly_scoped", "group": "weekly", "percent": 7, "resets_at": "2026-11-05T15:00:00+00:00", "scope": "Fable"},
                {"kind": "spend", "group": "monthly", "percent": 1, "scope": null}
            ]
        });
        let l = claude_limits(&u, 1);
        // (id, label, used, resets, scope)
        type Row<'a> = (&'a str, &'a str, u8, Option<&'a str>, Option<&'a str>);
        let ids: Vec<Row> = l
            .windows
            .iter()
            .map(|w| {
                (
                    w.id.as_str(),
                    w.label.as_str(),
                    w.used,
                    w.resets_at.as_deref(),
                    w.scope.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            ids,
            [
                (
                    "five_hour",
                    "5-hour",
                    12,
                    Some("2026-11-01T17:00:00Z"),
                    None
                ),
                (
                    "seven_day",
                    "Weekly",
                    40,
                    Some("2026-11-05T15:00:00Z"),
                    None
                ),
                ("seven_day_opus", "Weekly · Opus", 3, None, Some("Opus")),
                (
                    "seven_day_fable",
                    "Weekly · Fable",
                    7,
                    Some("2026-11-05T15:00:00Z"),
                    Some("Fable")
                ),
            ]
        );
        assert_eq!(tokens_text("200k"), Some(200_000));
        assert_eq!(tokens_text("1m"), Some(1_000_000));
        assert_eq!(tokens_text("1.5M"), Some(1_500_000));
        assert_eq!(tokens_text(""), None);
        assert_eq!(tokens_text("lots"), None);
    }

    #[test]
    fn keeps_the_newest() {
        let store = Store::open_in_memory().unwrap();
        let c = |used, at| ContextUse {
            used,
            at_ms: Some(at),
            ..Default::default()
        };
        assert!(store_context(&store, "t1", &c(10, 2)).unwrap());
        assert!(!store_context(&store, "t1", &c(10, 2)).unwrap());
        assert!(
            !store_context(&store, "t1", &c(5, 1)).unwrap(),
            "an older record"
        );
        assert!(store_context(&store, "t1", &c(20, 3)).unwrap());
        assert_eq!(stored_context(&store, "t1"), Some(c(20, 3)));
        let l = |used, read_ms| AccountLimits {
            account: "claude".into(),
            windows: vec![LimitWindow {
                used,
                ..Default::default()
            }],
            read_ms,
            plan: None,
        };
        assert!(store_limits(&store, &l(90, 2)).unwrap());
        assert!(!store_limits(&store, &l(80, 1)).unwrap(), "read earlier");
        assert!(store_limits(&store, &l(95, 3)).unwrap());
        assert_eq!(all_limits(&store), [l(95, 3)]);
        assert_eq!(known_window(&store, "claude-code", "m"), None);
        keep_window(&store, "claude-code", "m", 200_000).unwrap();
        assert_eq!(known_window(&store, "claude-code", "m"), Some(200_000));
        store.delete_thread("t1").unwrap();
        assert_eq!(stored_context(&store, "t1"), None);
    }

    /// Each account's readings are logged half-hourly, and each window it's read with comes
    /// with its own reading from a day or more before: the latest such, of this window alone.
    #[test]
    fn limits_come_with_a_reading_from_a_day_before() {
        let store = Store::open_in_memory().unwrap();
        let (min, hour) = (60_000, 3_600_000);
        let t0 = 1_793_540_000_000;
        let l = |used, read_ms, resets: i64| AccountLimits {
            account: "claude".into(),
            windows: vec![LimitWindow {
                id: "seven_day".into(),
                used,
                resets_at: Some(Utc.timestamp_millis_opt(resets).unwrap().to_rfc3339()),
                minutes: Some(10080),
                ..Default::default()
            }],
            read_ms,
            plan: None,
        };
        let next = t0 + 100 * hour;
        // The window before: never this one's earlier reading.
        store_limits(&store, &l(90, t0, t0 + hour)).unwrap();
        store_limits(&store, &l(10, t0 + 2 * hour, next)).unwrap();
        // Ten minutes on: not logged.
        store_limits(&store, &l(12, t0 + 2 * hour + 10 * min, next)).unwrap();
        store_limits(&store, &l(20, t0 + 3 * hour, next)).unwrap();
        assert_eq!(limits_log(&store, "claude").len(), 3);
        let earlier_at = |read_ms| {
            store_limits(&store, &l(50, read_ms, next)).unwrap();
            all_limits(&store)[0].windows[0].earlier
        };
        assert_eq!(earlier_at(t0 + 20 * hour), None, "none a day back yet");
        assert_eq!(
            earlier_at(t0 + 26 * hour + 30 * min),
            Some(LimitReading {
                used: 10,
                at_ms: t0 + 2 * hour
            })
        );
        assert_eq!(
            earlier_at(t0 + 27 * hour + 30 * min),
            Some(LimitReading {
                used: 20,
                at_ms: t0 + 3 * hour
            }),
            "the latest a day back"
        );
        // A week on, what's past 8 days is let go.
        store_limits(&store, &l(60, t0 + 9 * 24 * hour, next)).unwrap();
        assert!(
            limits_log(&store, "claude")
                .iter()
                .all(|e| e.at > t0 + 24 * hour)
        );
    }

    const SESSION: &str = "a1ba490d-5359-4bfc-a174-265fd7496167";

    /// A config dir on the server with a session recorded there on 2026-12-04 (Haiku 5.5:
    /// a turn that ran a subagent, then another).
    struct Server {
        root: PathBuf,
        session: Session,
    }

    impl Server {
        fn new(name: &str) -> Server {
            let root = std::env::temp_dir().join(format!(
                "flotilla-meter-{name}-{}-{}",
                std::process::id(),
                crate::util::now_ms()
            ));
            let project = root.join("claude/projects/-work");
            std::fs::create_dir_all(&project).unwrap();
            let file = project.join(format!("{SESSION}.jsonl"));
            std::fs::copy(format!("{DATA}/server/{SESSION}.jsonl"), &file).unwrap();
            Server {
                root,
                session: Session {
                    id: SESSION.into(),
                    file,
                },
            }
        }

        fn append(&self, text: &str) {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&self.session.file)
                .unwrap();
            f.write_all(text.as_bytes()).unwrap();
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Recordings for the questions, and what was asked: never the real `claude` or Anthropic.
    fn recorded(asked: std::rc::Rc<std::cell::RefCell<Vec<String>>>) -> Asking {
        let (a, b) = (asked.clone(), asked);
        Asking {
            context: Box::new(move |model| {
                a.borrow_mut().push(format!("context {model}"));
                std::fs::read_to_string(format!("{DATA}/server/context.json")).ok()
            }),
            usage: Box::new(move || {
                b.borrow_mut().push("usage".into());
                serde_json::from_str(
                    &std::fs::read_to_string(format!("{DATA}/meter/claude/oauth-usage.json"))
                        .unwrap(),
                )
                .ok()
            }),
        }
    }

    #[test]
    fn reads_a_sessions_context_on_the_server() {
        let server = Server::new("context");
        let asked = std::rc::Rc::default();
        let asking = recorded(std::rc::Rc::clone(&asked));
        // Between turns, with the limits due: the session's last reply of its own (not its
        // subagent's), the window from /context and the account's limits as Anthropic gives
        // them.
        let ask = Ask {
            probe: true,
            limits: true,
            ..Ask::default()
        };
        let r = read(&server.session, &ask, &asking, NOW).unwrap();
        let c = r.context.unwrap();
        // 2 in, 3,883 written to the cache, 6,329 read from it, 3 out.
        assert_eq!(
            (c.used, c.window, c.model.as_deref(), c.account.as_deref()),
            (
                10_217,
                Some(1_000_000),
                Some("claude-haiku-5-5"),
                Some("claude")
            )
        );
        assert_eq!(c.at_ms, iso_to_ms("2026-12-04T20:05:59.600Z"));
        assert_eq!(r.probed, Some(1_000_000));
        let l = r.limits.unwrap();
        assert_eq!(
            l.windows
                .iter()
                .map(|w| (w.label.as_str(), w.used))
                .collect::<Vec<_>>(),
            [("Weekly", 87), ("Weekly · Fable", 16)]
        );
        assert_eq!(
            *asked.borrow(),
            ["context claude-haiku-5-5".to_string(), "usage".into()]
        );
        // During a turn: the window as known, nothing asked. A reply half written, and one
        // Claude Code wrote itself, are passed over.
        server.append(r#"{"type":"assistant","isSidechain":false,"timestamp":"2026-12-04T20:07:00.000Z","message":{"model":"<synthetic>","usage":{"input_tokens":1}}}"#);
        server.append("\n{\"type\":\"assistant\",\"message\":{\"usa");
        asked.borrow_mut().clear();
        let r = read(
            &server.session,
            &Ask {
                window: Some(1_000_000),
                ..Ask::default()
            },
            &asking,
            NOW,
        )
        .unwrap();
        assert_eq!(
            (r.context.unwrap().used, r.probed, r.limits),
            (10_217, None, None)
        );
        assert!(asked.borrow().is_empty());
        // Records of the thread's subagents come with it; what was spent when asked.
        let records = read_records(
            Some(&server.session),
            &Ask::default(),
            Some(&crate::spend::Cursor::default()),
            &asking,
        );
        assert!(records.reading.is_some() && records.spent.is_some());
        assert!(
            read_records(None, &Ask::default(), None, &asking)
                .reading
                .is_none()
        );
    }

    #[test]
    fn reads_claude_codes_answer_to_context() {
        let out = std::fs::read_to_string(format!("{DATA}/server/context.json")).unwrap();
        assert_eq!(window_text(&out).as_deref(), Some("1m"));
        let said = |t: &str| json!({"result": t}).to_string();
        assert_eq!(
            window_text(&said("**Tokens:** 21.5k / 200k (11%)")).as_deref(),
            Some("200k")
        );
        assert_eq!(window_text(&said("no tokens here")), None);
        assert_eq!(window_text("not json"), None);
    }

    #[test]
    fn claude_code_is_never_run_by_tests() {
        // Tests run the stand-in (`server_agents::claude::stand_in`), never Claude Code.
        let said = ask_context("claude-haiku-5-5", None).unwrap_or_default();
        assert!(said.contains("stand-in-session"), "{said}");
    }
}
