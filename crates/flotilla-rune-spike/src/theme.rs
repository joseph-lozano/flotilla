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
    pub input_border: Color,
    pub ring: Color,
    /// A picked row.
    pub accent: Color,
    /// A row under the pointer.
    pub hover: Color,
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
    if dark {
        Theme {
            background: c("#1D1322"),
            foreground: c("#F1E9F4"),
            muted: c("#A898AE"),
            popover: c("#251929"),
            border: c("#33243A"),
            input_border: c("#3E2D46"),
            ring: c("#C2A7E2"),
            accent: c("#2C1F32"),
            hover: c("#261A2B"),
            danger: c("#F37173"),
            success: c("#6ACB92"),
            overlay: c("#0B060DA6"),
            sidebar: c("#170F1B"),
            sidebar_border: c("#2A1D30"),
            primary: c("#C2A7E2"),
            primary_fg: c("#241629"),
            primary_hover: c("#CEB8E8"),
            primary_active: c("#B597DA"),
        }
    } else {
        Theme {
            background: c("#FCFAFD"),
            foreground: c("#24152A"),
            muted: c("#6C5C73"),
            popover: c("#FFFFFF"),
            border: c("#E7DEEB"),
            input_border: c("#DACEE0"),
            ring: c("#8E6CB8"),
            accent: c("#EFE7F2"),
            hover: c("#F3EDF5"),
            danger: c("#C93D47"),
            success: c("#1E7F48"),
            overlay: c("#2416293D"),
            sidebar: c("#F4EFF6"),
            sidebar_border: c("#E4DAE9"),
            primary: c("#311E36"),
            primary_fg: c("#FFFFFF"),
            primary_hover: c("#432A4A"),
            primary_active: c("#24152A"),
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
    (p.border_base, p.border_weak, p.border_muted) = (t.border, t.border, t.input_border);
    p.border_focus = t.ring;
    p.bg_accent = t.accent;
    p.scrim = t.overlay;
    (p.bg_contrast, p.text_contrast, p.icon_contrast) = (t.primary, t.primary_fg, t.primary_fg);
    (p.contrast_hover, p.contrast_pressed) = (t.primary_hover, t.primary_active);
    (p.danger.fg, p.danger.icon) = (t.danger, t.danger);
    (p.success.fg, p.success.icon) = (t.success, t.success);
    k
}

/// gpui's `text_sm` and `text_xs`, which the GPUI dialog uses.
pub const SM: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
pub const SM_SEMIBOLD: TextStyle = TextStyle::new(14.0, 600.0).lh(20.0);
pub const XS: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
pub const XS_SEMIBOLD: TextStyle = TextStyle::new(12.0, 600.0).lh(16.0);
pub const TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(22.0);
