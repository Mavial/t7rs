//! The main pane on a server: a header with where you are and the chat tabs,
//! the shelf while people in your channel share their screens, the chat, and
//! the box you type in.

use chrono::{NaiveDate, NaiveDateTime, TimeDelta};
use rune::{El, col, el};
use t7_proto::files::ChannelFile;
use t7_proto::model::ServerView;
use t7_proto::{C2S, ClientId, Edited, Identity, MessageId, TextTarget};

use super::files::Files;
use super::markdown::Body;
use super::posts::{Picked, Post, Rights};
use super::root::Ui;
use super::widgets;
use super::{App, Conn};
use crate::theme::space;

pub(super) const MAX_LINES: usize = 1000;
const GROUP_GAP: TimeDelta = TimeDelta::minutes(5);
const TEXT_X: f32 = 44.0;

pub(super) enum LineKind {
    System,
    Error,
    Msg { name: String, post: Post },
    File(ChannelFile),
}

pub(super) struct Line {
    pub(super) at: NaiveDateTime,
    pub(super) time: String,
    pub(super) kind: LineKind,
    body: Body,
    /// "edited", or who edited it if not its author.
    edited: Option<String>,
}

impl Line {
    pub(super) fn new(at: NaiveDateTime, kind: LineKind, text: String) -> Self {
        let body = match &kind {
            LineKind::Msg { .. } => Body::parse(text),
            LineKind::File(file) => Body::parse(file.attachment.caption.clone()),
            _ => Body::plain(text),
        };
        Self { at, time: at.format("%H:%M").to_string(), kind, body, edited: None }
    }

    #[cfg(test)]
    pub(super) fn shown(&self) -> (&str, Option<&str>) {
        (&self.body.text, self.edited.as_deref())
    }

    pub(super) fn message_id(&self) -> Option<MessageId> {
        match &self.kind {
            LineKind::Msg { post, .. } => Some(post.id),
            _ => None,
        }
    }

    /// The message now says `text`, or can't be read when `None`.
    pub(super) fn edit(&mut self, text: Option<String>, by: Option<String>) {
        self.body = Body::parse(text.clone().unwrap_or_else(|| super::history::UNREADABLE.to_owned()));
        if let LineKind::Msg { post, .. } = &mut self.kind {
            post.text = text;
        }
        self.edited = Some(by.map_or_else(|| "edited".to_owned(), |by| format!("edited by {by}")));
    }

    pub(super) fn edited(mut self, edited: Edited) -> Self {
        self.edited = match edited {
            Edited::Never => None,
            Edited::ByAuthor => Some("edited".to_owned()),
            Edited::By(by) => Some(format!("edited by {by}")),
        };
        self
    }

    pub(super) fn post(&self) -> Option<&Post> {
        match &self.kind {
            LineKind::Msg { post, .. } => Some(post),
            _ => None,
        }
    }

    fn changeable(&self, view: &ServerView, files: &Files) -> Option<(Rights, Picked<'_>)> {
        let (rights, picked) = match &self.kind {
            LineKind::Msg { post, .. } => (Rights::of_post(view, post), Picked::Message(post)),
            LineKind::File(file) if files.reads(file.channel) => (Rights::of_file(view, file), Picked::File(file)),
            _ => return None,
        };
        rights.any().then_some((rights, picked))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum TabKind {
    Server,
    Channel,
    Private(ClientId),
}

pub(super) struct Tab {
    pub(super) kind: TabKind,
    pub(super) title: String,
    pub(super) lines: Vec<Line>,
    pub(super) unread: u32,
    /// Whom a private tab is with, also once they leave.
    pub(super) peer: Option<Identity>,
    pub(super) backlog: Backlog,
    /// Kept in view while older messages are added above it.
    pub(super) anchor: Option<MessageId>,
}

/// Whether the server has older messages for a tab than it shows.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) enum Backlog {
    #[default]
    Complete,
    Partial,
    Loading,
}

impl Tab {
    pub(super) fn new(kind: TabKind, title: &str, peer: Option<Identity>) -> Self {
        let (title, lines, anchor) = (title.to_owned(), Vec::new(), None);
        Self { kind, title, lines, unread: 0, peer, backlog: Backlog::Complete, anchor }
    }

    /// The oldest kept message this tab shows.
    pub(super) fn oldest_message(&self) -> Option<MessageId> {
        self.lines.iter().filter_map(Line::message_id).min()
    }

    fn label(&self) -> String {
        match self.kind {
            TabKind::Server => "Server".to_owned(),
            TabKind::Channel => format!("# {}", self.title),
            TabKind::Private(_) => format!("@ {}", self.title),
        }
    }
}

pub(super) fn base_tabs() -> Vec<Tab> {
    vec![Tab::new(TabKind::Server, "Server", None), Tab::new(TabKind::Channel, "Channel", None)]
}

pub(super) enum Entry<'a> {
    Day(NaiveDate),
    Said { name: &'a str, lines: &'a [Line] },
    Note(&'a Line),
}

impl LineKind {
    fn speaker(&self) -> Option<(Identity, &str)> {
        match self {
            Self::Msg { name, post } => Some((post.author, name)),
            Self::File(file) => Some((file.attachment.author, &file.attachment.nickname)),
            Self::System | Self::Error => None,
        }
    }
}

pub(super) fn entries(lines: &[Line]) -> impl Iterator<Item = Entry<'_>> {
    let mut i = 0;
    let mut day = None;
    std::iter::from_fn(move || {
        let line = lines.get(i)?;
        let date = line.at.date();
        if day != Some(date) {
            day = Some(date);
            return Some(Entry::Day(date));
        }
        let Some((speaker, name)) = line.kind.speaker() else {
            i += 1;
            return Some(Entry::Note(line));
        };
        let start = i;
        i += 1;
        while let Some(next) = lines.get(i)
            && next.kind.speaker() == Some((speaker, name))
            && lines[i - 1].body.link.is_none()
            && next.at.date() == date
            && next.at - lines[i - 1].at < GROUP_GAP
        {
            i += 1;
        }
        Some(Entry::Said { name, lines: &lines[start..i] })
    })
}

fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    match (today - day).num_days() {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => day.format("%A, %-d %B").to_string(),
    }
}

impl App {
    pub(super) fn open_private(&mut self, id: ClientId) {
        let idx = self.private_tab(id);
        self.active_tab = idx;
        self.tabs[idx].unread = 0;
        self.focus_input = true;
    }

    pub(super) fn send_chat(&mut self) {
        if !matches!(self.conn, Conn::Connected { .. }) || self.input.text.chars().count() > t7_proto::MAX_TEXT_LEN {
            return;
        }
        if self.tabs[self.active_tab].kind == TabKind::Channel && self.files.has_staged() {
            if self.files.queue_uploads(&self.input.text, &self.net) {
                self.input.clear();
            }
            return;
        }
        if self.input.text.trim().is_empty() {
            return;
        }
        let target = match self.tabs[self.active_tab].kind {
            TabKind::Server => TextTarget::Server,
            TabKind::Channel => TextTarget::Channel,
            TabKind::Private(to) => {
                let tab = self.active_tab;
                match self.tabs[tab].peer.and_then(|peer| self.seal(peer, &self.input.text)) {
                    Some(sealed) => self.net.send(C2S::SendSealed { to, sealed }),
                    None => return self.push(tab, LineKind::Error, super::history::CANT_SEAL),
                }
                return self.input.clear();
            }
        };
        let text = self.input.text.clone();
        self.input.clear();
        self.net.send(C2S::SendText { target, text });
    }

    pub(super) fn push(&mut self, tab: usize, kind: LineKind, text: impl Into<String>) {
        self.push_line(tab, Line::new(chrono::Local::now().naive_local(), kind, text.into()));
    }

    pub(super) fn push_line(&mut self, tab: usize, line: Line) {
        let t = &mut self.tabs[tab];
        t.lines.push(line);
        if trim_lines(&mut t.lines) && t.backlog == Backlog::Complete {
            t.backlog = Backlog::Partial;
        }
        if tab != self.active_tab {
            t.unread += 1;
        }
    }

    pub(super) fn private_tab(&mut self, id: ClientId) -> usize {
        if let Some(i) = self.tabs.iter().position(|t| t.kind == TabKind::Private(id)) {
            return i;
        }
        let client = self.view.as_ref().and_then(|v| v.clients.get(&id));
        let (title, peer) = client.map_or(("unknown", None), |c| (c.nickname.as_str(), Some(c.identity)));
        self.tabs.push(Tab::new(TabKind::Private(id), title, peer));
        let tab = self.tabs.len() - 1;
        self.load_history(tab, false);
        tab
    }

    fn close_tab(&mut self, idx: usize) {
        if matches!(self.tabs[idx].kind, TabKind::Private(_)) {
            self.tabs.remove(idx);
            if self.active_tab >= idx && self.active_tab > 0 {
                self.active_tab -= 1;
            }
        }
    }

    pub(super) fn sync_channel_tab_title(&mut self) {
        if let Some(ch) = self.view.as_ref().and_then(ServerView::my_channel) {
            self.tabs[1].title = self.channel_name(ch);
        }
    }
}

/// Drops the oldest lines past [`MAX_LINES`]; whether a kept message was among them.
pub(super) fn trim_lines(lines: &mut Vec<Line>) -> bool {
    if lines.len() <= MAX_LINES {
        return false;
    }
    lines.drain(..lines.len() - MAX_LINES).any(|line| line.message_id().is_some())
}

fn whereabouts(view: &ServerView, id: ClientId) -> String {
    let Some(c) = view.clients.get(&id) else { return "Offline".to_owned() };
    let channel = view.channels.get(&c.channel).map_or("?", |ch| ch.name.as_str());
    let mut parts = vec![format!("In {channel}")];
    if c.status.away {
        parts.push("away".to_owned());
    }
    if c.sharing {
        parts.push("sharing their screen".to_owned());
    }
    parts.join(" · ")
}

/// The tabs over the chat, or the library's title. U2 stub; S2 draws it.
pub(super) fn pane_header(_app: &App, _ui: &mut Ui) -> El {
    el().grow(1.0).padding(space::MD).child(widgets::stub("Chat tabs (S2)"))
}

/// The messages of the open tab. U2 stub; S2 draws it.
pub(super) fn chat_log(_app: &App, _ui: &mut Ui) -> El {
    col().grow(1.0).min_h(0.0).padding(space::MD).child(widgets::stub("Chat log (S2)"))
}

/// Where messages are written. U2 stub; S2 draws it.
pub(super) fn composer(_app: &App, _ui: &mut Ui) -> El {
    el().w_full().padding(space::MD).child(widgets::stub("Composer (S2)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap().and_hms_opt(hour, minute, 0).unwrap()
    }

    fn msg(from: u8, name: &str) -> LineKind {
        LineKind::Msg { name: name.into(), post: post(Identity([from; 32])) }
    }

    fn post(author: Identity) -> Post {
        Post { id: 0, author, mine: false, chat: t7_proto::Chat::Server, text: Some(String::new()) }
    }

    fn shape(lines: &[Line]) -> Vec<(&'static str, usize)> {
        entries(lines)
            .map(|e| match e {
                Entry::Day(_) => ("day", 0),
                Entry::Said { lines, .. } => ("said", lines.len()),
                Entry::Note(_) => ("note", 1),
            })
            .collect()
    }

    #[test]
    fn groups_one_persons_messages_in_a_row() {
        let lines = [
            Line::new(at(24, 20, 14), LineKind::System, "You joined Games".into()),
            Line::new(at(24, 20, 14), msg(2, "Marta"), "hey!".into()),
            Line::new(at(24, 20, 15), msg(3, "Kenji"), "my mic is acting up".into()),
            Line::new(at(24, 20, 15), msg(3, "Kenji"), "can someone check?".into()),
            Line::new(at(24, 20, 16), LineKind::Error, "Couldn't open the microphone".into()),
            Line::new(at(24, 20, 17), msg(3, "Kenji"), "back".into()),
        ];
        assert_eq!(shape(&lines), [("day", 0), ("note", 1), ("said", 1), ("said", 2), ("note", 1), ("said", 1)]);
    }

    #[test]
    fn groups_text_and_attachments_by_identity() {
        use t7_proto::files::{Attachment, Cursor};
        let at = at(24, 20, 14);
        let file = |author| {
            Line::new(
                at,
                LineKind::File(ChannelFile {
                    channel: 1,
                    attachment: Attachment {
                        key: Cursor { posted_ms: 0, id: [0; 16] },
                        author,
                        nickname: "Marta".into(),
                        name: "photo.png".into(),
                        size: 1,
                        caption: String::new(),
                    },
                }),
                String::new(),
            )
        };
        let author = Identity([7; 32]);
        let text = LineKind::Msg { name: "Marta".into(), post: post(author) };
        let lines = [Line::new(at, text, "Here it is".into()), file(author), file(Identity([8; 32]))];
        assert_eq!(shape(&lines), [("day", 0), ("said", 2), ("said", 1)]);
    }

    #[test]
    fn a_pause_or_a_new_day_starts_a_new_group() {
        let lines = [
            Line::new(at(23, 23, 50), msg(2, "Marta"), "late".into()),
            Line::new(at(23, 23, 52), msg(2, "Marta"), "still here".into()),
            Line::new(at(23, 23, 58), msg(2, "Marta"), "after a pause".into()),
            Line::new(at(24, 0, 1), msg(2, "Marta"), "past midnight".into()),
        ];
        assert_eq!(shape(&lines), [("day", 0), ("said", 2), ("said", 1), ("day", 0), ("said", 1)]);
    }

    #[test]
    fn days_read_as_people_say_them() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(day_label(today.pred_opt().unwrap(), today), "Yesterday");
        assert_eq!(day_label(NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(), today), "Friday, 20 November");
    }
}
