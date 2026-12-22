//! The window's layout: the sidebar, the main pane beside it on its card, the
//! dialogs over them, and which dialog is on top. Each surface draws itself in its own module;
//! this file only decides where each one goes and in what order.

use rune::{Cx, El, PointerButton, PointerPress, col, el, row};
use rune_kit::shell::{SidebarPeek, SplitView};

use super::{
    App, channel_dialog, chat, connect, files, moderation, outdated, posts, server_settings, shelf, sidebar, voice,
    whats_new, widgets,
};
use crate::bindings::Action;
use crate::theme::{self, kit};

/// What a surface draws with. Panes return an `El`; overlays (dialogs, menus,
/// popovers) build into `layer`, as rune-kit's `.build(kit(), ui.layer)` does.
pub(super) struct Ui<'a> {
    pub(super) cx: &'a mut Cx<App>,
    pub(super) layer: &'a mut Vec<El>,
}

/// The whole window, built every frame from the app's state.
pub(crate) fn view(app: &App, cx: &mut Cx<App>) -> El {
    let mut layer = Vec::new();
    let mut ui = Ui { cx, layer: &mut layer };
    let sidebar = sidebar::sidebar(app, &mut ui);
    // The headers are T7's own, so the split needs no title bar or toggle.
    let split = SplitView::new(main_pane(app, &mut ui))
        .sidebar(&app.sidebar.pane, |app: &mut App| &mut app.sidebar.pane, sidebar)
        .titlebar(false)
        .hide_sidebar_toggle()
        .sidebar_toggle_key(sidebar::TOGGLE_KEY)
        .sidebar_peek(SidebarPeek::new())
        .frame_inset(theme::FRAME)
        .reduced_motion(ui.cx.is_reduced_motion())
        .no_background()
        .build(kit());
    let body = col()
        .w_full()
        .h_full()
        .fill(kit().c.bg_deep)
        .child(widgets::moves_window(el().w_full().h(theme::FRAME), &ui))
        .child(split.grow(1.0).shrink().min_h(0.0))
        .on_button(|app: &mut App, button: PointerButton, _| app.mouse_button(button));
    dialogs(app, &mut ui);
    rune_kit::root(body, layer)
}

/// What the card beside the sidebar holds: a header over the start screen,
/// the chat or the library.
fn main_pane(app: &App, ui: &mut Ui) -> El {
    let pane = col().w_full().min_h(0.0);
    let on_server = app.shown_view().is_some();
    let header = row().w_full().h(theme::HEADER_H).items_center().child(sidebar::show_button(app, ui));
    let header =
        if on_server { header.child(chat::pane_header(app, ui)).child(files::header_tools(app, ui)) } else { header };
    let pane = pane.child(widgets::moves_window(header, ui));
    if !on_server {
        return pane.child(connect::start_screen(app, ui));
    }
    let pane = pane.child(files::transfers(app, ui));
    if let Some(library) = files::library(app, ui) {
        return pane.child(library);
    }
    // The channel's files sit beside the chat and its composer.
    let chat = col().key("chat-column").grow(1.0).min_w(0.0).h_full().min_h(0.0);
    let chat = chat.child(chat::chat_log(app, ui)).child(chat::composer(app, ui));
    let beside = row().key("chat-and-files").w_full().grow(1.0).min_h(0.0).child(chat).children(files::drawer(app, ui));
    pane.child(shelf::shelf(app, ui)).child(beside)
}

/// The dialogs, bottom to top. The incoming-poke cards sit between the
/// server settings and the channel dialog.
fn dialogs(app: &App, ui: &mut Ui) {
    for kind in DialogKind::ALL {
        if app.is_open(kind) {
            match kind {
                DialogKind::Connect => connect::connect_dialog(app, ui),
                DialogKind::Settings => voice::settings_dialog(app, ui),
                DialogKind::Poke => moderation::poke_dialog(app, ui),
                DialogKind::Moderation => moderation::moderation_dialog(app, ui),
                DialogKind::ServerSettings => server_settings::server_settings_dialog(app, ui),
                DialogKind::Channel => channel_dialog::channel_dialog(app, ui),
                DialogKind::FileDetail => files::file_detail(app, ui),
                DialogKind::DeletePost => posts::delete_dialog(app, ui),
                DialogKind::CertChange => connect::cert_change_dialog(app, ui),
                DialogKind::Outdated => outdated::outdated_dialog(app, ui),
                DialogKind::WhatsNew => whats_new::whats_new_dialog(app, ui),
            }
        }
        if kind == DialogKind::ServerSettings {
            moderation::poke_cards(app, ui);
        }
    }
}

/// T7's dialogs, bottom to top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DialogKind {
    Connect,
    Settings,
    Poke,
    Moderation,
    ServerSettings,
    Channel,
    FileDetail,
    DeletePost,
    CertChange,
    Outdated,
    WhatsNew,
}

impl DialogKind {
    pub(super) const ALL: [Self; 11] = [
        Self::Connect,
        Self::Settings,
        Self::Poke,
        Self::Moderation,
        Self::ServerSettings,
        Self::Channel,
        Self::FileDetail,
        Self::DeletePost,
        Self::CertChange,
        Self::Outdated,
        Self::WhatsNew,
    ];

    /// The dialog's element key; its buttons are `<key>-submit` and `<key>-cancel`.
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Connect => "dialog-connect",
            Self::Settings => "dialog-settings",
            Self::Poke => "dialog-poke",
            Self::Moderation => "dialog-moderation",
            Self::ServerSettings => "dialog-server-settings",
            Self::Channel => "dialog-channel",
            Self::FileDetail => "dialog-file-detail",
            Self::DeletePost => "dialog-delete-post",
            Self::CertChange => "dialog-cert-change",
            Self::Outdated => "dialog-outdated",
            Self::WhatsNew => "dialog-whats-new",
        }
    }

    /// Its width, margins included. A surface may set its own.
    pub(super) fn width(self) -> f32 {
        match self {
            Self::Connect => 420.0,
            Self::Poke => 440.0,
            Self::Moderation | Self::Channel => 480.0,
            Self::Settings | Self::ServerSettings => 760.0,
            Self::FileDetail | Self::DeletePost | Self::Outdated => 460.0,
            Self::CertChange | Self::WhatsNew => 520.0,
        }
    }
}

impl App {
    pub(super) fn is_open(&self, kind: DialogKind) -> bool {
        match kind {
            // The first-run form sits on the start screen, not in a dialog.
            DialogKind::Connect => self.form.is_some() && !self.first_run(),
            // What's new opens from Settings' About page and covers it.
            DialogKind::Settings => self.settings_dialog.is_some() && self.whats_new.is_none(),
            DialogKind::Poke => self.poke_form.is_some(),
            DialogKind::Moderation => self.moderation.is_some(),
            DialogKind::ServerSettings => self.server_settings.is_some(),
            DialogKind::Channel => self.channel_dialog.is_some(),
            DialogKind::FileDetail => self.files.detail.is_some(),
            DialogKind::DeletePost => self.deleting.is_some(),
            DialogKind::CertChange => self.cert_change.is_some(),
            DialogKind::Outdated => self.outdated.is_some(),
            DialogKind::WhatsNew => self.whats_new.is_some(),
        }
    }

    /// The dialog that takes keys: the topmost open one.
    pub(super) fn top_dialog(&self) -> Option<DialogKind> {
        DialogKind::ALL.into_iter().rev().find(|&kind| self.is_open(kind))
    }

    /// Closes `kind` the way Escape or its close button does.
    pub(super) fn dismiss(&mut self, kind: DialogKind) {
        match kind {
            DialogKind::Connect => self.cancel_connect_form(),
            // A shortcut being recorded takes Escape for itself.
            DialogKind::Settings if self.capturing_binding() => {}
            DialogKind::Settings => self.settings_dialog = None,
            DialogKind::Poke => self.poke_form = None,
            DialogKind::Moderation => self.moderation = None,
            DialogKind::ServerSettings => self.server_settings = None,
            DialogKind::Channel => self.channel_dialog = None,
            // Dismissing an edit leaves the edit, not the file.
            DialogKind::FileDetail if self.files.editing_detail(self.editing.as_ref()) => self.editing = None,
            DialogKind::FileDetail => self.close_file_detail(),
            DialogKind::DeletePost => self.deleting = None,
            DialogKind::CertChange => self.cert_change = None,
            DialogKind::Outdated => self.outdated = None,
            DialogKind::WhatsNew => self.whats_new = None,
        }
    }

    /// Does what `kind`'s main button does; nothing for dialogs without one.
    pub(super) fn submit(&mut self, kind: DialogKind) {
        match kind {
            DialogKind::CertChange => self.trust_new_certificate(),
            _ => {
                if let Some(action) = self.form_action(kind, None) {
                    self.run_form(action);
                }
            }
        }
    }

    /// Runs a form's submit shortcut.
    pub(super) fn run_form(&mut self, action: Action) {
        match action {
            Action::Connect | Action::FirstConnect => self.submit_connect_form(),
            Action::SendPoke => self.send_poke(),
            Action::KickChannel | Action::KickServer | Action::Ban => self.submit_moderation(),
            Action::CreateChannel
            | Action::CreateSubchannel
            | Action::EditChannel
            | Action::JoinPassword
            | Action::ClaimOwnership => self.submit_channel_dialog(),
            Action::SaveEdit => self.save_edit(),
            Action::CreateRole => self.create_role(),
            Action::RenameRole => self.rename_role(),
            _ => {}
        }
    }

    /// The form shortcut `kind` answers to while it is on top, given the
    /// focused element's key.
    pub(super) fn form_action(&self, kind: DialogKind, focused: Option<&str>) -> Option<Action> {
        match kind {
            DialogKind::Connect => Some(Action::Connect),
            DialogKind::Poke => Some(Action::SendPoke),
            DialogKind::Moderation => self.moderation.as_ref().map(super::Moderation::submit_action),
            DialogKind::Channel => self.channel_dialog.as_ref().and_then(super::ChannelDialog::submit_action),
            DialogKind::FileDetail if self.files.editing_detail(self.editing.as_ref()) => Some(Action::SaveEdit),
            DialogKind::ServerSettings => self.server_settings.as_ref().and_then(|s| s.role_submit_action(focused)),
            _ => None,
        }
    }
}

/// The one menu open at a time: its key, and where a right click opened it.
pub(super) struct OpenMenu {
    pub(super) key: String,
    pub(super) at: Option<PointerPress>,
}

impl App {
    /// The open menu, if it is `key`: pass `.map(|m| m.at)` to `context_menu`.
    pub(super) fn menu(&self, key: &str) -> Option<&OpenMenu> {
        self.menu.as_ref().filter(|menu| menu.key == key)
    }

    pub(super) fn open_menu(&mut self, key: impl Into<String>, at: Option<PointerPress>) {
        self.menu = Some(OpenMenu { key: key.into(), at });
    }

    pub(super) fn close_menu(&mut self) {
        self.menu = None;
    }
}

#[cfg(test)]
mod tests {
    use t7_proto::S2C;
    use t7_proto::perms::{ChannelPerms, Perm, Permissions, Perms};

    use t7_proto::{C2S, ChannelKind, ChannelSettings, PasswordChange};

    use super::super::harness::{DT, LARGE, bind, click, connected, press, ringed, runtime, sent, settle, type_text};
    use super::*;
    use crate::bindings::Action;
    use crate::keys::{Key, Mods};

    /// Each dialog has the caret in its first field, waits for what it can't
    /// do without, and sends what was typed when its button or the key bound
    /// to it is pressed.
    #[test]
    fn a_dialog_opens_ready_to_type_and_sends_what_was_typed() {
        type Open = fn(&mut App);
        let settings = |name: &str, topic: &str| ChannelSettings {
            name: name.into(),
            topic: topic.into(),
            max_clients: None,
            password: PasswordChange::Keep,
        };
        let create =
            |parent, settings| C2S::CreateChannel { parent, settings, temporary: false, kind: ChannelKind::Voice };
        let kick = |from_server| C2S::Kick { target: 4, from_server, reason: "hey".into() };
        let ban = C2S::Ban { target: 4, duration_secs: Some(86_400), reason: "hey".into(), include_ip: true };
        let edited = C2S::EditChannel { id: 2, settings: settings("Gameshey", "Ranked tonight at 9") };
        let dialogs: [(Open, &str, Action, C2S, bool); 9] = [
            (|app| app.open_kick(4, false), "dialog-moderation-reason", Action::KickChannel, kick(false), false),
            (|app| app.open_kick(4, true), "dialog-moderation-reason", Action::KickServer, kick(true), false),
            (|app| app.open_ban(4), "dialog-moderation-reason", Action::Ban, ban, false),
            (
                |app| app.open_poke(4),
                "dialog-poke-message",
                Action::SendPoke,
                C2S::Poke { target: 4, message: "hey".into() },
                false,
            ),
            (
                |app| app.open_create_channel(None),
                "channel-name",
                Action::CreateChannel,
                create(None, settings("hey", "")),
                true,
            ),
            (
                |app| app.open_create_channel(Some(2)),
                "channel-name",
                Action::CreateSubchannel,
                create(Some(2), settings("hey", "")),
                true,
            ),
            (|app| app.open_edit_channel(2), "channel-name", Action::EditChannel, edited, false),
            (
                |app| {
                    // Santi may skip passwords; someone who may only join is asked for one.
                    let joiner = ChannelPerms { perms: Perms::of(&[Perm::View, Perm::Join]), rename: false };
                    let permissions = Permissions { server: Perms::NONE, channels: [(4, joiner)].into() };
                    app.view.as_mut().expect("connected").apply(&S2C::Permissions(permissions));
                    app.join_channel(4);
                },
                "dialog-channel-password",
                Action::JoinPassword,
                C2S::JoinChannel { channel: 4, password: Some("hey".into()) },
                true,
            ),
            (
                |app| app.open_claim_ownership(),
                "dialog-channel-token",
                Action::ClaimOwnership,
                C2S::ClaimOwnership { token: "hey".into() },
                true,
            ),
        ];
        for (open, field, action, message, needs_text) in dialogs {
            let mut rt = runtime(connected(), LARGE);
            settle(&mut rt);
            rt.update(move |app: &mut App, _| open(app));
            // Frames as the window draws them: nothing else asks for a rebuild.
            for _ in 0..10 {
                rt.frame(DT);
            }
            assert!(ringed(&rt, field), "{field} shows the focus ring");
            assert!(rt.elements().iter().any(|e| e.focused && e.path.contains(field)), "{field} has the caret");

            let button = match field.strip_prefix("dialog-").and_then(|field| field.split('-').next()) {
                Some(kind) => format!("dialog-{kind}-submit"),
                None => "dialog-channel-submit".to_owned(),
            };
            sent(&rt);
            if needs_text {
                click(&mut rt, &button);
                assert_eq!(sent(&rt), [], "{action:?} with nothing typed");
                rt.update(move |app: &mut App, _| open(app));
                settle(&mut rt);
            }
            type_text(&mut rt, "hey");
            settle(&mut rt);
            click(&mut rt, &button);
            assert_eq!(sent(&rt), std::slice::from_ref(&message), "{action:?} by its button");

            bind(&mut rt.state, action, Key::F6, Mods::NONE);
            rt.update(move |app: &mut App, _| open(app));
            settle(&mut rt);
            type_text(&mut rt, "hey");
            press(&mut rt, rune::Key::Enter, rune::Mods::NONE);
            assert_eq!(sent(&rt), [], "{action:?} no longer has Enter");
            press(&mut rt, rune::Key::Function(6), rune::Mods::NONE);
            assert_eq!(sent(&rt), [message], "{action:?} by its key");
        }
    }
}
