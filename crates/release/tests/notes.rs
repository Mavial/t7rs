//! The release notes the release workflow publishes.

use std::process::{Command, Output};

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

fn notes(version: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_t7-release")).args(["notes", version]).output().unwrap()
}

#[test]
fn prints_the_versions_changelog_entry() {
    let out = notes("0.12.0");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let entry: Vec<&str> = CHANGELOG
        .lines()
        .skip_while(|line| !line.starts_with("## 0.12.0"))
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .collect();
    let printed = String::from_utf8(out.stdout).unwrap();
    assert_eq!(printed.lines().collect::<Vec<_>>().join("\n").trim(), entry.join("\n").trim());
}

#[test]
fn fails_for_a_version_without_notes() {
    for version in ["0.0.1", "next"] {
        let out = notes(version);
        assert!(!out.status.success(), "{version}");
        assert!(out.stdout.is_empty(), "{version}");
    }
}
