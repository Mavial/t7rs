//! The sidebar: the server you're on with its menu, the channel tree, a
//! banner when something needs you, and your own panel at the bottom with the
//! mic, sound and share buttons.

use std::time::Duration;

use rune::{Color, Cursor, El, Tx, col, el, row, text};
use rune_kit::shell::PaneState;
use rune_kit::{IconButton, IconButtonVariant, Menu, MenuItem, Placement, Skeleton, TextInput};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{ClientStatus, MAX_NICKNAME_LEN, Speech};

use super::chat::LineKind;
use super::root::Ui;
use super::widgets;
use super::{App, Conn, Lost, manages};
use crate::bindings::{Action, Binding};
use crate::icons::{self, Icon};
use crate::theme::{self, FRAME, HEADER_H, RADIUS, kit, space};

/// The sidebar's width until the person drags its edge, with room for the ping
/// beside a Mac's window buttons, and how far they may drag it.
const DEFAULT_W: f32 = 292.0;
const WIDTHS: (f32, f32) = (244.0, 400.0);
/// The button that shows and hides the sidebar.
pub(super) const TOGGLE_KEY: &str = "sidebar-toggle";
/// The panel with you in it, at the bottom.
const YOU_H: f32 = 56.0;
/// The "you" area shows your avatar only when it has this much room.
const WHO_WITH_AVATAR: f32 = 150.0;
/// The header shows the ping in figures only with this much room, which the
/// narrowest sidebar has unless a Mac's window buttons take some of it.
const HEADER_WITH_PING: f32 = 200.0;

const NO_VOICE: &str = "Voice packets aren't getting through. The server's UDP port (same number as the TCP \
                        port, 9988 by default) is probably blocked by a firewall.";

/// What the sidebar keeps between frames.
pub(super) struct Sidebar {
    /// Whether it shows, and how wide the person dragged it.
    pub(super) pane: PaneState,
    /// The nickname as typed in your menu.
    nickname: rune::TextEdit,
    /// Which side menu of a person's menu is open.
    pub(super) submenu: Option<Submenu>,
}

impl Default for Sidebar {
    fn default() -> Self {
        let pane = PaneState::new(DEFAULT_W).range(WIDTHS.0, WIDTHS.1);
        Self { pane, nickname: rune::TextEdit::default(), submenu: None }
    }
}

/// The side menus of a person's menu in the channel tree.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Submenu {
    MoveTo,
    Roles,
}

pub(super) enum Banner {
    UpdateReady(String),
    Lost(Lost),
    WhatsNew,
}

/// What the server menu offers.
#[derive(Clone, Copy)]
enum ServerAction {
    CreateChannel,
    ServerSettings,
    ClaimOwnership,
    CopyAddress,
    Disconnect,
    Reconnect,
    BackToServers,
}

/// What your own menu offers.
#[derive(Clone, Copy)]
enum YouAction {
    Away,
    Settings,
}

impl App {
    /// Restarts into the downloaded update, connecting to `connect_to`, or
    /// else wherever the command line said.
    pub(super) fn restart_to_update(&mut self, connect_to: Option<&str>) {
        let Some(exe) = self.updater.install() else { return };
        let mut restart = std::process::Command::new(&exe);
        match connect_to {
            Some(address) => restart.arg(address),
            None => restart.args(std::env::args().skip(1)),
        };
        match restart.spawn() {
            Ok(_) => self.quit = true,
            Err(e) => self.push(0, LineKind::Error, format!("Updated, but couldn't restart T7: {e}. Start it again.")),
        }
    }

    pub(super) fn banner(&self) -> Option<Banner> {
        if let Conn::Lost { why, .. } = &self.conn {
            return Some(Banner::Lost(why.clone()));
        }
        if let crate::update::Status::Ready(release) = self.updater.status() {
            return Some(Banner::UpdateReady(release.version));
        }
        (!self.unseen_notes().is_empty()).then_some(Banner::WhatsNew)
    }

    fn address(&self) -> Option<&str> {
        match &self.conn {
            Conn::Connecting(login) | Conn::Connected { login, .. } | Conn::Lost { login, .. } => Some(&login.address),
            Conn::Disconnected => None,
        }
    }

    pub(super) fn server_name(&self) -> String {
        if let Some(view) = self.shown_view() {
            return view.info.name.clone();
        }
        let Some(address) = self.address() else { return "T7".to_owned() };
        let recent = self.settings.recent.iter().find(|r| r.address == address);
        recent.map_or_else(|| address.to_owned(), |r| r.server_name.clone())
    }

    fn presence(&self) -> Option<Presence> {
        match &self.conn {
            Conn::Disconnected => None,
            Conn::Lost { .. } => Some(Presence::new(Signal::Off, "Offline".to_owned(), "Not connected".to_owned())),
            Conn::Connecting(login) => {
                Some(Presence::new(Signal::Warn, "Connecting".to_owned(), format!("Connecting to {}", login.address)))
            }
            Conn::Connected { .. } if self.voice.blocked() => {
                Some(Presence::new(Signal::Warn, "no voice".to_owned(), NO_VOICE.to_owned()))
            }
            Conn::Connected { login, .. } => {
                let ping = match self.voice.rtt().or(self.ping) {
                    Some(p) if p < Duration::from_millis(1) => "<1 ms".to_owned(),
                    Some(p) => format!("{} ms", p.as_millis()),
                    None => String::new(),
                };
                Some(Presence::new(Signal::Good, ping, format!("Connected to {}", login.address)))
            }
        }
    }

    fn apply_server_action(&mut self, action: ServerAction, tx: &mut Tx) {
        self.close_menu();
        match action {
            ServerAction::CreateChannel => self.open_create_channel(None),
            ServerAction::ServerSettings => self.open_server_settings(),
            ServerAction::ClaimOwnership => self.open_claim_ownership(),
            ServerAction::CopyAddress => {
                if let Some(address) = self.address() {
                    tx.copy(address.to_owned());
                }
            }
            ServerAction::Disconnect => self.disconnect(),
            ServerAction::Reconnect => self.reconnect(),
            ServerAction::BackToServers => {
                self.conn = Conn::Disconnected;
                self.active_tab = 0;
            }
        }
    }

    fn apply_you_action(&mut self, action: YouAction) {
        self.close_menu();
        match action {
            YouAction::Away => {
                let s = self.settings.status;
                self.set_status(ClientStatus { away: !s.away, ..s });
            }
            YouAction::Settings => self.open_voice_settings(),
        }
    }

    /// Opens your menu with the nickname you go by now in its field.
    fn toggle_your_menu(&mut self) {
        if self.menu("you").is_some() {
            self.close_menu();
        } else {
            self.sidebar.nickname = rune::TextEdit::new(self.settings.nickname.clone());
            self.open_menu("you", None);
        }
    }

    /// What your panel says under your name.
    fn status_line(&self) -> (String, Color) {
        let s = self.settings.status;
        let (text, color) = match &self.conn {
            Conn::Connected { .. } => match self.my_speech() {
                Speech::ServerMuted => ("Muted on the server", theme::red()),
                Speech::NotHere => ("Can't speak here", theme::amber()),
                Speech::Allowed if s.away => ("Away", theme::amber()),
                Speech::Allowed if s.deafened => ("Sound off", theme::red()),
                Speech::Allowed if s.muted => ("Microphone muted", theme::red()),
                Speech::Allowed if self.sharing.is_some() => ("Sharing your screen", theme::red()),
                Speech::Allowed => {
                    let channel = self.view.as_ref().and_then(ServerView::my_channel).map(|c| self.channel_name(c));
                    return (channel.map_or_else(|| "Online".to_owned(), |c| format!("In {c}")), theme::green());
                }
            },
            Conn::Connecting(_) => ("Connecting…", kit().c.text_faint),
            Conn::Disconnected | Conn::Lost { .. } => ("Offline", kit().c.text_faint),
        };
        (text.to_owned(), color)
    }
}

/// How the connection is doing, under the server's name.
struct Presence {
    signal: Signal,
    label: String,
    tooltip: String,
}

/// The color of the dot beside the connection's state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Signal {
    Off,
    Warn,
    Good,
}

impl Presence {
    fn new(signal: Signal, label: String, tooltip: String) -> Self {
        Self { signal, label, tooltip }
    }
}

const ADDRESS_SHOWN_IN_MENU: usize = 28;

/// The address beside "Copy address" in the server menu, when it is short enough.
fn address_in_menu(address: &str) -> Option<&str> {
    (address.chars().count() <= ADDRESS_SHOWN_IN_MENU).then_some(address)
}

/// The sidebar: the server header, the channel tree or the saved servers, a
/// banner when something needs you, and you.
pub(super) fn sidebar(app: &App, ui: &mut Ui) -> El {
    let width = app.sidebar.pane.width();
    let body = match app.conn {
        Conn::Disconnected => saved_servers(app, ui),
        Conn::Connecting(_) => skeleton(),
        Conn::Connected { .. } | Conn::Lost { .. } => super::tree::channel_tree(app, ui),
    };
    // The banner is a direct child of a column, so its slot closes as it
    // leaves instead of a wrapper popping out around it.
    let middle = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(space::MD)
        .pb(space::SM)
        .gap(space::SM)
        .child(col().w_full().grow(1.0).min_h(0.0).child(body))
        .children(super::whats_new::banner(app, ui));
    col()
        .key("sidebar")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header(app, width, ui))
        .child(middle)
        .child(you(app, width, ui))
}

/// The button at the start of the pane's header that shows and hides the
/// sidebar. With it hidden, the header leaves room for a Mac's window buttons.
pub(super) fn show_button(app: &App, ui: &Ui) -> El {
    let open = app.sidebar.pane.is_open();
    let window_buttons = if open { 0.0 } else { ui.cx.titlebar_inset() };
    let start = if window_buttons > 0.0 { window_buttons + space::MD - FRAME } else { space::LG };
    let label = if open { "Hide the sidebar" } else { "Show the sidebar" };
    let button = widgets::icon_button(&icons::SIDEBAR, label)
        .help(app.settings.bindings.hint(Action::ToggleSidebar, label))
        .on_press(|app: &mut App| app.sidebar.pane.toggle())
        .build(kit())
        .key(TOGGLE_KEY);
    row().pl(start).motion(kit().motion.control).child(button)
}

/// Where the header's text starts: at the edge, or after the window's own
/// buttons where a Mac puts them in the header.
fn header_start(ui: &Ui) -> f32 {
    let window_buttons = ui.cx.titlebar_inset();
    if window_buttons > 0.0 { window_buttons + space::LG } else { space::XL }
}

/// The server's name, how the connection is doing, and the server menu.
fn header(app: &App, width: f32, ui: &mut Ui) -> El {
    let k = kit();
    let start = header_start(ui);
    let presence = app.presence().map(|Presence { signal, label, tooltip }| {
        // The name needs the room more than the ping does, and hovering the dot still tells it.
        let (label, tooltip) = if signal == Signal::Good && width - start < HEADER_WITH_PING && !label.is_empty() {
            (String::new(), format!("{tooltip} · {label}"))
        } else {
            (label, tooltip)
        };
        let color = match signal {
            Signal::Off => k.c.text_faint,
            Signal::Warn => theme::amber(),
            Signal::Good => theme::green(),
        };
        row()
            .key("presence")
            .h(20.0)
            .gap(space::SM)
            .items_center()
            .child(widgets::dot(color, 7.0))
            .children((!label.is_empty()).then(|| text(label).font(theme::text().small).color(k.c.text_faint)))
            .help(tooltip)
    });
    let name = text(app.server_name()).font(theme::text().strong).color(k.c.text_base).truncate().grow(1.0).min_w(0.0);
    let header = row()
        .key("sidebar-header")
        .w_full()
        .h(HEADER_H)
        .pl(start)
        .pr(10.0)
        .gap(10.0)
        .items_center()
        .child(name.key("server-name"))
        .children(presence)
        .child(server_button(app, ui));
    widgets::moves_window(header, ui)
}

/// The ⋯ menu for the server you're on, or a + to connect to one.
fn server_button(app: &App, ui: &mut Ui) -> El {
    let k = kit();
    let Some(address) = app.address() else {
        let tip = app.settings.bindings.hint(Action::OpenConnect, "Connect to a server");
        return widgets::icon_button(&icons::PLUS, "Connect to a server")
            .help(tip)
            .side(widgets::TOGGLE)
            .on_press(|app: &mut App| app.open_connect_form())
            .build(k)
            .key("server-connect");
    };
    let open = app.menu("server").is_some();
    let button = widgets::icon_button(&icons::DOTS, "Server menu")
        .side(widgets::TOGGLE)
        .expanded(open)
        .on_press(|app: &mut App| {
            if app.menu("server").is_some() {
                app.close_menu();
            } else {
                app.open_menu("server", None);
            }
        })
        .build(k)
        .key("server-menu");
    let lost = matches!(app.conn, Conn::Lost { .. });
    let menu = Menu::new("menu-server")
        .trigger(button)
        .open(open)
        .placement(Placement::BottomEnd)
        .min_width(if lost { 220.0 } else { 240.0 })
        .on_close(|app: &mut App| app.close_menu());
    let menu = if !open {
        menu
    } else if lost {
        lost_menu(menu, address)
    } else {
        server_menu(menu, app.view.as_ref(), address)
    };
    menu.build(k, ui.layer)
}

/// A server-menu entry that does `action`.
fn server_item(key: &str, label: &str, icon: &'static Icon, action: ServerAction) -> MenuItem {
    widgets::menu_item(label, icon, false)
        .key(key)
        .on_select_tx(move |app: &mut App, tx: &mut Tx| app.apply_server_action(action, tx))
}

fn copy_address(address: &str) -> MenuItem {
    let copy = server_item("menu-server-copy", "Copy address", &icons::COPY, ServerAction::CopyAddress);
    match address_in_menu(address) {
        Some(address) => copy.shortcut(address),
        None => copy,
    }
}

fn lost_menu(menu: Menu, address: &str) -> Menu {
    menu.item(server_item("menu-server-reconnect", "Reconnect", &icons::ARROW_RIGHT, ServerAction::Reconnect))
        .item(copy_address(address))
        .item(server_item("menu-server-back", "Back to servers", &icons::CLOSE, ServerAction::BackToServers))
}

fn server_menu(mut menu: Menu, view: Option<&ServerView>, address: &str) -> Menu {
    if let Some(view) = view {
        let create = if manages(view, Scope::Server) {
            Some("Create channel…")
        } else {
            view.may(Perm::CreateTemporary).then_some("Create temporary channel…")
        };
        if let Some(label) = create {
            menu = menu
                .item(server_item("menu-server-create", label, &icons::PLUS, ServerAction::CreateChannel))
                .separator();
        }
        if view.may(Perm::ManageRoles) || view.may(Perm::Ban) {
            let action = ServerAction::ServerSettings;
            menu = menu.item(server_item("menu-server-settings", "Server settings…", &icons::SLIDERS, action));
        }
        menu = if view.is_owner() {
            menu.item(
                widgets::menu_item("You own this server", &icons::KEY, false).key("menu-server-owner").disabled(true),
            )
        } else {
            let action = ServerAction::ClaimOwnership;
            menu.item(server_item("menu-server-claim", "Claim ownership…", &icons::KEY, action))
        };
        menu = menu.separator();
    }
    let leave = if view.is_some() { "Disconnect" } else { "Cancel" };
    menu.item(copy_address(address)).item(
        widgets::menu_item(leave, &icons::POWER, true)
            .key("menu-server-disconnect")
            .on_select_tx(|app: &mut App, tx: &mut Tx| app.apply_server_action(ServerAction::Disconnect, tx)),
    )
}

/// The servers you've been on, newest first; pressing one connects.
fn saved_servers(app: &App, ui: &mut Ui) -> El {
    let k = kit();
    if app.settings.recent.is_empty() {
        return col()
            .w_full()
            .pt(14.0)
            .pl(space::MD)
            .child(text("Servers you join show up here.").font(theme::text().small.lh(16.0)).color(k.c.text_faint));
    }
    let rows = app.settings.recent.iter().enumerate().map(|(i, r)| {
        let row_key = format!("server-{i}");
        let address = r.address.clone();
        let open = app.menu(&row_key);
        let lit = open.is_some();
        let fill = if lit { k.c.pressed } else { k.c.hover.alpha(0.0) };
        let menu_key = row_key.clone();
        let el = row()
            .key(row_key)
            .w_full()
            .h(44.0)
            .gap(space::MD)
            .pl(space::MD)
            .pr(space::MD)
            .items_center()
            .radius(RADIUS)
            .fill(fill)
            .hover_fill(k.c.hover)
            .cursor(Cursor::Pointer)
            .child(widgets::avatar(&r.server_name, 24.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(r.server_name.clone()).font(theme::text().body.lh(17.0)).color(k.c.text_base).truncate(),
                    )
                    .child(text(r.address.clone()).font(theme::text().tiny).color(k.c.text_faint).truncate()),
            )
            .on_press(move |app: &mut App| {
                let nickname = app.settings.nickname.clone();
                app.connect(address.clone(), nickname, String::new());
            })
            .on_secondary_press(move |app: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
                app.open_menu(menu_key.clone(), Some(at));
            });
        if let Some(at) = open.and_then(|m| m.at) {
            let address = r.address.clone();
            Menu::new("menu-saved")
                .open(true)
                .min_width(180.0)
                .at(at.x, at.y)
                .on_close(|app: &mut App| app.close_menu())
                .item(widgets::menu_item("Connect", &icons::ARROW_RIGHT, false).key("menu-saved-connect").on_select(
                    move |app: &mut App| {
                        app.close_menu();
                        let nickname = app.settings.nickname.clone();
                        app.connect(address.clone(), nickname, String::new());
                    },
                ))
                .item(widgets::menu_item("Remove from list", &icons::TRASH, true).key("menu-saved-remove").on_select(
                    move |app: &mut App| {
                        app.close_menu();
                        if i < app.settings.recent.len() {
                            app.settings.recent.remove(i);
                        }
                    },
                ))
                .build_overlay(k, ui.layer);
        }
        el.transition(rune::Transition::opacity())
    });
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pt(space::XS)
        .child(
            row()
                .h(28.0)
                .pl(space::MD)
                .items_center()
                .child(text("Servers").font(theme::text().label).color(k.c.text_muted)),
        )
        .child(
            col().key("saved-servers").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec::default()).children(rows),
        )
}

/// Where the channels will be while the server sends them: a few rows that pulse.
fn skeleton() -> El {
    let k = kit();
    let shade = k.c.layer_01;
    let rows = [0.7, 0.4, 0.55, 0.45, 0.6, 0.35, 0.5].into_iter().enumerate().map(|(i, width)| {
        let member = i % 3 != 0;
        let mark = if member {
            Skeleton::new().circle(16.0).color(shade).build(k)
        } else {
            Skeleton::new().size(14.0, 10.0).radius(3.0).color(shade).build(k)
        };
        // The bars' lengths stand in for names, as a fraction of the sidebar.
        let bar = Skeleton::new().size(240.0 * width, 10.0).radius(4.0).color(shade).build(k);
        row()
            .w_full()
            .h(30.0)
            .pl(if member { 30.0 } else { space::MD })
            .items_center()
            .child(row().w(24.0).items_center().child(mark))
            .child(bar)
    });
    col().key("channel-skeleton").w_full().children(rows)
}

/// You at the bottom: your name and how you're doing, your menu, and the mic,
/// sound and screen-share buttons.
fn you(app: &App, width: f32, ui: &mut Ui) -> El {
    let who_w = width - 14.0 - 3.0 * (widgets::TOGGLE + space::XXS);
    row()
        .key("you")
        .w_full()
        .h(YOU_H)
        .pl(space::SM)
        .pr(space::MD)
        .gap(space::XXS)
        .items_center()
        .child(who(app, who_w >= WHO_WITH_AVATAR, ui))
        .children(voice_buttons(app))
        // S7's button, in a toggle's slot so your name keeps the rest of the row.
        .child(
            el().w(widgets::TOGGLE)
                .max_w(widgets::TOGGLE)
                .h(widgets::TOGGLE)
                .child(super::sharing::share_button(app, ui)),
        )
}

/// Your avatar, name and status line; pressing it opens your menu.
fn who(app: &App, with_avatar: bool, ui: &mut Ui) -> El {
    let k = kit();
    let open = app.menu("you").is_some();
    let me = app.view.as_ref().and_then(ServerView::me);
    let nick = me.map_or(app.settings.nickname.as_str(), |c| &c.nickname);
    let (status, color) = app.status_line();
    let fill = if open { k.c.pressed } else { k.c.hover.alpha(0.0) };
    let trigger = row()
        .key("your-menu")
        .grow(1.0)
        .min_w(0.0)
        .h(44.0)
        // The talking ring takes 2.5 points around the avatar; the padding and
        // the gap give them back so your status line keeps its room.
        .pl(if with_avatar { space::SM - 2.5 } else { space::SM })
        .pr(space::SM)
        .gap(9.0 - 2.5)
        .items_center()
        .radius(8.0)
        .fill(fill)
        .hover_fill(k.c.hover)
        .cursor(Cursor::Pointer)
        .children(with_avatar.then(|| widgets::talking_avatar(nick, 32.0, Some(&app.voice.mine), ui)))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .min_w(0.0)
                        .gap(space::SM)
                        .items_center()
                        .child(
                            text(nick.to_owned())
                                .font(theme::text().strong.lh(17.0))
                                .color(k.c.text_base)
                                .truncate()
                                .shrink(),
                        )
                        .child(icons::icon(&icons::CHEVRON_DOWN, 11.0, k.c.text_faint).rotate(if open {
                            std::f32::consts::PI
                        } else {
                            0.0
                        })),
                )
                .child(text(status).font(theme::text().small).color(color).truncate()),
        )
        .on_press(|app: &mut App| app.toggle_your_menu());
    let menu = Menu::new("menu-you")
        .trigger(trigger)
        .open(open)
        .placement(Placement::TopStart)
        .min_width(250.0)
        .on_close(|app: &mut App| app.close_menu());
    let menu = if open { your_menu(app, menu) } else { menu };
    menu.build(k, ui.layer).grow(1.0).min_w(0.0)
}

fn your_menu(app: &App, menu: Menu) -> Menu {
    let k = kit();
    let connected = matches!(app.conn, Conn::Connected { .. });
    let away = app.settings.status.away;
    let nickname = col()
        .px(space::MD)
        .pt(space::SM)
        .pb(space::MD)
        .gap(5.0)
        .child(text("Nickname").font(theme::text().tiny).color(k.c.text_faint))
        .child(
            TextInput::new(&app.sidebar.nickname)
                .label("Nickname")
                .on_edit(|app: &mut App| &mut app.sidebar.nickname)
                .on_change(|app: &mut App, _tx: &mut Tx| app.settings.nickname = app.sidebar.nickname.text.clone())
                .on_submit(|app: &mut App, _tx: &mut Tx| app.close_menu())
                .max_len(MAX_NICKNAME_LEN)
                .build(k)
                .key("menu-you-nickname"),
        )
        .children(
            connected.then(|| text("Used the next time you connect").font(theme::text().tiny).color(k.c.text_faint)),
        );
    let shortcut = |action| app.settings.bindings.get(action, None).map_or_else(String::new, Binding::label);
    let moon = if away { theme::amber() } else { k.c.icon_muted };
    menu.custom(nickname)
        .separator()
        .item(
            MenuItem::new("Away")
                .key("menu-you-away")
                .lead(icons::icon(&icons::MOON, 14.0, moon))
                .checked(away)
                .shortcut(shortcut(Action::ToggleAway))
                .on_select(|app: &mut App| app.apply_you_action(YouAction::Away)),
        )
        .item(
            widgets::menu_item("Settings…", &icons::SLIDERS, false)
                .key("menu-you-settings")
                .shortcut(shortcut(Action::OpenSettings))
                .on_select(|app: &mut App| app.apply_you_action(YouAction::Settings)),
        )
}

/// The mic and sound toggles, or the mic held off when you may not speak.
fn voice_buttons(app: &App) -> [El; 2] {
    let s = app.settings.status;
    let mic = match app.my_speech() {
        Speech::Allowed => {
            let tip = app
                .settings
                .bindings
                .hint(Action::ToggleMic, if s.muted { "Unmute microphone" } else { "Mute microphone" });
            toggle("mic", s.muted, &icons::MIC, &icons::MIC_OFF, &tip, |s| ClientStatus { muted: !s.muted, ..s })
        }
        Speech::NotHere => held("You can't speak in this channel", &icons::MIC_OFF),
        Speech::ServerMuted => {
            held("A moderator muted you on the server. Only a moderator can unmute you.", &icons::MIC_LOCKED)
        }
    };
    let tip =
        app.settings.bindings.hint(Action::ToggleSound, if s.deafened { "Turn sound on" } else { "Turn sound off" });
    let sound = toggle("sound", s.deafened, &icons::HEADPHONES, &icons::HEADPHONES_OFF, &tip, |s| ClientStatus {
        deafened: !s.deafened,
        ..s
    });
    [mic, sound]
}

/// A voice toggle: its icon, red and on a red wash while it's off.
fn toggle(
    key: &str,
    off: bool,
    on_icon: &'static Icon,
    off_icon: &'static Icon,
    tip: &str,
    flip: impl Fn(ClientStatus) -> ClientStatus + 'static,
) -> El {
    let k = kit();
    let red = theme::red();
    let icon = if off { off_icon } else { on_icon };
    let button = IconButton::from_el_with(move |ink| icons::icon(icon, 16.0, if off { red } else { ink }))
        .variant(IconButtonVariant::Ghost)
        .label(tip)
        .help(tip)
        .side(widgets::TOGGLE)
        .pressed(off)
        .on_press(move |app: &mut App| {
            let s = flip(app.settings.status);
            app.set_status(s);
        })
        .build(k)
        .key(key.to_owned());
    widgets::red_wash(off, button)
}

/// The mic when you may not turn it on, with why.
fn held(why: &str, icon: &'static Icon) -> El {
    widgets::icon_button(icon, why).side(widgets::TOGGLE).disabled(true).build(kit()).key("mic")
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime, TitlebarAction};
    use t7_proto::C2S;

    use super::super::harness;
    use super::*;

    fn rect(rt: &Runtime<App>, key: &str) -> [f32; 4] {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}")).rect
    }

    #[test]
    fn the_voice_buttons_and_away_tell_the_server() {
        let mut rt = harness::runtime(harness::connected(), harness::LARGE);
        harness::settle(&mut rt);
        harness::sent(&rt);
        let mut status = ClientStatus::default();
        for button in ["mic", "sound", "menu-you-away", "mic", "menu-you-away", "sound"] {
            if button == "menu-you-away" {
                harness::click(&mut rt, "your-menu");
                harness::settle(&mut rt);
            }
            harness::click(&mut rt, button);
            harness::settle(&mut rt);
            let changed = match button {
                "mic" => &mut status.muted,
                "sound" => &mut status.deafened,
                _ => &mut status.away,
            };
            *changed = !*changed;
            assert_eq!(harness::sent(&rt), [C2S::SetStatus(status)], "{button}");
            assert_eq!(rt.state.settings.status, status, "{button}");
        }
    }

    /// T7's window as a Mac draws it, on any system.
    fn on_a_mac(app: App, size: (f32, f32)) -> Runtime<App> {
        let mut rt = crate::shell::app(app).headless_runtime(size, Env::new(true, 1.0));
        harness::settle(&mut rt);
        rt
    }

    /// Whether dragging from this point moves the window.
    fn moves_window(rt: &mut Runtime<App>, (x, y): (f32, f32)) -> bool {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        let pressed = rt.take_titlebar_action();
        rt.pointer_move(x + 10.0, y);
        let dragged = rt.take_titlebar_action();
        rt.pointer_up(x + 10.0, y);
        pressed.or(dragged) == Some(TitlebarAction::Drag)
    }

    #[test]
    fn the_header_rows_move_a_macs_window_and_their_buttons_dont() {
        let mut rt = on_a_mac(harness::connected(), harness::LARGE);
        let name = harness::center(&rt, "server-name");
        assert!(moves_window(&mut rt, name), "the server's name");
        let beside_the_title = (rect(&rt, "pane-header")[0] + 4.0, name.1);
        assert!(moves_window(&mut rt, beside_the_title), "the pane's header");
        for button in ["server-menu", "tab-0"] {
            let button_at = harness::center(&rt, button);
            assert!(!moves_window(&mut rt, button_at), "{button} is for pressing");
        }

        let mut start = on_a_mac(harness::disconnected(), harness::LARGE);
        assert!(moves_window(&mut start, (700.0, 20.0)), "the start screen, above its form");

        let mut elsewhere = harness::runtime(harness::connected(), harness::LARGE);
        assert!(!moves_window(&mut elsewhere, name), "other systems have their own title bar for it");
    }

    #[test]
    fn the_server_name_sits_beside_a_macs_window_buttons() {
        for (width, ping) in [(DEFAULT_W, true), (WIDTHS.0, false)] {
            let mut app = harness::connected();
            app.sidebar.pane.set_width(width);
            let rt = on_a_mac(app, harness::LARGE);
            let chrome = crate::shell::CHROME;
            let [_, y, _, h] = chrome.traffic_light_rects().expect("a Mac's window buttons")[2];
            let name = rect(&rt, "server-name");
            assert!(name[0] >= chrome.titlebar_inset() + space::MD, "{width}: the name at {} is under them", name[0]);
            assert!((y + h / 2.0 - (name[1] + name[3] / 2.0)).abs() <= 0.5, "{width}: they are level with the name");
            assert!(name[2] >= 84.0, "{width}: \"Friday Night\" wants 84 points and has {}", name[2]);
            assert_eq!(harness::shows(&rt, "23 ms"), ping, "{width}: the ping gives way to the name");
        }
    }

    #[test]
    fn the_sidebar_hides_and_comes_back_by_its_button_or_the_shortcut() {
        let mut rt = on_a_mac(harness::connected(), harness::LARGE);
        let pane = rect(&rt, "main-pane");
        let by_button = |rt: &mut Runtime<App>| harness::click(rt, TOGGLE_KEY);
        let by_shortcut = |rt: &mut Runtime<App>| {
            let command = if cfg!(target_os = "macos") { rune::Mods::CMD } else { rune::Mods::CTRL };
            harness::press(rt, rune::Key::Text("b".into()), rune::Mods { shift: true, ..command });
        };
        for toggle in [&by_button as &dyn Fn(&mut Runtime<App>), &by_shortcut] {
            toggle(&mut rt);
            harness::settle(&mut rt);
            assert!(!harness::shows(&rt, "Friday Night"), "the sidebar is away");
            assert_eq!(rect(&rt, "main-pane")[0], FRAME, "the pane has the whole window");
            let [_, _, buttons_end, _] = crate::shell::CHROME.traffic_light_rects().expect("a Mac's window buttons")[2];
            let shows_it = rect(&rt, TOGGLE_KEY)[0];
            assert!(shows_it > buttons_end, "the button at {shows_it} is under the window's own");
            toggle(&mut rt);
            harness::settle(&mut rt);
            assert!(harness::shows(&rt, "Friday Night"));
            assert_eq!(rect(&rt, "main-pane"), pane);
        }
    }
}
