//! The main pane on a server: a header with where you are and the chat tabs,
//! the shelf while people in your channel share their screens, the chat, and
//! the box you type in.

use chrono::{NaiveDate, NaiveDateTime, TimeDelta};
use rune::{
    ClipboardContent, El, Key, KeyEvent, Mods, PointerPress, ScrollSpec, TextStyle, Transition, Tx, col, el, row, text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, TextArea, context_menu};
use t7_proto::files::{ChannelFile, FileId};
use t7_proto::model::ServerView;
use t7_proto::{C2S, ChannelKind, ClientId, Edited, Identity, MessageId, TextTarget};

use super::files::{self, Files};
use super::markdown::{self, Body};
use super::posts::{self, EditKeys, Picked, Post, Rights};
use super::root::Ui;
use super::shortcuts::{COMPOSER, SEND_BUTTON};
use super::widgets;
use super::{App, Conn};
use crate::bindings::{Action, Binding};
use crate::icons::Icon;
use crate::theme::{self, HEADER_H, RADIUS, kit, space};

pub(super) const MAX_LINES: usize = 1000;
const GROUP_GAP: TimeDelta = TimeDelta::minutes(5);
/// Where a message's text starts, right of its sender's picture.
const TEXT_X: f32 = 44.0;
/// The chat's margin on either side.
const PAD_X: f32 = 20.0;
/// A sender's name, and the open tab's in the header.
const NAME: TextStyle = TextStyle::new(14.0, 500.0).lh(19.0);
/// Tab labels and the header's aside.
const ASIDE: TextStyle = TextStyle::new(12.5, 400.0).lh(16.0);
/// Joins, leaves and errors in the chat.
const NOTE: TextStyle = TextStyle::new(12.5, 400.0).lh(17.0);
/// A message sealed for someone else.
const UNREADABLE: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);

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
        self.open_tab(idx);
    }

    /// Shows tab `i`, with the keys in its message box.
    fn open_tab(&mut self, i: usize) {
        self.active_tab = i;
        self.tabs[i].unread = 0;
        self.input.focused = true;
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

/// The tabs over the chat, or the library's title.
pub(super) fn pane_header(app: &App, ui: &mut Ui) -> El {
    let header = row().key("pane-header").grow(1.0).min_w(0.0).h(HEADER_H).pl(PAD_X).gap(space::LG).items_center();
    if app.files.library_open {
        return header.child(widgets::heading("All files"));
    }
    header.child(title(app, ui)).child(tabs(app, ui))
}

/// Where the open tab is: the channel and its topic, or the person and where they are.
fn title(app: &App, ui: &Ui) -> El {
    let c = &kit().c;
    let place = row().key("pane-title").grow(1.0).min_w(0.0).gap(space::MD).items_center().clip_x();
    let Some(view) = app.shown_view() else { return place };
    let tab = &app.tabs[app.active_tab];
    let (lead, name, aside) = match tab.kind {
        TabKind::Private(id) => (widgets::avatar(&tab.title, 22.0), tab.title.clone(), whereabouts(view, id)),
        TabKind::Server | TabKind::Channel => {
            let channel = view.my_channel().and_then(|id| view.channels.get(&id));
            let lobby = channel.is_some_and(|ch| ch.kind == ChannelKind::Lobby);
            let icon = if lobby { Icon::SpeakerPlus } else { Icon::Speaker };
            let topic = channel.map_or_else(String::new, |ch| ch.topic.clone());
            (widgets::icon(icon, 16.0, c.text_accent), app.tabs[1].title.clone(), topic)
        }
    };
    // The aside gives way first and leaves once too little of it would show; the name
    // truncates only after that. Room is read from the last frame's layout.
    let room = match (ui.cx.layout("pane-title"), ui.cx.layout("pane-title-name")) {
        (Some([_, _, title, _]), Some([_, _, name, _])) => title - name - 16.0 - 2.0 * space::MD,
        _ => f32::INFINITY,
    };
    let name = text(name).font(NAME).color(c.text_base).truncate().shrink_by(0.01).min_w(0.0);
    let place = place.child(lead).child(name.key("pane-title-name"));
    match aside {
        aside if aside.is_empty() => place,
        // Hidden for room, it still shows on hover.
        aside if room < 48.0 => place.help(aside),
        aside => place.child(text(aside).font(ASIDE).color(c.text_faint).truncate().shrink().min_w(0.0).ml(space::XXS)),
    }
}

/// The chat tabs: the server, your channel, and each private chat.
fn tabs(app: &App, ui: &mut Ui) -> El {
    let strip = row().key("chat-tabs").gap(space::XXS).items_center().pr(space::LG);
    // Each tab enters and leaves inside a box keyed by whom it's for, so
    // closing one never animates its neighbour, whose `tab-{i}` shifts down.
    let tabs = app.tabs.iter().enumerate().map(|(i, tab)| {
        let whom = match tab.kind {
            TabKind::Server => "server".to_owned(),
            TabKind::Channel => "channel".to_owned(),
            TabKind::Private(id) => format!("private-{id}"),
        };
        row()
            .key(format!("chat-tab-{whom}"))
            .transition(Transition::scale(0.9).combined(Transition::opacity()))
            .child(tab_button(app, ui, i, tab))
    });
    row().key("chat-tabs-scroll").shrink().min_w(0.0).scroll_x().child(strip.children(tabs))
}

fn tab_button(app: &App, ui: &mut Ui, i: usize, tab: &Tab) -> El {
    let c = &kit().c;
    let active = i == app.active_tab;
    let private = matches!(tab.kind, TabKind::Private(_));
    let label = text(tab.label()).font(ASIDE).color(if active { c.text_base } else { c.text_muted });
    let unread = (tab.unread > 0 && !active).then(|| unread_pill(tab.unread));
    let close = (private && active).then(|| {
        widgets::icon_button(Icon::Cross, "Close")
            .side(18.0)
            .on_press(move |app: &mut App| app.close_tab(i))
            .build(kit())
            .key(format!("tab-{i}-close"))
    });
    let fill = if active { c.layer_03 } else { c.layer_03.alpha(0.0) };
    let button = row()
        .key(format!("tab-{i}"))
        .h(28.0)
        .pl(10.0)
        .pr(if close.is_some() { space::XS } else { 10.0 })
        .gap(space::SM)
        .items_center()
        .radius(RADIUS)
        .fill(fill)
        .hover_fill(if active { c.layer_03 } else { c.layer_02 })
        .role("tab")
        .label(tab.label())
        .on_press(move |app: &mut App| app.open_tab(i))
        .child(label)
        .children(unread)
        .children(close);
    if !private {
        return button;
    }
    let button = button.on_middle_press(move |app: &mut App| app.close_tab(i)).on_secondary_press(
        move |app: &mut App, press: PointerPress, _tx: &mut Tx| app.open_menu(format!("menu-tab-{i}"), Some(press)),
    );
    let key = format!("menu-tab-{i}");
    let at = app.menu(&key).map(|menu| menu.at);
    context_menu(key, button, at.flatten())
        .item(widgets::menu_item("Close", Icon::Cross, false).key(format!("menu-tab-{i}-close")).on_select(
            move |app: &mut App| {
                app.close_menu();
                app.close_tab(i);
            },
        ))
        .on_close(|app: &mut App| app.close_menu())
        .build(kit(), ui.layer)
}

/// How many messages wait in a tab, as a small accent pill.
fn unread_pill(count: u32) -> El {
    let label = if count > 99 { "99+".to_owned() } else { count.to_string() };
    row()
        .h(15.0)
        .min_w(15.0)
        .px(4.0)
        .radius(7.5)
        .fill(kit().c.bg_accent)
        .center()
        .child(text(label).font(TextStyle::new(10.5, 600.0).lh(12.0)).color(theme::on_accent()))
}

/// The messages of the open tab.
pub(super) fn chat_log(app: &App, ui: &mut Ui) -> El {
    let tab = &app.tabs[app.active_tab];
    let log = col().key("chat-log").grow(1.0).min_h(0.0).w_full();
    // Comings and goings alone leave the hint up; what went wrong has to show.
    let quiet = tab.lines.iter().all(|line| matches!(line.kind, LineKind::System));
    if tab.kind != TabKind::Server && quiet && tab.backlog == Backlog::Complete {
        return log.child(empty_chat(tab));
    }
    let today = chrono::Local::now().date_naive();
    let bindings = &app.settings.bindings;
    let key = |action| bindings.get(action, None).map(Binding::label);
    let keys = EditKeys { save: key(Action::SendChat), cancel: key(Action::DismissDialog) };
    let mut rows = col()
        .key(format!("chat-{}", tab_key(tab.kind)))
        .w_full()
        .px(PAD_X)
        .pt(space::MD)
        .pb(space::LG)
        .mount_whole()
        .children(earlier(tab.backlog));
    for entry in entries(&tab.lines) {
        rows = rows.child(match entry {
            Entry::Day(day) => day_separator(day_label(day, today)),
            Entry::Said { name, lines } => said(app, ui, name, lines, &keys),
            Entry::Note(line) => note(line),
        });
    }
    // Older messages came in above: keep the one that was first in view.
    if let Some(anchor) = tab.anchor.filter(|_| tab.backlog != Backlog::Loading) {
        let anchor_key = widgets::key::message(anchor);
        rows = rows.child(el().key(format!("chat-anchor-{anchor}")).on_mount(move |app: &mut App, tx: &mut Tx| {
            tx.scroll_into_view(anchor_key.clone());
            for tab in &mut app.tabs {
                tab.anchor = None;
            }
        }));
    }
    log.child(col().key("chat-scroll").grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::stick_bottom()).child(rows))
}

fn tab_key(kind: TabKind) -> String {
    match kind {
        TabKind::Server => "server".to_owned(),
        TabKind::Channel => "channel".to_owned(),
        TabKind::Private(id) => format!("private-{id}"),
    }
}

/// A tab nobody has written in yet.
fn empty_chat(tab: &Tab) -> El {
    let c = &kit().c;
    let (title, note) = match tab.kind {
        TabKind::Private(_) => (
            format!("No messages with {} yet.", tab.title),
            "Messages here are sealed before they leave your computer.",
        ),
        _ => (format!("No messages in #{} yet.", tab.title), "Messages here are seen by everyone in the channel."),
    };
    col()
        .key(format!("chat-empty-{}", tab_key(tab.kind)))
        .grow(1.0)
        .w_full()
        .center()
        .gap(space::SM)
        .padding(space::XXL)
        .child(widgets::icon(Icon::Chat, 28.0, c.icon_faint).mb(space::XS))
        .child(text(title).font(NAME).color(c.text_muted))
        .child(text(note.to_owned()).font(ASIDE).color(c.text_faint))
        .transition(Transition::offset(0.0, 6.0).combined(Transition::opacity()))
}

/// A way to older messages above the chat, if the server has any.
fn earlier(backlog: Backlog) -> Option<El> {
    if backlog == Backlog::Complete {
        return None;
    }
    let loading = backlog == Backlog::Loading;
    let label = if loading { "Loading earlier messages…" } else { "Load earlier messages" };
    let button = widgets::secondary(label)
        .control_size(ControlSize::Small)
        .disabled(loading)
        .on_press(|app: &mut App| app.load_history(app.active_tab, true))
        .build(kit())
        .key("chat-earlier");
    Some(row().w_full().justify_center().pt(space::XS).pb(space::MD).child(button))
}

fn day_separator(label: String) -> El {
    let c = &kit().c;
    let rule = || el().grow(1.0).h(1.0).fill(c.border_base);
    row()
        .key(format!("day-{label}"))
        .w_full()
        .h(30.0)
        .gap(10.0)
        .items_center()
        .child(rule())
        .child(text(label).font(theme::text().tiny).color(c.text_faint))
        .child(rule())
}

/// A system line or an error, with its time.
fn note(line: &Line) -> El {
    let color = if matches!(line.kind, LineKind::Error) { theme::red() } else { kit().c.text_faint };
    row()
        .w_full()
        .pl(TEXT_X)
        .py(space::XXS)
        .child(
            text(format!("{} · {}", line.body.text, line.time))
                .font(NOTE)
                .color(color)
                .wrap()
                .selectable(true)
                .grow(1.0)
                .min_w(0.0),
        )
        .transition(arrival())
}

/// How a message, a note or a run of them comes into the chat.
fn arrival() -> Transition {
    Transition::asymmetric(Transition::offset(0.0, 8.0).combined(Transition::opacity()), Transition::opacity())
}

/// One person's run of messages: their picture and name, then each message.
fn said(app: &App, ui: &mut Ui, name: &str, lines: &[Line], keys: &EditKeys) -> El {
    let group = col().w_full().pt(space::XS).pb(space::XS);
    let first = lines.first().map(line_key);
    let group = group.key(format!("said-{}", first.unwrap_or_default()));
    let rows = lines.iter().enumerate().map(|(i, line)| {
        let header = (i == 0).then(|| said_header(name, &line.time));
        message_row(app, ui, line, header, keys)
    });
    group.children(rows).transition(arrival())
}

/// The sender's picture, name and the time of their first message.
fn said_header(name: &str, time: &str) -> (El, El) {
    let avatar = widgets::avatar(name, 32.0);
    let header = row()
        .gap(space::MD)
        .items_baseline()
        .child(text(name.to_owned()).font(NAME).color(theme::avatar_color(name)))
        .child(text(time.to_owned()).font(theme::text().tiny).color(kit().c.text_faint));
    (avatar, header)
}

/// The key a line shows under: its message's, its file's, or its place.
fn line_key(line: &Line) -> String {
    match &line.kind {
        LineKind::Msg { post, .. } => widgets::key::message(post.id),
        LineKind::File(file) => widgets::key::file(file),
        LineKind::System | LineKind::Error => format!("line-{}", line.at.and_utc().timestamp_micros()),
    }
}

/// One message (or file) in a run, with its header when it starts the run,
/// and what you may do to it on hover and on a right click.
fn message_row(app: &App, ui: &mut Ui, line: &Line, header: Option<(El, El)>, keys: &EditKeys) -> El {
    let c = &kit().c;
    let key = line_key(line);
    let (avatar, header) = header.unzip();
    let lead = row().w(TEXT_X).child(avatar.unwrap_or_else(el));
    // A file's details dialog edits it there, not in the chat.
    let in_detail = app.files.editing_detail(app.editing.as_ref());
    let editing = app.editing.as_ref().filter(|e| !in_detail && e.target.shown_by(line));
    let content = match editing {
        Some(editing) => {
            let attachment = match &line.kind {
                LineKind::File(file) => Some(files::attachment(app, ui, file).mt(10.0)),
                _ => None,
            };
            col().w_full().child(posts::editor(editing, keys)).children(attachment)
        }
        None => line_content(app, ui, line),
    };
    let body = col().grow(1.0).min_w(0.0).gap(space::XXS).children(header).child(content);
    // The band a hovered message lights reaches a little past the text on either side.
    let face = row().key(key.clone()).grow(1.0).mx(-space::MD).px(space::MD).py(1.0).radius(RADIUS).items_start();
    let changeable =
        if editing.is_some() { None } else { app.view.as_ref().and_then(|view| line.changeable(view, &app.files)) };
    let Some((rights, picked)) = changeable else {
        return face.child(lead).child(body);
    };
    let target = Target::of(picked);
    let menu_key = format!("menu-{key}");
    let at = app.menu(&menu_key).map(|menu| menu.at);
    let lit = at.is_some();
    let face = face
        .fill(if lit { c.layer_01 } else { c.layer_01.alpha(0.0) })
        .hover_fill(c.layer_01)
        .hover_group()
        .child(lead)
        .child(body)
        .child(posts::toolbar(&key, rights, picked, target, lit))
        .on_secondary_press({
            let menu_key = menu_key.clone();
            move |app: &mut App, press: PointerPress, _tx: &mut Tx| app.open_menu(menu_key.clone(), Some(press))
        });
    posts::post_menu(menu_key, face, at.flatten(), rights, picked, target).build(kit(), ui.layer)
}

/// What a line says: its text, an unreadable message, or a file.
fn line_content(app: &App, ui: &mut Ui, line: &Line) -> El {
    let edited = line.edited.as_deref();
    match &line.kind {
        LineKind::File(file) => {
            if !app.files.reads(file.channel) {
                return col();
            }
            let caption = (!line.body.text.is_empty()).then(|| markdown::show(&line.body, edited));
            let note = edited.filter(|_| line.body.text.is_empty()).map(edited_note);
            col().w_full().gap(space::XS).children(caption).child(files::attachment(app, ui, file)).children(note)
        }
        LineKind::Msg { post, .. } if post.text.is_none() => unreadable(&line.body.text),
        _ => {
            let preview = line.body.link.as_ref().map(|url| files::linked_image(app, ui, url));
            col().w_full().gap(space::XS).child(markdown::show(&line.body, edited)).children(preview)
        }
    }
}

/// "edited", small and faint, after a message.
pub(super) fn edited_note(edited: &str) -> El {
    text(edited.to_owned()).font(theme::text().tiny).color(kit().c.text_faint)
}

/// A message sealed for an identity other than this one.
fn unreadable(said: &str) -> El {
    let c = &kit().c;
    row()
        .w_full()
        .gap(space::SM)
        .items_start()
        .child(widgets::icon(Icon::Lock, 12.0, c.icon_faint).mt(3.0))
        .child(text(said.to_owned()).font(UNREADABLE).color(c.text_faint).wrap().grow(1.0).min_w(0.0))
}

/// Where messages are written.
pub(super) fn composer(app: &App, ui: &mut Ui) -> El {
    let c = &kit().c;
    let area = col().key("composer-area").w_full().pl(PAD_X).pr(PAD_X).pt(space::XS).pb(space::XL).gap(space::SM);
    if !matches!(app.conn, Conn::Connected { .. }) {
        let offline = row()
            .key("composer-offline")
            .w_full()
            .h(42.0)
            .px(space::LG)
            .items_center()
            .radius(8.0)
            .border(1.0, c.border_base)
            .child(text("You're not connected").font(theme::text().body).color(c.text_faint));
        return area.child(offline);
    }
    let tab = &app.tabs[app.active_tab];
    let bindings = &app.settings.bindings;
    let upload_limit = app.files.limit.filter(|_| tab.kind == TabKind::Channel);
    let attaches = upload_limit.is_some();
    let caret = app.input.text.get(..app.input.focus).map_or(usize::MAX, |before| before.chars().count());
    let writing_code = markdown::in_fenced_code(&app.input.text, caret);
    let count = app.input.text.chars().count();
    let ready = (!app.input.text.trim().is_empty() || attaches && app.files.has_staged())
        && !(attaches && app.files.preparing_image())
        && count <= t7_proto::MAX_TEXT_LEN;
    let hint = match tab.kind {
        TabKind::Server => "Message everyone on the server".to_owned(),
        TabKind::Channel => format!("Message #{}", tab.title),
        TabKind::Private(_) => format!("Message {}", tab.title),
    };
    let send_action = if writing_code { Action::SendCode } else { Action::SendChat };
    let send = IconButton::from_el_with(|ink| widgets::icon(Icon::ArrowUp, 14.0, ink))
        .variant(IconButtonVariant::Submit)
        // With nothing to send it is a faded grey, not a faded blue.
        .skin_with(move |skin| {
            if ready {
                skin
            } else {
                skin.fill(c.layer_03).sheen(None).shadows(Vec::new()).icon(c.text_faint).disabled_opacity(0.5)
            }
        })
        .label("Send")
        .help(bindings.hint(send_action, "Send"))
        .side(28.0)
        .disabled(!ready)
        .on_press(|app: &mut App| {
            app.send_chat();
            app.input.focused = true;
        })
        .build(kit())
        .radius(14.0)
        .key(SEND_BUTTON);
    // The box, text and its 8-point padding, stops growing at 38% of the pane, 240 at most.
    let cap = ui.cx.layout("main-pane").map_or(240.0, |[_, _, _, h]| (h * 0.38).clamp(68.0, 240.0)) - 16.0;
    let field = TextArea::new(&app.input)
        .plain()
        .width(None)
        .auto_grow(1, 64)
        .max_height(cap)
        .indent_with_tab(false)
        .label(hint.clone())
        .placeholder(hint)
        .on_edit(|app: &mut App| &mut app.input)
        .on_key_preview(|app: &mut App, event: &KeyEvent, _tx: &mut Tx| {
            let up = event.key == Key::Up && event.mods == Mods::default();
            up && app.input.text.is_empty() && app.edit_last_message()
        })
        .on_input_paste(|app: &mut App, content: &ClipboardContent, _tx: &mut Tx| app.platform_paste(content, false))
        .trailing(send)
        .build(kit())
        // One line sits level with the send button; taller drafts fill the box and the
        // button stays at the bottom (rune-kit keys it `self_end`).
        .items_center()
        .grow(1.0)
        .min_w(0.0)
        .key(COMPOSER);
    let attach = upload_limit.map(|limit| {
        let tip = match bindings.get(Action::ChatPaste, None) {
            Some(binding) => format!("Attach files · Paste an image ({})", binding.label()),
            None => "Attach files".to_owned(),
        };
        widgets::icon_button(Icon::Plus, "Attach files")
            .help(format!("{tip} · {} per file", files::size_label(limit)))
            .side(28.0)
            .disabled(!app.files.can_post())
            .on_press(|app: &mut App, tx: &mut Tx| app.files.pick(tx))
            .build(kit())
            .key("chat-attach")
            .self_end()
            .mb(space::SM)
    });
    let staged = attaches.then(|| files::staged(app, ui)).flatten();
    let focus = app.focus_input.then(|| {
        el().key("composer-focus").on_mount(|app: &mut App, _tx: &mut Tx| {
            app.focus_input = false;
            app.input.focused = true;
        })
    });
    let border = if writing_code { c.border_strong } else { c.border_base };
    let field_box = col()
        .key("composer-box")
        .w_full()
        .radius(8.0)
        .fill(c.layer_01)
        .border(1.0, border)
        .pl(space::XS)
        .pr(space::XS)
        .children(staged)
        .child(row().w_full().items_end().children(attach).child(field))
        .children(focus);
    let over = (count > t7_proto::MAX_TEXT_LEN).then(|| {
        text(format!("{count} / {} characters", t7_proto::MAX_TEXT_LEN)).font(theme::text().small).color(theme::red())
    });
    area.child(field_box).children(over)
}

/// A post a toolbar or menu acts on, found again when it is pressed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Target {
    Message(MessageId),
    File(FileId),
}

impl Target {
    fn of(picked: Picked<'_>) -> Self {
        match picked {
            Picked::Message(post) => Self::Message(post.id),
            Picked::File(file) => Self::File(file.attachment.key.id),
        }
    }
}

#[cfg(test)]
mod tests {
    use t7_proto::{Chat, Content, Edited, Message, S2C};

    use super::super::harness;
    use super::*;

    /// What the chat shows, from the top: each day line's label, and each run
    /// of messages under one name as how many it holds.
    fn log(rt: &harness::Rt) -> Vec<String> {
        let mut shown: Vec<(String, Vec<String>)> = Vec::new();
        for e in rt.elements().iter().filter(|e| e.path.contains("chat-scroll")) {
            let key = e.key.as_deref().unwrap_or_default();
            let message = key.strip_prefix("message-").is_some_and(|id| id.parse::<u64>().is_ok());
            if let Some(day) = key.strip_prefix("day-") {
                shown.push((day.to_owned(), Vec::new()));
            } else if key.starts_with("said-") {
                shown.push((String::new(), Vec::new()));
            } else if message || key.starts_with("file-") && key.matches('-').count() == 2 {
                shown.last_mut().expect("a message is in a run").1.push(key.to_owned());
            }
        }
        let count = |mut held: Vec<String>| {
            held.dedup();
            held.len().to_string()
        };
        shown.into_iter().map(|(day, held)| if held.is_empty() { day } else { count(held) }).collect()
    }

    #[test]
    fn one_persons_messages_run_together_until_a_pause_a_new_day_or_someone_else() {
        use t7_proto::files::Attachment;
        use t7_proto::files::Cursor;
        let day = |d| NaiveDate::from_ymd_opt(2026, 11, d).unwrap();
        let today = chrono::Local::now().date_naive();
        let mut id = 100;
        let mut line = |day: NaiveDate, time: &str, kind: LineKind, text: &str| {
            let time = chrono::NaiveTime::parse_from_str(time, "%H:%M").unwrap();
            id += 1;
            let mut line = Line::new(day.and_time(time), kind, text.to_owned());
            match &mut line.kind {
                LineKind::Msg { post, .. } => post.id = id,
                LineKind::File(file) => file.attachment.key.id = [id as u8; 16],
                LineKind::System | LineKind::Error => {}
            }
            line
        };
        let says = |who: u8, name: &str| {
            let author = Identity([who; 32]);
            let post = Post { id: 0, author, mine: false, chat: Chat::Channel(2), text: Some(String::new()) };
            LineKind::Msg { name: name.into(), post }
        };
        let posts = |who: u8, name: &str| {
            let key = Cursor { posted_ms: 0, id: [0; 16] };
            let (author, nickname) = (Identity([who; 32]), name.to_owned());
            let (name, caption) = ("notes.pdf".into(), String::new());
            let attachment = Attachment { key, author, nickname, name, size: 1, caption };
            LineKind::File(ChannelFile { channel: 2, attachment })
        };
        let mut app = harness::connected();
        app.file_event(t7_proto::files::Event::Access { readable: vec![2], can_post_here: true });
        app.tabs[1].lines = vec![
            line(day(20), "23:40", says(2, "Marta"), "late"),
            line(day(20), "23:42", says(2, "Marta"), "still here"),
            line(day(20), "23:58", says(2, "Marta"), "after a pause"),
            line(day(21), "00:01", says(2, "Marta"), "past midnight"),
            line(today.pred_opt().unwrap(), "20:14", LineKind::System, "You joined Games"),
            line(today.pred_opt().unwrap(), "20:14", says(2, "Marta"), "hey!"),
            line(today.pred_opt().unwrap(), "20:15", says(3, "Kenji"), "my mic is acting up"),
            line(today.pred_opt().unwrap(), "20:15", says(3, "Kenji"), "can someone check?"),
            line(today.pred_opt().unwrap(), "20:16", LineKind::Error, "Couldn't open the microphone"),
            line(today.pred_opt().unwrap(), "20:17", says(3, "Kenji"), "back"),
            line(today, "00:00", says(2, "Marta"), "Here it is"),
            line(today, "00:00", posts(2, "Marta"), ""),
            line(today, "00:00", posts(8, "Marta"), "from someone else called Marta"),
            line(today, "00:00", says(3, "Kenji"), "http://127.0.0.1:9/a-picture-shows-under-it.png"),
            line(today, "00:00", says(3, "Kenji"), "funny"),
        ];
        let mut rt = harness::runtime(app, (1100.0, 1600.0));
        harness::settle(&mut rt);
        assert_eq!(
            log(&rt),
            [
                "Friday, 20 November",
                "2",
                "1",
                "Saturday, 21 November",
                "1",
                "Yesterday",
                "1",
                "2",
                "1",
                "Today",
                "2",
                "1",
                "1",
                "1"
            ]
        );
    }

    #[test]
    fn composer_centers_single_line_text_with_send_button() {
        for scale in [1.0, 1.5] {
            for draft in ["", "hello"] {
                let mut app = harness::connected();
                app.files.limit = Some(1_000_000);
                app.input = rune::TextEdit::new(draft.to_owned());
                app.input.focused = true;
                let mut rt = crate::shell::app(app).headless_runtime(harness::LARGE, rune::Env::new(true, scale));
                rt.frame(0.0);
                harness::settle(&mut rt);
                // The line the draft, or the hint while it's empty, is written on.
                let elements = rt.elements();
                let line = elements.iter().find(|e| e.path.contains(COMPOSER) && e.role == "textbox" && e.focused);
                let [_, y, _, h] = line.expect("the composer's text line").rect;
                let [_, send_y, _, send_h] = harness::rect(&rt, SEND_BUTTON);
                let offset = (y + h / 2.0) - (send_y + send_h / 2.0);
                assert!(offset.abs() <= 1.0, "{draft:?} at {scale}x: vertical offset {offset}");
            }
        }
    }

    #[test]
    fn composer_grows_to_fit_wrapped_and_fenced_drafts() {
        for size in [harness::SMALL, harness::LARGE] {
            let mut rt = harness::runtime(harness::connected(), size);
            let mut height = |draft: &str| {
                let draft = draft.to_owned();
                rt.update(move |app: &mut App, _tx: &mut Tx| app.input = rune::TextEdit::new(draft));
                harness::settle(&mut rt);
                harness::rect(&rt, COMPOSER)[3]
            };
            let empty = height("");
            let medium = height("```python\nfor i in range(10):\n    print(i)\n    print(i + 1)\n");
            let wrapped = height(&"a longer line of text ".repeat(16));
            let tall = height(&format!("```python\n{}", "    print(i)\n".repeat(60)));
            let taller = height(&format!("```python\n{}", "    print(i)\n".repeat(100)));
            assert!(medium > empty + 20.0 && wrapped > empty + 10.0, "{size:?}: {empty} {medium} {wrapped}");
            assert!(
                tall > medium && tall <= 242.0 && (tall - taller).abs() < 1.0,
                "{size:?}: {medium} {tall} {taller}"
            );
            assert!((height("") - empty).abs() < 1.0);
        }
    }

    #[test]
    fn closing_a_private_tab_returns_to_the_tab_before_it() {
        let mut rt = harness::runtime(harness::connected(), harness::LARGE);
        harness::settle(&mut rt);
        assert!(rt.find("tab-0-close").is_none() && rt.find("tab-1-close").is_none(), "permanent tabs stay");
        harness::click(&mut rt, "tab-2");
        harness::settle(&mut rt);
        assert_eq!(rt.state.active_tab, 2);
        harness::click(&mut rt, "tab-2-close");
        harness::settle(&mut rt);
        assert_eq!(rt.state.tabs.len(), 2, "the private chat closed");
        assert_eq!(rt.state.active_tab, 1, "back to the channel tab");
        assert!(rt.find("tab-2").is_none());
    }

    #[test]
    fn typing_reaches_the_message_box_and_the_editor_without_a_click() {
        use rune::{Key, Mods};
        let mut app = harness::connected();
        // As joining a server asks.
        app.focus_input = true;
        let mut rt = harness::runtime(app, harness::LARGE);
        harness::settle(&mut rt);
        harness::type_text(&mut rt, "hi");
        assert_eq!(rt.state.input.text, "hi", "the message box has the keys on joining");
        harness::click(&mut rt, "tab-0");
        harness::type_text(&mut rt, " all");
        assert_eq!(rt.state.input.text, "hi all", "and after choosing a tab");
        harness::press(&mut rt, Key::Enter, Mods::NONE);
        assert_eq!(rt.state.input.text, "", "sent");
        harness::type_text(&mut rt, "again");
        assert_eq!(rt.state.input.text, "again", "and after sending");

        harness::click(&mut rt, "tab-1");
        harness::press(&mut rt, Key::Backspace, Mods::CMD);
        harness::settle(&mut rt);
        harness::press(&mut rt, Key::Up, Mods::NONE);
        harness::settle(&mut rt);
        harness::type_text(&mut rt, "!");
        let text = rt.state.editing.as_ref().map(|e| e.text.text.as_str());
        assert_eq!(text, Some("two minutes, grabbing a drink!"), "the editor has the keys once it opens");
    }

    #[test]
    fn a_message_goes_out_up_to_the_longest_the_server_takes() {
        let mut rt = harness::runtime(harness::connected(), harness::LARGE);
        for (length, goes) in [(t7_proto::MAX_TEXT_LEN + 1, false), (t7_proto::MAX_TEXT_LEN, true)] {
            let text = "é".repeat(length);
            let draft = text.clone();
            rt.update(move |app: &mut App, _| app.input = widgets::with_caret(rune::TextEdit::new(draft)));
            harness::settle(&mut rt);
            harness::sent(&rt);
            harness::press(&mut rt, Key::Enter, Mods::NONE);
            let kept = if goes { String::new() } else { text.clone() };
            assert_eq!(rt.state.input.text, kept, "{length}: one that is too long stays to be cut");
            let message = goes.then_some(C2S::SendText { target: TextTarget::Channel, text });
            assert_eq!(harness::sent(&rt), Vec::from_iter(message), "{length}");
        }
    }

    #[test]
    fn a_tab_counts_what_came_while_another_was_open() {
        let mut rt = harness::runtime(harness::connected(), harness::LARGE);
        harness::settle(&mut rt);
        let counted = |rt: &harness::Rt, tab: usize| {
            let tab = format!("tab-{tab}");
            let mut texts =
                rt.elements().into_iter().filter(|e| !e.exiting && e.path.contains(&tab)).filter_map(|e| e.text);
            texts.find_map(|text| text.parse::<u32>().ok())
        };
        assert_eq!([0, 1, 2].map(|tab| counted(&rt, tab)), [Some(3), None, Some(1)], "as the fixture has them");
        rt.update(|app: &mut App, _| app.on_poked(2, String::new()));
        harness::settle(&mut rt);
        assert_eq!(counted(&rt, 0), Some(4));
        harness::click(&mut rt, "tab-0");
        harness::settle(&mut rt);
        assert_eq!([0, 1, 2].map(|tab| counted(&rt, tab)), [None, None, Some(1)], "read once it is open");
        harness::click(&mut rt, "tab-1");
        harness::settle(&mut rt);
        assert_eq!(counted(&rt, 0), None);
    }

    /// Messages `ids` of Games as the server hands them out.
    fn history(ids: std::ops::Range<u64>, before: Option<u64>, more: bool) -> S2C {
        let message = |id| Message {
            id,
            author: Identity([2; 32]),
            nickname: "Marta".into(),
            sent_ms: id * 1000,
            content: Content::Text(format!("number {id}")),
            edited: Edited::Never,
        };
        S2C::History { chat: Chat::Channel(2), before, messages: ids.map(message).collect(), more }
    }

    fn ids(app: &App) -> Vec<u64> {
        app.tabs[1].lines.iter().filter_map(Line::message_id).collect()
    }

    #[test]
    fn a_refusal_shows_in_a_chat_without_messages() {
        for scene in ["37-empty-channel", "73-empty-private-chat"] {
            let mut rt = harness::open(scene);
            let shows = |rt: &harness::Rt, text| harness::visible_strings(rt).iter().any(|s| s.starts_with(text));
            assert!(shows(&rt, "No messages "), "{scene}");
            rt.state.on_message(S2C::Error { message: "wrong channel password".into() });
            harness::settle(&mut rt);
            assert!(shows(&rt, "wrong channel password"), "{scene}");
        }
    }

    #[test]
    fn a_long_chat_lets_go_of_its_oldest_lines() {
        let mut app = harness::connected();
        app.tabs[1].lines.clear();
        // Looking for an old message brought in more than the chat holds.
        app.on_message(history(300..1500, None, false));
        assert_eq!(app.tabs[1].backlog, Backlog::Complete);
        app.push(1, LineKind::System, "Ola joined Games");
        assert_eq!(ids(&app), (501..1500).collect::<Vec<_>>(), "999 messages and that line");
        assert_eq!(app.tabs[1].backlog, Backlog::Partial, "the server still has the others");
    }

    #[test]
    fn earlier_messages_come_in_above_and_the_top_one_stays_in_view() {
        let mut app = harness::connected();
        app.tabs[1].lines.clear();
        app.on_message(history(100..150, None, true));
        let mut rt = harness::runtime(app, harness::LARGE);
        harness::settle(&mut rt);
        // Frames as the window draws them: `settle` would snap the log back to
        // its bottom, which only a test can do.
        let draw = |rt: &mut harness::Rt| {
            for _ in 0..30 {
                rt.frame(harness::DT);
            }
        };
        rt.update(|_, tx| tx.scroll_into_view("chat-earlier"));
        draw(&mut rt);
        harness::sent(&rt);
        harness::click(&mut rt, "chat-earlier");
        assert_eq!(harness::sent(&rt), [C2S::History { chat: Chat::Channel(2), before: Some(100) }]);
        rt.update(|app: &mut App, _| app.on_message(history(50..100, Some(100), true)));
        draw(&mut rt);
        assert_eq!(ids(&rt.state), (50..150).collect::<Vec<_>>());
        let [_, top, _, height] = harness::rect(&rt, "chat-scroll");
        let [_, y, _, h] = harness::rect(&rt, &widgets::key::message(100));
        assert!(y >= top && y + h <= top + height, "{y}+{h} in {top}+{height}");
    }
}
