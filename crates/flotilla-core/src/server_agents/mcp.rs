//! The `flotilla` MCP server the server's agents use: every tool they have. It listens on
//! localhost only, over MCP's streamable HTTP (each request a POST, each answer plain JSON),
//! and each turn gets its own token ([`Endpoint::open`]), which says the thread and the turn it's
//! for ([`Session`]): a call is that thread's, whatever it asks, and only while its turn runs.

use super::ThreadVm;
use super::tools::Tools;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The MCP versions this speaks, newest first.
const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The most a request may hold.
const MAX_BODY: usize = 16 * 1024 * 1024;

/// What a token is for: one turn of one thread's agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    pub vm: ThreadVm,
    /// The turn running (its prompt id): what the agent asks for in it counts toward it.
    pub turn: String,
    /// The agent may hand work on and ask the user: not an agent another one started in the
    /// thread's VM (`crate::side`), which does its task itself.
    pub hand_offs: bool,
}

pub struct Endpoint {
    addr: SocketAddr,
    sessions: Arc<Mutex<HashMap<String, Session>>>,
}

impl Endpoint {
    pub fn start(tools: Tools) -> std::io::Result<Endpoint> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let sessions: Arc<Mutex<HashMap<String, Session>>> = Arc::default();
        let tools = Arc::new(tools);
        let s = sessions.clone();
        std::thread::Builder::new()
            .name("flotilla-mcp".into())
            .spawn(move || {
                for stream in listener.incoming().map_while(std::result::Result::ok) {
                    let (s, tools) = (s.clone(), tools.clone());
                    let _ = std::thread::Builder::new()
                        .name("flotilla-mcp-conn".into())
                        .spawn(move || serve(stream, &s, &tools));
                }
            })?;
        Ok(Endpoint { addr, sessions })
    }

    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    /// A token for one turn of one thread.
    pub fn open(&self, session: Session) -> String {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.clone(), session);
        token
    }

    pub fn close(&self, token: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
    }
}

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(r: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).ok()? == 0 {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return None;
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

fn respond(w: &mut TcpStream, status: &str, body: Option<&Value>) -> std::io::Result<()> {
    let body = body.map(Value::to_string).unwrap_or_default();
    let kind = if body.is_empty() {
        ""
    } else {
        "Content-Type: application/json\r\n"
    };
    write!(
        w,
        "HTTP/1.1 {status}\r\n{kind}Content-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
        body.len()
    )?;
    w.flush()
}

fn serve(stream: TcpStream, sessions: &Mutex<HashMap<String, Session>>, tools: &Tools) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
    let Ok(mut w) = stream.try_clone() else {
        return;
    };
    let mut r = BufReader::new(stream);
    while let Some(req) = read_request(&mut r) {
        let vm = req
            .headers
            .get("authorization")
            .and_then(|a| a.strip_prefix("Bearer "))
            .and_then(|t| {
                sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(t.trim())
                    .cloned()
            });
        let sent = match (req.method.as_str(), req.path.as_str(), vm) {
            (_, _, None) => respond(
                &mut w,
                "401 Unauthorized",
                Some(&json!({"error": "unknown or expired token"})),
            ),
            ("POST", "/mcp", Some(s)) => match serde_json::from_slice::<Value>(&req.body) {
                Ok(Value::Array(batch)) => {
                    let answers: Vec<Value> =
                        batch.iter().filter_map(|m| answer(m, &s, tools)).collect();
                    if answers.is_empty() {
                        respond(&mut w, "202 Accepted", None)
                    } else {
                        respond(&mut w, "200 OK", Some(&Value::Array(answers)))
                    }
                }
                Ok(m) => match answer(&m, &s, tools) {
                    Some(a) => respond(&mut w, "200 OK", Some(&a)),
                    None => respond(&mut w, "202 Accepted", None),
                },
                Err(e) => respond(
                    &mut w,
                    "400 Bad Request",
                    Some(&json!({"jsonrpc": "2.0", "id": null,
                        "error": {"code": -32700, "message": e.to_string()}})),
                ),
            },
            // No server-sent stream: every answer comes back with its request.
            ("GET", "/mcp", Some(_)) => respond(&mut w, "405 Method Not Allowed", None),
            ("DELETE", "/mcp", Some(_)) => respond(&mut w, "200 OK", None),
            _ => respond(&mut w, "404 Not Found", None),
        };
        if sent.is_err() {
            return;
        }
    }
}

/// The answer to one JSON-RPC message, or `None` for a notification.
pub(super) fn answer(m: &Value, session: &Session, tools: &Tools) -> Option<Value> {
    let id = m.get("id")?.clone();
    let method = m.get("method").and_then(Value::as_str).unwrap_or("");
    let params = m.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "flotilla", "version": env!("CARGO_PKG_VERSION")},
                "instructions": if session.hand_offs {
                    "Tools for this Flotilla thread. vm_* tools run in the thread's VM, where the repo is. agent, delegate, message and cancel hand work to other agents; ask asks the user."
                } else {
                    "Tools for this Flotilla thread. vm_* tools run in the thread's VM, where the repo is."
                },
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            // Every tool loaded up front, not behind Claude Code's tool search: they're the
            // only tools it has.
            let mut tools = super::tools::list(session.hand_offs);
            for t in tools.as_array_mut().into_iter().flatten() {
                t["_meta"] = json!({"anthropic/alwaysLoad": true});
            }
            Ok(json!({"tools": tools}))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            // Claude Code names the call on every one: an ask stands in for it in the thread.
            let call = params
                .pointer("/_meta/claudecode~1toolUseId")
                .and_then(Value::as_str);
            let out = tools.call(session, name, &args, call);
            Ok(json!({
                "content": [{"type": "text", "text": out.text}],
                "isError": out.is_error,
            }))
        }
        _ => Err(json!({"code": -32601, "message": format!("Unknown method {method}")})),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    })
}
