//! Voice: when the audio engine runs, whether UDP gets through, and the voice
//! settings dialog.

use std::sync::Arc;
use std::time::{Duration, Instant};

use t7_proto::{ClientId, Speech};

use super::chat::LineKind;
use super::key_bindings::Capture;
use super::root::{DialogKind, Ui};
use super::widgets;
use super::{App, Conn};
use crate::audio::{AudioSettings, VoiceSink};
use crate::bindings::Action;
use crate::{audio, settings, sounds};

/// Voice is considered blocked when no UDP pong arrived for this long.
const VOICE_TIMEOUT: Duration = Duration::from_secs(4);

pub(super) struct Voice {
    pub(super) shared: Arc<audio::Shared>,
    pub(super) playback: Arc<audio::Playback>,
    sink: VoiceSink,
    /// Open while connected or while the voice settings are shown.
    engine: Option<audio::Engine>,
    /// Last UDP pong: proof that voice gets through.
    seen: Option<Instant>,
    rtt: Option<Duration>,
    connected_at: Option<Instant>,
    /// What the window last showed: transmitting, who speaks, blocked.
    shown: (bool, Vec<ClientId>, bool),
}

impl Voice {
    pub(super) fn new(settings: AudioSettings, playback: Arc<audio::Playback>, sink: VoiceSink) -> Self {
        let shared = audio::Shared::new(settings);
        Self {
            shared,
            playback,
            sink,
            engine: None,
            seen: None,
            rtt: None,
            connected_at: None,
            shown: Default::default(),
        }
    }

    /// Starts waiting for the first UDP pong of a new connection.
    pub(super) fn connected(&mut self) {
        self.connected_at = Some(Instant::now());
        self.seen = None;
    }

    pub(super) fn disconnected(&mut self) {
        self.connected_at = None;
        self.seen = None;
        self.rtt = None;
    }

    pub(super) fn pong(&mut self, rtt: Duration) {
        self.rtt = Some(rtt);
        self.seen = Some(Instant::now());
    }

    /// Round trip of the last UDP pong.
    pub(super) fn rtt(&self) -> Option<Duration> {
        self.rtt
    }

    fn reachable(&self) -> bool {
        self.seen.is_some_and(|t| t.elapsed() < VOICE_TIMEOUT)
    }

    /// Connected long enough that a missing pong means UDP is blocked.
    pub(super) fn blocked(&self) -> bool {
        !self.reachable() && self.connected_at.is_some_and(|t| t.elapsed() > VOICE_TIMEOUT)
    }
}

pub(super) struct SettingsDialog {
    pub(super) page: SettingsPage,
    /// (label, folder) of every selectable sound pack except the built-in one.
    pub(super) packs: Vec<(String, std::path::PathBuf)>,
    pub(super) inputs: Vec<String>,
    pub(super) outputs: Vec<String>,
    pub(super) capture: Option<Capture>,
    pub(super) binding_error: Option<(Action, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsPage {
    Voice,
    Cleanup,
    Notifications,
    Sharing,
    KeyBindings,
    About,
}

impl SettingsPage {
    const ALL: [Self; 6] =
        [Self::Voice, Self::Cleanup, Self::Notifications, Self::Sharing, Self::KeyBindings, Self::About];

    fn title(self) -> &'static str {
        match self {
            Self::Voice => "Voice",
            Self::Cleanup => "Sound cleanup",
            Self::Notifications => "Notifications",
            Self::Sharing => "Screen sharing",
            Self::KeyBindings => "Key bindings",
            Self::About => "About",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Voice => "Changes apply right away.",
            Self::Cleanup => "Runs on your microphone before anyone hears it.",
            Self::Notifications => "Sounds for what happens while you're on a server.",
            Self::Sharing => "What others get when you share your screen.",
            Self::KeyBindings => "Shortcuts for this T7 profile.",
            Self::About => "",
        }
    }
}

pub(super) fn sounds_dir() -> Option<std::path::PathBuf> {
    settings::data_dir().map(|d| d.join("sounds"))
}

fn open_sounds_folder() {
    let Some(dir) = sounds_dir() else { return };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return tracing::warn!("cannot create {}: {e}", dir.display());
    }
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(opener).arg(&dir).spawn() {
        tracing::warn!("cannot open {}: {e}", dir.display());
    }
}

const SENSITIVITY_MIN_DB: f32 = -70.0;
const SENSITIVITY_MAX_DB: f32 = -5.0;

impl App {
    pub(super) fn open_voice_settings(&mut self) {
        self.hotkeys.retry_failed();
        let (inputs, outputs) = audio::device_names();
        let custom = sounds_dir().map(|d| ("Custom folder".to_owned(), d));
        let packs = custom.into_iter().chain(sounds::installed_packs()).collect();
        self.settings_dialog = Some(SettingsDialog {
            page: SettingsPage::Voice,
            packs,
            inputs,
            outputs,
            capture: None,
            binding_error: None,
        });
    }

    pub(super) fn drive_audio_status(&self) {
        let s = self.settings.status;
        let silenced = self.my_speech() != Speech::Allowed;
        self.voice.shared.set_status(s.muted || silenced, s.deafened);
    }

    /// Keeps the audio engine and its shared state in line with the app state.
    /// True when what the window shows of voice changed: who talks, whether
    /// voice gets through, or a new error.
    pub(super) fn drive_audio(&mut self) -> bool {
        self.drive_audio_status();
        let v = &mut self.voice;
        let connected = matches!(self.conn, Conn::Connected { .. });
        // A last sound (like "disconnected") finishes before the devices close.
        let finishing = v.engine.is_some() && v.playback.effects_active();
        let wanted = connected || self.settings_dialog.is_some() || finishing;
        if wanted && v.engine.is_none() {
            v.engine = Some(audio::Engine::start(&v.shared, &v.playback, v.sink.clone(), &self.wake));
        } else if !wanted {
            v.engine = None;
            v.playback.clear_effects();
        }
        // Talking rings fade out without any input event, so poll while anyone talks.
        let mut speaking = v.playback.speaking();
        speaking.sort_unstable();
        let transmitting = v.shared.transmitting();
        let talking = transmitting || !speaking.is_empty();
        let unreachable = connected && !v.reachable();
        let shown = (transmitting, speaking, v.blocked());
        let changed = shown != v.shown;
        v.shown = shown;
        let error = v.shared.take_error();
        if finishing && !connected {
            self.wake_after(Duration::from_millis(200));
        }
        if talking {
            self.wake_after(Duration::from_millis(100));
        }
        if unreachable {
            self.wake_after(Duration::from_secs(1));
        }
        if let Some(err) = &error {
            let tab = self.active_tab;
            self.push(tab, LineKind::Error, err.clone());
        }
        changed || error.is_some()
    }
}

const SETTINGS_H: f32 = 530.0;
const AROUND_SETTINGS_H: f32 = 48.0;
const NAV_W: f32 = 180.0;
const PAGE_W: f32 = 500.0;

/// The microphone's live level, and whether it is sending.
#[derive(Clone, Copy)]
struct Level {
    db: f32,
    open: bool,
}

const BUILT_IN_PACK: &str = "T7 (built in)";

/// Settings: voice, sounds, sharing, key bindings, about. U2 stub; S5 draws it.
pub(super) fn settings_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::Settings, "Settings", None, ui);
}
