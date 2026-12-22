//! Keys, fingerprints, versions, the changelog and file names, as people and
//! files write them: each reads back as it was, and nothing damaged reads at all.

use fastrand::Rng;
use t7_proto::changelog::{self, Entry};
use t7_proto::files::{NAME_BYTES, valid_name};
use t7_proto::identity::{Identity, IdentityKey};
use t7_proto::tls::Fingerprint;
use t7_proto::update::{from_hex, parse_version, to_hex};

/// `text` with one character gone, one doubled, or one that isn't hex.
fn damaged(text: &str) -> impl Iterator<Item = String> {
    (0..text.len()).flat_map(move |at| {
        let (before, after) = (&text[..at], &text[at + 1..]);
        [format!("{before}{after}"), format!("{before}g{after}"), format!("{}{}", &text[..=at], &text[at..])]
    })
}

#[test]
fn hex_keys_and_fingerprints_read_back() {
    let mut rng = Rng::with_seed(1);
    for _ in 0..20 {
        let bytes: [u8; 32] = std::array::from_fn(|_| rng.u8(..));
        let hex = to_hex(&bytes);
        assert_eq!(from_hex(&hex).as_deref(), Some(&bytes[..]));
        assert!(damaged(&hex).all(|text| from_hex(&text).is_none()));

        let who = Identity(bytes);
        assert_eq!((who.to_hex(), hex.parse()), (hex.clone(), Ok(who)));
        assert!(hex.starts_with(&who.to_string()) && who.to_string().len() == 16, "its short form on screen");
        assert!(who.to_string().parse::<Identity>().is_err(), "the short form isn't the key");

        let fingerprint = Fingerprint(bytes);
        let text = fingerprint.to_string();
        assert_eq!(text, bytes.map(|b| format!("{b:02X}")).join(":"), "as openssl writes it");
        assert_eq!((text.parse(), text.to_lowercase().parse()), (Ok(fingerprint), Ok(fingerprint)));
        assert!(damaged(&text).all(|text| text.parse::<Fingerprint>().is_err()));
        assert!([&text[3..], &format!("{text}:00")].iter().all(|t| t.parse::<Fingerprint>().is_err()));

        let secret = IdentityKey::from_seed(bytes);
        assert!(!format!("{secret:?}").contains(&hex), "a log would leak the secret");
    }
}

#[test]
fn versions_compare_as_numbers() {
    let numbers = [0, 1, 9, 10, 99, 100];
    let pairs = numbers.into_iter().flat_map(|a| numbers.map(|b| (a, b)));
    let every = pairs.flat_map(|(a, b)| numbers.map(|c| (a, b, c)));
    for (a, b, c) in every {
        let text = format!("{a}.{b}.{c}");
        assert_eq!((parse_version(&text), parse_version(&format!("v{text}"))), (Some((a, b, c)), Some((a, b, c))));
        for junk in [format!("{a}.{b}"), format!("{text}.0"), format!("{a}.x.{c}"), format!("{text}-rc1")] {
            assert_eq!(parse_version(&junk), None, "{junk}");
        }
    }
}

#[test]
fn a_changelog_reads_back_and_one_out_of_order_does_not() {
    for seed in 0..200 {
        let mut rng = Rng::with_seed(seed);
        let mut versions: Vec<_> = (0..rng.usize(..6)).map(|_| (rng.u64(..2), rng.u64(..12), rng.u64(..12))).collect();
        versions.sort_unstable();
        versions.dedup();
        versions.reverse();
        let written: Vec<_> = versions
            .iter()
            .map(|&(a, b, c)| {
                let heading = format!("{a}.{b}.{c}{}", [" (2026-12-20)", ""][rng.usize(..2)]);
                (heading, ["", "- Chat.", "### New\n\n- Sound.\n- Chat."][rng.usize(..3)])
            })
            .collect();
        let line_end = ["\n", "\r\n"][rng.usize(..2)];
        let preamble = ["", "# Changelog\n\nAbout ## these notes.\n\n"][rng.usize(..2)];
        let text_of = |written: &[(String, &str)]| {
            let entries = written.iter().map(|(heading, body)| format!("## {heading}\n\n{body}\n\n"));
            (preamble.to_owned() + &entries.collect::<String>()).replace('\n', line_end)
        };
        let bodies: Vec<String> = written.iter().map(|(_, body)| body.replace('\n', line_end)).collect();
        let entries = versions.iter().zip(&written).zip(&bodies);
        let entries: Vec<Entry> =
            entries.map(|((version, (heading, _)), body)| Entry { version: *version, heading, body }).collect();
        assert_eq!(changelog::parse(&text_of(&written)), Ok(entries), "seed {seed}");

        for at in 0..written.len() {
            let mut unversioned = written.clone();
            unversioned[at].0 = ["Unreleased", "Next (0.13.0)", "0.12", ""][rng.usize(..4)].into();
            assert!(changelog::parse(&text_of(&unversioned)).is_err(), "seed {seed}: {unversioned:?}");
            let mut repeated = written.clone();
            repeated.insert(at, written[at].clone());
            assert!(changelog::parse(&text_of(&repeated)).is_err(), "seed {seed}: {repeated:?}");
            if at > 0 {
                let mut swapped = written.clone();
                swapped.swap(at - 1, at);
                assert!(changelog::parse(&text_of(&swapped)).is_err(), "seed {seed}: {swapped:?}");
            }
        }
    }
}

/// The names Windows refuses, or quietly changes, and characters that make a
/// name read as another one.
#[test]
fn a_file_name_is_one_every_computer_can_save() {
    for c in '\0'..=char::MAX {
        let turns_text_around = ('\u{202a}'..='\u{202e}').contains(&c) || ('\u{2066}'..='\u{2069}').contains(&c);
        let refused = c.is_control() || turns_text_around || r#"/\:<>|"?*"#.contains(c);
        assert_eq!(valid_name(&format!("a{c}b.txt")), !refused, "{c:?}");
    }
    let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].map(str::to_owned).into_iter();
    let ports = ["COM", "LPT"].into_iter().flat_map(|p| "123456789¹²³".chars().map(move |n| format!("{p}{n}")));
    for name in reserved.chain(ports) {
        for refused in
            [name.clone(), name.to_lowercase(), format!("{name}.txt"), format!("{name}.tar.gz"), format!("{name} .txt")]
        {
            assert!(!valid_name(&refused), "{refused:?}");
        }
        for fine in [format!("{name}x"), format!("my {name}"), format!("a.{name}")] {
            assert!(valid_name(&fine), "{fine:?}");
        }
    }
    for refused in ["", ".", "..", " a", "a ", "a.", "a.txt ", &"a".repeat(NAME_BYTES + 1), &"é".repeat(121)] {
        assert!(!valid_name(refused), "{refused:?}");
    }
    for fine in ["a", ".profile", "a b.txt", "COM", "COM0", "LPT10", &"a".repeat(NAME_BYTES), &"é".repeat(120)] {
        assert!(valid_name(fine), "{fine:?}");
    }
}
