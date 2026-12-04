//! Spike: Flotilla's "Add a project" dialog (`flotilla-app/src/add_project.rs`) on Rune instead
//! of GPUI, with the same states and rules, on Flotilla Dev's server (`live`) or a stand-in.
//!
//! `cargo run` opens the window. Headless (debug builds):
//! `cargo run -- --snap out.png --scene picked --settle` (`--list-scenes` for the rest).

mod add_project;
mod backdrop;
mod fmt;
mod live;
mod server;
mod theme;
mod ui;

use add_project::AddProject;
use flotilla_proto::GhStatus;
use rune::{App as RuneApp, AppSpec, Cx, El, TextEdit, Transition, Tx, col, el, icon, row, text};
use rune_kit::Kit;
use server::{Reply, Request};
use std::sync::mpsc::Sender;
use theme::Theme;

/// gpui-component's `TITLE_BAR_HEIGHT`: a click on a dialog's scrim this near the window's
/// top doesn't close it.
const TITLE_BAR: f32 = 34.0;

/// How long a toast stays, in seconds (gpui-component's autohide).
const TOAST_SECONDS: f64 = 5.0;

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
    /// The real server's name (`live`), or None: the stand-in.
    pub server_name: Option<String>,
    /// The real server's connection: None until it says.
    pub connection: Option<Result<(), String>>,
    /// Settings' branch prefix: here to type in, as the real one is.
    pub branch_prefix: TextEdit,
    /// Settings' Appearance: 0 follows the system, 1 light, 2 dark.
    pub appearance: usize,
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
            server_name: None,
            connection: None,
            branch_prefix: TextEdit::new(""),
            appearance: 0,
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
                let search_appears =
                    gh.signed_in() && self.dialog.as_ref().is_some_and(|d| !d.gh.signed_in());
                self.dialog_do(|d, out| d.set_gh(gh, out));
                // The search field shows once gh is signed in: it takes focus, as it had it
                // from the start in GPUI.
                if search_appears {
                    tx.focus("search", false);
                }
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
            Reply::Projects(projects) => {
                if let Some(d) = self.dialog.as_mut() {
                    d.taken = projects.iter().map(|(p, _)| p.to_lowercase()).collect();
                }
                self.projects = projects;
            }
            Reply::Connection(c) => self.connection = Some(c),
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

/// The dialog where gpui-component puts it: a tenth of the way down the window, plus 16 for
/// each dialog under it (Settings, in Flotilla), so it grows downwards as the pick's details
/// open rather than from its middle. 600 wide, 16 in, radius 10 on the theme's background.
/// GPUI's padding starts inside its 1-point border and Rune's border takes no room, so the
/// insets here are a point more than gpui-component's.
fn dialog(d: &AddProject, k: &Kit, t: &Theme, now: i64, height: f32, layer: &mut Vec<El>) {
    let close = |s: &mut App| s.close_dialog();
    // The title 16 down; the ✕ a 24-point ghost button 8 from the corner.
    let header = row()
        .key("header")
        .w_full()
        .pt(9.0)
        .pl(17.0)
        .pr(9.0)
        .pb(8.0)
        .items_start()
        .child(
            text("Add a project")
                .font(theme::TITLE)
                .color(t.foreground)
                .mt(8.0)
                .grow(1.0)
                .shrink(),
        )
        .child(
            ui::Button::icon_only(&ui::X, ui::Look::Ghost)
                .name("Close")
                .on_press(move |s: &mut App, _| close(s))
                .build(k, t)
                .key("close"),
        );
    // GPUI's `dialog_shadow`: Tailwind's `shadow-xl`, its blurs read as deviations, so twice
    // as wide in CSS terms.
    let shadow = |y: f32, blur: f32, spread: f32| rune::Shadow {
        y,
        blur,
        spread,
        color: rune::Color::BLACK.alpha(0.1),
        ..rune::Shadow::default()
    };
    let panel = col()
        .key("add-project-dialog")
        .role("dialog")
        .label("Add a project")
        .w_full()
        .max_w(600.0)
        .min_h(96.0)
        .shrink()
        .radius(10.0)
        .fill(t.background)
        .border(1.0, t.border)
        .box_shadow(shadow(20.0, 50.0, -5.0))
        .box_shadow(shadow(8.0, 20.0, -6.0))
        // A click on the dialog's own ground leaves focus where it is, as in GPUI.
        .preserve_focus_on_press(true)
        .child(header)
        .child(
            // (gpui-component's content is a scroll area from its first child down, which
            // cuts off the top of the search field's focus ring. That's a bug, not copied.)
            el().key("add-project-content")
                .w_full()
                .shrink()
                .min_h(0.0)
                .px(17.0)
                .pb(17.0)
                .child(add_project::body(d, k, t, now)),
        )
        .token_motion(k.motion.overlay)
        .transition(
            Transition::scale(0.97)
                .combined(Transition::offset(0.0, -10.0))
                .combined(Transition::opacity()),
        )
        // A press on the dialog's own ground stays there (the layer round it closes it).
        .on_press(|_: &mut App| {});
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
            .pt(height / 10.0 + 16.0)
            .items_center()
            .child(panel)
            // Escape closes it, and so does a click on the scrim, as gpui-component's does,
            // but not one in the top 34 points: that's the title bar's, for moving the window.
            .modal(false, close)
            .on_press_tx(|s: &mut App, tx: &mut Tx| {
                if tx.press_point().is_none_or(|p| p.window_y >= TITLE_BAR) {
                    s.close_dialog();
                }
            }),
    );
}

/// A toast as gpui-component's `Notification` draws one: 382 wide, 16 from the window's right
/// and 50 from its top, its icon 16 to the left of the text, sliding down as it fades in.
fn notice(n: &Notice, t: &Theme) -> El {
    let (glyph, tint) = if n.ok {
        (&ui::CIRCLE_CHECK, t.success)
    } else {
        (&ui::CIRCLE_X, t.danger)
    };
    let shadow = |y: f32, blur: f32, spread: f32| rune::Shadow {
        y,
        blur,
        spread,
        color: rune::Color::BLACK.alpha(0.1),
        ..rune::Shadow::default()
    };
    // A title over its message, or the message alone.
    let mut words = col().w_full().pl(24.0);
    match &n.description {
        Some(d) => {
            words = words
                .child(
                    text(n.title.clone())
                        .font(theme::SM_SEMIBOLD)
                        .color(t.foreground),
                )
                .child(
                    text(d.clone())
                        .font(theme::SM)
                        .color(t.foreground)
                        .wrap()
                        .w_full(),
                )
        }
        None => words = words.child(text(n.title.clone()).font(theme::SM).color(t.foreground)),
    }
    col()
        .key(format!("toast-{}", n.id))
        .role("status")
        .label(n.title.clone())
        .absolute(0.0, 0.0)
        .pin(None, Some(50.0), Some(16.0), None)
        .w(382.0)
        .px(17.0)
        .py(15.0)
        .radius(10.0)
        .fill(t.popover)
        .border(1.0, t.border)
        .box_shadow(shadow(10.0, 15.0, -3.0))
        .box_shadow(shadow(4.0, 6.0, -4.0))
        .child(icon(glyph, 16.0).color(tint).absolute(0.0, 0.0).pin(
            Some(17.0),
            Some(19.0),
            None,
            None,
        ))
        .child(words)
        .transition(Transition::offset(0.0, -96.0).combined(Transition::opacity()))
}

/// gpui-component's `Tooltip`: `text_sm` on the popover's colours with its border, radius 6,
/// 8 by 2 in, `shadow_md`, 12 above its element (below if there's no room), after half a
/// second, fading in over 150 ms.
fn tooltip_look(t: &Theme, dark: bool) -> rune::HelpLook {
    let shadow = |y: f32, blur: f32, spread: f32| rune::Shadow {
        y,
        blur,
        spread,
        color: rune::Color::BLACK.alpha(0.1),
        ..rune::Shadow::default()
    };
    rune::HelpLook::system(dark)
        .fill(t.popover)
        .ink(t.foreground)
        .ring(1.0, t.border)
        .radius(ui::RADIUS)
        .padding(9.0, 3.0)
        .font(theme::SM)
        // One line however long, as gpui-component's.
        .max_width(None)
        .gap(12.0)
        .margin(4.0)
        .delay(0.5)
        .skip_delay(0.3)
        .fade(0.15, 0.15, 1.0)
        .side(rune::Side::Top)
        // Tailwind's `shadow-md`, its blurs read as deviations as GPUI does.
        .shadows([shadow(4.0, 12.0, -1.0), shadow(2.0, 8.0, -2.0)])
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    let dark = match s.appearance {
        1 => false,
        2 => true,
        _ => cx.system_dark(),
    };
    let t = theme::theme(dark);
    let k = theme::kit(&t, dark);
    let now = fmt::now_ms();
    cx.help_look(tooltip_look(&t, dark));
    let (_, height) = cx.window_size();
    let mut layer = Vec::new();
    if let Some(d) = &s.dialog {
        dialog(d, &k, &t, now, height, &mut layer);
    }
    if let Some(toast) = &s.toast {
        layer.push(notice(toast, &t));
    }
    let window = backdrop::view(s, &k, &t, now, cx.chrome_insets().leading);
    rune_kit::root(window, layer)
}

// ---- Scenes, for `--snap` ----------------------------------------------------------------

fn signed_in(s: &mut App) {
    // The search field has focus once it's there, as the dialog's autofocus gives it in a
    // window that's in front (a headless snap's never is).
    rune::scene_focus("search", false);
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

// GPUI's own snapshot seed (`step:seed-repos`, `step:refresh-repos`), for like-for-like
// comparisons with `flotilla-app --features snapshot`.
const ACME_CACHED: &str = "2026-10-30T10:00:00Z";
const ACME_FRESH: &str = "2026-10-30T12:00:00Z";

fn acme_cached(s: &mut App) {
    signed_in(s);
    s.dialog_do(|d, _| {
        d.taken.clear();
        d.set_cached(server::acme_repos(ACME_CACHED));
    });
}

fn acme_loaded(s: &mut App) {
    acme_cached(s);
    s.dialog_do(|d, _| d.set_repos(Ok(server::acme_repos(ACME_FRESH)), true, None));
}

fn acme_taken(s: &mut App) {
    acme_loaded(s);
    s.dialog_do(|d, _| {
        d.taken.insert("acme/webhooks".into());
    });
}

fn acme_suggesting(s: &mut App) {
    acme_taken(s);
    s.dialog_do(|d, out| {
        let retry = d.visible().into_iter().find(|r| r.name == "retry-lab");
        d.pick(retry.unwrap(), out);
    });
    s.outbox.clear();
}

fn acme_suggested(s: &mut App) {
    acme_suggesting(s);
    s.dialog_do(|d, _| {
        d.set_suggestions(
            "acme/retry-lab",
            Ok(flotilla_proto::Suggestions {
                scripts: vec![
                    flotilla_proto::SetupScript::every("npm ci"),
                    flotilla_proto::SetupScript {
                        command: "npm run build".into(),
                        fresh_only: true,
                    },
                ],
                agents_setup: false,
            }),
        )
    });
}

fn acme_adding(s: &mut App) {
    acme_suggested(s);
    s.dialog_do(|d, out| d.add(out));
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
    ("checking-again", |s| {
        s.gh = GhStatus::NotSignedIn {
            version: "2.83.1".into(),
        };
        s.outbox.clear();
        s.dialog_do(|d, _| {
            d.gh = GhStatus::NotSignedIn {
                version: "2.83.1".into(),
            };
            d.checking = true;
        });
    }),
    ("acme-cached", acme_cached),
    ("acme-refresh-failed", |s| {
        acme_cached(s);
        s.dialog_do(|d, _| {
            let e = "gh: HTTP 502 from api.github.com (try again in a moment)";
            d.set_repos(Err(e.into()), true, None)
        });
    }),
    ("acme-loaded", acme_loaded),
    ("acme-filtered", |s| {
        acme_loaded(s);
        s.dialog_do(|d, _| d.search = TextEdit::new("web"));
    }),
    ("acme-no-matches", |s| {
        acme_loaded(s);
        s.dialog_do(|d, _| d.search = TextEdit::new("zzz"));
    }),
    ("acme-empty", |s| {
        signed_in(s);
        s.dialog_do(|d, _| d.set_repos(Ok(Vec::new()), true, None));
    }),
    ("acme-taken", acme_taken),
    ("acme-hover", |s| {
        acme_taken(s);
        rune::scene_hover("repo/acme/flotilla-playground");
    }),
    ("acme-suggesting", acme_suggesting),
    ("acme-suggested", acme_suggested),
    ("acme-adding", acme_adding),
    ("acme-add-failed", |s| {
        acme_adding(s);
        s.dialog_do(|d, _| {
            d.failed(
                "boat couldn't clone acme/retry-lab: the deploy key has no access to it.".into(),
            )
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
    let app = RuneApp::new(spec).titlebar(rune::Titlebar::new(backdrop::TITLEBAR));
    let handle = app.handle();
    app.on_ready(move |_| {
        // The real app's server sends replies down a channel; a thread hands each to the UI
        // thread with `AppHandle::update`, which re-runs `view`.
        // Flotilla Dev's server when it's running (`live`), else the stand-in.
        let deliver = handle.clone();
        let on_reply = move |reply| deliver.update(move |s: &mut App, tx| s.on_reply(reply, tx));
        let (name, server) = match live::pick() {
            Some((name, target)) => (Some(name), live::spawn(target, on_reply)),
            None => (None, server::spawn(on_reply)),
        };
        handle.update(move |s, _| {
            if name.is_some() {
                // Its projects come with its sidebar view.
                s.projects.clear();
                s.dialog_do(|d, _| d.taken.clear());
            }
            s.server = Some(server);
            s.server_name = name;
        });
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
