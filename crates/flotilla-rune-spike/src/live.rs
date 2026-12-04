//! The real server: Flotilla Dev's, through its socket (`run/server.sock` beside its
//! database), which this machine's user reaches with no token, as the CLI does. The dialog's
//! requests go as the GPUI app sends them, and the answers come back as the stand-in's
//! `Reply`s, so the rest of the spike can't tell the two apart. The projects come from the
//! sidebar view.

use crate::fmt;
use crate::server::{Reply, Request};
use flotilla_client::{Client, Info, Target};
use flotilla_proto::msg::{ClientMsg, Connection, Note, ServerMsg, View, ViewKey};
use flotilla_proto::{GhStatus, cmd};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

/// Which server to use, and how to name it: `FLOTILLA_SERVER` (a socket's path or
/// `unix:/…`), else Flotilla Dev's socket if it's there. None (the stand-in) with
/// `SPIKE_FAKE=1`, or when there's no server to reach.
pub fn pick() -> Option<(String, Target)> {
    if std::env::var_os("SPIKE_FAKE").is_some() {
        return None;
    }
    if let Ok(address) = std::env::var("FLOTILLA_SERVER") {
        return match Target::parse(&address) {
            Ok(t @ Target::Unix(_)) => Some((address, t)),
            Ok(_) => {
                eprintln!("FLOTILLA_SERVER: only a socket on this machine (it sends no token)");
                None
            }
            Err(e) => {
                eprintln!("FLOTILLA_SERVER: {e}");
                None
            }
        };
    }
    let socket = PathBuf::from(std::env::var_os("HOME")?)
        .join("Library/Application Support/Flotilla Dev/run/server.sock");
    socket
        .exists()
        .then(|| ("Flotilla Dev".to_string(), Target::Unix(socket)))
}

/// Connects; `deliver` hands each answer to the UI thread.
pub fn spawn(target: Target, deliver: impl Fn(Reply) + Send + Sync + 'static) -> Sender<Request> {
    let asked: Arc<Mutex<HashMap<u64, Request>>> = Arc::default();
    let info = Info {
        app: "flotilla-rune-spike".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        token: None,
        scope: None,
    };
    let pending = asked.clone();
    let client = Client::connect(target, info, move |msg| {
        for reply in translate(msg, &pending) {
            deliver(reply);
        }
        true
    });
    client.send(ClientMsg::Sub {
        view: ViewKey::Sidebar,
    });
    let (tx, rx) = mpsc::channel::<Request>();
    thread::spawn(move || {
        for (id, req) in (1..).zip(rx) {
            asked.lock().unwrap().insert(id, req.clone());
            client.send(ClientMsg::Req {
                id,
                req: to_proto(req),
            });
        }
    });
    tx
}

fn to_proto(req: Request) -> cmd::Request {
    match req {
        Request::CheckGitHub => cmd::Request::CheckGitHub,
        Request::CachedRepos => cmd::Request::CachedRepos,
        Request::ListRepos => cmd::Request::ListRepos,
        Request::Suggest(repo) => cmd::Request::Suggest(Box::new(repo)),
        Request::AddProject { repo, scripts } => cmd::Request::AddProject {
            repo: Box::new(repo),
            scripts,
        },
    }
}

fn translate(msg: ServerMsg, asked: &Mutex<HashMap<u64, Request>>) -> Vec<Reply> {
    let mut asked = asked.lock().unwrap();
    match msg {
        ServerMsg::Snap { view } => match *view {
            View::Sidebar(s) => vec![Reply::Projects(
                s.projects
                    .iter()
                    .map(|p| {
                        let at = fmt::iso_to_ms(&p.created_at).unwrap_or_else(fmt::now_ms);
                        (format!("{}/{}", p.owner, p.repo), at)
                    })
                    .collect(),
            )],
            _ => vec![],
        },
        ServerMsg::Note(Note::GitHub(gh)) => vec![Reply::Gh(gh)],
        ServerMsg::Progress { id, note } => match note {
            Note::Repos {
                result,
                done,
                login,
            } => {
                if done {
                    asked.remove(&id);
                }
                vec![Reply::Repos {
                    repos: result,
                    done,
                    login,
                }]
            }
            Note::Suggested { repo, result } => {
                asked.remove(&id);
                vec![Reply::Suggestions { repo, result }]
            }
            _ => vec![],
        },
        ServerMsg::Res { id, result } => {
            // `github.repos` and `github.suggest` say Done at once and answer in pieces.
            if matches!(
                (asked.get(&id), &result),
                (Some(Request::ListRepos | Request::Suggest(_)), Ok(_))
            ) {
                return vec![];
            }
            let Some(req) = asked.remove(&id) else {
                return vec![];
            };
            match (req, result) {
                (Request::CachedRepos, Ok(cmd::Reply::Repos(list))) => vec![Reply::Cached(list)],
                (Request::CachedRepos, _) => vec![Reply::Cached(vec![])],
                (Request::AddProject { repo, .. }, result) => vec![Reply::Added {
                    repo,
                    result: result.map(|_| ()),
                }],
                (Request::ListRepos, Err(e)) => vec![Reply::Repos {
                    repos: Err(e),
                    done: true,
                    login: None,
                }],
                (Request::Suggest(repo), Err(e)) => vec![Reply::Suggestions {
                    repo: repo.full_name(),
                    result: Err(e),
                }],
                (Request::CheckGitHub, Err(e)) => vec![Reply::Gh(GhStatus::Failed(e))],
                _ => vec![],
            }
        }
        ServerMsg::Connection(c) => vec![Reply::Connection(match c {
            Connection::Online => Ok(()),
            Connection::Offline { error } => Err(format!("Not connected: {error}")),
            Connection::Refused { reason } => Err(format!("Refused: {reason}")),
        })],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Against Flotilla Dev's running server; it only reads. `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs Flotilla Dev running"]
    fn reads_flotilla_devs_projects_gh_and_repos() {
        let (_, target) = pick().expect("Flotilla Dev's socket");
        let (tx, rx) = mpsc::channel();
        let server = spawn(target, move |r| {
            let _ = tx.send(r);
        });
        for req in [
            Request::CheckGitHub,
            Request::CachedRepos,
            Request::ListRepos,
        ] {
            server.send(req).unwrap();
        }
        let (mut online, mut projects, mut gh, mut cached, mut fresh) =
            (false, None, None, None, None);
        while let Ok(r) = rx.recv_timeout(Duration::from_secs(60)) {
            match r {
                Reply::Connection(c) => online = c.is_ok(),
                Reply::Projects(p) => projects = Some(p.len()),
                Reply::Gh(g) => gh = Some(g),
                Reply::Cached(c) => cached = Some(c.len()),
                Reply::Repos {
                    repos, done: true, ..
                } => fresh = Some(repos.map(|r| r.len())),
                _ => {}
            }
            if online && projects.is_some() && gh.is_some() && cached.is_some() && fresh.is_some() {
                break;
            }
        }
        eprintln!(
            "online {online}, projects {projects:?}, gh {gh:?}, cached {cached:?}, fresh {fresh:?}"
        );
        assert!(online && projects.is_some() && gh.is_some() && cached.is_some());
        assert!(matches!(fresh, Some(Ok(_))), "{fresh:?}");
    }
}
