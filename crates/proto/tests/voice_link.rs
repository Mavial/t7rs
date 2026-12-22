//! Voice datagrams against the layout documented in `voice.rs`, written out
//! here a second time, and a network that loses, repeats, reorders and forges.

use std::collections::HashSet;

use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use fastrand::Rng;
use t7_proto::voice::*;

const KEY: VoiceKey = [7; 32];
const ID: u32 = 0x0102_0304;
const PING: u8 = 0x01;
const AUDIO: u8 = 0x02;
const VIDEO: u8 = 0x03;
const PONG: u8 = 0x81;
const AUDIO_OUT: u8 = 0x82;
const VIDEO_OUT: u8 = 0x83;

/// `kind` and `body` sealed as the documentation says, by a client or the server.
fn by_the_book(kind: u8, counter: u64, body: &[u8]) -> Vec<u8> {
    let from_client = kind < 0x80;
    let mut out = vec![kind];
    if from_client {
        out.extend(ID.to_le_bytes());
    }
    out.extend(counter.to_le_bytes());
    let mut nonce = [0; 12];
    nonce[0] = u8::from(!from_client);
    nonce[4..].copy_from_slice(&counter.to_le_bytes());
    let mut sealed = body.to_vec();
    let cipher = ChaCha20Poly1305::new(&KEY.into());
    let tag = cipher.encrypt_inout_detached(&Nonce::from(nonce), &out, sealed.as_mut_slice().into()).unwrap();
    out.extend(sealed);
    out.extend(&tag[..]);
    out
}

fn video(frame: u32, part: u16, parts: u16, key: u8, payload: &[u8]) -> Vec<u8> {
    [&frame.to_le_bytes()[..], &part.to_le_bytes(), &parts.to_le_bytes(), &[key], payload].concat()
}

fn audio(seq: u32, payload: &[u8]) -> Vec<u8> {
    [&seq.to_le_bytes()[..], payload].concat()
}

fn from(sender: u32, body: &[u8]) -> Vec<u8> {
    [&sender.to_le_bytes()[..], body].concat()
}

/// Whether the end this kind is for opens it.
fn opens(kind: u8, datagram: &[u8]) -> bool {
    let mut datagram = datagram.to_vec();
    if kind < 0x80 {
        ServerSide::new(&KEY).open(&mut datagram).is_some()
    } else {
        ClientSide::new(ID, &KEY).open(&mut datagram).is_some()
    }
}

#[test]
fn both_ends_speak_the_documented_format() {
    let payload = b"not in the clear";
    let (mut client, mut server) = (ClientSide::new(ID, &KEY), ServerSide::new(&KEY));
    let mut wire = Vec::new();
    let to_server = [
        (ToServer::Ping { nonce: 1 << 40 }, PING, (1u64 << 40).to_le_bytes().to_vec()),
        (ToServer::Audio { seq: 70_000, payload }, AUDIO, audio(70_000, payload)),
        (
            ToServer::Video { frame: 70_000, part: 257, parts: 300, key: true, payload },
            VIDEO,
            video(70_000, 257, 300, 1, payload),
        ),
    ];
    for (counter, (msg, kind, body)) in (0..).zip(to_server) {
        client.seal(msg, &mut wire);
        assert_eq!(wire, by_the_book(kind, counter, &body), "{msg:?}");
        assert_eq!(sender(&wire), Some(ID));
        assert_eq!(server.open(&mut wire), Some(msg));
    }
    let to_client = [
        (ToClient::Pong { nonce: 1 << 40 }, PONG, (1u64 << 40).to_le_bytes().to_vec()),
        (ToClient::Audio { from: 300, seq: 70_000, payload }, AUDIO_OUT, from(300, &audio(70_000, payload))),
        (
            ToClient::Video { from: 300, frame: 70_000, part: 257, parts: 300, key: false, payload },
            VIDEO_OUT,
            from(300, &video(70_000, 257, 300, 0, payload)),
        ),
    ];
    for (counter, (msg, kind, body)) in (0..).zip(to_client) {
        server.seal(msg, &mut wire);
        assert_eq!(wire, by_the_book(kind, counter, &body), "{msg:?}");
        assert_eq!(client.open(&mut wire), Some(msg));
    }
}

#[test]
fn a_datagram_opens_once_while_it_is_among_the_64_newest() {
    for seed in 0..30 {
        let mut rng = Rng::with_seed(seed);
        let (mut client, mut server) = (ClientSide::new(ID, &KEY), ServerSide::new(&KEY));
        for kind in [PING, PONG] {
            let mut arrived = HashSet::new();
            let mut newest: u64 = [0, 5, 1 << 40, u64::MAX - 300][rng.usize(..4)];
            let start = newest;
            for _ in 0..200 {
                let near = newest.saturating_add(rng.u64(..4)).saturating_sub(rng.u64(..80));
                let counter = if rng.u8(..20) == 0 { newest.saturating_add(rng.u64(..200)) } else { near };
                let mut datagram = by_the_book(kind, counter, &counter.to_le_bytes());
                let forged = rng.u8(..5) == 0;
                if forged {
                    *datagram.last_mut().unwrap() ^= 1;
                }
                let latest = arrived.iter().copied().max();
                let fresh = !arrived.contains(&counter) && latest.is_none_or(|l| counter > l || l - counter < 64);
                let opened = if kind == PING {
                    server.open(&mut datagram) == Some(ToServer::Ping { nonce: counter })
                } else {
                    client.open(&mut datagram) == Some(ToClient::Pong { nonce: counter })
                };
                // Before anything arrives, the 64 newest are the first ones.
                let fresh = if latest.is_none() { true } else { fresh };
                assert_eq!(opened, fresh && !forged, "seed {seed} from {start}: {counter} after {latest:?}");
                if opened {
                    arrived.insert(counter);
                    newest = newest.max(counter);
                }
            }
        }
    }
}

#[test]
fn nothing_altered_cut_short_or_sent_the_wrong_way_opens() {
    let payload = &[9; 5];
    let kinds = [
        (PING, 7u64.to_le_bytes().to_vec()),
        (AUDIO, audio(1, payload)),
        (VIDEO, video(1, 0, 1, 0, payload)),
        (PONG, 7u64.to_le_bytes().to_vec()),
        (AUDIO_OUT, from(3, &audio(1, payload))),
        (VIDEO_OUT, from(3, &video(1, 0, 1, 0, payload))),
    ];
    for (kind, body) in kinds {
        let datagram = by_the_book(kind, 3, &body);
        assert!(opens(kind, &datagram));
        for bit in 0..datagram.len() * 8 {
            let mut altered = datagram.clone();
            altered[bit / 8] ^= 1 << (bit % 8);
            assert!(!opens(kind, &altered), "kind {kind} with bit {bit} flipped");
        }
        for len in 0..datagram.len() {
            assert!(!opens(kind, &datagram[..len]), "kind {kind} cut to {len} bytes");
            assert_eq!(sender(&datagram[..len]).is_some(), len >= 5);
        }
        assert!(!opens(kind ^ 0x80, &datagram), "kind {kind} the wrong way");
        assert_eq!(ServerSide::new(&[8; 32]).open(&mut datagram.clone()), None, "another client's key");
        assert_eq!(ClientSide::new(ID, &[8; 32]).open(&mut datagram.clone()), None, "another client's key");
    }
}

#[test]
fn only_bodies_that_make_sense_open_and_the_largest_fit_a_datagram() {
    let zeros = [0; MAX_DATAGRAM];
    let around = |edge: usize| edge - 1..=edge + 1;
    let lengths = [0, 1, 500].into_iter().chain(around(MAX_OPUS_PAYLOAD)).chain(around(MAX_VIDEO_PAYLOAD));
    for len in lengths {
        let payload = &zeros[..len];
        for (kind, body, largest) in [
            (AUDIO, audio(0, payload), MAX_OPUS_PAYLOAD),
            (AUDIO_OUT, from(2, &audio(0, payload)), MAX_OPUS_PAYLOAD),
            (VIDEO, video(0, 0, 1, 0, payload), MAX_VIDEO_PAYLOAD),
            (VIDEO_OUT, from(2, &video(0, 0, 1, 0, payload)), MAX_VIDEO_PAYLOAD),
        ] {
            let datagram = by_the_book(kind, 0, &body);
            assert_eq!(opens(kind, &datagram), (1..=largest).contains(&len), "kind {kind}, {len} bytes");
            assert_eq!(datagram.len() <= MAX_DATAGRAM, len <= largest, "kind {kind}, {len} bytes");
        }
    }
    for len in 0..20 {
        for kind in [PING, PONG] {
            assert_eq!(opens(kind, &by_the_book(kind, 0, &zeros[..len])), len == 8, "kind {kind}, {len} bytes");
        }
    }
    for kind in (0..=u8::MAX).filter(|kind| !(PING..=VIDEO).contains(kind) && !(PONG..=VIDEO_OUT).contains(kind)) {
        assert!(!opens(kind, &by_the_book(kind, 0, &zeros[..100])), "kind {kind} is not one we know");
    }
    for key in 0..=u8::MAX {
        assert_eq!(opens(VIDEO, &by_the_book(VIDEO, 0, &video(0, 0, 1, key, &[1]))), key <= 1, "key {key}");
    }
    let edges = [0, 1, 2, MAX_VIDEO_PARTS - 1, MAX_VIDEO_PARTS, MAX_VIDEO_PARTS + 1, u16::MAX];
    for (part, parts) in edges.into_iter().flat_map(|part| edges.map(|parts| (part, parts))) {
        let datagram = by_the_book(VIDEO, 0, &video(0, part, parts, 0, &[1]));
        assert_eq!(opens(VIDEO, &datagram), part < parts && parts <= MAX_VIDEO_PARTS, "part {part} of {parts}");
    }
}
