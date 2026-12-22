//! Kept chat: pages of history, who may read them, and what is left on disk.

use std::path::Path;

use t7_proto::perms::{Perm, RoleId};
use t7_proto::*;
use t7_server::config::DEFAULT_CONFIG;
use tokio::task::JoinHandle;

use crate::editing::{nonce, said, text};
use crate::harness::{
    HOME, TestClient, assign, claim, data_dir, data_path, error, id_of, key, new_channel, set, settings, start_in,
    start_owned, welcomed_id,
};

pub(crate) async fn history(c: &mut TestClient, chat: Chat, before: Option<MessageId>) -> (Vec<Message>, bool) {
    c.send(C2S::History { chat, before }).await;
    match c.until(|m| matches!(m, S2C::History { .. })).await {
        S2C::History { chat: got, before: asked, messages, more } => {
            assert_eq!((got, asked), (chat, before), "answers what was asked");
            (messages, more)
        }
        _ => unreachable!(),
    }
}

fn texts(messages: &[Message]) -> Vec<&str> {
    messages.iter().map(shown).collect()
}

fn shown(message: &Message) -> &str {
    match &message.content {
        Content::Text(t) => t,
        Content::Sealed(_) => "<sealed>",
    }
}

fn lobby_of(welcome: &S2C) -> ChannelId {
    let S2C::Welcome { channels, .. } = welcome else { panic!("not welcomed: {welcome:?}") };
    id_of(channels, "Lobby")
}

#[tokio::test]
async fn channel_chat_outlives_a_restart_for_whoever_joins() {
    let dir = data_dir("history-restart");
    let (addr, task) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
    let (mut alice, welcome) = TestClient::connect(addr, "alice", None).await;
    let lobby = lobby_of(&welcome);
    let mut ids = Vec::new();
    for t in ["one", "two", "three"] {
        alice.send(C2S::SendText { target: TextTarget::Channel, text: t.into() }).await;
        ids.push(said(&mut alice, t).await.id);
    }
    alice.send(C2S::EditText { id: ids[1], content: text("2") }).await;
    alice.until(|m| matches!(m, S2C::TextEdited { .. })).await;
    alice.send(C2S::DeleteText { id: ids[2] }).await;
    alice.until(|m| matches!(m, S2C::TextDeleted { .. })).await;

    let (page, more) = history(&mut alice, Chat::Channel(lobby), None).await;
    assert_eq!((texts(&page), more), (vec!["one", "2"], false));
    assert_eq!((&page[0].edited, &page[1].edited), (&Edited::Never, &Edited::ByAuthor));
    let (before, more) = history(&mut alice, Chat::Channel(lobby), Some(ids[1])).await;
    assert_eq!((texts(&before), more), (vec!["one"], false));

    task.abort();
    let (addr, _) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
    let (mut bob, welcome) = TestClient::connect(addr, "bob", None).await;
    let (again, _) = history(&mut bob, Chat::Channel(lobby_of(&welcome)), None).await;
    assert_eq!(again, page, "the same messages, ids and all, though channel ids may change");
    bob.send(C2S::SendText { target: TextTarget::Channel, text: "four".into() }).await;
    assert!(said(&mut bob, "four").await.id > ids[2], "ids are never reused");
}

#[tokio::test]
async fn history_is_only_for_those_who_could_hear_it() {
    let (addr, mut owner, owner_id, channels) = start_owned("history-readers", HOME).await;
    let lobby = id_of(&channels, "Lobby");
    let (mut alice, welcome) = TestClient::connect(addr, "alice", None).await;
    let alice_id = welcomed_id(&welcome);
    let (mut eve, _) = TestClient::connect(addr, "eve", None).await;
    alice.send(C2S::SendText { target: TextTarget::Channel, text: "lobby talk".into() }).await;
    said(&mut owner, "lobby talk").await;

    let alice_key = key("alice");
    let sealed = alice_key.pair_key(key("admin").identity()).unwrap().seal(alice_key.identity(), "psst", nonce("psst"));
    alice.send(C2S::SendSealed { to: owner_id, sealed }).await;
    owner.until(|m| matches!(m, S2C::Said { from, .. } if *from == alice_id)).await;
    let with_alice = Chat::Private(alice_key.identity());
    assert_eq!(texts(&history(&mut owner, with_alice, None).await.0), ["<sealed>"]);
    assert_eq!(texts(&history(&mut alice, Chat::Private(key("admin").identity()), None).await.0), ["<sealed>"]);
    assert_eq!(history(&mut eve, with_alice, None).await.0, [], "eve gets only her own talk with alice");

    owner.send(new_channel("Staff", None, ChannelKind::Voice)).await;
    let staff = id_of(&owner.channels().await, "Staff");
    owner.send(set(staff, RoleId::EVERYONE, &[], &[Perm::View])).await;
    owner.send(C2S::JoinChannel { channel: staff, password: None }).await;
    owner.until(|m| *m == S2C::ClientMoved { id: owner_id, channel: staff }).await;
    owner.send(C2S::History { chat: Chat::Channel(lobby), before: None }).await;
    assert_eq!(error(&mut owner).await, "you can only read the chat of the channel you are in");

    owner.send(C2S::SendText { target: TextTarget::Server, text: "staff only".into() }).await;
    let hidden = said(&mut owner, "staff only").await.id;
    alice.send(C2S::SendText { target: TextTarget::Server, text: "hello all".into() }).await;
    said(&mut owner, "hello all").await;
    assert_eq!(texts(&history(&mut owner, Chat::Server, None).await.0), ["staff only", "hello all"]);
    assert_eq!(texts(&history(&mut alice, Chat::Server, None).await.0), ["hello all"], "she can't see Staff");
    owner.send(C2S::EditText { id: hidden, content: text("staff, only") }).await;
    owner.until(|m| matches!(m, S2C::TextEdited { .. })).await;
    assert!(!crate::editing::heard_of_changes(&alice.sync().await));

    owner.send(C2S::DeleteChannel { id: staff }).await;
    owner.until(|m| *m == S2C::ClientMoved { id: owner_id, channel: lobby }).await;
    assert_eq!(texts(&history(&mut alice, Chat::Server, None).await.0), ["hello all"], "nor once Staff is gone");
}

#[tokio::test]
async fn reading_back_page_by_page_gives_everyone_what_they_heard() {
    let (addr, mut owner, owner_id, channels) = start_owned("history-pages", HOME).await;
    let lobby = id_of(&channels, "Lobby");
    let (mut eve, _) = TestClient::connect(addr, "eve", None).await;
    owner.send(new_channel("Staff", None, ChannelKind::Voice)).await;
    let staff = id_of(&owner.channels().await, "Staff");
    owner.send(set(staff, RoleId::EVERYONE, &[], &[Perm::View])).await;
    owner.sync().await;
    eve.sync().await;

    // Each connection may say a few things at once: one in Staff, which eve
    // doesn't hear, then one in the Lobby. Some are as long as they come.
    let (mut owner_heard, mut eve_heard) = (Vec::new(), Vec::new());
    let heard = |messages: Vec<S2C>| {
        messages.into_iter().filter_map(|m| match m {
            S2C::Said { message, .. } => Some(message),
            _ => None,
        })
    };
    for crowd in 0..15 {
        let nick = format!("admin {crowd}");
        let (mut staffer, _) = TestClient::connect_from(addr, HOME, &nick, &key("admin")).await;
        let (mut guest, _) = TestClient::connect(addr, &format!("guest {crowd}"), None).await;
        staffer.send(C2S::JoinChannel { channel: staff, password: None }).await;
        staffer.sync().await;
        for n in 0..8 {
            let long = if n % 4 == 0 || crowd > 10 { "\u{1f3b5}".repeat(MAX_TEXT_LEN - 10) } else { String::new() };
            for c in [&mut staffer, &mut guest] {
                c.send(C2S::SendText { target: TextTarget::Server, text: format!("{crowd}/{n}{long}") }).await;
                c.sync().await;
            }
        }
        owner_heard.extend(heard(owner.sync().await));
        eve_heard.extend(heard(eve.sync().await));
    }
    assert_eq!((owner_heard.len(), eve_heard.len()), (240, 120));

    owner.send(C2S::JoinChannel { channel: lobby, password: None }).await;
    owner.until(|m| *m == S2C::ClientMoved { id: owner_id, channel: lobby }).await;
    for (reader, live) in [(&mut owner, owner_heard), (&mut eve, eve_heard)] {
        let (mut read, mut before) = (Vec::new(), None);
        loop {
            // Refilled at four pages a second after the first eight.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let (page, more) = history(reader, Chat::Server, before).await;
            assert!((1..=50).contains(&page.len()), "a page of {}", page.len());
            before = Some(page[0].id);
            read.splice(0..0, page);
            if !more {
                break;
            }
        }
        assert_eq!(read, live);
    }
}

/// A Lobby, and a Staff category that only moderators see.
const STAFF_CATEGORY: &str = r#"
[[channels]]
name = "Lobby"
default = true

[[channels]]
name = "Staff"
kind = "category"

  [[channels.overrides]]
  role = 0
  deny = ["view"]

  [[channels.overrides]]
  role = 2
  allow = ["view"]
"#;

/// Starts a server with the Staff category in `dir`. Mia, a moderator, opens
/// a room in it and says `secret` in server chat. Eve, who isn't staff, can't
/// read it. Returns the server, mia, eve, and the Lobby.
async fn secret_in_a_staff_room(dir: &Path, secret: &str) -> (JoinHandle<()>, TestClient, TestClient, ChannelId) {
    let (addr, server) = start_in(STAFF_CATEGORY, Some(dir.to_path_buf())).await;
    let (mut owner, _, _) = claim(addr, dir, HOME).await;
    let (mut mia, welcome) = TestClient::connect(addr, "mia", None).await;
    let (mia_id, lobby) = (welcomed_id(&welcome), lobby_of(&welcome));
    let (mut eve, _) = TestClient::connect(addr, "eve", None).await;
    owner.change_roles(assign("mia", RoleId::MODERATOR, true)).await;
    let staff = |m: &S2C| matches!(m, S2C::Channels(l) if l.iter().any(|c| c.name == "Staff"));
    let S2C::Channels(list) = mia.until(staff).await else { unreachable!() };
    mia.send(C2S::CreateChannel {
        parent: Some(id_of(&list, "Staff")),
        settings: settings("Huddle"),
        temporary: true,
        kind: ChannelKind::Voice,
    })
    .await;
    mia.until(|m| matches!(m, S2C::ClientMoved { id, .. } if *id == mia_id)).await;

    mia.send(C2S::SendText { target: TextTarget::Server, text: secret.into() }).await;
    said(&mut mia, secret).await;
    assert!(!hears(&eve.sync().await, secret), "eve can't see the room, so she doesn't hear it");
    assert_eq!(texts(&history(&mut mia, Chat::Server, None).await.0), [secret]);
    assert_eq!(history(&mut eve, Chat::Server, None).await.0, [], "nor read it");
    (server, mia, eve, lobby)
}

fn hears(messages: &[S2C], want: &str) -> bool {
    messages.iter().any(|m| matches!(m, S2C::Said { message, .. } if message.content == text(want)))
}

#[tokio::test]
async fn server_chat_from_a_hidden_room_stays_hidden_once_the_room_is_gone() {
    let dir = data_dir("history-hidden-room");
    let (server, mut mia, mut eve, lobby) = secret_in_a_staff_room(&dir, "staff-secret").await;
    mia.send(C2S::JoinChannel { channel: lobby, password: None }).await;
    mia.until(|m| matches!(m, S2C::Channels(l) if l.iter().all(|c| c.name != "Huddle"))).await;
    assert_eq!(history(&mut eve, Chat::Server, None).await.0, [], "the room is gone, and eve still can't read it");
    assert_eq!(history(&mut mia, Chat::Server, None).await.0, [], "nobody can");
    assert!(!contains(&on_disk(&dir), "staff-secret"), "it went with the room");

    server.abort();
    let (addr, _) = start_in(STAFF_CATEGORY, Some(dir.to_path_buf())).await;
    let (mut eve, _) = TestClient::connect(addr, "eve", None).await;
    assert_eq!(history(&mut eve, Chat::Server, None).await.0, [], "nor after a restart");
}

#[tokio::test]
async fn server_chat_from_a_hidden_room_stays_hidden_after_a_restart() {
    let dir = data_dir("history-hidden-room-restart");
    // Mia stays connected, so the old server never deletes the room itself.
    let (server, _mia_in_the_room, _, _) = secret_in_a_staff_room(&dir, "staff-secret").await;
    server.abort();
    let (addr, _) = start_in(STAFF_CATEGORY, Some(dir.to_path_buf())).await;
    for nick in ["eve", "mia"] {
        let (mut c, _) = TestClient::connect(addr, nick, None).await;
        assert_eq!(history(&mut c, Chat::Server, None).await.0, [], "{nick}: rooms don't outlive a restart");
    }
    assert!(!contains(&on_disk(&dir), "staff-secret"), "nor does what was said in them");
}

#[tokio::test]
async fn server_chat_from_a_public_room_outlives_the_room_and_a_restart() {
    let dir = data_dir("history-public-room");
    let (addr, server) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
    let (mut ana, welcome) = TestClient::connect(addr, "ana", None).await;
    let ana_id = welcomed_id(&welcome);
    let S2C::Welcome { channels, .. } = &welcome else { unreachable!() };
    let [lobby, rooms] = ["Lobby", "Create a room"].map(|name| id_of(channels, name));
    ana.send(C2S::JoinChannel { channel: rooms, password: None }).await;
    ana.until(|m| matches!(m, S2C::ClientMoved { id, .. } if *id == ana_id)).await;
    ana.send(C2S::SendText { target: TextTarget::Server, text: "hi all".into() }).await;
    said(&mut ana, "hi all").await;
    ana.send(C2S::JoinChannel { channel: lobby, password: None }).await;
    ana.until(|m| matches!(m, S2C::Channels(l) if l.iter().all(|c| c.name != "ana's room"))).await;

    let (mut bob, _) = TestClient::connect(addr, "bob", None).await;
    assert_eq!(texts(&history(&mut bob, Chat::Server, None).await.0), ["hi all"], "the room is gone");
    server.abort();
    let (addr, _) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
    let (mut cid, _) = TestClient::connect(addr, "cid", None).await;
    assert_eq!(texts(&history(&mut cid, Chat::Server, None).await.0), ["hi all"], "after a restart");
}

#[tokio::test]
async fn deleted_edited_and_private_text_never_stays_on_disk() {
    let test = "history-disk";
    let (addr, mut owner, owner_id, _) = start_owned(test, HOME).await;
    let (mut alice, _) = TestClient::connect(addr, "alice", None).await;
    for t in ["oops-a-typo", "draft-wording"] {
        alice.send(C2S::SendText { target: TextTarget::Channel, text: t.into() }).await;
    }
    let oops = said(&mut alice, "oops-a-typo").await.id;
    let draft = said(&mut alice, "draft-wording").await.id;
    alice.send(C2S::DeleteText { id: oops }).await;
    alice.send(C2S::EditText { id: draft, content: text("final") }).await;
    alice.until(|m| matches!(m, S2C::TextEdited { .. })).await;

    owner.send(new_channel("Temp", None, ChannelKind::Voice)).await;
    let temp = id_of(&owner.channels().await, "Temp");
    owner.send(C2S::JoinChannel { channel: temp, password: None }).await;
    owner.until(|m| *m == S2C::ClientMoved { id: owner_id, channel: temp }).await;
    owner.send(C2S::SendText { target: TextTarget::Channel, text: "goes-with-temp".into() }).await;
    said(&mut owner, "goes-with-temp").await;
    owner.send(C2S::DeleteChannel { id: temp }).await;
    let after = owner.channels().await;
    assert!(after.iter().all(|c| c.id != temp));

    let alice_key = key("alice");
    let pair = alice_key.pair_key(key("admin").identity()).unwrap();
    let sealed = pair.seal(alice_key.identity(), "secret-plans", nonce("secret-plans"));
    alice.send(C2S::SendSealed { to: owner_id, sealed }).await;
    owner.until(|m| matches!(m, S2C::Said { target: TextTarget::Client(_), .. })).await;
    owner.send(C2S::SendText { target: TextTarget::Server, text: "still-here".into() }).await;
    said(&mut owner, "still-here").await;

    let disk = on_disk(&data_path(test));
    assert!(contains(&disk, "still-here"), "the check can find kept text");
    for gone in ["oops-a-typo", "draft-wording", "goes-with-temp", "secret-plans"] {
        assert!(!contains(&disk, gone), "{gone:?} is on disk");
    }
}

/// Everything in the chat history's files.
fn on_disk(dir: &Path) -> Vec<u8> {
    ["chat.sqlite3", "chat.sqlite3-wal"].iter().flat_map(|f| std::fs::read(dir.join(f)).unwrap_or_default()).collect()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
}
