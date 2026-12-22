//! Who may do what, checked on random servers against the rules said one
//! permission at a time.
//!
//! The owner may do everything. In a channel, the closest one on the way up
//! that sets a permission for any role someone holds decides it, and there an
//! allow beats a deny. If none does, holding a role that grants it is enough.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use fastrand::Rng;
use serde::{Deserialize, Serialize};
use t7_proto::perms::*;
use t7_proto::{ChannelId, ChannelInfo, ChannelKind, Identity};

const DJ: RoleId = RoleId(7);
const ROLES: [RoleId; 4] = [RoleId::EVERYONE, RoleId::ADMIN, RoleId::MODERATOR, DJ];
const OWNER: Identity = Identity([0; 32]);
const PEOPLE: [Identity; 5] = [OWNER, Identity([1; 32]), Identity([2; 32]), Identity([3; 32]), Identity([4; 32])];

#[derive(Clone)]
struct Channel {
    parent: Option<ChannelId>,
    says: BTreeMap<RoleId, [Setting; 14]>,
    moderators: Vec<Identity>,
    /// The connection that owns it, if it is temporary.
    room_of: Option<u32>,
}

#[derive(Clone)]
struct World {
    grants: BTreeMap<RoleId, [bool; 14]>,
    /// Highest first.
    order: Vec<RoleId>,
    given: BTreeMap<Identity, BTreeSet<RoleId>>,
    channels: BTreeMap<ChannelId, Channel>,
}

fn listed(who: Subject, path: &[&Channel]) -> bool {
    path.iter().any(|c| c.moderators.contains(&who.identity))
}

fn owns_room(who: Subject, path: &[&Channel]) -> bool {
    path.iter().any(|c| c.room_of == Some(who.client))
}

impl World {
    fn random(rng: &mut Rng) -> World {
        let grants = ROLES.map(|role| (role, std::array::from_fn(|_| rng.bool()))).into();
        let mut order = ROLES[1..].to_vec();
        rng.shuffle(&mut order);
        let given = PEOPLE[1..].iter().map(|&who| (who, ROLES[1..].iter().copied().filter(|_| rng.bool()).collect()));
        let given = given.filter(|(_, held): &(_, BTreeSet<_>)| !held.is_empty()).collect();
        let channels = (1..=6).map(|id| {
            let quiet = rng.u8(2..9);
            let says = ROLES.map(|role| {
                let says = std::array::from_fn(|_| match rng.u8(..quiet) {
                    0 => Setting::Allow,
                    1 => Setting::Deny,
                    _ => Setting::Inherit,
                });
                (role, says)
            });
            let channel = Channel {
                parent: Some(rng.u32(..id)).filter(|&p| p != 0),
                says: says.into(),
                moderators: PEOPLE[1..].iter().copied().filter(|_| rng.u8(..5) == 0).collect(),
                room_of: (rng.u8(..3) == 0).then(|| rng.u32(..10)),
            };
            (id, channel)
        });
        World { grants, order, given, channels: channels.collect() }
    }

    fn path(&self, id: ChannelId) -> Vec<&Channel> {
        let above = |c: &&Channel| c.parent.map(|p| &self.channels[&p]);
        std::iter::successors(self.channels.get(&id), above).collect()
    }

    fn held(&self, who: Subject, path: &[&Channel]) -> BTreeSet<RoleId> {
        let mut held = self.given.get(&who.identity).cloned().unwrap_or_default();
        held.insert(RoleId::EVERYONE);
        if listed(who, path) || owns_room(who, path) {
            held.insert(RoleId::MODERATOR);
        }
        held
    }

    fn holders_may(&self, held: &BTreeSet<RoleId>, perm: Perm, path: &[&Channel]) -> bool {
        for channel in path {
            let says: Vec<Setting> = held.iter().map(|r| channel.says[r][perm as usize]).collect();
            if says.contains(&Setting::Allow) {
                return true;
            }
            if says.contains(&Setting::Deny) {
                return false;
            }
        }
        held.iter().any(|r| self.grants[r][perm as usize])
    }

    fn may(&self, who: Subject, perm: Perm, path: &[&Channel]) -> bool {
        who.identity == OWNER
            || perm == Perm::ManageChannels && owns_room(who, path)
            || self.holders_may(&self.held(who, path), perm, path)
    }

    /// The owner, then the roles in order, then a room's owner in it, then the rest.
    fn rank(&self, who: Subject, path: &[&Channel]) -> (usize, bool) {
        if who.identity == OWNER {
            return (usize::MAX, false);
        }
        let mut held = self.given.get(&who.identity).cloned().unwrap_or_default();
        held.extend(listed(who, path).then_some(RoleId::MODERATOR));
        let height = self.order.iter().rev().zip(1..).filter(|(r, _)| held.contains(r)).map(|(_, h)| h).max();
        (height.unwrap_or(0), height.is_none() && owns_room(who, path))
    }

    fn roles(&self) -> Roles {
        let perms = |role: &RoleId| {
            Perms::of(&Perm::ALL.into_iter().filter(|&p| self.grants[role][p as usize]).collect::<Vec<_>>())
        };
        let ranked = self.order.iter().map(|r| Role { id: *r, name: format!("role {}", r.0), perms: perms(r) });
        let member = |held: &BTreeSet<RoleId>| Member { nickname: "x".into(), roles: held.iter().copied().collect() };
        Roles {
            owner: Some(OWNER),
            ranked: ranked.collect(),
            everyone: perms(&RoleId::EVERYONE),
            members: self.given.iter().map(|(who, held)| (*who, member(held))).collect(),
        }
    }

    fn infos(&self) -> Tree {
        let info = |(&id, c): (&ChannelId, &Channel)| {
            let overrides = c.says.iter().map(|(&role, says)| {
                let mut o = Override::inheriting(role);
                for p in Perm::ALL {
                    o.set(p, says[p as usize]);
                }
                assert!(Perm::ALL.into_iter().all(|p| o.get(p) == says[p as usize]));
                let of = |setting| {
                    Perms::of(
                        &Perm::ALL
                            .map(|p| (p, says[p as usize]))
                            .into_iter()
                            .filter(|(_, s)| *s == setting)
                            .map(|(p, _)| p)
                            .collect::<Vec<_>>(),
                    )
                };
                assert_eq!(o, Override::allowing(role, of(Setting::Allow)).and_denying(of(Setting::Deny)));
                o
            });
            let info = ChannelInfo {
                id,
                parent: c.parent,
                name: format!("c{id}"),
                topic: String::new(),
                max_clients: None,
                order: 0,
                temporary: c.room_of.is_some(),
                has_password: false,
                default: false,
                owner: c.room_of,
                moderators: c.moderators.clone(),
                kind: ChannelKind::Voice,
                overrides: overrides.filter(|o| !o.is_empty()).collect(),
            };
            (id, info)
        };
        Tree(self.channels.iter().map(info).collect())
    }
}

struct Tree(BTreeMap<ChannelId, ChannelInfo>);

impl ChannelTree for Tree {
    fn channel(&self, id: ChannelId) -> Option<&ChannelInfo> {
        self.0.get(&id)
    }
    fn channels(&self) -> impl Iterator<Item = &ChannelInfo> {
        self.0.values()
    }
}

fn those(may: impl Fn(Perm) -> bool) -> Perms {
    Perms::of(&Perm::ALL.into_iter().filter(|&p| may(p)).collect::<Vec<_>>())
}

#[test]
fn everyone_may_do_what_the_rules_say() {
    let mut every_member_views = HashSet::new();
    for seed in 0..80 {
        let world = World::random(&mut Rng::with_seed(seed));
        let (roles, tree) = (world.roles(), world.infos());
        let connections = PEOPLE.iter().flat_map(|&identity| (0..10).map(move |client| Subject { client, identity }));
        let scopes = || std::iter::once(Scope::Server).chain((1..=6).map(Scope::Channel));
        let path = |scope| match scope {
            Scope::Server => Vec::new(),
            Scope::Channel(id) => world.path(id),
        };
        let mut ranks = Vec::new();
        for who in connections {
            for scope in scopes() {
                let path = path(scope);
                let standing = roles.resolve(who, scope, &tree);
                let case = format!("seed {seed}: {who:?} in {scope:?}");
                assert_eq!(standing.perms, those(|p| world.may(who, p, &path)), "{case}");
                let renames = !path.is_empty() && (listed(who, &path) || world.may(who, Perm::ManageChannels, &path));
                assert_eq!(standing.rename, renames, "{case} renames");
                ranks.push((world.rank(who, &path), standing.rank, case));
            }

            let resolved = roles.permissions(who, &tree);
            assert_eq!(resolved.server, those(|p| world.may(who, p, &[])));
            for id in 1..=7 {
                let path = world.path(id);
                let shown =
                    |i| [Perm::View, Perm::ManageChannels].into_iter().any(|p: Perm| world.may(who, p, &path[i..]));
                let sees = !path.is_empty() && (0..path.len()).all(shown);
                assert_eq!(resolved.sees(id), sees, "seed {seed}: {who:?} sees {id}");
                for perm in Perm::ALL {
                    assert_eq!(resolved.may_in(id, perm), sees && world.may(who, perm, &path));
                }
            }
        }
        // Whoever outranks someone does so whatever numbers stand for it.
        for (i, (rank, given, case)) in ranks.iter().enumerate().step_by(3) {
            for (other, other_given, other_case) in ranks[i..].iter().step_by(7) {
                let order: Ordering = rank.cmp(other);
                assert_eq!(given.cmp(other_given), order, "{case} and {other_case}");
            }
        }
        for (position, role) in world.order.iter().enumerate() {
            assert_eq!(roles.height(*role), roles.height_at(position));
            let held: BTreeSet<RoleId> = [RoleId::EVERYONE, *role].into();
            for id in 1..=6 {
                let mut unset = world.clone();
                unset.channels.get_mut(&id).unwrap().says.insert(*role, [Setting::Inherit; 14]);
                let theirs = those(|p| unset.holders_may(&held, p, &unset.path(id)));
                assert_eq!(roles.inherited(*role, &tree.0[&id], &tree), theirs, "seed {seed}: {role:?} in {id}");
            }
        }
        for id in 1..=7 {
            let path = world.path(id);
            let everyone = [RoleId::EVERYONE].into();
            let theirs = those(|p| world.holders_may(&everyone, p, &path));
            assert_eq!(roles.everyone_in(id, &tree), theirs, "seed {seed}: Everyone in {id}");
            // Every combination of roles, seeing the channel and those above it.
            let views = !path.is_empty()
                && (0..8).all(|mask| {
                    let mut held: BTreeSet<_> = (0..3).filter(|i| mask >> i & 1 == 1).map(|i| ROLES[i + 1]).collect();
                    held.insert(RoleId::EVERYONE);
                    (0..path.len()).all(|i| world.holders_may(&held, Perm::View, &path[i..]))
                });
            assert_eq!(roles.every_member_views(id, &tree), views, "seed {seed}: every member views {id}");
            every_member_views.insert(views && path.len() > 1);
        }
        for who in PEOPLE {
            let highest = world.order.iter().find(|r| world.given.get(&who).is_some_and(|held| held.contains(r)));
            let title = highest.map(|r| format!("role {}", r.0));
            assert_eq!(roles.title(who), if who == OWNER { Some("Owner".into()) } else { title });
        }
    }
    assert_eq!(every_member_views.len(), 2, "some channels below others are for everyone and some aren't");
}

/// Files name each permission; the wire has a bit for each and may bring ones
/// this version doesn't know.
#[test]
fn permissions_read_back_from_files_and_the_wire() {
    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct File {
        perms: Perms,
    }
    let known = u16::MAX >> (16 - Perm::ALL.len());
    for bits in 0..=u16::MAX {
        let perms: Perms = postcard::from_bytes(&postcard::to_stdvec(&bits).unwrap()).unwrap();
        assert_eq!(perms, those(|p| bits >> (p as u16) & 1 == 1));
        assert_eq!(postcard::to_stdvec(&perms).unwrap(), postcard::to_stdvec(&(bits & known)).unwrap());
        if bits <= known && bits % 61 == 0 {
            let names: Vec<_> = Perm::ALL.into_iter().filter(|&p| perms.has(p)).map(Perm::key).collect();
            let text = toml::to_string(&File { perms }).unwrap();
            assert_eq!(text.trim(), format!("perms = {names:?}"));
            assert_eq!(toml::from_str::<File>(&text).unwrap(), File { perms });
        }
    }
}
