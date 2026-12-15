//! Postcard sends an enum variant as its index, so a peer on an older
//! protocol reads a reordered, removed or inserted variant as a different
//! message. Every enum on the wire may only grow at the end.

use serde::de::{self, Deserialize, Deserializer, Visitor};
use t7_proto::perms::{ChannelPerms, Perm, Perms};
use t7_proto::{C2S, ChannelKind, LeaveReason, PasswordChange, S2C, Speech, TextTarget, files, perms};

#[test]
fn wire_enums_only_grow_at_the_end() {
    check::<C2S>(&[
        "Hello",
        "JoinChannel",
        "SendText",
        "SetStatus",
        "Ping",
        "Goodbye",
        "Poke",
        "CreateChannel",
        "EditChannel",
        "MoveChannel",
        "DeleteChannel",
        "SetDefaultChannel",
        "ClaimOwnership",
        "SetModerator",
        "Kick",
        "Ban",
        "ListBans",
        "Unban",
        "ChangeRoles",
        "SetOverride",
        "ServerMute",
        "MoveMember",
        "SetSharing",
        "WatchOnly",
        "NeedKeyframe",
        "Watch",
        "Preview",
        "Files",
        "FileHello",
        "EditText",
        "DeleteText",
    ]);
    check::<S2C>(&[
        "Welcome",
        "Rejected",
        "ClientJoined",
        "ClientLeft",
        "ClientMoved",
        "ClientStatus",
        "Text",
        "Error",
        "Pong",
        "Poked",
        "Channels",
        "ClientRole",
        "ClientKicked",
        "Bans",
        "Permissions",
        "Roles",
        "ClientShown",
        "ClientHidden",
        "ClientSpeech",
        "ClientSharing",
        "SendKeyframe",
        "Files",
        "Said",
        "TextEdited",
        "TextDeleted",
    ]);
    check::<ChannelKind>(&["voice", "category", "lobby"]);
    check::<PasswordChange>(&["Keep", "Remove", "Set"]);
    check::<Speech>(&["Allowed", "NotHere", "ServerMuted"]);
    check::<TextTarget>(&["Server", "Channel", "Client"]);
    check::<LeaveReason>(&["Disconnected", "TimedOut", "Kicked"]);
    check::<perms::RoleChange>(&["Create", "Rename", "SetPermissions", "Move", "Delete", "Assign"]);
    check::<files::Command>(&["Subscribe", "List", "SetLimit", "Edit", "Delete"]);
    check::<files::Event>(&["Ready", "Limit", "Access", "Page", "Posted", "Error", "Edited", "Deleted"]);
    check::<files::Request>(&["Upload", "Download"]);
    check::<files::Upload>(&["Chunk", "Finish"]);
    check::<files::Reply>(&["Ready", "Chunk", "Done", "Error", "Finalizing"]);
}

/// Permissions travel as bits, and a channel's rename right as the bit after
/// the last permission protocol 10 knew. Older peers read new bits as nothing.
#[test]
fn permission_bits_keep_their_place() {
    let bits = |value: u16| postcard::to_allocvec(&value).unwrap();
    for (index, perm) in Perm::ALL.into_iter().take(13).enumerate() {
        assert_eq!(postcard::to_allocvec(&Perms::of(&[perm])).unwrap(), bits(1 << index), "{perm:?} moved");
    }
    let rename = ChannelPerms { perms: Perms::NONE, rename: true };
    assert_eq!(postcard::to_allocvec(&rename).unwrap(), bits(1 << 13), "the rename bit moved");
    let everything = ChannelPerms { perms: Perms::ALL, rename: false };
    let read: ChannelPerms = postcard::from_bytes(&postcard::to_allocvec(&everything).unwrap()).unwrap();
    assert_eq!(read, everything, "a permission took the rename bit");
}

fn check<T: for<'de> Deserialize<'de>>(released: &[&str]) {
    let now = variants::<T>();
    let name = std::any::type_name::<T>();
    assert!(
        now.starts_with(released),
        "{name} changed a released variant's index.\n  released: {released:?}\n  now:      {now:?}\n\
         Put new variants after the last one instead, and add them to this list."
    );
}

fn variants<T: for<'de> Deserialize<'de>>() -> &'static [&'static str] {
    match T::deserialize(VariantNames) {
        Err(Found(names)) => names,
        Ok(_) => unreachable!("VariantNames never produces a value"),
    }
}

struct VariantNames;

#[derive(Debug)]
struct Found(&'static [&'static str]);

impl std::fmt::Display for Found {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "variants {:?}", self.0)
    }
}

impl std::error::Error for Found {}

impl de::Error for Found {
    fn custom<M: std::fmt::Display>(_: M) -> Self {
        Found(&[])
    }
}

impl<'de> Deserializer<'de> for VariantNames {
    type Error = Found;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Found> {
        Err(Found(&[]))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Found> {
        Err(Found(variants))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option unit
        unit_struct newtype_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}
