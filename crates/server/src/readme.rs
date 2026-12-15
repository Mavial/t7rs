use t7_proto::perms::{Perm, Perms, Roles};
use t7_proto::{
    DEFAULT_PORT, MAX_CHANNEL_DEPTH, MAX_CHANNEL_NAME_LEN, MAX_CHANNEL_TOPIC_LEN, MAX_CHANNELS, MAX_WATCHED,
    MIN_PROTOCOL_VERSION, files,
};

use crate::channels::Channels;
use crate::config::Config;

const README: &str = include_str!("../../../README.md");

#[track_caller]
fn says(phrase: &str) {
    let flowed = README.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flowed.contains(phrase), "README.md no longer says: {phrase}");
}

#[test]
fn limits() {
    says(&format!("port **{DEFAULT_PORT} on both TCP (control) and UDP (voice)**"));
    says(&format!(
        "channel names up to {MAX_CHANNEL_NAME_LEN} characters, topics up to {MAX_CHANNEL_TOPIC_LEN}, \
         nesting up to {MAX_CHANNEL_DEPTH} levels, {MAX_CHANNELS} channels per server"
    ));
    says(&format!("(protocol {} and older) can't connect", MIN_PROTOCOL_VERSION - 1));
    says(&format!("Up to {MAX_WATCHED} screens share one Screens window"));
    let gb = files::DEFAULT_LIMIT / files::GB;
    says(&format!("The default is {gb} GB ({gb},000,000,000 bytes)"));
}

#[test]
fn config_example() {
    let (_, rest) = README.split_once("## Server configuration").expect("the section exists");
    let (_, rest) = rest.split_once("```toml\n").expect("it has a TOML example");
    let (example, _) = rest.split_once("```").expect("the example ends");
    let cfg: Config = toml::from_str(example).expect("the README's config example loads");
    let defaults = Config::default();
    assert_eq!(cfg.bind, defaults.bind);
    assert_eq!(cfg.max_clients, defaults.max_clients);
    Channels::from_config(&cfg.channels).expect("the README's channels are valid");
}

#[test]
fn default_roles() {
    let labels = [
        ("View", Perm::View),
        ("Join", Perm::Join),
        ("Speak", Perm::Speak),
        ("Send messages", Perm::SendMessages),
        ("Create temporary channels", Perm::CreateTemporary),
        ("Join full or locked channels", Perm::Bypass),
        ("Move members", Perm::MoveMembers),
        ("Mute members", Perm::MuteMembers),
        ("Kick", Perm::Kick),
        ("Manage channels", Perm::ManageChannels),
        ("Manage channel permissions", Perm::ManagePermissions),
        ("Ban", Perm::Ban),
        ("Manage roles", Perm::ManageRoles),
        ("Manage messages", Perm::ManageMessages),
    ];
    let listed = |role: &str| {
        let row = README.lines().find(|l| l.starts_with(&format!("| {role} |"))).expect("the role has a row");
        let adds = row.split('|').nth(3).expect("the row has an Adds column").trim();
        let named = adds.split(", ").map(|name| labels.iter().find(|(l, _)| *l == name).expect("a known label").1);
        Perms::of(&named.collect::<Vec<_>>())
    };
    let roles = Roles::default();
    let [admin, moderator] = [0, 1].map(|i| roles.ranked[i].perms);
    let added = |upper: Perms, lower: Perms| {
        Perms::of(&Perm::ALL.into_iter().filter(|&p| upper.has(p) && !lower.has(p)).collect::<Vec<_>>())
    };
    assert_eq!(listed("Everyone"), roles.everyone);
    assert_eq!(listed("Moderator"), added(moderator, roles.everyone));
    assert_eq!(listed("Admin"), added(admin, moderator));
}

#[test]
fn ban_tests_skipped_on_macos() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/e2e");
    let skipped: usize = std::fs::read_dir(dir)
        .expect("the e2e tests exist")
        .map(|f| std::fs::read_to_string(f.expect("readable").path()).expect("readable"))
        .map(|text| text.matches("#[cfg_attr(target_os = \"macos\", ignore").count())
        .sum();
    let word = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"][skipped];
    says(&format!("On macOS, {word} end-to-end ban tests are skipped"));
}
