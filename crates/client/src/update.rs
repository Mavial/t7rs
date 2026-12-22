//! Over-the-air updates.
//!
//! A background thread checks the latest GitHub release's `latest.json`
//! shortly after start and every few hours. When it lists a newer version for
//! this platform, the build is downloaded next to the running executable and
//! accepted only if its SHA-256 matches and its ed25519 signature verifies
//! against the key built into T7. The swap happens on exit (or when the
//! Restart button is clicked): the running executable is renamed aside, which
//! Windows allows, and the new one takes its name. A server that needs a newer
//! protocol starts a check right away.
//!
//! Only builds made by the release pipeline (`T7_RELEASE` set at compile time)
//! update themselves; local development builds never replace themselves.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use t7_proto::update::{Manifest, current_target, from_hex, parse_version, signed_message, to_hex};

use crate::Wake;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const ENABLED: bool = option_env!("T7_RELEASE").is_some();
const MANIFEST_URL: &str = "https://github.com/Mavial/t7rs/releases/latest/download/latest.json";
/// Release signing key (the secret half is a GitHub Actions secret).
const PUBLIC_KEY: &str = "d293f0fe813036683dd8b909c9577906c5b5545cfd0d41f1bf3cdc2a4edc2d24";
const FIRST_CHECK: Duration = Duration::from_secs(5);
pub const CHECK_EVERY: Duration = Duration::from_hours(6);
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_BUILD: u64 = 200 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Not a release build, or no check has finished yet.
    Idle,
    Checking,
    UpToDate,
    Downloading(Release),
    /// Verified and waiting next to the executable.
    Ready(Release),
    Failed(String),
}

/// A newer version, as the manifest lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// The wire protocol it speaks.
    pub protocol: u16,
}

/// Where updates come from, and the key that must have signed them.
struct Source {
    manifest: String,
    key: VerifyingKey,
}

impl Source {
    /// T7's latest release on GitHub, or `T7_UPDATE_URL`.
    fn release() -> Self {
        let key: [u8; 32] = from_hex(PUBLIC_KEY).and_then(|k| k.try_into().ok()).expect("valid built-in key");
        Self {
            manifest: std::env::var("T7_UPDATE_URL").unwrap_or_else(|_| MANIFEST_URL.to_owned()),
            key: VerifyingKey::from_bytes(&key).expect("valid built-in key"),
        }
    }
}

pub struct Updater {
    status: Arc<Mutex<Status>>,
    wake: Option<mpsc::Sender<()>>,
    /// The executable an update replaces.
    exe: PathBuf,
}

impl Updater {
    pub fn start(repaint: Wake) -> Self {
        match std::env::current_exe() {
            Ok(exe) => Self::replacing(exe, ENABLED.then(Source::release), repaint),
            // Nothing to replace, so nothing to check for.
            Err(_) => Self { status: Arc::new(Mutex::new(Status::Idle)), wake: None, exe: PathBuf::new() },
        }
    }

    /// Keeps `exe` up to date from `source`; without one it never checks.
    fn replacing(exe: PathBuf, source: Option<Source>, repaint: Wake) -> Self {
        // The executable the last update replaced; it can go once we're running.
        let _ = std::fs::remove_file(old_path(&exe));
        let status = Arc::new(Mutex::new(Status::Idle));
        let Some(source) = source else { return Self { status, wake: None, exe } };
        let (wake, rx) = mpsc::channel();
        let (shared, update) = (status.clone(), update_path(&exe));
        let spawned = std::thread::Builder::new().name("t7-update".into()).spawn(move || {
            let mut wait = FIRST_CHECK;
            loop {
                match rx.recv_timeout(wait) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                if !matches!(*shared.lock().unwrap(), Status::Ready(_)) {
                    check(&shared, &repaint, &source, &update);
                }
                wait = CHECK_EVERY;
            }
        });
        Self { status, wake: spawned.ok().map(|_| wake), exe }
    }

    /// An updater that shows `status` and never checks, as if in a release build.
    #[cfg(test)]
    pub fn showing(status: Status) -> Self {
        Self { status: Arc::new(Mutex::new(status)), wake: Some(mpsc::channel().0), exe: PathBuf::new() }
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn enabled(&self) -> bool {
        self.wake.is_some()
    }

    /// Checks right away, unless a check is running or an update is waiting.
    pub fn check_now(&self) {
        let Some(wake) = &self.wake else { return };
        {
            let mut status = self.status.lock().unwrap();
            if matches!(*status, Status::Checking | Status::Downloading(_) | Status::Ready(_)) {
                return;
            }
            *status = Status::Checking;
        }
        let _ = wake.send(());
    }

    /// Puts a downloaded update in place of the running executable. Returns
    /// the executable's path if an update was installed.
    pub fn install(&self) -> Option<PathBuf> {
        if !matches!(self.status(), Status::Ready(_)) {
            return None;
        }
        match install_update(&self.exe) {
            Ok(()) => {
                *self.status.lock().unwrap() = Status::Idle;
                Some(self.exe.clone())
            }
            Err(e) => {
                tracing::error!("installing the update failed: {e}");
                *self.status.lock().unwrap() = Status::Failed(format!("couldn't install the update: {e}"));
                None
            }
        }
    }
}

fn set(status: &Mutex<Status>, repaint: &Wake, value: Status) {
    *status.lock().unwrap() = value;
    repaint();
}

/// Looks for a newer build, and saves it as `update` when it can be trusted.
fn check(status: &Mutex<Status>, repaint: &Wake, source: &Source, update: &Path) {
    set(status, repaint, Status::Checking);
    let result = match fetch_newer(&source.manifest) {
        Ok(None) => Status::UpToDate,
        Ok(Some((release, url, sha256, signature))) => {
            set(status, repaint, Status::Downloading(release.clone()));
            match download(&source.key, update, &release.version, &url, &sha256, &signature) {
                Ok(()) => Status::Ready(release),
                Err(e) => Status::Failed(e),
            }
        }
        Err(e) => Status::Failed(e),
    };
    if let Status::Failed(e) = &result {
        tracing::warn!("update check: {e}");
    }
    set(status, repaint, result);
}

fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(120))).build())
}

/// The newer build for this platform, if the manifest lists one.
fn fetch_newer(url: &str) -> Result<Option<(Release, String, String, String)>, String> {
    let mut response = agent().get(url).call().map_err(|e| format!("couldn't reach the update server: {e}"))?;
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_MANIFEST)
        .read_to_string()
        .map_err(|e| format!("couldn't read the update manifest: {e}"))?;
    let manifest: Manifest = serde_json::from_str(&body).map_err(|e| format!("bad update manifest: {e}"))?;
    let (Some(latest), Some(current)) = (parse_version(&manifest.version), parse_version(VERSION)) else {
        return Err(format!("bad version {}", manifest.version));
    };
    if latest <= current {
        return Ok(None);
    }
    let target = current_target();
    let asset = manifest
        .assets
        .into_iter()
        .find(|a| a.target == target)
        .ok_or_else(|| format!("version {} has no build for {target}", manifest.version))?;
    let release = Release { version: manifest.version, protocol: manifest.protocol };
    Ok(Some((release, asset.url, asset.sha256, asset.signature)))
}

fn download(
    key: &VerifyingKey,
    update: &Path,
    version: &str,
    url: &str,
    sha256: &str,
    signature: &str,
) -> Result<(), String> {
    let mut response = agent().get(url).call().map_err(|e| format!("couldn't download the update: {e}"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_BUILD)
        .read_to_vec()
        .map_err(|e| format!("couldn't download the update: {e}"))?;
    verify(key, version, &bytes, sha256, signature)?;
    let tmp = update.with_extension("partial");
    std::fs::write(&tmp, &bytes)
        .and_then(|()| std::fs::rename(&tmp, update))
        .map_err(|e| format!("couldn't save the update as {}: {e}", update.display()))
}

/// Accepts `bytes` only if they hash to `sha256` and are signed for this version and platform.
fn verify(key: &VerifyingKey, version: &str, bytes: &[u8], sha256: &str, signature: &str) -> Result<(), String> {
    let actual = to_hex(&Sha256::digest(bytes));
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err("the downloaded update is corrupt (checksum mismatch)".into());
    }
    let signature: [u8; 64] =
        from_hex(signature).and_then(|s| s.try_into().ok()).ok_or("the update's signature is malformed")?;
    key.verify(signed_message(version, &current_target(), &actual).as_bytes(), &Signature::from_bytes(&signature))
        .map_err(|_| "the update isn't signed by the T7 release key; ignoring it".into())
}

fn update_path(exe: &Path) -> PathBuf {
    exe.with_extension("update")
}

fn old_path(exe: &Path) -> PathBuf {
    exe.with_extension("old")
}

fn install_update(exe: &Path) -> std::io::Result<()> {
    let (update, old) = (update_path(exe), old_path(exe));
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(&update, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755))?;
    }
    tracing::info!("installed update into {}", exe.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use ed25519_dalek::{Signer, SigningKey};
    use t7_proto::update::Asset;

    use super::*;

    /// The files a release has on GitHub, by path, served from this computer.
    #[derive(Clone, Default)]
    struct Site(Arc<Mutex<HashMap<&'static str, Vec<u8>>>>);

    impl Site {
        /// Serves until the test ends; returns the address.
        fn open(&self) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let site = self.clone();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().map(Result::unwrap) {
                    let mut request = BufReader::new(&stream).lines().map(Result::unwrap);
                    let line = request.next().unwrap();
                    request.find(String::is_empty);
                    let file = site.0.lock().unwrap().get(line.split(' ').nth(1).unwrap()).cloned();
                    let status = if file.is_some() { "200 OK" } else { "404 Not Found" };
                    let body = file.unwrap_or_default();
                    let head =
                        format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len());
                    stream.write_all(&[head.as_bytes(), &body].concat()).unwrap();
                }
            });
            address
        }

        fn put(&self, path: &'static str, file: impl Into<Vec<u8>>) {
            self.0.lock().unwrap().insert(path, file.into());
        }
    }

    /// Checks for an update now, and returns what came of it.
    fn check_now(updater: &Updater, news: &mpsc::Receiver<()>) -> Status {
        updater.check_now();
        loop {
            match updater.status() {
                Status::Checking | Status::Downloading(_) => {
                    news.recv_timeout(Duration::from_secs(10)).expect("the check ends");
                }
                status => return status,
            }
        }
    }

    /// T7 on a computer and its releases on a web server: it goes from one
    /// version to the next only by a build that is newer, whole, and signed
    /// by the release key for this version and this kind of computer.
    /// Anything else leaves it as it is.
    #[test]
    fn only_a_newer_build_signed_for_this_computer_is_installed() {
        const NEW: &[u8] = b"the new build";
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("t7-client");
        std::fs::write(&exe, "the old build").unwrap();
        let files = || {
            let mut names: Vec<_> =
                std::fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        let site = Site::default();
        let address = site.open();
        let (release, stranger) = (SigningKey::from_bytes(&[1; 32]), SigningKey::from_bytes(&[2; 32]));
        let run = |key: VerifyingKey| {
            let source = Source { manifest: format!("{address}/latest.json"), key };
            let (told, news) = mpsc::channel();
            let repaint: Wake = Arc::new(move || {
                let _ = told.send(());
            });
            (Updater::replacing(exe.clone(), Some(source), repaint), news)
        };
        // As the release workflow names its builds.
        let here = if cfg!(all(windows, target_arch = "x86_64")) {
            "windows-x86_64".to_owned()
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            "linux-x86_64".to_owned()
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            "macos-aarch64".to_owned()
        } else {
            current_target()
        };
        // `version`'s build for `target`, as `key` signs it for `signed`.
        let manifest = |version: &str, target: &str, key: &SigningKey, signed: (&str, &str)| {
            let sha256 = to_hex(&Sha256::digest(NEW));
            let signature = key.sign(signed_message(signed.0, signed.1, &sha256).as_bytes());
            let signature = to_hex(&signature.to_bytes());
            let asset = Asset { target: target.to_owned(), url: format!("{address}/build"), sha256, signature };
            Manifest { version: version.to_owned(), protocol: 12, assets: vec![asset] }
        };
        let json = |manifest: &Manifest| serde_json::to_string(manifest).unwrap();
        let good = manifest("999.0.0", &here, &release, ("999.0.0", &here));

        let (updater, news) = run(release.verifying_key());
        let refused = [
            ("this version", json(&manifest(VERSION, &here, &release, (VERSION, &here))), NEW, None),
            ("an older one", json(&manifest("0.0.1", &here, &release, ("0.0.1", &here))), NEW, None),
            (
                "one for other computers",
                json(&manifest("999.0.0", "amiga-68k", &release, ("999.0.0", "amiga-68k"))),
                NEW,
                Some("has no build for"),
            ),
            ("a damaged download", json(&good), b"the new bui1d", Some("corrupt")),
            (
                "a stranger's build",
                json(&manifest("999.0.0", &here, &stranger, ("999.0.0", &here))),
                NEW,
                Some("isn't signed"),
            ),
            (
                "an old build passed off as new",
                json(&manifest("999.0.0", &here, &release, ("0.1.0", &here))),
                NEW,
                Some("isn't signed"),
            ),
            (
                "another computer's build",
                json(&manifest("999.0.0", &here, &release, ("999.0.0", "amiga-68k"))),
                NEW,
                Some("isn't signed"),
            ),
            (
                "half a signature",
                json(&good).replace(&good.assets[0].signature[64..], ""),
                NEW,
                Some("signature is malformed"),
            ),
            ("no version", json(&good).replace("999.0.0", "next"), NEW, Some("bad version")),
            ("no manifest", "<html>".to_owned(), NEW, Some("bad update manifest")),
            ("a build that is gone", json(&good).replace("/build", "/gone"), NEW, Some("couldn't download")),
        ];
        for (case, manifest, build, why) in refused {
            site.put("/latest.json", manifest);
            site.put("/build", build);
            match (check_now(&updater, &news), why) {
                (Status::UpToDate, None) => {}
                (Status::Failed(said), Some(why)) => assert!(said.contains(why), "{case}: {said}"),
                (status, _) => panic!("{case}: {status:?}"),
            }
            assert_eq!(updater.install(), None, "{case}");
            assert_eq!(files(), ["t7-client"], "{case}");
        }
        assert_eq!(std::fs::read(&exe).unwrap(), b"the old build");

        // The key built into T7 is not the one that signed this.
        site.put("/latest.json", json(&good));
        site.put("/build", NEW);
        let (builtin, builtin_news) = run(Source::release().key);
        assert!(matches!(check_now(&builtin, &builtin_news), Status::Failed(why) if why.contains("isn't signed")));

        // Manifests from before releases listed their protocol speak none.
        let undated = json(&good).replace(r#""protocol":12,"#, "");
        for (manifest, protocol) in [(undated, 0), (json(&good), 12)] {
            std::fs::write(&exe, "the old build").unwrap();
            site.put("/latest.json", manifest);
            let (updater, news) = run(release.verifying_key());
            assert_eq!(files(), ["t7-client"], "what the last update replaced is gone after a start");
            let ready = Status::Ready(Release { version: "999.0.0".into(), protocol });
            assert_eq!(check_now(&updater, &news), ready);
            assert_eq!(check_now(&updater, &news), ready, "it waits; there is no need to look again");
            assert_eq!(std::fs::read(&exe).unwrap(), b"the old build", "until T7 closes or restarts");

            assert_eq!(updater.install(), Some(exe.clone()));
            assert_eq!(std::fs::read(&exe).unwrap(), NEW);
            assert_eq!(updater.status(), Status::Idle);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o755, "it can run");
            }
        }
    }
}
