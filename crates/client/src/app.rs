//! The client UI: the app's state, and what the window shell calls each frame.
//! Each part of the window lives in a submodule.

mod channel_dialog;
mod chat;
mod connect;
pub(crate) mod egui_adapter;
mod events;
mod files;
mod history;
mod key_bindings;
mod markdown;
mod moderation;
mod outdated;
mod posts;
mod server_settings;
mod share_picker;
mod sharing;
mod shelf;
mod sidebar;
#[cfg(test)]
mod snapshot;
mod tree;
mod voice;
mod whats_new;
mod widgets;

use std::collections::BTreeSet;
use std::time::Duration;

use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{C2S, ChannelId, ClientId, ClientStatus, Speech};

use crate::bindings::Action;
use crate::hotkey::{Target, Want};
use crate::net::{Net, ServerKey, SessionId};
use crate::settings::{Notice, Settings};
use crate::sounds::{Pack, Resolved, Sound};
use crate::{audio, sounds, theme};
use channel_dialog::ChannelDialog;
use chat::{Tab, base_tabs};
use connect::{CertChange, ConnectForm};
use moderation::{Moderation, PokeAlert, PokeForm};
use posts::{Editing, Owned};
use server_settings::ServerSettings;
use voice::{SettingsDialog, Voice};

/// Where and how we log in: kept to retry after trusting a changed
/// certificate, and to reconnect.
#[derive(Clone)]
struct Login {
    address: String,
    password: String,
}

enum Conn {
    Disconnected,
    Connecting(Login),
    Connected { server: ServerKey, login: Login },
    Lost { server: ServerKey, login: Login, why: Lost, last: Box<ServerView> },
}

#[derive(Clone)]
struct Lost {
    headline: String,
    detail: String,
}

/// Connect-on-startup request from the command line.
#[derive(Default)]
pub struct Launch {
    pub address: String,
    pub nickname: Option<String>,
}

pub struct App {
    net: Net,
    settings: Settings,
    session: SessionId,
    conn: Conn,
    view: Option<ServerView>,
    ping: Option<Duration>,
    tabs: Vec<Tab>,
    active_tab: usize,
    input: String,
    markdown_cache: egui_commonmark::CommonMarkCache,
    files: files::Files,
    focus_input: bool,
    form: Option<ConnectForm>,
    /// Shown on the empty state / connect dialog after a failed attempt.
    last_error: Option<String>,
    /// Something to know about T7 itself: shown on the start screens, and
    /// once in the Server tab when a server welcomes you.
    notice: Option<Notice>,
    voice: Voice,
    settings_dialog: Option<SettingsDialog>,
    poke_form: Option<PokeForm>,
    pokes: std::collections::VecDeque<PokeAlert>,
    sound_pack: Pack,
    channel_dialog: Option<ChannelDialog>,
    moderation: Option<Moderation>,
    /// A post being changed in place.
    editing: Option<Editing>,
    /// A post waiting for you to confirm deleting it.
    deleting: Option<Owned>,
    server_settings: Option<ServerSettings>,
    /// Who kicked us off the server and why, for when the connection closes.
    kicked: Option<Lost>,
    cert_change: Option<CertChange>,
    outdated: Option<outdated::Outdated>,
    whats_new: Option<whats_new::Dialog>,
    /// This build's version, as far as What's new is concerned.
    version: &'static str,
    /// Ask the window manager to flash the taskbar entry.
    attention: bool,
    updater: crate::update::Updater,
    /// Set by the Restart button: the shell closes the window after this frame.
    quit: bool,
    sharing: Option<sharing::Sharing>,
    watching: Vec<sharing::Watching>,
    screen_wake: crate::Wake,
    /// Repaints the window from other threads.
    repaint: crate::Wake,
    share_picker: Option<share_picker::Picker>,
    share_sources: fn() -> crate::screen::PickerSources,
    shelf: shelf::Shelf,
    pressed: BTreeSet<Action>,
    captured_keys: BTreeSet<crate::keys::Key>,
    local_ptt: crate::ptt::Held,
    hotkeys: crate::hotkey::Hotkeys,
}

impl App {
    pub fn new(ctx: &egui::Context, mut settings: Settings, launch: Option<Launch>, screen_wake: crate::Wake) -> Self {
        theme::apply(ctx);
        let repaint: crate::Wake = {
            let ctx = ctx.clone();
            std::sync::Arc::new(move || ctx.request_repaint())
        };
        if settings.nickname.is_empty() {
            settings.nickname =
                std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "User".into());
        }
        let playback = audio::Playback::new(repaint.clone());
        let net = Net::spawn(repaint.clone(), playback.clone());
        let voice = Voice::new(settings.audio.clone(), playback, net.voice_sink());
        let mut app = Self {
            net,
            settings,
            session: 0,
            conn: Conn::Disconnected,
            view: None,
            ping: None,
            tabs: base_tabs(),
            active_tab: 0,
            input: String::new(),
            markdown_cache: egui_commonmark::CommonMarkCache::default(),
            files: files::Files::default(),
            focus_input: false,
            form: None,
            last_error: None,
            notice: None,
            voice,
            settings_dialog: None,
            poke_form: None,
            pokes: std::collections::VecDeque::default(),
            sound_pack: Pack::BuiltIn,
            channel_dialog: None,
            moderation: None,
            editing: None,
            deleting: None,
            server_settings: None,
            kicked: None,
            cert_change: None,
            outdated: None,
            whats_new: None,
            version: crate::update::VERSION,
            attention: false,
            updater: crate::update::Updater::start(repaint.clone()),
            quit: false,
            sharing: None,
            watching: Vec::new(),
            screen_wake,
            repaint,
            share_picker: None,
            share_sources: crate::screen::picker_sources,
            shelf: shelf::Shelf::new(),
            pressed: BTreeSet::new(),
            captured_keys: BTreeSet::new(),
            local_ptt: crate::ptt::Held::Up,
            hotkeys: crate::hotkey::Hotkeys::new(),
        };
        app.sound_pack = Pack::open(app.settings.audio.sound_pack.as_deref());
        if let Some(l) = launch {
            let nick = l.nickname.unwrap_or_else(|| app.settings.nickname.clone());
            app.connect(l.address, nick, String::new());
        }
        app
    }

    fn set_status(&mut self, status: ClientStatus) {
        let mic_off = |s: ClientStatus| s.muted || s.deafened;
        let was_off = mic_off(self.settings.status);
        self.settings.status = status;
        self.drive_audio_status();
        if matches!(self.conn, Conn::Connected { .. }) {
            self.net.send(C2S::SetStatus(status));
            match (was_off, mic_off(status)) {
                (false, true) => self.sound(Sound::MicMuted),
                (true, false) => self.sound(Sound::MicUnmuted),
                _ => {}
            }
        }
    }

    fn my_speech(&self) -> Speech {
        self.view.as_ref().and_then(ServerView::me).map_or(Speech::Allowed, |me| me.speech)
    }

    fn shown_view(&self) -> Option<&ServerView> {
        match &self.conn {
            Conn::Lost { last, .. } => Some(last),
            _ => self.view.as_ref(),
        }
    }

    fn reconnect(&mut self) {
        let Conn::Lost { login, .. } = &self.conn else { return };
        let Login { address, password } = login.clone();
        let nickname = self.settings.nickname.clone();
        self.connect(address, nickname, password);
    }

    fn sound(&self, sound: Sound) {
        let a = &self.settings.audio;
        if !a.sounds {
            return;
        }
        let playback = &self.voice.playback;
        match self.sound_pack.resolve(sound) {
            Resolved::Chime => playback.play_chime(sound, a.sounds_volume),
            Resolved::Silent => {}
            Resolved::File(path) => match sounds::load_wav(&path) {
                Ok(samples) => playback.play_samples(samples, a.sounds_volume),
                Err(e) => {
                    tracing::warn!("sound pack file {}: {e}", path.display());
                    playback.play_chime(sound, a.sounds_volume);
                }
            },
        }
    }

    fn user_volume(&self, nickname: &str) -> f32 {
        self.settings.user_volumes.get(nickname).copied().unwrap_or(1.0)
    }

    fn apply_user_volume(&self, id: ClientId, nickname: &str) {
        self.voice.playback.set_user_volume(id, self.user_volume(nickname));
    }

    fn set_user_volume(&mut self, id: ClientId, nickname: &str, volume: f32) {
        if volume == 1.0 {
            self.settings.user_volumes.remove(nickname);
        } else {
            self.settings.user_volumes.insert(nickname.to_owned(), volume);
        }
        self.voice.playback.set_user_volume(id, volume);
    }

    fn channel_name(&self, id: ChannelId) -> String {
        self.view.as_ref().and_then(|v| v.channels.get(&id)).map_or_else(|| "?".into(), |c| c.name.clone())
    }

    fn shortcuts(&mut self) {
        if self.pressed.remove(&Action::OpenConnect) && self.form.is_none() {
            self.open_connect_form();
        }
        if self.pressed.remove(&Action::ToggleMic) {
            self.toggle(Action::ToggleMic);
        }
        if self.pressed.remove(&Action::ToggleSound) {
            self.toggle(Action::ToggleSound);
        }
        if self.pressed.remove(&Action::ToggleAway) {
            let s = self.settings.status;
            self.set_status(ClientStatus { away: !s.away, ..s });
        }
        if self.pressed.remove(&Action::OpenSettings) && self.settings_dialog.is_none() {
            self.open_voice_settings();
        }
    }
}

impl App {
    fn toggle(&mut self, action: Action) {
        let s = self.settings.status;
        match action {
            Action::ToggleMic => self.set_status(ClientStatus { muted: !s.muted, ..s }),
            Action::ToggleSound => self.set_status(ClientStatus { deafened: !s.deafened, ..s }),
            _ => {}
        }
    }

    fn hotkey_want(settings: &Settings, recording: bool, action: Action) -> Want {
        if !settings.background.get(action) {
            return Want::Off;
        }
        if recording {
            return Want::Recording;
        }
        let bindings = &settings.bindings;
        let Some(chord) = bindings.chord(action) else { return Want::Refused("this action has no shortcut".into()) };
        if let Some(other) = bindings.global_shortcut_conflict(action, settings.audio.ptt_key) {
            return Want::Refused(format!("{} uses the same shortcut inside T7", other.label()));
        }
        match chord.hotkey() {
            Ok(hotkey) => Want::Register(Target { chord, hotkey }),
            Err(why) => Want::Refused(why.to_owned()),
        }
    }

    pub(crate) fn sync_hotkeys(&mut self, ctx: &egui::Context) {
        if !cfg!(windows) {
            return;
        }
        let recording = self.capturing_binding();
        let settings = &self.settings;
        if self.hotkeys.sync(|action| Self::hotkey_want(settings, recording, action)) {
            ctx.request_repaint();
        }
    }

    #[cfg(windows)]
    pub fn background_hotkey(&mut self, id: i32) -> bool {
        let Some((action, chord)) = self.hotkeys.resolve(id) else { return false };
        let current = self.settings.bindings.chord(action) == Some(chord);
        if self.capturing_binding() || !self.settings.background.get(action) || !current {
            return false;
        }
        self.toggle(action);
        true
    }
}

/// Where kicked people and those in a deleted channel go.
fn default_channel_name(view: &ServerView) -> String {
    view.channels.values().find(|c| c.default).map_or_else(|| "the default channel".into(), |c| c.name.clone())
}

fn manages(view: &ServerView, scope: Scope) -> bool {
    match scope {
        Scope::Channel(id) => view.may_in(id, Perm::ManageChannels),
        Scope::Server => view.may(Perm::ManageChannels),
    }
}

/// What the window shell needs from the app.
impl App {
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_network(&ctx);
        self.sync_screens();
        self.poll_file_workers(&ctx);
        self.sync_shelf(&ctx);
        self.drive_audio(&ctx);
        self.shortcuts();
        self.sidebar(ui);
        self.main_pane(ui);
        self.connect_dialog(&ctx);
        self.settings_dialog(&ctx);
        self.poke_dialog(&ctx);
        self.moderation_dialog(&ctx);
        self.server_settings_dialog(&ctx);
        self.poke_card(&ctx);
        self.channel_dialog(&ctx);
        self.file_detail(&ctx);
        self.delete_dialog(&ctx);
        self.cert_change_dialog(&ctx);
        self.outdated_dialog(&ctx);
        self.whats_new_dialog(&ctx);
        self.sync_hotkeys(&ctx);
    }

    /// True once after a poke arrived: the shell flashes the taskbar entry.
    pub fn take_attention(&mut self) -> bool {
        std::mem::take(&mut self.attention)
    }

    pub fn title(&self) -> String {
        match &self.view {
            Some(v) => format!("{} — T7", v.info.name),
            None => "T7".to_owned(),
        }
    }

    /// Shows `notice` on the start screens, then once in the Server tab when
    /// a server welcomes the person.
    pub fn tell(&mut self, notice: Notice) {
        self.notice = Some(notice);
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn on_exit(&mut self) {
        self.disconnect();
        // A downloaded update is put in place now and runs next time.
        self.updater.install();
        // Give the network thread a moment to send the goodbye.
        std::thread::sleep(Duration::from_millis(50));
    }

    pub fn take_quit(&mut self) -> bool {
        std::mem::take(&mut self.quit)
    }
}
