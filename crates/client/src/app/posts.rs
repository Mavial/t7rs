//! Changing what was posted: editing chat messages and files in place, and
//! deleting them after a confirmation that shows what goes.

use rune::{El, PointerPress, Transition, Tx, col, el, row, text};
use rune_kit::{IconButtonVariant, Menu, TextArea, TextInput, context_menu};
use t7_proto::files::{ChannelFile, Command, FileId, NAME_BYTES, valid_name};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{C2S, Chat, Content, Identity, MessageId};

use super::App;
use super::chat::{Line, LineKind, Target};
use super::root::{DialogKind, Ui};
use super::shortcuts::{EDITOR, EDITOR_NAME};
use super::widgets;
use crate::icons;
use crate::theme::{self, CARD_RADIUS, RADIUS, kit, space};

/// A message the server keeps.
#[derive(Clone, Debug)]
pub(super) struct Post {
    pub(super) id: MessageId,
    pub(super) author: Identity,
    pub(super) mine: bool,
    pub(super) chat: Chat,
    /// As its author wrote it, opened if it was sealed. `None` when it was
    /// sealed for an identity this one isn't.
    pub(super) text: Option<String>,
}

impl Post {
    /// Where permissions to change it apply: `None` for a private message.
    pub(super) fn scope(&self) -> Option<Scope> {
        match self.chat {
            Chat::Server => Some(Scope::Server),
            Chat::Channel(channel) => Some(Scope::Channel(channel)),
            Chat::Private(_) => None,
        }
    }
}

/// What this client may offer to do to something posted. The server also
/// requires the author's role to be below yours for someone else's post.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Rights {
    pub(super) edit: bool,
    pub(super) delete: bool,
}

impl Rights {
    pub(super) fn of(view: &ServerView, mine: bool, scope: Option<Scope>) -> Self {
        let may = |perm| match scope.unwrap_or(Scope::Server) {
            Scope::Server => view.may(perm),
            Scope::Channel(channel) => view.may_in(channel, perm),
        };
        let manages = scope.is_some() && may(Perm::ManageMessages);
        Self { edit: mine && may(Perm::SendMessages) || manages, delete: mine || manages }
    }

    /// A message nobody here can read can still go, but not be edited.
    pub(super) fn of_post(view: &ServerView, post: &Post) -> Self {
        let rights = Self::of(view, post.mine, post.scope());
        Self { edit: rights.edit && post.text.is_some(), ..rights }
    }

    pub(super) fn of_file(view: &ServerView, file: &ChannelFile) -> Self {
        let mine = view.me().is_some_and(|me| me.identity == file.attachment.author);
        Self::of(view, mine, Some(Scope::Channel(file.channel)))
    }

    pub(super) fn any(self) -> bool {
        self.edit || self.delete
    }
}

#[derive(Clone, Copy)]
pub(super) enum Picked<'a> {
    Message(&'a Post),
    File(&'a ChannelFile),
}

pub(super) enum PostAction {
    Edit(Owned),
    Delete(Owned),
}

#[derive(Clone)]
pub(super) enum Owned {
    Message(Post),
    File(ChannelFile),
}

impl Owned {
    pub(super) fn is_message(&self, id: MessageId) -> bool {
        matches!(self, Self::Message(post) if post.id == id)
    }

    pub(super) fn is_file(&self, id: FileId) -> bool {
        matches!(self, Self::File(file) if file.attachment.key.id == id)
    }

    /// Whether `line` shows this post.
    pub(super) fn shown_by(&self, line: &Line) -> bool {
        match &line.kind {
            LineKind::Msg { post, .. } => self.is_message(post.id),
            LineKind::File(file) => self.is_file(file.attachment.key.id),
            LineKind::System | LineKind::Error => false,
        }
    }
}

impl Picked<'_> {
    fn noun(self) -> &'static str {
        match self {
            Self::Message(_) => "message",
            Self::File(_) => "file",
        }
    }
}

/// A post being changed in place: a message in the chat, or a file in the
/// chat or in its details.
pub(super) struct Editing {
    pub(super) target: Owned,
    /// The message, or the file's caption.
    pub(super) text: rune::TextEdit,
    /// The file's name; empty for a message.
    pub(super) name: rune::TextEdit,
    /// Brings the edited post into view when the editor first shows.
    pub(super) focus: bool,
}

impl Editing {
    pub(super) fn new(target: Owned) -> Self {
        let (text, name) = match &target {
            Owned::Message(post) => (post.text.clone().unwrap_or_default(), String::new()),
            Owned::File(file) => (file.attachment.caption.clone(), file.attachment.name.clone()),
        };
        let mut text = rune::TextEdit::new(text);
        text.focused = true;
        Self { target, text, name: rune::TextEdit::new(name), focus: true }
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.target, Owned::Message(_)) || valid_name(&self.name.text)
    }
}

/// The keys that end an edit, as named under the editor.
pub(super) struct EditKeys {
    pub(super) save: Option<String>,
    pub(super) cancel: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Outcome {
    Save,
    Cancel,
}

impl App {
    pub(super) fn act_on_post(&mut self, action: PostAction) {
        match action {
            PostAction::Edit(owned) => {
                self.input.focused = false;
                self.editing = Some(Editing::new(owned));
            }
            PostAction::Delete(owned) => self.deleting = Some(owned),
        }
    }

    /// The post `target` names in the open tab, as it is now.
    fn post_named(&self, target: Target) -> Option<Owned> {
        self.tabs[self.active_tab].lines.iter().find_map(|line| match (&line.kind, target) {
            (LineKind::Msg { post, .. }, Target::Message(id)) if post.id == id => Some(Owned::Message(post.clone())),
            (LineKind::File(file), Target::File(id)) if file.attachment.key.id == id => Some(Owned::File(file.clone())),
            _ => None,
        })
    }

    /// A toolbar button or menu entry pressed for `target`.
    fn act_on(&mut self, target: Target, edit: bool) {
        self.close_menu();
        if let Some(owned) = self.post_named(target) {
            self.act_on_post(if edit { PostAction::Edit(owned) } else { PostAction::Delete(owned) });
        }
    }

    /// Ends an edit in the chat, saved or not, and hands the keys back to
    /// the message box unless a question took them.
    pub(super) fn end_edit(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Save => self.save_edit(),
            Outcome::Cancel => self.editing = None,
        }
        if self.editing.is_none() && self.deleting.is_none() {
            self.input.focused = true;
        }
    }

    /// Deletes what the delete dialog shows, for everyone.
    fn delete_post(&mut self) {
        let Some(target) = self.deleting.take() else { return };
        self.net.send(match target {
            Owned::Message(post) => C2S::DeleteText { id: post.id },
            Owned::File(file) => C2S::Files(Command::Delete { id: file.attachment.key.id }),
        });
        self.input.focused = true;
    }

    /// Your newest message in the open tab that you may edit, opened for
    /// editing: Up in an empty message box.
    pub(super) fn edit_last_message(&mut self) -> bool {
        let Some(view) = &self.view else { return false };
        let post = self.tabs[self.active_tab].lines.iter().rev().find_map(|line| match &line.kind {
            LineKind::Msg { post, .. } if post.mine && Rights::of_post(view, post).edit => Some(post.clone()),
            _ => None,
        });
        post.map(|post| self.act_on_post(PostAction::Edit(Owned::Message(post)))).is_some()
    }

    /// Ends the edit and sends what changed. Emptying a message asks to
    /// delete it instead.
    pub(super) fn save_edit(&mut self) {
        if !self.editing.as_ref().is_some_and(Editing::ready) {
            return;
        }
        let Some(editing) = self.editing.take() else { return };
        let (text, name) = (editing.text.text.clone(), editing.name.text.clone());
        let target = editing.target;
        let message = match target {
            Owned::Message(post) => {
                if post.text.as_deref() == Some(text.as_str()) {
                    return;
                }
                if text.trim().is_empty() {
                    self.deleting = Some(Owned::Message(post));
                    return;
                }
                let content = match post.chat {
                    Chat::Private(peer) => self.seal(peer, &text).map(Content::Sealed),
                    Chat::Server | Chat::Channel(_) => Some(Content::Text(text)),
                };
                content.map(|content| C2S::EditText { id: post.id, content })
            }
            Owned::File(file) => {
                let a = &file.attachment;
                if a.name == name && a.caption == text {
                    return;
                }
                Some(C2S::Files(Command::Edit { id: a.key.id, name, caption: text }))
            }
        };
        match message {
            Some(message) => self.net.send(message),
            None => self.push(self.active_tab, LineKind::Error, super::history::CANT_SEAL),
        }
    }
}

/// The buttons that show over a post you may change while the pointer is on
/// it: astride its top edge, at the right.
pub(super) fn toolbar(key: &str, rights: Rights, picked: Picked<'_>, target: Target, lit: bool) -> El {
    let c = &kit().c;
    let noun = picked.noun();
    let button = |icon, verb: &str, edit: bool| {
        widgets::icon_button(icon, &format!("{verb} {noun}"))
            .help(verb)
            .variant(if edit { IconButtonVariant::Ghost } else { IconButtonVariant::GhostDanger })
            .side(TOOL)
            .on_press(move |app: &mut App| app.act_on(target, edit))
            .build(kit())
            .key(format!("{key}-{}", if edit { "edit" } else { "delete" }))
    };
    let tools = row()
        .key(format!("{key}-tools"))
        .pin(None, Some(-(TOOL / 2.0 + 2.0)), Some(space::MD), None)
        .padding(2.0)
        .gap(space::XXS)
        .radius(RADIUS + 2.0)
        .fill(c.layer_02)
        .border(1.0, c.border_base)
        .group_opacity(if lit { 1.0 } else { 0.0 }, 1.0)
        .children(rights.edit.then(|| button(&icons::EDIT, "Edit", true)))
        .children(rights.delete.then(|| button(&icons::TRASH, "Delete", false)));
    kit().elevate(tools, &kit().elevation.floating)
}

/// Edge of a toolbar button.
const TOOL: f32 = 26.0;

/// What a right click on a post offers.
pub(super) fn post_menu(
    key: String,
    face: El,
    at: Option<PointerPress>,
    rights: Rights,
    picked: Picked<'_>,
    target: Target,
) -> Menu {
    let noun = picked.noun();
    let edit = rights.edit.then(|| {
        widgets::menu_item(&format!("Edit {noun}"), &icons::EDIT, false)
            .key("menu-message-edit")
            .on_select(move |app: &mut App| app.act_on(target, true))
    });
    let delete = rights.delete.then(|| {
        widgets::menu_item(&format!("Delete {noun}…"), &icons::TRASH, true)
            .key("menu-message-delete")
            .on_select(move |app: &mut App| app.act_on(target, false))
    });
    let menu = context_menu(key, face, at).min_width(180.0).on_close(|app: &mut App| app.close_menu());
    [edit, delete].into_iter().flatten().fold(menu, Menu::item)
}

/// A post being changed where it is: its text (and a file's name), and
/// which keys save or cancel.
pub(super) fn editor(editing: &Editing, keys: &EditKeys) -> El {
    let c = &kit().c;
    let file = matches!(editing.target, Owned::File(_));
    let name = file.then(|| {
        let valid = valid_name(&editing.name.text);
        let field = TextInput::new(&editing.name)
            .label("File name")
            .max_len(NAME_BYTES)
            .invalid(!valid)
            .on_edit_opt(|app: &mut App| app.editing.as_mut().map(|e| &mut e.name))
            .build(kit())
            .key(EDITOR_NAME);
        let error =
            (!valid).then(|| text("That file name is not supported").font(theme::text().small).color(theme::red()));
        col()
            .gap(space::XS)
            .child(
                row()
                    .gap(space::MD)
                    .items_center()
                    .max_w(360.0)
                    .child(widgets::icon(&icons::FILE, 16.0, c.icon_muted))
                    .child(field.grow(1.0).min_w(0.0)),
            )
            .children(error)
    });
    let focused = editing.text.focused;
    let field = TextArea::new(&editing.text)
        .plain()
        .width(None)
        .auto_grow(1, 64)
        .max_height(240.0)
        .indent_with_tab(false)
        .max_len(t7_proto::MAX_TEXT_LEN * 4)
        .label(if file { "Message with the file" } else { "Message" })
        .placeholder(if file { "Add a message" } else { "" })
        .on_edit_opt(|app: &mut App| app.editing.as_mut().map(|e| &mut e.text))
        .on_input_paste(|app: &mut App, content: &rune::ClipboardContent, _tx: &mut Tx| {
            app.platform_paste(content, true)
        })
        .build(kit())
        .key(EDITOR);
    let field_box = col()
        .key("post-editor-box")
        .w_full()
        .radius(CARD_RADIUS)
        .fill(c.layer_01)
        .border(1.0, if focused { c.bg_accent } else { c.border_strong })
        .px(space::XS)
        .child(field);
    let shown = editing.focus.then(|| {
        el().key("post-editor-shown").on_mount(|app: &mut App, tx: &mut Tx| {
            if let Some(editing) = &mut app.editing {
                editing.focus = false;
                editing.text.focused = true;
                app.input.focused = false;
            }
            tx.scroll_into_view("post-edit");
        })
    });
    let link = |label: &str, outcome: Outcome| {
        text(label.to_owned())
            .font(theme::text().small)
            .color(c.text_accent)
            .key(format!("post-editor-{label}"))
            .role("link")
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .on_press(move |app: &mut App| app.end_edit(outcome))
    };
    let hint = |s: String| text(s).font(theme::text().small).color(c.text_faint);
    let mut keys_row = row().gap(space::XS).items_baseline();
    if let Some(cancel) = &keys.cancel {
        keys_row = keys_row.child(hint(format!("{cancel} to"))).child(link("cancel", Outcome::Cancel));
    }
    if keys.cancel.is_some() && keys.save.is_some() {
        keys_row = keys_row.child(hint("·".to_owned()).mx(space::XXS));
    }
    if let Some(save) = &keys.save {
        keys_row = keys_row.child(hint(format!("{save} to"))).child(link("save", Outcome::Save));
    }
    col()
        .key("post-edit")
        .w_full()
        .gap(space::SM)
        .py(space::XXS)
        .children(name)
        .child(field_box)
        .child(keys_row)
        .children(shown)
        .transition(Transition::opacity())
}

/// Asks before a post or file is deleted for everyone, showing what goes.
pub(super) fn delete_dialog(app: &App, ui: &mut Ui) {
    let Some(target) = &app.deleting else { return };
    let kind = DialogKind::DeletePost;
    let c = &kit().c;
    let (title, preview) = match target {
        Owned::Message(post) => {
            let name = app.tabs.iter().flat_map(|tab| &tab.lines).find_map(|line| match &line.kind {
                LineKind::Msg { name, post: shown } if shown.id == post.id => Some((name.as_str(), line.time.as_str())),
                _ => None,
            });
            let (name, time) = name.unwrap_or(("", ""));
            let said = post.text.clone().filter(|text| !text.trim().is_empty());
            let body = match said {
                Some(said) => text(said).font(theme::text().body).color(c.text_muted).wrap().max_lines(4),
                None => text("A sealed message").font(theme::text().body).color(c.text_faint),
            };
            let header = row()
                .gap(space::MD)
                .items_baseline()
                .child(text(name.to_owned()).font(theme::text().strong).color(theme::name_color(name)))
                .child(text(time.to_owned()).font(theme::text().tiny).color(c.text_faint));
            let said = col().grow(1.0).min_w(0.0).gap(space::XXS).child(header).child(body);
            ("Delete this message?", row().gap(10.0).items_start().child(widgets::avatar(name, 24.0)).child(said))
        }
        Owned::File(file) => {
            let a = &file.attachment;
            let row = row()
                .gap(space::MD)
                .items_center()
                .child(widgets::icon(&icons::FILE, 18.0, c.icon_muted))
                .child(text(a.name.clone()).font(theme::text().body).color(c.text_base).truncate().shrink().min_w(0.0))
                .child(text(super::files::size_label(a.size)).font(theme::text().small).color(c.text_faint));
            ("Delete this file?", col().child(row))
        }
    };
    let preview = preview
        .key("dialog-delete-post-preview")
        .w_full()
        .px(space::LG)
        .py(space::LG)
        .radius(CARD_RADIUS)
        .fill(c.layer_01);
    let delete = widgets::danger("Delete")
        .on_press(|app: &mut App| app.delete_post())
        .build(kit())
        .key(format!("{}-submit", kind.key()));
    widgets::dialog(kind, title)
        .description("It is removed from the server for everyone. You can't undo this.")
        .child(preview)
        .footer(widgets::footer([widgets::cancel(kind), delete]))
        .build(kit(), ui.layer);
}

#[cfg(test)]
mod tests {
    use t7_proto::S2C;
    use t7_proto::perms::{ChannelPerms, Permissions, Perms};

    use super::super::harness;
    use super::*;

    /// Whether the message on screen offers to edit it, and to delete it.
    fn offered(rt: &mut harness::Rt, id: u64) -> (bool, bool) {
        let key = widgets::key::message(id);
        assert!(rt.find(&key).is_some(), "message {id} is on screen");
        let button = |what| rt.find(&format!("{key}-{what}")).is_some();
        let by_hover = (button("edit"), button("delete"));
        harness::right_click(rt, &key);
        harness::settle(rt);
        let by_menu = (rt.find("menu-message-edit").is_some(), rt.find("menu-message-delete").is_some());
        assert_eq!(by_hover, by_menu, "a right click offers what the toolbar does");
        harness::press(rt, rune::Key::Escape, rune::Mods::NONE);
        harness::settle(rt);
        by_hover
    }

    /// Every set of the permissions that bear on it, for your own message
    /// and someone else's, in your channel, on the server and in private.
    /// Where the message isn't, you may do exactly what the set leaves out.
    #[test]
    fn you_may_change_your_own_messages_and_moderators_everyones() {
        use t7_proto::perms::Perm::{ManageMessages, SendMessages};
        const HERE: u32 = 2;
        const NONE: (bool, bool) = (false, false);
        let mut app = harness::connected();
        let message = |id, who: u8, chat| {
            let post = Post { id, author: Identity([who; 32]), mine: who == 1, chat, text: Some("hi".into()) };
            let name = if who == 1 { "Santi" } else { "Marta" };
            let at = chrono::Local::now().naive_local();
            Line::new(at, LineKind::Msg { name: name.into(), post }, "hi".into())
        };
        let chats = [Chat::Server, Chat::Channel(HERE), Chat::Private(Identity([2; 32]))];
        for (tab, chat) in app.tabs.iter_mut().zip(chats) {
            tab.lines = vec![message(100, 1, chat), message(200, 2, chat)];
        }
        app.shelf.folded.insert(HERE);
        let mut rt = harness::runtime(app, harness::LARGE);
        let all = [SendMessages, ManageMessages];
        for (server, here) in [(&all[..0], &all[..]), (&all[..1], &all[1..]), (&all[1..], &all[..1]), (&all, &all[..0])]
        {
            let channel = ChannelPerms { perms: Perms::of(here), rename: false };
            let permissions = Permissions { server: Perms::of(server), channels: [(HERE, channel)].into() };
            rt.update(move |app: &mut App, _| {
                app.view.as_mut().expect("connected").apply(&S2C::Permissions(permissions));
            });
            for (tab, may) in [server, here, server].into_iter().enumerate() {
                rt.update(move |app: &mut App, _| app.active_tab = tab);
                harness::settle(&mut rt);
                let private = tab == 2;
                let manages = !private && may.contains(&ManageMessages);
                let own = (may.contains(&SendMessages) || manages, true);
                let case = format!("tab {tab}, {server:?} on the server and {here:?} in the channel");
                assert_eq!(offered(&mut rt, 100), own, "your own: {case}");
                assert_eq!(offered(&mut rt, 200), if manages { (true, true) } else { NONE }, "Marta's: {case}");
            }
        }
    }

    #[test]
    fn a_message_is_edited_where_it_is() {
        use rune::{Key, Mods};
        let mut app = harness::connected();
        for minute in 0..30 {
            let at = chrono::Local::now().date_naive().and_hms_opt(20, minute, 0).unwrap();
            app.tabs[1].lines.push(Line::new(at, LineKind::System, "Someone joined Games".into()));
        }
        app.input.focused = true;
        let mut rt = harness::runtime(app, harness::SMALL);
        harness::settle(&mut rt);
        let sent = |rt: &harness::Rt| std::mem::take(&mut *rt.state.net.said.lock().unwrap());
        sent(&rt);

        harness::press(&mut rt, Key::Up, Mods::NONE);
        let editing = rt.state.editing.as_ref().expect("Up in an empty message box edits your last message");
        assert!(editing.target.is_message(2));
        // Frames as the window draws them: `settle` would end the reveal by
        // snapping the log back to its bottom, which only a test can do.
        for _ in 0..30 {
            rt.frame(harness::DT);
        }
        let ([_, top, _, height], [_, y, _, h]) = (harness::rect(&rt, "chat-scroll"), harness::rect(&rt, EDITOR));
        assert!(y >= top && y + h <= top + height, "scrolled into view: {y}+{h} in {top}+{height}");
        harness::type_text(&mut rt, "!");
        harness::press(&mut rt, Key::Enter, Mods::SHIFT);
        harness::type_text(&mut rt, "back soon");
        let text = rt.state.editing.as_ref().map(|e| e.text.text.as_str());
        assert_eq!(text, Some("two minutes, grabbing a drink!\nback soon"), "Shift-Enter adds a line");
        assert_eq!(sent(&rt), []);

        harness::press(&mut rt, Key::Enter, Mods::NONE);
        assert!(rt.state.editing.is_none(), "Enter saves");
        let content = Content::Text("two minutes, grabbing a drink!\nback soon".into());
        assert_eq!(sent(&rt), [C2S::EditText { id: 2, content }]);
        assert!(rt.state.input.text.is_empty(), "nothing went into the message box");

        harness::settle(&mut rt);
        harness::press(&mut rt, Key::Up, Mods::NONE);
        harness::settle(&mut rt);
        harness::type_text(&mut rt, " nope");
        harness::press(&mut rt, Key::Escape, Mods::NONE);
        assert!(rt.state.editing.is_none(), "Escape cancels");
        assert_eq!(sent(&rt), [], "and sends nothing");
        harness::settle(&mut rt);
        let focused = rt.elements().into_iter().find(|e| e.focused).map(|e| e.path);
        let composer = super::super::shortcuts::COMPOSER;
        assert!(focused.as_deref().is_some_and(|path| path.contains(composer)), "the message box has the keys again");
    }

    #[test]
    fn the_buttons_on_a_message_edit_and_delete_that_one() {
        let mut rt = harness::runtime(harness::connected(), harness::LARGE);
        harness::settle(&mut rt);
        harness::sent(&rt);
        let key = widgets::key::message(2);
        for close in ["dialog-delete-post-cancel", "dialog-delete-post-submit"] {
            harness::hover(&mut rt, &key);
            harness::click(&mut rt, &format!("{key}-delete"));
            harness::settle(&mut rt);
            assert_eq!(harness::sent(&rt), [], "nothing goes before you confirm");
            let shown = rt.elements().into_iter().filter(|e| e.path.contains("dialog-delete-post"));
            let shown: Vec<_> = shown.filter_map(|e| e.text).collect();
            for what in ["Santi", "two minutes, grabbing a drink"] {
                assert!(shown.iter().any(|text| text == what), "the question shows {what:?}: {shown:?}");
            }
            harness::click(&mut rt, close);
            harness::settle(&mut rt);
            let said = harness::sent(&rt);
            assert_eq!(said, if close.ends_with("submit") { vec![C2S::DeleteText { id: 2 }] } else { vec![] });
        }
        harness::hover(&mut rt, &key);
        harness::click(&mut rt, &format!("{key}-edit"));
        harness::settle(&mut rt);
        harness::type_text(&mut rt, "!");
        harness::press(&mut rt, rune::Key::Enter, rune::Mods::NONE);
        let content = Content::Text("two minutes, grabbing a drink!".into());
        assert_eq!(harness::sent(&rt), [C2S::EditText { id: 2, content }]);
    }

    #[test]
    fn a_file_gets_a_new_name_only_if_every_computer_can_save_it() {
        let app = harness::attachment_thread();
        // The newest, so it is in view.
        let Some(LineKind::File(file)) = app.tabs[1].lines.last().map(|line| &line.kind) else { panic!("a file") };
        let file = file.clone();
        let id = file.attachment.key.id;
        let mut rt = harness::runtime(app, harness::LARGE);
        harness::settle(&mut rt);
        rt.update(move |app: &mut App, _| app.editing = Some(Editing::new(Owned::File(file))));
        harness::settle(&mut rt);
        harness::sent(&rt);
        for (name, fine) in [("a/b.pdf", false), ("CON.pdf", false), ("", false), ("notes v2.pdf", true)] {
            harness::click(&mut rt, EDITOR_NAME);
            harness::press(&mut rt, rune::Key::Text("a".into()), rune::Mods::CMD);
            harness::press(&mut rt, rune::Key::Backspace, rune::Mods::NONE);
            harness::type_text(&mut rt, name);
            harness::settle(&mut rt);
            assert_eq!(harness::shows(&rt, "That file name is not supported"), !fine, "{name:?}");
            harness::press(&mut rt, rune::Key::Enter, rune::Mods::NONE);
            let edit = fine.then(|| C2S::Files(Command::Edit { id, name: name.to_owned(), caption: String::new() }));
            assert_eq!(harness::sent(&rt), Vec::from_iter(edit), "{name:?}");
        }
    }
}
