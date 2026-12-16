//! The sidebar: the server you're on with its menu, the channel tree, a
//! banner when something needs you, and your own panel at the bottom with the
//! mic, sound and share buttons.

use std::time::Duration;

use egui::{Align2, CornerRadius, FontId, Layout, Margin, PopupCloseBehavior, RectAlign, RichText, Sense, vec2};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{MAX_NICKNAME_LEN, Speech};

use super::chat::LineKind;
use super::widgets::{
    Item, menu_button, menu_separator, menu_style, mic_held, paint_avatar, paint_speaking_ring, text_input, toggle,
    truncated,
};
use super::{App, Conn, Lost, manages};
use crate::bindings::Action;
use crate::icons::{self, Icon};
use crate::theme::{self, Btn};

pub(super) const HEADER_H: f32 = 52.0;

const NO_VOICE: &str = "Voice packets aren't getting through. The server's UDP port (same number as the TCP \
                        port, 9988 by default) is probably blocked by a firewall.";

pub(super) enum Banner {
    UpdateReady(String),
    Lost(Lost),
    WhatsNew,
}

#[derive(Clone, Copy)]
enum ServerAction {
    Connect,
    CreateChannel,
    ServerSettings,
    ClaimOwnership,
    CopyAddress,
    Disconnect,
    Reconnect,
    BackToServers,
}

#[derive(Clone, Copy)]
enum YouAction {
    Away,
    Settings,
}

impl App {
    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui) {
        let window = ui.ctx().content_rect().width();
        egui::Panel::left("sidebar")
            .frame(egui::Frame::new().fill(theme::PANEL))
            .resizable(true)
            .show_separator_line(false)
            .default_size(280.0)
            .size_range(220.0..=(window * 0.32).clamp(232.0, 480.0))
            .show(ui, |ui| {
                self.sidebar_header(ui);
                self.me_panel(ui);
                self.banner_slot(ui);
                let body = egui::Frame::new().inner_margin(Margin { left: 8, right: 8, top: 0, bottom: 6 });
                body.show(ui, |ui| match self.conn {
                    Conn::Disconnected => self.saved_servers(ui),
                    Conn::Connecting(_) => skeleton(ui),
                    Conn::Connected { .. } | Conn::Lost { .. } => self.channel_tree(ui),
                });
            });
    }

    fn saved_servers(&mut self, ui: &mut egui::Ui) {
        if self.settings.recent.is_empty() {
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("Servers you join show up here.").size(12.0).color(theme::TEXT_FAINT));
            });
            return;
        }
        let (mut connect_to, mut forget) = (None, None);
        ui.add_space(4.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        let label_pos = egui::pos2(rect.left() + 8.0, rect.center().y);
        ui.painter().text(label_pos, Align2::LEFT_CENTER, "SERVERS", FontId::proportional(11.0), theme::TEXT_FAINT);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, r) in self.settings.recent.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                let p = ui.painter();
                if resp.hovered() || resp.context_menu_opened() {
                    p.rect_filled(rect, CornerRadius::same(6), theme::SURFACE_HOVER);
                }
                paint_avatar(p, egui::pos2(rect.left() + 20.0, rect.center().y), 12.0, &r.server_name);
                let x = rect.left() + 40.0;
                let width = rect.right() - 8.0 - x;
                let name = truncated(ui, &r.server_name, FontId::proportional(13.0), theme::TEXT, width);
                let address = truncated(ui, &r.address, FontId::proportional(11.0), theme::TEXT_FAINT, width);
                let top = rect.center().y - f32::midpoint(name.size().y, address.size().y);
                let name_h = name.size().y;
                p.galley(egui::pos2(x, top), name, theme::TEXT);
                p.galley(egui::pos2(x, top + name_h), address, theme::TEXT_FAINT);
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    connect_to = Some(r.address.clone());
                }
                resp.context_menu(|ui| {
                    menu_style(ui, 180.0);
                    if ui.add(Item::new(Icon::ArrowRight, "Connect")).clicked() {
                        connect_to = Some(r.address.clone());
                        ui.close();
                    }
                    if ui.add(Item::new(Icon::Trash, "Remove from list").danger()).clicked() {
                        forget = Some(i);
                        ui.close();
                    }
                });
            }
        });
        if let Some(i) = forget {
            self.settings.recent.remove(i);
        }
        if let Some(address) = connect_to {
            let nickname = self.settings.nickname.clone();
            self.connect(address, nickname, String::new());
        }
    }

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
            Conn::Lost { .. } => {
                Some(Presence::new(theme::TEXT_FAINT, "Offline".to_owned(), "Not connected".to_owned()))
            }
            Conn::Connecting(login) => {
                Some(Presence::new(theme::AMBER, "Connecting".to_owned(), format!("Connecting to {}", login.address)))
            }
            Conn::Connected { .. } if self.voice.blocked() => {
                Some(Presence::new(theme::AMBER, "no voice".to_owned(), NO_VOICE.to_owned()))
            }
            Conn::Connected { login, .. } => {
                let ping = match self.voice.rtt().or(self.ping) {
                    Some(p) if p < Duration::from_millis(1) => "<1 ms".to_owned(),
                    Some(p) => format!("{} ms", p.as_millis()),
                    None => String::new(),
                };
                Some(Presence::new(theme::GREEN, ping, format!("Connected to {}", login.address)))
            }
        }
    }

    fn sidebar_header(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new().inner_margin(Margin { left: 16, right: 10, top: 0, bottom: 0 });
        let mut picked = None;
        egui::Panel::top("server").frame(frame).exact_size(HEADER_H).show_separator_line(false).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                picked = self.server_button(ui);
                if let Some(Presence { color, label, tooltip }) = self.presence() {
                    presence_dot(ui, color, &label).on_hover_text(tooltip);
                }
                let name = self.server_name();
                let galley = truncated(ui, &name, FontId::proportional(14.5), theme::TEXT, ui.available_width());
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), galley.size().y), Sense::hover());
                ui.painter().galley(rect.left_top(), galley, theme::TEXT);
            });
        });
        match picked {
            Some(ServerAction::Connect) => self.open_connect_form(),
            Some(ServerAction::CreateChannel) => self.open_create_channel(None),
            Some(ServerAction::ServerSettings) => self.open_server_settings(),
            Some(ServerAction::ClaimOwnership) => self.open_claim_ownership(),
            Some(ServerAction::CopyAddress) => {
                if let Some(address) = self.address() {
                    ui.ctx().copy_text(address.to_owned());
                }
            }
            Some(ServerAction::Disconnect) => self.disconnect(),
            Some(ServerAction::Reconnect) => self.reconnect(),
            Some(ServerAction::BackToServers) => {
                self.conn = Conn::Disconnected;
                self.active_tab = 0;
            }
            None => {}
        }
    }

    fn server_button(&self, ui: &mut egui::Ui) -> Option<ServerAction> {
        let Some(address) = self.address() else {
            let tip = self.settings.bindings.hint(ui.ctx(), Action::OpenConnect, "Connect to a server");
            let resp = menu_button(ui, Icon::Plus).on_hover_text(tip);
            return resp.clicked().then_some(ServerAction::Connect);
        };
        let resp = menu_button(ui, Icon::Dots);
        let mut picked = None;
        let lost = matches!(self.conn, Conn::Lost { .. });
        egui::Popup::menu(&resp).align(RectAlign::BOTTOM_END).show(|ui| {
            picked = if lost { lost_menu(ui, address) } else { server_menu(ui, self.view.as_ref(), address) };
        });
        picked
    }

    fn banner_slot(&mut self, ui: &mut egui::Ui) {
        let Some(banner) = self.banner() else { return };
        let (mut clicked, mut closed) = (false, false);
        let outer = egui::Frame::new().inner_margin(Margin { left: 8, right: 8, top: 2, bottom: 8 });
        egui::Panel::bottom("banner").frame(outer).show_separator_line(false).show(ui, |ui| {
            let (fill, icon, icon_color, (headline, detail), (label, primary, tip)) = match &banner {
                Banner::UpdateReady(version) => (
                    theme::ACCENT_BG,
                    Icon::Update,
                    theme::ACCENT_TEXT,
                    (format!("T7 {version} is ready"), None),
                    ("Restart", true, "T7 restarts with the update and reconnects."),
                ),
                Banner::Lost(why) => (
                    theme::RED.gamma_multiply(0.12),
                    Icon::Warning,
                    theme::RED,
                    (why.headline.clone(), Some(why.detail.clone())),
                    ("Reconnect", false, "Connect to this server again"),
                ),
                Banner::WhatsNew => {
                    (clicked, closed) = whats_new_banner(ui, self.version);
                    return;
                }
            };
            banner_frame(fill).show(ui, |ui| {
                let width = ui.available_width();
                let label_w = |text: &str| {
                    ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(12.5), theme::TEXT).size().x
                };
                let button_w = label_w("Reconnect").max(label_w(label)) + 20.0;
                let text_w = width - BANNER_TEXT_X - 8.0 - button_w;
                let p = ui.painter();
                let headline = p.layout(headline, FontId::proportional(12.5), theme::TEXT, text_w);
                let detail = detail.map(|d| p.layout(d, FontId::proportional(11.5), theme::TEXT_DIM, text_w));
                let text_h = headline.size().y + detail.as_ref().map_or(0.0, |d| d.size().y + 1.0);
                let (rect, _) = ui.allocate_exact_size(vec2(width, text_h.max(BANNER_ROW_H)), Sense::hover());
                banner_icon(ui, rect, icon, icon_color);
                let mut text_pos = egui::pos2(rect.left() + BANNER_TEXT_X, rect.center().y - text_h / 2.0);
                let headline_h = headline.size().y;
                ui.painter().galley(text_pos, headline, theme::TEXT);
                if let Some(detail) = detail {
                    text_pos.y += headline_h + 1.0;
                    ui.painter().galley(text_pos, detail, theme::TEXT_DIM);
                }
                let slot =
                    egui::Rect::from_min_max(egui::pos2(rect.right() - button_w, rect.top()), rect.right_bottom());
                let button = if primary { Btn::primary(label) } else { Btn::secondary(label) };
                clicked = ui.put(slot, button.small()).on_hover_text(tip).clicked();
            });
        });
        match banner {
            Banner::UpdateReady(_) if clicked => self.restart_to_update(None),
            Banner::Lost(_) if clicked => self.reconnect(),
            Banner::WhatsNew if clicked => self.open_whats_new(),
            Banner::WhatsNew if closed => self.saw_notes(),
            _ => {}
        }
    }

    fn me_panel(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new().inner_margin(Margin { left: 6, right: 8, top: 0, bottom: 0 });
        egui::Panel::bottom("me").frame(frame).exact_size(56.0).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let who_w = (ui.available_width() - 3.0 * (32.0 + 2.0)).max(60.0);
                let who = self.who(ui, who_w);
                self.your_menu(&who);
                self.voice_buttons(ui);
                self.share_button(ui);
            });
        });
    }

    fn status_line(&self) -> (String, egui::Color32) {
        let s = self.settings.status;
        let (text, color) = match &self.conn {
            Conn::Connected { .. } => match self.my_speech() {
                Speech::ServerMuted => ("Muted on the server", theme::RED),
                Speech::NotHere => ("Can't speak here", theme::AMBER),
                Speech::Allowed if s.away => ("Away", theme::AMBER),
                Speech::Allowed if s.deafened => ("Sound off", theme::RED),
                Speech::Allowed if s.muted => ("Microphone muted", theme::RED),
                Speech::Allowed if self.sharing.is_some() => ("Sharing your screen", theme::RED),
                Speech::Allowed => {
                    let channel = self.view.as_ref().and_then(ServerView::my_channel).map(|c| self.channel_name(c));
                    return (channel.map_or_else(|| "Online".to_owned(), |c| format!("In {c}")), theme::GREEN);
                }
            },
            Conn::Connecting(_) => ("Connecting…", theme::TEXT_FAINT),
            Conn::Disconnected | Conn::Lost { .. } => ("Offline", theme::TEXT_FAINT),
        };
        (text.to_owned(), color)
    }

    fn who(&self, ui: &mut egui::Ui, width: f32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 44.0), Sense::click());
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
        let p = ui.painter();
        if open || resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(8), theme::SURFACE_HOVER);
        }
        let nick = self.view.as_ref().and_then(ServerView::me).map_or(self.settings.nickname.as_str(), |c| &c.nickname);
        let mut x = rect.left() + 6.0;
        if width >= 150.0 {
            let center = egui::pos2(x + 16.0, rect.center().y);
            paint_avatar(p, center, 16.0, nick);
            if self.voice.shared.transmitting() {
                paint_speaking_ring(p, center, 16.0);
            }
            x += 32.0 + 9.0;
        }
        let text_w = rect.right() - 6.0 - x;
        let (status, color) = self.status_line();
        let name = truncated(ui, nick, FontId::proportional(13.0), theme::TEXT, text_w - 16.0);
        let status = truncated(ui, &status, FontId::proportional(11.5), color, text_w);
        let top = rect.center().y - f32::midpoint(name.size().y, status.size().y);
        let chevron_x = x + name.size().x + 9.0;
        let chevron_y = top + name.size().y / 2.0 + 1.0;
        p.galley(egui::pos2(x, top + status.size().y), status, color);
        p.galley(egui::pos2(x, top), name, theme::TEXT);
        let chevron = egui::Rect::from_center_size(egui::pos2(chevron_x, chevron_y), vec2(11.0, 11.0));
        icons::paint(p, chevron, Icon::ChevronDown, theme::TEXT_FAINT);
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    fn your_menu(&mut self, who: &egui::Response) {
        let connected = matches!(self.conn, Conn::Connected { .. });
        let away = self.settings.status.away;
        let mut picked = None;
        let popup = egui::Popup::menu(who).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        popup.align(RectAlign::TOP_START).show(|ui| {
            menu_style(ui, 250.0);
            ui.set_max_width(250.0);
            let frame = egui::Frame::new().inner_margin(Margin { left: 8, right: 8, top: 6, bottom: 8 });
            frame.show(ui, |ui| {
                ui.label(RichText::new("Nickname").size(11.0).color(theme::TEXT_FAINT));
                ui.add_space(5.0);
                ui.add(text_input(&mut self.settings.nickname).char_limit(MAX_NICKNAME_LEN));
                if connected {
                    ui.add_space(5.0);
                    ui.label(RichText::new("Used the next time you connect").size(11.0).color(theme::TEXT_FAINT));
                }
            });
            menu_separator(ui);
            let moon = if away { theme::AMBER } else { theme::TEXT_FAINT };
            let away_key =
                self.settings.bindings.get(Action::ToggleAway, None).map_or_else(String::new, |b| b.label(ui.ctx()));
            if ui.add(Item::new(Icon::Moon, "Away").right(&away_key).icon_color(moon)).clicked() {
                picked = Some(YouAction::Away);
                ui.close();
            }
            let settings_key =
                self.settings.bindings.get(Action::OpenSettings, None).map_or_else(String::new, |b| b.label(ui.ctx()));
            if ui.add(Item::new(Icon::Sliders, "Settings…").right(&settings_key)).clicked() {
                picked = Some(YouAction::Settings);
                ui.close();
            }
        });
        match picked {
            Some(YouAction::Away) => {
                let s = self.settings.status;
                self.set_status(t7_proto::ClientStatus { away: !s.away, ..s });
            }
            Some(YouAction::Settings) => self.open_voice_settings(),
            None => {}
        }
    }

    fn voice_buttons(&mut self, ui: &mut egui::Ui) {
        let mut s = self.settings.status;
        let mic_tip = self.settings.bindings.hint(
            ui.ctx(),
            Action::ToggleMic,
            if s.muted { "Unmute microphone" } else { "Mute microphone" },
        );
        let mic = match self.my_speech() {
            Speech::Allowed => toggle(ui, &mut s.muted, Icon::Mic, Icon::MicOff, theme::RED, &mic_tip),
            Speech::NotHere => {
                mic_held(ui, Icon::MicOff, theme::TEXT_FAINT, "You can't speak in this channel");
                false
            }
            Speech::ServerMuted => {
                let tip = "A moderator muted you on the server. Only a moderator can unmute you.";
                mic_held(ui, Icon::MicLocked, theme::TEXT_FAINT, tip);
                false
            }
        };
        let sound_tip = self.settings.bindings.hint(
            ui.ctx(),
            Action::ToggleSound,
            if s.deafened { "Turn sound on" } else { "Turn sound off" },
        );
        let sound = toggle(ui, &mut s.deafened, Icon::Headphones, Icon::HeadphonesOff, theme::RED, &sound_tip);
        if mic || sound {
            self.set_status(s);
        }
    }
}

fn skeleton(ui: &mut egui::Ui) {
    ui.spacing_mut().item_spacing.y = 0.0;
    for (i, width) in [0.7, 0.4, 0.55, 0.45, 0.6, 0.35, 0.5].into_iter().enumerate() {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        let p = ui.painter();
        let member = i % 3 != 0;
        let x = rect.left() + if member { 30.0 } else { 8.0 };
        let y = rect.center().y;
        let mark = if member {
            egui::Rect::from_center_size(egui::pos2(x + 8.0, y), vec2(16.0, 16.0))
        } else {
            egui::Rect::from_min_size(egui::pos2(x, y - 5.0), vec2(14.0, 10.0))
        };
        p.rect_filled(mark, CornerRadius::same(if member { 8 } else { 3 }), theme::SURFACE);
        let bar = egui::Rect::from_min_size(egui::pos2(x + 24.0, y - 5.0), vec2(rect.width() * width, 10.0));
        p.rect_filled(bar, CornerRadius::same(4), theme::SURFACE);
    }
}

struct Presence {
    color: egui::Color32,
    label: String,
    tooltip: String,
}

impl Presence {
    fn new(color: egui::Color32, label: String, tooltip: String) -> Self {
        Self { color, label, tooltip }
    }
}

fn presence_dot(ui: &mut egui::Ui, color: egui::Color32, text: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(11.5), theme::TEXT_FAINT);
    let text_w = if text.is_empty() { 0.0 } else { galley.size().x + 6.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(7.0 + text_w, 20.0), Sense::hover());
    ui.painter().circle_filled(egui::pos2(rect.left() + 3.5, rect.center().y), 3.5, color);
    let pos = egui::pos2(rect.left() + 13.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, theme::TEXT_FAINT);
    resp
}

const ADDRESS_SHOWN_IN_MENU: usize = 28;

fn copy_address(address: &str) -> Item<'_> {
    let copy = Item::new(Icon::Copy, "Copy address");
    if address.chars().count() <= ADDRESS_SHOWN_IN_MENU { copy.right(address) } else { copy }
}

fn lost_menu(ui: &mut egui::Ui, address: &str) -> Option<ServerAction> {
    menu_style(ui, 220.0);
    let mut picked = None;
    let copy = copy_address(address);
    for (item, action) in [
        (Item::new(Icon::ArrowRight, "Reconnect"), ServerAction::Reconnect),
        (copy, ServerAction::CopyAddress),
        (Item::new(Icon::Cross, "Back to servers"), ServerAction::BackToServers),
    ] {
        if ui.add(item).clicked() {
            picked = Some(action);
            ui.close();
        }
    }
    picked
}

fn server_menu(ui: &mut egui::Ui, view: Option<&ServerView>, address: &str) -> Option<ServerAction> {
    menu_style(ui, 240.0);
    let mut picked = None;
    let mut item = |ui: &mut egui::Ui, item: Item, action| {
        if ui.add(item).clicked() {
            picked = Some(action);
            ui.close();
        }
    };
    if let Some(view) = view {
        let create = if manages(view, Scope::Server) {
            Some("Create channel…")
        } else {
            view.may(Perm::CreateTemporary).then_some("Create temporary channel…")
        };
        if let Some(label) = create {
            item(ui, Item::new(Icon::Plus, label), ServerAction::CreateChannel);
            menu_separator(ui);
        }
        if view.may(Perm::ManageRoles) || view.may(Perm::Ban) {
            item(ui, Item::new(Icon::Sliders, "Server settings…"), ServerAction::ServerSettings);
        }
        if view.is_owner() {
            ui.add_enabled(false, Item::new(Icon::Key, "You own this server"));
        } else {
            item(ui, Item::new(Icon::Key, "Claim ownership…"), ServerAction::ClaimOwnership);
        }
        menu_separator(ui);
    }
    let copy = copy_address(address);
    item(ui, copy, ServerAction::CopyAddress);
    let leave = if view.is_some() { "Disconnect" } else { "Cancel" };
    item(ui, Item::new(Icon::Power, leave).danger(), ServerAction::Disconnect);
    picked
}

/// Height of a banner's row: its small button's, and the one line of text beside it.
const BANNER_ROW_H: f32 = 24.0;
/// Where a banner's text starts, right of its icon.
const BANNER_TEXT_X: f32 = 22.0;

fn banner_frame(fill: egui::Color32) -> egui::Frame {
    egui::Frame::new().fill(fill).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(10, 8))
}

fn banner_icon(ui: &egui::Ui, row: egui::Rect, icon: Icon, color: egui::Color32) {
    let rect = egui::Rect::from_center_size(egui::pos2(row.left() + 7.0, row.center().y), vec2(14.0, 14.0));
    icons::paint(ui.painter(), rect, icon, color);
}

/// The offer of the notes after an update, as one line the size of the
/// update banner's. All of it opens the notes but its ✕, which puts the
/// offer away. Returns whether each was clicked.
fn whats_new_banner(ui: &mut egui::Ui, version: &str) -> (bool, bool) {
    let frame = banner_frame(theme::ACCENT_BG);
    let size = vec2(ui.available_width(), BANNER_ROW_H + frame.inner_margin.sum().y);
    let whole = egui::Rect::from_min_size(ui.available_rect_before_wrap().min, size);
    let open = ui.interact(whole, ui.scope_id().with("whats-new"), Sense::click());
    let fill = if open.hovered() { theme::ACCENT_BG_HOVER } else { theme::ACCENT_BG };
    let mut closed = false;
    frame.fill(fill).show(ui, |ui| {
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), BANNER_ROW_H), Sense::hover());
        banner_icon(ui, row, Icon::Star, theme::ACCENT_TEXT);
        let close = egui::Rect::from_center_size(egui::pos2(row.right() - 7.0, row.center().y), vec2(18.0, 18.0));
        let text_w = close.left() - 8.0 - (row.left() + BANNER_TEXT_X);
        let text =
            truncated(ui, &format!("What's new in T7 {version}"), FontId::proportional(12.5), theme::TEXT, text_w);
        let pos = egui::pos2(row.left() + BANNER_TEXT_X, row.center().y - text.size().y / 2.0);
        ui.painter().galley(pos, text, theme::TEXT);
        let resp = ui.interact(close, ui.scope_id().with("close"), Sense::click());
        let color = if resp.hovered() { theme::TEXT } else { theme::TEXT_DIM };
        icons::paint(ui.painter(), close.shrink(4.0), Icon::Cross, color);
        closed = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Close").clicked();
    });
    let clicked = open.clicked();
    open.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("See what changed");
    (clicked, closed)
}
