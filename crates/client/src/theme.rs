//! T7's look: `OpenCode`'s design language as Rune ships it
//! (`rune-theme-opencode`), with T7's blue as the accent. T7 is dark only.
//!
//! Surfaces come in layers. The window and the sidebar are `bg_deep`; what you
//! read sits on `bg_base`, a card in the window or a dialog over it; controls
//! and the cards inside those are `layer_01` and up. A row lights up with
//! `hover` and `pressed`, which are see-through and so work on any of them.
//! Borders are see-through too, so they never colour text or an icon: those
//! have inks of their own (`text_*`, `icon_*`).
//!
//! Colours come from `kit().c` or from the few T7 extras below. Sizes come
//! from [`space`], [`CONTROL_H`] and the radii; text from [`Text`]. Nothing
//! here is drawn: the components live in `app::widgets`.
//!
//! Motion: rune-kit's springs (`kit().motion`) animate what changes between
//! frames, such as a hover fill, a dialog opening or a row appearing. Use them
//! where a change needs following (a voice's halo, a panel opening); a
//! static screen should not move. Rune swaps spatial motion for a fade under
//! the system's Reduce Motion setting; custom motion checks
//! `cx.is_reduced_motion()` itself.

use std::sync::OnceLock;

use rune::{Color, TextStyle};
use rune_kit::{DialogMetrics, Kit, SegmentedLook};

/// T7's blue, from its mark: the main button, a switch that's on.
const ACCENT: u32 = 0x2580c3;
/// The same blue, light enough to read as text on every layer.
const ACCENT_TEXT: u32 = 0x6ab4ea;

/// Corner radius of controls, rows and small cards.
pub const RADIUS: f32 = 6.0;
/// Corner radius of what holds them: a group of settings, the composer, a file.
pub const CARD_RADIUS: f32 = 10.0;
/// Height of a button, field or list row.
pub const CONTROL_H: f32 = 28.0;
/// The window that shows around the card you read in.
pub const FRAME: f32 = 8.0;
/// The row along the top of the window, below the frame: the server's name
/// and the pane's title. rune-kit's toolbar is this tall.
pub const HEADER_H: f32 = 48.0;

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

/// T7's text styles, named for what they're for. All but the last few are the
/// kit's own.
pub struct Text {
    /// Times, counts and the faint notes after a name: 11.
    pub tiny: TextStyle,
    /// Notes under a field, a row's second line: 12.
    pub small: TextStyle,
    /// The name over a group of rows: 12 medium.
    pub label: TextStyle,
    /// Labels, list rows, buttons: 13.
    pub body: TextStyle,
    /// A row's name, a person's name: 13 medium.
    pub strong: TextStyle,
    /// What people write: 14.
    pub chat: TextStyle,
    /// The title of a page: 16 semibold.
    pub heading: TextStyle,
    /// Code: 12.
    pub mono: TextStyle,
}

struct Theme {
    kit: Kit,
    text: Text,
}

fn theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| {
        let mut k = rune_theme_opencode::kit(true).clone();
        let c = &mut k.c;
        (c.bg_accent, c.text_accent, c.icon_accent, c.border_focus) =
            (rgb(ACCENT), rgb(ACCENT_TEXT), rgb(ACCENT_TEXT), rgb(ACCENT_TEXT));
        // OpenCode's main button is white here. T7's is its blue, which takes
        // the sheen and hover that a dark button has in the light theme.
        let on_dark = &rune_theme_opencode::kit(false).c;
        (c.bg_icon_button_contrast, c.submit_fg, c.submit_icon) = (rgb(ACCENT), Color::WHITE, Color::WHITE);
        (c.submit_highlight, c.submit_hover) = (on_dark.submit_highlight, on_dark.submit_hover);
        // A dialog is a pane, so the cards in it stand out from it.
        k.metrics.dialog = Some(DialogMetrics { fill: Some(k.c.bg_base), ..DialogMetrics::kit(&k) });
        // The same on a pane and on a card: a field, with the picked segment raised in it.
        k.metrics.segmented_look = Some(SegmentedLook {
            track_fill: k.c.bg_base,
            track_border_width: 1.0,
            indicator_fill: k.c.layer_03,
            ..SegmentedLook::flat(&k)
        });
        let ty = &k.ty;
        let text = Text {
            tiny: ty.small.lh(14.0),
            small: ty.text_xsmall.lh(16.0),
            label: ty.text_xsmall_medium.lh(16.0),
            body: ty.ui,
            strong: ty.ui_medium,
            chat: ty.body.lh(20.0),
            heading: TextStyle::new(16.0, 600.0).lh(22.0).tracking(-0.16),
            mono: ty.mono,
        };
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

/// A destructive button's fill at rest, hovered and pressed: `OpenCode`'s reds
/// deeper than [`red`] text, so a white label reads on them.
pub fn danger_fills() -> [Color; 3] {
    [0xd92e3c, 0xf1484f, 0xb82d35].map(rgb)
}

/// The soft accent wash behind a picked row or an update banner.
pub fn accent_wash() -> Color {
    rgb(ACCENT).alpha(0.18)
}

/// White, for initials on an avatar and text on the accent.
pub fn on_accent() -> Color {
    Color::WHITE
}

/// `OpenCode`'s hues, as (behind white initials, as a name on a dark surface).
const PEOPLE: [(u32, u32); 8] = [
    (0xd16427, 0xffc1a4),
    (0xcb9f34, 0xf3da9b),
    (0x198b43, 0x96e3a6),
    (0x007d9b, 0x65d9eb),
    (0x3250df, 0xa2bcff),
    (0xb82d35, 0xf29b96),
    (0xc83d8b, 0xf799c6),
    (0x5c5c5c, 0xc4c4c4),
];

/// A person's colours. They depend on the nickname alone, so the same person
/// has the same ones on every machine.
fn person(name: &str) -> (u32, u32) {
    // FNV-1a: tiny and stable across runs and platforms.
    let hash = name.to_lowercase().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    PEOPLE[hash as usize % PEOPLE.len()]
}

/// The fill of a person's avatar, dark enough for white initials.
pub fn avatar_color(name: &str) -> Color {
    rgb(person(name).0)
}

/// A person's name in the chat: their avatar's hue, light enough to read.
pub fn name_color(name: &str) -> Color {
    rgb(person(name).1)
}
