//! Postcard sends an enum variant as its index, so a peer on an older
//! protocol reads a reordered, removed or inserted variant as a different
//! message. Every enum on the wire may only grow at the end. Clients older
//! than `MIN_PROTOCOL_VERSION` only need `Hello`, `Rejected` and
//! `UpdateRequired` to keep their place and shape, so they can still be told
//! to update.

use serde::de::{self, Deserialize, Deserializer, Visitor};
use t7_proto::identity::IdentityKey;
use t7_proto::perms::Perm;
use t7_proto::{
    C2S, ChannelKind, Chat, Content, Edited, LeaveReason, PasswordChange, S2C, Speech, TextTarget, files,
    hello_protocol, perms,
};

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
        "NeedKeyframe",
        "Watch",
        "Preview",
        "Files",
        "FileHello",
        "EditText",
        "DeleteText",
        "SendSealed",
        "History",
    ]);
    check::<S2C>(&[
        "Welcome",
        "Rejected",
        "UpdateRequired",
        "ClientJoined",
        "ClientLeft",
        "ClientMoved",
        "ClientStatus",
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
        "History",
    ]);
    check::<ChannelKind>(&["voice", "category", "lobby"]);
    check::<PasswordChange>(&["Keep", "Remove", "Set"]);
    check::<Speech>(&["Allowed", "NotHere", "ServerMuted"]);
    check::<TextTarget>(&["Server", "Channel", "Client"]);
    check::<Content>(&["Text", "Sealed"]);
    check::<Chat>(&["Server", "Channel", "Private"]);
    check::<Edited>(&["Never", "ByAuthor", "By"]);
    check::<LeaveReason>(&["Disconnected", "TimedOut", "Kicked"]);
    check::<perms::RoleChange>(&["Create", "Rename", "SetPermissions", "Move", "Delete", "Assign"]);
    check::<files::Command>(&["Subscribe", "List", "SetLimit", "Edit", "Delete"]);
    check::<files::Event>(&["Ready", "Limit", "Access", "Page", "Posted", "Error", "Edited", "Deleted"]);
    check::<files::Request>(&["Upload", "Download"]);
    check::<files::Upload>(&["Chunk", "Finish"]);
    check::<files::Reply>(&["Ready", "Chunk", "Done", "Error", "Finalizing"]);
}

/// Any server reads the protocol from any client's Hello, and any client
/// reads its refusal.
#[test]
fn refusals_reach_every_protocol() {
    let identity = IdentityKey::from_seed([1; 32]).prove(&[0; 32]);
    let hello = C2S::Hello { protocol: 300, nickname: "a".into(), password: None, identity };
    assert_eq!(hello_protocol(&postcard::to_stdvec(&hello).unwrap()), Some(300));
    assert_eq!(hello_protocol(&postcard::to_stdvec(&C2S::Ping { nonce: 0 }).unwrap()), None);
    // Variant index, then the fields: what every released client decodes.
    assert_eq!(postcard::to_stdvec(&S2C::Rejected { reason: "r".into() }).unwrap(), [1, 1, b'r']);
    assert_eq!(postcard::to_stdvec(&S2C::UpdateRequired { min_protocol: 300 }).unwrap(), [2, 0xac, 0x02]);
}

/// Permissions travel as one bit each, numbered by their place in `Perm`.
#[test]
fn permissions_only_grow_at_the_end() {
    let keys: Vec<_> = Perm::ALL.into_iter().map(Perm::key).collect();
    let released = [
        "view",
        "join",
        "speak",
        "send_messages",
        "bypass",
        "create_temporary",
        "manage_channels",
        "manage_permissions",
        "move_members",
        "mute_members",
        "kick",
        "ban",
        "manage_roles",
        "manage_messages",
    ];
    assert!(keys.starts_with(&released), "a released permission moved: {keys:?}");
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
