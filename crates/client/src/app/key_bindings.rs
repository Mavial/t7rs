//! Recording shortcuts, and the settings page that lists them.

use rune::{Cursor, El, PointerButton, Transition, col, el, row, text};
use rune_kit::Menu;

use super::App;
use super::root::Ui;
use super::voice::SettingsDialog;
use super::widgets::{self, hint, section};
use crate::audio::PttKey;
use crate::bindings::{Action, BackgroundShortcuts, Binding, Chord};
use crate::hotkey::State;
use crate::icons::Icon;
use crate::keys::{Input, Key, Mods, MouseButton};
use crate::theme::{self, RADIUS, kit, space};

use crate::ptt;

pub(super) struct Capture {
    action: Action,
    pending: Option<(Binding, Option<Key>)>,
    error: Option<String>,
    modifiers: Mods,
}

/// The physical key an event presses or releases, and whether it is down.
pub(super) fn key_identity(input: Input) -> Option<(Key, bool)> {
    let Input::Key { physical, pressed, .. } = input else { return None };
    Some((physical, pressed))
}

impl Capture {
    /// Starts recording `action`, with `modifiers` held as it starts.
    fn new(action: Action, modifiers: Mods) -> Self {
        Self { action, pending: None, error: None, modifiers }
    }

    fn event(&mut self, event: Input) -> Option<Binding> {
        if event == Input::Unfocused {
            self.pending = None;
            self.modifiers = Mods::NONE;
            return None;
        }
        let previous_modifiers = self.modifiers;
        if let Input::ModifiersChanged(modifiers) = event {
            self.modifiers = modifiers;
        }
        let identity = key_identity(event);
        if let Some((binding, physical_key)) = self.pending {
            let released = match (physical_key, binding) {
                (Some(key), _) => identity == Some((key, false)),
                (None, Binding::Hold(key)) => ptt::transition(key.vk, event) == Some(false),
                (None, Binding::Chord(_)) => false,
            };
            if released {
                self.pending = None;
                return Some(binding);
            }
            return None;
        }

        let binding = if self.action == Action::HoldToTalk {
            Binding::Hold(PttKey { vk: ptt::capture(event, previous_modifiers)? })
        } else {
            let (chord, false) = Chord::from_press(event)? else { return None };
            Binding::Chord(chord)
        };
        self.pending = Some((binding, identity.map(|(key, _)| key)));
        self.error = None;
        None
    }
}

impl App {
    pub(crate) fn capturing_binding(&self) -> bool {
        self.settings_dialog.as_ref().is_some_and(|dlg| dlg.capture.is_some())
    }

    /// Feeds one key event to the binding being recorded. The shell sends every
    /// event here while [`App::capturing_binding`] holds, so none reach a field.
    pub(super) fn capture_input(&mut self, input: Input) {
        let dialog = self.settings_dialog.as_mut().expect("capturing in settings");
        let cancel = self.settings.bindings.chord(Action::CancelCapture);
        if input == Input::Unfocused {
            self.captured_keys.clear();
        }
        if let Some((key, down)) = key_identity(input) {
            if down {
                self.captured_keys.insert(key);
            } else {
                self.captured_keys.remove(&key);
            }
        }
        if Chord::from_press(input).is_some_and(|(chord, repeat)| !repeat && Some(chord) == cancel) {
            dialog.capture = None;
        } else if let Some(capture) = &mut dialog.capture
            && let Some(binding) = capture.event(input)
        {
            match self.settings.bindings.set(capture.action, &mut self.settings.audio.ptt_key, Some(binding)) {
                Ok(()) => dialog.capture = None,
                Err(error) => capture.error = Some(error),
            }
        }
        if !self.capturing_binding() {
            self.finish_recording();
        }
    }

    /// Starts recording a new shortcut for `action`.
    fn record_binding(&mut self, action: Action, held: rune::Mods) {
        let Some(dialog) = &mut self.settings_dialog else { return };
        dialog.binding_error = None;
        dialog.capture = Some(Capture::new(action, crate::shell::input::mods(held)));
        self.close_menu();
        // The audio thread stops treating the hold-to-talk key as held while it is recorded.
        self.voice.shared.start_binding_capture();
    }

    /// Ends a recording without saving anything.
    pub(super) fn stop_recording(&mut self) {
        let Some(dialog) = &mut self.settings_dialog else { return };
        if dialog.capture.take().is_some() {
            self.finish_recording();
        }
    }

    fn finish_recording(&mut self) {
        self.local_ptt = ptt::Held::Up;
        self.voice.shared.set_settings(&self.settings.audio);
        self.voice.shared.finish_binding_capture();
    }

    /// A middle or side mouse button pressed in the window. While the
    /// hold-to-talk key is being recorded it becomes the key: Rune reports
    /// these presses but not their releases, so the press counts as pressed
    /// and released. The hold-to-talk button itself is taken too, so holding
    /// the middle one to talk doesn't scroll. True when it was taken.
    pub(super) fn mouse_button(&mut self, button: PointerButton) -> bool {
        let button = match button {
            PointerButton::Middle => MouseButton::Middle,
            PointerButton::Back => MouseButton::Extra1,
            PointerButton::Forward => MouseButton::Extra2,
            _ => return false,
        };
        if !self.capturing_binding() {
            let pressed = Input::Mouse { button, pressed: true };
            return self.settings.audio.ptt_key.is_some_and(|key| ptt::transition(key.vk, pressed).is_some());
        }
        if !cfg!(any(windows, target_os = "macos")) {
            // Windows and macOS say when the button comes up; Linux doesn't tell T7.
            if let Some(capture) = self.settings_dialog.as_mut().and_then(|dialog| dialog.capture.as_mut()) {
                capture.error = Some("A mouse button can't be held to talk on Linux yet.".into());
            }
            return true;
        }
        for pressed in [true, false] {
            if self.capturing_binding() {
                self.capture_input(Input::Mouse { button, pressed });
            }
        }
        true
    }

    /// Clear shortcut, or Restore default: `change` gets the bindings and
    /// the hold-to-talk key, and says why it refused if it did.
    fn change_binding(
        &mut self,
        action: Action,
        change: impl FnOnce(&mut crate::bindings::Bindings, &mut Option<PttKey>) -> Result<(), String>,
    ) {
        self.close_menu();
        let Some(dialog) = &mut self.settings_dialog else { return };
        let result = change(&mut self.settings.bindings, &mut self.settings.audio.ptt_key);
        dialog.binding_error = result.err().map(|error| (action, error));
        self.voice.shared.set_settings(&self.settings.audio);
    }
}

/// The voice shortcuts lead the page; the rest follow in their groups.
const VOICE: [Action; 3] = [Action::ToggleMic, Action::ToggleSound, Action::HoldToTalk];
/// The shortcut button's least width, so a short key and a long one line up.
const KEY_W: f32 = 122.0;

/// An action's name in element keys: `binding-toggle-away`.
pub(super) fn slug(action: Action) -> String {
    let mut slug = String::new();
    for c in format!("{action:?}").chars() {
        if c.is_uppercase() && !slug.is_empty() {
            slug.push('-');
        }
        slug.push(c.to_ascii_lowercase());
    }
    slug
}

/// Every shortcut by group. Pressing one records a new one: the row says
/// what to do next, and the button turns into Cancel.
pub(super) fn bindings_page(app: &App, dialog: &SettingsDialog, ui: &mut Ui) -> El {
    let other = Action::ALL.iter().copied().filter(|action| !VOICE.contains(action));
    let mut page = col().w_full();
    let mut group = "";
    for action in VOICE.into_iter().chain(other) {
        let next = if VOICE.contains(&action) { "Voice" } else { action.group() };
        if next != group {
            let first = group.is_empty();
            group = next;
            page = page.child(section(group).mt(if first { 0.0 } else { space::LG }).mb(space::XS));
        }
        page = page.child(binding_row(app, dialog, action, ui));
    }
    page
}

fn binding_row(app: &App, dialog: &SettingsDialog, action: Action, ui: &mut Ui) -> El {
    let c = &kit().c;
    let s = &app.settings;
    let slug = slug(action);
    let binding = s.bindings.get(action, s.audio.ptt_key);
    let recording = dialog.capture.as_ref().filter(|capture| capture.action == action);
    let idle = dialog.capture.is_none();

    let key = match recording {
        Some(_) => widgets::secondary("Cancel")
            .help(s.bindings.hint(Action::CancelCapture, "Cancel recording"))
            .skin_with(|mut skin| {
                (skin.ring, skin.ink) = (Some((1.0, kit().c.text_accent)), kit().c.text_accent);
                skin
            })
            .on_press(|app: &mut App| app.stop_recording()),
        None => widgets::secondary(&binding.map_or_else(|| "Unbound".into(), Binding::label))
            .disabled(!idle)
            .on_press(move |app: &mut App, tx: &mut rune::Tx| app.record_binding(action, tx.mods())),
    };
    // A new shortcut rolls into place where the old one was.
    let key = key.rolling(format!("binding-{slug}-label")).build(kit()).key(format!("binding-{slug}")).min_w(KEY_W);

    let menu_key = format!("menu-binding-{slug}");
    let open = idle && app.menu(&menu_key).is_some();
    let toggle_key = menu_key.clone();
    let options = Menu::new(menu_key.clone())
        .label("Shortcut options")
        .trigger(widgets::icon_button(Icon::Dots, "Shortcut options").disabled(!idle).build(kit()))
        .open(open)
        .placement(rune_kit::Placement::BottomEnd)
        .on_toggle(move |app: &mut App| match app.menu(&toggle_key) {
            Some(_) => app.close_menu(),
            None => app.open_menu(toggle_key.clone(), None),
        })
        .on_close(|app: &mut App| app.close_menu())
        .item(
            widgets::menu_item("Clear shortcut", Icon::Cross, false)
                .key(format!("{menu_key}-clear"))
                .aria_disabled(binding.is_none())
                .on_select(move |app: &mut App| {
                    app.change_binding(action, |bindings, hold| bindings.set(action, hold, None));
                }),
        )
        .item(
            widgets::menu_item("Restore default", Icon::Update, false)
                .key(format!("{menu_key}-reset"))
                .aria_disabled(s.bindings.is_default(action, s.audio.ptt_key))
                .on_select(move |app: &mut App| {
                    app.change_binding(action, |bindings, hold| bindings.reset(action, hold));
                }),
        )
        .build(kit(), ui.layer);

    let mut controls = row().gap(space::SM).items_center();
    if cfg!(windows) && BackgroundShortcuts::ACTIONS.contains(&action) {
        controls = controls.child(background_toggle(app, action, idle));
    }
    controls = controls.child(key).child(options);

    let line = row()
        .w_full()
        .min_h(theme::CONTROL_H + space::XS)
        .gap(space::MD)
        .items_center()
        .child(text(action.label()).font(theme::text().body).color(c.text_base).grow(1.0).min_w(0.0))
        .child(controls);

    // What to do now, or why the last change was refused.
    let note = match recording {
        Some(capture) => Some(match (&capture.error, capture.pending) {
            (Some(error), _) => (format!("error-{error}"), error.clone(), theme::red()),
            (None, Some((binding, _))) => {
                ("release".into(), format!("Release {} to assign it.", binding.label()), c.text_muted)
            }
            (None, None) if action == Action::HoldToTalk => {
                ("press".into(), "Press a key or a middle or side mouse button.".into(), c.text_muted)
            }
            (None, None) => ("press".into(), "Press the shortcut you want to use.".into(), c.text_muted),
        }),
        None => dialog
            .binding_error
            .as_ref()
            .filter(|(row, _)| *row == action)
            .map(|(_, error)| (format!("error-{error}"), error.clone(), theme::red())),
    };
    let failed = match app.hotkeys.state(action) {
        State::Failed(why) if cfg!(windows) && idle && s.background.get(action) => {
            Some(format!("Can't use in the background because {why}."))
        }
        _ => None,
    };
    let mut block = col().w_full().key(format!("binding-row-{slug}")).child(line);
    if let Some((which, note, color)) = note {
        let note = hint(note).color(color).w_full();
        // Each step of a recording eases in under the row.
        let note = note
            .key(format!("binding-{slug}-note-{which}"))
            .transition(Transition::offset(0.0, -4.0).combined(Transition::opacity()));
        block = block.child(note.pb(space::XS));
    }
    if let Some(failed) = failed {
        block = block.child(hint(failed).color(theme::red()).w_full().pb(space::XS));
    }
    block.px(space::SM).mx(-space::SM).radius(RADIUS).fill(if recording.is_some() {
        theme::accent_wash()
    } else {
        c.layer_03.alpha(0.0)
    })
}

/// Whether a voice shortcut also works while another app has focus
/// (Windows only): the globe lights up when it does, red when it can't.
fn background_toggle(app: &App, action: Action, idle: bool) -> El {
    let c = &kit().c;
    let on = app.settings.background.get(action);
    let failed = matches!(app.hotkeys.state(action), State::Failed(_));
    let (fill, ink) = match (on, failed) {
        (true, true) => (theme::red().alpha(0.14), theme::red()),
        (true, false) => (theme::accent_wash(), c.text_accent),
        (false, _) => (c.layer_03.alpha(0.0), c.text_muted),
    };
    let tip = if on { "Use this shortcut only in T7" } else { "Use this shortcut when T7 is in the background" };
    let mut toggle = el()
        .key(format!("binding-{}-background", slug(action)))
        .w(28.0)
        .h(28.0)
        .radius(RADIUS)
        .fill(fill)
        .center()
        .role("switch")
        .label("Works in background")
        .checked(on)
        .help(tip)
        .child(widgets::icon(Icon::Globe, 18.0, ink));
    if idle {
        toggle = toggle.focusable(true).cursor(Cursor::Pointer).hover(c.layer_02).on_press(move |app: &mut App| {
            let on = app.settings.background.get(action);
            app.settings.background.set(action, !on);
        });
    } else {
        toggle = toggle.opacity(0.45);
    }
    toggle
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};
    use std::rc::Rc;

    use rune::{Key as K, KeyEvent, Mods as M, PhysicalInput, PhysicalKeyCode as Code, PointerButton};

    use super::super::App;
    use super::super::harness::{
        DT, Rt, SMALL, bind, center, click, connected, open, press, rect, runtime, settle, shows, visible_strings,
    };
    use crate::audio::PttKey;
    use crate::bindings::{Action, Binding, Bindings, Chord, Hotkey};
    use crate::hotkey::{Backend, Hotkeys, State};
    use crate::keys::{Key, Mods};

    const ALT: Mods = Mods { alt: true, ..Mods::NONE };

    /// A key of a US keyboard: where it is, what it types alone and with
    /// Shift or its name, what T7 calls it in a shortcut and as the key held
    /// to talk, and Windows' code for it, which settings files keep.
    type Cap = (Code, K, K, String, String, u16);

    /// The whole keyboard, but for the keys that only modify others.
    fn keyboard() -> Vec<Cap> {
        const DIGITS: [(Code, char); 10] = [
            (Code::Digit0, ')'),
            (Code::Digit1, '!'),
            (Code::Digit2, '@'),
            (Code::Digit3, '#'),
            (Code::Digit4, '$'),
            (Code::Digit5, '%'),
            (Code::Digit6, '^'),
            (Code::Digit7, '&'),
            (Code::Digit8, '*'),
            (Code::Digit9, '('),
        ];
        const LETTERS: [Code; 26] = [
            Code::KeyA,
            Code::KeyB,
            Code::KeyC,
            Code::KeyD,
            Code::KeyE,
            Code::KeyF,
            Code::KeyG,
            Code::KeyH,
            Code::KeyI,
            Code::KeyJ,
            Code::KeyK,
            Code::KeyL,
            Code::KeyM,
            Code::KeyN,
            Code::KeyO,
            Code::KeyP,
            Code::KeyQ,
            Code::KeyR,
            Code::KeyS,
            Code::KeyT,
            Code::KeyU,
            Code::KeyV,
            Code::KeyW,
            Code::KeyX,
            Code::KeyY,
            Code::KeyZ,
        ];
        const SIGNS: [(Code, char, char, &str, u16); 11] = [
            (Code::Backquote, '`', '~', "Backtick", 0xC0),
            (Code::Minus, '-', '_', "Minus", 0xBD),
            (Code::Equal, '=', '+', "Equals", 0xBB),
            (Code::BracketLeft, '[', '{', "OpenBracket", 0xDB),
            (Code::BracketRight, ']', '}', "CloseBracket", 0xDD),
            (Code::Backslash, '\\', '|', "Backslash", 0xDC),
            (Code::Semicolon, ';', ':', "Semicolon", 0xBA),
            (Code::Quote, '\'', '"', "Quote", 0xDE),
            (Code::Comma, ',', '<', "Comma", 0xBC),
            (Code::Period, '.', '>', "Period", 0xBE),
            (Code::Slash, '/', '?', "Slash", 0xBF),
        ];
        const FUNCTIONS: [Code; 12] = [
            Code::F1,
            Code::F2,
            Code::F3,
            Code::F4,
            Code::F5,
            Code::F6,
            Code::F7,
            Code::F8,
            Code::F9,
            Code::F10,
            Code::F11,
            Code::F12,
        ];
        let named = [
            (Code::Backspace, K::Backspace, "Backspace", "Backspace", 0x08),
            (Code::Tab, K::Tab, "Tab", "Tab", 0x09),
            (Code::Enter, K::Enter, "Enter", "Enter", 0x0D),
            (Code::Escape, K::Escape, "Escape", "Esc", 0x1B),
            (Code::Space, K::Text(" ".into()), "Space", "Space", 0x20),
            (Code::PageUp, K::PageUp, "PageUp", "Page Up", 0x21),
            (Code::PageDown, K::PageDown, "PageDown", "Page Down", 0x22),
            (Code::End, K::End, "End", "End", 0x23),
            (Code::Home, K::Home, "Home", "Home", 0x24),
            (Code::ArrowLeft, K::Left, "Left", "Left", 0x25),
            (Code::ArrowUp, K::Up, "Up", "Up", 0x26),
            (Code::ArrowRight, K::Right, "Right", "Right", 0x27),
            (Code::ArrowDown, K::Down, "Down", "Down", 0x28),
            (Code::Insert, K::Insert, "Insert", "Insert", 0x2D),
            (Code::Delete, K::Delete, "Delete", "Delete", 0x2E),
        ];
        let text = |c: char| K::Text(c.to_string());
        let mut keys: Vec<Cap> = Vec::new();
        for (n, (code, shifted)) in DIGITS.into_iter().enumerate() {
            let digit = char::from(b'0' + n as u8);
            keys.push((code, text(digit), text(shifted), digit.into(), digit.into(), digit as u16));
        }
        for (n, code) in LETTERS.into_iter().enumerate() {
            let letter = char::from(b'A' + n as u8);
            let typed = text(letter.to_ascii_lowercase());
            keys.push((code, typed, text(letter), letter.into(), letter.into(), letter as u16));
        }
        for (code, alone, shifted, name, vk) in SIGNS {
            keys.push((code, text(alone), text(shifted), name.into(), alone.into(), vk));
        }
        for (n, code) in (1..).zip(FUNCTIONS) {
            let name = format!("F{n}");
            keys.push((code, K::Function(n), K::Function(n), name.clone(), name, 0x6F + u16::from(n)));
        }
        for (code, key, name, label, vk) in named {
            keys.push((code, key.clone(), key, name.into(), label.into(), vk));
        }
        keys
    }

    /// Presses or releases a key the way the window hears of it: the place on
    /// the keyboard, what it means with `mods` held, and what it types without.
    fn key(rt: &mut Rt, (code, alone, shifted, ..): &Cap, mods: M, pressed: bool, repeat: bool) {
        let key = if mods.shift { shifted.clone() } else { alone.clone() };
        let base = if let K::Text(text) = alone { text.chars().next() } else { None };
        let consumed_mods = M::NONE;
        let event = PhysicalInput::Key { key: *code, mods, pressed, repeat, text: None, consumed_mods };
        rt.physical_then(event, Some(KeyEvent { key, mods }), base, None);
    }

    /// Every key of the keyboard, recorded as a shortcut and as the key held
    /// to talk: T7 shows its name, the shortcut works, and the microphone is
    /// open for just as long as the key is down, whatever is typed meanwhile
    /// and even when Shift changes what the key types before it is let go.
    #[test]
    fn every_key_can_be_a_shortcut_and_open_the_microphone() {
        // Any page of Settings will do; this one is quick to draw.
        let mut rt = open("43-settings-about-updates-small");
        let shortcut = M { cmd: true, alt: true, shift: true, ..M::NONE };
        let shift = M { shift: true, ..M::NONE };
        let keyboard = keyboard();
        for (n, cap) in keyboard.iter().enumerate() {
            let (code, .., name, label, vk) = cap;
            let away = rt.state.settings.status.away;
            rt.state.record_binding(Action::ToggleAway, M::NONE);
            for _recorded_then_used in 0..2 {
                key(&mut rt, cap, shortcut, true, false);
                key(&mut rt, cap, shortcut, false, false);
            }
            rt.frame(DT);
            let chord = rt.state.settings.bindings.chord(Action::ToggleAway).expect("just recorded");
            assert_eq!(chord.mods, Mods { command: true, alt: true, shift: true, control: false }, "{code:?}");
            let shown = chord.label();
            assert_eq!(shown.rsplit('+').next(), Some(name.as_str()), "{code:?} shows as {shown}");
            assert_ne!(rt.state.settings.status.away, away, "{shown} toggles away");
            rt.state.settings.bindings.reset(Action::ToggleAway, &mut None).unwrap();

            // Escape stops a recording; every other key can open the microphone.
            if *code == Code::Escape {
                continue;
            }
            // With nothing else bound, any key is free.
            for &action in Action::ALL {
                rt.state.settings.bindings.set(action, &mut None, None).unwrap();
            }
            let open = |rt: &Rt| rt.state.local_ptt.is_down();
            rt.state.record_binding(Action::HoldToTalk, M::NONE);
            key(&mut rt, cap, M::NONE, true, false);
            key(&mut rt, cap, M::NONE, false, false);
            // Now that it is recorded, it is held while another key is typed.
            let other = &keyboard[(n + 1) % keyboard.len()];
            key(&mut rt, cap, M::NONE, true, false);
            key(&mut rt, cap, M::NONE, true, true);
            key(&mut rt, other, M::NONE, true, false);
            key(&mut rt, other, M::NONE, false, false);
            rt.frame(DT);
            let hold = rt.state.settings.audio.ptt_key;
            assert_eq!(hold, Some(PttKey { vk: *vk }), "{code:?}");
            assert_eq!(Binding::Hold(hold.unwrap()).label(), *label, "{code:?}");
            assert!(open(&rt), "{label} is held");
            key(&mut rt, cap, shift, false, false);
            rt.frame(DT);
            assert!(!open(&rt), "{label} was let go with Shift down");
            rt.state.settings.audio.ptt_key = None;
            rt.state.settings.bindings = Bindings::default();
        }
    }

    fn away_label(rt: &Rt) -> String {
        rt.state.settings.bindings.get(Action::ToggleAway, None).expect("Toggle away is bound").label()
    }

    #[test]
    fn capture_consumes_shortcuts_and_saves_the_new_key() {
        let mut rt = open("47-key-bindings-small");
        let label = away_label(&rt);
        click(&mut rt, "binding-toggle-away");
        assert!(rt.state.capturing_binding());

        let command_shift = M { cmd: true, shift: true, ..M::NONE };
        press(&mut rt, K::Text("m".into()), command_shift);
        assert!(!rt.state.settings.status.muted);
        assert!(rt.state.capturing_binding(), "an overlapping binding is rejected");
        press(&mut rt, K::Text("c".into()), M { cmd: true, ..M::NONE });
        assert!(rt.state.capturing_binding(), "the platform copy chord cannot be assigned here");
        press(&mut rt, K::Escape, M::NONE);
        assert!(!rt.state.capturing_binding());
        assert!(rt.state.settings_dialog.is_some(), "cancelling recording also closed Settings");
        assert_eq!(away_label(&rt), label);

        click(&mut rt, "binding-toggle-away");
        assert!(rt.state.capturing_binding());
        // Ctrl alone is held first; it is a modifier, not the shortcut.
        let ctrl = M { ctrl: true, cmd: true, ..M::NONE };
        rt.physical_input(PhysicalInput::Modifiers(ctrl));
        rt.frame(DT);
        press(&mut rt, K::Function(6), ctrl);
        rt.physical_input(PhysicalInput::Modifiers(M::NONE));
        rt.frame(DT);
        assert!(!rt.state.capturing_binding());
        assert!(!rt.state.settings.status.away);
        assert_ne!(away_label(&rt), label);

        press(&mut rt, K::Text("a".into()), command_shift);
        assert!(!rt.state.settings.status.away, "the old shortcut no longer works");
        press(&mut rt, K::Function(6), M::NONE);
        assert!(!rt.state.settings.status.away);
        press(&mut rt, K::Function(6), ctrl);
        assert!(rt.state.settings.status.away, "the new shortcut works");
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn hold_to_talk_records_the_middle_and_side_mouse_buttons() {
        let mut rt = open("47-key-bindings-small");
        assert_eq!(rt.state.settings.audio.ptt_key, None);
        for (button, vk, name) in [
            (PointerButton::Middle, 0x04, "Middle mouse"),
            (PointerButton::Back, 0x05, "Mouse 4"),
            (PointerButton::Forward, 0x06, "Mouse 5"),
        ] {
            click(&mut rt, "binding-hold-to-talk");
            assert!(rt.state.capturing_binding());
            let (x, y) = center(&rt, "settings-content");
            rt.button_down(x, y, button);
            rt.frame(DT);
            rt.button_up(x, y, button);
            rt.frame(DT);
            assert!(!rt.state.capturing_binding());
            assert_eq!(rt.state.settings.audio.ptt_key, Some(PttKey { vk }));
            rt.settle_all();
            rt.frame(DT);
            assert!(visible_strings(&rt).contains(name), "the row shows {name}, the button it recorded");
        }
    }

    #[test]
    #[cfg(not(any(windows, target_os = "macos")))]
    fn hold_to_talk_says_a_mouse_button_cannot_be_held_on_linux() {
        let mut rt = open("47-key-bindings-small");
        click(&mut rt, "binding-hold-to-talk");
        let (x, y) = center(&rt, "settings-content");
        rt.button_down(x, y, PointerButton::Back);
        rt.frame(DT);
        rt.button_up(x, y, PointerButton::Back);
        rt.frame(DT);
        assert!(rt.state.capturing_binding(), "recording goes on for a key");
        assert_eq!(rt.state.settings.audio.ptt_key, None);
        assert!(visible_strings(&rt).contains("A mouse button can't be held to talk on Linux yet."));
    }

    /// Where each message sits, to see whether the chat moved.
    fn layout(rt: &Rt) -> Vec<[f32; 4]> {
        let messages = 1..=5;
        messages.map(|id| rect(rt, &super::super::widgets::key::message(id))).collect()
    }

    #[test]
    fn holding_the_middle_button_to_talk_leaves_the_chat_still() {
        let mut app = connected();
        app.settings.audio.ptt_key = Some(PttKey { vk: 0x04 });
        let mut rt = runtime(app, SMALL);
        // A middle press autoscrolls on Windows and Linux.
        rt.core_mut().set_autoscroll_enabled(true);
        settle(&mut rt);
        let before = layout(&rt);
        let (x, y) = center(&rt, "chat-scroll");
        rt.button_down(x, y, PointerButton::Middle);
        for step in 1..=30 {
            rt.pointer_move(x, y - 4.0 * step as f32);
            rt.frame(DT);
        }
        rt.button_up(x, y - 120.0, PointerButton::Middle);
        rt.frame(DT);
        assert!(layout(&rt) == before, "holding the button to talk scrolled the chat");
    }

    #[test]
    fn a_button_names_the_shortcut_it_has_now() {
        let mut rt = runtime(connected(), SMALL);
        let chord = Chord { mods: ALT, key: Key::F6 };
        for (binding, name) in [
            (Some(Binding::Chord(chord)), format!("Mute microphone ({})", chord.label())),
            (None, "Mute microphone".to_owned()),
        ] {
            rt.update(move |app: &mut App, _| {
                app.settings.bindings.set(Action::ToggleMic, &mut None, binding).unwrap();
            });
            settle(&mut rt);
            assert!(shows(&rt, &name), "{name}");
        }
    }

    /// The system's side of background shortcuts: what T7 holds there, and
    /// presses on their way to it.
    #[derive(Clone, Default)]
    struct System(Rc<RefCell<Shared>>);

    #[derive(Default)]
    struct Shared {
        held: BTreeMap<i32, Hotkey>,
        presses: VecDeque<i32>,
    }

    impl Backend for System {
        fn register(&mut self, id: i32, hotkey: Hotkey) -> Result<(), String> {
            self.0.borrow_mut().held.insert(id, hotkey);
            Ok(())
        }

        fn unregister(&mut self, id: i32) {
            self.0.borrow_mut().held.remove(&id);
        }

        fn next_press(&mut self) -> Option<i32> {
            self.0.borrow_mut().presses.pop_front()
        }
    }

    /// While another app has the keyboard, T7 hears only of the shortcuts
    /// that are on, each does what it does in T7, and one that is off, being
    /// recorded, or in use inside T7 is left to the other app.
    #[test]
    fn background_shortcuts_follow_the_settings() {
        let system = System::default();
        let mut rt = open("47-key-bindings-small");
        rt.state.hotkeys = Hotkeys::with_backend(Box::new(system.clone()));
        let held = || system.0.borrow().held.clone();
        let hotkey = |rt: &Rt, action| rt.state.settings.bindings.chord(action).unwrap().hotkey().unwrap();
        // Presses `hotkey` in the other app; then what T7 mutes.
        let press = |rt: &mut Rt, hotkey: Hotkey| {
            let id = held().into_iter().find(|(_, registered)| *registered == hotkey).map(|(id, _)| id);
            system.0.borrow_mut().presses.extend(id);
            rt.frame(DT);
            let status = rt.state.settings.status;
            (status.muted, status.deafened)
        };
        rt.frame(DT);
        assert_eq!(held().len(), 0, "off until turned on");

        let (mic, sound) = (hotkey(&rt, Action::ToggleMic), hotkey(&rt, Action::ToggleSound));
        rt.state.settings.background.set(Action::ToggleMic, true);
        rt.frame(DT);
        assert_eq!(press(&mut rt, sound), (false, false), "not turned on");
        assert_eq!(press(&mut rt, mic), (true, false));
        rt.state.settings.background.set(Action::ToggleSound, true);
        rt.frame(DT);
        assert_eq!(press(&mut rt, sound), (true, true));
        assert_eq!(press(&mut rt, mic), (false, true));
        assert_eq!(press(&mut rt, sound), (false, false));

        // A press that was on its way when its shortcut changed.
        let old = *held().iter().find(|(_, registered)| **registered == mic).unwrap().0;
        bind(&mut rt.state, Action::ToggleMic, Key::F6, ALT);
        system.0.borrow_mut().presses.push_back(old);
        rt.frame(DT);
        assert!(!rt.state.settings.status.muted, "the old shortcut no longer works");
        assert_eq!(press(&mut rt, mic), (false, false));
        let new = hotkey(&rt, Action::ToggleMic);
        assert_eq!(press(&mut rt, new), (true, false));

        rt.state.record_binding(Action::ToggleAway, M::NONE);
        rt.frame(DT);
        assert_eq!(held().len(), 0, "while a shortcut is recorded");
        rt.state.stop_recording();

        bind(&mut rt.state, Action::ToggleMic, Key::F11, Mods::NONE);
        rt.frame(DT);
        assert_eq!(held().into_values().collect::<Vec<_>>(), [sound], "F11 also opens full screen");
        let State::Failed(why) = rt.state.hotkeys.state(Action::ToggleMic) else { panic!("it can't be used") };
        assert!(why.contains(Action::ToggleFullscreen.label()), "{why}");

        rt.state.settings.background.set(Action::ToggleSound, false);
        rt.frame(DT);
        assert_eq!(held().len(), 0, "turned off again");
    }
}
