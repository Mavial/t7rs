use super::App;
use crate::audio::PttKey;
use crate::bindings::{Action, Binding, Chord, Scope};
use crate::keys::{Input, Key, Mods};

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

#[derive(Default)]
struct Context {
    form: Option<Action>,
    dismiss: bool,
    composer: bool,
    send_button: bool,
    code: bool,
    /// A post's text or name is being edited in the chat: the keys that
    /// send a message save it, and the dismiss key cancels it.
    editing: bool,
}

impl Context {
    fn accepts(&self, action: Action) -> bool {
        if self.send_button && matches!(action, Action::SendChat | Action::SendCode) {
            return self.code == (action == Action::SendCode);
        }
        match action.scope() {
            Scope::Main => true,
            Scope::Dialog => self.dismiss,
            Scope::FirstRun | Scope::Form(_) => self.form == Some(action),
            Scope::Composer => self.composer,
            Scope::Chat => self.composer && !self.code,
            Scope::Code => self.composer && self.code,
            Scope::Viewer | Scope::Hold | Scope::Capture => false,
        }
    }
}

pub(super) const COMPOSER: &str = "chat-composer";
pub(super) const SEND_BUTTON: &str = "chat-send";
/// The text of a post being edited, and a file's name.
pub(super) const EDITOR: &str = "post-editor";
pub(super) const EDITOR_NAME: &str = "post-editor-name";

impl App {
    pub(crate) fn capturing_binding(&self) -> bool {
        self.settings_dialog.as_ref().is_some_and(|dlg| dlg.capture.is_some())
    }

    pub(crate) fn clipboard_shortcuts(&self) -> bool {
        !self.capturing_binding() && self.captured_keys.is_empty()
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
            self.local_ptt = ptt::Held::Up;
            self.voice.shared.set_settings(&self.settings.audio);
            self.voice.shared.finish_binding_capture();
        }
    }
}
