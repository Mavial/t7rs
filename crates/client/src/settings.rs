//! Client settings, stored as TOML in the user's config directory.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use t7_proto::ClientStatus;
use t7_proto::identity::IdentityKey;
use t7_proto::tls::Fingerprint;

use crate::audio::AudioSettings;
use crate::bindings::{BackgroundShortcuts, Bindings};
use crate::net::ServerKey;
use crate::screen::Quality;
use crate::update::VERSION;

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub nickname: String,
    pub status: ClientStatus,
    pub audio: AudioSettings,
    #[serde(skip_serializing_if = "Bindings::is_empty")]
    pub bindings: Bindings,
    #[serde(skip_serializing_if = "BackgroundShortcuts::is_default")]
    pub background: BackgroundShortcuts,
    pub recent: Vec<Recent>,
    /// Per-person volume by nickname; only values other than 100% are kept.
    pub user_volumes: std::collections::BTreeMap<String, f32>,
    /// Certificate fingerprint per server, pinned on first connect.
    pub server_certs: std::collections::BTreeMap<ServerKey, Fingerprint>,
    pub folded: std::collections::BTreeMap<ServerKey, std::collections::BTreeSet<String>>,
    /// Made on the first connect.
    pub identity_key: Option<IdentityKey>,
    pub screen_quality: Quality,
    /// The last version whose What's new the person opened or closed. A
    /// value that isn't a version reads as missing.
    pub notes_seen: Option<String>,
}

impl Settings {
    /// Settings for a computer T7 hasn't run on: nothing to tell about this version.
    fn first_start() -> Self {
        Self { notes_seen: Some(VERSION.to_owned()), ..Self::default() }
    }
}

/// A new identity, from the system's randomness.
pub fn new_identity_key() -> IdentityKey {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("no system randomness");
    IdentityKey::from_seed(seed)
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Recent {
    pub address: String,
    pub server_name: String,
}

/// What T7 tells the person when it couldn't read their settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub severity: Severity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Worth knowing, but nothing was lost: the identity was kept.
    Warning,
    /// Something is lost or stuck until the person acts: the identity wasn't
    /// carried over, or nothing will be saved.
    Error,
}

/// Remembers what is on disk so `save` only writes when something changed.
pub struct Store {
    path: Option<PathBuf>,
    saved: Settings,
}

impl Store {
    /// `profile` selects a separate settings file, e.g. to run two clients on
    /// one machine. The notice, if any, tells the person their settings file
    /// couldn't be read.
    pub fn open(profile: Option<&str>) -> (Self, Settings, Option<Notice>) {
        let file = match profile {
            Some(p) => format!("settings-{p}.toml"),
            None => "settings.toml".to_owned(),
        };
        match data_dir() {
            Some(dir) => Self::at(dir.join(file)),
            None => (Self { path: None, saved: Settings::default() }, Settings::first_start(), None),
        }
    }

    /// The settings in `path`. A file that can't be read is set aside, never
    /// overwritten, and its identity key carried over if it can be found:
    /// losing the key means losing your roles and private messages.
    fn at(path: PathBuf) -> (Self, Settings, Option<Notice>) {
        keep_private(&path);
        let unreadable = match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Settings>(&text) {
                Ok(settings) => return (Self { path: Some(path), saved: settings.clone() }, settings, None),
                Err(e) => (e.to_string(), identity_key_in(&text)),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return (Self { path: Some(path), saved: Settings::default() }, Settings::first_start(), None);
            }
            Err(e) => (e.to_string(), None),
        };
        let (why, identity_key) = unreadable;
        tracing::warn!("can't read the settings in {}: {why}", path.display());
        let kept = identity_key.is_some();
        let settings = Settings { identity_key, ..Settings::default() };
        let (path, text, severity) = match set_aside(&path) {
            Ok(aside) => {
                let name = aside.file_name().unwrap_or_default().to_string_lossy();
                let (key, severity) = if kept {
                    ("Your identity was kept.", Severity::Warning)
                } else {
                    ("To stay the same person, copy identity_key from it into the new settings file.", Severity::Error)
                };
                let text = format!("T7 couldn't read its settings and started fresh. The old file is {name}. {key}");
                (Some(path), text, severity)
            }
            Err(e) => {
                tracing::warn!("can't move {} aside: {e}", path.display());
                let text = format!("T7 couldn't read its settings in {} and won't change them.", path.display());
                (None, text, Severity::Error)
            }
        };
        (Self { path, saved: Settings::default() }, settings, Some(Notice { text, severity }))
    }

    pub fn save(&mut self, settings: &Settings) {
        if *settings == self.saved {
            return;
        }
        let Some(path) = &self.path else { return };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let text = toml::to_string(settings).map_err(std::io::Error::other)?;
            // Write-then-rename, so a crash mid-write never leaves a truncated file.
            let tmp = path.with_extension("toml.tmp");
            write_private(&tmp, text.as_bytes())?;
            std::fs::rename(&tmp, path)
        };
        match write() {
            Ok(()) => self.saved = settings.clone(),
            Err(e) => tracing::warn!("could not save settings to {}: {e}", path.display()),
        }
    }
}

/// The identity key in a settings file that doesn't parse as a whole.
fn identity_key_in(text: &str) -> Option<IdentityKey> {
    let table: toml::Table = toml::from_str(text).ok()?;
    table.get("identity_key")?.clone().try_into().ok()
}

/// Renames `path` to the first free `<name>.broken`, `<name>.broken-2`, …
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let free = (1..1000)
        .map(|n| path.with_file_name(if n == 1 { format!("{name}.broken") } else { format!("{name}.broken-{n}") }))
        .find(|aside| !aside.exists())
        .ok_or_else(|| std::io::Error::other("too many broken settings files"))?;
    std::fs::rename(path, &free)?;
    Ok(free)
}

/// Writes a new file only its owner can read: it holds the identity key.
/// On Windows the user's profile folder already keeps others out.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// Takes away other people's access to a settings file written before T7
/// kept them private.
fn keep_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = std::fs::metadata(path) else { return };
        if meta.permissions().mode() & 0o077 != 0
            && let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        {
            tracing::warn!("can't make {} private: {e}", path.display());
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// T7's folder in the user's config directory.
pub fn data_dir() -> Option<PathBuf> {
    config_dir().map(|d| d.join("T7"))
}

fn config_dir() -> Option<PathBuf> {
    let env = |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A settings file whose nickname is a number: valid TOML, wrong shape.
    fn damaged(key: &IdentityKey) -> String {
        let good = Settings { nickname: "santi".into(), identity_key: Some(key.clone()), ..Settings::default() };
        toml::to_string(&good).unwrap().replace(r#"nickname = "santi""#, "nickname = 42")
    }

    #[test]
    fn a_damaged_file_is_set_aside_and_its_identity_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let key = IdentityKey::from_seed([7; 32]);
        std::fs::write(&path, damaged(&key)).unwrap();

        let (mut store, settings, notice) = Store::at(path.clone());
        assert_eq!(settings.identity_key, Some(key.clone()));
        let notice = notice.expect("a notice");
        assert!(notice.text.contains("settings.toml.broken. Your identity was kept."));
        assert_eq!(notice.severity, Severity::Warning, "nothing to do about it");
        let aside = dir.path().join("settings.toml.broken");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), damaged(&key), "the old file is untouched");

        store.save(&settings);
        let (_, reread, notice) = Store::at(path);
        assert_eq!((reread.identity_key, notice), (Some(key.clone()), None), "the key is saved again");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), damaged(&key), "and the old file still untouched");
    }

    #[test]
    fn an_unreadable_file_never_replaces_an_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(dir.path().join("settings.toml.broken"), "earlier").unwrap();
        std::fs::write(&path, "not [ toml").unwrap();

        let (_, settings, notice) = Store::at(path.clone());
        assert_eq!(settings, Settings::default());
        let notice = notice.expect("a notice");
        assert!(notice.text.contains("settings.toml.broken-2. To stay the same person, copy identity_key"));
        assert_eq!(notice.severity, Severity::Error, "the identity is the person's to bring back");
        assert_eq!(std::fs::read_to_string(dir.path().join("settings.toml.broken")).unwrap(), "earlier");
        assert!(!path.exists());
    }

    #[test]
    fn a_first_start_has_seen_this_versions_notes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let (mut store, settings, notice) = Store::at(path.clone());
        assert_eq!((settings.notes_seen.as_deref(), notice), (Some(VERSION), None));
        store.save(&settings);
        let (_, reread, _) = Store::at(path);
        assert_eq!(reread.notes_seen.as_deref(), Some(VERSION), "the first saved settings have it");
    }

    #[test]
    fn a_failed_save_leaves_the_notes_unseen_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "nickname = 'Santi'\n").unwrap();
        let (mut store, mut settings, _) = Store::at(path.clone());
        settings.notes_seen = Some(VERSION.to_owned());
        std::fs::create_dir(path.with_extension("toml.tmp")).unwrap();
        store.save(&settings);
        let (_, reread, _) = Store::at(path);
        assert_eq!(reread.notes_seen, None, "so the next launch offers them again");
    }

    #[cfg(unix)]
    #[test]
    fn only_its_owner_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let (mut store, mut settings, _) = Store::at(path.clone());
        settings.identity_key = Some(IdentityKey::from_seed([7; 32]));
        store.save(&settings);
        assert_eq!(mode(&path), 0o600);

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (_, reread, _) = Store::at(path.clone());
        assert_eq!(mode(&path), 0o600, "a file from before is made private when read");
        assert_eq!(reread, settings);
    }

    #[test]
    fn toml_roundtrip() {
        let s = Settings {
            nickname: "santi".into(),
            status: ClientStatus { muted: true, deafened: false, away: false },
            audio: AudioSettings { ptt_key: Some(crate::audio::PttKey { vk: 0x56 }), ..Default::default() },
            bindings: Bindings::default(),
            background: BackgroundShortcuts { toggle_mic: true, toggle_sound: false },
            recent: vec![Recent { address: "1.2.3.4".into(), server_name: "T7 Server".into() }],
            user_volumes: [("Some One".to_owned(), 0.5)].into(),
            server_certs: [(ServerKey::of("1.2.3.4"), Fingerprint([0xab; 32]))].into(),
            folded: [(ServerKey::of("1.2.3.4"), ["Games".to_owned()].into())].into(),
            identity_key: Some(new_identity_key()),
            screen_quality: Quality::P1080_60,
            notes_seen: Some("0.12.0".into()),
        };
        let text = toml::to_string(&s).unwrap();
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
    }

    /// Written by T7 0.12.0: push-to-talk on mouse button 4, a modifier
    /// chord, the Mac-only control flag, an unbound action and punctuation keys.
    const SAVED_BINDINGS: &str = r#"nickname = "Mira"
recent = []
screen_quality = "1080p60"
notes_seen = "0.12.0"

[status]
muted = false
deafened = false
away = false

[audio]
mode = "PushToTalk"
threshold_db = -45.0
input_gain_db = 0.0
output_volume = 1.0
sounds = true
sounds_volume = 0.6

[audio.ptt_key]
vk = 5

[audio.cleanup]
noise_suppression = true
echo_cancellation = true
auto_gain = true

[bindings.toggle_mic]
kind = "key"
command = true
control = false
alt = false
shift = true
key = "F6"

[bindings.toggle_away]
kind = "key"
command = true
control = false
alt = true
shift = false
key = "Backtick"

[bindings.open_settings]
kind = "key"
command = false
control = true
alt = false
shift = true
key = "PageDown"

[bindings.send_chat]
kind = "unbound"

[bindings.code_indent]
kind = "key"
command = false
control = false
alt = true
shift = false
key = "OpenBracket"

[bindings.toggle_fullscreen]
kind = "key"
command = false
control = false
alt = false
shift = false
key = "F"

[background]
toggle_mic = true
toggle_sound = false

[user_volumes]

[server_certs]

[folded]
"#;

    #[test]
    fn saved_key_bindings_load_and_save_back_unchanged() {
        let loaded: Settings = toml::from_str(SAVED_BINDINGS).unwrap();
        assert_eq!(toml::to_string(&loaded).unwrap(), SAVED_BINDINGS);
    }

    #[test]
    fn key_binding_overrides_preserve_legacy_push_to_talk() {
        use crate::bindings::{Action, Binding, Chord};
        let mut s: Settings = toml::from_str("nickname = 'Mira'\n[audio.ptt_key]\nvk = 86\n").unwrap();
        let key = egui::Event::Key {
            key: egui::Key::F6,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let remapped = Chord::from_press(&key).unwrap().0;
        s.bindings.set(Action::ToggleMic, &mut s.audio.ptt_key, Some(Binding::Chord(remapped))).unwrap();
        s.bindings.set(Action::SendChat, &mut s.audio.ptt_key, None).unwrap();

        let saved = toml::to_string(&s).unwrap();
        let loaded: Settings = toml::from_str(&saved).unwrap();
        assert_eq!(loaded.audio.ptt_key.unwrap().vk, 86);
        assert_eq!(loaded.bindings.chord(Action::ToggleMic), Some(remapped));
        assert_eq!(loaded.bindings.chord(Action::SendChat), None);
        assert_eq!(loaded.bindings.chord(Action::CodeNewline).unwrap().key, egui::Key::Enter);
        assert_eq!(loaded.nickname, "Mira");
        assert!(loaded.background.is_default());
        assert!(!saved.contains("background"), "an untouched profile keeps its file as it was");
    }

    #[test]
    fn background_opt_in_is_saved_apart_from_the_bindings() {
        use crate::bindings::Action;
        let mut s: Settings = toml::from_str(
            "[bindings.toggle_mic]
kind = 'unbound'
",
        )
        .unwrap();
        assert!(!s.background.get(Action::ToggleMic));
        s.background.set(Action::ToggleSound, true);
        let loaded: Settings = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert!(loaded.background.get(Action::ToggleSound));
        assert!(!loaded.background.get(Action::ToggleMic));
        assert_eq!(loaded.bindings.chord(Action::ToggleMic), None);
    }
}
