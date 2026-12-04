//! Spike: Flotilla's "Add a project" dialog (`flotilla-app/src/add_project.rs`) on Rune instead
//! of GPUI, with the same states and rules, over a stand-in for Flotilla's server.
//!
//! `cargo run` opens the window. Headless (debug builds):
//! `cargo run -- --snap out.png --scene picked --settle` (`--list-scenes` for the rest).

mod add_project;
mod fmt;
mod server;
mod theme;

use add_project::AddProject;
use flotilla_proto::GhStatus;
use rune::{App as RuneApp, AppSpec, Cx, El, TextEdit, Transition, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Toast, ToastRegion,
};
use server::{Reply, Request};
use std::sync::mpsc::Sender;
use theme::Theme;

/// How long a toast stays, in seconds.
const TOAST_SECONDS: f64 = 4.0;

pub struct Notice {
    pub id: u64,
    pub title: String,
    pub description: Option<String>,
    pub ok: bool,
    pub until: f64,
}

/// The whole app's state: in Rune there are no entities, only this, and every handler gets it
/// as `&mut App`.
pub struct App {
    pub gh: GhStatus,
    /// Projects (`owner/name`) and when each was added (Unix ms).
    pub projects: Vec<(String, i64)>,
    pub dialog: Option<AddProject>,
    pub toast: Option<Notice>,
    toasts: u64,
    /// Requests waiting for `poll` to send them.
    pub outbox: Vec<Request>,
    pub server: Option<Sender<Request>>,
    /// Edits aimed at a field that has just gone (the dialog closed under them) land here.
    scratch: TextEdit,
}

impl App {
    fn launch() -> App {
        let mut app = App {
            gh: GhStatus::Unknown,
            projects: vec![(
                "joseph-lozano/flotilla".into(),
                fmt::now_ms() - 26 * 86_400_000,
            )],
            dialog: None,
            toast: None,
            toasts: 0,
            outbox: Vec::new(),
            server: None,
            scratch: TextEdit::new(""),
        };
        app.open_dialog();
        app
    }

    /// The Add project dialog: the signed-in account's last list at once, then a fresh one.
    /// Not signed in, the dialog says how first (and loads once it is); not known yet, gh is
    /// asked.
    pub fn open_dialog(&mut self) {
        let taken = self
            .projects
            .iter()
            .map(|(p, _)| p.to_lowercase())
            .collect();
        self.dialog = Some(AddProject::new(taken, self.gh.clone()));
        if self.gh.signed_in() {
            self.outbox
                .extend([Request::CachedRepos, Request::ListRepos]);
        } else if self.gh == GhStatus::Unknown {
            self.outbox.push(Request::CheckGitHub);
        }
    }

    pub fn close_dialog(&mut self) {
        self.dialog = None;
    }

    /// Run `f` on the open dialog, with the requests it makes.
    pub fn dialog_do(&mut self, f: impl FnOnce(&mut AddProject, &mut Vec<Request>)) {
        if let Some(d) = self.dialog.as_mut() {
            f(d, &mut self.outbox);
        }
    }

    pub fn search_edit(&mut self) -> &mut TextEdit {
        match self.dialog.as_mut() {
            Some(d) => &mut d.search,
            None => &mut self.scratch,
        }
    }

    pub fn script_edit(&mut self, id: u64) -> &mut TextEdit {
        match self.dialog.as_mut().and_then(|d| d.script_edit(id)) {
            Some(e) => e,
            None => &mut self.scratch,
        }
    }

    fn show_toast(&mut self, title: String, description: Option<String>, ok: bool, tx: &mut Tx) {
        self.toasts += 1;
        let until = tx.clock() + TOAST_SECONDS;
        self.toast = Some(Notice {
            id: self.toasts,
            title,
            description,
            ok,
            until,
        });
        tx.wake_at(until);
    }

    /// The server answered.
    pub fn on_reply(&mut self, reply: Reply, tx: &mut Tx) {
        match reply {
            Reply::Gh(gh) => {
                self.gh = gh.clone();
                self.dialog_do(|d, out| d.set_gh(gh, out));
            }
            Reply::Cached(list) => self.dialog_do(|d, _| d.set_cached(list)),
            Reply::Repos { repos, done, login } => {
                self.dialog_do(|d, _| d.set_repos(repos, done, login.as_deref()))
            }
            Reply::Suggestions { repo, result } => {
                self.dialog_do(|d, _| d.set_suggestions(&repo, result))
            }
            Reply::Added {
                repo,
                result: Ok(()),
            } => {
                let name = repo.full_name();
                self.dialog = None;
                self.projects.push((name.clone(), fmt::now_ms()));
                self.show_toast(format!("Added {name}"), None, true, tx);
            }
            Reply::Added { result: Err(e), .. } => match self.dialog.as_mut() {
                Some(d) => d.failed(e),
                None => self.show_toast("Couldn't add the project".into(), Some(e), false, tx),
            },
        }
    }
}

/// Every frame: send what's waiting, and take the toast down when its time is up.
fn poll(s: &mut App, clock: f64, _tx: &mut Tx) -> bool {
    if let Some(server) = &s.server {
        for req in s.outbox.drain(..) {
            let _ = server.send(req);
        }
    }
    if s.toast.as_ref().is_some_and(|t| clock >= t.until) {
        s.toast = None;
        return true;
    }
    false
}

fn note(t: &Theme, s: impl Into<String>) -> El {
    text(s.into()).font(theme::XS).color(t.muted)
}

/// What's behind the dialog: Settings' Projects section, as the GPUI app opens it over.
fn page(s: &App, k: &Kit, t: &Theme, now: i64) -> El {
    let projects = s.projects.iter().map(|(name, at)| {
        row()
            .key(format!("project/{}", name.to_lowercase()))
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .border(1.0, t.border)
            .child(
                text(name.clone())
                    .font(theme::SM_SEMIBOLD)
                    .color(t.foreground)
                    .grow(1.0),
            )
            .child(note(t, format!("added {}", fmt::ago_phrase(*at, now))))
            .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
    });
    let section = col()
        .w_full()
        .max_w(560.0)
        .gap(12.0)
        .child(text("Settings").font(theme::TITLE).color(t.foreground))
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Projects")
                        .font(theme::SM_SEMIBOLD)
                        .color(t.foreground)
                        .grow(1.0),
                )
                .child(
                    Button::new("Add project")
                        .icon(&rune_kit::glyphs::PLUS)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut App| s.open_dialog())
                        .build(k)
                        .key("open-add-project"),
                ),
        )
        .child(col().key("projects").w_full().gap(6.0).children(projects));
    col()
        .key("page")
        .w_full()
        .h_full()
        .fill(t.background)
        .items_center()
        .pt(56.0)
        .px(24.0)
        .child(section)
}

/// The dialog, near the top of the window as GPUI's are: it grows downwards as the pick's
/// details open, rather than from its middle.
fn dialog(d: &AddProject, k: &Kit, t: &Theme, now: i64, layer: &mut Vec<El>) {
    let close = |s: &mut App| s.close_dialog();
    let header = row()
        .key("header")
        .w_full()
        .px(16.0)
        .pt(14.0)
        .pb(12.0)
        .center_y()
        .child(
            text("Add a project")
                .font(theme::TITLE)
                .color(t.foreground)
                .grow(1.0)
                .shrink(),
        )
        .child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::Ghost)
                .label("Close")
                .on_press(close)
                .build(k)
                .key("close"),
        );
    let panel = col()
        .key("add-project-dialog")
        .role("dialog")
        .label("Add a project")
        .w_full()
        .max_w(600.0)
        .shrink()
        .min_h(0.0)
        .radius(12.0)
        .fill(t.popover)
        .border(1.0, t.border)
        .child(header)
        .child(add_project::body(d, k, t, now))
        .token_motion(k.motion.overlay)
        .transition(
            Transition::scale(0.97)
                .combined(Transition::offset(0.0, -10.0))
                .combined(Transition::opacity()),
        )
        .modal(false, close);
    layer.push(
        el().key("add-project-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(t.overlay)
            .token_motion(k.motion.overlay)
            .a11y_hidden(),
    );
    layer.push(
        col()
            .key("add-project-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(16.0)
            .pt(88.0)
            .items_center()
            .child(k.elevate(panel, &k.elevation.overlay)),
    );
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    let dark = cx.system_dark();
    let t = theme::theme(dark);
    let k = theme::kit(&t, dark);
    let now = fmt::now_ms();
    let mut layer = Vec::new();
    if let Some(d) = &s.dialog {
        dialog(d, &k, &t, now, &mut layer);
    }
    if let Some(toast) = &s.toast {
        let glyph = if toast.ok {
            &rune_kit::glyphs::CHECK
        } else {
            &rune_kit::glyphs::CIRCLE_X
        };
        let mut built =
            Toast::new(format!("toast-{}", toast.id), toast.title.clone()).icon(&k, glyph);
        if let Some(d) = &toast.description {
            built = built.description(d.clone());
        }
        layer.push(ToastRegion::new().toast(built.build(&k)).build(&k));
    }
    rune_kit::root(page(s, &k, &t, now), layer)
}

// ---- Scenes, for `--snap` ----------------------------------------------------------------

fn signed_in(s: &mut App) {
    s.gh = server::signed_in();
    s.outbox.clear();
    if let Some(d) = s.dialog.as_mut() {
        d.gh = s.gh.clone();
    }
}

fn loaded(s: &mut App) {
    signed_in(s);
    s.dialog_do(|d, _| d.set_repos(Ok(server::repos(fmt::now_ms())), true, None));
}

fn picked(s: &mut App) {
    loaded(s);
    s.dialog_do(|d, out| {
        let rune = d.visible().into_iter().find(|r| r.name == "rune").unwrap();
        d.pick(rune, out);
        d.set_suggestions(
            "anomalyco/rune",
            Ok(flotilla_proto::Suggestions {
                scripts: vec![
                    flotilla_proto::SetupScript::every("cargo fetch"),
                    flotilla_proto::SetupScript {
                        command: "rustup toolchain install".into(),
                        fresh_only: true,
                    },
                ],
                agents_setup: false,
            }),
        );
    });
    s.outbox.clear();
}

/// A named state for `--snap`, made from the launch state.
type Scene = (&'static str, fn(&mut App));

const SCENES: &[Scene] = &[
    ("checking-gh", |_| {}),
    ("loading", signed_in),
    ("gh-signed-out", |s| {
        s.gh = GhStatus::NotSignedIn {
            version: "2.83.1".into(),
        };
        s.outbox.clear();
        s.dialog_do(|d, _| {
            d.gh = GhStatus::NotSignedIn {
                version: "2.83.1".into(),
            }
        });
    }),
    ("loaded", loaded),
    ("refreshing", |s| {
        signed_in(s);
        s.dialog_do(|d, _| d.set_cached(server::repos(fmt::now_ms() - 3_600_000)));
    }),
    ("filtered", |s| {
        loaded(s);
        s.dialog_do(|d, _| d.search = TextEdit::new("flo"));
    }),
    ("picked", picked),
    ("suggesting", |s| {
        loaded(s);
        s.dialog_do(|d, out| d.pick(d.visible()[2].clone(), out));
        s.outbox.clear();
    }),
    ("adding", |s| {
        picked(s);
        s.dialog_do(|d, out| d.add(out));
        s.outbox.clear();
    }),
    ("add-failed", |s| {
        picked(s);
        s.dialog_do(|d, out| {
            d.add(out);
            d.failed(
                "boat couldn't clone anomalyco/rune: the deploy key has no access to it.".into(),
            );
        });
        s.outbox.clear();
    }),
    ("failed", |s| {
        signed_in(s);
        s.dialog_do(|d, _| {
            let e = "gh: HTTP 502 from api.github.com (try again in a moment)";
            d.set_repos(Err(e.into()), true, None)
        });
    }),
    ("added", |s| {
        signed_in(s);
        s.dialog = None;
        s.projects.push(("anomalyco/rune".into(), fmt::now_ms()));
        let title = "Added anomalyco/rune".into();
        s.toast = Some(Notice {
            id: 1,
            title,
            description: None,
            ok: true,
            until: f64::MAX,
        });
    }),
];

fn main() {
    let spec = AppSpec::<App> {
        scenes: SCENES,
        poll: Some(poll),
        min_size: Some((720.0, 560.0)),
        ..AppSpec::new("Flotilla (Rune spike)", (1180.0, 780.0), App::launch, view)
    };
    let app = RuneApp::new(spec);
    let handle = app.handle();
    app.on_ready(move |_| {
        // The real app's server sends replies down a channel; a thread hands each to the UI
        // thread with `AppHandle::update`, which re-runs `view`.
        let deliver = handle.clone();
        let server = server::spawn(move |reply| deliver.update(move |s, tx| s.on_reply(reply, tx)));
        handle.update(move |s, _| s.server = Some(server));
    })
    .run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn click(rt: &mut Runtime<App>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    fn settle(rt: &mut Runtime<App>) {
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn picking_a_repo_then_adding_it() {
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = App::launch();
        loaded(&mut state);
        let mut rt = Runtime::new(state, view, (1180.0, 780.0), env);
        rt.frame(0.0);
        settle(&mut rt);

        // Taken repos can't be picked.
        click(&mut rt, "repo/joseph-lozano/flotilla");
        assert!(rt.state.dialog.as_ref().unwrap().selected.is_none());

        click(&mut rt, "repo/anomalyco/rune");
        let d = rt.state.dialog.as_ref().unwrap();
        let picked = d.selected.as_ref().map(|r| r.full_name());
        assert_eq!(picked.as_deref(), Some("anomalyco/rune"));
        assert!(d.suggesting && !d.can_add());
        assert!(matches!(rt.state.outbox.as_slice(), [Request::Suggest(_)]));

        // The suggestions arrive; Add project sends the repo and its scripts.
        rt.update(|s, _| {
            s.dialog_do(|d, _| {
                d.set_suggestions(
                    "anomalyco/rune",
                    Ok(flotilla_proto::Suggestions {
                        scripts: vec![flotilla_proto::SetupScript::every("cargo fetch")],
                        agents_setup: false,
                    }),
                )
            })
        });
        settle(&mut rt);
        click(&mut rt, "add");
        assert!(rt.state.dialog.as_ref().unwrap().adding);
        assert!(matches!(
            rt.state.outbox.last(),
            Some(Request::AddProject { repo, scripts }) if repo.name == "rune" && scripts.len() == 1
        ));

        // Cancel closes it.
        click(&mut rt, "cancel");
        assert!(rt.state.dialog.is_none());
    }
}
