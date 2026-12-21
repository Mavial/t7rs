//! Where egui's input meets T7's own types.

use crate::keys::{Input, Key, Mods, MouseButton};

/// The event as T7 sees it, if it is one T7 acts on.
pub(crate) fn input(event: &egui::Event) -> Option<Input> {
    Some(match *event {
        egui::Event::Key { key, physical_key, pressed, repeat, modifiers } => Input::Key {
            key: self::key(key),
            physical: self::key(physical_key.unwrap_or(key)),
            pressed,
            repeat,
            mods: mods(modifiers),
        },
        egui::Event::PointerButton { button, pressed, .. } => {
            let button = match button {
                egui::PointerButton::Primary => MouseButton::Primary,
                egui::PointerButton::Secondary => MouseButton::Secondary,
                egui::PointerButton::Middle => MouseButton::Middle,
                egui::PointerButton::Extra1 => MouseButton::Extra1,
                egui::PointerButton::Extra2 => MouseButton::Extra2,
            };
            Input::Mouse { button, pressed }
        }
        egui::Event::ModifiersChanged(modifiers) => Input::ModifiersChanged(mods(modifiers)),
        egui::Event::WindowFocused(false) => Input::Unfocused,
        _ => return None,
    })
}

fn key(key: egui::Key) -> Key {
    Key::from_name(key.name()).expect("T7 has every egui key, by name")
}

pub(crate) fn mods(m: egui::Modifiers) -> Mods {
    Mods { command: m.command || m.mac_cmd, control: cfg!(target_os = "macos") && m.ctrl, alt: m.alt, shift: m.shift }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::Chord;
    use crate::keys::shortcut_label;

    #[test]
    fn keys_have_egui_names() {
        for &egui_key in egui::Key::ALL {
            let ours = key(egui_key);
            assert_eq!(ours.name(), egui_key.name());
            assert_eq!(Key::from_name(egui_key.symbol_or_name()), Some(ours), "{egui_key:?}");
        }
        // egui 0.37's `Key::from_name` reads 268 different strings.
        assert_eq!(Key::ACCEPTED.len(), 268);
        for &name in Key::ACCEPTED.iter().chain(&["", "esc", "F36", "Ctrl"]) {
            assert_eq!(Key::from_name(name).map(Key::name), egui::Key::from_name(name).map(egui::Key::name), "{name}");
        }
    }

    /// Every combination of held modifiers, as egui-winit reports them here.
    fn held_modifiers() -> Vec<egui::Modifiers> {
        let mac = cfg!(target_os = "macos");
        (0..if mac { 16 } else { 8 })
            .map(|bits: u8| {
                let (ctrl, alt, shift, cmd) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, mac && bits & 8 != 0);
                egui::Modifiers { alt, ctrl, shift, mac_cmd: cmd, command: if mac { cmd } else { ctrl } }
            })
            .collect()
    }

    #[test]
    fn shortcut_labels_read_as_egui_wrote_them() {
        let here = egui::Context::default();
        crate::theme::apply(&here);
        here.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        let windows = egui::Context::default();
        windows.set_os(egui::os::OperatingSystem::Windows);
        for &egui_key in egui::Key::ALL {
            for modifiers in held_modifiers() {
                let event =
                    egui::Event::Key { key: egui_key, physical_key: None, pressed: true, repeat: false, modifiers };
                let Some((chord, false)) = input(&event).and_then(Chord::from_press) else {
                    use egui::Key::{
                        AltLeft, AltRight, ControlLeft, ControlRight, ShiftLeft, ShiftRight, SuperLeft, SuperRight,
                    };
                    let modifier =
                        [AltLeft, AltRight, ControlLeft, ControlRight, ShiftLeft, ShiftRight, SuperLeft, SuperRight];
                    assert!(modifier.contains(&egui_key), "{egui_key:?} makes no shortcut");
                    continue;
                };
                let shortcut = egui::KeyboardShortcut::new(modifiers, egui_key);
                assert_eq!(chord.label(), here.format_shortcut(&shortcut));
                assert_eq!(shortcut_label(chord.mods, chord.key, false), windows.format_shortcut(&shortcut));
            }
        }
    }
}
