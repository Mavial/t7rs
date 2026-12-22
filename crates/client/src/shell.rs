//! The window: T7's app on Rune. Rune owns the event loop. T7's [`App`] is
//! the app state: its pumps run in [`poll`] whenever something wakes the UI,
//! `app::view` builds the window from it, and every key passes through
//! T7's own bindings first.

pub(crate) mod input;

use std::cell::RefCell;

use rune::{AppSpec, Chrome, ColorScheme, KeyEvent, Mods, Tx, Waker, WindowHandle};

use crate::app::{self, App};
use crate::keys::Input;
use crate::theme;

pub const SIZE: (f32, f32) = (1100.0, 720.0);
pub const MIN_SIZE: (f32, f32) = (760.0, 480.0);

/// What the shell remembers between hooks, which are plain functions.
#[derive(Default)]
struct Shell {
    window: Option<WindowHandle>,
    focused: bool,
}

thread_local! {
    static SHELL: RefCell<Shell> = RefCell::new(Shell::default());
}

/// How a Mac draws the window; other systems keep their own frame. The three
/// window buttons sit in the sidebar's header, level with its text, which is
/// [`theme::FRAME`] down. Only what
/// `widgets::moves_window` marks moves the window, so a drag that starts on a
/// tab beside them doesn't.
pub(crate) const CHROME: Chrome = Chrome {
    full_size_content: true,
    traffic_lights: Some((theme::space::XL, theme::FRAME + (theme::HEADER_H - Chrome::TRAFFIC_LIGHT) / 2.0)),
    drag_regions: true,
};

/// T7's window, ready to run or to drive headless.
pub fn app(state: App) -> rune::App<App> {
    rune::App::new(spec())
        .chrome(CHROME)
        .with_state(state)
        .on_key_capture(key_down)
        .on_key_up_capture(key_up)
        .on_modifiers(modifiers)
        .on_focus(focus)
        .on_window(|window: &WindowHandle| SHELL.with_borrow_mut(|shell| shell.window = Some(window.clone())))
        .on_quit(|app: &mut App, _: &mut Tx| {
            app.save_settings();
            app.on_exit();
        })
}

/// Runs the window until it closes.
pub fn run(state: App) {
    if !cfg!(target_os = "macos")
        && let Err(e) = rune::set_app_icon(crate::brand::png(256))
    {
        tracing::warn!("window icon: {e}");
    }
    let app = app(state);
    app.handle().set_color_scheme(ColorScheme::Dark);
    app.run();
}

fn spec() -> AppSpec<App> {
    let mut spec = AppSpec::without_init("T7", SIZE, app::view);
    spec.min_size = Some(MIN_SIZE);
    spec.setup = Some(|app: &mut App, waker: Waker| app.set_waker(waker));
    spec.poll = Some(poll);
    spec
}

/// Runs on every wake and after every handler: the app's pumps, then what
/// the window shows of the app (title, attention, timers), then saving.
fn poll(app: &mut App, _now: f64, tx: &mut Tx) -> bool {
    app.set_scale(tx.scale());
    let changed = app.pump() | app.sync_screens_window(tx);
    if changed {
        // What the server, the audio or a worker changed has no input behind
        // it, and Rune mounts such changes at once. Ask for the motion a
        // click would get, so people, messages and files arrive and leave.
        tx.animated();
    }
    if let Some(delay) = app.take_wake_in() {
        tx.wake_after(delay);
    }
    if let Some(title) = app.take_title_change() {
        tx.set_title(title);
    }
    if app.take_attention() {
        SHELL.with_borrow(|shell| {
            if !shell.focused
                && let Some(window) = &shell.window
            {
                window.request_attention(Some(rune::Attention::Informational));
            }
        });
    }
    app.save_settings();
    if app.take_quit() {
        tx.quit();
    }
    changed
}

fn key_down(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    input::key(event, true, tx).is_some_and(|input| app.key_input(input, tx))
}

fn key_up(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    input::key(event, false, tx).is_some_and(|input| app.key_input(input, tx))
}

fn modifiers(app: &mut App, mods: Mods, tx: &mut Tx) {
    app.key_input(Input::ModifiersChanged(input::mods(mods)), tx);
}

fn focus(app: &mut App, focused: bool, tx: &mut Tx) {
    SHELL.with_borrow_mut(|shell| shell.focused = focused);
    if !focused {
        app.key_input(Input::Unfocused, tx);
    }
}
