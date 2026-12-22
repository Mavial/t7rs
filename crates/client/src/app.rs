//! The client UI: the app's state, and what the window shell calls on it.
//! Each part of the window lives in a submodule.

mod channel_dialog;
mod chat;
mod connect;
mod events;
mod files;
#[cfg(test)]
mod harness;
mod history;
mod key_bindings;
mod markdown;
mod moderation;
mod outdated;
mod posts;
mod root;
mod server_settings;
mod share_picker;
mod sharing;
mod shelf;
mod shortcuts;
mod sidebar;
mod tree;
mod voice;
mod whats_new;
pub(crate) mod widgets;

pub(crate) use root::view;

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{C2S, ChannelId, ClientId, ClientStatus, Speech};

use crate::bindings::Action;
use crate::hotkey::{Target, Want};
use crate::net::{Net, ServerKey, SessionId};
use crate::settings::{Notice, Settings};
use crate::sounds::{Pack, Resolved, Sound};
use crate::{audio, sounds};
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
    input: rune::TextEdit,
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
    /// The sidebar's width, your menu's nickname field, and the open side menu of a person's menu.
    sidebar: sidebar::Sidebar,
    /// Wakes the UI from other threads once the shell hands over Rune's waker.
    wake: crate::Wake,
    waker: Arc<OnceLock<rune::Waker>>,
    /// The soonest a timer wants the UI to look again, for the shell to schedule.
    wake_in: Option<Duration>,
    /// Pixels per point on the window's screen.
    scale: f32,
    /// The title the window was last given.
    shown_title: String,
    share_picker: Option<share_picker::Picker>,
    share_sources: fn() -> crate::screen::PickerSources,
    shelf: shelf::Shelf,
    pressed: BTreeSet<Action>,
    captured_keys: BTreeSet<crate::keys::Key>,
    local_ptt: crate::ptt::Held,
    hotkeys: crate::hotkey::Hotkeys,
    /// The one menu open, by key.
    menu: Option<root::OpenMenu>,
    /// Where the settings are saved; none in tests.
    store: Option<crate::settings::Store>,
}

impl App {
    pub fn new(mut settings: Settings, launch: Option<Launch>) -> Self {
        let waker = Arc::new(OnceLock::<rune::Waker>::new());
        let wake: crate::Wake = {
            let waker = waker.clone();
            Arc::new(move || {
                if let Some(wake) = waker.get() {
                    wake();
                }
            })
        };
        if settings.nickname.is_empty() {
            settings.nickname =
                std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "User".into());
        }
        let hotkeys = crate::hotkey::Hotkeys::new(wake.clone());
        let playback = audio::Playback::new(wake.clone());
        let net = Net::spawn(wake.clone(), playback.clone());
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
            input: rune::TextEdit::default(),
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
            updater: crate::update::Updater::start(wake.clone()),
            quit: false,
            sharing: None,
            watching: Vec::new(),
            sidebar: sidebar::Sidebar::default(),
            wake,
            waker,
            wake_in: None,
            scale: 1.0,
            shown_title: String::new(),
            share_picker: None,
            share_sources: crate::screen::picker_sources,
            shelf: shelf::Shelf::new(),
            pressed: BTreeSet::new(),
            captured_keys: BTreeSet::new(),
            local_ptt: crate::ptt::Held::Up,
            hotkeys,
            menu: None,
            store: None,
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

    /// Runs the window shortcuts pressed since the last look; true when one ran.
    fn shortcuts(&mut self) -> bool {
        let ran = !self.pressed.is_empty();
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
        if self.pressed.remove(&Action::ToggleSidebar) {
            self.sidebar.pane.toggle();
        }
        if self.pressed.remove(&Action::OpenSettings) && self.settings_dialog.is_none() {
            self.open_voice_settings();
        }
        ran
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

    /// Registers the background shortcuts the settings ask for; true when one changed.
    pub(crate) fn sync_hotkeys(&mut self) -> bool {
        let recording = self.capturing_binding();
        let settings = &self.settings;
        self.hotkeys.sync(|action| Self::hotkey_want(settings, recording, action))
    }

    /// Runs the background shortcut `id`, pressed while another app had
    /// focus, if it still means what it did when it was registered.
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
    /// Saves the settings to `store` whenever they change, and on exit.
    pub fn keep_settings_in(&mut self, store: crate::settings::Store) {
        self.store = Some(store);
    }

    /// Writes the settings if they changed since the last save.
    pub fn save_settings(&mut self) {
        if let Some(store) = &mut self.store {
            store.save(&self.settings);
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
    }

    /// Everything that moves on its own: the network, screens, file workers,
    /// audio, shortcuts pressed since the last look. True when anything the
    /// window shows changed.
    pub fn pump(&mut self) -> bool {
        let mut changed = self.poll_network();
        changed |= self.sync_screens();
        changed |= self.poll_file_workers();
        changed |= self.sync_shelf();
        changed |= self.drive_audio();
        changed |= self.shortcuts();
        changed |= self.poll_share_picker();
        changed |= self.close_stale_channel_dialog();
        changed |= self.close_stale_moderation();
        // The welcome screen shows the connect form until a server is saved.
        if self.first_run() && self.form.is_none() {
            self.open_connect_form();
            changed = true;
        }
        // Reading a tab is what marks it read.
        if self.shown_view().is_some() && !self.files.library_open {
            let tab = &mut self.tabs[self.active_tab];
            changed |= std::mem::take(&mut tab.unread) > 0;
        }
        changed |= self.sync_hotkeys();
        while let Some(id) = self.hotkeys.next_press() {
            changed |= self.background_hotkey(id);
        }
        changed
    }

    /// Hands the app Rune's waker: every thread the app started wakes the UI through it.
    pub fn set_waker(&self, waker: rune::Waker) {
        let _ = self.waker.set(waker);
    }

    /// Asks the shell to look again after `delay`, unless something sooner is due.
    fn wake_after(&mut self, delay: Duration) {
        self.wake_in = Some(self.wake_in.map_or(delay, |at| at.min(delay)));
    }

    /// The soonest a timer wants the UI to look again, once.
    pub fn take_wake_in(&mut self) -> Option<Duration> {
        self.wake_in.take()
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

    /// The window's title, when it changed since the last call.
    pub fn take_title_change(&mut self) -> Option<String> {
        let title = self.title();
        (title != self.shown_title).then(|| {
            self.shown_title.clone_from(&title);
            title
        })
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
