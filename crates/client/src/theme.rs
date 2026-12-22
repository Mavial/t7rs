use std::sync::OnceLock;

use rune::{Color, TextStyle};
use rune_kit::{DialogMetrics, Kit, SegmentedLook};

const ACCENT: u32 = 0x2580c3;
const ACCENT_TEXT: u32 = 0x6ab4ea;

pub const RADIUS: f32 = 6.0;
pub const CARD_RADIUS: f32 = 10.0;
/// Height of a button, field or list row.
pub const CONTROL_H: f32 = 28.0;
pub const FRAME: f32 = 8.0;
pub const HEADER_H: f32 = rune_kit::shell::TOOLBAR_HEIGHT;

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

pub struct Text {
    pub tiny: TextStyle,
    pub small: TextStyle,
    pub label: TextStyle,
    pub body: TextStyle,
    pub strong: TextStyle,
    pub chat: TextStyle,
    pub heading: TextStyle,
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
        k.metrics.dialog = Some(DialogMetrics { fill: Some(k.c.bg_base), ..DialogMetrics::kit(&k) });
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

struct PersonColors {
    avatar: u32,
    name: u32,
}

const PEOPLE: [PersonColors; 8] = [
    PersonColors { avatar: 0xd16427, name: 0xffc1a4 },
    PersonColors { avatar: 0xcb9f34, name: 0xf3da9b },
    PersonColors { avatar: 0x198b43, name: 0x96e3a6 },
    PersonColors { avatar: 0x007d9b, name: 0x65d9eb },
    PersonColors { avatar: 0x3250df, name: 0xa2bcff },
    PersonColors { avatar: 0xb82d35, name: 0xf29b96 },
    PersonColors { avatar: 0xc83d8b, name: 0xf799c6 },
    PersonColors { avatar: 0x5c5c5c, name: 0xc4c4c4 },
];

fn person(name: &str) -> &'static PersonColors {
    // FNV-1a: tiny and stable across runs and platforms.
    let hash = name.to_lowercase().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    &PEOPLE[hash as usize % PEOPLE.len()]
}

pub fn avatar_color(name: &str) -> Color {
    rgb(person(name).avatar)
}

pub fn name_color(name: &str) -> Color {
    rgb(person(name).name)
}
