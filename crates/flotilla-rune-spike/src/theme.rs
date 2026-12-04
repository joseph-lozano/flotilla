//! Flotilla Day and Night (`flotilla-app/src/flotilla-theme.json`) on rune-kit: a `Kit` seeded
//! from the theme, with the tokens the dialog shows set to the theme's own colours, and the
//! theme's colours for what rune-kit has no token for (a list row's hover and pick).

use rune::TextStyle;
use rune::color::{Color, hex};
use rune_kit::{Kit, PaletteSeed};

pub struct Theme {
    pub background: Color,
    pub foreground: Color,
    pub muted: Color,
    pub popover: Color,
    pub border: Color,
    /// A field's or outline button's border (`input`).
    pub input: Color,
    /// A field's or outline button's fill (`input_background()`: `background` in light, `input`
    /// at 30% in dark).
    pub input_bg: Color,
    pub ring: Color,
    /// A picked row.
    pub accent: Color,
    /// A row under the pointer (`secondary`).
    pub hover: Color,
    /// An outline button under the pointer, and held (`input` at 50% and 70%).
    pub outline_hover: Color,
    pub outline_active: Color,
    /// A ghost button under the pointer (`accent`, at 50% in dark), and held.
    pub ghost_hover: Color,
    pub ghost_active: Color,
    /// A disabled button's label (`muted_foreground` at 50%).
    pub disabled_fg: Color,
    /// A field's caret and selected text.
    pub caret: Color,
    pub selection: Color,
    pub danger: Color,
    pub success: Color,
    pub overlay: Color,
    pub sidebar: Color,
    pub sidebar_border: Color,
    pub primary: Color,
    pub primary_fg: Color,
    pub primary_hover: Color,
    pub primary_active: Color,
}

fn c(s: &str) -> Color {
    hex(s).expect("a colour")
}

pub fn theme(dark: bool) -> Theme {
    let t = palette(dark);
    let input_bg = if dark {
        t.input.alpha(0.3)
    } else {
        t.background
    };
    Theme {
        input_bg,
        outline_hover: t.input.alpha(0.5),
        outline_active: t.input.alpha(0.7),
        ghost_hover: if dark { t.accent.alpha(0.5) } else { t.accent },
        ghost_active: t.input.alpha(0.7),
        disabled_fg: t.muted.alpha(0.5),
        ..t
    }
}

/// Flotilla Day and Night's own colours; `theme` derives the rest as gpui-component does.
fn palette(dark: bool) -> Theme {
    if dark {
        Theme {
            background: c("#1D1322"),
            foreground: c("#F1E9F4"),
            muted: c("#A898AE"),
            popover: c("#251929"),
            border: c("#33243A"),
            input: c("#3E2D46"),
            ring: c("#C2A7E2"),
            accent: c("#2C1F32"),
            hover: c("#2C1F32"),
            danger: c("#F37173"),
            success: c("#6ACB92"),
            overlay: c("#0B060DA6"),
            sidebar: c("#170F1B"),
            sidebar_border: c("#2A1D30"),
            primary: c("#C2A7E2"),
            primary_fg: c("#241629"),
            primary_hover: c("#CEB8E8"),
            primary_active: c("#B597DA"),
            caret: c("#C2A7E2"),
            selection: c("#C2A7E255"),
            input_bg: Color::TRANSPARENT,
            outline_hover: Color::TRANSPARENT,
            outline_active: Color::TRANSPARENT,
            ghost_hover: Color::TRANSPARENT,
            ghost_active: Color::TRANSPARENT,
            disabled_fg: Color::TRANSPARENT,
        }
    } else {
        Theme {
            background: c("#FCFAFD"),
            foreground: c("#24152A"),
            muted: c("#6C5C73"),
            popover: c("#FFFFFF"),
            border: c("#E7DEEB"),
            input: c("#DACEE0"),
            ring: c("#8E6CB8"),
            accent: c("#EFE7F2"),
            hover: c("#EFE7F2"),
            danger: c("#C93D47"),
            success: c("#1E7F48"),
            overlay: c("#2416293D"),
            sidebar: c("#F4EFF6"),
            sidebar_border: c("#E4DAE9"),
            primary: c("#311E36"),
            primary_fg: c("#FFFFFF"),
            primary_hover: c("#432A4A"),
            primary_active: c("#24152A"),
            caret: c("#311E36"),
            selection: c("#C2A7E266"),
            input_bg: Color::TRANSPARENT,
            outline_hover: Color::TRANSPARENT,
            outline_active: Color::TRANSPARENT,
            ghost_hover: Color::TRANSPARENT,
            ghost_active: Color::TRANSPARENT,
            disabled_fg: Color::TRANSPARENT,
        }
    }
}

pub fn kit(t: &Theme, dark: bool) -> Kit {
    let mut k = Kit::from_palette(PaletteSeed {
        bg: t.background,
        fg: t.foreground,
        accent: t.primary,
    });
    k.dark = dark;
    let p = &mut k.c;
    (p.page, p.bg_base, p.layer_01) = (t.background, t.background, t.popover);
    (p.text_base, p.text_strong, p.icon_base) = (t.foreground, t.foreground, t.foreground);
    (p.text_muted, p.text_weak, p.icon_muted) = (t.muted, t.muted, t.muted);
    // A field's placeholder is `muted_foreground` in GPUI.
    p.text_faint = t.muted;
    (p.border_base, p.border_weak, p.border_muted) = (t.border, t.border, t.input);
    p.border_focus = t.ring;
    p.bg_accent = t.accent;
    p.scrim = t.overlay;
    (p.bg_contrast, p.text_contrast, p.icon_contrast) = (t.primary, t.primary_fg, t.primary_fg);
    (p.contrast_hover, p.contrast_pressed) = (t.primary_hover, t.primary_active);
    (p.danger.fg, p.danger.icon) = (t.danger, t.danger);
    (p.success.fg, p.success.icon) = (t.success, t.success);
    k
}

/// gpui's `text_sm` and `text_xs`, which the GPUI dialog uses. GPUI's default line height is
/// the golden ratio, rounded to whole pixels: 23 for 14 points, 19 for 12.
pub const SM: TextStyle = TextStyle::new(14.0, 400.0).lh(23.0);
pub const SM_SEMIBOLD: TextStyle = TextStyle::new(14.0, 600.0).lh(23.0);
pub const XS: TextStyle = TextStyle::new(12.0, 400.0).lh(19.0);
pub const XS_SEMIBOLD: TextStyle = TextStyle::new(12.0, 600.0).lh(19.0);
/// gpui-component's dialog title: `text_base`, semibold, line height 1.25.
pub const TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(20.0);
/// gpui-component sets line height 1.25 on buttons, inputs and checkbox labels.
pub const BUTTON_SM: TextStyle = TextStyle::new(14.0, 400.0).lh(17.5);
pub const BUTTON_XS: TextStyle = TextStyle::new(12.0, 400.0).lh(15.0);
pub const INPUT: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
pub const CHECKBOX: TextStyle = TextStyle::new(14.0, 400.0).lh(17.5);
