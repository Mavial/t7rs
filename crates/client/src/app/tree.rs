//! The channel tree: channels and the people in them, drag and drop, and the
//! right-click menus that manage both.
//!
//! Every row is a direct child of one column, keyed by the channel or person
//! it shows, so the window follows people as they come and go: someone
//! moving to another channel slides there, someone joining fades in, and a
//! folding category takes its channels with it.

use std::collections::{BTreeMap, BTreeSet};

use rune::{ActiveAppDragInfo, Align, El, PointerPress, ScrollSpec, Side, Transition, col, el, row, text};
use rune_kit::{IconButton, IconButtonVariant, Menu, MenuEntry, MenuItem, Placement, Slider};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Rank, RoleChange, RoleId, Roles, Scope};
use t7_proto::{C2S, ChannelId, ChannelInfo, ChannelKind, ClientId, ClientInfo, Identity, MAX_CHANNEL_DEPTH, Speech};

use super::root::{OpenMenu, Ui};
use super::sidebar::Submenu;
use super::voice::Voice;
use super::widgets::menu_item as item;
use super::widgets::{self, VoiceRing, key};
use super::{App, Conn, manages, sharing};
use crate::channel_drop::{self, DropTarget, Outcome, Zone};
use crate::icons::{self, Icon};
use crate::theme::{self, RADIUS, kit, space};

/// Where a row's icon is centered and its name starts, from the row's left
/// edge plus its indent, and the gap kept on the right.
const ICON_X: f32 = 15.0;
const TEXT_X: f32 = 30.0;
const RIGHT_PAD: f32 = 8.0;
const INDENT: f32 = 16.0;
/// How tall a row is: enough for the halo of the loudest voice.
const ROW_H: f32 = 30.0;
/// An avatar in the tree, and the ring around it while they talk.
const AVATAR: f32 = 20.0;
const AVATAR_RING: f32 = widgets::ring_size(AVATAR);
/// Room above a category, setting its channels apart from the ones before.
const CATEGORY_GAP: f32 = 10.0;

/// Something picked in the channel tree.
#[derive(Clone)]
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
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dragging {
    Nothing,
    Me,
    Member(ClientId),
    Channel(ChannelId),
}

impl Dragging {
    fn of(drag: Option<&ActiveAppDragInfo>) -> Self {
        let Some(payload) = drag.map(ActiveAppDragInfo::payload) else { return Self::Nothing };
        if payload.is::<DragSelf>() {
            Self::Me
        } else if let Some(member) = payload.downcast_ref::<DragMember>() {
            Self::Member(member.0)
        } else if let Some(channel) = payload.downcast_ref::<DragChannel>() {
            Self::Channel(channel.0)
        } else {
            Self::Nothing
        }
    }
}

/// Where a drag is over the tree: the row under the pointer, read from the
/// last layout, and the channel that row belongs to.
#[derive(Clone, Copy)]
struct Hovered {
    channel: ChannelId,
    /// The pointer's height within the channel's own row, 0 at its top; `None`
    /// over one of the people under it.
    on_row: Option<f32>,
    pointer: [f32; 2],
}

/// One frame of the tree: what it reads from the app.
struct Tree<'a> {
    view: &'a ServerView,
    /// Categories folded on this server.
    folded: Option<&'a BTreeSet<String>>,
    volumes: &'a BTreeMap<String, f32>,
    voice: &'a Voice,
    dragging: Dragging,
    hovered: Option<Hovered>,
    watched: &'a [sharing::Watching],
    menu: Option<&'a OpenMenu>,
    submenu: Option<Submenu>,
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
    /// Their ring, once they have talked.
    voice: Option<&'a VoiceRing>,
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
        // The tree of a lost connection is only a picture of it.
        if !matches!(self.conn, Conn::Connected { .. }) {
            return;
        }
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

    /// Closes the tree's menu and does what was picked in it.
    fn pick_from_menu(&mut self, action: TreeAction) {
        self.close_tree_menu();
        self.apply_tree_action(action);
    }

    fn close_tree_menu(&mut self) {
        self.close_menu();
        self.sidebar.submenu = None;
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

    /// A channel dropped on `zone` of the row for `onto`: moved there if the
    /// server would allow it, as the tree showed while it was dragged.
    fn drop_channel(&mut self, dragged: ChannelId, onto: ChannelId, zone: Zone) {
        let Some(view) = &self.view else { return };
        if let Some(Outcome::Move(to)) = channel_drop(view, dragged, onto, zone) {
            self.apply_tree_action(TreeAction::Move(dragged, to));
        }
    }

    /// Someone dropped on a channel, or on one of the people in it.
    fn drop_member(&mut self, member: ClientId, channel: ChannelId) {
        let Some(view) = &self.view else { return };
        if member_may_go(view, member, channel) {
            self.apply_tree_action(TreeAction::MoveMember { target: member, channel });
        }
    }

    /// You, dropped on a channel or on one of the people in it.
    fn drop_self(&mut self, channel: ChannelId) {
        let Some(view) = &self.view else { return };
        if self_may_go(view, channel) {
            self.apply_tree_action(TreeAction::Join(channel));
        }
    }
}

/// What dropping `dragged` on `zone` of `onto`'s row does, as far as this
/// client may rearrange the channels it would land among.
fn channel_drop(view: &ServerView, dragged: ChannelId, onto: ChannelId, zone: Zone) -> Option<Outcome> {
    match channel_drop::drop_target(&view.channels, dragged, onto, zone) {
        Outcome::Move(to) if !may_renumber_children(view, to.parent) => None,
        outcome => Some(outcome),
    }
}

/// Whether `member` may be moved into `channel` by this client.
fn member_may_go(view: &ServerView, member: ClientId, channel: ChannelId) -> bool {
    let elsewhere = view.clients.get(&member).is_some_and(|c| c.channel != channel);
    let joinable = view.channels.get(&channel).is_some_and(|c| c.kind != ChannelKind::Category);
    elsewhere && joinable && view.may_in(channel, Perm::MoveMembers)
}

/// Whether dragging yourself onto `channel` joins it.
fn self_may_go(view: &ServerView, channel: ChannelId) -> bool {
    let joinable = view.channels.get(&channel).is_some_and(|c| c.kind != ChannelKind::Category);
    joinable && view.my_channel() != Some(channel)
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
            voice: if is_me { Some(&self.voice.mine) } else { self.voice.others.get(&c.id) },
            badge,
            owns_room: row.ch.temporary && row.ch.owner == Some(c.id),
            volume: self.volumes.get(&c.nickname).copied().unwrap_or(1.0),
            watchable: c.sharing && !is_me && view.my_channel() == Some(c.channel),
            watched: self.watched.iter().any(|w| w.sharer == c.id),
        }
    }

    /// The rows in order, top to bottom.
    fn rows(&self) -> Vec<(ChannelRow<'a>, bool)> {
        let view = self.view;
        let mut rows = Vec::new();
        let mut in_folded_category = false;
        for (index, &(depth, id)) in view.tree().iter().enumerate() {
            let ch = &view.channels[&id];
            let category = ch.kind == ChannelKind::Category;
            if depth == 0 {
                in_folded_category = category && self.folded.is_some_and(|f| f.contains(&ch.name));
            } else if in_folded_category {
                continue;
            }
            rows.push((self.channel_row(ch, depth, in_folded_category), category && index > 0));
        }
        rows
    }

    /// What dropping here would do to the channel being dragged: `None` when
    /// it isn't over this row or nothing is being dragged.
    fn channel_drop_here(&self, id: ChannelId) -> Option<(Zone, Outcome)> {
        let (Dragging::Channel(dragged), Some(Hovered { channel, on_row: Some(fraction), .. })) =
            (self.dragging, self.hovered)
        else {
            return None;
        };
        if channel != id {
            return None;
        }
        let zone = Zone::at(fraction);
        channel_drop(self.view, dragged, id, zone).map(|outcome| (zone, outcome))
    }

    /// Whether the person or channel being dragged would go into this channel.
    fn drops_into(&self, row: &ChannelRow) -> bool {
        let id = row.ch.id;
        let over = self.hovered.is_some_and(|h| h.channel == id);
        match self.dragging {
            Dragging::Nothing => false,
            Dragging::Me => over && self_may_go(self.view, id),
            Dragging::Member(member) => over && member_may_go(self.view, member, id),
            Dragging::Channel(_) => matches!(self.channel_drop_here(id), Some((Zone::Into, Outcome::Move(_)))),
        }
    }

    /// A channel's row; `gap` sets a category apart from the channels above it.
    fn channel(&self, row: &ChannelRow, gap: bool, ui: &mut Ui) -> El {
        let k = kit();
        let ch = row.ch;
        let id = ch.id;
        let category = ch.kind == ChannelKind::Category;
        let row_key = key::channel(id);
        let menu = self.menu.filter(|m| m.key == row_key);
        let drop_into = self.drops_into(row);
        let channel_drop = self.channel_drop_here(id);
        let insert_at = match channel_drop {
            Some((zone @ (Zone::Before | Zone::After), Outcome::Move(_))) => Some(zone),
            _ => None,
        };
        let dragging = self.dragging != Dragging::Nothing;
        let lit = menu.is_some();
        let mine = row.is_mine && !category;

        let fill = if drop_into || mine {
            theme::accent_wash()
        } else if lit {
            k.c.pressed
        } else {
            k.c.hover.alpha(0.0)
        };
        let border = if drop_into { k.c.bg_accent } else { k.c.bg_accent.alpha(0.0) };
        let mut el = rune::row()
            .key(row_key.clone())
            .w_full()
            .h(ROW_H)
            .items_center()
            .radius(RADIUS)
            .fill(fill)
            .border(1.0, border)
            .hover_group_pointer();
        if !mine && !drop_into && !dragging {
            el = el.hover_fill(k.c.hover);
        }
        el = el.child(el_spacer(row.depth as f32 * INDENT)).child(row.label(lit));

        // The head count, and the ⋯ that takes its place under the pointer.
        let count = row.count();
        let has_menu = row.has_menu() && !dragging;
        if let Some(count) = count {
            let color = if row.full { theme::amber() } else { k.c.text_faint };
            let count = text(count).font(theme::text().small).color(color).mr(RIGHT_PAD);
            let count = match (has_menu, lit) {
                (false, _) => count,
                (true, true) => count.layer_opacity(0.0),
                (true, false) => count.group_opacity(1.0, 0.0),
            };
            el = el.child(count);
        }
        if has_menu {
            el = el.child(Self::more_button(row, menu, lit, ui));
        }
        if let Some(zone) = insert_at {
            el = el.child(insertion_line(row.depth as f32 * INDENT, zone));
        }

        // Pressing a category folds it; a channel joins on a double press.
        if category {
            let name = ch.name.clone();
            el = el.on_press(move |app: &mut App| app.apply_tree_action(TreeAction::Fold(name.clone())));
        } else {
            el = el.on_double_press(move |app: &mut App| app.apply_tree_action(TreeAction::Join(id)));
        }
        if row.has_menu() {
            let menu_key = row_key.clone();
            el = el.on_secondary_press(move |app: &mut App, at: PointerPress, _tx: &mut rune::Tx| {
                app.sidebar.submenu = None;
                app.open_menu(menu_key.clone(), Some(at));
            });
        }
        if row.may_rearrange {
            el = el.drag_payload(DragChannel(id));
        }
        el = el
            .on_payload_drop_as(
                move |app: &mut App, dragged: &DragChannel, at: rune::PointerEvent, _tx: &mut rune::Tx| {
                    app.drop_channel(dragged.0, id, Zone::at(at.y / at.h.max(1.0)));
                },
            )
            .on_payload_drop_as(move |app: &mut App, member: &DragMember, _, _tx: &mut rune::Tx| {
                app.drop_member(member.0, id);
            })
            .on_payload_drop_as(move |app: &mut App, _: &DragSelf, _, _tx: &mut rune::Tx| app.drop_self(id));
        let tip = row.tooltip();
        if !tip.is_empty() {
            el = el.help(tip);
        }
        if let Some((_, Outcome::NotAllowed(why))) = channel_drop
            && let Some(Hovered { pointer: [x, y], .. }) = self.hovered
        {
            ui.layer.push(refusal(&why.message(), x, y));
        }
        let el = el.transition(Transition::opacity());
        if gap { el.mt(CATEGORY_GAP) } else { el }
    }

    /// The ⋯ at the right of a channel's row, showing while the row is under
    /// the pointer or its menu is open. Its menu opens below it.
    fn more_button(row: &ChannelRow, menu: Option<&OpenMenu>, lit: bool, ui: &mut Ui) -> El {
        let k = kit();
        let row_key = key::channel(row.ch.id);
        let menu_key = row_key.clone();
        let button = IconButton::from_el_with(move |ink| icons::icon(&icons::DOTS, 16.0, ink))
            .variant(IconButtonVariant::Ghost)
            .label("Channel menu")
            .side(22.0)
            .expanded(lit)
            .on_press(move |app: &mut App| {
                app.sidebar.submenu = None;
                app.open_menu(menu_key.clone(), None);
            })
            .build(k)
            .key(format!("{row_key}-more"));
        let button = match menu {
            Some(OpenMenu { at: None, .. }) => {
                Self::channel_menu(row).trigger(button).placement(Placement::BottomEnd).build(k, ui.layer)
            }
            Some(OpenMenu { at: Some(at), .. }) => {
                Self::channel_menu(row).at(at.x, at.y).build_overlay(k, ui.layer);
                button
            }
            None => button,
        };
        let button = el().child(button).pin(None, Some((ROW_H - 22.0) / 2.0), Some(RIGHT_PAD - 4.0), None);
        if lit { button } else { button.group_opacity(0.0, 1.0) }
    }

    fn channel_menu(row: &ChannelRow) -> Menu {
        let ch = row.ch;
        let id = ch.id;
        let category = ch.kind == ChannelKind::Category;
        let mut menu = tree_menu("menu-channel", 220.0);
        if !category {
            let join = if ch.kind == ChannelKind::Lobby { "Open a room" } else { "Join channel" };
            menu = menu.item(
                entry("menu-channel-join", join, &icons::ARROW_RIGHT, false, TreeAction::Join(id))
                    .disabled(row.is_mine || row.full),
            );
        }
        let manage = row.may_manage();
        if manage && !category {
            menu = menu.separator();
        }
        if row.may_edit {
            let label = if category { "Edit category…" } else { "Edit channel…" };
            menu = menu.item(entry("menu-channel-edit", label, &icons::EDIT, false, TreeAction::Edit(id)));
        }
        if row.may_create {
            let label = if category { "Create channel…" } else { "Create sub-channel…" };
            menu = menu.item(entry("menu-channel-create", label, &icons::PLUS, false, TreeAction::Create(id)));
        }
        if row.may_rearrange {
            for (key, icon, label, delta) in [
                ("menu-channel-up", &icons::ARROW_UP, "Move up", -1),
                ("menu-channel-down", &icons::ARROW_DOWN, "Move down", 1),
            ] {
                menu = menu.item(
                    item(label, icon, false)
                        .key(key)
                        .close_on_select(false)
                        .on_select(move |app: &mut App| app.apply_tree_action(TreeAction::Shift(id, delta))),
                );
            }
        }
        if row.may_make_default {
            let action = TreeAction::MakeDefault(id);
            menu = menu.item(entry("menu-channel-default", "Make default channel", &icons::SPEAKER, false, action));
        }
        if row.may_delete {
            if manage || !category {
                menu = menu.separator();
            }
            let label = if category { "Delete category…" } else { "Delete channel…" };
            menu = menu.item(entry("menu-channel-delete", label, &icons::TRASH, true, TreeAction::Delete(id)));
        }
        menu
    }

    fn member(&self, row: &ChannelRow, c: &ClientInfo, ui: &mut Ui) -> El {
        let k = kit();
        let view = self.view;
        let member = self.member_row(row, c);
        let is_me = member.is_me;
        let id = c.id;
        let channel = row.ch.id;
        let movable = is_me || view.may_in(channel, Perm::MoveMembers);
        let dragged = match self.dragging {
            Dragging::Me => is_me,
            Dragging::Member(dragged) => dragged == id,
            Dragging::Nothing | Dragging::Channel(_) => false,
        };
        let row_key = key::user(id);
        let menu = self.menu.filter(|m| m.key == row_key);
        let fill = if menu.is_some() { k.c.pressed } else { k.c.hover.alpha(0.0) };

        let mut el = rune::row()
            .key(row_key.clone())
            .w_full()
            .h(ROW_H)
            .items_center()
            .radius(RADIUS)
            .fill(fill)
            .pr(RIGHT_PAD)
            .child(el_spacer(row.indent() + TEXT_X + 10.0 - AVATAR_RING / 2.0))
            .child(widgets::talking_avatar(&c.nickname, AVATAR, member.voice, ui))
            .child(member.label())
            .child(el().grow(1.0).min_w(space::XS))
            .children(member.status_marks());
        if self.dragging == Dragging::Nothing {
            el = el.hover_fill(k.c.hover);
        }
        if dragged {
            el = el.layer_opacity(0.4);
        }
        let mut tip = member.tooltip();
        if is_me {
            el = el.drag_payload(DragSelf).drag_preview(lifted(&c.nickname, row.indent()));
            if !tip.is_empty() {
                tip.push('\n');
            }
            tip.push_str("Drag onto a channel to move");
        } else {
            el = el
                .on_double_press(move |app: &mut App| app.apply_tree_action(TreeAction::OpenPrivate(id)))
                .on_secondary_press(move |app: &mut App, at: PointerPress, _tx: &mut rune::Tx| {
                    app.sidebar.submenu = None;
                    app.open_menu(key::user(id), Some(at));
                });
            if movable {
                el = el.drag_payload(DragMember(id)).drag_preview(lifted(&c.nickname, row.indent()));
            }
        }
        if !tip.is_empty() {
            el = el.help(tip);
        }
        if let Some(OpenMenu { at: Some(at), .. }) = menu {
            self.member_menu(row.ch, &member, movable).at(at.x, at.y).build_overlay(k, ui.layer);
        }
        el.on_payload_drop_as(move |app: &mut App, member: &DragMember, _, _tx: &mut rune::Tx| {
            app.drop_member(member.0, channel);
        })
        .on_payload_drop_as(move |app: &mut App, _: &DragSelf, _, _tx: &mut rune::Tx| app.drop_self(channel))
        .transition(Transition::offset(-space::LG, 0.0).combined(Transition::opacity()))
    }

    fn member_menu(&self, ch: &ChannelInfo, member: &MemberRow, movable: bool) -> Menu {
        let (view, c) = (self.view, member.c);
        let id = c.id;
        let mut menu = tree_menu("menu-user", 250.0).custom(volume_control(c, member.volume)).separator();
        if member.watchable && member.watched {
            menu = menu.item(entry(
                "menu-user-stop-watching",
                "Stop watching",
                &icons::SCREEN_STOP,
                false,
                TreeAction::StopWatching(id),
            ));
        } else if member.watchable {
            menu = menu.item(entry("menu-user-watch", "Watch screen", &icons::SCREEN, false, TreeAction::Watch(id)));
        }
        menu = menu
            .item(entry("menu-user-message", "Send private message", &icons::CHAT, false, TreeAction::OpenPrivate(id)))
            .item(entry("menu-user-poke", "Poke…", &icons::BELL, false, TreeAction::Poke(id)));
        let kicks = [
            (false, "menu-user-kick-channel", "Kick from channel…", !ch.default && view.may_in(ch.id, Perm::Kick)),
            (true, "menu-user-kick-server", "Kick from server…", view.may(Perm::Kick)),
        ];
        let ban = view.may(Perm::Ban);
        let mutes = view.may_in(ch.id, Perm::MuteMembers);
        let set_moderator = view.may_in(ch.id, Perm::ManagePermissions);
        let roles = view.roles.as_ref().filter(|_| view.may(Perm::ManageRoles));
        if !(movable || kicks.iter().any(|k| k.3) || ban || mutes || set_moderator || roles.is_some()) {
            return menu;
        }
        menu = menu.separator().group_label("Moderation");
        if movable {
            menu = menu.item(self.move_to_menu(ch.id, id));
        }
        if let Some(roles) = roles {
            menu = menu.item(self.roles_menu(roles, c));
        }
        if mutes {
            let muted = c.speech == Speech::ServerMuted;
            let label = if muted { "Unmute on server" } else { "Mute on server" };
            let action = TreeAction::ServerMute { target: id, muted: !muted };
            menu = menu.item(entry("menu-user-server-mute", label, &icons::MIC_LOCKED, false, action));
        }
        if set_moderator {
            let moderator = ch.moderators.contains(&c.identity);
            let label =
                if moderator { "Remove as moderator".to_owned() } else { format!("Make moderator of {}", ch.name) };
            let action = TreeAction::SetModerator { channel: ch.id, identity: c.identity, moderator: !moderator };
            menu = menu.item(entry("menu-user-moderator", &label, &icons::STAR, false, action));
        }
        for (from_server, key, label, allowed) in kicks {
            if allowed {
                menu = menu.item(entry(key, label, &icons::KICK, true, TreeAction::Kick { target: id, from_server }));
            }
        }
        if ban {
            menu = menu.item(entry("menu-user-ban", "Ban…", &icons::BAN, true, TreeAction::Ban(id)));
        }
        menu
    }

    fn move_to_menu(&self, from: ChannelId, target: ClientId) -> MenuItem {
        let view = self.view;
        let entries = view
            .tree()
            .iter()
            .filter_map(|&(depth, to)| {
                let dest = view.channels.get(&to)?;
                if dest.kind == ChannelKind::Category {
                    return Some(MenuEntry::Label(dest.name.clone()));
                }
                let label = format!("{}{}", "    ".repeat(depth), dest.name);
                let may = to != from && view.may_in(to, Perm::MoveMembers);
                let action = TreeAction::MoveMember { target, channel: to };
                Some(MenuEntry::item(
                    entry(&format!("menu-user-move-to-{to}"), &label, &icons::SPEAKER, false, action).disabled(!may),
                ))
            })
            .collect();
        submenu("menu-user-move-to", "Move to", &icons::ARROW_RIGHT, Submenu::MoveTo, entries, self.submenu)
    }

    fn roles_menu(&self, roles: &Roles, c: &ClientInfo) -> MenuItem {
        let view = self.view;
        let mine = view.me().map_or(Rank::EVERYONE, |me| roles.rank(me.identity));
        let held = roles.members.get(&c.identity).map_or(&[][..], |m| &m.roles);
        let identity = c.identity;
        let entries = roles
            .ranked
            .iter()
            .map(|role| {
                let holds = held.contains(&role.id);
                let may = mine > roles.height(role.id) && mine > roles.rank(c.identity);
                let action = TreeAction::SetRole { identity, role: role.id, held: !holds };
                MenuEntry::item(
                    MenuItem::new(role.name.clone())
                        .key(format!("menu-user-role-{}", role.id.0))
                        .checked(holds)
                        .disabled(!may)
                        .close_on_select(false)
                        .on_select(move |app: &mut App| app.apply_tree_action(action.clone())),
                )
            })
            .collect();
        submenu("menu-user-roles", "Roles", &icons::SHIELD, Submenu::Roles, entries, self.submenu)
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

    /// The head count at the right of the row: `2/5` where there is a limit,
    /// nothing in an empty channel without one.
    fn count(&self) -> Option<String> {
        let people = self.people;
        match self.ch.max_clients {
            Some(m) => Some(format!("{people}/{m}")),
            None if people > 0 => Some(people.to_string()),
            None => None,
        }
    }

    /// The icon, the name with its hidden, locked and temporary marks.
    fn label(&self, lit: bool) -> El {
        let k = kit();
        let ch = self.ch;
        let category = ch.kind == ChannelKind::Category;
        let icon_color = if self.is_mine && !category { k.c.text_accent } else { k.c.text_faint };
        let (icon, icon_size) = match ch.kind {
            ChannelKind::Voice => (&icons::SPEAKER, 14.0),
            ChannelKind::Lobby => (&icons::SPEAKER_PLUS, 14.0),
            ChannelKind::Category => (&icons::CHEVRON_DOWN, 12.0),
        };
        // A folding category's chevron turns to point at the row it now stands for.
        let turn = if self.folded { -std::f32::consts::FRAC_PI_2 } else { 0.0 };
        // A category's name sits a little left, under its chevron's reach.
        let slot = if category { TEXT_X - 6.0 } else { TEXT_X };
        let icon = row()
            .w(slot)
            .h_full()
            .items_center()
            .child(el_spacer(ICON_X - icon_size / 2.0))
            .child(icons::icon(icon, icon_size, icon_color).rotate(turn));
        let name = if category {
            let color = if lit { k.c.text_base } else { k.c.text_muted };
            text(ch.name.clone()).font(theme::text().label).color(color).group_color(k.c.text_base)
        } else {
            let color = if self.is_mine || lit { k.c.text_base } else { k.c.text_muted };
            text(ch.name.clone()).font(theme::text().body).color(color).group_color(k.c.text_base)
        };
        let faint = k.c.text_faint;
        row()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .items_center()
            .gap(space::SM)
            .child(icon)
            .child(name.truncate().ml(if category { 0.0 } else { -space::SM }))
            .children(self.hidden.then(|| icons::icon(&icons::EYE, 14.0, faint)))
            .children(ch.has_password.then(|| icons::icon(&icons::LOCK, 12.0, faint)))
            .children(ch.temporary.then(|| text("temporary").font(theme::text().tiny).color(faint)))
            .child(el().grow(1.0))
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

    /// The name, the marks for what they are, the LIVE badge and the faint note after it.
    fn label(&self) -> El {
        let k = kit();
        let c = self.c;
        let color = if c.status.away { k.c.text_faint } else { k.c.text_base };
        let small = theme::text().tiny;
        let badge = self.badge.map(|badge| match badge {
            Badge::Role => icons::icon(&icons::SHIELD, 12.0, k.c.text_accent),
            Badge::Moderates => icons::icon(&icons::STAR, 12.0, k.c.text_muted),
        });
        let crown = self.owns_room.then(|| icons::icon(&icons::CROWN, 12.0, theme::amber()));
        let hint = if self.is_me {
            Some("you".to_owned())
        } else if self.volume == 0.0 {
            Some("muted for you".to_owned())
        } else if self.volume != 1.0 {
            Some(format!("{:.0}%", self.volume * 100.0))
        } else {
            None
        };
        row()
            .min_w(0.0)
            .shrink()
            .h_full()
            .items_center()
            .gap(space::XS)
            .ml(5.5)
            .child(text(c.nickname.clone()).font(theme::text().body).color(color).truncate())
            .children(badge)
            .children(crown)
            .children(c.sharing.then(|| self.live_badge()))
            .children(hint.map(|hint| text(hint).font(small).color(k.c.text_faint).ml(space::XXS)))
    }

    /// LIVE while they share their screen, WATCHING while you watch it.
    /// Pressing it watches when you can.
    fn live_badge(&self) -> El {
        let badge = widgets::live_badge(self.watched).help(self.live_tip()).ml(space::XXS);
        if self.watchable && !self.watched {
            let id = self.c.id;
            badge
                .key(format!("{}-live", key::user(id)))
                .cursor(rune::Cursor::Pointer)
                .hover_brightness(1.15)
                .on_press(move |app: &mut App| app.apply_tree_action(TreeAction::Watch(id)))
        } else {
            badge
        }
    }

    /// Away, sound off and the microphone, right-aligned in that order from the edge.
    fn status_marks(&self) -> Vec<El> {
        let k = kit();
        let status = self.c.status;
        let mic = self.mic().0.map(|mark| match mark {
            MicMark::Locked => icons::icon(&icons::MIC_LOCKED, 14.0, theme::red()),
            MicMark::Muted => icons::icon(&icons::MIC_OFF, 14.0, theme::red()),
            MicMark::CantSpeak => icons::icon(&icons::MIC_OFF, 14.0, k.c.text_faint),
        });
        [
            mic,
            status.deafened.then(|| icons::icon(&icons::HEADPHONES_OFF, 14.0, theme::red())),
            status.away.then(|| icons::icon(&icons::MOON, 14.0, theme::amber())),
        ]
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, mark)| if i == 0 { mark } else { mark.ml(space::XS) })
        .collect()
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

/// Someone picked up to drop on another channel: their avatar and name on a
/// raised tag, where they sat in their row, so the channel under them stays readable.
fn lifted(nickname: &str, indent: f32) -> impl Fn(&App) -> El + 'static {
    let nickname = nickname.to_owned();
    move |_| {
        let k = kit();
        let tag = row()
            .h(ROW_H)
            .pl(space::XXS)
            .pr(space::MD)
            .gap(5.5)
            .items_center()
            .radius(ROW_H / 2.0)
            .fill(k.c.layer_03)
            .border(1.0, k.c.border_strong)
            .child(el().size(AVATAR_RING, AVATAR_RING).center().child(widgets::avatar(&nickname, AVATAR)))
            .child(text(nickname.clone()).font(theme::text().body).color(k.c.text_base));
        row()
            .w_full()
            .h(ROW_H)
            .items_center()
            .child(el_spacer(indent + TEXT_X + 10.0 - AVATAR_RING / 2.0 - space::XXS))
            .child(tag)
    }
}

/// Blank room of `w` points.
fn el_spacer(w: f32) -> El {
    el().w(w.max(0.0)).h(1.0)
}

/// The line where a dragged channel lands, above or below the hovered row,
/// indented to the level it lands on.
fn insertion_line(indent: f32, zone: Zone) -> El {
    let accent = kit().c.bg_accent;
    let line = el().h(2.0).radius(1.0).fill(accent);
    let line = if zone == Zone::Before {
        line.pin(Some(indent + 4.0), Some(-1.0), Some(4.0), None)
    } else {
        line.pin(Some(indent + 4.0), None, Some(4.0), Some(-1.0))
    };
    line.key("drop-line")
}

/// Why the channel being dragged can't go where the pointer is, beside the pointer.
fn refusal(why: &str, x: f32, y: f32) -> El {
    let k = kit();
    el().anchored_rect([x, y, 1.0, 1.0], Side::Bottom, Align::Start, 14.0)
        .key("drop-refused")
        .px(space::MD)
        .py(space::XS)
        .radius(RADIUS)
        .fill(k.c.layer_03)
        .border(1.0, k.c.border_strong)
        .child(text(why.to_owned()).font(theme::text().small).color(k.c.text_muted))
}

/// A menu of the tree, closed by Escape or a press outside.
fn tree_menu(key: &str, width: f32) -> Menu {
    Menu::new(key).open(true).min_width(width).on_close(|app: &mut App| app.close_tree_menu())
}

/// A menu entry keyed `key` that closes the menu and does `action`.
fn entry(key: &str, label: &str, icon: &'static Icon, danger: bool, action: TreeAction) -> MenuItem {
    item(label, icon, danger).key(key).on_select(move |app: &mut App| app.pick_from_menu(action.clone()))
}

/// An entry that opens `which` to its side.
fn submenu(
    key: &str,
    label: &str,
    icon: &'static Icon,
    which: Submenu,
    entries: Vec<MenuEntry>,
    open: Option<Submenu>,
) -> MenuItem {
    item(label, icon, false).key(key).submenu(entries, open == Some(which)).on_submenu(move |app: &mut App, open| {
        if open {
            app.sidebar.submenu = Some(which);
        } else if app.sidebar.submenu == Some(which) {
            app.sidebar.submenu = None;
        }
    })
}

/// How loud someone is for you alone: a slider from silent to twice as loud.
fn volume_control(c: &ClientInfo, volume: f32) -> El {
    let k = kit();
    let (id, nickname) = (c.id, c.nickname.clone());
    let percent = format!("{:.0}%", volume * 100.0);
    let set = move |app: &mut App, volume: f32| {
        let action = TreeAction::SetVolume { id, nickname: nickname.clone(), volume };
        app.apply_tree_action(action);
    };
    let reset = set.clone();
    col()
        .px(space::MD)
        .pt(space::SM)
        .pb(space::XS)
        .gap(space::XXS)
        .child(text("Volume for you").font(theme::text().small).color(k.c.text_muted))
        .child(
            row()
                .gap(space::MD)
                .items_center()
                .child(
                    Slider::new("menu-user-volume", volume)
                        .range(0.0..=2.0)
                        .step(0.01)
                        .label("Volume for you")
                        .hide_label()
                        .value_text(percent.clone())
                        .width(140.0)
                        .on_change(move |app: &mut App, v: f32, _done: bool| set(app, v))
                        .build(k),
                )
                .child(text(percent).font(theme::text().body).color(k.c.text_base).w(40.0))
                .child(
                    widgets::secondary("Reset")
                        .disabled(volume == 1.0)
                        .on_press(move |app: &mut App| reset(app, 1.0))
                        .build(k)
                        .key("menu-user-volume-reset"),
                ),
        )
}

/// The channels and who is in them.
pub(super) fn channel_tree(app: &App, ui: &mut Ui) -> El {
    let Some(view) = app.shown_view() else { return el() };
    let folded = match &app.conn {
        Conn::Connected { server, .. } | Conn::Lost { server, .. } => app.settings.folded.get(server),
        Conn::Disconnected | Conn::Connecting(_) => None,
    };
    let lost = matches!(app.conn, Conn::Lost { .. });
    let drag = ui.cx.active_app_drag();
    let dragging = Dragging::of(drag.as_ref());
    let mut tree = Tree {
        view,
        folded,
        volumes: &app.settings.user_volumes,
        voice: &app.voice,
        dragging,
        hovered: None,
        watched: &app.watching,
        menu: app.menu.as_ref(),
        submenu: app.sidebar.submenu,
    };
    let rows = tree.rows();
    if dragging != Dragging::Nothing
        && let Some(pointer) = drag.as_ref().and_then(ActiveAppDragInfo::pointer)
    {
        tree.hovered = hovered(&rows, pointer, ui);
    }
    let mut children = Vec::new();
    for (row, gap) in &rows {
        children.push(tree.channel(row, *gap, ui));
        for c in &row.clients {
            children.push(tree.member(row, c, ui));
        }
    }
    let list = col().key("channel-tree").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).children(children);
    if lost { list.layer_opacity(0.45).inert() } else { list }
}

/// The row under the pointer while something is dragged, from where the rows
/// were last laid out.
fn hovered(rows: &[(ChannelRow, bool)], [px, py]: [f32; 2], ui: &Ui) -> Option<Hovered> {
    let over =
        |key: &str| ui.cx.window_layout(key).filter(|&[x, y, w, h]| px >= x && px < x + w && py >= y && py < y + h);
    rows.iter().find_map(|(row, _)| {
        let channel = row.ch.id;
        if let Some([_, y, _, h]) = over(&key::channel(channel)) {
            return Some(Hovered { channel, on_row: Some((py - y) / h.max(1.0)), pointer: [px, py] });
        }
        row.clients.iter().any(|c| over(&key::user(c.id)).is_some()).then_some(Hovered {
            channel,
            on_row: None,
            pointer: [px, py],
        })
    })
}

#[cfg(test)]
mod tests {
    use t7_proto::perms::{ChannelPerms, Perm, Permissions, Perms};
    use t7_proto::{C2S, S2C};

    use super::super::harness::{DT, LARGE, Rt, Talker, center, connected, rect, right_click, runtime, settle};
    use super::{App, key};

    /// Presses on `from`, drags to the middle of `to` and lets go there.
    fn drag(rt: &mut Rt, from: &str, to: &str) {
        let end = center(rt, to);
        drag_to(rt, from, end);
    }

    /// Presses on `from`, drags to a point and lets go there, as a hand
    /// would: a few steps, a frame after each.
    fn drag_to(rt: &mut Rt, from: &str, (tx, ty): (f32, f32)) {
        let (fx, fy) = center(rt, from);
        rt.pointer_move(fx, fy);
        rt.frame(DT);
        rt.pointer_down(fx, fy);
        rt.frame(DT);
        for i in 1..=10 {
            let t = i as f32 / 10.0;
            rt.pointer_move(fx + (tx - fx) * t, fy + (ty - fy) * t);
            rt.frame(DT);
        }
        rt.pointer_up(tx, ty);
        rt.frame(DT);
    }

    fn said(rt: &Rt) -> Vec<C2S> {
        rt.state.net.said.lock().unwrap().clone()
    }

    /// The connected scene, but this client may only do `server` on the
    /// server and `channel` in every channel.
    fn allowed(server: &[Perm], channel: &[Perm]) -> App {
        let mut app = connected();
        let view = app.view.as_mut().expect("connected");
        let perms = ChannelPerms { perms: Perms::of(channel), rename: false };
        let channels = view.channels.keys().map(|&id| (id, perms)).collect();
        view.apply(&S2C::Permissions(Permissions { server: Perms::of(server), channels }));
        app
    }

    #[test]
    fn dragging_someone_onto_a_channel_moves_them_there() {
        let mut rt = runtime(connected(), LARGE);
        settle(&mut rt);
        drag(&mut rt, "user-5", "channel-1");
        assert!(
            said(&rt).contains(&C2S::MoveMember { target: 5, channel: 1 }),
            "Priya dropped on the Lobby asks the server to move her there; sent {:?}",
            said(&rt)
        );
    }

    #[test]
    fn dragging_someone_without_the_right_to_move_them_sends_nothing() {
        let mut rt = runtime(allowed(&[Perm::View], &[Perm::View, Perm::Join]), LARGE);
        settle(&mut rt);
        drag(&mut rt, "user-5", "channel-1");
        assert!(
            !said(&rt).iter().any(|m| matches!(m, C2S::MoveMember { .. })),
            "only someone who may move people drags them; sent {:?}",
            said(&rt)
        );
    }

    #[test]
    fn a_channel_dropped_on_another_goes_before_into_or_after_it() {
        // Of Games (2): its top edge (before it, at 1), its middle (inside it, after Ranked at 0), and its bottom edge (after it, at 2).
        for (part, label, parent, position) in
            [(0.1, "before", None, 1), (0.5, "into", Some(2), 1), (0.9, "after", None, 2)]
        {
            let mut rt = runtime(connected(), LARGE);
            settle(&mut rt);
            let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("channel-2")).expect("Games");
            let [x, y, w, h] = row.rect;
            drag_to(&mut rt, "channel-6", (x + w / 2.0, y + h * part));
            let moved = C2S::MoveChannel { id: 6, parent, position };
            assert!(said(&rt).contains(&moved), "Music dropped {label} Games; sent {:?}", said(&rt));
        }
    }

    #[test]
    fn dragging_a_channel_into_its_own_sub_channel_sends_nothing() {
        let mut rt = runtime(connected(), LARGE);
        settle(&mut rt);
        drag(&mut rt, "channel-2", "channel-3");
        assert!(
            !said(&rt).iter().any(|m| matches!(m, C2S::MoveChannel { .. })),
            "Games can't go inside Ranked, its own sub-channel; sent {:?}",
            said(&rt)
        );
    }

    /// The entries of a person's menu on screen, by key.
    fn entries(rt: &Rt) -> Vec<&'static str> {
        const ALL: [&str; 11] = [
            "menu-user-watch",
            "menu-user-message",
            "menu-user-poke",
            "menu-user-move-to",
            "menu-user-roles",
            "menu-user-server-mute",
            "menu-user-moderator",
            "menu-user-kick-channel",
            "menu-user-kick-server",
            "menu-user-ban",
            "menu-user-volume",
        ];
        ALL.into_iter().filter(|key| rt.find(key).is_some()).collect()
    }

    #[test]
    fn a_persons_menu_offers_only_what_the_viewer_may_do() {
        let mut rt = runtime(allowed(&[Perm::View], &[Perm::View, Perm::Join, Perm::Speak]), LARGE);
        settle(&mut rt);
        right_click(&mut rt, "user-2");
        settle(&mut rt);
        assert_eq!(
            entries(&rt),
            ["menu-user-watch", "menu-user-message", "menu-user-poke", "menu-user-volume"],
            "a member without moderation rights gets no moderation entries"
        );
        assert!(!super::super::harness::shows(&rt, "Moderation"));

        let mut rt = runtime(allowed(&[Perm::View], &[Perm::View, Perm::Join, Perm::Kick, Perm::MuteMembers]), LARGE);
        settle(&mut rt);
        right_click(&mut rt, "user-2");
        settle(&mut rt);
        assert_eq!(
            entries(&rt),
            [
                "menu-user-watch",
                "menu-user-message",
                "menu-user-poke",
                "menu-user-server-mute",
                "menu-user-kick-channel",
                "menu-user-volume",
            ],
            "kicking and muting in the channel doesn't grant kicking from the server, banning, moving or roles"
        );

        let mut rt = runtime(connected(), LARGE);
        settle(&mut rt);
        right_click(&mut rt, "user-2");
        settle(&mut rt);
        assert_eq!(entries(&rt).len(), 11, "the owner gets every entry");
    }

    /// Two neighbours talk at once: the louder one has the wider and brighter
    /// halo, and even the loudest stays in its own row. Both go when the
    /// talking stops. Under Reduce Motion nobody has one.
    #[test]
    fn a_halo_follows_a_voice_and_stays_in_its_row() {
        const NEIGHBOURS: [u32; 2] = [6, 10];
        let halo = |rt: &Rt, who: u32| {
            let row = format!("{}/", rt.elements().into_iter().find(|e| e.key == Some(key::user(who))).unwrap().path);
            rt.elements().into_iter().find(|e| e.key.as_deref() == Some("halo") && e.path.starts_with(&row))
        };
        let mut rt = runtime(connected(), LARGE);
        settle(&mut rt);
        let mut talkers = NEIGHBOURS.map(Talker::new);
        let mut talk = |rt: &mut Rt, levels: [f32; 2]| {
            for _ in 0..60 {
                for (talker, level) in talkers.iter_mut().zip(levels) {
                    talker.say(&rt.state.voice.playback, level);
                }
                (rt.state.wake)();
                rt.frame(DT);
            }
        };

        talk(&mut rt, [1.0, 0.03]);
        let [loud, quiet] = NEIGHBOURS.map(|who| halo(&rt, who).expect("a halo"));
        assert!(loud.rect[3] > quiet.rect[3] + 1.0, "{:?} loud, {:?} quiet", loud.rect, quiet.rect);
        assert!(loud.opacity > quiet.opacity + 0.5, "{} loud, {} quiet", loud.opacity, quiet.opacity);

        talk(&mut rt, [1.0, 1.0]);
        for who in NEIGHBOURS {
            let ([_, y, _, h], [_, top, _, room]) = (halo(&rt, who).expect("a halo").rect, rect(&rt, &key::user(who)));
            assert!(h > 29.0, "as wide as it gets, not {h}");
            assert!(y >= top - 0.01 && y + h <= top + room + 0.01, "{y} and {h} tall in a row at {top}, {room} tall");
        }

        std::thread::sleep(std::time::Duration::from_millis(300));
        (rt.state.wake)();
        settle(&mut rt);
        for who in NEIGHBOURS {
            assert!(halo(&rt, who).is_none_or(|halo| halo.opacity < 0.01), "nobody talks");
        }

        rt.set_system_reduced_motion(true);
        talk(&mut rt, [1.0, 1.0]);
        assert!(NEIGHBOURS.iter().all(|&who| halo(&rt, who).is_none()), "nothing may move");
    }

    /// Someone the server says joined fades into the tree, as they would
    /// after a click: Rune mounts changes no input caused at once unless
    /// the poll that applied them asks for motion.
    #[test]
    fn someone_the_server_says_joined_fades_in() {
        let mut app = connected();
        let (server, events) = std::sync::mpsc::channel();
        app.net.rx = events;
        let mut rt = runtime(app, LARGE);
        settle(&mut rt);
        assert!(rt.find("user-77").is_none());

        let joined = super::super::harness::client(77, "Noor", 1, t7_proto::ClientStatus::default());
        server.send(crate::net::NetEvent::Message(rt.state.session, S2C::ClientJoined(joined))).unwrap();
        (rt.state.wake)();
        rt.frame(DT);
        rt.frame(DT);
        let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("user-77")).expect("Noor's row");
        assert!(row.opacity < 0.99, "still fading in two frames later: opacity {}", row.opacity);
        settle(&mut rt);
        let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("user-77")).expect("Noor's row");
        assert!(row.opacity > 0.99, "and then fully there: opacity {}", row.opacity);
    }
}
