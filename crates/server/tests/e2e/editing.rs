//! Editing and deleting kept messages: by their authors, and by those who
//! manage messages, over people whose role is below theirs. Private messages
//! are sealed, and only their authors change them.

use t7_proto::perms::{Perm, RoleId};
use t7_proto::*;

use crate::harness::{HOME, TestClient, assign, error, id_of, key, set, start_owned};
use crate::history::history;

pub(crate) fn text(t: &str) -> Content {
    Content::Text(t.into())
}

/// The next kept message `c` hears saying `want`.
pub(crate) async fn said(c: &mut TestClient, want: &str) -> Message {
    let said = |m: &S2C| match m {
        S2C::Said { message, .. } if message.content == text(want) => Some(message.clone()),
        _ => None,
    };
    let heard = c.until(|m| said(m).is_some()).await;
    said(&heard).expect("matched")
}

async fn edited(c: &mut TestClient) -> S2C {
    c.until(|m| matches!(m, S2C::TextEdited { .. })).await
}

async fn deleted(c: &mut TestClient) -> S2C {
    c.until(|m| matches!(m, S2C::TextDeleted { .. })).await
}

pub(crate) fn heard_of_changes(messages: &[S2C]) -> bool {
    messages.iter().any(|m| matches!(m, S2C::TextEdited { .. } | S2C::TextDeleted { .. }))
}

/// Tests may seal with made-up nonces, as long as no two messages share one
/// and none spells its text: a nonce travels in the clear.
pub(crate) fn nonce(text: &str) -> [u8; 24] {
    let mut nonce = [0; 24];
    nonce.iter_mut().zip(text.bytes()).for_each(|(n, b)| *n = !b);
    nonce
}

#[tokio::test]
async fn authors_change_their_messages_for_everyone_who_can_read_them() {
    let (addr, mut owner, _, _) = start_owned("edit-own", HOME).await;
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    alice.send(C2S::SendText { target: TextTarget::Channel, text: "helo".into() }).await;
    let message = said(&mut alice, "helo").await;
    let id = message.id;
    let about = (message.author, message.nickname.as_str(), &message.edited);
    assert_eq!(about, (key("alice").identity(), "alice", &Edited::Never));
    assert_eq!(said(&mut owner, "helo").await, message);

    let (mut late, _) = TestClient::connect(addr, "late", None).await;
    late.sync().await;
    alice.send(C2S::EditText { id, content: text("   ") }).await;
    assert!(error(&mut alice).await.contains("can't be empty"));
    alice.send(C2S::EditText { id, content: text(&"x".repeat(MAX_TEXT_LEN + 1)) }).await;
    assert!(error(&mut alice).await.contains("too long"));
    alice.send(C2S::EditText { id, content: Content::Sealed(vec![1]) }).await;
    assert!(error(&mut alice).await.contains("sealed"));
    alice.send(C2S::EditText { id, content: text("hello") }).await;
    let change = S2C::TextEdited { id, content: text("hello"), by: None };
    for c in [&mut owner, &mut alice, &mut late] {
        assert_eq!(edited(c).await, change, "everyone in the channel can read it, late or not");
    }
    alice.send(C2S::DeleteText { id }).await;
    assert_eq!(deleted(&mut owner).await, S2C::TextDeleted { id });
    assert_eq!(deleted(&mut late).await, S2C::TextDeleted { id });

    alice.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut alice).await, "that message no longer exists");
}

#[tokio::test]
async fn others_need_manage_messages_and_a_higher_role() {
    let (addr, mut owner, _, _) = start_owned("edit-others", HOME).await;
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    let (mut bob, _) = TestClient::connect(addr, "bob", None).await;
    alice.send(C2S::SendText { target: TextTarget::Server, text: "mine".into() }).await;
    let id = said(&mut bob, "mine").await.id;

    bob.send(C2S::EditText { id, content: text("yours") }).await;
    assert_eq!(error(&mut bob).await, "you can only edit your own messages here");
    bob.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut bob).await, "you can only delete your own messages here");

    for nick in ["alice", "bob"] {
        owner.change_roles(assign(nick, RoleId::ADMIN, true)).await;
    }
    bob.sync().await;
    bob.send(C2S::EditText { id, content: text("yours") }).await;
    assert_eq!(error(&mut bob).await, "you can't edit that: its author's role isn't below yours");

    owner.change_roles(assign("alice", RoleId::ADMIN, false)).await;
    bob.sync().await;
    bob.send(C2S::EditText { id, content: text("tidied") }).await;
    assert_eq!(edited(&mut alice).await, S2C::TextEdited { id, content: text("tidied"), by: Some("bob".into()) });
    let (kept, _) = history(&mut alice, Chat::Server, None).await;
    assert_eq!((kept[0].id, &kept[0].edited), (id, &Edited::By("bob".into())), "also for whoever reads it later");
    bob.send(C2S::DeleteText { id }).await;
    assert_eq!(deleted(&mut alice).await, S2C::TextDeleted { id });
}

#[tokio::test]
async fn private_messages_are_sealed_and_stay_their_authors() {
    let (addr, mut owner, owner_id, _) = start_owned("edit-private", HOME).await;
    let (mut alice, welcome) = TestClient::connect(addr, "alice", None).await;
    let S2C::Welcome { your_id: alice_id, .. } = welcome else { unreachable!() };
    let (mut eve, _) = TestClient::connect(addr, "eve", None).await;
    let alice_key = key("alice");
    let ours = alice_key.pair_key(key("admin").identity()).unwrap();
    let seal = |t: &str| ours.seal(alice_key.identity(), t, nonce(t));
    alice.send(C2S::SendSealed { to: owner_id, sealed: seal("psst") }).await;
    let heard = owner.until(|m| matches!(m, S2C::Said { target: TextTarget::Client(_), .. })).await;
    let S2C::Said { from, target, message, .. } = heard else { unreachable!() };
    assert_eq!((from, target), (alice_id, TextTarget::Client(owner_id)));
    let Content::Sealed(sealed) = &message.content else { panic!("kept in the clear: {message:?}") };
    let theirs = key("admin").pair_key(alice_key.identity()).unwrap();
    assert_eq!(theirs.open(alice_key.identity(), sealed).as_deref(), Some("psst"));
    let id = message.id;

    owner.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut owner).await, "you can only delete your own private messages");
    eve.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut eve).await, "that message no longer exists", "eve can't read it");
    alice.send(C2S::EditText { id, content: text("psst!") }).await;
    assert!(error(&mut alice).await.contains("sealed"), "a private message is never kept in the clear");
    alice.send(C2S::EditText { id, content: Content::Sealed(seal("psst!")) }).await;
    let S2C::TextEdited { content: Content::Sealed(sealed), by: None, .. } = edited(&mut owner).await else {
        panic!("not sealed")
    };
    assert_eq!(theirs.open(alice_key.identity(), &sealed).as_deref(), Some("psst!"));
    assert!(!heard_of_changes(&eve.sync().await));

    alice.send(C2S::SendText { target: TextTarget::Client(owner_id), text: "in the clear".into() }).await;
    assert_eq!(error(&mut alice).await, "private messages must be sealed");
}

#[tokio::test]
async fn authors_who_may_not_send_still_delete() {
    let (addr, mut owner, _, channels) = start_owned("edit-muted", HOME).await;
    let lobby = id_of(&channels, "Lobby");
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    alice.send(C2S::SendText { target: TextTarget::Channel, text: "oops".into() }).await;
    let id = said(&mut alice, "oops").await.id;
    owner.send(set(lobby, RoleId::EVERYONE, &[], &[Perm::SendMessages])).await;
    alice.until(|m| matches!(m, S2C::Permissions(_))).await;

    alice.send(C2S::EditText { id, content: text("fixed") }).await;
    assert_eq!(error(&mut alice).await, "you can't send messages here");
    alice.send(C2S::DeleteText { id }).await;
    assert_eq!(deleted(&mut owner).await, S2C::TextDeleted { id });
}
