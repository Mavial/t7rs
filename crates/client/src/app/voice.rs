//! Voice: when the audio devices are open, whether UDP gets through, and the
//! settings dialog with its pages (the key bindings page is in
//! `key_bindings.rs`).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rune::{Color, Cursor, El, Live, PointerButton, ScrollSpec, Transition, col, el, row, text};
use rune_kit::{
    CodecDraft, ControlSize, Kit, Link, NumberField, NumberFieldCodec, NumberFieldState, ScrollBar, ScrollBarStyle,
    SegmentedControl, Select, SelectAppearance, SelectOption, SelectState, Slider, Switch,
};
use t7_proto::{ClientId, Speech};

use super::chat::LineKind;
use super::key_bindings::{Capture, bindings_page};
use super::root::{DialogKind, Ui};
use super::sharing::QUALITIES;
use super::widgets::{self, heading, hint, label, muted, section};
use super::{App, Conn};
use crate::audio::{AudioSettings, TxMode, VoiceSink};
use crate::bindings::Action;
use crate::sounds::{Pack, Sound};
use crate::theme::{self, CONTROL_H, RADIUS, kit, space};
use crate::update::Status;
use crate::{audio, ptt, settings, sounds};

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
    /// The settings dialog's pickers, number boxes and level meter.
    pub(super) controls: Controls,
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
            controls: Controls::default(),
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

/// What the settings dialog's kit controls keep between frames.
pub(super) struct Controls {
    microphone: SelectState,
    speakers: SelectState,
    pack: SelectState,
    threshold: NumberFieldState,
    input_gain: NumberFieldState,
    output_volume: NumberFieldState,
    sounds_volume: NumberFieldState,
    /// How far along the sensitivity track the microphone's level reaches,
    /// 0 to 1, and its colour: set many times a second without a new view.
    meter: Live<f32>,
    meter_fill: Live<Color>,
    /// The update status About last showed.
    update: Option<Status>,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            microphone: SelectState::default(),
            speakers: SelectState::default(),
            pack: SelectState::default(),
            threshold: NumberFieldState::default(),
            input_gain: NumberFieldState::default(),
            output_volume: NumberFieldState::default(),
            sounds_volume: NumberFieldState::default(),
            meter: Live::new(0.0),
            meter_fill: Live::new(kit().c.text_faint),
            update: None,
        }
    }
}

pub(super) struct SettingsDialog {
    pub(super) page: SettingsPage,
    /// (label, folder) of every selectable sound pack except the built-in one.
    pub(super) packs: Vec<(String, PathBuf)>,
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

    /// The page's name in element keys: `settings-page-{slug}`.
    fn slug(self) -> &'static str {
        match self {
            Self::Voice => "voice",
            Self::Cleanup => "cleanup",
            Self::Notifications => "notifications",
            Self::Sharing => "sharing",
            Self::KeyBindings => "key-bindings",
            Self::About => "about",
        }
    }
}

pub(super) fn sounds_dir() -> Option<PathBuf> {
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
/// How often the level meter follows the microphone while it shows.
const METER_EVERY: Duration = Duration::from_millis(33);

impl App {
    pub(super) fn open_voice_settings(&mut self) {
        self.hotkeys.retry_failed();
        let custom = sounds_dir().map(|d| ("Custom folder".to_owned(), d));
        let packs = custom.into_iter().chain(sounds::installed_packs()).collect();
        self.voice.controls = Controls::default();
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

    /// Keeps the audio devices and their shared state in line with the app
    /// state, and the settings dialog's live parts with the devices. True
    /// when what the window shows changed: who talks, whether voice gets
    /// through, a new error, or something the settings show.
    pub(super) fn drive_audio(&mut self) -> bool {
        self.drive_audio_status();
        let connected = matches!(self.conn, Conn::Connected { .. });
        let v = &mut self.voice;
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

    /// What the open settings show that changes on its own: the level meter,
    /// the device lists once listed, the update status. True when the view
    /// needs building again (the meter doesn't: it is bound live).
    fn drive_settings(&mut self) -> bool {
        let Some(dialog) = &mut self.settings_dialog else { return false };
        let controls = &mut self.voice.controls;
        let mut changed = false;
        if let Some(listing) = &self.voice.listing
            && let Ok((inputs, outputs)) = listing.try_recv()
        {
            (dialog.inputs, dialog.outputs) = (inputs, outputs);
            self.voice.listing = None;
            changed = true;
        }
        let page = dialog.page;
        if page == SettingsPage::About {
            let status = Some(self.updater.status());
            changed |= status != controls.update;
            controls.update = status;
        }
        if page == SettingsPage::Voice && self.settings.audio.mode == TxMode::VoiceActivation {
            let shared = &self.voice.shared;
            controls.meter.set(sensitivity_fraction(shared.level_db()));
            controls.meter_fill.set(if shared.transmitting() { theme::green() } else { kit().c.text_faint });
            self.wake_after(METER_EVERY);
        }
        changed
    }

    /// Changes the audio settings and applies what changed: the devices,
    /// the sound pack, what the audio threads read.
    fn change_audio(&mut self, change: impl FnOnce(&mut AudioSettings)) {
        let mut a = self.settings.audio.clone();
        change(&mut a);
        if a == self.settings.audio {
            return;
        }
        if a.sound_pack != self.settings.audio.sound_pack {
            self.sound_pack = Pack::open(a.sound_pack.as_deref());
        }
        let old = &self.settings.audio;
        let devices_changed = a.input_device != old.input_device || a.output_device != old.output_device;
        self.voice.shared.set_settings(&a);
        self.settings.audio = a;
        if devices_changed {
            // Opened again with the new devices by the pump that follows.
            self.voice.close_devices();
        }
    }

    fn show_settings_page(&mut self, page: SettingsPage) {
        if let Some(dialog) = &mut self.settings_dialog
            && dialog.capture.is_none()
        {
            dialog.page = page;
        }
    }

    /// Done: closes the settings, ending a recording if one is going.
    fn close_settings(&mut self) {
        self.stop_recording();
        self.settings_dialog = None;
    }
}

/// Where a microphone level falls along the sensitivity track, 0 to 1.
fn sensitivity_fraction(db: f32) -> f32 {
    ((db - SENSITIVITY_MIN_DB) / (SENSITIVITY_MAX_DB - SENSITIVITY_MIN_DB)).clamp(0.0, 1.0)
}

const SETTINGS_H: f32 = 530.0;
/// Room kept above and below the settings in a short window.
const AROUND_SETTINGS: f32 = 24.0;
const NAV_W: f32 = 180.0;
const NAV_ROW_H: f32 = 30.0;
const NAV_GAP: f32 = 2.0;
const PAGE_PAD_X: f32 = 22.0;
/// The label column of a settings row, so every control starts at the same x.
const ROW_LABEL_W: f32 = 104.0;
/// The number box after a slider.
const VALUE_W: f32 = 66.0;

const BUILT_IN_PACK: &str = "T7 (built in)";
const BUILT_IN_ID: &str = "built-in";
const SYSTEM_DEFAULT: &str = "System default";
const SYSTEM_DEFAULT_ID: &str = "(system default)";

/// Settings: a column of pages on the left, the page on the right, Done
/// under it. The picked page's highlight slides to it, and a page eases in
/// as it replaces the last.
pub(super) fn settings_dialog(app: &App, ui: &mut Ui) {
    let Some(dialog) = &app.settings_dialog else { return };
    let recording = dialog.capture.is_some();
    let page = dialog.page;
    let c = &kit().c;
    let body = match page {
        SettingsPage::Voice => voice_page(app, dialog, ui),
        SettingsPage::Cleanup => cleanup_page(&app.settings.audio),
        SettingsPage::Notifications => notifications_page(app, dialog, ui),
        SettingsPage::Sharing => sharing_page(app),
        SettingsPage::KeyBindings => bindings_page(app, dialog, ui),
        SettingsPage::About => about_page(app),
    };
    let mut header = col().w_full().pl(space::SM).pb(space::LG).child(heading(page.title()));
    if !page.subtitle().is_empty() {
        header = header.child(muted(page.subtitle()).mt(space::XS));
    }
    let body = col()
        .key(format!("settings-page-body-{}", page.slug()))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .transition(Transition::offset(0.0, 6.0).combined(Transition::opacity()))
        // The page's left inset sits inside the scroll area, so a row's
        // highlight can reach past the text it lights up.
        .child(body.pl(space::SM).pr(space::MD).pb(space::XS))
        // A page taller than the dialog fades at the cut edge and keeps its
        // scroll bar showing, as egui's did.
        .scroll_edge_fade(24.0)
        .scroll_bar_styled(
            ScrollBarStyle::from_kit(kit()).thumb(c.text_faint).thumb_hover(c.text_muted).always_visible(),
        );
    let done = widgets::primary("Done")
        .on_press(|app: &mut App| app.close_settings())
        .build(kit())
        .key(format!("{}-submit", DialogKind::Settings.key()));
    let page_column = col()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .pl(PAGE_PAD_X - space::SM)
        .pr(PAGE_PAD_X - space::MD)
        .pt(space::XXL)
        .pb(space::XXL)
        .child(header)
        .child(body)
        .child(row().w_full().pt(space::LG).pr(space::MD).justify_end().child(done));
    let content = row()
        .key("settings-content")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(nav(page, recording))
        .child(el().w(1.0).fill(c.border_base))
        .child(page_column)
        // A middle or side mouse button can be the hold-to-talk key. Rune
        // reports their presses only, so one is taken as pressed and released.
        .on_button(|app: &mut App, button: PointerButton, _| app.capture_button(button));
    widgets::dialog(DialogKind::Settings, "Settings")
        .header(false)
        .body_padded(false)
        .height(SETTINGS_H)
        .layer_margin(AROUND_SETTINGS)
        .child(content)
        .build(kit(), ui.layer);
}

/// The pages, with a highlight that slides to the picked one. While a
/// shortcut is being recorded the other pages wait.
fn nav(page: SettingsPage, recording: bool) -> El {
    let c = &kit().c;
    let picked = SettingsPage::ALL.iter().position(|&p| p == page).unwrap_or(0);
    let highlight = el()
        .key("settings-nav-highlight")
        .pin(Some(0.0), Some(picked as f32 * (NAV_ROW_H + NAV_GAP)), Some(0.0), None)
        .h(NAV_ROW_H)
        .radius(RADIUS)
        .fill(c.layer_03);
    let rows = col().w_full().gap(NAV_GAP).children(SettingsPage::ALL.map(|p| {
        let here = p == page;
        let row = row()
            .key(format!("settings-page-{}", p.slug()))
            .w_full()
            .h(NAV_ROW_H)
            .px(10.0)
            .items_center()
            .radius(RADIUS)
            .role("tab")
            .label(p.title())
            .checked(here)
            .child(text(p.title()).font(theme::text().body).color(if here { c.text_base } else { c.text_muted }));
        match (here, recording) {
            (true, _) => row,
            (false, true) => row.opacity(0.45),
            (false, false) => row
                .hover(c.layer_02)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .on_press(move |app: &mut App| app.show_settings_page(p)),
        }
    }));
    let version =
        text(format!("T7 {}", crate::update::VERSION)).font(theme::text().small).color(c.text_faint).ml(10.0).mt(14.0);
    col().w(NAV_W).px(space::MD).py(space::XL).child(el().w_full().child(highlight).child(rows)).child(version)
}

/// A settings row: the label in a fixed column, then the control.
fn setting_row(name: &str, control: El) -> El {
    row()
        .w_full()
        .min_h(CONTROL_H)
        .gap(space::MD)
        .items_center()
        .child(text(name.to_owned()).font(theme::text().body).color(kit().c.text_muted).w(ROW_LABEL_W))
        .child(control.grow(1.0).min_w(0.0))
}

/// A faint line under a row's control, lined up with it.
fn row_hint(s: &str) -> El {
    col().w_full().pl(ROW_LABEL_W + space::MD).pt(space::XXS).pb(space::XS).child(hint(s).w_full())
}

/// A switch with its name, and a line under it saying what it does.
fn described_switch(key: &str, on: bool, name: &str, note: &str, flip: fn(&mut AudioSettings)) -> El {
    let switch = Switch::new(on)
        .key(key.to_owned())
        .label(name)
        .hide_label()
        .on_toggle(move |app: &mut App| app.change_audio(flip))
        .build(kit());
    col()
        .w_full()
        .gap(space::XXS)
        .pb(space::MD)
        .child(row().w_full().min_h(CONTROL_H).items_center().child(label(name)).child(el().grow(1.0)).child(switch))
        .child(hint(note).w_full())
}

/// A picker filling its row, as a field.
fn picker(key: &str, options: Vec<SelectOption>, current: &str, shown: Option<String>) -> Select {
    Select::options(key.to_owned(), options)
        .current(Some(current))
        .current_label(shown)
        .appearance(SelectAppearance::Field)
        .fill()
}

/// A device picker; "System default" follows the system's choice.
fn device_picker(
    key: &str,
    current: Option<&str>,
    names: &[String],
    state: SelectState,
    access: fn(&mut App) -> &mut SelectState,
    set: fn(&mut AudioSettings, Option<String>),
    ui: &mut Ui,
) -> El {
    let options = std::iter::once(SelectOption::new(SYSTEM_DEFAULT_ID, SYSTEM_DEFAULT))
        .chain(names.iter().map(|name| SelectOption::new(name.clone(), name.clone())))
        .collect();
    // A device that isn't plugged in still shows by name.
    let shown = current.filter(|name| !names.iter().any(|n| n == name)).map(str::to_owned);
    picker(key, options, current.unwrap_or(SYSTEM_DEFAULT_ID), shown)
        .label(key.trim_start_matches("settings-").to_owned())
        .open_state(&state, access)
        .on_choose(move |app: &mut App, id: &str, _| {
            let device = (id != SYSTEM_DEFAULT_ID).then(|| id.to_owned());
            app.change_audio(|a| set(a, device));
        })
        .build(kit(), ui.layer)
}

fn voice_page(app: &App, dialog: &SettingsDialog, ui: &mut Ui) -> El {
    let a = &app.settings.audio;
    let controls = &app.voice.controls;
    let mut page = col().w_full();
    page = page.child(section("Devices").mt(0.0)).child(setting_row(
        "Microphone",
        device_picker(
            "settings-microphone",
            a.input_device.as_deref(),
            &dialog.inputs,
            controls.microphone,
            |app| &mut app.voice.controls.microphone,
            |a, device| a.input_device = device,
            ui,
        ),
    ));
    page = page.child(setting_row(
        "Speakers",
        device_picker(
            "settings-speakers",
            a.output_device.as_deref(),
            &dialog.outputs,
            controls.speakers,
            |app| &mut app.voice.controls.speakers,
            |a, device| a.output_device = device,
            ui,
        ),
    ));

    let modes = [(TxMode::VoiceActivation, "Voice activation"), (TxMode::PushToTalk, "Push to talk")];
    let labels = modes.map(|(_, name)| name);
    let picked = modes.iter().position(|&(mode, _)| mode == a.mode);
    let talk_with = SegmentedControl::new(&labels, picked)
        .key("settings-talk-with")
        .fit()
        .label("Talk with")
        .on_pick(move |app: &mut App, i, _| app.change_audio(|a| a.mode = modes[i].0))
        .build(kit());
    page = page.child(section("Talk with")).child(row().pt(space::XS).child(talk_with));
    match app.my_speech() {
        Speech::Allowed => {}
        Speech::NotHere => {
            page = page.child(hint("You can't speak in this channel, so nothing is sent.").mt(space::SM));
        }
        Speech::ServerMuted => {
            page = page.child(hint("A moderator muted you on the server, so nothing is sent.").mt(space::SM));
        }
    }
    page = page.child(el().h(space::SM));
    page = match a.mode {
        TxMode::VoiceActivation => {
            page.child(setting_row("Sensitivity", sensitivity(a.threshold_db, controls))).child(row_hint(
                "Talk normally. The green bar should pass the handle when you speak and stay left of it when \
                 you're quiet.",
            ))
        }
        TxMode::PushToTalk => {
            let key = a.ptt_key.map_or_else(|| "Unbound".into(), |k| ptt::label(k.vk));
            let button = widgets::secondary(&key)
                .help("Open Key bindings")
                .on_press(|app: &mut App| app.show_settings_page(SettingsPage::KeyBindings))
                .build(kit())
                .key("settings-push-to-talk-key")
                .min_w(200.0);
            let sending = app.voice.shared.transmitting();
            let mut keys = row().gap(space::LG).items_center().child(button);
            if sending {
                let live = text("Transmitting").font(theme::text().small).color(theme::green());
                keys = keys.child(live.key("settings-transmitting").transition(Transition::opacity()));
            }
            let works = if cfg!(windows) {
                "Works while other apps, like games, are focused."
            } else {
                "Works while T7 is focused."
            };
            page.child(setting_row("Key", keys)).child(row_hint(works))
        }
    };

    page.child(section("Volume"))
        .child(setting_row(
            "Microphone",
            decibels(
                "settings-microphone-volume",
                a.input_gain_db,
                -20.0..=20.0,
                &controls.input_gain,
                |app| &mut app.voice.controls.input_gain,
                |a, db| a.input_gain_db = db,
            ),
        ))
        .child(setting_row(
            "Speakers",
            percent(
                "settings-speakers-volume",
                a.output_volume,
                2.0,
                &controls.output_volume,
                |app| &mut app.voice.controls.output_volume,
                |a, v| a.output_volume = v,
                false,
            ),
        ))
}

/// The kit, with a slider's own track and fill left out: the sensitivity
/// slider draws the level meter there instead.
fn meter_kit() -> &'static Kit {
    static KIT: OnceLock<Kit> = OnceLock::new();
    KIT.get_or_init(|| {
        let mut k = kit().clone();
        (k.c.layer_03, k.c.bg_accent) = (Color::TRANSPARENT, Color::TRANSPARENT);
        k
    })
}

/// A small kit slider: (height, knob, track) as `ControlSize::Small` draws it.
const SLIDER: (f32, f32, f32) = (20.0, 14.0, 4.0);

/// Sensitivity: the handle is the threshold, and under it the microphone's
/// live level runs along the track, green while it opens the microphone.
fn sensitivity(threshold_db: f32, controls: &Controls) -> El {
    let c = &kit().c;
    let (hit, knob, bar) = SLIDER;
    let top = (hit - bar) / 2.0;
    let track = el().pin(Some(0.0), Some(top), Some(0.0), None).h(bar).radius(bar / 2.0).fill(c.layer_03);
    // The level reaches the handle's centre when it equals the threshold:
    // the bar grows from the rail's start, along the span the centre moves in.
    let start = el()
        .pin(Some(0.0), Some(top), None, None)
        .w(knob)
        .h(bar)
        .radius(bar / 2.0)
        .fill(c.text_faint)
        .live_fill(&controls.meter_fill);
    let level = el()
        .key("settings-level-meter")
        .pin(Some(knob / 2.0), Some(top), Some(knob / 2.0), None)
        .h(bar)
        .radius(bar / 2.0)
        .origin(0.0, 0.5)
        .fill(c.text_faint)
        .live_w_frac(controls.meter.smooth(kit().motion.control))
        .live_fill(&controls.meter_fill);
    let slider = Slider::new("settings-sensitivity", threshold_db)
        .range(SENSITIVITY_MIN_DB..=SENSITIVITY_MAX_DB)
        .step(1.0)
        .control_size(ControlSize::Small)
        .label("Sensitivity")
        .hide_label()
        .value_text(format!("{threshold_db:.0} dB"))
        .fill()
        .on_change(|app: &mut App, db: f32, _| app.change_audio(|a| a.threshold_db = db.round()))
        .build(meter_kit());
    let slider = el().grow(1.0).min_w(0.0).h(hit).child(track).child(start).child(level).child(slider);
    let value = decibel_box(
        "settings-sensitivity-value",
        threshold_db,
        SENSITIVITY_MIN_DB..=SENSITIVITY_MAX_DB,
        &controls.threshold,
        |app| &mut app.voice.controls.threshold,
        |a, db| a.threshold_db = db,
    );
    row().gap(space::MD).items_center().child(slider).child(value)
}

/// A slider in decibels, its value in a box at the end that takes typing
/// and dragging.
fn decibels(
    key: &str,
    db: f32,
    range: std::ops::RangeInclusive<f32>,
    state: &NumberFieldState,
    access: fn(&mut App) -> &mut NumberFieldState,
    set: fn(&mut AudioSettings, f32),
) -> El {
    let slider = Slider::new(key.to_owned(), db)
        .range(range.clone())
        .step(1.0)
        .control_size(ControlSize::Small)
        .label(key.to_owned())
        .hide_label()
        .value_text(format!("{db:.0} dB"))
        .fill()
        .on_change(move |app: &mut App, db: f32, _| app.change_audio(|a| set(a, db.round())))
        .build(kit());
    let value = decibel_box(&format!("{key}-value"), db, range, state, access, set);
    row().gap(space::MD).items_center().child(el().grow(1.0).min_w(0.0).child(slider)).child(value)
}

fn decibel_box(
    key: &str,
    db: f32,
    range: std::ops::RangeInclusive<f32>,
    state: &NumberFieldState,
    access: fn(&mut App) -> &mut NumberFieldState,
    set: fn(&mut AudioSettings, f32),
) -> El {
    let range = f64::from(*range.start())..=f64::from(*range.end());
    let apply = move |app: &mut App, db: f64| app.change_audio(|a| set(a, db.round() as f32));
    NumberField::new(state)
        .integer()
        .range(range)
        .allow_empty(false)
        .suffix("dB")
        .scrub(true)
        .label(key.to_owned())
        .controlled_value(Some(f64::from(db.round())))
        .on_edit(access)
        .on_change(move |app: &mut App, db: Option<f64>| {
            if let Some(db) = db {
                apply(app, db);
            }
        })
        .on_scrub(move |app: &mut App, db: f64, _, _| apply(app, db))
        .width(Some(VALUE_W))
        .build(kit())
        .key(key.to_owned())
}

/// A slider for a volume stored as a factor and shown as a percentage, its
/// value in a box at the end.
#[allow(clippy::too_many_arguments)]
fn percent(
    key: &str,
    factor: f32,
    max: f32,
    state: &NumberFieldState,
    access: fn(&mut App) -> &mut NumberFieldState,
    set: fn(&mut AudioSettings, f32),
    disabled: bool,
) -> El {
    let shown = (factor * 100.0).round();
    let slider = Slider::new(key.to_owned(), factor)
        .range(0.0..=max)
        .step(0.01)
        .control_size(ControlSize::Small)
        .label(key.to_owned())
        .hide_label()
        .value_text(format!("{shown:.0}%"))
        .disabled(disabled)
        .fill()
        .on_change(move |app: &mut App, v: f32, _| app.change_audio(|a| set(a, (v * 100.0).round() / 100.0)))
        .build(kit());
    let apply = move |app: &mut App, pct: f64| app.change_audio(|a| set(a, pct.round() as f32 / 100.0));
    let value = NumberField::new(state)
        .codec(Percent { max: (max * 100.0).round() as i64 })
        .scrub(true)
        .label(key.to_owned())
        .controlled_text(Some(&format!("{shown:.0}%")))
        .on_edit(access)
        .on_change(move |app: &mut App, pct: Option<f64>| {
            if let Some(pct) = pct {
                apply(app, pct);
            }
        })
        .on_scrub(move |app: &mut App, pct: f64, _, _| apply(app, pct))
        .disabled(disabled)
        .width(Some(VALUE_W))
        .build(kit())
        .key(format!("{key}-value"));
    row().gap(space::MD).items_center().child(el().grow(1.0).min_w(0.0).child(slider)).child(value)
}

/// Whole percentages written as "100%": the number and its sign read as one.
struct Percent {
    max: i64,
}

impl Percent {
    fn read(text: &str) -> Option<f64> {
        text.trim().trim_end_matches('%').trim().parse::<f64>().ok().filter(|v| v.is_finite())
    }

    fn write(&self, value: f64) -> String {
        format!("{}%", (value.round() as i64).clamp(0, self.max))
    }
}

impl NumberFieldCodec for Percent {
    fn parse_draft(&self, text: &str) -> CodecDraft {
        match Self::read(text) {
            _ if text.trim().is_empty() => CodecDraft::Empty,
            Some(v) if (0.0..=self.max as f64).contains(&v) && v.fract() == 0.0 => CodecDraft::Valid(self.write(v)),
            _ => CodecDraft::Invalid,
        }
    }

    fn commit(&self, text: &str, previous: Option<&str>) -> Option<String> {
        Self::read(text).map(|v| self.write(v)).or_else(|| previous.map(str::to_owned))
    }

    fn step(&self, current: Option<&str>, steps: i64) -> Option<String> {
        let now = current.and_then(Self::read).unwrap_or(0.0);
        Some(self.write(now + steps as f64))
    }

    fn allow_empty(&self) -> bool {
        false
    }

    fn at_min(&self, current: Option<&str>) -> bool {
        current.and_then(Self::read).is_some_and(|v| v <= 0.0)
    }

    fn at_max(&self, current: Option<&str>) -> bool {
        current.and_then(Self::read).is_some_and(|v| v >= self.max as f64)
    }

    fn to_f64(&self, text: &str) -> Option<f64> {
        Self::read(text)
    }

    fn range_f64(&self) -> Option<(f64, f64)> {
        Some((0.0, self.max as f64))
    }

    fn step_f64(&self) -> Option<f64> {
        Some(1.0)
    }

    fn from_f64(&self, value: f64) -> Option<String> {
        value.is_finite().then(|| self.write(value))
    }
}

fn cleanup_page(a: &AudioSettings) -> El {
    let c = &a.cleanup;
    col()
        .w_full()
        .child(described_switch(
            "settings-noise-suppression",
            c.noise_suppression,
            "Noise suppression",
            "Removes fans, keyboards and background hum.",
            |a| a.cleanup.noise_suppression = !a.cleanup.noise_suppression,
        ))
        .child(described_switch(
            "settings-echo-cancellation",
            c.echo_cancellation,
            "Echo cancellation",
            "Stops others hearing themselves through your speakers.",
            |a| a.cleanup.echo_cancellation = !a.cleanup.echo_cancellation,
        ))
        .child(described_switch(
            "settings-automatic-volume",
            c.auto_gain,
            "Automatic volume",
            "Keeps you at a steady level when you lean back or shout.",
            |a| a.cleanup.auto_gain = !a.cleanup.auto_gain,
        ))
}

fn notifications_page(app: &App, dialog: &SettingsDialog, ui: &mut Ui) -> El {
    let a = &app.settings.audio;
    let off = !a.sounds;
    let mut page = col().w_full().child(described_switch(
        "settings-notification-sounds",
        a.sounds,
        "Notification sounds",
        "Chimes for connecting, people joining and leaving, pokes and private messages.",
        |a| a.sounds = !a.sounds,
    ));
    let options = std::iter::once(SelectOption::new(BUILT_IN_ID, BUILT_IN_PACK))
        .chain(dialog.packs.iter().map(|(name, dir)| SelectOption::new(dir.display().to_string(), name.clone())))
        .collect();
    let current = a.sound_pack.as_ref().map_or_else(|| BUILT_IN_ID.to_owned(), |dir| dir.display().to_string());
    // A pack that is no longer installed still shows by its folder.
    let shown = a
        .sound_pack
        .as_ref()
        .filter(|dir| !dialog.packs.iter().any(|(_, d)| d == *dir))
        .map(|dir| dir.display().to_string());
    let packs = dialog.packs.clone();
    let pack = picker("settings-sound-pack", options, &current, shown)
        .label("Sounds")
        .disabled(off)
        .open_state(&app.voice.controls.pack, |app: &mut App| &mut app.voice.controls.pack)
        .on_choose(move |app: &mut App, id: &str, _| {
            let dir = packs.iter().find(|(_, d)| d.display().to_string() == id).map(|(_, d)| d.clone());
            app.change_audio(|a| a.sound_pack = dir);
        })
        .build(kit(), ui.layer);
    let test = widgets::secondary("Test")
        .disabled(off)
        .on_press(|app: &mut App| app.sound(Sound::Poke))
        .build(kit())
        .key("settings-test-sound");
    page = page.child(setting_row("Sounds", row().gap(space::MD).items_center().child(pack.grow(1.0)).child(test)));
    if a.sound_pack.is_some() && a.sound_pack == sounds_dir() {
        let names: Vec<&str> = Sound::ALL.iter().map(|s| s.file_name()).collect();
        let open = widgets::secondary("Open custom folder…")
            .help(format!("WAV files with these names replace the built-in sounds: {}", names.join(", ")))
            .disabled(off)
            .on_press(|_: &mut App| open_sounds_folder())
            .build(kit())
            .key("settings-open-sounds-folder");
        page = page.child(setting_row("", row().child(open)));
    }
    page.child(setting_row(
        "Volume",
        percent(
            "settings-sounds-volume",
            a.sounds_volume,
            1.0,
            &app.voice.controls.sounds_volume,
            |app| &mut app.voice.controls.sounds_volume,
            |a, v| a.sounds_volume = v,
            off,
        ),
    ))
    .child(row_hint("Separate from voices and from your microphone."))
    .opacity(if off { 0.75 } else { 1.0 })
}

fn sharing_page(app: &App) -> El {
    let labels = QUALITIES.map(|(_, name)| name);
    let picked = QUALITIES.iter().position(|&(q, _)| q == app.settings.screen_quality);
    let quality = SegmentedControl::new(&labels, picked)
        .key("settings-quality")
        .fit()
        .label("Quality")
        .on_pick(|app: &mut App, i, _| app.settings.screen_quality = QUALITIES[i].0)
        .build(kit());
    col()
        .w_full()
        .child(setting_row("Quality", row().child(quality)))
        .child(row_hint("Higher quality needs a faster upload. You can also change it each time you start sharing."))
}

fn about_page(app: &App) -> El {
    let whats_new = link("What's new", "settings-whats-new", |app: &mut App| app.open_whats_new());
    let page = col().w_full().child(setting_row("Version", value_and(crate::update::VERSION, whats_new)));
    if !app.updater.enabled() {
        return page.child(row_hint("This build doesn't update itself."));
    }
    let status = app.updater.status();
    let state = match &status {
        Status::Idle | Status::UpToDate => "Up to date".to_owned(),
        Status::Checking => "Checking…".to_owned(),
        Status::Downloading(r) => format!("Downloading {}…", r.version),
        Status::Ready(r) => format!("{} is ready, restart to update", r.version),
        Status::Failed(e) => e.clone(),
    };
    let action = match status {
        Status::Ready(_) => link("Restart", "settings-restart", |app: &mut App| app.restart_to_update(None)),
        _ => link("Check now", "settings-check-updates", |app: &mut App| app.updater.check_now()),
    };
    // The status rolls in place as a check runs and ends.
    let state = text(state.clone()).key(format!("settings-update-{state}")).transition(Transition::opacity());
    page.child(setting_row("Updates", value_and_el(state, action)))
}

fn link(name: &str, key: &str, press: fn(&mut App)) -> El {
    Link::new(name).on_press(press).build(kit()).key(key.to_owned())
}

/// A row's value, then an action on it as a link.
fn value_and(value: &str, action: El) -> El {
    value_and_el(text(value.to_owned()), action)
}

fn value_and_el(value: El, action: El) -> El {
    let value = value.font(theme::text().body).color(kit().c.text_base);
    row().gap(space::LG).items_center().child(value).child(action)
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

    #[test]
    fn percentages_read_and_write_as_one() {
        let codec = Percent { max: 200 };
        assert_eq!(codec.parse_draft("120"), CodecDraft::Valid("120%".into()));
        assert_eq!(codec.parse_draft("60 %"), CodecDraft::Valid("60%".into()));
        assert_eq!(codec.parse_draft("201"), CodecDraft::Invalid);
        assert_eq!(codec.parse_draft("abc"), CodecDraft::Invalid);
        assert_eq!(codec.commit("250", None).as_deref(), Some("200%"));
        assert_eq!(codec.commit("x", Some("80%")).as_deref(), Some("80%"));
        assert_eq!(codec.step(Some("100%"), -3).as_deref(), Some("97%"));
        assert_eq!(codec.to_f64("75%"), Some(75.0));
    }

    #[test]
    fn the_meter_runs_along_the_sensitivity_track() {
        assert_eq!(sensitivity_fraction(SENSITIVITY_MIN_DB - 30.0), 0.0);
        assert_eq!(sensitivity_fraction(SENSITIVITY_MAX_DB), 1.0);
        let middle = f32::midpoint(SENSITIVITY_MIN_DB, SENSITIVITY_MAX_DB);
        assert!((sensitivity_fraction(middle) - 0.5).abs() < 1e-6);
    }
}
