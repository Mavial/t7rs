use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::keys::{Input, Key, Mods, shortcut_label};
use crate::{audio::PttKey, ptt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Main,
    Dialog,
    Form(Action),
    FirstRun,
    Composer,
    Chat,
    Code,
    Viewer,
    Hold,
    Capture,
}

impl Scope {
    fn overlaps(self, other: Self) -> bool {
        if self == other {
            return true;
        }
        match (self, other) {
            (Capture, _) | (_, Capture) => false,
            (Hold, _) | (_, Hold) => true,
            (Viewer, _) | (_, Viewer) => false,
            (Main, _)
            | (_, Main)
            // The dismiss key also cancels an edited post.
            | (Dialog, Form(_) | Composer | Chat | Code)
            | (Form(_) | Composer | Chat | Code, Dialog)
            | (Composer, Chat | Code)
            | (Chat | Code, Composer) => true,
            _ => false,
        }
    }
}

macro_rules! actions {
    ($($action:ident, $label:literal, $scope:expr, $default:expr;)*) => {
        #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Action { $($action,)* }

        impl Action {
            pub const ALL: &[Self] = &[$(Self::$action,)*];

            pub fn label(self) -> &'static str {
                match self { $(Self::$action => $label,)* }
            }

            pub fn scope(self) -> Scope {
                match self { $(Self::$action => $scope,)* }
            }

            fn default_chord(self) -> Option<Chord> {
                match self { $(Self::$action => $default,)* }
            }
        }
    };
}

use Scope::{Capture, Chat, Code, Composer, Dialog, FirstRun, Form, Hold, Main, Viewer};

actions! {
    OpenConnect, "Open Connect", Main, Some(new_chord(Mods::COMMAND, Key::S));
    ToggleMic, "Toggle microphone mute", Main, Some(new_chord(Mods::COMMAND_SHIFT, Key::M));
    ToggleSound, "Toggle incoming voice", Main, Some(new_chord(Mods::COMMAND_SHIFT, Key::D));
    ToggleAway, "Toggle away", Main, Some(new_chord(Mods::COMMAND_SHIFT, Key::A));
    ToggleSidebar, "Show or hide the sidebar", Main, Some(new_chord(Mods::COMMAND_SHIFT, Key::B));
    OpenSettings, "Open Settings", Main, Some(new_chord(Mods::COMMAND, Key::Comma));
    HoldToTalk, "Hold to talk", Hold, None;
    SendChat, "Send message", Chat, ENTER;
    ChatNewline, "Insert line break", Chat, Some(new_chord(Mods::SHIFT, Key::Enter));
    ChatIndent, "Insert tab", Chat, None;
    SendCode, "Send message with an open code block", Code, Some(new_chord(Mods::COMMAND, Key::Enter));
    CodeNewline, "Insert line break in code", Code, ENTER;
    CodeIndent, "Indent code", Code, Some(new_chord(Mods::NONE, Key::Tab));
    CodeOutdent, "Outdent code", Code, Some(new_chord(Mods::SHIFT, Key::Tab));
    ChatPaste, "Paste formatted text or an image", Composer, Some(new_chord(Mods::COMMAND, Key::V));
    DismissDialog, "Dismiss dialog", Dialog, Some(new_chord(Mods::NONE, Key::Escape));
    FirstConnect, "Connect on the welcome screen", FirstRun, ENTER;
    Connect, "Submit Connect dialog", Form(Self::Connect), ENTER;
    CreateChannel, "Create channel", Form(Self::CreateChannel), ENTER;
    CreateSubchannel, "Create sub-channel", Form(Self::CreateSubchannel), ENTER;
    EditChannel, "Save channel changes", Form(Self::EditChannel), ENTER;
    JoinPassword, "Join a password-protected channel", Form(Self::JoinPassword), ENTER;
    ClaimOwnership, "Claim server ownership", Form(Self::ClaimOwnership), ENTER;
    SendPoke, "Send poke", Form(Self::SendPoke), ENTER;
    KickChannel, "Kick from channel", Form(Self::KickChannel), ENTER;
    KickServer, "Kick from server", Form(Self::KickServer), ENTER;
    Ban, "Ban from server", Form(Self::Ban), ENTER;
    CreateRole, "Create role", Form(Self::CreateRole), ENTER;
    RenameRole, "Save role name", Form(Self::RenameRole), ENTER;
    SaveEdit, "Save changes to a file", Form(Self::SaveEdit), ENTER;
    ToggleFullscreen, "Toggle fullscreen", Viewer, Some(new_chord(Mods::NONE, Key::F11));
    ExitFullscreen, "Exit fullscreen", Viewer, Some(new_chord(Mods::NONE, Key::Escape));
    CancelCapture, "Cancel shortcut recording", Capture, Some(new_chord(Mods::NONE, Key::Escape));
}

impl Action {
    pub fn group(self) -> &'static str {
        match self.scope() {
            Main => "T7 window",
            Hold => "Voice",
            Composer | Chat | Code => "Chat composer",
            Dialog | Form(_) | FirstRun => "Dialogs and forms",
            Viewer => "Screens window",
            Capture => "Shortcut recording",
        }
    }
}

const ENTER: Option<Chord> = Some(new_chord(Mods::NONE, Key::Enter));

const fn new_chord(mods: Mods, key: Key) -> Chord {
    Chord { mods, key }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chord {
    #[serde(flatten)]
    pub mods: Mods,
    #[serde(with = "key_name")]
    pub key: Key,
}

mod key_name {
    use crate::keys::Key;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    #[allow(clippy::trivially_copy_pass_by_ref)] // serde passes the field by reference.
    pub fn serialize<S: Serializer>(key: &Key, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(key.name())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Key, D::Error> {
        let name = String::deserialize(d)?;
        Key::from_name(&name).ok_or_else(|| D::Error::custom(format!("unknown key {name}")))
    }
}

impl Chord {
    pub fn from_press(event: Input) -> Option<(Self, bool)> {
        let Input::Key { key, pressed: true, repeat, mods, .. } = event else { return None };
        use Key::{AltLeft, AltRight, ControlLeft, ControlRight, ShiftLeft, ShiftRight, SuperLeft, SuperRight};
        if matches!(
            key,
            AltLeft | AltRight | ControlLeft | ControlRight | ShiftLeft | ShiftRight | SuperLeft | SuperRight
        ) {
            return None;
        }
        Some((Self { mods, key }, repeat))
    }

    pub fn label(self) -> String {
        shortcut_label(self.mods, self.key, cfg!(target_os = "macos"))
    }

    fn clipboard(self) -> bool {
        use Key::{C, Copy, Cut, Delete, Insert, Paste, V, X};
        matches!(self.key, Cut | Copy | Paste)
            || self.mods.command && !self.mods.alt && !self.mods.shift && matches!(self.key, X | C | V)
            || cfg!(windows)
                && ((self.mods.shift && matches!(self.key, Delete | Insert))
                    || (self.mods.command && self.key == Insert))
    }

    pub fn hotkey(self) -> Result<Hotkey, &'static str> {
        if self.types_text() {
            return Err("it needs Ctrl or Alt, so it doesn't take over typing in other apps");
        }
        // Avoid OEM virtual-key codes whose punctuation varies by keyboard layout.
        let vk = ptt::vk(self.key)
            .filter(|vk| !matches!(*vk, 0xBA | 0xBF..=0xC0 | 0xDB..=0xDE))
            .ok_or("Windows can't register that key reliably")?;
        Ok(Hotkey { ctrl: self.mods.command || self.mods.control, alt: self.mods.alt, shift: self.mods.shift, vk })
    }

    pub fn types_text(self) -> bool {
        use Key::{
            Backslash, Backtick, CloseBracket, CloseCurlyBracket, Colon, Comma, Equals, Exclamationmark, Minus,
            OpenBracket, OpenCurlyBracket, Period, Pipe, Plus, Questionmark, Quote, Semicolon, Slash, Space,
        };
        let m = self.mods;
        !(m.command || m.control || m.alt)
            && (self.key.name().len() == 1
                || matches!(
                    self.key,
                    Space
                        | Colon
                        | Comma
                        | Minus
                        | Period
                        | Plus
                        | Equals
                        | Semicolon
                        | Backslash
                        | Slash
                        | Pipe
                        | Questionmark
                        | Exclamationmark
                        | OpenBracket
                        | CloseBracket
                        | OpenCurlyBracket
                        | CloseCurlyBracket
                        | Backtick
                        | Quote
                ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub vk: u16,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundShortcuts {
    pub toggle_mic: bool,
    pub toggle_sound: bool,
}

impl BackgroundShortcuts {
    pub const ACTIONS: [Action; 2] = [Action::ToggleMic, Action::ToggleSound];

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn get(&self, action: Action) -> bool {
        match action {
            Action::ToggleMic => self.toggle_mic,
            Action::ToggleSound => self.toggle_sound,
            _ => false,
        }
    }

    pub fn set(&mut self, action: Action, on: bool) {
        match action {
            Action::ToggleMic => self.toggle_mic = on,
            Action::ToggleSound => self.toggle_sound = on,
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    Chord(Chord),
    Hold(PttKey),
}

impl Binding {
    pub fn label(self) -> String {
        match self {
            Self::Chord(chord) => chord.label(),
            Self::Hold(key) => ptt::label(key.vk),
        }
    }

    fn overlaps(self, other: Self) -> bool {
        match (self, other) {
            (Self::Chord(a), Self::Chord(b)) => a == b,
            (Self::Hold(a), Self::Chord(b)) | (Self::Chord(b), Self::Hold(a)) => ptt::overlaps(a.vk, b.key, b.mods),
            (Self::Hold(a), Self::Hold(b)) => a == b,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Override {
    Key(Chord),
    Unbound,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bindings(BTreeMap<Action, Override>);

impl Bindings {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn chord(&self, action: Action) -> Option<Chord> {
        match self.0.get(&action) {
            Some(Override::Key(chord)) => Some(*chord),
            Some(Override::Unbound) => None,
            None => action.default_chord(),
        }
    }

    pub fn get(&self, action: Action, hold: Option<PttKey>) -> Option<Binding> {
        if action == Action::HoldToTalk { hold.map(Binding::Hold) } else { self.chord(action).map(Binding::Chord) }
    }

    pub fn global_shortcut_conflict(&self, action: Action, hold: Option<PttKey>) -> Option<Action> {
        let chord = Binding::Chord(self.chord(action)?);
        Action::ALL
            .iter()
            .copied()
            .find(|&other| other != action && self.get(other, hold).is_some_and(|existing| chord.overlaps(existing)))
    }

    pub fn is_default(&self, action: Action, hold: Option<PttKey>) -> bool {
        if action == Action::HoldToTalk { hold.is_none() } else { !self.0.contains_key(&action) }
    }

    pub fn hint(&self, action: Action, label: &str) -> String {
        self.chord(action).map_or_else(|| label.to_owned(), |key| format!("{label} ({})", key.label()))
    }

    pub fn set(&mut self, action: Action, hold: &mut Option<PttKey>, binding: Option<Binding>) -> Result<(), String> {
        if let Some(binding) = binding {
            if (action == Action::HoldToTalk) != matches!(binding, Binding::Hold(_)) {
                return Err("This action needs a different kind of binding.".into());
            }
            if self.get(action, *hold) == Some(binding) {
                return Ok(());
            }
            if let Binding::Chord(key) = binding {
                let default_chat_paste = action == Action::ChatPaste && Some(key) == action.default_chord();
                if action.scope() != Viewer && key.clipboard() && !default_chat_paste {
                    return Err("This shortcut is reserved for clipboard editing.".into());
                }
            }
            if let Some(other) = Action::ALL.iter().copied().find(|&other| {
                action != other
                    && action.scope().overlaps(other.scope())
                    && self.get(other, *hold).is_some_and(|existing| binding.overlaps(existing))
            }) {
                return Err(format!("Already used by {}.", other.label()));
            }
        }

        match binding {
            Some(Binding::Hold(key)) => *hold = Some(key),
            None if action == Action::HoldToTalk => *hold = None,
            Some(Binding::Chord(key)) if Some(key) != action.default_chord() => {
                self.0.insert(action, Override::Key(key));
            }
            None if action.default_chord().is_some() => {
                self.0.insert(action, Override::Unbound);
            }
            _ => {
                self.0.remove(&action);
            }
        }
        Ok(())
    }

    pub fn reset(&mut self, action: Action, hold: &mut Option<PttKey>) -> Result<(), String> {
        self.set(action, hold, action.default_chord().map(Binding::Chord))
    }

    /// Whether chat paste still sits on the system's paste key. Moving it
    /// takes formatted text and pictures with it, so the system's paste
    /// inserts plain text.
    pub fn uses_platform_paste(&self) -> bool {
        self.chord(Action::ChatPaste) == Action::ChatPaste.default_chord()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every place the keyboard can be, with the actions that listen there.
    fn places() -> Vec<Vec<Action>> {
        let of = |scopes: &[Scope]| Action::ALL.iter().copied().filter(|a| scopes.contains(&a.scope())).collect();
        let mut places = vec![
            of(&[Main, Hold, Composer, Chat]),
            of(&[Main, Hold, Composer, Code]),
            // A post being edited: the dismiss key cancels the edit.
            of(&[Main, Hold, Composer, Chat, Dialog]),
            of(&[Main, Hold, Composer, Code, Dialog]),
            of(&[Main, Hold, FirstRun]),
            of(&[Hold, Viewer]),
            of(&[Capture]),
        ];
        let forms = Action::ALL.iter().map(|action| action.scope()).filter(|scope| matches!(scope, Form(_)));
        places.extend(forms.map(|form| of(&[Main, Hold, Dialog, form])));
        places
    }

    /// Whether one press sets off both: for the key held to talk, whether
    /// pressing the other's chord opens the microphone.
    fn fire_together(a: Binding, b: Binding) -> bool {
        match (a, b) {
            (Binding::Chord(a), Binding::Chord(b)) => a == b,
            (Binding::Hold(key), Binding::Chord(chord)) | (Binding::Chord(chord), Binding::Hold(key)) => {
                let Chord { mods, key: pressed } = chord;
                let mut held = ptt::Held::Up;
                held.update(key.vk, Input::ModifiersChanged(mods));
                held.update(key.vk, Input::Key { key: pressed, physical: pressed, pressed: true, repeat: false, mods });
                held.is_down()
            }
            (Binding::Hold(a), Binding::Hold(b)) => a == b,
        }
    }

    /// The keys text fields need for themselves.
    fn edits_text(binding: Binding) -> bool {
        let command = |key| Binding::Chord(new_chord(Mods::COMMAND, key));
        [Key::X, Key::C, Key::V].map(command).contains(&binding)
            || cfg!(windows)
                && [
                    new_chord(Mods::SHIFT, Key::Delete),
                    new_chord(Mods::SHIFT, Key::Insert),
                    new_chord(Mods::COMMAND, Key::Insert),
                ]
                .map(Binding::Chord)
                .contains(&binding)
    }

    /// Hundreds of changes in a row, as someone trying keys out would make
    /// them. A change that would make one press mean two things in the same
    /// place is refused and changes nothing; every other one goes through.
    #[test]
    fn one_press_never_means_two_things() {
        const KEYS: [Key; 8] = [Key::Enter, Key::Escape, Key::V, Key::C, Key::M, Key::F6, Key::F11, Key::Insert];
        // Middle mouse, Shift, Ctrl, Alt, and some of the keys above.
        const HOLD: [u16; 8] = [0x04, 0x10, 0x11, 0x12, 0x0D, 0x4D, 0x75, 0x7A];
        let places = places();
        for seed in 0..60 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let (mut bindings, mut hold) = (Bindings::default(), None);
            for step in 0..150 {
                let case = format!("seed {seed}, step {step}");
                let action = *rng.choice(Action::ALL).unwrap();
                let before = (bindings.clone(), hold);
                let mods = Mods { command: rng.bool(), alt: rng.u8(0..4) == 0, shift: rng.u8(0..4) == 0, ..Mods::NONE };
                let reset = rng.u8(0..8) == 0;
                let wanted = match rng.u8(0..8) {
                    _ if reset => action.default_chord().map(Binding::Chord),
                    0 => None,
                    _ if action == Action::HoldToTalk => Some(Binding::Hold(PttKey { vk: rng.choice(HOLD).unwrap() })),
                    _ => Some(Binding::Chord(new_chord(mods, rng.choice(KEYS).unwrap()))),
                };
                let result =
                    if reset { bindings.reset(action, &mut hold) } else { bindings.set(action, &mut hold, wanted) };

                let clash = wanted.and_then(|wanted| {
                    let beside = places.iter().filter(|place| place.contains(&action)).flatten();
                    beside.copied().filter(|&other| other != action).find(|&other| {
                        before.0.get(other, before.1).is_some_and(|existing| fire_together(wanted, existing))
                    })
                });
                let kept = before.0.get(action, before.1) == wanted;
                let taken = wanted.is_some_and(edits_text)
                    && action.scope() != Viewer
                    && !(action == Action::ChatPaste && wanted == action.default_chord().map(Binding::Chord));
                match result {
                    Ok(()) => {
                        assert_eq!(bindings.get(action, hold), wanted, "{case}");
                        assert!(kept || clash.is_none() && !taken, "{case}: {action:?} got {wanted:?}, {clash:?}");
                    }
                    Err(why) => {
                        assert_eq!((&bindings, hold), (&before.0, before.1), "{case}: refused, yet changed");
                        assert!(taken || clash.is_some(), "{case}: {action:?} can have {wanted:?}, but: {why}");
                    }
                }
                let default = action.default_chord().map(Binding::Chord);
                assert_eq!(bindings.is_default(action, hold), bindings.get(action, hold) == default, "{case}");
                let mic = bindings.get(Action::ToggleMic, hold);
                let shared = Action::ALL.iter().any(|&other| {
                    other != Action::ToggleMic
                        && mic.zip(bindings.get(other, hold)).is_some_and(|(mic, other)| fire_together(mic, other))
                });
                let conflict = bindings.global_shortcut_conflict(Action::ToggleMic, hold);
                assert_eq!(conflict.is_some(), shared, "{case}: in the background, {conflict:?}");
            }
        }
    }

    /// Every character of the keyboard and every function key, with every
    /// set of modifiers. Windows' codes for letters, digits and the space
    /// are their ASCII codes, and those for , - . = hold on every layout.
    #[test]
    fn background_shortcuts_leave_typing_alone() {
        let held = |bits: u8| Mods {
            command: bits & 1 != 0,
            control: cfg!(target_os = "macos") && bits & 2 != 0,
            alt: bits & 4 != 0,
            shift: bits & 8 != 0,
        };
        for mods in (0..16).map(held) {
            let modifiers = (mods.command || mods.control, mods.alt, mods.shift);
            for typed in ' '..='~' {
                let Some(key) = Key::from_name(typed.encode_utf8(&mut [0; 4])) else { continue };
                let code = match typed.to_ascii_uppercase() {
                    c @ (' ' | '0'..='9' | 'A'..='Z') => Some(c as u16),
                    '=' => Some(0xBB),
                    ',' => Some(0xBC),
                    '-' => Some(0xBD),
                    '.' => Some(0xBE),
                    _ => None,
                };
                let hotkey = new_chord(mods, key).hotkey().ok();
                let expected = code.filter(|_| modifiers.0 || modifiers.1);
                assert_eq!(hotkey.map(|h| h.vk), expected, "{typed:?} with {mods:?}");
                assert!(hotkey.is_none_or(|h| (h.ctrl, h.alt, h.shift) == modifiers), "{typed:?} with {mods:?}");
            }
            for n in 1..=12 {
                let key = Key::from_name(&format!("F{n}")).unwrap();
                let hotkey = new_chord(mods, key).hotkey().unwrap();
                assert_eq!((hotkey.vk, (hotkey.ctrl, hotkey.alt, hotkey.shift)), (0x6F + n, modifiers), "F{n}");
            }
        }
    }
}
