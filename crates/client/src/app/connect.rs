//! Before you're on a server: joining one, the first-run form, connecting,
//! the connect dialog, and the warning when a server's certificate changed.

use rune::{Align, Cursor, El, ScrollSpec, TextEdit, TextStyle, Transition, col, el, row, text};
use rune_kit::{Loader, TextInput};
use t7_proto::tls::Fingerprint;

use super::root::{DialogKind, Ui};
use super::widgets;
use super::{App, Conn, Login};
use crate::bindings::Action;
use crate::icons::Icon;
use crate::net::ServerKey;
use crate::settings::{self, Notice, Recent, Severity};
use crate::theme::{self, RADIUS, kit, space};

/// Width of the first-run form, the recent-server cards and the button above them.
const FORM_W: f32 = 340.0;
const ADDRESS_HINT: &str = "example.com or 1.2.3.4:9988";
/// Corner radius of the cards on the start screen: a recent server, a notice.
const CARD_RADIUS: f32 = 8.0;
/// The mark above a start screen's heading.
const LOGO: f32 = 56.0;

pub(super) const MAX_RECENT: usize = 8;
/// Server prefilled for first-time users. Set at build time, e.g.
/// `T7_DEFAULT_SERVER=example.com cargo build --release -p t7-client`.
pub(super) const DEFAULT_SERVER: Option<&str> = option_env!("T7_DEFAULT_SERVER");

pub(super) struct ConnectForm {
    pub(super) address: TextEdit,
    pub(super) nickname: TextEdit,
    pub(super) password: TextEdit,
}

impl ConnectForm {
    /// The form as it opens, its caret in the address when that is what's
    /// missing or what failed, else in the nickname.
    fn new(address: String, nickname: String, password: String, failed: bool) -> Self {
        let mut form = Self {
            address: TextEdit::new(address),
            nickname: TextEdit::new(nickname),
            password: TextEdit::new(password).secure(),
        };
        if failed || form.address.text.trim().is_empty() {
            form.address.focused = true;
        } else {
            form.nickname.focused = true;
        }
        form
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
        let failed = self.last_error.is_some();
        self.form = Some(ConnectForm::new(address, self.settings.nickname.clone(), String::new(), failed));
    }

    /// The form again after connecting failed, as it was filled in.
    pub(super) fn reopen_connect_form(&mut self, login: Login) {
        let Login { address, password } = login;
        self.form = Some(ConnectForm::new(address, self.settings.nickname.clone(), password, true));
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

// ---------------------------------------------------------------------------
// The start screen

/// The main pane before a server is joined: the welcome form on the first
/// start, the saved servers after that, or connecting. Each state fades into
/// the next; a notice can make one taller than a small window, so it scrolls.
pub(super) fn start_screen(app: &App, ui: &mut Ui) -> El {
    let (_, window_h) = ui.cx.window_size();
    // How far down the window each state starts: about where the eye lands.
    let (key, from_top, content) = match &app.conn {
        Conn::Connecting(login) => ("start-connecting", 0.36, connecting(app, login)),
        _ if app.first_run() => ("start-first-run", 0.16, first_run(app)),
        _ => ("start-join", 0.22, join_a_server(app)),
    };
    let state = col()
        .key(key)
        .w_full()
        .items_center()
        .px(space::XL)
        .pt((window_h * from_top).max(space::XXL))
        .pb(space::XXL)
        .transition(Transition::opacity())
        .child(content);
    col().key("start").grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::default()).child(state)
}

/// The mark, a heading and a line under it, centred over the form. The line
/// may run wider than the form, and wraps only in a narrow window.
fn welcome(heading: &str, note: &str) -> El {
    col()
        .w_full()
        .max_w(460.0)
        .items_center()
        .child(crate::brand::logo(LOGO))
        .child(widgets::heading(heading).mt(space::LG + 2.0))
        .child(widgets::muted(note).wrap().align(Align::Center).mt(space::XXS))
}

/// Spinning while the server answers, with the way out.
fn connecting(app: &App, login: &Login) -> El {
    let k = kit();
    col()
        .w_full()
        .items_center()
        .child(Loader::new().size(22.0).color(k.c.text_accent).essential(true).build(k))
        .child(widgets::heading(format!("Connecting to {}", app.server_name())).mt(space::LG))
        .child(text(login.address.clone()).font(theme::text().body).color(k.c.text_faint).mt(space::XXS))
        .child(
            widgets::secondary("Cancel")
                .on_press(|app: &mut App| app.disconnect())
                .build(k)
                .key("connecting-cancel")
                .mt(space::XL),
        )
}

/// Back after the first start: a button for a new address, then the servers
/// joined before, newest first.
fn join_a_server(app: &App) -> El {
    let k = kit();
    let tip = app.settings.bindings.hint(Action::OpenConnect, "Connect to a server");
    let open = widgets::primary("Connect to a server")
        .on_press(|app: &mut App| app.open_connect_form())
        .build(k)
        .key("start-connect")
        .w(FORM_W)
        .max_w_full()
        .help(tip)
        .mt(space::XL);
    col()
        .w_full()
        .items_center()
        .child(welcome("Join a server", "Enter an address a friend gave you, or pick one you've used before."))
        .children(app.notice.as_ref().map(notice))
        .children(app.last_error.as_deref().map(|error| {
            text(error.to_owned())
                .font(theme::text().body)
                .color(theme::red())
                .wrap()
                .align(Align::Center)
                .mt(space::MD)
        }))
        .child(open)
        .child(
            col()
                .key("recent")
                .w(FORM_W)
                .max_w_full()
                .gap(space::SM)
                .mt(space::SM)
                .children(app.settings.recent.iter().enumerate().map(|(i, r)| recent_card(i, r))),
        )
}

/// A server joined before: its name and address. Clicking it joins again.
fn recent_card(i: usize, recent: &Recent) -> El {
    let c = &kit().c;
    let address = recent.address.clone();
    row()
        .key(format!("recent-{i}"))
        .w_full()
        .h(50.0)
        .pl(space::LG)
        .pr(space::LG)
        .gap(space::LG)
        .items_center()
        .radius(CARD_RADIUS)
        .fill(c.layer_01)
        .hover(c.layer_02)
        .border(1.0, c.border_base)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Join {}", recent.server_name))
        .on_press(move |app: &mut App| app.connect_to_recent(address.clone()))
        .child(widgets::avatar(&recent.server_name, 28.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(text(recent.server_name.clone()).font(theme::text().body).color(c.text_base).truncate())
                .child(text(recent.address.clone()).font(theme::text().small).color(c.text_faint).truncate()),
        )
        .child(widgets::icon(Icon::ChevronRight, 14.0, c.icon_faint))
}

/// The first start: pick a nickname and a server, right here.
fn first_run(app: &App) -> El {
    let k = kit();
    let Some(form) = &app.form else {
        // The pump opens the form before the first frame draws.
        return welcome("Welcome to T7", "Pick a nickname and enter the address of a server.");
    };
    let ready = form.ready();
    let tip = app.settings.bindings.hint(Action::FirstConnect, "Connect");
    let connect = widgets::primary("Connect")
        .disabled(!ready)
        .on_press(|app: &mut App| app.submit_connect_form())
        .build(k)
        .key("first-run-submit")
        .w_full()
        .help(tip)
        .mt(space::MD);
    col()
        .w_full()
        .items_center()
        .child(welcome("Welcome to T7", "Pick a nickname and enter the address of a server."))
        .children(app.notice.as_ref().map(notice))
        .child(
            col()
                .w(FORM_W)
                .max_w_full()
                .mt(space::LG + 2.0)
                .gap(space::MD)
                .children(fields(form, "first-run", true, app.last_error.as_deref()))
                .child(connect),
        )
}

/// A note about T7 itself under a start screen's heading, as wide as the
/// form below it. Its icon is red when the person has something to do.
fn notice(notice: &Notice) -> El {
    const SIZE: f32 = 12.5;
    const LINE: f32 = 17.0;
    const ICON: f32 = 16.0;
    let c = &kit().c;
    let color = match notice.severity {
        Severity::Warning => theme::amber(),
        Severity::Error => theme::red(),
    };
    row()
        .key("start-notice")
        .w(FORM_W)
        .max_w_full()
        .mt(space::LG + 2.0)
        .px(10.0)
        .py(space::MD)
        .gap(space::MD)
        .items_start()
        .radius(CARD_RADIUS)
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .role("status")
        // On the middle of the first line, however many lines there are.
        .child(widgets::icon(Icon::Warning, ICON, color).mt((LINE - ICON) / 2.0))
        .child(
            text(notice.text.clone())
                .font(TextStyle::new(SIZE, 400.0).lh(LINE))
                .color(c.text_muted)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

// ---------------------------------------------------------------------------
// The form's fields, on the first start and in the dialog

/// Which of the form's fields a text field edits.
type Lens = fn(&mut ConnectForm) -> &mut TextEdit;

/// The address, nickname and password fields, keyed `<prefix>-address` and
/// so on. The welcome screen asks for the nickname first. A failed attempt
/// marks the address and says why under it.
fn fields(form: &ConnectForm, prefix: &str, nickname_first: bool, error: Option<&str>) -> Vec<El> {
    let address = field(
        Input { label: "Server address", key: format!("{prefix}-address"), hint: ADDRESS_HINT, secure: false },
        &form.address,
        |f| &mut f.address,
        error,
    );
    let nickname = field(
        Input { label: "Nickname", key: format!("{prefix}-nickname"), hint: "", secure: false },
        &form.nickname,
        |f| &mut f.nickname,
        None,
    );
    let password = field(
        Input {
            label: "Password",
            key: format!("{prefix}-password"),
            hint: "Only if the server has one",
            secure: true,
        },
        &form.password,
        |f| &mut f.password,
        None,
    );
    if nickname_first { vec![nickname, address, password] } else { vec![address, nickname, password] }
}

struct Input<'a> {
    label: &'a str,
    key: String,
    hint: &'a str,
    secure: bool,
}

fn field(input: Input, edit: &TextEdit, lens: Lens, error: Option<&str>) -> El {
    let k = kit();
    let mut field = TextInput::new(edit)
        .placeholder(input.hint)
        .label(input.label)
        .width(None)
        .invalid(error.is_some())
        .on_edit_opt(move |app: &mut App| app.form.as_mut().map(lens));
    if input.secure {
        field = field.secure();
    }
    if let Some(error) = error {
        field = field.description(error);
    }
    widgets::field(input.label, field.build(k).key(input.key))
        .children(error.map(|error| text(error.to_owned()).font(theme::text().small).color(theme::red()).wrap()))
}

// ---------------------------------------------------------------------------
// Dialogs

/// The connect form over the window, from the start screen's button, the
/// server menu or its shortcut.
pub(super) fn connect_dialog(app: &App, ui: &mut Ui) {
    let Some(form) = &app.form else { return };
    let kind = DialogKind::Connect;
    let c = &kit().c;
    // The key that connects, as a reminder beside the buttons.
    let binding = app.settings.bindings.get(Action::Connect, None).map(|binding| {
        text(binding.label()).font(theme::text().small).color(c.text_faint).key("dialog-connect-binding")
    });
    let footer = row()
        .w_full()
        .gap(space::MD)
        .items_center()
        .children(binding)
        .child(el().grow(1.0))
        .child(widgets::cancel(kind))
        .child(widgets::submit(kind, "Connect", form.ready()));
    widgets::dialog(kind, "Connect to a server")
        .width(400.0)
        .child(col().key("dialog-connect-fields").w_full().gap(space::MD).children(fields(
            form,
            kind.key(),
            false,
            app.last_error.as_deref(),
        )))
        .footer(footer)
        .build(kit(), ui.layer);
}

/// A known server came back with another certificate: trust it, or don't
/// connect. Not connecting is the main button, since it is the safe one.
pub(super) fn cert_change_dialog(app: &App, ui: &mut Ui) {
    let Some(change) = &app.cert_change else { return };
    let kind = DialogKind::CertChange;
    let k = kit();
    let note = "It shows a different certificate than last time. That's expected if its admin reinstalled or \
                moved the server. Otherwise someone may be intercepting the connection. If you're unsure, ask \
                the admin for the fingerprint the server prints in its log.";
    let warning = row()
        .w_full()
        .gap(space::MD)
        .items_start()
        .child(widgets::icon(Icon::Warning, 16.0, theme::amber()).mt(1.0))
        .child(
            text(note)
                .font(TextStyle::new(12.5, 400.0).lh(18.0))
                .color(k.c.text_muted)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    let fingerprint = |title: &str, fingerprint: Fingerprint, ink, outline, key: &str| {
        col().key(key.to_owned()).w_full().gap(space::XS).child(widgets::section(title).mt(0.0)).child(
            el().w_full()
                .px(10.0)
                .py(space::MD)
                .radius(RADIUS)
                .fill(k.c.page)
                .border(1.0, outline)
                .child(text(two_lines(fingerprint)).font(theme::text().mono.lh(17.0)).color(ink).wrap()),
        )
    };
    let dont = widgets::primary("Don't connect")
        .on_press(move |app: &mut App| app.dismiss(kind))
        .build(k)
        .key(format!("{}-cancel", kind.key()));
    let trust = widgets::secondary("Trust and connect")
        .on_press(move |app: &mut App| app.submit(kind))
        .build(k)
        .key(format!("{}-submit", kind.key()));
    widgets::dialog(kind, &format!("{} has a new certificate", change.address))
        .child(
            col()
                .w_full()
                .gap(space::LG + 2.0)
                .child(warning)
                .child(fingerprint("Saved", change.pinned, k.c.text_muted, k.c.border_base, "cert-saved"))
                .child(fingerprint("New", change.presented, k.c.text_base, theme::amber(), "cert-new")),
        )
        .footer(widgets::footer([trust, dont]))
        .build(k, ui.layer);
}

#[cfg(test)]
mod tests {
    use t7_proto::perms::{ChannelPerms, Permissions, Perms};
    use t7_proto::{ChannelInfo, ChannelKind, ClientInfo, ClientStatus, Identity, S2C, ServerInfo, Speech};

    use super::*;
    use crate::app::Launch;
    use crate::app::chat::LineKind;
    use crate::app::harness::disconnected;
    use crate::settings::Settings;

    /// Friday Night's welcome: Santi alone in the Lobby.
    fn welcome() -> S2C {
        let lobby = ChannelInfo {
            id: 1,
            parent: None,
            name: "Lobby".into(),
            topic: String::new(),
            max_clients: None,
            order: 0,
            temporary: false,
            has_password: false,
            default: true,
            owner: None,
            moderators: Vec::new(),
            kind: ChannelKind::Voice,
            overrides: Vec::new(),
        };
        let santi = ClientInfo {
            id: 1,
            nickname: "Santi".into(),
            channel: 1,
            status: ClientStatus::default(),
            role: None,
            identity: Identity([1; 32]),
            speech: Speech::Allowed,
            sharing: false,
        };
        let info = ServerInfo { name: "Friday Night".into(), welcome: String::new(), max_clients: 32 };
        let channels = [(1, ChannelPerms { perms: Perms::ALL, rename: true })].into();
        S2C::Welcome {
            your_id: 1,
            voice_key: [7; 32],
            server: info,
            channels: vec![lobby],
            clients: vec![santi],
            permissions: Permissions { server: Perms::ALL, channels },
        }
    }

    /// The error lines in the server tab.
    fn errors(app: &App) -> Vec<String> {
        let lines = app.tabs[0].lines.iter().filter(|line| matches!(line.kind, LineKind::Error));
        lines.map(|line| line.shown().0.to_owned()).collect()
    }

    #[test]
    fn the_settings_notice_reaches_the_server_tab() {
        let text = "T7 couldn't read its settings and started fresh. The old file is settings.toml.broken.";
        let notice = Notice { text: text.into(), severity: Severity::Warning };
        let address = "127.0.0.1:9";

        let settings = Settings { nickname: "Santi".into(), ..Default::default() };
        let launch = Launch { address: address.into(), nickname: None };
        let mut app = App::new(settings, Some(launch));
        app.tell(notice.clone());
        app.on_message(welcome());
        assert_eq!(errors(&app), [text], "started with a server address");

        let mut app = disconnected();
        app.tell(notice);
        app.connect(address.into(), "Santi".into(), String::new());
        app.on_message(welcome());
        assert_eq!(errors(&app), [text], "connected from the start screen");
        app.connect(address.into(), "Santi".into(), String::new());
        app.on_message(welcome());
        assert!(errors(&app).is_empty(), "shown once");
    }
}
