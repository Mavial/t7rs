//! The channel tree: channels and the people in them, drag and drop, and the
//! right-click menus that manage both.

use std::collections::{BTreeMap, BTreeSet};

use rune::El;
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, RoleChange, RoleId, Scope};
use t7_proto::{C2S, ChannelId, ChannelInfo, ChannelKind, ClientId, ClientInfo, Identity, MAX_CHANNEL_DEPTH, Speech};

use super::root::Ui;
use super::widgets;
use super::{App, Conn, manages, sharing};
use crate::channel_drop::DropTarget;

/// Where a row's icon is centered and its name starts, from the row's left
/// edge plus its indent, and the gap kept on the right.
const ICON_X: f32 = 15.0;
const TEXT_X: f32 = 30.0;
const RIGHT_PAD: f32 = 8.0;
const INDENT: f32 = 16.0;
const CHANNEL_H: f32 = 30.0;
const MEMBER_H: f32 = 28.0;

/// Something picked in the channel tree, applied after drawing it.
enum TreeAction {
    Join(ChannelId),
    OpenPrivate(ClientId),
    Poke(ClientId),
    SetVolume { id: ClientId, nickname: String, volume: f32 },
    Create(ChannelId),
    Edit(ChannelId),
    Shift(ChannelId, i32),
    Move(ChannelId, DropTarget),
    MakeDefault(ChannelId),
    Delete(ChannelId),
    SetModerator { channel: ChannelId, identity: Identity, moderator: bool },
    Kick { target: ClientId, from_server: bool },
    Ban(ClientId),
    ServerMute { target: ClientId, muted: bool },
    SetRole { identity: Identity, role: RoleId, held: bool },
    MoveMember { target: ClientId, channel: ChannelId },
    Fold(String),
    Watch(ClientId),
    StopWatching(ClientId),
}

/// Payload while dragging yourself onto another channel.
struct DragSelf;

struct DragMember(ClientId);

struct DragChannel(ChannelId);

/// What is being dragged across the tree this frame.
#[derive(Clone, Copy)]
enum Dragging {
    Nothing,
    Me,
    Member(ClientId),
    Channel(ChannelId),
}

/// One frame of the tree: what it reads from the app, and what was picked.
struct Tree<'a> {
    view: &'a ServerView,
    /// Categories folded on this server.
    folded: Option<&'a BTreeSet<String>>,
    volumes: &'a BTreeMap<String, f32>,
    speaking: Vec<ClientId>,
    me_talking: bool,
    dragging: Dragging,
    watched: &'a [sharing::Watching],
    picked: Option<TreeAction>,
}

/// A channel's row, worked out before it is drawn.
struct ChannelRow<'a> {
    ch: &'a ChannelInfo,
    depth: usize,
    /// A folded category: the row stands for every channel below it.
    folded: bool,
    clients: Vec<&'a ClientInfo>,
    may_rearrange: bool,
    may_edit: bool,
    may_create: bool,
    may_make_default: bool,
    may_delete: bool,
    is_mine: bool,
    full: bool,
    hidden: bool,
    /// Head count shown on the row; a folded category counts everyone below it.
    people: usize,
}

/// Someone's row under their channel, worked out before it is drawn.
struct MemberRow<'a> {
    c: &'a ClientInfo,
    is_me: bool,
    talking: bool,
    badge: Option<Badge>,
    owns_room: bool,
    volume: f32,
    watchable: bool,
    watched: bool,
}

/// The mark after someone's name for what they are on the server or here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Badge {
    /// They hold a server role: a shield.
    Role,
    /// They moderate this channel: a star.
    Moderates,
}

/// The microphone mark after someone's name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MicMark {
    /// Muted on the server.
    Locked,
    /// They muted themselves.
    Muted,
    /// They may not speak in this channel.
    CantSpeak,
}

impl App {
    fn apply_tree_action(&mut self, action: TreeAction) {
        match action {
            TreeAction::Join(ch) => self.join_channel(ch),
            TreeAction::OpenPrivate(id) => self.open_private(id),
            TreeAction::Poke(id) => self.open_poke(id),
            TreeAction::SetVolume { id, nickname, volume } => self.set_user_volume(id, &nickname, volume),
            TreeAction::Create(parent) => self.open_create_channel(Some(parent)),
            TreeAction::Edit(ch) => self.open_edit_channel(ch),
            TreeAction::Shift(ch, delta) => self.shift_channel(ch, delta),
            TreeAction::Move(ch, to) => {
                self.net.send(C2S::MoveChannel { id: ch, parent: to.parent, position: to.position });
            }
            TreeAction::MakeDefault(ch) => self.net.send(C2S::SetDefaultChannel { id: ch }),
            TreeAction::Delete(ch) => self.open_delete_channel(ch),
            TreeAction::SetModerator { channel, identity, moderator } => {
                self.net.send(C2S::SetModerator { channel, identity, moderator });
            }
            TreeAction::Kick { target, from_server } => self.open_kick(target, from_server),
            TreeAction::Ban(target) => self.open_ban(target),
            TreeAction::ServerMute { target, muted } => self.net.send(C2S::ServerMute { target, muted }),
            TreeAction::SetRole { identity, role, held } => {
                self.net.send(C2S::ChangeRoles(RoleChange::Assign { identity, role, held }));
            }
            TreeAction::Fold(name) => self.toggle_folded(name),
            TreeAction::MoveMember { target, channel } => self.net.send(C2S::MoveMember { target, channel }),
            TreeAction::Watch(sharer) => self.watch(sharer),
            TreeAction::StopWatching(sharer) => self.stop_watching(sharer),
        }
    }

    fn toggle_folded(&mut self, name: String) {
        let Conn::Connected { server, .. } = &self.conn else { return };
        let folded = self.settings.folded.entry(server.clone()).or_default();
        if !folded.remove(&name) {
            folded.insert(name);
        }
        if folded.is_empty() {
            self.settings.folded.remove(server);
        }
    }

    /// Moves a channel one place up (`-1`) or down (`+1`) among its siblings.
    fn shift_channel(&mut self, channel: ChannelId, delta: i32) {
        let Some(view) = &self.view else { return };
        let Some(ch) = view.channels.get(&channel) else { return };
        let mut siblings: Vec<_> = view.channels.values().filter(|c| c.parent == ch.parent).collect();
        siblings.sort_by_key(|c| (c.order, c.id));
        let Some(index) = siblings.iter().position(|c| c.id == channel) else { return };
        let Some(position) = index.checked_add_signed(delta as isize).filter(|&p| p < siblings.len()) else { return };
        self.net.send(C2S::MoveChannel { id: channel, parent: ch.parent, position: position as u32 });
    }
}

impl<'a> Tree<'a> {
    fn channel_row(&self, ch: &'a ChannelInfo, depth: usize, folded: bool) -> ChannelRow<'a> {
        let view = self.view;
        let manages_it = manages(view, Scope::Channel(ch.id));
        let clients = view.clients_in(ch.id);
        let stands_for = |channel| channel == ch.id || (folded && view.within(channel, ch.id));
        let people =
            if folded { view.clients.values().filter(|c| stands_for(c.channel)).count() } else { clients.len() };
        ChannelRow {
            ch,
            depth,
            folded,
            may_rearrange: manages_it && may_renumber_children(view, ch.parent),
            may_edit: view.may_rename(ch.id) || view.may_in(ch.id, Perm::ManagePermissions),
            may_create: depth + 1 < MAX_CHANNEL_DEPTH && (view.may_in(ch.id, Perm::CreateTemporary) || manages_it),
            may_make_default: view.may(Perm::ManageChannels)
                && !ch.default
                && !ch.temporary
                && ch.kind == ChannelKind::Voice,
            may_delete: manages_it && !ch.default,
            is_mine: view.my_channel().is_some_and(stands_for),
            full: ch.max_clients.is_some_and(|m| clients.len() as u32 >= m),
            hidden: manages_it && view.hidden(ch.id),
            people,
            clients,
        }
    }

    fn member_row(&self, row: &ChannelRow, c: &'a ClientInfo) -> MemberRow<'a> {
        let view = self.view;
        let is_me = c.id == view.my_id;
        let badge = if c.role.is_some() {
            Some(Badge::Role)
        } else if view.moderates(c.identity, row.ch.id) {
            Some(Badge::Moderates)
        } else {
            None
        };
        MemberRow {
            c,
            is_me,
            talking: self.speaking.contains(&c.id) || (is_me && self.me_talking),
            badge,
            owns_room: row.ch.temporary && row.ch.owner == Some(c.id),
            volume: self.volumes.get(&c.nickname).copied().unwrap_or(1.0),
            watchable: c.sharing && !is_me && view.my_channel() == Some(c.channel),
            watched: self.watched.iter().any(|w| w.sharer == c.id),
        }
    }
}

impl ChannelRow<'_> {
    fn indent(&self) -> f32 {
        self.depth as f32 * INDENT
    }

    fn may_manage(&self) -> bool {
        self.may_edit || self.may_create || self.may_rearrange || self.may_make_default
    }

    fn has_menu(&self) -> bool {
        self.ch.kind != ChannelKind::Category || self.may_manage() || self.may_delete
    }

    fn tooltip(&self) -> String {
        let ch = self.ch;
        let mut tip: Vec<&str> = Vec::new();
        if !ch.topic.is_empty() {
            tip.push(&ch.topic);
        }
        if ch.default {
            tip.push("New people land here.");
        }
        if ch.temporary {
            tip.push("Temporary: removed once everyone has left.");
        }
        if ch.kind == ChannelKind::Lobby {
            tip.push("Join to open a room of your own in it.");
        }
        if self.hidden {
            tip.push("Hidden: only those allowed to view it see it.");
        }
        tip.join("\n")
    }
}

impl MemberRow<'_> {
    /// The microphone mark after the name, and why it is there when the reason isn't theirs.
    fn mic(&self) -> (Option<MicMark>, Option<&'static str>) {
        match (self.c.status.muted, self.c.speech) {
            (_, Speech::ServerMuted) => (Some(MicMark::Locked), Some("Muted on the server")),
            (true, _) => (Some(MicMark::Muted), None),
            (false, Speech::NotHere) => (Some(MicMark::CantSpeak), Some("Can't speak here")),
            (false, Speech::Allowed) => (None, None),
        }
    }

    fn tooltip(&self) -> String {
        let titles: Vec<&str> = (self.c.role.as_deref().into_iter())
            .chain(self.owns_room.then_some("Owns this room"))
            .chain(self.mic().1)
            .collect();
        titles.join("\n")
    }

    fn live_tip(&self) -> String {
        if self.is_me {
            "You're sharing your screen".to_owned()
        } else if self.watched {
            format!("You're watching {}'s screen. Right-click to stop", self.c.nickname)
        } else if self.watchable {
            format!("Watch {}'s screen", self.c.nickname)
        } else {
            "Sharing their screen. Join their channel to watch".to_owned()
        }
    }
}

fn may_renumber_children(view: &ServerView, parent: Option<ChannelId>) -> bool {
    manages(view, Scope::within(parent))
}

/// The channels and who is in them. U2 stub; S1 draws it.
pub(super) fn channel_tree(_app: &App, _ui: &mut Ui) -> El {
    widgets::stub("Channel tree (S1)")
}
