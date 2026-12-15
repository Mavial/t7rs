//! Kept chat on the client: loading pages of history into the tabs, and
//! sealing and opening private messages, which the server keeps but can't read.

use chrono::NaiveDateTime;
use t7_proto::identity::PairKey;
use t7_proto::model::ServerView;
use t7_proto::{C2S, ChannelId, Chat, ClientId, Content, Identity, Message, MessageId, TextTarget};

use super::App;
use super::chat::{Backlog, Line, LineKind, TabKind};
use super::posts::Post;
use crate::sounds::Sound;

pub(super) const CANT_SEAL: &str = "Couldn't seal that private message";
/// In place of a private message this identity can't open.
const UNREADABLE: &str = "This message can't be read: it was sealed for another identity.";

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
        let lines: Vec<Line> = messages.into_iter().map(|m| self.line(chat, m, None)).collect();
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
        let (tab, chat) = match target {
            TextTarget::Server => (0, Chat::Server),
            TextTarget::Channel if Some(channel) == view.my_channel() => (1, Chat::Channel(channel)),
            TextTarget::Channel => return,
            TextTarget::Client(to) => {
                let tab = self.private_tab(if from == my_id { to } else { from });
                let Some(peer) = self.tabs[tab].peer else { return };
                (tab, Chat::Private(peer))
            }
        };
        if self.tabs[tab].lines.iter().any(|line| line.message_id() == Some(message.id)) {
            return;
        }
        let line = self.line(chat, message, Some(chrono::Local::now().naive_local()));
        self.push_line(tab, line);
        if from != my_id && matches!(target, TextTarget::Client(_)) {
            self.sound(Sound::Message);
        }
    }

    pub(super) fn on_text_edited(&mut self, id: MessageId, content: &Content, by: Option<&str>) {
        let shown = self.tabs.iter().flat_map(|tab| &tab.lines).filter_map(Line::post).find(|post| post.id == id);
        let Some((chat, author)) = shown.map(|post| (post.chat, post.author)) else { return };
        let text = self.open(chat, author, content);
        for line in self.tabs.iter_mut().flat_map(|tab| &mut tab.lines) {
            if line.message_id() == Some(id) {
                line.edit(text.clone(), by.map(str::to_owned));
            }
        }
    }

    /// A line for a kept message in `chat`, shown as of `at`, or as of when it
    /// was sent.
    fn line(&self, chat: Chat, message: Message, at: Option<NaiveDateTime>) -> Line {
        let me = self.view.as_ref().and_then(ServerView::me).map(|c| c.identity);
        let text = self.open(chat, message.author, &message.content);
        let author = message.author;
        let post = Post { id: message.id, author, mine: Some(author) == me, chat, text: text.clone() };
        let at = at.unwrap_or_else(|| sent_at(message.sent_ms));
        let kind = LineKind::Msg { name: message.nickname, post };
        Line::new(at, kind, text).edited(message.edited)
    }

    /// What `content` says, opened if `author` sealed it in this private chat.
    fn open(&self, chat: Chat, author: Identity, content: &Content) -> String {
        match (content, chat) {
            (Content::Text(text), _) => text.clone(),
            (Content::Sealed(sealed), Chat::Private(peer)) => {
                self.pair_key(peer).and_then(|key| key.open(author, sealed)).unwrap_or_else(|| UNREADABLE.to_owned())
            }
            (Content::Sealed(_), _) => UNREADABLE.to_owned(),
        }
    }

    fn pair_key(&self, peer: Identity) -> Option<PairKey> {
        self.settings.identity_key.as_ref()?.pair_key(peer)
    }

    /// `text` sealed so that only this identity and `peer` can read it.
    pub(super) fn seal(&self, peer: Identity, text: &str) -> Option<Vec<u8>> {
        let key = self.settings.identity_key.as_ref()?;
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).ok()?;
        Some(key.pair_key(peer)?.seal(key.identity(), text, nonce))
    }
}

fn sent_at(ms: u64) -> NaiveDateTime {
    let at = chrono::DateTime::from_timestamp_millis(i64::try_from(ms).unwrap_or(i64::MAX)).unwrap_or_default();
    at.with_timezone(&chrono::Local).naive_local()
}
