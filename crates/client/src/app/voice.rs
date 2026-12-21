//! Voice: when the audio engine runs, whether UDP gets through, and the voice
//! settings dialog.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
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
    /// Open while connected or while the settings are shown.
    devices: Option<Devices>,
    /// The thread closing the devices last opened, which the next opening waits for.
    closing: Option<JoinHandle<()>>,
    /// Device names being listed for the settings, off the UI thread.
    listing: Option<mpsc::Receiver<(Vec<String>, Vec<String>)>>,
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
            devices: None,
            closing: None,
            listing: None,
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

    fn open_devices(&mut self, wake: &crate::Wake) {
        let closing = self.closing.take();
        let (shared, playback, sink, wake) =
            (self.shared.clone(), self.playback.clone(), self.sink.clone(), wake.clone());
        self.devices = Some(Devices::open(closing, move || audio::Engine::start(&shared, &playback, sink, &wake)));
    }

    /// Closes the devices; the next pump opens them again if they're wanted.
    fn close_devices(&mut self) {
        if let Some(devices) = self.devices.take() {
            self.closing = devices.close();
        }
    }
}

/// The audio devices, opened and closed on a thread of their own. Opening
/// them takes 65 to 100 ms and closing them about 50 ms (release build,
/// macOS), several frames the window shouldn't wait for. Opening waits for
/// the previous devices to close, so the two never overlap.
struct Devices {
    /// Dropping it closes the devices.
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Devices {
    fn open<E: 'static>(closing: Option<JoinHandle<()>>, start: impl FnOnce() -> E + Send + 'static) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("t7-audio-devices".into())
            .spawn(move || {
                if let Some(previous) = closing {
                    let _ = previous.join();
                }
                let engine = start();
                // Holds the devices open until the sender goes.
                let _ = stopped.recv();
                drop(engine);
            })
            .map_err(|e| tracing::warn!("cannot start the audio devices thread: {e}"))
            .ok();
        Self { stop, thread }
    }

    /// Asks the thread to close the devices, and hands back the thread.
    fn close(self) -> Option<JoinHandle<()>> {
        drop(self.stop);
        self.thread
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
        let custom = sounds_dir().map(|d| ("Custom folder".to_owned(), d));
        let packs = custom.into_iter().chain(sounds::installed_packs()).collect();
        self.settings_dialog = Some(SettingsDialog {
            page: SettingsPage::Voice,
            packs,
            inputs: Vec::new(),
            outputs: Vec::new(),
            capture: None,
            binding_error: None,
        });
        // Listing the devices first takes about 50 ms; the pickers fill in when it's done.
        let (tx, rx) = mpsc::channel();
        let wake = self.wake.clone();
        let listed = std::thread::Builder::new().name("t7-audio-device-names".into()).spawn(move || {
            let _ = tx.send(audio::device_names());
            wake();
        });
        self.voice.listing = listed.is_ok().then_some(rx);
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
        let finishing = v.devices.is_some() && v.playback.effects_active();
        let wanted = connected || self.settings_dialog.is_some() || finishing;
        if wanted && v.devices.is_none() {
            v.open_devices(&self.wake);
        } else if !wanted {
            v.close_devices();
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
        changed | error.is_some() | self.drive_settings()
    }

    /// The device lists, once listed. True when the settings show them.
    fn drive_settings(&mut self) -> bool {
        let Some(dialog) = &mut self.settings_dialog else { return false };
        if let Some(listing) = &self.voice.listing
            && let Ok((inputs, outputs)) = listing.try_recv()
        {
            (dialog.inputs, dialog.outputs) = (inputs, outputs);
            self.voice.listing = None;
            return true;
        }
        false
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

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    #[ignore = "measures how long opening the audio devices holds the UI thread; run it in release"]
    fn opening_the_audio_devices_leaves_the_ui_thread_free() {
        let wake: crate::Wake = Arc::new(|| {});
        let shared = audio::Shared::new(AudioSettings::default());
        let playback = audio::Playback::new(wake.clone());
        let sink: VoiceSink = Arc::new(|_, _| {});
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
        for run in 0..3 {
            let t = Instant::now();
            let names = audio::device_names();
            let listed = ms(t);
            let t = Instant::now();
            let engine = audio::Engine::start(&shared, &playback, sink.clone(), &wake);
            let opened = ms(t);
            let t = Instant::now();
            drop(engine);
            let closed = ms(t);
            println!(
                "on the UI thread, run {run}: list {listed:.1} ms ({} in, {} out), open {opened:.1} ms, close {closed:.1} ms",
                names.0.len(),
                names.1.len()
            );
        }
        let mut voice = Voice::new(AudioSettings::default(), playback, sink);
        for run in 0..3 {
            let t = Instant::now();
            voice.open_devices(&wake);
            let opened = ms(t);
            let t = Instant::now();
            voice.close_devices();
            let closed = ms(t);
            println!("on its own thread, run {run}: open {opened:.3} ms, close {closed:.3} ms");
        }
        if let Some(closing) = voice.closing.take() {
            closing.join().expect("the devices thread");
        }
    }

    #[test]
    fn devices_open_after_the_last_ones_close() {
        let (tx, rx) = mpsc::channel();
        let slow = tx.clone();
        let first = Devices::open(None, move || {
            std::thread::sleep(Duration::from_millis(30));
            slow.send("first open").unwrap();
            Dropped(slow, "first closed")
        });
        let closing = first.close();
        let second = Devices::open(closing, move || tx.send("second open").unwrap());
        second.close().unwrap().join().unwrap();
        let order: Vec<_> = rx.try_iter().collect();
        assert_eq!(order, ["first open", "first closed", "second open"]);
    }

    /// Sends its message when dropped, as devices close.
    struct Dropped(mpsc::Sender<&'static str>, &'static str);

    impl Drop for Dropped {
        fn drop(&mut self) {
            let _ = self.0.send(self.1);
        }
    }
}
