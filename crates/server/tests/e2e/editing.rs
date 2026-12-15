//! Editing and deleting chat messages: by their authors, and by those who
//! manage messages, over people whose role is below theirs.

use t7_proto::perms::{Perm, RoleId};
use t7_proto::*;

use crate::harness::{HOME, TestClient, assign, error, id_of, set, start_owned};

async fn said(c: &mut TestClient, text: &str) -> MessageId {
    match c.until(|m| matches!(m, S2C::Said { text: said, .. } if said == text)).await {
        S2C::Said { id, .. } => id,
        _ => unreachable!(),
    }
}

async fn edited(c: &mut TestClient) -> S2C {
    c.until(|m| matches!(m, S2C::TextEdited { .. })).await
}

async fn deleted(c: &mut TestClient) -> S2C {
    c.until(|m| matches!(m, S2C::TextDeleted { .. })).await
}

fn heard_of_changes(messages: &[S2C]) -> bool {
    messages.iter().any(|m| matches!(m, S2C::TextEdited { .. } | S2C::TextDeleted { .. }))
}

#[tokio::test]
async fn authors_change_their_messages_for_everyone_who_got_them() {
    let (addr, mut owner, _, _) = start_owned("edit-own", HOME).await;
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    let (mut older, _) = TestClient::connect_as(addr, "older", None, EDITS_VERSION - 1).await;
    older.sync().await;
    alice.send(C2S::SendText { target: TextTarget::Channel, text: "helo".into() }).await;
    let id = said(&mut alice, "helo").await;
    assert_eq!(said(&mut owner, "helo").await, id);
    assert!(matches!(older.until(|m| matches!(m, S2C::Text { .. })).await, S2C::Text { text, .. } if text == "helo"));

    let (mut late, _) = TestClient::connect(addr, "late", None).await;
    late.sync().await;
    alice.send(C2S::EditText { id, text: "   ".into() }).await;
    assert!(error(&mut alice).await.contains("can't be empty"));
    alice.send(C2S::EditText { id, text: "x".repeat(MAX_TEXT_LEN + 1) }).await;
    assert!(error(&mut alice).await.contains("too long"));
    alice.send(C2S::EditText { id, text: "hello".into() }).await;
    let change = S2C::TextEdited { id, text: "hello".into(), by: None };
    assert_eq!(edited(&mut owner).await, change);
    assert_eq!(edited(&mut alice).await, change);
    alice.send(C2S::DeleteText { id }).await;
    assert_eq!(deleted(&mut owner).await, S2C::TextDeleted { id });
    assert_eq!(deleted(&mut alice).await, S2C::TextDeleted { id });
    assert!(!heard_of_changes(&late.sync().await), "it never got the message");
    assert!(!heard_of_changes(&older.sync().await), "it can't show changes");

    alice.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut alice).await, "that message can no longer be changed");
}

#[tokio::test]
async fn others_need_manage_messages_and_a_higher_role() {
    let (addr, mut owner, _, _) = start_owned("edit-others", HOME).await;
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    let (mut bob, _) = TestClient::connect(addr, "bob", None).await;
    alice.send(C2S::SendText { target: TextTarget::Server, text: "mine".into() }).await;
    let id = said(&mut bob, "mine").await;

    bob.send(C2S::EditText { id, text: "yours".into() }).await;
    assert_eq!(error(&mut bob).await, "you can only edit your own messages here");
    bob.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut bob).await, "you can only delete your own messages here");

    for nick in ["alice", "bob"] {
        owner.change_roles(assign(nick, RoleId::ADMIN, true)).await;
    }
    bob.sync().await;
    bob.send(C2S::EditText { id, text: "yours".into() }).await;
    assert_eq!(error(&mut bob).await, "you can't edit that: its author's role isn't below yours");

    owner.change_roles(assign("alice", RoleId::ADMIN, false)).await;
    bob.sync().await;
    bob.send(C2S::EditText { id, text: "tidied".into() }).await;
    assert_eq!(edited(&mut alice).await, S2C::TextEdited { id, text: "tidied".into(), by: Some("bob".into()) });
    bob.send(C2S::DeleteText { id }).await;
    assert_eq!(deleted(&mut alice).await, S2C::TextDeleted { id });
}

#[tokio::test]
async fn private_messages_stay_their_authors_and_strangers_change_nothing() {
    let (addr, mut owner, owner_id, _) = start_owned("edit-private", HOME).await;
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    let (mut eve, _) = TestClient::connect(addr, "eve", None).await;
    alice.send(C2S::SendText { target: TextTarget::Client(owner_id), text: "psst".into() }).await;
    let id = said(&mut owner, "psst").await;

    owner.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut owner).await, "you can only delete your own private messages");
    eve.send(C2S::DeleteText { id }).await;
    assert_eq!(error(&mut eve).await, "that message can no longer be changed", "eve never got it");
    alice.send(C2S::EditText { id, text: "psst!".into() }).await;
    assert_eq!(edited(&mut owner).await, S2C::TextEdited { id, text: "psst!".into(), by: None });
    assert!(!heard_of_changes(&eve.sync().await));
}

#[tokio::test]
async fn authors_who_may_not_send_still_delete() {
    let (addr, mut owner, _, channels) = start_owned("edit-muted", HOME).await;
    let lobby = id_of(&channels, "Lobby");
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    alice.send(C2S::SendText { target: TextTarget::Channel, text: "oops".into() }).await;
    let id = said(&mut alice, "oops").await;
    owner.send(set(lobby, RoleId::EVERYONE, &[], &[Perm::SendMessages])).await;
    alice.until(|m| matches!(m, S2C::Permissions(_))).await;

    alice.send(C2S::EditText { id, text: "fixed".into() }).await;
    assert_eq!(error(&mut alice).await, "you can't send messages here");
    alice.send(C2S::DeleteText { id }).await;
    assert_eq!(deleted(&mut owner).await, S2C::TextDeleted { id });
}
