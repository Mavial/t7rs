//! The release notes the release workflow publishes.

use std::process::{Command, Output};

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

fn notes(version: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_t7-release")).args(["notes", version]).output().unwrap()
}

#[test]
fn every_version_in_the_changelog_has_notes_to_publish() {
    let entries = CHANGELOG.split("\n## ").skip(1);
    assert!(entries.clone().count() > 0, "CHANGELOG.md has an entry");
    for entry in entries {
        let (heading, written) = entry.split_once('\n').unwrap();
        let version = heading.split(' ').next().unwrap();
        let out = notes(version);
        assert!(out.status.success(), "{version}: {}", String::from_utf8_lossy(&out.stderr));
        let printed = String::from_utf8(out.stdout).unwrap();
        assert_eq!(printed.trim(), written.trim(), "{version}");
    }
}

#[test]
fn fails_for_a_version_without_notes() {
    for version in ["0.0.1", "next"] {
        let out = notes(version);
        assert!(!out.status.success(), "{version}");
        assert!(out.stdout.is_empty(), "{version}");
    }
}
