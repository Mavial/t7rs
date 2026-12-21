//! The sidebar: the server you're on with its menu, the channel tree, a
//! banner when something needs you, and your own panel at the bottom with the
//! mic, sound and share buttons.

use std::time::Duration;

use rune::{El, col, row};

use super::chat::LineKind;
use super::root::Ui;
use super::widgets;
use super::{App, Conn, Lost};
use crate::theme::{kit, space};

pub(super) const HEADER_H: f32 = 52.0;

const NO_VOICE: &str = "Voice packets aren't getting through. The server's UDP port (same number as the TCP \
                        port, 9988 by default) is probably blocked by a firewall.";

pub(super) enum Banner {
    UpdateReady(String),
    Lost(Lost),
    WhatsNew,
}

/// What the server menu offers.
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

/// Height of a banner's row: its small button's, and the one line of text beside it.
const BANNER_ROW_H: f32 = 24.0;
/// Where a banner's text starts, right of its icon.
const BANNER_TEXT_X: f32 = 22.0;

/// The sidebar: the server header, you, the banners, and the channel tree or
/// the saved servers. U2 stub; S1 draws it.
pub(super) fn sidebar(app: &App, ui: &mut Ui) -> El {
    let k = kit();
    col()
        .key("sidebar")
        .w(280.0)
        .h_full()
        .min_h(0.0)
        .fill(k.c.bg_base)
        .padding(space::MD)
        .gap(space::MD)
        .child(
            row()
                .gap(space::MD)
                .items_center()
                .child(crate::brand::logo(24.0))
                .child(widgets::heading(app.shown_view().map_or("T7", |view| view.info.name.as_str()))),
        )
        .child(widgets::stub("Sidebar (S1)"))
        .children(super::whats_new::banner(app, ui))
        .child(super::sharing::share_button(app, ui))
        .children(app.shown_view().is_some().then(|| super::tree::channel_tree(app, ui)))
}
