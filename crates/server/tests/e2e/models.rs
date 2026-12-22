//! Long runs of random admin work over the wire, checked after every step
//! against a small model of the rules.
//!
//! A model does what each request asks without checking anything, then lists
//! the rules its new state breaks. The server has to refuse exactly the
//! requests that break one, name one of the rules they break, and leave
//! everything as it was. The seeds are fixed, so a failure repeats.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;

use fastrand::Rng;
use t7_proto::model::ServerView;
use t7_proto::perms::{Member, Override, Perm, Perms, Role, RoleChange, RoleId, Roles};
use t7_proto::*;
use t7_server::config::DEFAULT_CONFIG;

use crate::harness::{DataDir, HOME, TestClient, claim, data_dir, id_of, key, overrides_in, set, start_in};

/// Channels to create, or rooms to open, on one connection before the server
/// slows it down.
const CREATIONS_PER_CONNECTION: u32 = 8;

#[derive(Debug, Clone, PartialEq)]
struct Person {
    id: ClientId,
    nick: &'static str,
    owner: bool,
    channel: ChannelId,
    since: u64,
}

/// The channel tree and who is where.
#[derive(Debug, Clone)]
struct World {
    /// Siblings in the order they are shown.
    channels: Vec<ChannelInfo>,
    passwords: BTreeMap<ChannelId, String>,
    people: Vec<Person>,
    clock: u64,
}

impl World {
    fn get(&self, id: ChannelId) -> Option<&ChannelInfo> {
        self.channels.iter().find(|c| c.id == id)
    }

    fn edit(&mut self, id: ChannelId, change: impl FnOnce(&mut ChannelInfo)) {
        change(self.channels.iter_mut().find(|c| c.id == id).expect("it exists"));
    }

    fn default(&self) -> Option<&ChannelInfo> {
        self.channels.iter().find(|c| c.default)
    }

    /// The channel and those above it, or `None` when it is inside itself.
    fn path(&self, id: ChannelId) -> Option<Vec<&ChannelInfo>> {
        let mut path = vec![self.get(id)?];
        while let Some(parent) = path.last()?.parent {
            path.push(self.get(parent)?);
            if path.len() > self.channels.len() {
                return None;
            }
        }
        Some(path)
    }

    fn below(&self, id: ChannelId) -> Vec<ChannelId> {
        let inside = |c: &&ChannelInfo| self.path(c.id).is_some_and(|p| p.iter().any(|up| up.id == id));
        self.channels.iter().filter(inside).map(|c| c.id).collect()
    }

    /// Nobody here but the owner has a role.
    fn sees(&self, who: &Person, id: ChannelId) -> bool {
        let shown = |c: &ChannelInfo| {
            let everyone = c.overrides.iter().find(|o| o.role == RoleId::EVERYONE);
            everyone.is_none_or(|o| !o.deny().has(Perm::View))
        };
        who.owner || self.path(id).is_some_and(|p| p.into_iter().all(shown))
    }

    fn count_in(&self, id: ChannelId) -> usize {
        self.people.iter().filter(|p| p.channel == id).count()
    }

    fn place(&mut self, who: ClientId, channel: ChannelId) {
        self.clock += 1;
        let person = self.people.iter_mut().find(|p| p.id == who).expect("they are online");
        (person.channel, person.since) = (channel, self.clock);
    }

    /// Does what `who` asks, unchecked. A channel this makes looks like `made`
    /// where the server chooses. Returns the reasons to refuse.
    fn ask(&mut self, who: ClientId, msg: &C2S, made: Option<&ChannelInfo>) -> Vec<&'static str> {
        let person = self.people.iter().find(|p| p.id == who).expect("they are online").clone();
        let named: Vec<ChannelId> = match msg {
            C2S::CreateChannel { parent, .. } => parent.iter().copied().collect(),
            C2S::MoveChannel { id, parent, .. } => parent.iter().copied().chain([*id]).collect(),
            C2S::EditChannel { id, .. } | C2S::DeleteChannel { id } | C2S::SetDefaultChannel { id } => vec![*id],
            C2S::SetOverride { channel, .. } | C2S::SetModerator { channel, .. } | C2S::JoinChannel { channel, .. } => {
                vec![*channel]
            }
            other => panic!("not modelled: {other:?}"),
        };
        if named.iter().any(|&c| self.get(c).is_none() || !self.sees(&person, c)) {
            return vec!["channel does not exist"];
        }
        let id = made.map_or(ChannelId::MAX, |c| c.id);
        let mut refusals = Vec::new();
        match msg.clone() {
            C2S::CreateChannel { parent, settings, temporary, kind } => {
                self.channels.push(ChannelInfo {
                    temporary,
                    kind,
                    owner: temporary.then_some(who),
                    ..new_channel(id, parent)
                });
                self.set_up(id, settings);
                if kind == ChannelKind::Voice {
                    self.place(who, id);
                }
            }
            C2S::EditChannel { id, settings } => self.set_up(id, settings),
            C2S::MoveChannel { id, parent, position } => {
                let at = self.channels.iter().position(|c| c.id == id).expect("it exists");
                let moving = ChannelInfo { parent, ..self.channels.remove(at) };
                let next = self.channels.iter().enumerate().filter(|(_, c)| c.parent == parent);
                let at = next.map(|(i, _)| i).nth(position as usize).unwrap_or(self.channels.len());
                self.channels.insert(at, moving);
            }
            C2S::DeleteChannel { id } => {
                let gone = self.below(id);
                self.channels.retain(|c| !gone.contains(&c.id));
                if let Some(default) = self.default().map(|c| c.id) {
                    for p in self.people.clone().iter().filter(|p| gone.contains(&p.channel)) {
                        self.place(p.id, default);
                    }
                }
            }
            C2S::SetDefaultChannel { id } => self.channels.iter_mut().for_each(|c| c.default = c.id == id),
            C2S::SetOverride { channel, role, allow, deny } => self.edit(channel, |c| {
                let server_wide = Perms::of(&[Perm::Ban, Perm::ManageRoles]);
                let set = Override::allowing(role, allow.without(server_wide));
                let set = set.and_denying(deny.without(server_wide).without(allow));
                c.overrides.retain(|o| o.role != role);
                c.overrides.extend(Some(set).filter(|o| o.allow() != Perms::NONE || o.deny() != Perms::NONE));
                c.overrides.sort_by_key(|o| o.role);
            }),
            C2S::SetModerator { channel, identity, moderator } => self.edit(channel, |c| {
                if !moderator {
                    c.moderators.retain(|m| *m != identity);
                } else if !c.moderators.contains(&identity) {
                    c.moderators.push(identity);
                }
            }),
            C2S::JoinChannel { channel, password } => {
                let kind = self.get(channel).expect("checked").kind;
                let locked = self.passwords.get(&channel).is_some_and(|p| Some(p) != password.as_ref());
                let full = self.get(channel).expect("checked").max_clients;
                if kind == ChannelKind::Category {
                    refusals.push("a category can't be joined");
                }
                if locked && !person.owner {
                    refusals.push("password");
                }
                if full.is_some_and(|max| self.count_in(channel) >= max as usize) && !person.owner {
                    refusals.push("channel is full");
                }
                if kind == ChannelKind::Lobby {
                    let name = made.map_or_default(|c| c.name.clone());
                    self.channels.push(ChannelInfo {
                        name,
                        temporary: true,
                        owner: Some(who),
                        ..new_channel(id, Some(channel))
                    });
                }
                self.place(who, if kind == ChannelKind::Lobby { id } else { channel });
            }
            _ => unreachable!("matched above"),
        }
        refusals.extend(self.broken_rules());
        refusals
    }

    fn set_up(&mut self, id: ChannelId, settings: ChannelSettings) {
        match settings.password {
            PasswordChange::Set(p) if !p.is_empty() => drop(self.passwords.insert(id, p)),
            PasswordChange::Keep => {}
            _ => drop(self.passwords.remove(&id)),
        }
        let has_password = self.passwords.contains_key(&id);
        self.edit(id, |c| {
            c.name = settings.name.trim().into();
            c.topic = settings.topic.trim().into();
            c.max_clients = settings.max_clients;
            c.has_password = has_password;
        });
    }

    /// What the refusal of a request that led here may say.
    fn broken_rules(&self) -> Vec<&'static str> {
        let mut broken = Vec::new();
        let mut rule = |holds: bool, refusal| {
            if !holds {
                broken.push(refusal);
            }
        };
        for c in &self.channels {
            let twins = self.channels.iter().filter(|o| o.parent == c.parent && o.name.eq_ignore_ascii_case(&c.name));
            rule((1..=MAX_CHANNEL_NAME_LEN).contains(&c.name.chars().count()), "channel names need 1 to 40 characters");
            rule(twins.count() == 1, "a channel with that name already exists there");
            rule(c.topic.chars().count() <= MAX_CHANNEL_TOPIC_LEN, "topics can have at most 200 characters");
            rule(c.max_clients.is_none_or(|m| (1..=1000).contains(&m)), "the user limit must be between 1 and 1000");
            rule(c.kind != ChannelKind::Category || c.parent.is_none(), "categories can only be at the top level");
            rule(
                c.kind == ChannelKind::Voice || !(c.temporary || c.has_password || c.max_clients.is_some()),
                "can't be temporary or have a password or a user limit",
            );
            let Some(path) = self.path(c.id) else {
                rule(false, "a channel can't be moved inside itself");
                continue;
            };
            let levels = path.len() + usize::from(c.kind == ChannelKind::Lobby);
            rule(levels <= MAX_CHANNEL_DEPTH, "channels can be nested at most 3 levels deep");
            let in_a_temporary_one = path.iter().any(|up| up.temporary);
            rule(c.temporary || !in_a_temporary_one, "permanent channels can't go inside a temporary one");
            if c.default {
                rule(c.kind == ChannelKind::Voice, "can't be the default channel");
                let hidden = path.iter().any(|up| up.overrides.iter().any(|o| o.deny().has(Perm::View)));
                rule(!hidden, "everyone must be able to see the default channel");
            }
        }
        let default = self.default().is_some_and(|c| !c.temporary);
        rule(default, "the default channel can't be deleted or made temporary");
        broken
    }

    /// Nobody stays where they can't see. A temporary channel goes, with all
    /// the ones in it, once nobody is in any of them. Until then each belongs
    /// to whoever has been in it longest since its owner left.
    fn settle(&mut self) {
        let default = self.default().expect("there is always one").id;
        for p in self.people.clone() {
            if !self.sees(&p, p.channel) {
                self.place(p.id, default);
            }
        }
        let used = |id: ChannelId| self.below(id).iter().any(|&c| self.count_in(c) > 0);
        let empty = |c: &ChannelInfo| {
            let top = self.path(c.id).expect("rules hold").into_iter().rfind(|up| up.temporary);
            top.is_some_and(|top| !used(top.id))
        };
        let empty: Vec<ChannelId> = self.channels.iter().filter(|c| empty(c)).map(|c| c.id).collect();
        self.channels.retain(|c| !empty.contains(&c.id));
        let people = &self.people;
        for c in self.channels.iter_mut().filter(|c| c.temporary) {
            let inside = people.iter().filter(|p| p.channel == c.id);
            if !inside.clone().any(|p| Some(p.id) == c.owner) {
                c.owner = inside.min_by_key(|p| p.since).map(|p| p.id);
            }
        }
    }

    /// Someone arriving lands in the default channel, or where they can walk in.
    fn may_land(&self, who: &Person) -> bool {
        let open = |c: &ChannelInfo| {
            let room = c.max_clients.is_none_or(|max| self.count_in(c.id) < max as usize);
            c.kind == ChannelKind::Voice && !c.has_password && room && self.sees(who, c.id)
        };
        let (at, default) = (self.get(who.channel).expect("it exists"), self.default().expect("there is always one"));
        if open(default) || !self.channels.iter().any(open) { at.default } else { open(at) }
    }
}

fn new_channel(id: ChannelId, parent: Option<ChannelId>) -> ChannelInfo {
    ChannelInfo {
        id,
        parent,
        name: String::new(),
        topic: String::new(),
        max_clients: None,
        order: 0,
        temporary: false,
        has_password: false,
        default: false,
        owner: None,
        moderators: Vec::new(),
        kind: ChannelKind::Voice,
        overrides: Vec::new(),
    }
}

/// Depth first, siblings as they are shown, numbered from 0.
fn in_order(channels: &[ChannelInfo]) -> Vec<ChannelInfo> {
    fn walk(channels: &[ChannelInfo], parent: Option<ChannelId>, out: &mut Vec<ChannelInfo>) {
        let siblings = channels.iter().filter(|c| c.parent == parent);
        for (order, c) in siblings.enumerate() {
            out.push(ChannelInfo { order: order as u32, ..c.clone() });
            walk(channels, Some(c.id), out);
        }
    }
    let mut out = Vec::new();
    walk(channels, None, &mut out);
    out
}

/// The same from what the server sent, which orders siblings by number.
fn as_shown(list: &[ChannelInfo]) -> Vec<ChannelInfo> {
    let mut list = list.to_vec();
    list.sort_by_key(|c| c.order);
    in_order(&list)
}

/// A tree as a restart may bring it back: the same but for the ids.
fn without_ids(channels: &[ChannelInfo]) -> Vec<(usize, ChannelInfo)> {
    let parent = |id: ChannelId| channels.iter().find(|c| c.id == id).and_then(|c| c.parent);
    let depth = |c: &ChannelInfo| std::iter::successors(c.parent, |&p| parent(p)).count();
    channels.iter().map(|c| (depth(c), ChannelInfo { id: 0, parent: None, ..c.clone() })).collect()
}

const PEOPLE: [&str; 3] = ["admin", "ana", "a-nickname-of-32-characters-long"];

struct Seat {
    client: TestClient,
    id: ClientId,
    creations: u32,
    /// What its window would show, from what the server sent it.
    view: ServerView,
}

impl Seat {
    fn channels(&self) -> Vec<ChannelInfo> {
        self.view.tree().iter().map(|(_, id)| self.view.channels[id].clone()).collect()
    }
}

struct ChannelRun {
    rng: Rng,
    addr: SocketAddr,
    world: World,
    seats: Vec<Seat>,
    highest_id: ChannelId,
    /// Every reason the server had to refuse something.
    refusals: BTreeSet<&'static str>,
}

impl ChannelRun {
    async fn sit_down(&mut self, at: usize) {
        let nick = PEOPLE[at];
        let (client, welcome) = TestClient::connect(self.addr, nick, None).await;
        let S2C::Welcome { your_id: id, server, channels, clients, permissions, .. } = welcome else {
            panic!("{welcome:?}")
        };
        let view = ServerView::new(id, server, channels, clients, permissions);
        let me = view.me().expect("I am here");
        assert_eq!(me.nickname, nick);
        self.world.clock += 1;
        let person = Person { id, nick, owner: at == 0, channel: me.channel, since: self.world.clock };
        if !self.world.channels.is_empty() {
            assert!(self.world.may_land(&person), "{person:?} landed in the wrong channel of {:?}", self.world);
        }
        self.world.people.push(person);
        self.seats.insert(at, Seat { client, id, creations: 0, view });
    }

    async fn stand_up(&mut self, at: usize) {
        let mut seat = self.seats.remove(at);
        seat.client.send(C2S::Goodbye).await;
        seat.client.closed().await;
        self.world.people.retain(|p| p.id != seat.id);
        self.world.settle();
    }

    fn some_channel(&mut self) -> ChannelId {
        if self.rng.u8(..40) == 0 {
            return 9999;
        }
        self.world.channels[self.rng.usize(..self.world.channels.len())].id
    }

    fn some_settings(&mut self) -> ChannelSettings {
        let long = "x".repeat(MAX_CHANNEL_NAME_LEN);
        let too_long = format!("{long}x");
        let taken_room = format!("{}'s room", PEOPLE[2]);
        let names = [
            "Music",
            " music ",
            "Raid",
            "Den",
            "Duo",
            "Trio",
            "AFK",
            "Lobby",
            "ana's room",
            &taken_room,
            "",
            &long,
            &too_long,
        ];
        let topic = if self.rng.u8(..20) == 0 { "x".repeat(MAX_CHANNEL_TOPIC_LEN + 1) } else { " hi ".into() };
        let limits = [Some(0), Some(1), Some(2), Some(1000), Some(1001)];
        ChannelSettings {
            name: names[self.rng.usize(..names.len())].into(),
            topic,
            max_clients: limits.get(self.rng.usize(..20)).copied().flatten(),
            password: match self.rng.u8(..10) {
                0 => PasswordChange::Set("pw".into()),
                1 => PasswordChange::Set(String::new()),
                2 => PasswordChange::Remove,
                _ => PasswordChange::Keep,
            },
        }
    }

    /// Something for one of the seats to ask for.
    fn some_request(&mut self) -> (usize, C2S) {
        let parent = if self.rng.u8(..4) == 0 { None } else { Some(self.some_channel()) };
        let id = self.some_channel();
        let request = match self.rng.u8(..100) {
            0..25 => C2S::CreateChannel {
                parent,
                settings: self.some_settings(),
                temporary: self.rng.u8(..3) == 0,
                kind: [ChannelKind::Voice, ChannelKind::Voice, ChannelKind::Category, ChannelKind::Lobby]
                    [self.rng.usize(..4)],
            },
            25..35 => C2S::EditChannel { id, settings: self.some_settings() },
            35..55 => C2S::MoveChannel { id, parent, position: self.rng.u32(..4) },
            55..60 => C2S::DeleteChannel { id },
            60..65 => C2S::SetDefaultChannel { id },
            65..75 => {
                let some = [&[][..], &[Perm::View], &[Perm::Speak, Perm::Ban], &[Perm::ManageRoles]].map(Perms::of);
                C2S::SetOverride {
                    channel: id,
                    role: [RoleId::EVERYONE, RoleId::ADMIN][self.rng.usize(..2)],
                    allow: some[self.rng.usize(..4)],
                    deny: some[self.rng.usize(..4)],
                }
            }
            75..80 => C2S::SetModerator {
                channel: id,
                identity: key(["mod", "helper"][self.rng.usize(..2)]).identity(),
                moderator: self.rng.bool(),
            },
            _ => {
                let at = self.rng.usize(..self.seats.len());
                let here = self.world.people.iter().find(|p| p.id == self.seats[at].id).expect("seated").channel;
                let channel = if id == here { 9999 } else { id };
                let password = [None, Some("pw".to_owned()), Some("guess".into())][self.rng.usize(..3)].clone();
                return (at, C2S::JoinChannel { channel, password });
            }
        };
        (0, request)
    }

    async fn step(&mut self, case: &str) {
        let (at, request) = self.some_request();
        let creates = match &request {
            C2S::CreateChannel { .. } => true,
            C2S::JoinChannel { channel, .. } => self.world.get(*channel).is_some_and(|c| c.kind == ChannelKind::Lobby),
            _ => false,
        };
        if creates && self.seats[at].creations == CREATIONS_PER_CONNECTION {
            self.stand_up(at).await;
            self.sit_down(at).await;
        }
        self.seats[at].creations += u32::from(creates);
        let who = self.seats[at].id;
        let nick = PEOPLE[at];
        let case = format!("{case}: {nick} asks {request:?}\nin {:?}", self.world);

        self.seats[at].client.send(request.clone()).await;
        let mut refused = None;
        for i in [at].into_iter().chain((0..self.seats.len()).filter(|&i| i != at)) {
            for m in self.seats[i].client.sync().await {
                self.seats[i].view.apply(&m);
                if let S2C::Error { message } = m {
                    refused = Some(message);
                }
            }
        }

        let made = self.seats[0].channels().into_iter().find(|c| self.world.get(c.id).is_none());
        if let Some(made) = &made {
            assert!(made.id > self.highest_id, "a channel id was used again\n{case}");
            self.highest_id = made.id;
            if creates && at != 0 {
                named_after(nick, &made.name);
            }
        }
        let mut next = self.world.clone();
        let why = next.ask(who, &request, made.as_ref());
        if let Some(message) = refused {
            let named = why.iter().find(|w| message.contains(**w));
            let named = named.unwrap_or_else(|| panic!("refused with {message:?}, not for {why:?}\n{case}"));
            self.refusals.insert(named);
        } else {
            assert!(why.is_empty(), "accepted, against {why:?}\n{case}");
            next.settle();
            self.world = next;
        }
        for (seat, nick) in self.seats.iter().zip(PEOPLE) {
            let person = self.world.people.iter().find(|p| p.id == seat.id).expect("seated");
            // Only those who edit permissions are told what channels set for roles.
            let mut channels = in_order(&self.world.channels);
            channels.retain(|c| self.world.sees(person, c.id));
            if !person.owner {
                for c in &mut channels {
                    c.overrides.clear();
                }
            }
            assert_eq!(as_shown(&seat.channels()), in_order(&channels), "what {nick} sees after\n{case}");
            for (depth, id) in seat.view.tree() {
                assert_eq!(self.world.path(*id).expect("rules hold").len(), depth + 1, "{case}");
            }
            let people = self.world.people.iter().filter(|p| self.world.sees(person, p.channel));
            let people: BTreeMap<ClientId, ChannelId> = people.map(|p| (p.id, p.channel)).collect();
            let seen: BTreeMap<ClientId, ChannelId> = seat.view.clients.values().map(|c| (c.id, c.channel)).collect();
            assert_eq!(seen, people, "who {nick} sees where after\n{case}");
        }
    }

    /// Everyone leaves, and the server starts again on the same files.
    async fn restart(&mut self, task: tokio::task::JoinHandle<()>, dir: &DataDir) -> tokio::task::JoinHandle<()> {
        while !self.seats.is_empty() {
            self.stand_up(self.seats.len() - 1).await;
        }
        task.abort();
        let (addr, task) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
        self.addr = addr;
        let before = in_order(&std::mem::take(&mut self.world.channels));
        self.sit_down(0).await;
        let after = as_shown(&self.seats[0].channels());
        assert_eq!(without_ids(&after), without_ids(&before), "a restart changed the tree");
        let passwords = std::mem::take(&mut self.world.passwords);
        let kept = before.iter().zip(&after).filter_map(|(b, a)| Some((a.id, passwords.get(&b.id)?.clone())));
        self.world.passwords = kept.collect();
        self.highest_id = after.iter().map(|c| c.id).max().unwrap();
        self.world.channels = after;
        for at in 1..PEOPLE.len() {
            self.sit_down(at).await;
        }
        task
    }
}

/// "ana's room", "ana's room 2", the name cut short only to fit.
fn named_after(nick: &str, room: &str) {
    let (who, number) = room.split_once("'s room").unwrap_or_else(|| panic!("{room:?} for {nick}"));
    assert!(number.is_empty() || number.strip_prefix(' ').is_some_and(|n| n.parse::<u32>().is_ok()), "{room:?}");
    assert!(who == nick || nick.starts_with(who) && room.chars().count() == MAX_CHANNEL_NAME_LEN, "{room:?}");
}

#[tokio::test]
async fn channels_keep_their_rules_whatever_admins_ask() {
    let mut refusals = BTreeSet::new();
    for seed in 0..4 {
        let dir = data_dir(&format!("model-channels-{seed}"));
        let (addr, mut task) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
        let (mut owner, _, channels) = claim(addr, &dir, HOME).await;
        owner.send(C2S::Goodbye).await;
        owner.closed().await;
        let world = World { channels: as_shown(&channels), passwords: BTreeMap::new(), people: vec![], clock: 0 };
        let highest_id = channels.iter().map(|c| c.id).max().unwrap();
        let mut run =
            ChannelRun { rng: Rng::with_seed(seed), addr, world, seats: vec![], highest_id, refusals: BTreeSet::new() };
        for at in 0..PEOPLE.len() {
            run.sit_down(at).await;
        }
        for step in 1..=400 {
            run.step(&format!("seed {seed}, step {step}")).await;
            if step % 100 == 0 {
                task = run.restart(task, &dir).await;
            }
        }
        task.abort();
        refusals.append(&mut run.refusals);
    }
    // A run that never meets a rule says nothing about it.
    assert_eq!(refusals.len(), 16, "{refusals:#?}");
}

/// The roles after `change`, unchecked, and the reasons to refuse it.
fn ask(roles: &Roles, change: &RoleChange, made: RoleId, online: &[&str]) -> (Roles, Vec<&'static str>) {
    let mut next = roles.clone();
    let mut why = Vec::new();
    let id = match change {
        RoleChange::Create { .. } => None,
        RoleChange::Rename { id, .. } | RoleChange::Move { id, .. } | RoleChange::Delete { id } => Some(*id),
        RoleChange::Assign { role, .. } => Some(*role),
        RoleChange::SetPermissions { id, .. } => Some(*id).filter(|r| *r != RoleId::EVERYONE),
    };
    if id == Some(RoleId::EVERYONE) {
        return (next, vec!["everyone has the Everyone role; only its permissions change", "need to be online"]);
    }
    let at = id.and_then(|id| next.ranked.iter().position(|r| r.id == id));
    if id.is_some() && at.is_none() {
        return (next, vec!["that role does not exist", "need to be online"]);
    }
    match change.clone() {
        RoleChange::Create { name } => {
            next.ranked.push(Role { id: made, name: name.trim().into(), perms: Perms::NONE });
        }
        RoleChange::Rename { name, .. } => next.ranked[at.unwrap()].name = name.trim().into(),
        RoleChange::SetPermissions { perms, .. } => match at {
            Some(at) => next.ranked[at].perms = perms,
            None => next.everyone = perms,
        },
        RoleChange::Move { position, .. } => {
            let role = next.ranked.remove(at.unwrap());
            next.ranked.insert((position as usize).min(next.ranked.len()), role);
        }
        RoleChange::Delete { id } => {
            next.ranked.remove(at.unwrap());
            next.members.values_mut().for_each(|m| m.roles.retain(|r| *r != id));
        }
        RoleChange::Assign { identity, role, held } => {
            let nick = online.iter().find(|n| key(n).identity() == identity);
            if held && nick.is_none() {
                why.push("need to be online");
            }
            let nickname = nick.map_or_default(|n| (*n).to_owned());
            let member = next.members.entry(identity).or_insert(Member { nickname, roles: vec![] });
            member.roles.retain(|r| *r != role);
            member.roles.extend(held.then_some(role));
            member.roles.sort();
        }
    }
    let owner = next.owner;
    next.members.retain(|who, m| !m.roles.is_empty() || Some(*who) == owner);

    let names: Vec<String> =
        next.ranked.iter().map(|r| r.name.to_lowercase()).chain(["everyone".into(), "owner".into()]).collect();
    let mut rule = |holds: bool, refusal| {
        if !holds {
            why.push(refusal);
        }
    };
    rule(names.iter().collect::<BTreeSet<_>>().len() == names.len(), "a role with that name already exists");
    rule(names.iter().all(|n| (1..=32).contains(&n.chars().count())), "role names need 1 to 32 characters");
    rule(next.ranked.len() <= MAX_ROLES, "the server has the maximum of 32 roles");
    rule(next.role(RoleId::MODERATOR).is_some(), "the Moderator role can't be deleted");
    rule(next.everyone.has(Perm::View), "Everyone keeps View channels");
    (next, why)
}

fn some_change(rng: &mut Rng, roles: &Roles) -> RoleChange {
    let id = match rng.u8(..12) {
        0 => RoleId::EVERYONE,
        1 => RoleId(9999),
        2 => RoleId::MODERATOR,
        _ => roles.ranked[rng.usize(..roles.ranked.len())].id,
    };
    let name = match rng.u8(..12) {
        // One reason to refuse at a time.
        _ if roles.role(id).is_none() => format!("Nobody's {}", rng.u32(..)),
        0 => String::new(),
        1 => "x".repeat(MAX_ROLE_NAME_LEN + 1),
        2 => "OWNER".into(),
        3 => "everyone".into(),
        4 => "moderator".into(),
        5 => format!("{:x>width$}", rng.u8(..10), width = MAX_ROLE_NAME_LEN),
        _ => format!(" Role {} ", rng.u8(..60)),
    };
    match rng.u8(..12) {
        0..4 => RoleChange::Create { name },
        4 => RoleChange::Rename { id, name },
        5..7 => {
            let perms = Perm::ALL.into_iter().filter(|p| rng.bool() || *p == Perm::View && rng.u8(..4) != 0);
            RoleChange::SetPermissions { id, perms: Perms::of(&perms.collect::<Vec<_>>()) }
        }
        7..9 => RoleChange::Move { id, position: rng.u32(..40) },
        9 => RoleChange::Delete { id },
        _ => {
            let identity = key(["ana", "ben", "offline"][rng.usize(..3)]).identity();
            RoleChange::Assign { identity, role: id, held: rng.u8(..3) != 0 }
        }
    }
}

#[tokio::test]
async fn roles_keep_their_rules_whatever_the_owner_asks() {
    const GUESTS: [&str; 2] = ["ana", "ben"];
    let dir = data_dir("model-roles");
    let (addr, task) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
    let (mut owner, _, _) = claim(addr, &dir, HOME).await;
    owner.send(C2S::Goodbye).await;
    owner.closed().await;
    task.abort();

    let mut rng = Rng::with_seed(1);
    let mut roles = Roles { owner: Some(key("admin").identity()), ..Roles::default() };
    let admin = Member { nickname: "admin".into(), roles: vec![] };
    roles.members.insert(key("admin").identity(), admin);
    let mut highest = RoleId::MODERATOR;
    let mut refusals = BTreeSet::new();
    for restart in 0..4 {
        let (addr, task) = start_in(DEFAULT_CONFIG, Some(dir.to_path_buf())).await;
        let (mut owner, welcome) = TestClient::connect(addr, "admin", None).await;
        let S2C::Welcome { channels, .. } = welcome else { panic!("{welcome:?}") };
        let lobby = id_of(&channels, "Lobby");
        let mut lobby_sets = overrides_in(&channels, lobby);
        let S2C::Roles(saved) = owner.until(|m| matches!(m, S2C::Roles(_))).await else { unreachable!() };
        assert_eq!(saved, roles, "restart {restart} changed the roles");
        assert!(lobby_sets.iter().all(|o| roles.role(o.role).is_some()), "{lobby_sets:?} in {roles:?}");
        let mut guests = Vec::new();
        for nick in GUESTS {
            let (client, welcome) = TestClient::connect(addr, nick, None).await;
            let S2C::Welcome { your_id, permissions, clients, .. } = welcome else { panic!("{welcome:?}") };
            let title = clients.into_iter().find(|c| c.id == your_id).unwrap().role;
            guests.push((client, your_id, key(nick).identity(), permissions.server, title));
        }
        for step in 0..150 {
            let change = some_change(&mut rng, &roles);
            let case = format!("restart {restart}, step {step}: {change:?}\nin {roles:?}");
            owner.send(C2S::ChangeRoles(change.clone())).await;
            let (mut now, mut refused) = (roles.clone(), None);
            for m in owner.sync().await {
                match m {
                    S2C::Roles(r) => now = r,
                    S2C::Error { message } => refused = Some(message),
                    S2C::Channels(channels) => lobby_sets = overrides_in(&channels, lobby),
                    _ => {}
                }
            }
            let made = now.ranked.iter().map(|r| r.id).find(|id| roles.role(*id).is_none());
            if let Some(made) = made {
                assert!(made > highest, "a role id was used again\n{case}");
                highest = made;
            }
            let (next, why) = ask(&roles, &change, made.unwrap_or(RoleId(u32::MAX)), &GUESTS);
            if let Some(message) = refused {
                let named = why.iter().find(|w| message.contains(**w));
                refusals.insert(*named.unwrap_or_else(|| panic!("refused with {message:?}, not for {why:?}\n{case}")));
            } else {
                assert!(why.is_empty(), "accepted, against {why:?}\n{case}");
                roles = next;
            }
            assert_eq!(now, roles, "the roles after\n{case}");
            assert!(lobby_sets.iter().all(|o| roles.role(o.role).is_some()), "{lobby_sets:?} after\n{case}");
            if let Some(role) = made {
                owner.send(set(lobby, role, &[], &[Perm::Speak])).await;
                lobby_sets = owner.overrides(lobby).await;
                assert!(lobby_sets.iter().any(|o| o.role == role), "{lobby_sets:?} after\n{case}");
            }
            for (client, id, identity, server, title) in &mut guests {
                for m in client.sync().await {
                    match m {
                        S2C::Permissions(p) => *server = p.server,
                        S2C::ClientRole { id: who, role } if who == *id => *title = role,
                        _ => {}
                    }
                }
                let held = |r: &&Role| roles.members.get(identity).is_some_and(|m| m.roles.contains(&r.id));
                let held: Vec<&Role> = roles.ranked.iter().filter(held).collect();
                let granted = held.iter().fold(roles.everyone, |p, r| p | r.perms);
                assert_eq!(*server, granted, "what they may do after\n{case}");
                assert_eq!(*title, held.first().map(|r| r.name.clone()), "their title after\n{case}");
            }
        }
        for mut client in guests.into_iter().map(|g| g.0).chain([owner]) {
            client.send(C2S::Goodbye).await;
            client.closed().await;
        }
        task.abort();
    }
    assert_eq!(refusals.len(), 8, "{refusals:#?}");
}
