//! What's behind the dialog: Flotilla's window as the GPUI app draws it, a sidebar of threads
//! and Settings, where Add project opens from. Only Projects, Branch prefix and Appearance do
//! anything; the sidebar is there to look like the app.

use crate::theme::{self, Theme};
use crate::{App, fmt};
use rune::{El, Spring, Transition, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl, TextInput};

/// The band across the top the window's controls sit in (`App::titlebar`).
pub const TITLEBAR: f32 = 44.0;
const SIDEBAR: f32 = 280.0;

pub const APPEARANCES: [&str; 3] = ["System", "Light", "Dark"];

fn note(t: &Theme, s: impl Into<String>) -> El {
    text(s.into()).font(theme::XS).color(t.muted)
}

fn section_label(t: &Theme, s: &str) -> El {
    text(s.to_string())
        .font(theme::SM_SEMIBOLD)
        .color(t.foreground)
}

fn divider(t: &Theme) -> El {
    el().w_full().h(1.0).fill(t.border)
}

/// `inset`: what the traffic lights take at the sidebar's leading edge.
fn sidebar(k: &Kit, t: &Theme, inset: f32) -> El {
    let header = row()
        .key("sidebar-header")
        .w_full()
        .h(TITLEBAR)
        .pl(if inset > 0.0 { inset + 6.0 } else { 12.0 })
        .pr(10.0)
        .gap(6.0)
        .center_y()
        .window_drag()
        .child(
            text("Threads")
                .font(theme::TITLE)
                .color(t.foreground)
                .shrink()
                .truncate(),
        )
        .child(
            el().px(5.0)
                .py(1.0)
                .radius(4.0)
                .border(1.0, t.border)
                .child(note(t, "Alpha")),
        )
        .child(el().grow(1.0))
        .child(
            Button::new("New")
                .icon(&rune_kit::glyphs::PLUS)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .build(k)
                .key("new-thread"),
        );
    let group = |label: &str, open: bool| {
        row()
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(6.0)
            .center_y()
            .child(
                rune::icon(
                    if open {
                        &rune_kit::glyphs::CHEVRON_DOWN
                    } else {
                        &rune_kit::glyphs::CHEVRON_RIGHT
                    },
                    12.0,
                )
                .color(t.muted),
            )
            .child(
                text(label.to_string())
                    .font(theme::XS_SEMIBOLD)
                    .color(t.muted),
            )
            .child(note(t, "0"))
    };
    col()
        .key("sidebar")
        .w(SIDEBAR)
        .h_full()
        .fill(t.sidebar)
        .child(header)
        .child(el().grow(1.0).w_full().window_drag())
        .child(el().w_full().h(1.0).fill(t.sidebar_border))
        .child(group("WORKING", true))
        .child(group("ARCHIVED", false))
        .child(el().w_full().h(12.0))
}

/// Which server the spike is on, and whether it's reached it.
fn server_note(s: &App, t: &Theme) -> El {
    let (dot, label) = match (&s.server_name, &s.connection) {
        (None, _) => (t.muted, "Stand-in server (fake data)".to_string()),
        (Some(name), None) => (t.muted, format!("Connecting to {name}…")),
        (Some(name), Some(Ok(()))) => (t.success, format!("Connected to {name}")),
        (Some(name), Some(Err(e))) => (t.danger, format!("{name}: {e}")),
    };
    row()
        .key("server")
        .gap(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .child(el().w(7.0).h(7.0).radius(4.0).fill(dot))
        .child(note(t, label).truncate())
}

fn settings(s: &App, k: &Kit, t: &Theme, now: i64) -> El {
    let projects: Vec<El> = s
        .projects
        .iter()
        .map(|(name, at)| {
            row()
                .key(format!("project/{}", name.to_lowercase()))
                .w_full()
                .px(12.0)
                .py(9.0)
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
        })
        .collect();
    let projects = if projects.is_empty() {
        col()
            .key("projects")
            .child(text("No projects yet.").font(theme::SM).color(t.muted))
    } else {
        col().key("projects").w_full().gap(6.0).children(projects)
    };
    col()
        .key("settings")
        .w_full()
        .max_w(560.0)
        .padding(20.0)
        .gap(14.0)
        .radius(12.0)
        .fill(t.popover)
        .border(1.0, t.border)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text("Settings")
                        .font(theme::TITLE)
                        .color(t.foreground)
                        .grow(1.0),
                )
                .child(server_note(s, t)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .child(section_label(t, "Projects").grow(1.0))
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
        .child(projects)
        .child(divider(t))
        .child(section_label(t, "Branch prefix"))
        .child(
            el().w(240.0).child(
                TextInput::new(&s.branch_prefix)
                    .placeholder("No prefix")
                    .width(None)
                    .label("Branch prefix")
                    .on_edit(|s: &mut App| &mut s.branch_prefix)
                    .build(k)
                    .key("branch-prefix"),
            ),
        )
        .child(divider(t))
        .child(section_label(t, "Appearance"))
        .child(
            row().child(
                SegmentedControl::new(&APPEARANCES, Some(s.appearance))
                    .label("Appearance")
                    .fit()
                    // The whole window's colours cross-fade to the new theme.
                    .on_pick(|s: &mut App, i: usize, tx: &mut Tx| {
                        s.appearance = i;
                        tx.color_motion(Spring::new(0.4, 0.0));
                    })
                    .build(k)
                    .key("appearance"),
            ),
        )
}

/// The window: the sidebar, and Settings beside it.
pub fn view(s: &App, k: &Kit, t: &Theme, now: i64, inset: f32) -> El {
    let main = col()
        .key("main")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .child(el().w_full().h(TITLEBAR).window_drag())
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .px(24.0)
                .pb(24.0)
                .child(settings(s, k, t, now))
                .scroll(rune::ScrollSpec::default()),
        );
    row()
        .key("window")
        .w_full()
        .h_full()
        .fill(t.background)
        .child(sidebar(k, t, inset))
        .child(el().w(1.0).h_full().fill(t.sidebar_border))
        .child(main)
}
