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
    use crate::audio::PttKey;
    use crate::bindings::{Action, Binding, Chord};
    use crate::keys::{Key, Mods};

    /// Settings someone might have, with names that need quoting in TOML.
    fn some_settings(rng: &mut fastrand::Rng) -> Settings {
        let name = |rng: &mut fastrand::Rng| {
            rng.choice(["santi", "Some One", "D.J. \"Zoë\"", "a = 1", "[x]", "日本"]).unwrap().to_owned()
        };
        let server = |rng: &mut fastrand::Rng| ServerKey::of(rng.choice(["1.2.3.4", "t7.example.com:99"]).unwrap());
        let mut s = Settings {
            nickname: name(rng),
            status: ClientStatus { muted: rng.bool(), deafened: rng.bool(), away: rng.bool() },
            background: BackgroundShortcuts { toggle_mic: rng.bool(), toggle_sound: rng.bool() },
            recent: vec![Recent { address: "1.2.3.4".into(), server_name: name(rng) }; rng.usize(0..3)],
            user_volumes: (0..rng.u8(0..3)).map(|_| (name(rng), f32::from(rng.u8(0..8)) / 4.0)).collect(),
            server_certs: (0..rng.u8(0..3)).map(|_| (server(rng), Fingerprint([rng.u8(..); 32]))).collect(),
            folded: (0..rng.u8(0..3)).map(|_| (server(rng), [name(rng), name(rng)].into())).collect(),
            identity_key: rng.bool().then(new_identity_key),
            screen_quality: rng.choice([Quality::P720_30, Quality::P1080_30, Quality::P1080_60]).unwrap(),
            notes_seen: rng.bool().then(|| "0.12.0".to_owned()),
            ..Settings::default()
        };
        s.audio.sounds_volume = f32::from(rng.u8(0..5)) / 4.0;
        s.audio.ptt_key = rng.bool().then_some(PttKey { vk: 0x56 });
        for _ in 0..rng.u8(0..4) {
            let chord = Chord { mods: Mods::COMMAND_SHIFT, key: rng.choice([Key::F6, Key::Comma, Key::Num1]).unwrap() };
            let binding = rng.bool().then_some(Binding::Chord(chord));
            // One that is taken is refused, as on the settings page.
            let _ = s.bindings.set(*rng.choice(&Action::ALL[..5]).unwrap(), &mut s.audio.ptt_key, binding);
        }
        s
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn settings_come_back_after_a_restart_and_only_their_owner_can_read_them() {
        let mut rng = fastrand::Rng::with_seed(1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("T7").join("settings.toml");
        let (mut store, first, notice) = Store::at(path.clone());
        assert_eq!((first, notice), (Settings::first_start(), None));
        for case in 0..200 {
            let settings = some_settings(&mut rng);
            store.save(&settings);
            let (_, same, notice) = Store::at(path.clone());
            assert_eq!((&same, notice), (&settings, None), "case {case}");
            #[cfg(unix)]
            {
                assert_eq!(mode(&path), 0o600, "case {case}");
                // As T7 wrote it before it kept the file private.
                let shared = std::os::unix::fs::PermissionsExt::from_mode(0o644);
                std::fs::set_permissions(&path, shared).unwrap();
                store = Store::at(path.clone()).0;
                assert_eq!(mode(&path), 0o600, "case {case}: made private when read");
            }
        }
        let files: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(files.len(), 1, "nothing is left behind: {files:?}");
    }

    /// Files cut short, garbled, or changed by hand. T7 always starts, never
    /// changes or replaces a file it couldn't read, and carries the identity
    /// over or says how to: losing it means losing roles and private messages.
    #[test]
    fn a_damaged_file_loses_nothing() {
        let mut kept = 0;
        for seed in 0..300 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.toml");
            let aside = |n: usize| {
                dir.path().join(if n == 1 {
                    "settings.toml.broken".into()
                } else {
                    format!("settings.toml.broken-{n}")
                })
            };
            let earlier = rng.usize(0..3);
            for n in 1..=earlier {
                std::fs::write(aside(n), format!("broken before {n}")).unwrap();
            }
            let key = new_identity_key();
            let good = Settings { identity_key: Some(key.clone()), ..some_settings(&mut rng) };
            let mut file = toml::to_string(&good).unwrap().into_bytes();
            let at = rng.usize(0..file.len());
            // Whether the file is still TOML, with the identity in it.
            let readable = match rng.u8(0..4) {
                0 => {
                    file.truncate(at);
                    false
                }
                1 => {
                    file[at] = 0xFF;
                    false
                }
                2 => {
                    file.splice(at..at, *b"\n[[[\n");
                    false
                }
                _ => {
                    let text = String::from_utf8(file).unwrap();
                    let (_, rest) = text.split_once('\n').expect("the nickname comes first");
                    file = format!("nickname = 42\n{rest}").into_bytes();
                    true
                }
            };
            std::fs::write(&path, &file).unwrap();

            let (mut store, settings, notice) = Store::at(path.clone());
            for n in 1..=earlier {
                assert_eq!(std::fs::read_to_string(aside(n)).unwrap(), format!("broken before {n}"), "seed {seed}");
            }
            let Some(notice) = notice else {
                // Cut at the end of a line: still a settings file, with less in it.
                assert_eq!(std::fs::read(&path).unwrap(), file, "seed {seed}");
                assert!(settings.identity_key.is_none_or(|k| k == key), "seed {seed}");
                continue;
            };
            let set_aside = aside(earlier + 1);
            assert_eq!(std::fs::read(&set_aside).unwrap(), file, "seed {seed}: the old file is as it was");
            let name = set_aside.file_name().unwrap().to_str().unwrap();
            assert!(notice.text.contains(&format!("The old file is {name}.")), "seed {seed}: {}", notice.text);
            let identity = settings.identity_key.clone();
            assert_eq!(settings, Settings { identity_key: identity.clone(), ..Settings::default() }, "seed {seed}");
            if identity.is_some() {
                assert_eq!(identity, Some(key), "seed {seed}");
                assert_eq!(notice.severity, Severity::Warning, "seed {seed}: nothing to do about it");
                kept += 1;
            } else {
                assert!(!readable, "seed {seed}: the identity was there to read");
                assert_eq!(notice.severity, Severity::Error, "seed {seed}");
                assert!(notice.text.contains("copy identity_key from it"), "seed {seed}: {}", notice.text);
            }

            store.save(&Settings { nickname: "again".into(), ..settings });
            let (_, reread, notice) = Store::at(path);
            assert_eq!(
                (reread.nickname.as_str(), reread.identity_key, notice),
                ("again", identity, None),
                "seed {seed}"
            );
            assert_eq!(std::fs::read(&set_aside).unwrap(), file, "seed {seed}: and still is");
        }
        assert!(kept > 50, "the identity was carried over {kept} times");
    }

    /// Written by T7 0.12.0: push-to-talk on mouse button 4, a modifier
    /// chord, the Mac-only control flag, an unbound action and punctuation keys.
    const SAVED: &str = r#"nickname = "Mira"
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

    /// From before bindings, background shortcuts and release notes.
    const OLDER: &str = "nickname = 'Mira'\n[audio.ptt_key]\nvk = 86\n";

    #[test]
    fn files_from_earlier_versions_keep_their_meaning() {
        let saved: Settings = toml::from_str(SAVED).unwrap();
        assert_eq!(toml::to_string(&saved).unwrap(), SAVED);
        let label = |action| saved.bindings.get(action, saved.audio.ptt_key).map(Binding::label);
        assert_eq!(label(Action::HoldToTalk).as_deref(), Some("Mouse 4"));
        assert_eq!(label(Action::ToggleFullscreen).as_deref(), Some("F"));
        assert_eq!(label(Action::SendChat), None);
        assert_eq!(label(Action::CodeNewline).as_deref(), Some("Enter"), "what isn't listed is the default");

        let older: Settings = toml::from_str(OLDER).unwrap();
        let ptt_key = Some(PttKey { vk: 86 });
        assert_eq!((older.nickname.as_str(), older.audio.ptt_key), ("Mira", ptt_key));
        let audio = AudioSettings { ptt_key, ..AudioSettings::default() };
        assert_eq!(older, Settings { nickname: "Mira".into(), audio, ..Settings::default() });
        let rewritten = toml::to_string(&older).unwrap();
        assert!(!rewritten.contains("[b"), "no bindings or background section was asked for: {rewritten}");
    }

    /// What's new waits for whoever updates, not for whoever just arrived.
    #[test]
    fn each_versions_notes_are_offered_until_seen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let seen = || Store::at(path.clone()).1.notes_seen;
        let (mut store, settings, _) = Store::at(path.clone());
        store.save(&settings);
        assert_eq!(seen().as_deref(), Some(VERSION), "a new person has nothing to catch up on");

        std::fs::write(&path, OLDER).unwrap();
        assert_eq!(seen(), None);
        let (mut store, mut settings, _) = Store::at(path.clone());
        settings.notes_seen = Some(VERSION.to_owned());
        let in_the_way = path.with_extension("toml.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        store.save(&settings);
        assert_eq!(seen(), None, "the disk refused the save");
        std::fs::remove_dir(in_the_way).unwrap();
        store.save(&settings);
        assert_eq!(seen().as_deref(), Some(VERSION), "the next save tries again");
    }
}
