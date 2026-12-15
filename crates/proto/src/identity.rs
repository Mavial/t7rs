//! Who a client is across connections: an ed25519 key the client makes once.
//!
//! A client proves it holds its key by signing the connection's TLS
//! [`exporter`](crate::tls::exporter) value in its Hello. Both ends derive that
//! value and nobody else can, so a proof can't be replayed on another
//! connection or to another server.

use std::fmt;
use std::str::FromStr;

use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{Key, Tag, XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeTuple;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::update::{from_hex, to_hex};

/// A client's public key. Bans and moderator lists refer to people by it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Identity(pub [u8; 32]);

impl Identity {
    /// The full key in hex, as written in the server's files.
    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }
}

/// The first 8 bytes in hex: enough to tell people apart on screen.
impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&to_hex(&self.0[..8]))
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Identity({})", self.to_hex())
    }
}

impl FromStr for Identity {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = from_hex(s).ok_or("an identity is 64 hex digits")?;
        Ok(Self(bytes.try_into().map_err(|_| "an identity is 64 hex digits")?))
    }
}

/// Hex in text formats like TOML, 32 raw bytes on the wire.
impl Serialize for Identity {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() { s.serialize_str(&self.to_hex()) } else { self.0.serialize(s) }
    }
}

impl<'de> Deserialize<'de> for Identity {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            String::deserialize(d)?.parse().map_err(de::Error::custom)
        } else {
            <[u8; 32]>::deserialize(d).map(Self)
        }
    }
}

/// Sent in Hello: a public key and its signature over the connection's exporter value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityProof {
    pub public_key: [u8; 32],
    #[serde(with = "bytes64")]
    pub signature: [u8; 64],
}

impl IdentityProof {
    /// The identity this proves on the connection with `exporter`, if the signature holds.
    pub fn verify(&self, exporter: &[u8; 32]) -> Option<Identity> {
        let key = VerifyingKey::from_bytes(&self.public_key).ok()?;
        key.verify_strict(exporter, &Signature::from_bytes(&self.signature)).ok()?;
        Some(Identity(self.public_key))
    }
}

/// The secret half of an identity: 32 random bytes, kept in the client's settings.
#[derive(Clone, PartialEq, Eq)]
pub struct IdentityKey(SigningKey);

impl IdentityKey {
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    pub fn identity(&self) -> Identity {
        Identity(self.0.verifying_key().to_bytes())
    }

    /// Proves this identity on the connection whose exporter value this is.
    pub fn prove(&self, exporter: &[u8; 32]) -> IdentityProof {
        IdentityProof { public_key: self.identity().0, signature: self.0.sign(exporter).to_bytes() }
    }

    /// The key this identity shares with `peer` for their private messages,
    /// unless `peer` isn't a usable key.
    ///
    /// X25519 between the two identities' ed25519 keys, as age does for SSH
    /// keys: both people get the same key without sending anything, and the
    /// server, which knows only the public halves, can't. There is no forward
    /// secrecy: whoever later learns either secret can read every message.
    pub fn pair_key(&self, peer: Identity) -> Option<PairKey> {
        let public = VerifyingKey::from_bytes(&peer.0).ok().filter(|key| !key.is_weak())?;
        let shared = public.to_montgomery().mul_clamped(self.0.to_scalar_bytes()).to_bytes();
        if shared == [0; 32] {
            return None;
        }
        let me = self.identity();
        let (low, high) = if me < peer { (me, peer) } else { (peer, me) };
        let key: [u8; 32] = Sha256::new()
            .chain_update(PAIR_KEY_CONTEXT)
            .chain_update(low.0)
            .chain_update(high.0)
            .chain_update(shared)
            .finalize()
            .into();
        Some(PairKey(XChaCha20Poly1305::new(&Key::from(key))))
    }
}

const PAIR_KEY_CONTEXT: &[u8] = b"t7 private messages v1";
const SEALED_VERSION: u8 = 1;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// How many bytes sealing adds to a message.
pub const SEAL_OVERHEAD: usize = 1 + NONCE_LEN + TAG_LEN;

/// Seals and opens two people's private messages: see [`IdentityKey::pair_key`].
pub struct PairKey(XChaCha20Poly1305);

impl PairKey {
    /// `text` sealed so only the pair can read it, as written by `author`.
    /// `nonce` must be random: never seal twice with one.
    pub fn seal(&self, author: Identity, text: &str, nonce: [u8; NONCE_LEN]) -> Vec<u8> {
        let mut sealed = Vec::with_capacity(SEAL_OVERHEAD + text.len());
        sealed.push(SEALED_VERSION);
        sealed.extend_from_slice(&nonce);
        sealed.extend_from_slice(text.as_bytes());
        let body = &mut sealed[1 + NONCE_LEN..];
        let tag = self
            .0
            .encrypt_inout_detached(&XNonce::from(nonce), &author.0, body.into())
            .expect("a message is far below the AEAD length limit");
        sealed.extend_from_slice(&tag);
        sealed
    }

    /// What `author` wrote, if this pair sealed it as theirs.
    pub fn open(&self, author: Identity, sealed: &[u8]) -> Option<String> {
        let (&version, rest) = sealed.split_first()?;
        if version != SEALED_VERSION || rest.len() < NONCE_LEN + TAG_LEN {
            return None;
        }
        let (nonce, rest) = rest.split_at(NONCE_LEN);
        let (body, tag) = rest.split_at(rest.len() - TAG_LEN);
        let mut body = body.to_vec();
        let nonce = XNonce::try_from(nonce).ok()?;
        let tag = Tag::try_from(tag).ok()?;
        self.0.decrypt_inout_detached(&nonce, &author.0, body.as_mut_slice().into(), &tag).ok()?;
        String::from_utf8(body).ok()
    }
}

/// Never prints the secret.
impl fmt::Debug for IdentityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IdentityKey(for {})", self.identity())
    }
}

/// The seed in hex.
impl Serialize for IdentityKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&to_hex(self.0.as_bytes()))
    }
}

impl<'de> Deserialize<'de> for IdentityKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let seed = from_hex(&String::deserialize(d)?).and_then(|b| <[u8; 32]>::try_from(b).ok());
        seed.map(Self::from_seed).ok_or_else(|| de::Error::custom("an identity key is 64 hex digits"))
    }
}

/// Serde implements arrays only up to 32 elements; a signature has 64 bytes.
mod bytes64 {
    use super::{Deserializer, SeqAccess, SerializeTuple, Serializer, Visitor, de, fmt};

    pub fn serialize<S: Serializer>(bytes: &[u8; 64], s: S) -> Result<S::Ok, S::Error> {
        let mut tuple = s.serialize_tuple(64)?;
        for b in bytes {
            tuple.serialize_element(b)?;
        }
        tuple.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 64], D::Error> {
        struct Bytes;
        impl<'de> Visitor<'de> for Bytes {
            type Value = [u8; 64];
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("64 bytes")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<[u8; 64], A::Error> {
                let mut out = [0u8; 64];
                for (i, b) in out.iter_mut().enumerate() {
                    *b = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(i, &self))?;
                }
                Ok(out)
            }
        }
        d.deserialize_tuple(64, Bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proof_holds_only_for_its_own_exporter() {
        let key = IdentityKey::from_seed([7; 32]);
        let proof = key.prove(&[1; 32]);
        assert_eq!(proof.verify(&[1; 32]), Some(key.identity()));
        assert_eq!(proof.verify(&[2; 32]), None, "replayed on another connection");

        let other = IdentityKey::from_seed([8; 32]);
        let stolen = IdentityProof { public_key: other.identity().0, ..proof.clone() };
        assert_eq!(stolen.verify(&[1; 32]), None, "someone else's key with this signature");

        let wire = postcard::to_stdvec(&proof).unwrap();
        assert_eq!(wire.len(), 96);
        assert_eq!(postcard::from_bytes::<IdentityProof>(&wire).unwrap(), proof);
    }

    #[test]
    fn a_pair_shares_a_key_that_reads_only_its_own_messages() {
        let (alice, bob, eve) =
            (IdentityKey::from_seed([1; 32]), IdentityKey::from_seed([2; 32]), IdentityKey::from_seed([3; 32]));
        let (a, b) = (alice.identity(), bob.identity());
        let sealed = alice.pair_key(b).unwrap().seal(a, "meet at nine", [9; 24]);
        assert_eq!(bob.pair_key(a).unwrap().open(a, &sealed).as_deref(), Some("meet at nine"));
        assert_eq!(
            alice.pair_key(b).unwrap().open(a, &sealed).as_deref(),
            Some("meet at nine"),
            "its author reads it too"
        );
        assert!(!sealed.windows(4).any(|w| w == b"meet"), "the text doesn't show");
        assert_eq!(bob.pair_key(a).unwrap().open(b, &sealed), None, "nobody can pass it off as the other's");
        assert_eq!(eve.pair_key(a).unwrap().open(a, &sealed), None, "a third person can't read it");
        let mut tampered = sealed.clone();
        tampered[30] ^= 1;
        assert_eq!(bob.pair_key(a).unwrap().open(a, &tampered), None);
        assert_eq!(sealed.len(), "meet at nine".len() + SEAL_OVERHEAD);
        assert!(alice.pair_key(Identity([0; 32])).is_none(), "a weak key shares nothing");
    }

    #[test]
    fn identities_are_hex_in_text_and_short_on_screen() {
        let id = IdentityKey::from_seed([7; 32]).identity();
        assert_eq!(id.to_string().len(), 16);
        assert!(id.to_hex().starts_with(&id.to_string()));
        assert_eq!(id.to_hex().parse::<Identity>(), Ok(id));
        assert!(id.to_string().parse::<Identity>().is_err());

        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct File {
            who: Identity,
            key: IdentityKey,
        }
        let file = File { who: id, key: IdentityKey::from_seed([7; 32]) };
        let text = toml::to_string(&file).unwrap();
        assert!(text.contains(&id.to_hex()), "{text}");
        assert_eq!(toml::from_str::<File>(&text).unwrap(), file);
        assert_eq!(postcard::to_stdvec(&id).unwrap().len(), 32);
        assert!(!format!("{:?}", file.key).contains(&to_hex(&[7; 32])), "Debug leaks the secret");
    }
}
