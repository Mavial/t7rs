//! Changing what was posted: editing chat messages and files in place, and
//! deleting them after a confirmation that shows what goes.

use t7_proto::files::{ChannelFile, Command, FileId, valid_name};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{C2S, Chat, Content, Identity, MessageId};

use super::App;
use super::chat::{Line, LineKind};
use super::root::{DialogKind, Ui};
use super::widgets;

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
    fn owned(self) -> Owned {
        match self {
            Self::Message(post) => Owned::Message(post.clone()),
            Self::File(file) => Owned::File(file.clone()),
        }
    }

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
    /// Puts the caret at the end of the text on the next frame.
    pub(super) focus: bool,
}

impl Editing {
    pub(super) fn new(target: Owned) -> Self {
        let (text, name) = match &target {
            Owned::Message(post) => (post.text.clone().unwrap_or_default(), String::new()),
            Owned::File(file) => (file.attachment.caption.clone(), file.attachment.name.clone()),
        };
        Self { target, text: rune::TextEdit::new(text), name: rune::TextEdit::new(name), focus: true }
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
            PostAction::Edit(owned) => self.editing = Some(Editing::new(owned)),
            PostAction::Delete(owned) => self.deleting = Some(owned),
        }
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

/// Asks before a post or file is deleted for everyone. U2 stub; S2 draws it.
pub(super) fn delete_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::DeletePost, "Delete this message?", None, ui);
}

#[cfg(test)]
mod tests {
    use t7_proto::perms::{ChannelPerms, Permissions, Perms};
    use t7_proto::{ChannelInfo, ChannelKind, ClientInfo, ClientStatus, Identity, ServerInfo, Speech};

    use super::*;

    const HERE: u32 = 1;

    fn view(server: &[Perm], here: &[Perm]) -> ServerView {
        let channel = ChannelInfo {
            id: HERE,
            parent: None,
            name: "Lobby".into(),
            topic: String::new(),
            max_clients: None,
            order: 0,
            temporary: false,
            has_password: false,
            default: true,
            owner: None,
            moderators: Vec::new(),
            kind: ChannelKind::Voice,
            overrides: Vec::new(),
        };
        let me = ClientInfo {
            id: 1,
            nickname: "me".into(),
            channel: HERE,
            status: ClientStatus::default(),
            role: None,
            identity: Identity([1; 32]),
            speech: Speech::Allowed,
            sharing: false,
        };
        let channels = [(HERE, ChannelPerms { perms: Perms::of(here), rename: false })].into();
        let permissions = Permissions { server: Perms::of(server), channels };
        let info = ServerInfo { name: "T7".into(), welcome: String::new(), max_clients: 8 };
        ServerView::new(1, info, vec![channel], vec![me], permissions)
    }

    #[test]
    fn rights_follow_authorship_and_manage_messages_where_it_was_posted() {
        let (here, server) = (Some(Scope::Channel(HERE)), Some(Scope::Server));
        let sender = view(&[Perm::SendMessages], &[Perm::SendMessages]);
        assert_eq!(Rights::of(&sender, true, here), Rights { edit: true, delete: true });
        assert_eq!(Rights::of(&sender, false, here), Rights::default());
        let muted = view(&[], &[]);
        assert_eq!(Rights::of(&muted, true, here), Rights { edit: false, delete: true }, "can't send, can delete");
        let manager = view(&[], &[Perm::ManageMessages]);
        assert_eq!(Rights::of(&manager, false, here), Rights { edit: true, delete: true });
        assert_eq!(Rights::of(&manager, false, server), Rights::default(), "only in that channel");
        let admin = view(&[Perm::ManageMessages], &[]);
        assert_eq!(Rights::of(&admin, false, None), Rights::default(), "private messages stay their authors'");
    }
}
