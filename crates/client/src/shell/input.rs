//! Rune's key events as T7's own [`Input`]: the one place the two key types
//! meet. Saved bindings name T7's keys, so nothing here reaches the settings
//! file.

use rune::{Key as RuneKey, KeyEvent, MediaKey, Modifier, Tx};

use crate::keys::{Input, Key, Mods};

/// The key event as T7 sees it, if it names a key T7 knows.
pub(crate) fn key(event: &KeyEvent, pressed: bool, tx: &Tx) -> Option<Input> {
    let physical = tx.physical_key().and_then(|code| Key::from_name(&format!("{code:?}")));
    let logical = logical(&event.key, tx.key_base());
    let key = logical.or(physical)?;
    Some(Input::Key {
        key,
        physical: physical.unwrap_or(key),
        pressed,
        repeat: tx.key_repeat(),
        mods: mods(event.mods),
    })
}

/// Rune's `cmd` is Cmd on macOS and Ctrl elsewhere, as T7's `command` is.
pub(crate) fn mods(m: rune::Mods) -> Mods {
    Mods { command: m.cmd, control: cfg!(target_os = "macos") && m.ctrl, alt: m.alt, shift: m.shift }
}

/// The key by what it types or names. A character key goes by the character
/// it types with no modifiers held (`base`), so Shift+, is still Comma.
fn logical(key: &RuneKey, base: Option<char>) -> Option<Key> {
    let name = match key {
        RuneKey::Text(text) => return character(base, text.chars().next()?),
        RuneKey::Command(c) => return character(base, *c),
        RuneKey::Function(n) => return Key::from_name(&format!("F{n}")),
        RuneKey::Enter => "Enter",
        RuneKey::Backspace => "Backspace",
        RuneKey::Delete => "Delete",
        RuneKey::Left => "Left",
        RuneKey::Right => "Right",
        RuneKey::Up => "Up",
        RuneKey::Down => "Down",
        RuneKey::Home => "Home",
        RuneKey::End => "End",
        RuneKey::PageUp => "PageUp",
        RuneKey::PageDown => "PageDown",
        RuneKey::Insert => "Insert",
        RuneKey::PrintScreen => "PrintScreen",
        RuneKey::CapsLock => "CapsLock",
        RuneKey::NumLock => "NumLock",
        RuneKey::ScrollLock => "ScrollLock",
        RuneKey::Pause => "Pause",
        RuneKey::Escape => "Escape",
        RuneKey::Tab => "Tab",
        RuneKey::ContextMenu => "Menu",
        RuneKey::BrowserBack => "BrowserBack",
        RuneKey::BrowserForward => "BrowserForward",
        RuneKey::Media(media) => match media {
            MediaKey::PlayPause => "MediaPlayPause",
            MediaKey::Next => "MediaTrackNext",
            MediaKey::Previous => "MediaTrackPrevious",
            MediaKey::Stop => "MediaStop",
            _ => return None,
        },
        RuneKey::Modifier { modifier, .. } => match modifier {
            Modifier::ShiftLeft => "ShiftLeft",
            Modifier::ShiftRight => "ShiftRight",
            Modifier::ControlLeft => "ControlLeft",
            Modifier::ControlRight => "ControlRight",
            Modifier::AltLeft => "AltLeft",
            Modifier::AltRight => "AltRight",
            Modifier::SuperLeft => "SuperLeft",
            Modifier::SuperRight => "SuperRight",
            Modifier::Fn => "Fn",
            _ => return None,
        },
        _ => return None,
    };
    Key::from_name(name)
}

fn character(base: Option<char>, typed: char) -> Option<Key> {
    base.into_iter().chain([typed]).find_map(|c| Key::from_name(c.encode_utf8(&mut [0; 4])))
}
