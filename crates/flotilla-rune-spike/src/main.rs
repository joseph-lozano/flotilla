//! Spike: Flotilla's "Add a project" dialog (`flotilla-app/src/add_project.rs`) on Rune instead
//! of GPUI, to see how the port reads and whether Rune builds beside GPUI in this workspace.
//!
//! `cargo run -p flotilla-rune-spike` opens the window. Headless:
//! `cargo run -p flotilla-rune-spike -- --snap out.png --scene loaded --settle`
//! (scenes: `loading`, `loaded`, `filtered`, `picked`, `failed`).

use flotilla_proto::RepoInfo;
use rune::color::hex;
use rune::{App, AppSpec, Cx, El, TextEdit, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, PaletteSeed, TextInput};
use std::collections::HashSet;

/// The whole app's state: in Rune there are no entities, only this, and every handler gets it
/// as `&mut State`.
struct State {
    search: TextEdit,
    /// `None` while loading.
    repos: Option<Result<Vec<RepoInfo>, String>>,
    /// Repos that are projects already (`owner/name`, lowercase).
    taken: HashSet<String>,
    selected: Option<String>,
    added: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            search: TextEdit::new(""),
            repos: None,
            taken: ["joseph-lozano/flotilla".to_string()].into(),
            selected: None,
            added: None,
        }
    }
}

impl State {
    fn visible(&self) -> Vec<&RepoInfo> {
        let q = self.search.text.trim().to_lowercase();
        let Some(Ok(repos)) = &self.repos else { return vec![] };
        repos
            .iter()
            .filter(|r| q.is_empty() || r.full_name().to_lowercase().contains(&q))
            .take(50)
            .collect()
    }
}

/// Flotilla Day and Night, seeded from `flotilla-app/src/flotilla-theme.json`.
fn kit(dark: bool) -> Kit {
    let c = |s: &str| hex(s).expect("a colour");
    if dark {
        Kit::from_palette(PaletteSeed { bg: c("#1D1322"), fg: c("#F1E9F4"), accent: c("#C2A7E2") })
    } else {
        Kit::from_palette(PaletteSeed { bg: c("#FCFAFD"), fg: c("#24152A"), accent: c("#311E36") })
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = kit(cx.system_dark());
    let note = |t: &str| text(t.to_string()).font(k.ty.text_small).color(k.c.text_muted);

    let list: El = match &s.repos {
        None => note("Loading your repos…").key("loading"),
        Some(Err(e)) => col()
            .gap(8.0)
            .child(text(e.clone()).font(k.ty.text_small).color(k.c.danger.fg))
            .child(
                Button::new("Try again")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| {
                        s.repos = None;
                        spawn_fetch_placeholder(s);
                    })
                    .build(&k)
                    .key("retry"),
            ),
        Some(Ok(_)) => {
            let rows = s.visible();
            let empty = rows.is_empty();
            let mut list = col()
                .key("repo-list")
                .w_full()
                .max_h(220.0)
                .radius(k.radius.md)
                .border(1.0, k.c.border_base)
                .padding(4.0);
            for r in rows {
                let name = r.full_name();
                let taken = s.taken.contains(&name.to_lowercase());
                let selected = s.selected.as_deref() == Some(name.as_str());
                let meta = format!(
                    "{}{}",
                    if r.private { "private" } else { "public" },
                    if r.default_branch.is_empty() { String::new() } else { format!(" · {}", r.default_branch) }
                );
                let mut el = row()
                    .key(format!("repo/{name}"))
                    .w_full()
                    .gap(8.0)
                    .px(8.0)
                    .py(4.0)
                    .center_y()
                    .radius(k.radius.md)
                    .child(text(name.clone()).font(k.ty.small_medium).shrink().color(k.c.text_base))
                    .child(text(meta).font(k.ty.small).color(k.c.text_muted).truncate());
                if selected {
                    el = el.fill(k.c.bg_accent);
                }
                if taken {
                    el = el.opacity(0.5).child(note("added"));
                } else {
                    el = el.on_press(move |s: &mut State| s.selected = Some(name.clone()));
                }
                list = list.child(el);
            }
            if empty {
                let q = !s.search.text.trim().is_empty();
                list = list.child(
                    col().padding(8.0).child(note(if q { "No matching repos" } else { "No repos on this GitHub account" })),
                );
            }
            list.scroll(rune::ScrollSpec::default()).shrink().min_h(0.0)
        }
    };

    let search = TextInput::new(&s.search)
        .placeholder("Search your repos")
        .width(None)
        .leading_icon(&rune_kit::glyphs::SEARCH)
        .label("Search your repos")
        .on_edit(|s: &mut State| &mut s.search)
        .build(&k)
        .key("search");

    let actions = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.selected = None)
                .build(&k)
                .key("cancel"),
        )
        .child(
            Button::new("Add project")
                .variant(ButtonVariant::Contrast)
                .disabled(s.selected.is_none())
                .on_press(|s: &mut State| s.added = s.selected.clone())
                .build(&k)
                .key("add"),
        );

    let mut layer = Vec::new();
    Dialog::new("add-project", "Add a project")
        .open(true)
        .width(520.0)
        .fit()
        .close_button(false)
        .child(col().w_full().padding(16.0).gap(12.0).child(search).child(list).child(actions))
        .build(&k, &mut layer);

    let base = col()
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .padding(24.0)
        .child(text(match &s.added {
            Some(name) => format!("Added {name}"),
            None => "Flotilla".to_string(),
        })
        .font(k.ty.body_medium)
        .color(k.c.text_muted)
        .key("status"));
    rune_kit::root(base, layer)
}

/// Stands in for `AddProjectEvent::Retry`: the real app asks its server.
fn spawn_fetch_placeholder(_s: &mut State) {}

fn repo(owner: &str, name: &str, private: bool, branch: &str) -> RepoInfo {
    RepoInfo {
        owner: owner.into(),
        name: name.into(),
        private,
        default_branch: branch.into(),
        pushed_at: None,
        description: None,
    }
}

fn fake_repos() -> Vec<RepoInfo> {
    vec![
        repo("joseph-lozano", "flotilla", false, "main"),
        repo("joseph-lozano", "dotfiles", false, "main"),
        repo("joseph-lozano", "blog", true, "main"),
        repo("anomalyco", "rune", false, "dev"),
        repo("zed-industries", "zed", false, "main"),
        repo("acme", "flotilla-website", true, "trunk"),
    ]
}

fn main() {
    let spec = AppSpec::<State> {
        scenes: &[
            ("loading", |_| {}),
            ("loaded", |s| s.repos = Some(Ok(fake_repos()))),
            ("filtered", |s| {
                s.repos = Some(Ok(fake_repos()));
                s.search = TextEdit::new("flo");
            }),
            ("picked", |s| {
                s.repos = Some(Ok(fake_repos()));
                s.selected = Some("anomalyco/rune".into());
            }),
            ("failed", |s| s.repos = Some(Err("gh: HTTP 502 from api.github.com".into()))),
        ],
        ..AppSpec::new("Flotilla (Rune spike)", (1180.0, 780.0), State::default, view)
    };
    let app = App::new(spec);
    let handle = app.handle();
    app.on_ready(move |_| {
        // The real app's server sends `ServerMsg`s down a channel; a thread then hands each to
        // the UI thread with `AppHandle::update`, which re-runs `view`.
        let handle = handle.clone();
        rune::task::spawn("fake server", move || {
            std::thread::sleep(std::time::Duration::from_millis(800));
            handle.update(|s, _| s.repos = Some(Ok(fake_repos())));
        })
        .ok();
    })
    .run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn picking_a_repo_then_adding_it() {
        let env = Env { system_dark: false, scale: 2.0 };
        let mut state = State::default();
        state.repos = Some(Ok(fake_repos()));
        let mut rt = Runtime::new(state, view, (1180.0, 780.0), env);
        rt.frame(0.0);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        // Taken repos can't be picked.
        let (x, y) = rt.find("repo/joseph-lozano/flotilla").expect("the taken row");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.selected, None);

        let (x, y) = rt.find("repo/anomalyco/rune").expect("the rune row");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.selected.as_deref(), Some("anomalyco/rune"));

        let (x, y) = rt.find("add").expect("the add button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.added.as_deref(), Some("anomalyco/rune"));
    }
}
