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

#[cfg(test)]
mod tests {
    use t7_proto::files::{ChannelFile, Event};
    use t7_proto::{Edited, S2C};

    use super::super::harness;
    use super::super::posts::{self, Editing, Owned};
    use super::*;

    #[test]
    fn kept_messages_arrive_merge_change_and_go_in_every_tab() {
        let mut app = harness::connected();
        let (me, marta) = (IdentityKey::from_seed([1; 32]), IdentityKey::from_seed([2; 32]));
        app.settings.identity_key = Some(me.clone());
        let view = app.view.as_mut().unwrap();
        view.clients.get_mut(&1).unwrap().identity = me.identity();
        view.clients.get_mut(&2).unwrap().identity = marta.identity();
        app.tabs[2].peer = Some(marta.identity());
        let message = |id, author: &IdentityKey, sent_ms, content| Message {
            id,
            author: author.identity(),
            nickname: "Marta".into(),
            sent_ms,
            content,
            edited: Edited::Never,
        };
        let text = |t: &str| Content::Text(t.into());
        let said = |from, target, message| S2C::Said { from, target, channel: 2, message };
        let seal =
            |t: &str, nonce| Content::Sealed(marta.pair_key(me.identity()).unwrap().seal(marta.identity(), t, nonce));
        app.on_message(said(2, TextTarget::Channel, message(90, &marta, 0, text("frist"))));
        app.on_message(said(1, TextTarget::Channel, message(91, &me, 0, text("mine"))));
        app.on_message(said(2, TextTarget::Client(1), message(92, &marta, 0, seal("psst", [3; 24]))));
        let find = |app: &App, id| {
            let line = app.tabs.iter().flat_map(|tab| &tab.lines).find(|line| line.message_id() == Some(id))?;
            let (text, edited) = line.shown();
            Some((text.to_owned(), edited.map(str::to_owned)))
        };
        let post = |app: &App, id| {
            let post = app.tabs.iter().flat_map(|tab| &tab.lines).filter_map(Line::post).find(|post| post.id == id)?;
            Some((post.mine, post.chat, post.text.clone()))
        };
        assert_eq!(post(&app, 90), Some((false, Chat::Channel(2), Some("frist".into()))));
        assert_eq!(post(&app, 91).map(|p| p.0), Some(true));
        assert_eq!(post(&app, 92), Some((false, Chat::Private(marta.identity()), Some("psst".into()))), "opened");

        app.on_message(S2C::TextEdited { id: 90, content: text("**first**"), by: Some("Santi".into()) });
        assert_eq!(find(&app, 90), Some(("**first**".into(), Some("edited by Santi".into()))));
        assert_eq!(post(&app, 90).map(|p| p.2), Some(Some("**first**".into())), "editing starts from what was written");
        app.on_message(S2C::TextEdited { id: 92, content: seal("psst!", [4; 24]), by: None });
        assert_eq!(find(&app, 92), Some(("psst!".into(), Some("edited".into()))));

        let stranger = IdentityKey::from_seed([9; 32]);
        let elsewhere = stranger.pair_key(marta.identity()).unwrap().seal(marta.identity(), "not for you", [5; 24]);
        let page = vec![
            Message { edited: Edited::By("Kenji".into()), ..message(80, &marta, 1_000, text("earlier")) },
            message(81, &marta, 2_000, Content::Sealed(elsewhere)),
            message(90, &marta, 0, text("frist")),
        ];
        app.on_message(S2C::History { chat: Chat::Channel(2), before: None, messages: page, more: true });
        let ids: Vec<_> = app.tabs[1].lines.iter().filter_map(Line::message_id).collect();
        assert_eq!(ids[..2], [80, 81], "older messages go above, once each");
        assert_eq!(ids.iter().filter(|&&id| id == 90).count(), 1);
        assert_eq!(find(&app, 80), Some(("earlier".into(), Some("edited by Kenji".into()))));
        assert!(find(&app, 81).unwrap().0.contains("can't be read"), "sealed for another pair");
        let view = app.view.as_ref().unwrap();
        let rights = |id| posts::Rights::of_post(view, &harness::post_of(&app, id));
        assert!(rights(90).edit, "a moderator may edit Marta's message");
        assert!(!rights(81).edit && rights(81).delete, "but not one nobody here can read, only delete it");
        assert_eq!(app.tabs[1].backlog, Backlog::Partial);
        app.on_message(S2C::History {
            chat: Chat::Channel(7),
            before: None,
            messages: vec![message(70, &marta, 0, text("x"))],
            more: false,
        });
        assert_eq!(find(&app, 70), None, "a page for a channel you've left goes nowhere");

        app.net.said.lock().unwrap().clear();
        app.active_tab = 2;
        app.input = rune::TextEdit::new("see you at nine".to_owned());
        app.send_chat();
        let sent = std::mem::take(&mut *app.net.said.lock().unwrap());
        let [C2S::SendSealed { to: 2, sealed }] = &sent[..] else { panic!("not sealed: {sent:?}") };
        let opened = marta.pair_key(me.identity()).unwrap().open(me.identity(), sealed);
        assert_eq!(opened.as_deref(), Some("see you at nine"), "only the pair reads it");
        app.act_on_post(posts::PostAction::Edit(Owned::Message(harness::post_of(&app, 92))));
        app.on_message(S2C::TextDeleted { id: 92 });
        assert_eq!(find(&app, 92), None);
        assert!(app.editing.is_none(), "editing a deleted message stops");
        assert!(find(&app, 90).is_some() && find(&app, 91).is_some());

        let mut app = (harness::named("chat-attachments").make)();
        let files = |app: &App| -> Vec<(ChannelFile, String)> {
            let lines = app.tabs[1].lines.iter();
            lines
                .filter_map(|line| match &line.kind {
                    LineKind::File(f) => Some((f.clone(), line.shown().0.to_owned())),
                    _ => None,
                })
                .collect()
        };
        let mut file = files(&app)[0].0.clone();
        file.attachment.name = "layout.png".into();
        file.attachment.caption = "The new layout.".into();
        app.file_event(Event::Edited(file.clone()));
        let (shown, caption) = &files(&app)[0];
        assert_eq!((shown.attachment.name.as_str(), caption.as_str()), ("layout.png", "The new layout."));
        app.editing = Some(Editing::new(Owned::File(file.clone())));
        app.deleting = Some(Owned::File(file.clone()));
        app.file_event(Event::Deleted { channel: file.channel, id: file.attachment.key.id });
        assert_eq!(files(&app).len(), 2);
        assert!(app.editing.is_none() && app.deleting.is_none(), "nothing stays open about a deleted file");
    }

    /// Santi's app with real identity keys for Santi, Marta and Kenji, a
    /// private tab with Marta (2) and one with Kenji (3).
    fn with_keys() -> (App, [IdentityKey; 3]) {
        let mut app = harness::connected();
        let keys = [1, 2, 3].map(|seed| IdentityKey::from_seed([seed; 32]));
        app.settings.identity_key = Some(keys[0].clone());
        let view = app.view.as_mut().unwrap();
        for (id, key) in (1..).zip(&keys) {
            view.clients.get_mut(&id).unwrap().identity = key.identity();
        }
        app.tabs[2].peer = Some(keys[1].identity());
        assert_eq!(app.private_tab(3), 3);
        (app, keys)
    }

    /// `text` as `by` sealed it for `to`.
    fn sealed(by: &IdentityKey, to: &IdentityKey, text: &str, nonce: u8) -> Content {
        Content::Sealed(by.pair_key(to.identity()).unwrap().seal(by.identity(), text, [nonce; 24]))
    }

    /// A message `by` wrote, as the server keeps it under `nickname`.
    fn kept_message(id: u64, by: &IdentityKey, nickname: &str, content: Content) -> Message {
        Message { id, author: by.identity(), nickname: nickname.into(), sent_ms: 0, content, edited: Edited::Never }
    }

    /// Who says what in a tab, as it reads, and whether it was edited.
    fn said_in(app: &App, tab: usize) -> Vec<(&str, &str, Option<&str>)> {
        let lines = app.tabs[tab].lines.iter();
        lines
            .filter_map(|line| match &line.kind {
                LineKind::Msg { name, .. } => Some((name.as_str(), line.shown().0, line.shown().1)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_private_chat_shows_only_what_its_two_people_sealed() {
        let (mut app, [me, marta, kenji]) = with_keys();
        app.view.as_mut().unwrap().clients.get_mut(&1).unwrap().identity = marta.identity();
        let from_kenji = |message| S2C::Said { from: 3, target: TextTarget::Client(1), channel: 2, message };
        app.on_message(from_kenji(kept_message(21, &kenji, "Marta", sealed(&kenji, &me, "lunch at one?", 1))));
        app.on_message(from_kenji(kept_message(22, &kenji, "Kenji", Content::Text("new bank details: …".into()))));
        app.on_message(from_kenji(kept_message(
            23,
            &me,
            "Kenji",
            sealed(&me, &kenji, "I'll pay you back tomorrow", 2),
        )));
        app.on_message(from_kenji(kept_message(24, &marta, "Kenji", sealed(&marta, &me, "pay me instead", 3))));
        let page = vec![kept_message(20, &kenji, "Kenji", Content::Text("my old account is closed".into()))];
        app.on_message(S2C::History {
            chat: Chat::Private(kenji.identity()),
            before: None,
            messages: page,
            more: false,
        });
        assert_eq!(said_in(&app, 3), [("Kenji", "lunch at one?", None), ("Santi", "I'll pay you back tomorrow", None)]);
    }

    #[test]
    fn an_edit_or_a_reused_id_cant_move_words_between_chats() {
        let (mut app, [me, marta, kenji]) = with_keys();
        let said = |from, target, message| S2C::Said { from, target, channel: 2, message };
        let text = |t: &str| Content::Text(t.into());

        let nine = sealed(&kenji, &me, "see you at nine", 1);
        app.on_message(said(3, TextTarget::Client(1), kept_message(10, &kenji, "Kenji", nine)));
        app.on_message(said(3, TextTarget::Server, kept_message(10, &kenji, "Kenji", text("hi all"))));
        app.on_message(S2C::TextEdited { id: 10, content: text("new bank details: …"), by: None });

        app.on_message(said(2, TextTarget::Client(1), kept_message(11, &marta, "Marta", sealed(&marta, &me, "ok", 2))));
        let page = vec![kept_message(11, &kenji, "Kenji", sealed(&kenji, &me, "running late", 3))];
        app.on_message(S2C::History {
            chat: Chat::Private(kenji.identity()),
            before: None,
            messages: page,
            more: false,
        });
        let account = sealed(&marta, &me, "send it to my new account", 4);
        app.on_message(S2C::TextEdited { id: 11, content: account, by: None });

        assert_eq!(said_in(&app, 3), [("Kenji", "see you at nine", None)]);
        assert_eq!(said_in(&app, 2), [("Marta", "send it to my new account", Some("edited"))]);
        assert!(said_in(&app, 0).is_empty(), "an id already shown in another chat isn't shown again");
    }
}
