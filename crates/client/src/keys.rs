//! Keys and the input events T7 acts on, apart from any UI toolkit. Keys
//! carry egui 0.37's names, which settings files store.

use serde::{Deserialize, Serialize};

/// Modifiers held with a key. `command` is Cmd on macOS and Ctrl elsewhere;
/// `control` is the Control key on macOS and always false elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mods {
    pub command: bool,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    pub const NONE: Self = Self { command: false, control: false, alt: false, shift: false };
    pub const COMMAND: Self = Self { command: true, ..Self::NONE };
    pub const SHIFT: Self = Self { shift: true, ..Self::NONE };
    pub const COMMAND_SHIFT: Self = Self { command: true, ..Self::SHIFT };

    /// Whether the Ctrl key is held.
    pub fn ctrl(self) -> bool {
        if cfg!(target_os = "macos") { self.control } else { self.command }
    }
}

/// How a shortcut reads, as egui 0.37 wrote it: "Shift+Cmd+M" on a Mac,
/// "Ctrl+Shift+M" elsewhere.
pub fn shortcut_label(mods: Mods, key: Key, mac: bool) -> String {
    let ctrl = mods.ctrl();
    let names: &[(bool, &str)] = if mac {
        &[(ctrl, "Ctrl"), (mods.shift, "Shift"), (mods.alt, "Option"), (mods.command, "Cmd")]
    } else {
        &[(ctrl || mods.command, "Ctrl"), (mods.alt, "Alt"), (mods.shift, "Shift")]
    };
    let held = names.iter().filter(|&&(down, _)| down).map(|&(_, name)| name);
    held.chain([key.name()]).collect::<Vec<_>>().join("+")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Primary,
    Secondary,
    Middle,
    Extra1,
    Extra2,
}

/// A keyboard or mouse event from the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// `physical` is the key at that position on the keyboard, or `key` when
    /// the platform doesn't say.
    Key {
        key: Key,
        physical: Key,
        pressed: bool,
        repeat: bool,
        mods: Mods,
    },
    Mouse {
        button: MouseButton,
        pressed: bool,
    },
    ModifiersChanged(Mods),
    /// The window lost focus, so nothing counts as held any more.
    Unfocused,
}

macro_rules! keys {
    ($($key:ident => $name:literal, $($accepted:literal)|+;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Key { $($key,)* }

        impl Key {
            pub fn name(self) -> &'static str {
                match self { $(Self::$key => $name,)* }
            }

            /// Reads a name, a symbol or a browser or winit key name, as egui does.
            pub fn from_name(name: &str) -> Option<Self> {
                Some(match name { $($($accepted)|+ => Self::$key,)* _ => return None })
            }

            /// Every string `from_name` reads.
            #[cfg(test)]
            pub const ACCEPTED: &[&str] = &[$($($accepted,)+)*];
        }
    };
}

// Generated from egui 0.37's `Key::name` and `Key::from_name`.
keys! {
    ArrowDown => "Down", "⏷" | "ArrowDown" | "Down";
    ArrowLeft => "Left", "⏴" | "ArrowLeft" | "Left";
    ArrowRight => "Right", "⏵" | "ArrowRight" | "Right";
    ArrowUp => "Up", "⏶" | "ArrowUp" | "Up";
    Escape => "Escape", "Escape" | "Esc";
    Tab => "Tab", "Tab";
    Backspace => "Backspace", "Backspace";
    Enter => "Enter", "Enter" | "Return" | "NumpadEnter";
    Insert => "Insert", "Insert";
    Delete => "Delete", "Delete";
    Home => "Home", "Home";
    End => "End", "End";
    PageUp => "PageUp", "PageUp";
    PageDown => "PageDown", "PageDown";
    Copy => "Copy", "Copy";
    Cut => "Cut", "Cut";
    Paste => "Paste", "Paste";
    Space => "Space", " " | "Space";
    Colon => "Colon", ":" | "Colon";
    Comma => "Comma", "," | "Comma" | "NumpadComma";
    Minus => "Minus", "-" | "−" | "Minus" | "NumpadSubtract";
    Period => "Period", "." | "Period" | "NumpadDecimal";
    Plus => "Plus", "+" | "Plus" | "NumpadAdd";
    Equals => "Equals", "=" | "Equal" | "Equals" | "NumpadEqual";
    Semicolon => "Semicolon", ";" | "Semicolon";
    Backslash => "Backslash", "\\" | "Backslash";
    Slash => "Slash", "/" | "Slash" | "NumpadDivide";
    Pipe => "Pipe", "|" | "Pipe";
    Questionmark => "Questionmark", "?" | "Questionmark";
    Exclamationmark => "Exclamationmark", "!" | "Exclamationmark";
    OpenBracket => "OpenBracket", "[" | "OpenBracket" | "BracketLeft";
    CloseBracket => "CloseBracket", "]" | "CloseBracket" | "BracketRight";
    OpenCurlyBracket => "OpenCurlyBracket", "{" | "OpenCurlyBracket";
    CloseCurlyBracket => "CloseCurlyBracket", "}" | "CloseCurlyBracket";
    Backtick => "Backtick", "`" | "Backtick" | "Backquote" | "Grave";
    Quote => "Quote", "'" | "Quote";
    Num0 => "0", "0" | "Digit0" | "Numpad0";
    Num1 => "1", "1" | "Digit1" | "Numpad1";
    Num2 => "2", "2" | "Digit2" | "Numpad2";
    Num3 => "3", "3" | "Digit3" | "Numpad3";
    Num4 => "4", "4" | "Digit4" | "Numpad4";
    Num5 => "5", "5" | "Digit5" | "Numpad5";
    Num6 => "6", "6" | "Digit6" | "Numpad6";
    Num7 => "7", "7" | "Digit7" | "Numpad7";
    Num8 => "8", "8" | "Digit8" | "Numpad8";
    Num9 => "9", "9" | "Digit9" | "Numpad9";
    A => "A", "a" | "A" | "KeyA";
    B => "B", "b" | "B" | "KeyB";
    C => "C", "c" | "C" | "KeyC";
    D => "D", "d" | "D" | "KeyD";
    E => "E", "e" | "E" | "KeyE";
    F => "F", "f" | "F" | "KeyF";
    G => "G", "g" | "G" | "KeyG";
    H => "H", "h" | "H" | "KeyH";
    I => "I", "i" | "I" | "KeyI";
    J => "J", "j" | "J" | "KeyJ";
    K => "K", "k" | "K" | "KeyK";
    L => "L", "l" | "L" | "KeyL";
    M => "M", "m" | "M" | "KeyM";
    N => "N", "n" | "N" | "KeyN";
    O => "O", "o" | "O" | "KeyO";
    P => "P", "p" | "P" | "KeyP";
    Q => "Q", "q" | "Q" | "KeyQ";
    R => "R", "r" | "R" | "KeyR";
    S => "S", "s" | "S" | "KeyS";
    T => "T", "t" | "T" | "KeyT";
    U => "U", "u" | "U" | "KeyU";
    V => "V", "v" | "V" | "KeyV";
    W => "W", "w" | "W" | "KeyW";
    X => "X", "x" | "X" | "KeyX";
    Y => "Y", "y" | "Y" | "KeyY";
    Z => "Z", "z" | "Z" | "KeyZ";
    F1 => "F1", "F1";
    F2 => "F2", "F2";
    F3 => "F3", "F3";
    F4 => "F4", "F4";
    F5 => "F5", "F5";
    F6 => "F6", "F6";
    F7 => "F7", "F7";
    F8 => "F8", "F8";
    F9 => "F9", "F9";
    F10 => "F10", "F10";
    F11 => "F11", "F11";
    F12 => "F12", "F12";
    F13 => "F13", "F13";
    F14 => "F14", "F14";
    F15 => "F15", "F15";
    F16 => "F16", "F16";
    F17 => "F17", "F17";
    F18 => "F18", "F18";
    F19 => "F19", "F19";
    F20 => "F20", "F20";
    F21 => "F21", "F21";
    F22 => "F22", "F22";
    F23 => "F23", "F23";
    F24 => "F24", "F24";
    F25 => "F25", "F25";
    F26 => "F26", "F26";
    F27 => "F27", "F27";
    F28 => "F28", "F28";
    F29 => "F29", "F29";
    F30 => "F30", "F30";
    F31 => "F31", "F31";
    F32 => "F32", "F32";
    F33 => "F33", "F33";
    F34 => "F34", "F34";
    F35 => "F35", "F35";
    BrowserBack => "BrowserBack", "BrowserBack";
    BrowserForward => "BrowserForward", "BrowserForward";
    BrowserRefresh => "BrowserRefresh", "BrowserRefresh";
    BrowserSearch => "BrowserSearch", "BrowserSearch";
    BrowserHome => "BrowserHome", "BrowserHome";
    BrowserFavorites => "BrowserFavorites", "BrowserFavorites";
    BrowserStop => "BrowserStop", "BrowserStop";
    MediaPlayPause => "MediaPlayPause", "MediaPlayPause";
    MediaTrackNext => "MediaTrackNext", "MediaTrackNext";
    MediaTrackPrevious => "MediaTrackPrevious", "MediaTrackPrevious";
    MediaStop => "MediaStop", "MediaStop";
    AudioVolumeMute => "AudioVolumeMute", "AudioVolumeMute";
    AudioVolumeDown => "AudioVolumeDown", "AudioVolumeDown";
    AudioVolumeUp => "AudioVolumeUp", "AudioVolumeUp";
    LaunchMail => "LaunchMail", "LaunchMail";
    LaunchApp1 => "LaunchApp1", "LaunchApp1";
    LaunchApp2 => "LaunchApp2", "LaunchApp2";
    ShiftLeft => "ShiftLeft", "ShiftLeft";
    ShiftRight => "ShiftRight", "ShiftRight";
    ControlLeft => "ControlLeft", "ControlLeft";
    ControlRight => "ControlRight", "ControlRight";
    AltLeft => "AltLeft", "AltLeft";
    AltRight => "AltRight", "AltRight";
    SuperLeft => "SuperLeft", "SuperLeft" | "MetaLeft" | "OSLeft";
    SuperRight => "SuperRight", "SuperRight" | "MetaRight" | "OSRight";
    IntlBackslash => "IntlBackslash", "IntlBackslash";
    CapsLock => "CapsLock", "CapsLock";
    NumLock => "NumLock", "NumLock";
    ScrollLock => "ScrollLock", "ScrollLock";
    PrintScreen => "PrintScreen", "PrintScreen";
    Pause => "Pause", "Pause";
    Menu => "Menu", "ContextMenu" | "Menu" | "Apps";
    Fn => "Fn", "Fn" | "FnLock" | "Globe";
    Eject => "Eject", "Eject";
    Help => "Help", "Help";
    Power => "Power", "Power";
    Sleep => "Sleep", "Sleep" | "Standby";
    Clear => "Clear", "Clear";
}
