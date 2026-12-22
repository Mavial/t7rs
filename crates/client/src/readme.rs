use crate::bindings::{Action, Bindings};
use crate::image_preview::{MAX_DIMENSION, MAX_ENCODED};
use crate::keys::shortcut_label;
use crate::update::CHECK_EVERY;

const README: &str = include_str!("../../../README.md");

#[track_caller]
fn says(phrase: &str) {
    let flowed = README.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flowed.contains(phrase), "README.md no longer says: {phrase}");
}

#[test]
fn numbers() {
    says(&format!("up to {} MiB and {MAX_DIMENSION} pixels per side", MAX_ENCODED >> 20));
    says(&format!("every {} hours T7 reads `latest.json`", CHECK_EVERY.as_secs() / 3600));
}

#[test]
fn default_shortcuts() {
    let bindings = Bindings::default();
    let key = |action: Action| {
        let chord = bindings.chord(action).expect("bound by default");
        shortcut_label(chord.mods, chord.key, false).replace("Comma", ",").replace("Escape", "Esc")
    };
    says(&format!("`{}`, the + next to T7", key(Action::OpenConnect)));
    says(&format!("`{}` / `{}`", key(Action::ToggleMic), key(Action::ToggleSound)));
    says(&format!("`{}` for away", key(Action::ToggleAway)));
    says(&format!("`{}`, or the button at the left of the chat's header", key(Action::ToggleSidebar)));
    says(&format!("or `{}`. **Voice**", key(Action::OpenSettings)));
    says(&format!("**{}** sends and **{}** adds a line", key(Action::SendChat), key(Action::ChatNewline)));
    says(&format!("**{}** indents, **{}** outdents", key(Action::CodeIndent), key(Action::CodeOutdent)));
    says(&format!("**{}** (**⌘+Enter** on Mac) sends the draft", key(Action::SendCode)));
    says(&format!(
        "`{}` for full screen, `{}` to leave it",
        key(Action::ToggleFullscreen),
        key(Action::ExitFullscreen)
    ));
    says(&format!("{} cancels recording by default", key(Action::CancelCapture).replace("Esc", "Escape")));
}
