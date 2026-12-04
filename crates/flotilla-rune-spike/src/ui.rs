//! gpui-component's controls as Flotilla's dialog draws them, built from Rune's primitives:
//! rune-kit's own carry OpenCode's look (filled fields, sheen and shadows on buttons, a fainter
//! disabled state), so these take gpui-component 0.8.1's sizes and tokens instead.
//!
//! - Buttons: `.small()` is 24 high with 8 of padding and 14-point text, `.xsmall()` 20 with
//!   4 and 12; an icon-only one is square. Radius 6, a 1-point border only on outline buttons,
//!   and the default cursor (gpui-component gives a pointer only to links).
//! - Fields: a 1-point `input` border, `ring` once focused with a 3-point band of it at half
//!   strength outside, and 32 (default) or 24 (`.small()`) high.
//! - Checkbox: a 16-point box, radius 4, filled with `primary` when ticked, 8 from its label.
//!
//! A Rune border takes no layout space (GPUI's does), so a bordered control's padding here is
//! one point more than gpui-component's to put its content in the same place.

use crate::App;
use crate::theme::{self, Theme};
use rune::{Cursor, El, Icon, Shadow, Tx, el, icon, row, text};
use rune_kit::{Kit, Spinner};

/// lucide, as gpui-kit-assets 0.8.1 ships it (`assets/icons/*.svg`).
macro_rules! lucide {
    ($name:ident, $key:literal, $body:literal) => {
        pub static $name: Icon = Icon {
            name: concat!("flotilla-", $key),
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };
    };
}

lucide!(X, "x", r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#);
lucide!(PLUS, "plus", r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#);
lucide!(
    SEARCH,
    "search",
    r#"<path d="m21 21-4.34-4.34"/><circle cx="11" cy="11" r="8"/>"#
);
lucide!(CHECK, "check", r#"<path d="M20 6 9 17l-5-5"/>"#);
lucide!(
    CIRCLE_CHECK,
    "circle-check",
    r#"<circle cx="12" cy="12" r="10"/><path d="m16 9-5.5 5.5L8 12"/>"#
);
lucide!(
    CIRCLE_X,
    "circle-x",
    r#"<circle cx="12" cy="12" r="10"/><path d="m15 9-6 6"/><path d="m9 9 6 6"/>"#
);
lucide!(
    TRIANGLE_ALERT,
    "triangle-alert",
    r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/>"#
);

/// gpui-component's radius (`theme.radius`, Flotilla's 6).
pub const RADIUS: f32 = 6.0;

/// gpui-component's focus ring: the border turns `ring`, with a 3-point band of `ring` at
/// half strength outside it.
fn ring_band(t: &Theme) -> Shadow {
    Shadow {
        spread: 3.0,
        color: t.ring.alpha(0.5),
        ..Shadow::default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// `.outline()` on the default variant.
    Outline,
    /// `.primary()`.
    Primary,
    /// `.ghost()`.
    Ghost,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    XSmall,
}

type Press = Box<dyn Fn(&mut App, &mut Tx)>;

/// A gpui-component `Button`.
pub struct Button {
    label: Option<String>,
    icon: Option<&'static Icon>,
    look: Look,
    size: Size,
    disabled: bool,
    loading: bool,
    help: Option<String>,
    name: Option<String>,
    press: Option<Press>,
}

impl Button {
    pub fn new(label: impl Into<String>, look: Look) -> Button {
        Button {
            label: Some(label.into()),
            icon: None,
            look,
            size: Size::Small,
            disabled: false,
            loading: false,
            help: None,
            name: None,
            press: None,
        }
    }

    /// An icon and no label: a square button.
    pub fn icon_only(i: &'static Icon, look: Look) -> Button {
        Button {
            label: None,
            icon: Some(i),
            ..Button::new("", look)
        }
    }

    pub fn icon(mut self, i: &'static Icon) -> Self {
        self.icon = Some(i);
        self
    }

    pub fn size(mut self, s: Size) -> Self {
        self.size = s;
        self
    }

    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }

    /// `.loading(true)`: drawn at 80%, deaf to the pointer, its icon a spinner. GPUI draws no
    /// spinner on a button without an icon; this one does (the spike's busy buttons).
    pub fn loading(mut self, l: bool) -> Self {
        self.loading = l;
        self
    }

    /// The tooltip, and the accessible name of an icon-only button.
    pub fn help(mut self, h: impl Into<String>) -> Self {
        self.help = Some(h.into());
        self
    }

    /// The accessible name of an icon-only button with no tooltip.
    pub fn name(mut self, n: impl Into<String>) -> Self {
        self.name = Some(n.into());
        self
    }

    pub fn on_press(mut self, f: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        self.press = Some(Box::new(f));
        self
    }

    pub fn build(self, k: &Kit, t: &Theme) -> El {
        let (h, pad, gap, glyph, style) = match self.size {
            Size::Small => (24.0, 8.0, 4.0, 14.0, theme::BUTTON_SM),
            Size::XSmall => (20.0, 4.0, 4.0, 12.0, theme::BUTTON_XS),
        };
        let bordered = self.look == Look::Outline;
        let interactive = !self.disabled && !self.loading;
        let (fill, border, ink) = match (self.look, self.disabled) {
            (Look::Outline, false) => (t.input_bg, t.input, t.foreground),
            (Look::Outline, true) => (
                t.input_bg.alpha(t.input_bg.a * 0.5),
                t.input.alpha(0.5),
                t.disabled_fg,
            ),
            (Look::Primary, false) => (t.primary, t.primary, t.primary_fg),
            (Look::Primary, true) => (t.primary.alpha(0.15), t.primary, t.disabled_fg),
            (Look::Ghost, false) => (rune::Color::TRANSPARENT, t.input, t.foreground),
            (Look::Ghost, true) => (rune::Color::TRANSPARENT, t.input, t.disabled_fg),
        };
        let mut e = row()
            .role("button")
            .h(h)
            .center_y()
            .justify_center()
            .gap(gap)
            .radius(RADIUS)
            .fill(fill)
            .cursor(Cursor::Default);
        e = match &self.label {
            Some(_) => e.px(pad + if bordered { 1.0 } else { 0.0 }),
            None => e.w(h),
        };
        if bordered {
            e = e.border(1.0, border);
        }
        // A busy button's spinner stands where its icon was, or before its label.
        if self.loading {
            e = e.child(
                Spinner::new()
                    .size(glyph)
                    .color(ink)
                    .build(k)
                    .key("spinner"),
            );
        } else if let Some(i) = self.icon {
            e = e.child(icon(i, glyph).color(ink).key("icon"));
        }
        if let Some(l) = &self.label {
            e = e
                .label(l.clone())
                .child(text(l.clone()).font(style).color(ink));
        }
        if let Some(n) = self.name {
            e = e.label(n);
        }
        if let Some(help) = self.help {
            if self.label.is_none() {
                e = e.label(help.clone());
            }
            e = e.help(help);
        }
        if self.loading {
            e = e.opacity(0.8);
        }
        if interactive {
            let (hover, press) = match self.look {
                Look::Outline => (t.outline_hover, t.outline_active),
                Look::Primary => (t.primary_hover, t.primary_active),
                Look::Ghost => (t.ghost_hover, t.ghost_active),
            };
            e = e
                .hover_fill(hover)
                .press_fill(press)
                .focusable(true)
                .focus_ring(3.0, 0.0, t.ring.alpha(0.5));
            if bordered {
                e = e.focus_border(t.ring);
            }
            if let Some(f) = self.press {
                e = e.on_press_tx(f);
            }
        } else {
            e = e.disabled(true);
        }
        e
    }
}

/// gpui-component's `Input` round a plain rune-kit `TextInput` (`field`): its border, its
/// background, and its focus ring while `focused`. `small` is 24 high, else 32.
pub fn field_box(field: El, t: &Theme, focused: bool, small: bool) -> El {
    let mut e = row()
        .w_full()
        .h(if small { 24.0 } else { 32.0 })
        .center_y()
        // Text 9 in (8 of padding past the border), the search icon 11 (10 past it): a plain
        // `TextInput` keeps 8 before either itself.
        .px(if small { 1.0 } else { 3.0 })
        .radius(RADIUS)
        .fill(t.input_bg)
        .border(1.0, if focused { t.ring } else { t.input })
        .child(field);
    if focused {
        e = e.box_shadow(ring_band(t));
    }
    e
}

/// A gpui-component `Checkbox` with a label.
pub fn checkbox(label: &str, checked: bool, t: &Theme, toggle: impl Fn(&mut App) + 'static) -> El {
    let mut b = el()
        .key("control")
        .size(16.0, 16.0)
        .mt(2.0)
        .center()
        .radius(4.0)
        .a11y_hidden();
    b = if checked {
        b.fill(t.primary)
            .border(1.0, t.primary)
            .child(icon(&CHECK, 12.0).color(t.primary_fg).key("mark"))
    } else {
        b.fill(t.input_bg).border(1.0, t.input)
    };
    row()
        .role("checkbox")
        .label(label.to_string())
        .checked(checked)
        .gap(8.0)
        .items_start()
        .radius(RADIUS * 0.5)
        .cursor(Cursor::Default)
        .focusable(true)
        .focus_ring(3.0, 0.0, t.ring.alpha(0.5))
        .child(b)
        .child(
            text(label.to_string())
                .font(theme::CHECKBOX)
                .color(t.foreground),
        )
        .on_press(toggle)
}
