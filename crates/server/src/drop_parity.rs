#[allow(dead_code, reason = "the client also uses what this test does not")]
#[path = "../../client/src/channel_drop.rs"]
mod channel_drop;

use std::collections::HashMap;

use channel_drop::{Outcome, Refusal, Zone, drop_target};
use t7_proto::{ChannelId, ChannelInfo, ChannelKind, ChannelSettings, PasswordChange};

use crate::channels::{ChannelError, Channels};
use crate::config::Config;

fn tree() -> Channels {
    let cfg: Config = toml::from_str(
        r#"
        [[channels]]
        name = "Lobby"
        default = true
        [[channels]]
        name = "Gaming"
          [[channels.children]]
          name = "Squad"
            [[channels.children.children]]
            name = "Duo"
          [[channels.children]]
          name = "Lobby"
        [[channels]]
        name = "Rooms"
        kind = "lobby"
        [[channels]]
        name = "Teams"
        kind = "category"
          [[channels.children]]
          name = "Red"
          [[channels.children]]
          name = "Blue"
        [[channels]]
        name = "AFK"
        [[channels]]
        name = "Stage"
        kind = "lobby"
        [[channels]]
        name = "Vault"
          [[channels.overrides]]
          role = 0
          deny = ["view"]
          [[channels.children]]
          name = "Safe"
        "#,
    )
    .unwrap();
    let mut channels = Channels::from_config(&cfg.channels).unwrap();
    let id = |c: &Channels, name: &str| c.ids_in_order().into_iter().find(|&i| c.get(i).unwrap().name == name);
    let settings = |name: &str| ChannelSettings {
        name: name.into(),
        topic: String::new(),
        max_clients: None,
        password: PasswordChange::Keep,
    };
    for (parent, name) in [(Some("Rooms"), "Mine"), (Some("AFK"), "Den"), (None, "Party"), (Some("Party"), "Corner")] {
        let parent = parent.map(|p| id(&channels, p).unwrap());
        channels.create(parent, &settings(name), true, ChannelKind::Voice, 1).unwrap();
    }
    channels
}

fn infos(channels: &Channels) -> HashMap<ChannelId, ChannelInfo> {
    channels.ids_in_order().into_iter().map(|id| (id, channels.get(id).unwrap().clone())).collect()
}

fn siblings(channels: &Channels, parent: Option<ChannelId>) -> Vec<ChannelId> {
    let mut kids: Vec<&ChannelInfo> = channels
        .ids_in_order()
        .into_iter()
        .map(|id| channels.get(id).unwrap())
        .filter(|c| c.parent == parent)
        .collect();
    kids.sort_by_key(|c| (c.order, c.id));
    kids.into_iter().map(|c| c.id).collect()
}

fn same(refusal: Refusal, error: ChannelError) -> bool {
    matches!(
        (refusal, error),
        (Refusal::CategoryPlacement, ChannelError::CategoryPlacement)
            | (Refusal::IntoItself, ChannelError::IntoItself)
            | (Refusal::PermanentUnderTemporary, ChannelError::PermanentUnderTemporary)
            | (Refusal::TooDeep, ChannelError::TooDeep)
            | (Refusal::HidesDefault, ChannelError::HidesDefault)
            | (Refusal::NameTaken, ChannelError::NameTaken)
    )
}

#[test]
fn every_drop_matches_the_server() {
    let start = tree();
    let before = infos(&start);
    let ids = start.ids_in_order();
    for &dragged in &ids {
        for &hovered in &ids {
            for zone in [Zone::Before, Zone::Into, Zone::After] {
                let case = format!("{} on {zone:?} {}", before[&dragged].name, before[&hovered].name);
                let mut server = tree();
                match drop_target(&before, dragged, hovered, zone) {
                    Outcome::Move(to) => {
                        server.move_to(dragged, to.parent, to.position).unwrap_or_else(|e| panic!("{case}: {e:?}"));
                        let row = siblings(&server, to.parent);
                        let at = row.iter().position(|&s| s == dragged).unwrap();
                        let next_to = match zone {
                            Zone::Before => row.get(at + 1),
                            Zone::After => at.checked_sub(1).and_then(|i| row.get(i)),
                            Zone::Into => {
                                assert_eq!(server.get(dragged).unwrap().parent, Some(hovered), "{case}");
                                assert_eq!(row.last(), Some(&dragged), "{case} lands last in it");
                                continue;
                            }
                        };
                        assert_eq!(next_to, Some(&hovered), "{case} lands beside it");
                    }
                    Outcome::NotAllowed(refusal) => {
                        let parent = if zone == Zone::Into { Some(hovered) } else { before[&hovered].parent };
                        let err = server.move_to(dragged, parent, 0).expect_err(&case);
                        assert!(same(refusal, err), "{case}: client {refusal:?}, server {err:?}");
                    }
                    Outcome::Nothing => {
                        if zone == Zone::Into && dragged != hovered {
                            let last = siblings(&start, Some(hovered)).last() == Some(&dragged);
                            assert!(last, "{case} does nothing only where it already is");
                        } else if dragged != hovered {
                            let row = siblings(&start, before[&hovered].parent);
                            let [d, h] = [dragged, hovered].map(|c| row.iter().position(|&s| s == c));
                            let beside = match zone {
                                Zone::Before => d.zip(h).is_some_and(|(d, h)| d + 1 == h),
                                _ => d.zip(h).is_some_and(|(d, h)| h + 1 == d),
                            };
                            assert!(beside, "{case} does nothing only where it already is");
                        }
                    }
                }
            }
        }
    }
}
