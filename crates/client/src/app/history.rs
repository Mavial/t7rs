//! Kept chat on the client: loading pages of history into the tabs, and
//! sealing and opening private messages, which the server keeps but can't read.

use chrono::NaiveDateTime;
use t7_proto::identity::IdentityKey;
use t7_proto::{C2S, ChannelId, Chat, ClientId, Content, Identity, Message, MessageId, TextTarget};

use super::App;
use super::chat::{Backlog, Line, LineKind, TabKind};
use super::posts::Post;
use crate::sounds::Sound;

pub(super) const CANT_SEAL: &str = "Couldn't seal that private message";
/// In place of a private message this identity can't open.
pub(super) const UNREADABLE: &str = "This message can't be read: it was sealed for another identity.";

impl App {
    fn chat_of(&self, tab: usize) -> Option<Chat> {
        match self.tabs.get(tab)?.kind {
            TabKind::Server => Some(Chat::Server),
            TabKind::Channel => self.view.as_ref()?.my_channel().map(Chat::Channel),
            TabKind::Private(_) => self.tabs[tab].peer.map(Chat::Private),
        }
    }

    fn tab_of(&self, chat: Chat) -> Option<usize> {
        match chat {
            Chat::Server => Some(0),
            Chat::Channel(channel) => (self.view.as_ref()?.my_channel() == Some(channel)).then_some(1),
            Chat::Private(peer) => {
                self.tabs.iter().position(|t| matches!(t.kind, TabKind::Private(_)) && t.peer == Some(peer))
            }
        }
    }

    /// Asks for `tab`'s newest messages, or with `older` those before the
    /// oldest it shows.
    pub(super) fn load_history(&mut self, tab: usize, older: bool) {
        let Some(chat) = self.chat_of(tab) else { return };
        let before = if older { self.tabs[tab].oldest_message() } else { None };
        if older && before.is_none() {
            return;
        }
        self.tabs[tab].backlog = Backlog::Loading;
        self.net.send(C2S::History { chat, before });
    }

    pub(super) fn on_history(&mut self, chat: Chat, before: Option<MessageId>, messages: Vec<Message>, more: bool) {
        let Some(index) = self.tab_of(chat) else { return };
        let lines: Vec<Line> = messages.into_iter().filter_map(|m| self.line(index, m, None)).collect();
        let tab = &mut self.tabs[index];
        if before.is_some() {
            tab.anchor = tab.oldest_message();
        }
        for line in lines {
            if tab.lines.iter().any(|shown| shown.message_id() == line.message_id()) {
                continue;
            }
            let at = tab.lines.partition_point(|shown| shown.at <= line.at);
            tab.lines.insert(at, line);
        }
        tab.backlog = if more { Backlog::Partial } else { Backlog::Complete };
    }

    /// A message as it arrives.
    pub(super) fn on_said(&mut self, from: ClientId, target: TextTarget, channel: ChannelId, message: Message) {
        let Some(view) = &self.view else { return };
        let my_id = view.my_id;
        let tab = match target {
            TextTarget::Server => 0,
            TextTarget::Channel if Some(channel) == view.my_channel() => 1,
            TextTarget::Channel => return,
            TextTarget::Client(to) => self.private_tab(if from == my_id { to } else { from }),
        };
        if self.tabs[tab].lines.iter().any(|line| line.message_id() == Some(message.id)) {
            return;
        }
        let Some(line) = self.line(tab, message, Some(chrono::Local::now().naive_local())) else { return };
        self.push_line(tab, line);
        if from != my_id && matches!(target, TextTarget::Client(_)) {
            self.sound(Sound::Message);
        }
    }

    /// Edits each line with this id, opened as that line's own chat and author
    /// allow. A line an honest server couldn't have sent this edit for stays
    /// as it was.
    pub(super) fn on_text_edited(&mut self, id: MessageId, content: &Content, by: Option<&str>) {
        let key = self.settings.identity_key.as_ref();
        for line in self.tabs.iter_mut().flat_map(|tab| &mut tab.lines) {
            let Some(post) = line.post().filter(|post| post.id == id) else { continue };
            if let Some(opened) = open(key, post.chat, post.author, content) {
                line.edit(opened.text(), by.map(str::to_owned));
            }
        }
    }

    /// A line for a kept message in `tab`, shown as of `at`, or as of when it
    /// was sent. `None` if an honest server couldn't have sent it there, or
    /// if its id is already shown in another chat or by someone else.
    fn line(&self, tab: usize, message: Message, at: Option<NaiveDateTime>) -> Option<Line> {
        let chat = self.chat_of(tab)?;
        let key = self.settings.identity_key.as_ref();
        let (id, author) = (message.id, message.author);
        let text = open(key, chat, author, &message.content)?.text();
        let shown = self.tabs.iter().flat_map(|tab| &tab.lines).filter_map(Line::post);
        if shown.filter(|post| post.id == id).any(|post| (post.chat, post.author) != (chat, author)) {
            tracing::warn!(id, ?chat, "not shown: its id is already shown in another chat or by someone else");
            return None;
        }
        let mine = key.map(IdentityKey::identity) == Some(author);
        let name = match chat {
            Chat::Private(_) if mine => self.settings.nickname.clone(),
            Chat::Private(_) => self.tabs[tab].title.clone(),
            Chat::Server | Chat::Channel(_) => message.nickname,
        };
        let shown = text.clone().unwrap_or_else(|| UNREADABLE.to_owned());
        let post = Post { id, author, mine, chat, text };
        let at = at.unwrap_or_else(|| sent_at(message.sent_ms));
        Some(Line::new(at, LineKind::Msg { name, post }, shown).edited(message.edited))
    }

    /// `text` sealed so that only this identity and `peer` can read it.
    pub(super) fn seal(&self, peer: Identity, text: &str) -> Option<Vec<u8>> {
        let key = self.settings.identity_key.as_ref()?;
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).ok()?;
        Some(key.pair_key(peer)?.seal(key.identity(), text, nonce))
    }
}

/// A kept message as this identity reads it.
enum Opened {
    Text(String),
    /// Sealed for an identity other than this one.
    Unreadable,
}

impl Opened {
    fn text(self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text),
            Self::Unreadable => None,
        }
    }
}

/// What `content` says as `author` wrote it in `chat`, to the holder of `key`.
/// `None` if an honest server couldn't have sent it: a private chat holds only
/// messages sealed by you or the person it is with.
fn open(key: Option<&IdentityKey>, chat: Chat, author: Identity, content: &Content) -> Option<Opened> {
    let Chat::Private(peer) = chat else {
        return Some(match content {
            Content::Text(text) => Opened::Text(text.clone()),
            Content::Sealed(_) => Opened::Unreadable,
        });
    };
    let Content::Sealed(sealed) = content else {
        tracing::warn!(%peer, "not shown: plain text in a private chat, which an honest server refuses");
        return None;
    };
    if author != peer && key.map(IdentityKey::identity) != Some(author) {
        tracing::warn!(%peer, %author, "not shown: a private message by neither of its two people");
        return None;
    }
    let text = key.and_then(|key| key.pair_key(peer)).and_then(|pair| pair.open(author, sealed));
    Some(text.map_or(Opened::Unreadable, Opened::Text))
}

fn sent_at(ms: u64) -> NaiveDateTime {
    let at = chrono::DateTime::from_timestamp_millis(i64::try_from(ms).unwrap_or(i64::MAX)).unwrap_or_default();
    at.with_timezone(&chrono::Local).naive_local()
}
