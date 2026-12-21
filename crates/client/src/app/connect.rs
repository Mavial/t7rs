//! Before you're on a server: joining one, the first-run form, connecting,
//! the connect dialog, and the warning when a server's certificate changed.

use rune::{El, col};
use t7_proto::tls::Fingerprint;

use super::root::{DialogKind, Ui};
use super::widgets;
use super::{App, Conn, Login};
use crate::net::ServerKey;
use crate::settings;
use crate::theme::space;

/// Width of the first-run form, the recent-server cards and the button above them.
const FORM_W: f32 = 340.0;
const ADDRESS_HINT: &str = "example.com or 1.2.3.4:9988";

pub(super) const MAX_RECENT: usize = 8;
/// Server prefilled for first-time users. Set at build time, e.g.
/// `T7_DEFAULT_SERVER=example.com cargo build --release -p t7-client`.
pub(super) const DEFAULT_SERVER: Option<&str> = option_env!("T7_DEFAULT_SERVER");

pub(super) struct ConnectForm {
    pub(super) address: rune::TextEdit,
    pub(super) nickname: rune::TextEdit,
    pub(super) password: rune::TextEdit,
    /// Set once a field took focus.
    pub(super) focus_requested: bool,
}

impl ConnectForm {
    fn new(address: String, nickname: String, password: String) -> Self {
        Self {
            address: rune::TextEdit::new(address),
            nickname: rune::TextEdit::new(nickname),
            password: rune::TextEdit::new(password),
            focus_requested: false,
        }
    }

    pub(super) fn ready(&self) -> bool {
        !self.address.text.trim().is_empty() && !self.nickname.text.trim().is_empty()
    }
}

/// A server came back with a different certificate than the pinned one.
pub(super) struct CertChange {
    pub(super) address: String,
    pub(super) password: String,
    pub(super) pinned: Fingerprint,
    pub(super) presented: Fingerprint,
}

/// A fingerprint as two rows of 16 bytes, so it fits a dialog.
pub(super) fn two_lines(fingerprint: Fingerprint) -> String {
    let text = fingerprint.to_string();
    let (first, second) = text.split_at(16 * 3);
    format!("{}\n{second}", first.trim_end_matches(':'))
}

impl App {
    pub(super) fn open_connect_form(&mut self) {
        if self.form.is_some() {
            return;
        }
        let address = self
            .settings
            .recent
            .first()
            .map_or_else(|| DEFAULT_SERVER.unwrap_or_default().into(), |r| r.address.clone());
        self.form = Some(ConnectForm::new(address, self.settings.nickname.clone(), String::new()));
    }

    pub(super) fn reopen_connect_form(&mut self, login: Login) {
        let Login { address, password } = login;
        self.form = Some(ConnectForm::new(address, self.settings.nickname.clone(), password));
    }

    /// Connects as the form says, when it has an address and a nickname.
    pub(super) fn submit_connect_form(&mut self) {
        if !self.form.as_ref().is_some_and(ConnectForm::ready) {
            return;
        }
        let form = self.form.take().expect("checked above");
        self.connect(form.address.text.clone(), form.nickname.text.clone(), form.password.text.clone());
    }

    pub(super) fn cancel_connect_form(&mut self) {
        self.form = None;
        self.last_error = None;
    }

    /// Connects to a server picked from the recent list.
    pub(super) fn connect_to_recent(&mut self, address: String) {
        let nickname = self.settings.nickname.clone();
        self.connect(address, nickname, String::new());
    }

    /// Pins the certificate the server presented now, and connects again.
    pub(super) fn trust_new_certificate(&mut self) {
        let Some(change) = self.cert_change.take() else { return };
        self.settings.server_certs.insert(ServerKey::of(&change.address), change.presented);
        let nickname = self.settings.nickname.clone();
        self.connect(change.address, nickname, change.password);
    }

    pub(super) fn first_run(&self) -> bool {
        matches!(self.conn, Conn::Disconnected) && self.settings.recent.is_empty()
    }

    pub(super) fn connect(&mut self, address: String, nickname: String, password: String) {
        let address = address.trim().to_owned();
        let nickname = nickname.trim().to_owned();
        if address.is_empty() || nickname.is_empty() {
            return;
        }
        self.settings.nickname.clone_from(&nickname);
        let pinned = self.settings.server_certs.get(&ServerKey::of(&address)).copied();
        let login_password = Some(password.clone()).filter(|p| !p.is_empty());
        let key = self.settings.identity_key.get_or_insert_with(settings::new_identity_key).clone();
        self.files = super::files::Files::default();
        self.session = self.net.connect(address.clone(), nickname, login_password, pinned, key);
        self.conn = Conn::Connecting(Login { address, password });
        self.shelf.folded.clear();
        self.view = None;
        self.ping = None;
        self.last_error = None;
        self.kicked = None;
        self.form = None;
    }

    pub(super) fn disconnect(&mut self) {
        if matches!(self.conn, Conn::Connecting(_) | Conn::Connected { .. }) {
            self.net.disconnect();
        }
    }
}

/// The main pane before a server is joined: the welcome form, the saved
/// servers, or the connecting spinner. U2 stub; S4 draws it.
pub(super) fn start_screen(_app: &App, _ui: &mut Ui) -> El {
    col().grow(1.0).min_h(0.0).padding(space::XL).child(widgets::stub("Start screen (S4)"))
}

/// The connect form over the window. U2 stub; S4 draws it.
pub(super) fn connect_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::Connect, "Connect to a server", Some("Connect"), ui);
}

/// A known server whose certificate changed. U2 stub; S4 draws it.
pub(super) fn cert_change_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::CertChange, "This server's identity changed", Some("Trust and connect"), ui);
}
