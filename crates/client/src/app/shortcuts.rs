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
use super::server_settings::{ROLE_NAME, ServerSettings};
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
    /// The edited post is a file and its name has the keys.
    name: bool,
}

impl Context {
    fn accepts(&self, action: Action) -> bool {
        if self.send_button && matches!(action, Action::SendChat | Action::SendCode) {
            return self.code == (action == Action::SendCode);
        }
        if self.name && matches!(action.scope(), Scope::Composer | Scope::Chat | Scope::Code) {
            // A file's name is one line of plain text that pastes its own way.
            return action == Action::SendChat;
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
        let focused = self.focused_part(tx);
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

    /// The part of the window that has the keys: the composer, its send
    /// button, an edited post or its name, a role's name, or else the focused
    /// element's own key. A text field's editor sits inside the element keyed
    /// for it.
    fn focused_part(&self, tx: &Tx) -> Option<String> {
        let own = tx.focused();
        if own == Some(SEND_BUTTON) {
            return own.map(str::to_owned);
        }
        let role = self.server_settings.as_ref().and_then(ServerSettings::picked_name_key);
        let fields = [EDITOR_NAME, EDITOR, COMPOSER, ROLE_NAME].map(str::to_owned);
        fields.into_iter().chain(role).find(|key| tx.focus_within(key)).or_else(|| own.map(str::to_owned))
    }

    fn key_context(&self, focused: Option<&str>) -> Context {
        if let Some(top) = self.top_dialog() {
            return Context { form: self.form_action(top, focused), dismiss: true, ..Context::default() };
        }
        let connected = matches!(self.conn, super::Conn::Connected { .. });
        let editing = connected && self.editing.is_some() && matches!(focused, Some(EDITOR | EDITOR_NAME));
        let composer = connected && (focused == Some(COMPOSER) || editing);
        let send_button = connected && focused == Some(SEND_BUTTON);
        let name = editing && focused == Some(EDITOR_NAME);
        let (draft, caret) = self.typed(focused);
        Context {
            form: self.first_run().then_some(Action::FirstConnect),
            dismiss: editing,
            composer,
            send_button,
            code: !name && (composer || send_button) && markdown::in_fenced_code(draft, caret),
            editing,
            name,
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

    /// A paste the platform delivered to the composer or an edited post,
    /// such as from its menu: a picture is staged and formatted text arrives
    /// as Markdown, as through the binding. Once chat paste is moved off the
    /// system's paste key, that key pastes plain text. False leaves plain
    /// text to the field.
    pub(super) fn platform_paste(&mut self, content: &rune::ClipboardContent, editor: bool) -> bool {
        if !self.settings.bindings.uses_platform_paste() {
            return false;
        }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rune::{ClipboardContent, Key as RuneKey, Mods as RuneMods};

    use super::super::chat::LineKind;
    use super::super::harness::{self, DT, Rt};
    use super::*;

    /// F`n`, as the keyboard sends it.
    fn f(n: u8) -> RuneKey {
        RuneKey::Function(n)
    }

    #[test]
    fn remapped_composer_keys_work_with_prose_and_code() {
        let mut app = harness::connected();
        harness::bind(&mut app, Action::ToggleAway, Key::E, Mods::NONE);
        for (action, key) in [
            (Action::SendChat, Key::F6),
            (Action::ChatNewline, Key::F7),
            (Action::ChatIndent, Key::F8),
            (Action::SendCode, Key::F6),
            (Action::CodeNewline, Key::F7),
            (Action::CodeIndent, Key::F8),
            (Action::CodeOutdent, Key::F9),
        ] {
            harness::bind(&mut app, action, key, Mods::NONE);
        }
        app.input.focused = true;
        let mut rt = harness::runtime(app, harness::SMALL);
        harness::settle(&mut rt);
        harness::type_text(&mut rt, "Example");
        assert!(!rt.state.settings.status.away, "a bound letter still types");
        harness::press(&mut rt, RuneKey::Enter, RuneMods::NONE);
        harness::press(&mut rt, RuneKey::Enter, RuneMods::SHIFT);
        assert_eq!(rt.state.input.text, "Example", "Enter is no longer bound to anything");
        harness::press(&mut rt, f(8), RuneMods::NONE);
        harness::press(&mut rt, f(7), RuneMods::NONE);
        assert_eq!(rt.state.input.text, "Example\t\n");
        rt.paste("```rust\n");
        rt.frame(DT);
        harness::press(&mut rt, f(8), RuneMods::NONE);
        assert_eq!(rt.state.input.text, "Example\t\n```rust\n\t");
        harness::press(&mut rt, f(9), RuneMods::NONE);
        harness::press(&mut rt, f(7), RuneMods::NONE);
        assert_eq!(rt.state.input.text, "Example\t\n```rust\n\n");
        harness::press(&mut rt, RuneKey::Enter, RuneMods::CMD);
        assert_eq!(rt.state.input.text, "Example\t\n```rust\n\n");
        harness::press(&mut rt, f(6), RuneMods::NONE);
        assert_eq!(rt.state.input.text, "");

        harness::type_text(&mut rt, "Still here");
        rt.focus_by_role("button", "Send");
        rt.frame(DT);
        harness::press(&mut rt, RuneKey::Enter, RuneMods::NONE);
        assert_eq!(rt.state.input.text, "Still here", "focused send button cannot bypass the remap");
        harness::press(&mut rt, f(6), RuneMods::NONE);
        assert_eq!(rt.state.input.text, "");
    }

    #[test]
    fn chat_paste_remap_keeps_platform_text_paste() {
        let mut app = harness::connected();
        harness::bind(&mut app, Action::ChatPaste, Key::F6, Mods::NONE);
        app.input.focused = true;
        let mut rt = harness::runtime(app, harness::SMALL);
        harness::settle(&mut rt);
        rt.paste("plain ");
        rt.frame(DT);
        assert_eq!(rt.state.input.text, "plain ");

        harness::press(&mut rt, f(6), RuneMods::NONE);
        let reads = rt.take_clipboard_read_requests();
        let [read] = &reads[..] else { panic!("one clipboard read, not {}", reads.len()) };
        assert!(rt.complete_clipboard_read(read.id, ClipboardContent::new("custom ")));
        rt.frame(DT);
        assert_eq!(rt.state.input.text, "plain custom ");

        rt.paste_content(ClipboardContent::new("bold").with_html("<b>bold</b>"));
        rt.frame(DT);
        assert_eq!(rt.state.input.text, "plain custom bold", "the system's paste inserts plain text");
    }

    /// Renaming a file where it sits in the chat: the paste key and the
    /// keys that add lines work on the name, and the message being written
    /// underneath is left alone.
    #[test]
    fn a_file_name_being_edited_keeps_its_own_paste() {
        let mut app = harness::attachment_thread();
        app.input.insert("Draft");
        app.input.focused = false;
        let file = super::super::posts::Owned::File(harness::shared_file(&app));
        app.editing = Some(super::super::posts::Editing::new(file));
        let mut rt = harness::runtime(app, harness::FILES);
        harness::settle(&mut rt);
        // Where the name sits depends on the platform's fonts, so the test
        // puts the caret there as the file's own dialog does.
        rt.update(|_: &mut App, tx: &mut Tx| tx.focus(EDITOR_NAME, false));
        rt.frame(DT);
        let in_name = rt.elements().iter().any(|e| e.focused && e.path.contains(EDITOR_NAME));
        assert!(in_name, "the file's name has the caret");
        let name = |rt: &Rt| rt.state.editing.as_ref().map_or_else(String::new, |editing| editing.name.text.clone());
        let before = name(&rt);

        harness::press(&mut rt, RuneKey::Text("v".into()), RuneMods::CMD);
        for read in rt.take_clipboard_read_requests() {
            rt.complete_clipboard_read(read.id, ClipboardContent::new("pasted"));
        }
        harness::press(&mut rt, RuneKey::Enter, RuneMods::SHIFT);
        rt.frame(DT);
        assert_eq!(rt.state.input.text, "Draft", "the message being written is left alone");

        rt.paste("-v2");
        rt.frame(DT);
        assert!(name(&rt).ends_with("-v2"), "the name takes the paste: {:?} was {before:?}", name(&rt));
        assert_eq!(rt.state.input.text, "Draft");
    }

    /// Frames until `condition` holds, as the window would draw them.
    async fn until(rt: &mut Rt, condition: impl Fn(&App) -> bool) {
        let wait = async {
            while !condition(&rt.state) {
                rt.frame(DT);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(15), wait).await.expect("client did not reach the expected state");
    }

    /// Two people on a local server: one writes prose and code, the other
    /// reads it and copies the code. Then a picture from the clipboard goes
    /// with a formatted caption, and the other person sees it in the chat,
    /// opens it full size and finds it among the channel's files.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clipboard_to_chat_and_files() {
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let path = root.path().to_owned();
        let server = tokio::spawn(async move {
            t7_server::serve(listener, &t7_server::config::Config::default(), Some(&path)).await.unwrap();
        });
        let client = |nickname: &str, size| {
            let mut settings = crate::settings::Settings::default();
            settings.status.muted = true;
            settings.status.deafened = true;
            let launch = super::super::Launch { nickname: Some(nickname.into()), address: address.clone() };
            harness::runtime(App::new(settings, Some(launch)), size)
        };
        let mut sender = client("Mira", harness::LARGE);
        let mut viewer = client("Jules", harness::SMALL);
        until(&mut viewer, |app| app.files.can_post()).await;
        until(&mut sender, |app| app.files.can_post()).await;
        sender.update(|app: &mut App, _tx: &mut Tx| app.input.focused = true);
        sender.frame(DT);

        sender.paste("**Example**");
        sender.frame(DT);
        harness::press(&mut sender, RuneKey::Enter, RuneMods::SHIFT);
        sender.paste("```python");
        sender.frame(DT);
        harness::press(&mut sender, RuneKey::Enter, RuneMods::NONE);
        assert_eq!(sender.state.input.text, "**Example**\n```python\n", "Enter adds a line in code");
        let code = "for i in range(10):\n    print(i)";
        sender.paste(code);
        sender.paste("\n```");
        sender.frame(DT);
        harness::press(&mut sender, RuneKey::Enter, RuneMods::NONE);
        assert_eq!(sender.state.input.text, "", "and sends once the fence closes");

        let said = |app: &App| app.tabs[1].lines.iter().any(|line| matches!(line.kind, LineKind::Msg { .. }));
        until(&mut viewer, said).await;
        harness::settle(&mut viewer);
        assert!(harness::shows(&viewer, "Example"), "the receiver reads the prose");
        assert!(harness::shows(&viewer, "    print(i)"), "and the indented code");
        viewer.click_by_role("button", "Copy code");
        viewer.frame(DT);
        let copied = viewer.take_copy_request();
        assert_eq!(copied.as_deref(), Some("for i in range(10):\n    print(i)\n"));

        let caption = "**Caption**\n\tsecond line";
        sender.paste(caption);
        sender.frame(DT);
        harness::press(&mut sender, RuneKey::Text("v".into()), RuneMods::CMD);
        let reads = sender.take_clipboard_read_requests();
        let [read] = &reads[..] else { panic!("one clipboard read, not {}", reads.len()) };
        assert!(sender.complete_clipboard_read(read.id, ClipboardContent::new("").with_image(green_png())));
        until(&mut sender, |app| app.files.has_staged() && !app.files.preparing_image()).await;
        assert_eq!(sender.state.input.text, caption, "the picture waits beside the caption");
        sender.click_by_role("button", "Send");
        sender.frame(DT);

        let posted = |app: &App| {
            app.tabs[1].lines.iter().find_map(|line| match &line.kind {
                LineKind::File(file) if file.attachment.caption == caption => Some(file.clone()),
                _ => None,
            })
        };
        until(&mut viewer, |app| posted(app).is_some()).await;
        let file = posted(&viewer.state).expect("the picture arrived");
        assert_eq!(file.attachment.name, "Clipboard image.png");
        let in_chat = super::super::widgets::key::file(&file);
        // The picture itself, at its own 8:3, and not a tile with its name.
        let picture = |rt: &Rt| {
            let rect = rt.elements().iter().find(|e| e.key.as_deref() == Some(in_chat.as_str()) && !e.exiting)?.rect;
            Some(rect[2] / rect[3])
        };
        drawn(&mut viewer, "the picture in the chat", |rt| {
            picture(rt).is_some_and(|ratio| (ratio - 8.0 / 3.0).abs() < 0.05)
        })
        .await;

        harness::click(&mut viewer, &in_chat);
        assert_eq!(viewer.state.files.detail_id(), Some(file.attachment.key.id), "a click opens the picture");
        drawn(&mut viewer, "the full picture", |rt| {
            rt.find("file-detail-picture").is_some() && !harness::shows(rt, "Loading image…")
        })
        .await;
        harness::press(&mut viewer, RuneKey::Escape, RuneMods::NONE);
        harness::settle(&mut viewer);
        assert_eq!(viewer.state.files.detail_id(), None);

        harness::click(&mut viewer, "files-drawer-toggle");
        harness::settle(&mut viewer);
        harness::click(&mut viewer, "files-view-all");
        assert!(viewer.state.files.library_open);
        drawn(&mut viewer, "the picture among the files", |rt| rt.find(&in_chat).is_some()).await;
        harness::click(&mut viewer, &in_chat);
        harness::settle(&mut viewer);
        harness::click(&mut viewer, "file-detail-show");
        harness::settle(&mut viewer);
        assert!(!viewer.state.files.library_open, "Show in chat goes back to the chat");
        server.abort();
    }

    /// A 640 by 240 green picture, as a screenshot is copied.
    fn green_png() -> rune::ClipboardImage {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(640, 240, image::Rgba([21, 215, 93, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        rune::ClipboardImage::from_png(png).expect("a PNG")
    }

    /// Frames until the window draws `what`.
    async fn drawn(rt: &mut Rt, what: &str, condition: impl Fn(&Rt) -> bool) {
        let wait = async {
            while !condition(rt) {
                rt.frame(DT);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(15), wait)
            .await
            .unwrap_or_else(|_| panic!("the window never drew {what}"));
    }

    /// Two people on a local server through the whole of a message's life:
    /// one writes it, edits it where it is and deletes it, and the other
    /// sees each step arrive.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_message_written_edited_and_deleted_reaches_the_other_person() {
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let path = root.path().to_owned();
        let server = tokio::spawn(async move {
            t7_server::serve(listener, &t7_server::config::Config::default(), Some(&path)).await.unwrap();
        });
        let client = |nickname: &str| {
            let mut settings = crate::settings::Settings::default();
            settings.status.muted = true;
            settings.status.deafened = true;
            let launch = super::super::Launch { nickname: Some(nickname.into()), address: address.clone() };
            harness::runtime(App::new(settings, Some(launch)), harness::LARGE)
        };
        let mut writer = client("Mira");
        let mut reader = client("Jules");
        until(&mut reader, |app| app.files.can_post()).await;
        until(&mut writer, |app| app.files.can_post()).await;
        let says = |words: &'static str| move |app: &App| app.tabs[1].lines.iter().any(|line| line.shown().0 == words);

        writer.update(|app: &mut App, _tx: &mut Tx| app.input.focused = true);
        writer.frame(DT);
        harness::type_text(&mut writer, "ranked at nine?");
        harness::press(&mut writer, RuneKey::Enter, RuneMods::NONE);
        until(&mut reader, says("ranked at nine?")).await;
        harness::settle(&mut reader);
        assert!(harness::shows(&reader, "ranked at nine?"), "the reader sees it");

        // Up in the empty message box edits the last message, in place.
        until(&mut writer, says("ranked at nine?")).await;
        harness::settle(&mut writer);
        harness::press(&mut writer, RuneKey::Up, RuneMods::NONE);
        assert!(writer.state.editing.is_some(), "Up edits your last message");
        harness::type_text(&mut writer, " or ten");
        harness::press(&mut writer, RuneKey::Enter, RuneMods::NONE);
        until(&mut reader, says("ranked at nine? or ten")).await;
        harness::settle(&mut reader);
        assert!(harness::shows(&reader, "ranked at nine? or ten"), "the reader sees the edit");
        assert!(harness::shows(&reader, "edited"), "marked as edited");

        // Emptying it asks to delete it; confirming takes it away for both.
        until(&mut writer, says("ranked at nine? or ten")).await;
        harness::settle(&mut writer);
        harness::press(&mut writer, RuneKey::Up, RuneMods::NONE);
        let typed = writer.state.editing.as_ref().map_or(0, |e| e.text.text.chars().count());
        for _ in 0..typed {
            harness::press(&mut writer, RuneKey::Backspace, RuneMods::NONE);
        }
        harness::press(&mut writer, RuneKey::Enter, RuneMods::NONE);
        harness::settle(&mut writer);
        assert!(writer.state.deleting.is_some(), "an emptied message asks to be deleted");
        harness::click(&mut writer, "dialog-delete-post-submit");
        let gone = |app: &App| !app.tabs[1].lines.iter().any(|line| line.shown().0.starts_with("ranked at nine"));
        until(&mut reader, gone).await;
        harness::settle(&mut reader);
        assert!(!harness::shows(&reader, "ranked at nine? or ten"), "and it leaves the reader's chat");
        server.abort();
    }

    #[test]
    fn outdent_removes_one_level_and_clamps_caret() {
        for (before, after) in
            [("a", "a"), (" a", "a"), ("  a", "a"), ("   a", "a"), ("    a", "a"), ("     a", " a"), ("\t  a", "  a")]
        {
            let mut edit = rune::TextEdit::new(before);
            edit.set_caret(before.len());
            outdent(&mut edit);
            assert_eq!(edit.text, after, "outdent({before:?})");
            assert_eq!(edit.focus, after.len(), "caret after outdent({before:?})");
        }

        let mut multi = rune::TextEdit::new("    top\n    mid\n    bot");
        multi.set_caret("    top\n    mi".len());
        outdent(&mut multi);
        assert_eq!(multi.text, "    top\nmid\n    bot");
        assert_eq!(multi.focus, "    top\nmi".len());

        let mut emoji = rune::TextEdit::new("🐈\n    hello");
        let line_start = "🐈\n".len();
        emoji.set_caret(line_start + 2);
        outdent(&mut emoji);
        assert_eq!(emoji.text, "🐈\nhello");
        assert_eq!(emoji.focus, line_start);

        let mut selected = rune::TextEdit::new("    hello world");
        selected.set_selection(6, 10);
        outdent(&mut selected);
        assert_eq!(selected.text, "heworld");
        assert_eq!(selected.focus, 2);
    }
}
