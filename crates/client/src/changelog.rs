//! `CHANGELOG.md`, checked against this build.

use t7_proto::changelog::parse;
use t7_proto::update::parse_version;

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

#[test]
fn the_changelog_reads_and_has_notes_up_to_this_version() {
    let entries = parse(CHANGELOG).expect("CHANGELOG.md reads");
    let newest = entries.first().expect("CHANGELOG.md has an entry");
    let this = parse_version(env!("CARGO_PKG_VERSION")).unwrap();
    assert!(newest.version >= this, "CHANGELOG.md has no notes for {}: add them", env!("CARGO_PKG_VERSION"));
}
