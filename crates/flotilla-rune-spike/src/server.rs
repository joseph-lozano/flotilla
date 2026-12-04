//! A stand-in for Flotilla's server: the requests the Add a project dialog makes and the
//! answers it gets, with delays like the real ones. Each request runs on a thread of its own and
//! answers through `AppHandle::update`, as the real app's channel loop would.

use crate::fmt;
use flotilla_proto::{GhStatus, RepoInfo, SetupScript, Suggestions};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Look at gh: installed, signed in, whose account.
    CheckGitHub,
    /// Last time's repo list, if there is one.
    CachedRepos,
    /// A fresh repo list, a page at a time.
    ListRepos,
    Suggest(RepoInfo),
    AddProject {
        repo: RepoInfo,
        scripts: Vec<SetupScript>,
    },
}

#[derive(Debug, Clone)]
pub enum Reply {
    Gh(GhStatus),
    Cached(Vec<RepoInfo>),
    Repos {
        repos: Result<Vec<RepoInfo>, String>,
        done: bool,
        login: Option<String>,
    },
    Suggestions {
        repo: String,
        result: Result<Suggestions, String>,
    },
    Added {
        repo: RepoInfo,
        result: Result<(), String>,
    },
    /// The real server's projects (`owner/name`, added at, Unix ms), each time they change.
    Projects(Vec<(String, i64)>),
    /// The real server's connection: up, or why not.
    Connection(Result<(), String>),
}

pub const LOGIN: &str = "joseph-lozano";

/// What the fake server remembers between requests.
#[derive(Default)]
struct Memory {
    /// The last whole list, as the real server caches it.
    cache: Option<Vec<RepoInfo>>,
    /// Lists fetched so far: each one's repos were pushed a little later.
    fetches: i64,
    /// `SPIKE_FAIL_REPOS=1`: the first fetch fails, to try Try again.
    fail_first: bool,
}

/// Starts the server; `deliver` hands each reply to the UI thread.
pub fn spawn(deliver: impl Fn(Reply) + Send + Sync + 'static) -> Sender<Request> {
    let (tx, rx) = mpsc::channel::<Request>();
    let deliver = Arc::new(deliver);
    let memory = Arc::new(Mutex::new(Memory {
        fail_first: std::env::var_os("SPIKE_FAIL_REPOS").is_some(),
        ..Memory::default()
    }));
    thread::spawn(move || {
        for req in rx {
            let (deliver, memory) = (deliver.clone(), memory.clone());
            thread::spawn(move || answer(req, &*deliver, &memory));
        }
    });
    tx
}

fn after(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn answer(req: Request, deliver: &dyn Fn(Reply), memory: &Mutex<Memory>) {
    match req {
        Request::CheckGitHub => {
            after(700);
            deliver(Reply::Gh(signed_in()));
        }
        Request::CachedRepos => {
            after(40);
            let cache = memory.lock().unwrap().cache.clone();
            deliver(Reply::Cached(cache.unwrap_or_default()));
        }
        Request::ListRepos => {
            let (n, fail) = {
                let mut m = memory.lock().unwrap();
                m.fetches += 1;
                (m.fetches, std::mem::take(&mut m.fail_first))
            };
            let login = Some(LOGIN.to_string());
            if fail {
                after(900);
                let repos = Err("gh: HTTP 502 from api.github.com (try again in a moment)".into());
                return deliver(Reply::Repos {
                    repos,
                    done: true,
                    login,
                });
            }
            let all = repos(fmt::now_ms() - (3 - n.min(3)) * 1_800_000);
            // The first page, then the whole list.
            after(500);
            let first = all[..5].to_vec();
            deliver(Reply::Repos {
                repos: Ok(first),
                done: false,
                login: login.clone(),
            });
            after(600);
            memory.lock().unwrap().cache = Some(all.clone());
            deliver(Reply::Repos {
                repos: Ok(all),
                done: true,
                login,
            });
        }
        Request::Suggest(repo) => {
            after(650);
            let name = repo.full_name();
            deliver(Reply::Suggestions {
                result: suggest(&name),
                repo: name,
            });
        }
        Request::AddProject { repo, scripts: _ } => {
            after(1100);
            let result = if repo.name == "flotilla-website" {
                Err(format!(
                    "boat couldn't clone {}: the deploy key has no access to it.",
                    repo.full_name()
                ))
            } else {
                Ok(())
            };
            deliver(Reply::Added { repo, result });
        }
    }
}

pub fn signed_in() -> GhStatus {
    GhStatus::SignedIn {
        login: LOGIN.into(),
        version: "2.83.1".into(),
        scopes: vec!["repo".into(), "read:org".into()],
    }
}

fn suggest(repo: &str) -> Result<Suggestions, String> {
    let s = |c: &str| SetupScript::every(c);
    let fresh = |c: &str| SetupScript {
        command: c.into(),
        fresh_only: true,
    };
    Ok(match repo {
        "joseph-lozano/dotfiles" => Suggestions {
            scripts: vec![],
            agents_setup: false,
        },
        "joseph-lozano/blog" => Suggestions {
            scripts: vec![s("npm ci")],
            agents_setup: false,
        },
        "anomalyco/rune" => Suggestions {
            scripts: vec![s("cargo fetch"), fresh("rustup toolchain install")],
            agents_setup: false,
        },
        "anomalyco/opencode" => Suggestions {
            scripts: vec![s("bun install")],
            agents_setup: true,
        },
        "zed-industries/zed" => return Err("gh: HTTP 404 reading package files".into()),
        _ => Suggestions {
            scripts: vec![s("npm ci"), fresh("npm run build")],
            agents_setup: false,
        },
    })
}

/// GPUI's snapshot seed (`AddProjectView::snapshot_repos`): three private `acme` repos on
/// `main`, pushed at `pushed`, so the two dialogs compare like for like.
pub fn acme_repos(pushed: &str) -> Vec<RepoInfo> {
    ["flotilla-playground", "retry-lab", "webhooks"]
        .into_iter()
        .map(|name| RepoInfo {
            owner: "acme".into(),
            name: name.into(),
            private: true,
            default_branch: "main".into(),
            pushed_at: Some(pushed.into()),
            description: None,
        })
        .collect()
}

/// The account's repos, newest push first, pushed relative to `now`.
pub fn repos(now: i64) -> Vec<RepoInfo> {
    let hour = 3_600_000;
    [
        ("joseph-lozano", "flotilla", false, "main", 1),
        ("anomalyco", "rune", false, "dev", 3),
        ("joseph-lozano", "dotfiles", false, "main", 20),
        ("joseph-lozano", "blog", true, "main", 30),
        ("anomalyco", "opencode", false, "dev", 50),
        ("zed-industries", "zed", false, "main", 24 * 4),
        ("acme", "flotilla-website", true, "trunk", 24 * 9),
        ("acme", "webhooks", true, "main", 24 * 21),
        ("acme", "retry-lab", true, "main", 24 * 45),
        ("joseph-lozano", "advent-of-code", false, "main", 24 * 340),
    ]
    .into_iter()
    .map(|(owner, name, private, branch, hours)| RepoInfo {
        owner: owner.into(),
        name: name.into(),
        private,
        default_branch: branch.into(),
        pushed_at: Some(fmt::ms_to_iso(now - hours * hour)),
        description: None,
    })
    .collect()
}
