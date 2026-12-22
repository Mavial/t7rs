//! What a server makes of the files it starts from: the config's channels,
//! and data files that were edited by hand or written by an older version.

use std::path::Path;
use std::time::Duration;

use t7_proto::perms::{Perm, Perms, RoleChange, RoleId, Roles};
use t7_proto::*;
use t7_server::config::DEFAULT_CONFIG;

use crate::harness::{HOME, TestClient, claim, data_dir, key, start, start_in};

/// Why a server doesn't start with this config and these files.
async fn refusal(config: &str, dir: &Path) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = toml::from_str(config).unwrap();
    let served = tokio::time::timeout(Duration::from_secs(5), t7_server::serve(listener, &config, Some(dir))).await;
    served.expect("it started").unwrap_err().to_string()
}

#[tokio::test]
async fn channels_that_break_the_rules_stop_the_server() {
    const TWINS: &str = r#"
        [[channels]]
        name = "Lobby"
        file_key = "0123456789abcdef0123456789abcdef"
        [[channels]]
        name = "Twin"
        file_key = "0123456789abcdef0123456789abcdef"
    "#;
    let lobby_with = |line: &str| format!("[[channels]]\nname = \"Lobby\"\n{line}");
    let cases = [
        (
            lobby_with("[[channels.children]]\nname = \"Inner\"\nkind = \"category\""),
            "Inner: categories can only be at the top level",
        ),
        (
            lobby_with(
                "[[channels.children]]\nname = \"Squad\"\n\
                 [[channels.children.children]]\nname = \"Deep\"\nkind = \"lobby\"",
            ),
            "Deep: channels can be nested at most 3 levels deep",
        ),
        (lobby_with("kind = \"lobby\"\nmax_clients = 3"), "Lobby: lobbies can't be temporary or have a password"),
        (lobby_with("kind = \"category\"\npassword = \"pw\""), "Lobby: categories can't be temporary or have a pass"),
        (lobby_with("kind = \"category\"\ndefault = true"), "Lobby: a category can't be the default channel"),
        (
            lobby_with("[[channels.overrides]]\nrole = 0\ndeny = [\"view\"]"),
            "Lobby: everyone must be able to see the default channel",
        ),
        (lobby_with("file_key = \"../secrets\""), "Lobby: invalid file_key"),
        (lobby_with("file_key = \"../3456789abcdef0123456789abcdef.\""), "Lobby: invalid file_key"),
        (lobby_with("file_key = \"0123456789abcdef\""), "Lobby: invalid file_key"),
        (TWINS.into(), "Twin: duplicate file_key"),
    ];
    let dir = data_dir("bad-channels");
    for (channels, why) in cases {
        let _ = std::fs::remove_file(dir.join("channels.toml"));
        let said = refusal(&channels, &dir).await;
        assert!(said.contains("invalid channels in the config") && said.contains(why), "{said}\nfor {channels}");
        std::fs::write(dir.join("channels.toml"), &channels).unwrap();
        let said = refusal(DEFAULT_CONFIG, &dir).await;
        assert!(said.contains("channels.toml") && said.contains(why), "{said}\nfor {channels}");
    }
}

#[tokio::test]
async fn people_always_have_a_voice_channel_to_land_in() {
    let named = |name: &str, kind: &str| format!("[[channels]]\nname = \"{name}\"\nkind = \"{kind}\"\n");
    let cases = [
        (String::new(), "Lobby"),
        (named("Games", "category"), "Lobby"),
        (named("Rooms", "lobby") + &named("Hangout", "voice"), "Hangout"),
        (named("Hangout", "voice") + &named("Quiet", "voice") + "default = true", "Quiet"),
    ];
    for (config, lands_in) in cases {
        let (_, welcome) = TestClient::connect(start(&config).await, "ana", None).await;
        let S2C::Welcome { your_id, channels, clients, .. } = welcome else { panic!("{welcome:?}") };
        let at = clients.iter().find(|c| c.id == your_id).unwrap().channel;
        let at = channels.iter().find(|c| c.id == at).unwrap();
        assert_eq!((at.name.as_str(), at.default, at.kind), (lands_in, true, ChannelKind::Voice), "{config}");
    }
}

/// `roles.toml` with a Moderator role, and `more` at its end.
fn roles_file(more: &str) -> String {
    format!("next_id = 3\neveryone = [\"view\"]\n\n[[roles]]\nid = 2\nname = \"Moderator\"\nperms = []\n{more}\n")
}

#[tokio::test]
async fn files_the_server_cant_trust_stop_it() {
    let role = |id: u32| format!("[[roles]]\nid = {id}\nname = \"Twin\"\nperms = []");
    let cases = [
        ("roles.toml", roles_file(&role(2)), "role id 2 is taken"),
        ("roles.toml", roles_file(&role(0)), "role id 0 is taken"),
        ("roles.toml", roles_file("").replace("id = 2", "id = 5"), "the Moderator role (id 2) is missing"),
        ("roles.toml", roles_file("").replace("\"view\"", ""), "everyone = [...] needs \"view\""),
        ("roles.toml", roles_file("").replace("view", "fly"), "unknown permission \"fly\""),
        ("bans.toml", "bans = \"nobody\"".into(), "bans.toml"),
        ("tls_cert.der", "not a certificate".into(), "delete tls_cert.der and tls_key.der"),
    ];
    for (file, text, why) in cases {
        let dir = data_dir("bad-files");
        std::fs::write(dir.join("tls_key.der"), "not a key").unwrap();
        std::fs::write(dir.join(file), &text).unwrap();
        let said = refusal(DEFAULT_CONFIG, &dir).await;
        assert!(said.contains(why), "{said}\nfor {file}: {text}");
    }
}

/// Starts a server in `dir`, and returns the roles its owner sees.
async fn roles_in(dir: &Path) -> (Roles, TestClient, tokio::task::JoinHandle<()>) {
    let (addr, task) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
    let (mut owner, _) = TestClient::connect(addr, "admin", None).await;
    let S2C::Roles(roles) = owner.until(|m| matches!(m, S2C::Roles(_))).await else { unreachable!() };
    (roles, owner, task)
}

#[tokio::test]
async fn roles_that_are_gone_are_taken_from_whoever_was_given_them() {
    let dir = data_dir("hand-edited-members");
    let member = |nick: &str, roles: &str| {
        format!("[members.{}]\nnickname = \"{nick}\"\nroles = {roles}\n", key(nick).identity().to_hex())
    };
    let owner = format!("owner = \"{}\"\n", key("admin").identity().to_hex());
    let members = member("bob", "[2, 7, 2]") + &member("eve", "[7]");
    std::fs::write(dir.join("roles.toml"), owner + &roles_file(&members)).unwrap();
    let (roles, _, task) = roles_in(&dir).await;
    assert_eq!(roles.members[&key("bob").identity()].roles, [RoleId::MODERATOR]);
    assert!(!roles.members.contains_key(&key("eve").identity()), "she has no role left");
    task.abort();
}

#[tokio::test]
async fn a_role_added_by_hand_keeps_its_id_to_itself() {
    let dir = data_dir("hand-added-role");
    let owner = format!("owner = \"{}\"\n", key("admin").identity().to_hex());
    let added = "[[roles]]\nid = 7\nname = \"DJ\"\nperms = []";
    std::fs::write(dir.join("roles.toml"), owner + &roles_file(added)).unwrap();
    let (_, mut owner, task) = roles_in(&dir).await;
    let roles = owner.change_roles(RoleChange::Create { name: "Coach".into() }).await;
    let ids: Vec<(u32, &str)> = roles.ranked.iter().map(|r| (r.id.0, r.name.as_str())).collect();
    assert_eq!(ids, [(2, "Moderator"), (7, "DJ"), (8, "Coach")]);
    task.abort();
}

#[tokio::test]
async fn admins_get_the_permissions_an_update_adds_once() {
    let dir = data_dir("new-permissions");
    let (addr, task) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
    let (mut owner, _, _) = claim(addr, &dir, HOME).await;
    let only_ban = RoleChange::SetPermissions { id: RoleId::ADMIN, perms: Perms::of(&[Perm::Ban]) };
    owner.change_roles(only_ban.clone()).await;
    owner.sync().await;
    task.abort();

    // As a version without Manage messages saved it.
    let file = dir.join("roles.toml");
    let saved = std::fs::read_to_string(&file).unwrap();
    let older: Vec<&str> = saved.lines().filter(|l| !l.starts_with("known_permissions")).collect();
    assert_eq!(older.len() + 1, saved.lines().count());
    std::fs::write(&file, older.join("\n").replace(", \"manage_messages\"", "")).unwrap();

    let perms = |roles: &Roles, id| roles.role(id).unwrap().perms;
    let (roles, mut owner, task) = roles_in(&dir).await;
    assert_eq!(perms(&roles, RoleId::ADMIN), Perms::of(&[Perm::Ban, Perm::ManageMessages]));
    let moderator = perms(&Roles::default(), RoleId::MODERATOR);
    assert_eq!(perms(&roles, RoleId::MODERATOR), moderator, "a new server's moderators don't have it either");

    owner.change_roles(only_ban).await;
    owner.sync().await;
    task.abort();
    let (roles, _, task) = roles_in(&dir).await;
    assert_eq!(perms(&roles, RoleId::ADMIN), Perms::of(&[Perm::Ban]), "it was taken away on purpose");
    task.abort();
}
