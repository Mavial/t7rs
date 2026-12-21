//! T7's own key bindings, matched on every key before Rune hands it to the
//! focused element. The shell turns Rune's key events into
//! [`crate::keys::Input`] and calls [`App::key_input`]; a binding that
//! matches runs here and the key goes no further.
//!
//! Escape: when the dismiss binding is plain Escape, the key goes on to Rune,
//! which closes an open menu first and otherwise the top dialog (its
//! `on_close` calls [`App::dismiss`]). When it is bound elsewhere, plain
//! Escape does nothing while a dialog is open.
//!
//! Enter: a dialog whose submit binding isn't Enter, the composer and the
//! send button never see an unbound Enter, so it can't press a focused button
//! or submit a field behind T7's back.

use rune::Tx;

use super::App;
use super::chat::TabKind;
use super::key_bindings::key_identity;
use super::markdown;
use super::posts::Outcome;
use crate::bindings::{Action, Chord, Scope};
use crate::keys::{Input, Key, Mods};
use crate::ptt;

/// Element keys the bindings look for.
pub(super) const COMPOSER: &str = "chat-composer";
pub(super) const SEND_BUTTON: &str = "chat-send";
/// The text of a post being edited, and a file's name.
pub(super) const EDITOR: &str = "post-editor";
pub(super) const EDITOR_NAME: &str = "post-editor-name";

/// Where the keyboard is, as far as the bindings care.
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

impl App {
    /// One key press or release, or the window losing focus. True when T7
    /// used it, so Rune routes it no further.
    pub(crate) fn key_input(&mut self, input: Input, tx: &mut Tx) -> bool {
        let hold = self.settings.audio.ptt_key;
        if input == Input::Unfocused {
            self.local_ptt = ptt::Held::Up;
            self.captured_keys.clear();
        }
        if let Some(hold) = hold {
            self.local_ptt.update(hold.vk, input);
        }
        let capturing = self.capturing_binding();
        self.voice.shared.set_ptt_local(hold.is_some() && self.local_ptt.is_down() && !capturing);
        if capturing {
            self.capture_input(input);
            return true;
        }
        // A key that finished recording a shortcut stays swallowed until released.
        if let Some((key, down)) = key_identity(input)
            && self.captured_keys.contains(&key)
        {
            if !down {
                self.captured_keys.remove(&key);
            }
            return true;
        }
        let Some((chord, repeat)) = Chord::from_press(input) else { return false };
        let focused = focused_part(tx);
        let context = self.key_context(focused.as_deref());
        let text_focused = tx.text_focused();
        let bound = |action: Action| self.settings.bindings.chord(action) == Some(chord);
        let action = Action::ALL.iter().copied().find(|&action| {
            context.accepts(action)
                && bound(action)
                && !(action.scope() == Scope::Main && text_focused && chord.types_text())
        });
        let plain = |key: Key| chord == Chord { mods: Mods::NONE, key };
        if let Some(action) = action {
            if action == Action::DismissDialog && plain(Key::Escape) && self.top_dialog().is_some() {
                // Rune closes an open menu first, then the dialog through its `on_close`.
                return false;
            }
            self.run_binding(action, repeat, &context, focused.as_deref(), tx);
            return true;
        }
        if plain(Key::Escape) && self.top_dialog().is_some() {
            return true;
        }
        let form_button = context.form.is_some() && !text_focused;
        chord.key == Key::Enter && (form_button || context.composer || context.send_button)
    }

    fn key_context(&self, focused: Option<&str>) -> Context {
        if let Some(top) = self.top_dialog() {
            return Context { form: self.form_action(top, focused), dismiss: true, ..Context::default() };
        }
        let connected = matches!(self.conn, super::Conn::Connected { .. });
        let editing = connected && self.editing.is_some() && matches!(focused, Some(EDITOR | EDITOR_NAME));
        let composer = connected && (focused == Some(COMPOSER) || editing);
        let send_button = connected && focused == Some(SEND_BUTTON);
        let (draft, caret) = self.typed(focused);
        Context {
            form: self.first_run().then_some(Action::FirstConnect),
            dismiss: editing,
            composer,
            send_button,
            code: (composer || send_button) && markdown::in_fenced_code(draft, caret),
            editing,
        }
    }

    /// The chat text being written, in the composer or an edited post, and
    /// where its caret is, in characters.
    fn typed(&self, focused: Option<&str>) -> (&str, usize) {
        let edit = match &self.editing {
            Some(editing) if focused == Some(EDITOR) => &editing.text,
            _ => &self.input,
        };
        let caret = edit.text.get(..edit.focus).map_or(usize::MAX, |before| before.chars().count());
        (&edit.text, caret)
    }

    /// The draft the focused element edits: an edited post, or the composer.
    fn draft_mut(&mut self, focused: Option<&str>) -> &mut rune::TextEdit {
        match &mut self.editing {
            Some(editing) if focused == Some(EDITOR) => &mut editing.text,
            _ => &mut self.input,
        }
    }

    fn run_binding(&mut self, action: Action, repeat: bool, context: &Context, focused: Option<&str>, tx: &mut Tx) {
        match action {
            Action::ChatNewline | Action::CodeNewline => self.draft_mut(focused).insert("\n"),
            Action::ChatIndent | Action::CodeIndent => self.draft_mut(focused).insert("\t"),
            Action::CodeOutdent => outdent(self.draft_mut(focused)),
            _ if repeat => {}
            Action::ChatPaste => {
                let editor = focused == Some(EDITOR);
                tx.read_clipboard(move |app: &mut App, content: &rune::ClipboardContent, _tx: &mut Tx| {
                    if editor || !app.paste_picture(content) {
                        app.paste_into_draft(content, editor);
                    }
                });
            }
            Action::SendChat | Action::SendCode if context.editing => self.end_edit(Outcome::Save),
            Action::SendChat | Action::SendCode => {
                self.send_chat();
                self.input.focused = true;
            }
            Action::DismissDialog => match self.top_dialog() {
                Some(top) => self.dismiss(top),
                None => self.end_edit(Outcome::Cancel),
            },
            _ if context.form == Some(action) => self.run_form(action),
            _ => {
                self.pressed.insert(action);
            }
        }
    }

    /// Stages a pasted picture to go with the next message in your
    /// channel, where files can be posted. True when the clipboard held one.
    pub(super) fn paste_picture(&mut self, content: &rune::ClipboardContent) -> bool {
        let Some(picture) = content.image() else { return false };
        let channel = self.tabs[self.active_tab].kind == TabKind::Channel;
        if !(channel && self.files.limit.is_some() && self.files.can_post()) {
            return false;
        }
        match image::load_from_memory_with_format(picture.png(), image::ImageFormat::Png) {
            Ok(decoded) => {
                let decoded = decoded.into_rgba8();
                let size = [decoded.width() as usize, decoded.height() as usize];
                let pixels = decoded.pixels().map(|pixel| pixel.0).collect();
                self.files.paste(&self.wake, crate::rgba::Image { size, pixels });
            }
            Err(error) => tracing::warn!("pasted picture: {error}"),
        }
        true
    }

    /// A paste the platform delivered to the composer or an edited post
    /// (its menu, or its key when the paste binding is elsewhere): a picture
    /// is staged and formatted text arrives as Markdown, as through the
    /// binding. False leaves plain text to the field.
    pub(super) fn platform_paste(&mut self, content: &rune::ClipboardContent, editor: bool) -> bool {
        if !editor && self.paste_picture(content) {
            return true;
        }
        markdown::rich_paste(content).is_some() && self.paste_into_draft(content, editor)
    }

    /// Pastes the clipboard into the composer, or the edited post: rich text
    /// as Markdown, unless the caret is in code. True when it pasted.
    pub(super) fn paste_into_draft(&mut self, content: &rune::ClipboardContent, editor: bool) -> bool {
        let focused = editor.then_some(EDITOR);
        let (draft, caret) = self.typed(focused);
        let text = match markdown::rich_paste(content) {
            Some(markdown) if !markdown::in_code(draft, caret) => markdown,
            _ => content.text().replace("\r\n", "\n"),
        };
        if text.is_empty() {
            return false;
        }
        self.draft_mut(focused).insert(&text);
        true
    }
}

/// The part of the chat that has the keys: the composer, its send button,
/// an edited post or its name, or else the focused element's own key. A
/// text field's editor sits inside the element keyed for it.
fn focused_part(tx: &Tx) -> Option<String> {
    let own = tx.focused();
    if own == Some(SEND_BUTTON) {
        return own.map(str::to_owned);
    }
    [EDITOR_NAME, EDITOR, COMPOSER].into_iter().find(|key| tx.focus_within(key)).or(own).map(str::to_owned)
}

/// Takes one level of indent off the caret's line, after removing any
/// selection: a tab, or up to four spaces.
fn outdent(edit: &mut rune::TextEdit) {
    if edit.range().0 != edit.range().1 {
        edit.insert("");
    }
    let caret = edit.focus;
    let line = edit.line_range(edit.line_of_byte(caret));
    let rest = &edit.text[line.start..line.end];
    let indent = if rest.starts_with('\t') { 1 } else { rest.bytes().take(4).take_while(|&b| b == b' ').count() };
    if indent == 0 {
        return;
    }
    edit.set_selection(line.start, line.start + indent);
    edit.insert("");
    edit.set_caret(caret.saturating_sub(indent).max(line.start));
}
