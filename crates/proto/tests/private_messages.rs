//! Private messages: what a pair seals, only that pair opens, as written.

use t7_proto::identity::{Identity, IdentityKey, SEAL_OVERHEAD};
use t7_proto::update::from_hex;

const TEXT: &str = "meet at nine";

#[test]
fn only_the_two_people_read_what_they_seal() {
    let people = [1, 2, 3].map(|seed| IdentityKey::from_seed([seed; 32]));
    for author in &people {
        for to in people.iter().filter(|p| *p != author) {
            let sealed = author.pair_key(to.identity()).unwrap().seal(author.identity(), TEXT, [9; 24]);
            assert_eq!(sealed.len(), TEXT.len() + SEAL_OVERHEAD);
            assert!(!sealed.windows(4).any(|w| w == b"meet"), "the text shows");
            for reader in &people {
                for peer in people.iter().filter(|p| *p != reader) {
                    let pair = reader.pair_key(peer.identity()).unwrap();
                    let theirs = [author, to].contains(&reader) && [author, to].contains(&peer);
                    for claimed in &people {
                        let read = pair.open(claimed.identity(), &sealed);
                        assert_eq!(read.as_deref(), (theirs && claimed == author).then_some(TEXT));
                    }
                }
            }
            let pair = to.pair_key(author.identity()).unwrap();
            for bit in 0..sealed.len() * 8 {
                let mut altered = sealed.clone();
                altered[bit / 8] ^= 1 << (bit % 8);
                assert_eq!(pair.open(author.identity(), &altered), None, "bit {bit} flipped");
            }
            for len in 0..sealed.len() {
                assert_eq!(pair.open(author.identity(), &sealed[..len]), None, "cut to {len} bytes");
            }
        }
    }
    assert!(people[0].pair_key(Identity([0; 32])).is_none(), "anyone could work out a weak key's half");
}

/// Servers keep sealed messages, so every version has to open the old ones.
#[test]
fn messages_sealed_by_earlier_versions_still_open() {
    const SEALED: &str = "01090909090909090909090909090909090909090909090909619\
        ec42cb13d57cfcd04e670b4f60e597c0b0fde02c613e4b7a2530f";
    let [alice, bob] = [1, 2].map(|seed| IdentityKey::from_seed([seed; 32]));
    let pair = bob.pair_key(alice.identity()).unwrap();
    let sealed = from_hex(SEALED).unwrap();
    assert_eq!(pair.open(alice.identity(), &sealed).as_deref(), Some(TEXT));
}
