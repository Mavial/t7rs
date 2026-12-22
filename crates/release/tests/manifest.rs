//! The manifest the release workflow publishes, read the way clients read it.

use std::process::Command;

use ed25519_dalek::{Signature, SigningKey, Verifier};
use sha2::{Digest, Sha256};
use t7_proto::PROTOCOL_VERSION;
use t7_proto::update::{Manifest, from_hex, to_hex};

#[test]
fn the_manifest_names_the_protocol_and_signs_each_build() {
    let dir = std::env::temp_dir().join(format!("t7-release-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let build = dir.join("t7-linux");
    std::fs::write(&build, b"pretend executable").unwrap();
    let out = dir.join("latest.json");
    let seed = [9; 32];
    let status = Command::new(env!("CARGO_BIN_EXE_t7-release"))
        .args(["manifest", "--version", "9.9.9", "--base-url", "https://example.com/v9.9.9/", "--out"])
        .arg(&out)
        .arg(format!("linux-x86_64={}", build.display()))
        .env("T7_SIGNING_KEY", to_hex(&seed))
        .status()
        .unwrap();
    assert!(status.success());
    let manifest: Manifest = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    assert_eq!(manifest.version, "9.9.9");
    // How a client tells whether this release can join a server that needs a newer protocol.
    assert_eq!(manifest.protocol, PROTOCOL_VERSION);
    let [asset] = &manifest.assets[..] else { panic!("one build: {manifest:?}") };
    assert_eq!(asset.target, "linux-x86_64");
    assert_eq!(asset.url, "https://example.com/v9.9.9/t7-linux");
    assert_eq!(asset.sha256, to_hex(&Sha256::digest(b"pretend executable")));
    let signature: [u8; 64] = from_hex(&asset.signature).unwrap().try_into().unwrap();
    // Written out: clients already installed check a new release against this text.
    let signed = format!("t7-update\n9.9.9\nlinux-x86_64\n{}", asset.sha256);
    let key = SigningKey::from_bytes(&seed).verifying_key();
    key.verify(signed.as_bytes(), &Signature::from_bytes(&signature)).expect("signed with the release key");
}
