//! T7's icons: `OpenCode`'s catalog where it has the glyph, and T7's own for
//! what a voice chat needs, drawn the same way: a 16-point grid, one-point
//! lines on the half points, round ends and corners.
//!
//! Rune draws an icon as one mask and tints the whole of it, so a see-through
//! ink stays even where lines cross. Don't draw icons as separate strokes
//! (`rune::canvas`): each stroke would add its own ink there.

use rune::{Color, El};

pub use rune::Icon;
pub use rune_theme_opencode::icons::{
    ARROW_RIGHT, ARROW_UP, CHECK, CHEVRON_DOWN, CHEVRON_RIGHT, CIRCLE_BAN_SIGN as BAN, CLOSE, COMMENT as CHAT, COPY,
    DOWNLOAD as UPDATE, EDIT, EYE, FILE_DOCUMENT as FILE, GLOBE, INFO, LOCK, MINUS, OUTLINE_DOTS as DOTS,
    OUTLINE_MAXIMIZE as FULL_SCREEN, PLUS, SLIDERS, TRASH, WAVEFORM,
};

/// `icon`, `size` points square, in `color`.
pub fn icon(icon: &'static Icon, size: f32, color: Color) -> El {
    rune::icon(icon, size).color(color)
}

/// One of T7's own: lines, in the icon's colour.
macro_rules! lines {
    ($($(#[$doc:meta])* $name:ident, $id:literal, $path:literal;)*) => {
        $($(#[$doc])* pub static $name: Icon = Icon {
            name: concat!("t7-", $id),
            view: 16.0,
            body: concat!(
                r#"<path d=""#,
                $path,
                r#"" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
            ),
        };)*
    };
}

lines! {
    MIC, "mic", "M8 1.5C9.38 1.5 10.5 2.62 10.5 4V7C10.5 8.38 9.38 9.5 8 9.5C6.62 9.5 5.5 8.38 5.5 7V4C5.5 2.62 6.62 1.5 8 1.5ZM2.5 7C2.5 10.04 4.96 12.5 8 12.5C11.04 12.5 13.5 10.04 13.5 7M8 12.5V14.5";
    MIC_OFF, "mic-off", "M10.5 6.5V4C10.5 2.62 9.38 1.5 8 1.5C6.9 1.5 5.96 2.21 5.63 3.2M5.5 6V7C5.5 8.38 6.62 9.5 8 9.5C8.4 9.5 8.78 9.4 9.11 9.24M2.5 7C2.5 10.04 4.96 12.5 8 12.5C9.23 12.5 10.37 12.1 11.29 11.41M13.5 7C13.5 7.82 13.32 8.6 13 9.3M8 12.5V14.5M1.5 1.5L14.5 14.5";
    /// The mic held off by a moderator.
    MIC_LOCKED, "mic-locked", "M5.5 1.5C6.6 1.5 7.5 2.4 7.5 3.5V6.5C7.5 7.6 6.6 8.5 5.5 8.5C4.4 8.5 3.5 7.6 3.5 6.5V3.5C3.5 2.4 4.4 1.5 5.5 1.5ZM1.5 7C1.5 9.21 3.29 11 5.5 11C6 11 6.5 10.9 7 10.7M5.5 11V13.5M9.5 10.5H14.5V14.5H9.5V10.5ZM10.5 10.5V9C10.5 8.17 11.17 7.5 12 7.5C12.83 7.5 13.5 8.17 13.5 9V10.5";
    HEADPHONES, "headphones", "M1.5 9.5V8C1.5 4.41 4.41 1.5 8 1.5C11.59 1.5 14.5 4.41 14.5 8V9.5M1.5 9.5H4.5V14.5H1.5V9.5ZM11.5 9.5H14.5V14.5H11.5V9.5Z";
    HEADPHONES_OFF, "headphones-off", "M1.5 9.5V8C1.5 6.42 2.06 4.98 3 3.86M5.2 2.14C6.05 1.73 7 1.5 8 1.5C11.59 1.5 14.5 4.41 14.5 8V11M1.5 9.5H4.5V14.5H1.5V9.5ZM11.5 11.5V14.5H14.2M1.5 1.5L14.5 14.5";
    SPEAKER, "speaker", "M8.5 2.5V13.5L4.5 10.5H1.5V5.5H4.5L8.5 2.5ZM11 5.5C11.63 6.17 12 7.04 12 8C12 8.96 11.63 9.83 11 10.5M13 3.5C13.94 4.72 14.5 6.29 14.5 8C14.5 9.71 13.94 11.28 13 12.5";
    SPEAKER_PLUS, "speaker-plus", "M8.5 2.5V13.5L4.5 10.5H1.5V5.5H4.5L8.5 2.5ZM10.5 8H14.5M12.5 6V10";
    /// A screen going up to the channel: share yours.
    SCREEN, "screen", "M1.5 2.5H14.5V11.5H1.5V2.5ZM8 11.5V14.5M4.5 14.5H11.5M8 9.5V4.5M6 6.5L8 4.5L10 6.5";
    SCREEN_STOP, "screen-stop", "M1.5 2.5H14.5V11.5H1.5V2.5ZM8 11.5V14.5M4.5 14.5H11.5M6.5 5.5H9.5V8.5H6.5V5.5Z";
    /// A window with its sidebar: show or hide T7's.
    SIDEBAR, "sidebar", "M1.5 2.5H14.5V13.5H1.5V2.5ZM5.5 2.5V13.5";
    WINDOW, "window", "M1.5 2.5H14.5V13.5H1.5V2.5ZM1.5 5.5H14.5";
    /// Four squares: every screen side by side.
    GRID, "grid", "M2.5 2.5H6.5V6.5H2.5V2.5ZM9.5 2.5H13.5V6.5H9.5V2.5ZM2.5 9.5H6.5V13.5H2.5V9.5ZM9.5 9.5H13.5V13.5H9.5V9.5Z";
    /// Four corners pointing in: back from full screen.
    EXIT_FULL_SCREEN, "exit-full-screen", "M5.5 2.5V5.5H2.5M10.5 2.5V5.5H13.5M13.5 10.5H10.5V13.5M5.5 13.5V10.5H2.5";
    ARROW_DOWN, "arrow-down", "M8 3.5V12.5M4.5 9L8 12.5L11.5 9";
    MOON, "moon", "M13.5 9.6C12.8 9.87 12.03 10 11.25 10C8.35 10 6 7.65 6 4.75C6 3.97 6.13 3.2 6.4 2.5C4.1 3.18 2.5 5.3 2.5 7.8C2.5 10.95 5.05 13.5 8.2 13.5C10.7 13.5 12.82 11.9 13.5 9.6Z";
    STAR, "star", "M8 2L9.7 6.25L14.28 6.56L10.76 9.5L11.88 13.94L8 11.5L4.12 13.94L5.24 9.5L1.72 6.56L6.3 6.25Z";
    CROWN, "crown", "M1.5 12.5V4.5L5 8L8 3L11 8L14.5 4.5V12.5H1.5Z";
    SHIELD, "shield", "M8 1.5L13.5 3.5V7.5C13.5 10.8 11.2 13.2 8 14.5C4.8 13.2 2.5 10.8 2.5 7.5V3.5L8 1.5Z";
    KEY, "key", "M8.5 11C8.5 12.93 6.93 14.5 5 14.5C3.07 14.5 1.5 12.93 1.5 11C1.5 9.07 3.07 7.5 5 7.5C6.93 7.5 8.5 9.07 8.5 11ZM7.5 8.5L14.5 1.5M10.5 5.5L13 8M12.5 3.5L14.5 5.5";
    POWER, "power", "M11.5 4.26C12.72 5.26 13.5 6.79 13.5 8.5C13.5 11.54 11.04 14 8 14C4.96 14 2.5 11.54 2.5 8.5C2.5 6.79 3.28 5.26 4.5 4.26M8 1.5V7.5";
    KEYBOARD, "keyboard", "M1.5 3.5H14.5V12.5H1.5V3.5ZM4.5 6.5V6.51M7 6.5V6.51M9 6.5V6.51M11.5 6.5V6.51M5 9.5H11";
    BELL, "bell", "M2.5 11.5L4 9.5V6C4 3.79 5.79 2 8 2C10.21 2 12 3.79 12 6V9.5L13.5 11.5H2.5ZM6.5 14H9.5";
    /// Out through a door: kick someone.
    KICK, "kick", "M9.5 2.5H2.5V13.5H9.5M6.5 8H14.5M11.5 5L14.5 8L11.5 11";
    WARNING, "warning", "M8 2L14.5 13.5H1.5L8 2ZM8 6.5V9.5M8 11.5V11.51";
}

/// A solid triangle pointing right: play a video.
pub static PLAY: Icon =
    Icon { name: "t7-play", view: 16.0, body: r#"<path d="M5 3L13 8L5 13V3Z" fill="currentColor"/>"# };

#[cfg(test)]
mod tests {
    use rune::tooling::headless::HeadlessStepperConfig;
    use rune::{AppSpec, Cx, col, row};

    use super::*;

    const SIZE: (f32, f32) = (64.0, 48.0);

    struct Page;

    /// Icons whose lines cross, in a see-through ink and on a greyed-out button.
    fn faded(_: &Page, _: &mut Cx<Page>) -> El {
        let icons = [&SCREEN, &MIC_OFF, &HEADPHONES_OFF, &CLOSE];
        let ink = icons.map(|i| icon(i, 16.0, Color::WHITE.alpha(0.5)));
        let button = icons.map(|i| row().child(icon(i, 16.0, Color::WHITE)).opacity(0.5));
        let line = || row().w_full().grow(1.0).center();
        let both = col().w_full().h_full().fill(Color::BLACK);
        both.child(line().children(ink)).child(line().children(button))
    }

    #[test]
    fn a_faded_icon_is_no_brighter_where_its_lines_cross() {
        let config = HeadlessStepperConfig { size: Some(SIZE), scale: 2.0, ..Default::default() };
        let app = rune::App::new(AppSpec::new("Icon", SIZE, || Page, faded));
        let mut stepper = match app.headless_stepper(config) {
            Ok(stepper) => stepper,
            // CI's Linux machine has no GPU, not even a software one.
            Err(e) if cfg!(target_os = "linux") => return eprintln!("not checked: {e}"),
            Err(e) => panic!("no headless GPU: {e}"),
        };
        stepper.step_frames(3).expect("frames");
        let frame = stepper.read_rgba_buffer().expect("the frame");
        let (pixels, _) = frame.bytes.as_chunks::<4>();
        for (half, what) in pixels.chunks(pixels.len() / 2).zip(["see-through ink", "a greyed-out button"]) {
            let brightest = half.iter().map(|pixel| pixel[0]).max().expect("pixels");
            assert!((120..=136).contains(&brightest), "{what}: half of white is about 128, not {brightest}");
        }
    }
}
