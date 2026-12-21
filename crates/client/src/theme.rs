//! T7's look: rune-kit's `Kit` in T7's colours, plus the spacing, type and
//! motion every surface shares. T7 is dark only.
//!
//! Colours come from `kit().c` (rune-kit's names) or from the few T7 extras
//! below. Sizes come from [`space`], [`CONTROL_H`] and [`RADIUS`]; text from
//! [`Text`]. Nothing here is drawn: the components live in `app::widgets`.
//!
//! Motion: rune-kit's springs (`kit().motion`) animate what changes between
//! frames, such as a hover fill, a dialog opening or a row appearing. Use them
//! where a change needs following (the speaking ring, a panel opening); a
//! static screen should not move. Rune swaps spatial motion for a fade under
//! the system's Reduce Motion setting; custom motion checks
//! `cx.is_reduced_motion()` itself.

use std::sync::OnceLock;

use rune::{Color, TextStyle};
use rune_kit::{Kit, PaletteSeed};

/// The window behind everything: the chat pane, the page.
const BG: u32 = 0x101010;
/// The sidebar and dialogs: rune-kit's `bg_base`.
const PANEL: u32 = 0x161616;
const SURFACE: u32 = 0x1c1c1c;
const SURFACE_HOVER: u32 = 0x232323;
const SURFACE_ACTIVE: u32 = 0x2e2e2e;
const BORDER: u32 = 0x282828;
const BORDER_STRONG: u32 = 0x3a3a3a;
const TEXT: u32 = 0xededed;
const TEXT_DIM: u32 = 0xa0a0a0;
const TEXT_FAINT: u32 = 0x707070;
const ACCENT: u32 = 0x2580c3;
const ACCENT_TEXT: u32 = 0x6ab4ea;
const GREEN: u32 = 0x49c970;
const AMBER: u32 = 0xf6c251;
const RED: u32 = 0xf1484f;
/// How dark the window goes behind a dialog: black at 150 of 255.
const SCRIM: f32 = 150.0 / 255.0;

/// Corner radius of controls, rows and cards.
pub const RADIUS: f32 = 6.0;
/// Corner radius of dialogs and the larger cards.
pub const DIALOG_RADIUS: f32 = 12.0;
/// Height of a button, field or list row.
pub const CONTROL_H: f32 = 30.0;
/// The rows along the top of the window: the server's name and the pane's title.
pub const HEADER_H: f32 = 52.0;

/// The spacing scale, in points. Gaps and padding use these, not new numbers.
pub mod space {
    pub const XXS: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 6.0;
    pub const MD: f32 = 8.0;
    pub const LG: f32 = 12.0;
    pub const XL: f32 = 16.0;
    pub const XXL: f32 = 20.0;
}

/// T7's text styles. The kit's own (`kit().ty`) are sized to match, so kit
/// components and T7's text agree.
pub struct Text {
    /// Times, section labels and the faint notes after a name: 11.
    pub tiny: TextStyle,
    /// Notes under a field, timestamps, badges: 11.5.
    pub small: TextStyle,
    /// Labels, list rows, chat: 13.5.
    pub body: TextStyle,
    /// A row's name, a button: 13.5 medium.
    pub strong: TextStyle,
    /// A dialog's or the start screen's note beside a warning or a spinner:
    /// 12.5.
    pub note: TextStyle,
    /// Dialog titles and the pane header: 17 semibold.
    pub heading: TextStyle,
    /// Code: 12.5.
    pub mono: TextStyle,
}

struct Theme {
    kit: Kit,
    text: Text,
}

fn theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| {
        let text = Text {
            tiny: TextStyle::new(11.0, 400.0).lh(14.0),
            small: TextStyle::new(11.5, 400.0).lh(15.0),
            body: TextStyle::new(13.5, 400.0).lh(19.0),
            strong: TextStyle::new(13.5, 500.0).lh(19.0),
            note: TextStyle::new(12.5, 400.0).lh(18.0),
            heading: TextStyle::new(17.0, 600.0).lh(22.0),
            mono: TextStyle::new(12.5, 400.0).mono().lh(18.0),
        };
        let mut k = Kit::from_palette(PaletteSeed { bg: rgb(PANEL), fg: rgb(TEXT), accent: rgb(ACCENT) });
        let c = &mut k.c;
        (c.page, c.bg_deep, c.bg_base) = (rgb(BG), rgb(BG), rgb(PANEL));
        (c.layer_01, c.layer_02, c.layer_03) = (rgb(SURFACE), rgb(SURFACE_HOVER), rgb(SURFACE_ACTIVE));
        (c.border_base, c.border_strong) = (rgb(BORDER), rgb(BORDER_STRONG));
        (c.text_base, c.icon_base) = (rgb(TEXT), rgb(TEXT));
        (c.text_muted, c.icon_muted) = (rgb(TEXT_DIM), rgb(TEXT_DIM));
        (c.text_faint, c.icon_faint) = (rgb(TEXT_FAINT), rgb(TEXT_FAINT));
        (c.bg_accent, c.text_accent, c.icon_accent) = (rgb(ACCENT), rgb(ACCENT_TEXT), rgb(ACCENT_TEXT));
        // The focused field's ring is the light accent, as it always was.
        c.border_focus = rgb(ACCENT_TEXT);
        // A dialog's main button is T7's blue, as it always was.
        (c.bg_icon_button_contrast, c.submit_fg) = (rgb(ACCENT), Color::WHITE);
        // A dialog dims the window behind it as far as T7's dialogs always did.
        c.scrim = Color::BLACK.alpha(SCRIM);
        for (state, color) in [(&mut c.success, GREEN), (&mut c.warning, AMBER), (&mut c.danger, RED)] {
            (state.fg, state.icon) = (rgb(color), rgb(color));
        }
        k.radius.md = RADIUS;
        k.ty.ui = text.body;
        k.ty.ui_medium = text.strong;
        k.ty.small = text.small;
        k.ty.mono = text.mono;
        Theme { kit: k, text }
    })
}

fn rgb(hex: u32) -> Color {
    Color::srgb(hex)
}

/// T7's kit: every rune-kit component is built with it.
pub fn kit() -> &'static Kit {
    &theme().kit
}

pub fn text() -> &'static Text {
    &theme().text
}

/// The talking ring, online dots and "ready" states.
pub fn green() -> Color {
    kit().c.success.fg
}

/// Warnings and away.
pub fn amber() -> Color {
    kit().c.warning.fg
}

/// Errors, muted and banned.
pub fn red() -> Color {
    kit().c.danger.fg
}

/// A destructive button's fill at rest, hovered and pressed: a deeper red
/// than [`red`] text, so its white label reads.
pub fn danger_fills() -> [Color; 3] {
    [0xd93a41, 0xe8464d, 0xbf3137].map(rgb)
}

/// The soft accent wash behind a picked row or an update banner.
pub fn accent_wash() -> Color {
    rgb(ACCENT).alpha(0.18)
}

/// White, for initials on an avatar and text on the accent.
pub fn on_accent() -> Color {
    rgb(0xffffff)
}

/// A stable colour per nickname for avatars: the same person has the same
/// colour on every machine.
pub fn avatar_color(name: &str) -> Color {
    // OC-2 hues, mid-dark so white initials stay readable.
    const PALETTE: [u32; 8] = [0xd16427, 0xcb9f34, 0x198b43, 0x007d9b, 0x3250df, 0xb82d35, 0xc83d8b, 0x5c5c5c];
    // FNV-1a: tiny and stable across runs and platforms.
    let hash = name.to_lowercase().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    rgb(PALETTE[hash as usize % PALETTE.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatars_keep_their_colours() {
        // Saved screenshots and people's memory of a friend's colour depend on these.
        assert_eq!(avatar_color("Santi"), avatar_color("santi"));
        let picked: Vec<Color> = ["Santi", "Marta", "Kenji"].map(avatar_color).into();
        assert_eq!(picked, [0xc83d8b, 0x3250df, 0xd16427].map(rgb));
    }
}
