use std::collections::HashMap;

use t7_proto::perms::{Perm, Perms, RoleChange, RoleId};
use t7_proto::*;

use crate::harness::{
    DataDir, HOME, TestClient, assign, claim, data_dir, error, id_of, settings, start_in, welcomed_id,
};

const CHANNELS: &str = r#"
[[channels]]
name = "Lobby"
default = true

[[channels]]
name = "AFK"

[[channels]]
name = "Den"

[[channels]]
name = "Full"
max_clients = 1

[[channels]]
name = "Teams"
kind = "category"
  [[channels.children]]
  name = "Red"

[[channels]]
name = "Rooms"
kind = "lobby"

[[channels]]
name = "Vault"
  [[channels.overrides]]
  role = 0
  deny = ["view"]
  [[channels.overrides]]
  role = 2
  deny = ["view"]
"#;

struct World {
    _dir: DataDir,
    task: tokio::task::JoinHandle<()>,
    owner: TestClient,
    moder: TestClient,
    mover: TestClient,
    movers: RoleId,
    user: TestClient,
    user_id: ClientId,
    other: TestClient,
    other_id: ClientId,
    ch: HashMap<&'static str, ChannelId>,
}

async fn world(test: &str) -> World {
    let dir = data_dir(&format!("moving-{test}"));
    let (addr, task) = start_in(CHANNELS, Some(dir.to_path_buf())).await;
    let (mut owner, _, _) = claim(addr, &dir, HOME).await;
    let S2C::Welcome { channels: all, .. } = TestClient::connect(addr, "admin", None).await.1 else { unreachable!() };
    let names = ["Lobby", "AFK", "Den", "Full", "Teams", "Red", "Rooms", "Vault"];
    let ch: HashMap<&'static str, ChannelId> = names.iter().map(|&n| (n, id_of(&all, n))).collect();
    let (mut moder, _) = TestClient::connect(addr, "mod", None).await;
    let (mut mover, _) = TestClient::connect(addr, "mover", None).await;
    let (mut user, wu) = TestClient::connect(addr, "user", None).await;
    let (mut other, wo) = TestClient::connect(addr, "other", None).await;
    owner.change_roles(assign("mod", RoleId::MODERATOR, true)).await;
    let roles = owner.change_roles(RoleChange::Create { name: "Mover".into() }).await;
    let movers = roles.ranked.last().unwrap().id;
    let perms = Perms::of(&[Perm::View, Perm::Join, Perm::MoveMembers]);
    owner.change_roles(RoleChange::SetPermissions { id: movers, perms }).await;
    owner.change_roles(assign("mover", movers, true)).await;
    for c in [&mut moder, &mut mover, &mut user, &mut other] {
        c.sync().await;
    }
    World {
        _dir: dir,
        task,
        owner,
        moder,
        mover,
        movers,
        user_id: welcomed_id(&wu),
        user,
        other_id: welcomed_id(&wo),
        other,
        ch,
    }
}

async fn moved(c: &mut TestClient, id: ClientId, channel: ChannelId) {
    c.until(|m| *m == S2C::ClientMoved { id, channel }).await;
}

async fn stayed(c: &mut TestClient, id: ClientId) {
    let seen = c.sync().await;
    assert!(
        !seen.iter().any(|m| matches!(m, S2C::ClientMoved { id: moved, .. } if *moved == id)),
        "they were moved: {seen:?}"
    );
}

#[tokio::test]
async fn a_full_channel_needs_bypass() {
    let mut w = world("full").await;
    let full = w.ch["Full"];
    w.other.send(C2S::JoinChannel { channel: full, password: None }).await;
    moved(&mut w.user, w.other_id, full).await;
    w.mover.send(C2S::MoveMember { target: w.user_id, channel: full }).await;
    error(&mut w.mover).await;
    stayed(&mut w.user, w.user_id).await;
    w.moder.send(C2S::MoveMember { target: w.user_id, channel: full }).await;
    moved(&mut w.user, w.user_id, full).await;
    w.task.abort();
}

#[tokio::test]
async fn not_into_a_category() {
    let mut w = world("category").await;
    w.moder.send(C2S::MoveMember { target: w.user_id, channel: w.ch["Teams"] }).await;
    error(&mut w.moder).await;
    stayed(&mut w.user, w.user_id).await;
    w.moder.send(C2S::MoveMember { target: w.user_id, channel: w.ch["Red"] }).await;
    moved(&mut w.user, w.user_id, w.ch["Red"]).await;
    w.task.abort();
}

#[tokio::test]
async fn into_a_lobby_opens_a_room_for_them() {
    let mut w = world("lobby").await;
    let (rooms, user_id) = (w.ch["Rooms"], w.user_id);
    w.moder.send(C2S::MoveMember { target: user_id, channel: rooms }).await;
    let mut lists = Vec::new();
    let room = loop {
        match w.user.recv().await {
            S2C::Channels(l) => lists.push(l),
            S2C::ClientMoved { id, channel } if id == user_id => break channel,
            _ => {}
        }
    };
    assert_ne!(room, rooms, "nobody stays in a lobby");
    lists.extend(w.user.sync().await.into_iter().filter_map(|m| if let S2C::Channels(l) = m { Some(l) } else { None }));
    let made = lists.iter().rev().find_map(|l| l.iter().find(|c| c.id == room)).expect("the room is listed");
    assert!(made.parent == Some(rooms) && made.temporary, "a room under the lobby: {made:?}");
    w.task.abort();
}

#[tokio::test]
async fn needs_move_members_in_the_destination() {
    let mut w = world("dest").await;
    let (afk, den) = (w.ch["AFK"], w.ch["Den"]);
    let deny =
        C2S::SetOverride { channel: afk, role: w.movers, allow: Perms::NONE, deny: Perms::of(&[Perm::MoveMembers]) };
    w.owner.send(deny).await;
    w.owner.sync().await;
    w.mover.sync().await;
    w.mover.send(C2S::MoveMember { target: w.user_id, channel: afk }).await;
    error(&mut w.mover).await;
    stayed(&mut w.user, w.user_id).await;
    w.mover.send(C2S::MoveMember { target: w.user_id, channel: den }).await;
    moved(&mut w.user, w.user_id, den).await;
    w.task.abort();
}

#[tokio::test]
async fn needs_move_members_where_they_are() {
    let mut w = world("source").await;
    let (lobby, afk, den) = (w.ch["Lobby"], w.ch["AFK"], w.ch["Den"]);
    let deny =
        C2S::SetOverride { channel: lobby, role: w.movers, allow: Perms::NONE, deny: Perms::of(&[Perm::MoveMembers]) };
    w.owner.send(deny).await;
    w.owner.sync().await;
    w.mover.sync().await;
    w.mover.send(C2S::MoveMember { target: w.user_id, channel: den }).await;
    error(&mut w.mover).await;
    stayed(&mut w.user, w.user_id).await;
    w.user.send(C2S::JoinChannel { channel: afk, password: None }).await;
    moved(&mut w.user, w.user_id, afk).await;
    w.mover.send(C2S::MoveMember { target: w.user_id, channel: den }).await;
    moved(&mut w.user, w.user_id, den).await;
    w.task.abort();
}

#[tokio::test]
async fn not_people_you_cannot_see() {
    let mut w = world("unseen").await;
    let (vault, lobby, afk) = (w.ch["Vault"], w.ch["Lobby"], w.ch["AFK"]);
    let roles = w.owner.change_roles(RoleChange::Create { name: "Vip".into() }).await;
    let vips = roles.ranked.last().unwrap().id;
    w.owner.change_roles(assign("user", vips, true)).await;
    w.owner
        .send(C2S::SetOverride { channel: vault, role: vips, allow: Perms::of(&[Perm::View]), deny: Perms::NONE })
        .await;
    w.owner.sync().await;
    w.user.sync().await;
    w.user.send(C2S::JoinChannel { channel: vault, password: None }).await;
    moved(&mut w.user, w.user_id, vault).await;
    w.moder.sync().await;
    w.moder.send(C2S::MoveMember { target: w.user_id, channel: afk }).await;
    error(&mut w.moder).await;
    stayed(&mut w.user, w.user_id).await;
    w.user.send(C2S::JoinChannel { channel: lobby, password: None }).await;
    moved(&mut w.user, w.user_id, lobby).await;
    w.moder.sync().await;
    w.moder.send(C2S::MoveMember { target: w.user_id, channel: afk }).await;
    moved(&mut w.user, w.user_id, afk).await;
    w.task.abort();
}

#[tokio::test]
async fn moving_the_last_one_out_of_a_temporary_channel_deletes_it() {
    let mut w = world("temporary").await;
    let (user_id, afk) = (w.user_id, w.ch["AFK"]);
    let hut = C2S::CreateChannel { parent: None, settings: settings("Hut"), temporary: true, kind: ChannelKind::Voice };
    w.user.send(hut).await;
    let S2C::ClientMoved { channel: hut, .. } =
        w.user.until(|m| matches!(m, S2C::ClientMoved { id, .. } if *id == user_id)).await
    else {
        unreachable!()
    };
    w.moder.sync().await;
    w.moder.send(C2S::MoveMember { target: user_id, channel: afk }).await;
    moved(&mut w.user, user_id, afk).await;
    w.other.until(|m| matches!(m, S2C::Channels(l) if !l.iter().any(|c| c.id == hut))).await;
    w.task.abort();
}
