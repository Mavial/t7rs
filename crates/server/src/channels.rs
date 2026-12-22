//! The channel tree: structure, validation, ordering and the saved format.
//! Pure state, no networking: who may do what is decided by the caller.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use t7_proto::perms::{ChannelTree, Override, Perm, Perms, RoleId};
use t7_proto::{
    ChannelId, ChannelInfo, ChannelKind, ChannelSettings, ClientId, Identity, MAX_CHANNEL_DEPTH, MAX_CHANNEL_NAME_LEN,
    MAX_CHANNEL_TOPIC_LEN, MAX_CHANNELS, PasswordChange,
};

use crate::config::ChannelConfig;

/// Upper bound for a channel's user limit.
const MAX_LIMIT: u32 = 1000;

struct Channel {
    info: ChannelInfo,
    password: Option<String>,
    password_revision: u64,
    file_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelError {
    NotFound,
    BadName,
    NameTaken,
    TopicTooLong,
    BadLimit,
    TooDeep,
    TooMany,
    DefaultChannel,
    PermanentUnderTemporary,
    IntoItself,
    CategoryPlacement,
    KindSettings(ChannelKind),
    DefaultKind(ChannelKind),
    HidesDefault,
    NoRandomness,
}

impl ChannelError {
    pub fn message(self) -> String {
        match self {
            ChannelError::NotFound => "channel does not exist".into(),
            ChannelError::BadName => format!("channel names need 1 to {MAX_CHANNEL_NAME_LEN} characters"),
            ChannelError::NameTaken => "a channel with that name already exists there".into(),
            ChannelError::TopicTooLong => format!("topics can have at most {MAX_CHANNEL_TOPIC_LEN} characters"),
            ChannelError::BadLimit => format!("the user limit must be between 1 and {MAX_LIMIT}"),
            ChannelError::TooDeep => format!("channels can be nested at most {MAX_CHANNEL_DEPTH} levels deep"),
            ChannelError::TooMany => format!("the server has the maximum of {MAX_CHANNELS} channels"),
            ChannelError::DefaultChannel => "the default channel can't be deleted or made temporary".into(),
            ChannelError::PermanentUnderTemporary => "permanent channels can't go inside a temporary one".into(),
            ChannelError::IntoItself => "a channel can't be moved inside itself".into(),
            ChannelError::CategoryPlacement => "categories can only be at the top level".into(),
            ChannelError::KindSettings(kind) => {
                format!("{} can't be temporary or have a password or a user limit", plural(kind))
            }
            ChannelError::DefaultKind(kind) => format!("a {} can't be the default channel", singular(kind)),
            ChannelError::HidesDefault => {
                "everyone must be able to see the default channel and the channels above it".into()
            }
            ChannelError::NoRandomness => "could not generate a channel key".into(),
        }
    }
}

/// `channels.toml`: the same `[[channels]]` format as the server config.
#[derive(Serialize, Deserialize)]
struct ChannelsFile {
    channels: Vec<ChannelConfig>,
}

pub struct Channels {
    map: BTreeMap<ChannelId, Channel>,
    default: ChannelId,
    next_id: ChannelId,
}

impl Channels {
    pub fn from_config(list: &[ChannelConfig]) -> Result<Self, String> {
        let mut channels = Self { map: BTreeMap::new(), default: 0, next_id: 1 };
        let mut default = None;
        channels.add_config(list, None, &mut default)?;
        let default = match default {
            Some(id) => id,
            None => channels.first_voice_channel_or_new_lobby()?,
        };
        channels.set_default(default).map_err(|e| format!("{}: {}", channels.map[&default].info.name, e.message()))?;
        Ok(channels)
    }

    fn first_voice_channel_or_new_lobby(&mut self) -> Result<ChannelId, String> {
        if let Some(c) = self.map.values().find(|c| c.info.kind == ChannelKind::Voice) {
            return Ok(c.info.id);
        }
        let lobby = ChannelConfig { name: "Lobby".into(), ..Default::default() };
        self.add_config(&[lobby], None, &mut None)?;
        Ok(self.next_id - 1)
    }

    fn add_config(
        &mut self,
        list: &[ChannelConfig],
        parent: Option<ChannelId>,
        default: &mut Option<ChannelId>,
    ) -> Result<(), String> {
        for (order, c) in list.iter().enumerate() {
            let file_key = match &c.file_key {
                Some(key) if valid_file_key(key) => key.clone(),
                Some(_) => return Err(format!("{}: invalid file_key", c.name)),
                None => crate::files::new_key().map_err(|e| e.to_string())?,
            };
            if self.map.values().any(|channel| channel.file_key == file_key) {
                return Err(format!("{}: duplicate file_key", c.name));
            }
            let id = self.next_id;
            self.next_id += 1;
            let password = c.password.clone().filter(|p| !p.is_empty());
            let refusal = if c.kind == ChannelKind::Category && parent.is_some() {
                Some(ChannelError::CategoryPlacement)
            } else if c.kind == ChannelKind::Lobby
                && parent.is_some_and(|p| self.depth(p) + c.kind.levels_including_rooms() > MAX_CHANNEL_DEPTH)
            {
                Some(ChannelError::TooDeep)
            } else if c.kind != ChannelKind::Voice && (password.is_some() || c.max_clients.is_some()) {
                Some(ChannelError::KindSettings(c.kind))
            } else {
                (c.kind != ChannelKind::Voice && c.default).then_some(ChannelError::DefaultKind(c.kind))
            };
            if let Some(e) = refusal {
                return Err(format!("{}: {}", c.name, e.message()));
            }
            let info = ChannelInfo {
                id,
                parent,
                name: c.name.clone(),
                topic: c.topic.clone(),
                max_clients: c.max_clients,
                order: order as u32,
                temporary: false,
                has_password: password.is_some(),
                default: false,
                owner: None,
                moderators: c.moderators.clone(),
                kind: c.kind,
                overrides: Vec::new(),
            };
            self.map.insert(id, Channel { info, password, password_revision: 0, file_key });
            for o in &c.overrides {
                self.set_override(id, *o).map_err(|e| format!("{}: {}", c.name, e.message()))?;
            }
            if c.default && default.is_none() {
                *default = Some(id);
            }
            self.add_config(&c.children, Some(id), default)?;
        }
        Ok(())
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let file: ChannelsFile = toml::from_str(&text).map_err(std::io::Error::other)?;
        let channels = Self::from_config(&file.channels).map_err(std::io::Error::other)?;
        fn keys(list: &[ChannelConfig]) -> usize {
            list.iter().map(|c| usize::from(c.file_key.is_some()) + keys(&c.children)).sum()
        }
        if keys(&file.channels) != channels.map.len() {
            channels.save(path)?;
        }
        Ok(channels)
    }

    /// Writes the permanent channels.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let header = "# The live channel tree, kept up to date by the server as admins edit\n\
                      # channels in T7. Edit it only while the server is stopped.\n\n";
        let body = toml::to_string(&ChannelsFile { channels: self.to_config() }).map_err(std::io::Error::other)?;
        crate::write_atomic(path, |tmp| std::fs::write(tmp, format!("{header}{body}")))
    }

    /// Permanent channels in the saved format, siblings in display order.
    pub fn to_config(&self) -> Vec<ChannelConfig> {
        self.children_of(None).into_iter().filter_map(|id| self.config_of(id)).collect()
    }

    fn config_of(&self, id: ChannelId) -> Option<ChannelConfig> {
        let c = &self.map[&id];
        if c.info.temporary {
            return None;
        }
        Some(ChannelConfig {
            name: c.info.name.clone(),
            file_key: Some(c.file_key.clone()),
            topic: c.info.topic.clone(),
            max_clients: c.info.max_clients,
            password: c.password.clone(),
            default: c.info.default,
            moderators: c.info.moderators.clone(),
            kind: c.info.kind,
            overrides: c.info.overrides.clone(),
            children: self.children_of(Some(id)).into_iter().filter_map(|k| self.config_of(k)).collect(),
        })
    }

    pub fn default_id(&self) -> ChannelId {
        self.default
    }

    pub fn get(&self, id: ChannelId) -> Option<&ChannelInfo> {
        self.map.get(&id).map(|c| &c.info)
    }

    pub fn file_key(&self, id: ChannelId) -> Option<&str> {
        self.map.get(&id).map(|c| c.file_key.as_str())
    }

    pub fn file_channels(&self) -> impl Iterator<Item = (&str, ChannelId)> {
        self.map.values().filter(|c| c.info.kind == ChannelKind::Voice).map(|c| (c.file_key.as_str(), c.info.id))
    }

    pub fn password_revision(&self, id: ChannelId) -> Option<u64> {
        self.map.get(&id).filter(|c| c.password.is_some()).map(|c| c.password_revision)
    }

    /// All channel ids, parents before children, siblings in order.
    pub fn ids_in_order(&self) -> Vec<ChannelId> {
        let mut out = Vec::with_capacity(self.map.len());
        let mut stack: Vec<ChannelId> = self.children_of(None).into_iter().rev().collect();
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(self.children_of(Some(id)).into_iter().rev());
        }
        out
    }

    pub fn password_ok(&self, id: ChannelId, given: Option<&str>) -> bool {
        match self.map.get(&id).and_then(|c| c.password.as_deref()) {
            Some(pw) => given == Some(pw),
            None => true,
        }
    }

    pub fn create(
        &mut self,
        parent: Option<ChannelId>,
        settings: &ChannelSettings,
        temporary: bool,
        kind: ChannelKind,
        creator: ClientId,
    ) -> Result<ChannelId, ChannelError> {
        if self.map.len() >= MAX_CHANNELS {
            return Err(ChannelError::TooMany);
        }
        if kind == ChannelKind::Category && parent.is_some() {
            return Err(ChannelError::CategoryPlacement);
        }
        if kind != ChannelKind::Voice && (temporary || has_joinable_only_settings(settings)) {
            return Err(ChannelError::KindSettings(kind));
        }
        if let Some(p) = parent {
            let parent = self.map.get(&p).ok_or(ChannelError::NotFound)?;
            if parent.info.temporary && !temporary {
                return Err(ChannelError::PermanentUnderTemporary);
            }
            if self.depth(p) + kind.levels_including_rooms() > MAX_CHANNEL_DEPTH {
                return Err(ChannelError::TooDeep);
            }
        }
        let (name, topic, limit) = self.validate(settings, parent, None)?;
        let password = match &settings.password {
            PasswordChange::Set(p) if !p.is_empty() => Some(p.clone()),
            _ => None,
        };
        let id = self.next_id;
        self.next_id += 1;
        let info = ChannelInfo {
            id,
            parent,
            name,
            topic,
            max_clients: limit,
            order: self.children_of(parent).len() as u32,
            temporary,
            has_password: password.is_some(),
            default: false,
            owner: temporary.then_some(creator),
            moderators: Vec::new(),
            kind,
            overrides: Vec::new(),
        };
        let file_key = crate::files::new_key().map_err(|_| ChannelError::NoRandomness)?;
        self.map.insert(id, Channel { info, password, password_revision: 0, file_key });
        Ok(id)
    }

    pub fn edit(&mut self, id: ChannelId, settings: &ChannelSettings) -> Result<(), ChannelError> {
        let info = &self.map.get(&id).ok_or(ChannelError::NotFound)?.info;
        if info.kind != ChannelKind::Voice && has_joinable_only_settings(settings) {
            return Err(ChannelError::KindSettings(info.kind));
        }
        let parent = info.parent;
        let (name, topic, limit) = self.validate(settings, parent, Some(id))?;
        let c = self.map.get_mut(&id).expect("checked");
        c.info.name = name;
        c.info.topic = topic;
        c.info.max_clients = limit;
        let password = match &settings.password {
            PasswordChange::Keep => c.password.clone(),
            PasswordChange::Remove => None,
            PasswordChange::Set(p) => Some(p.clone()).filter(|p| !p.is_empty()),
        };
        if password != c.password {
            c.password_revision += 1;
            c.password = password;
        }
        c.info.has_password = c.password.is_some();
        Ok(())
    }

    /// Moves `id` under `parent`, at `position` among its new siblings.
    pub fn move_to(&mut self, id: ChannelId, parent: Option<ChannelId>, position: u32) -> Result<(), ChannelError> {
        let moving = self.map.get(&id).ok_or(ChannelError::NotFound)?;
        let temporary = moving.info.temporary;
        let old_parent = moving.info.parent;
        if moving.info.kind == ChannelKind::Category && parent.is_some() {
            return Err(ChannelError::CategoryPlacement);
        }
        if let Some(p) = parent {
            let target = self.map.get(&p).ok_or(ChannelError::NotFound)?;
            if self.subtree(id).contains(&p) {
                return Err(ChannelError::IntoItself);
            }
            if target.info.temporary && !temporary {
                return Err(ChannelError::PermanentUnderTemporary);
            }
            if self.depth(p) + self.height(id) > MAX_CHANNEL_DEPTH {
                return Err(ChannelError::TooDeep);
            }
            if self.hides_from_some_role(p) && self.subtree(id).contains(&self.default) {
                return Err(ChannelError::HidesDefault);
            }
        }
        if parent != old_parent {
            let name = self.map[&id].info.name.clone();
            if self.name_taken(&name, parent, Some(id)) {
                return Err(ChannelError::NameTaken);
            }
        }
        let mut siblings: Vec<ChannelId> = self.children_of(parent).into_iter().filter(|&s| s != id).collect();
        let at = (position as usize).min(siblings.len());
        siblings.insert(at, id);
        self.map.get_mut(&id).expect("checked").info.parent = parent;
        self.renumber(&siblings);
        if parent != old_parent {
            let old_siblings = self.children_of(old_parent);
            self.renumber(&old_siblings);
        }
        Ok(())
    }

    /// Removes `id` and everything below it. Returns the removed ids.
    pub fn delete(&mut self, id: ChannelId) -> Result<Vec<ChannelId>, ChannelError> {
        let parent = self.map.get(&id).ok_or(ChannelError::NotFound)?.info.parent;
        let removed = self.subtree(id);
        if removed.contains(&self.default) {
            return Err(ChannelError::DefaultChannel);
        }
        for r in &removed {
            self.map.remove(r);
        }
        let siblings = self.children_of(parent);
        self.renumber(&siblings);
        Ok(removed)
    }

    pub fn set_default(&mut self, id: ChannelId) -> Result<(), ChannelError> {
        let c = self.map.get(&id).ok_or(ChannelError::NotFound)?;
        if c.info.temporary {
            return Err(ChannelError::DefaultChannel);
        }
        if c.info.kind != ChannelKind::Voice {
            return Err(ChannelError::DefaultKind(c.info.kind));
        }
        if self.hides_from_some_role(id) {
            return Err(ChannelError::HidesDefault);
        }
        if let Some(old) = self.map.get_mut(&self.default) {
            old.info.default = false;
        }
        self.map.get_mut(&id).expect("checked").info.default = true;
        self.default = id;
        Ok(())
    }

    /// Adds or removes a moderator. Returns whether anything changed.
    pub fn set_moderator(&mut self, id: ChannelId, identity: Identity, moderator: bool) -> Result<bool, ChannelError> {
        let list = &mut self.map.get_mut(&id).ok_or(ChannelError::NotFound)?.info.moderators;
        let had = list.contains(&identity);
        match (had, moderator) {
            (false, true) => list.push(identity),
            (true, false) => list.retain(|m| *m != identity),
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn set_override(&mut self, id: ChannelId, set: Override) -> Result<bool, ChannelError> {
        let set = Override::allowing(set.role, set.allow() & Perms::CHANNEL).and_denying(set.deny() & Perms::CHANNEL);
        if set.deny().has(Perm::View) && self.self_then_ancestors(self.default).contains(&id) {
            return Err(ChannelError::HidesDefault);
        }
        let list = &mut self.map.get_mut(&id).ok_or(ChannelError::NotFound)?.info.overrides;
        let old = list.iter().position(|o| o.role == set.role);
        match (old, set.is_empty()) {
            (Some(i), _) if list[i] == set => return Ok(false),
            (Some(i), true) => {
                list.remove(i);
            }
            (Some(i), false) => list[i] = set,
            (None, true) => return Ok(false),
            (None, false) => {
                list.push(set);
                list.sort_by_key(|o| o.role);
            }
        }
        Ok(true)
    }

    pub fn forget_role(&mut self, role: RoleId) -> Vec<ChannelId> {
        let mut forgotten_in = Vec::new();
        for c in self.map.values_mut() {
            let before = c.info.overrides.len();
            c.info.overrides.retain(|o| o.role != role);
            if c.info.overrides.len() != before {
                forgotten_in.push(c.info.id);
            }
        }
        forgotten_in
    }

    pub fn any_permanent(&self, ids: &[ChannelId]) -> bool {
        ids.iter().any(|id| self.map.get(id).is_some_and(|c| !c.info.temporary))
    }

    fn self_then_ancestors(&self, id: ChannelId) -> Vec<ChannelId> {
        let mut out = Vec::new();
        let mut at = self.map.get(&id);
        while let Some(c) = at {
            out.push(c.info.id);
            at = c.info.parent.and_then(|p| self.map.get(&p));
        }
        out
    }

    fn hides_from_some_role(&self, id: ChannelId) -> bool {
        self.self_then_ancestors(id).iter().any(|c| self.map[c].info.overrides.iter().any(|o| o.deny().has(Perm::View)))
    }

    /// `id` and all channels below it.
    pub fn subtree(&self, id: ChannelId) -> Vec<ChannelId> {
        let mut out = vec![id];
        let mut i = 0;
        while i < out.len() {
            let parent = out[i];
            out.extend(self.map.values().filter(|c| c.info.parent == Some(parent)).map(|c| c.info.id));
            i += 1;
        }
        out
    }

    pub fn room_name(&self, lobby: ChannelId, nickname: &str) -> String {
        (1..)
            .map(|n| {
                let room = if n == 1 { "'s room".to_owned() } else { format!("'s room {n}") };
                let fits = MAX_CHANNEL_NAME_LEN - room.chars().count();
                format!("{}{room}", nickname.chars().take(fits).collect::<String>())
            })
            .find(|name| !self.name_taken(name, Some(lobby), None))
            .expect("some number is free")
    }

    pub fn temporaries(&self) -> Vec<ChannelId> {
        self.map.values().filter(|c| c.info.temporary).map(|c| c.info.id).collect()
    }

    pub fn set_owner(&mut self, id: ChannelId, owner: Option<ClientId>) {
        if let Some(c) = self.map.get_mut(&id).filter(|c| c.info.temporary) {
            c.info.owner = owner;
        }
    }

    /// Top-most temporary channels with nobody in them or below them.
    pub fn abandoned_temporaries(&self, occupied: &HashSet<ChannelId>) -> Vec<ChannelId> {
        self.map
            .values()
            .filter(|c| c.info.temporary)
            .filter(|c| !c.info.parent.is_some_and(|p| self.map.get(&p).is_some_and(|p| p.info.temporary)))
            .filter(|c| self.subtree(c.info.id).iter().all(|id| !occupied.contains(id)))
            .map(|c| c.info.id)
            .collect()
    }

    fn children_of(&self, parent: Option<ChannelId>) -> Vec<ChannelId> {
        let mut kids: Vec<&ChannelInfo> = self.map.values().map(|c| &c.info).filter(|c| c.parent == parent).collect();
        kids.sort_by_key(|c| (c.order, c.id));
        kids.into_iter().map(|c| c.id).collect()
    }

    fn renumber(&mut self, ordered: &[ChannelId]) {
        for (i, id) in ordered.iter().enumerate() {
            if let Some(c) = self.map.get_mut(id) {
                c.info.order = i as u32;
            }
        }
    }

    /// Top level is depth 1.
    fn depth(&self, id: ChannelId) -> usize {
        let mut depth = 1;
        let mut cur = self.map.get(&id).and_then(|c| c.info.parent);
        while let Some(p) = cur {
            depth += 1;
            cur = self.map.get(&p).and_then(|c| c.info.parent);
        }
        depth
    }

    fn height(&self, id: ChannelId) -> usize {
        let below = self.children_of(Some(id)).into_iter().map(|k| self.height(k)).max().unwrap_or(0);
        (1 + below).max(self.map[&id].info.kind.levels_including_rooms())
    }

    fn name_taken(&self, name: &str, parent: Option<ChannelId>, except: Option<ChannelId>) -> bool {
        self.map
            .values()
            .any(|c| c.info.parent == parent && Some(c.info.id) != except && c.info.name.eq_ignore_ascii_case(name))
    }

    fn validate(
        &self,
        s: &ChannelSettings,
        parent: Option<ChannelId>,
        except: Option<ChannelId>,
    ) -> Result<(String, String, Option<u32>), ChannelError> {
        let name: String = s.name.trim().chars().filter(|c| !c.is_control()).collect();
        if name.is_empty() || name.chars().count() > MAX_CHANNEL_NAME_LEN {
            return Err(ChannelError::BadName);
        }
        if self.name_taken(&name, parent, except) {
            return Err(ChannelError::NameTaken);
        }
        let topic = s.topic.trim().to_owned();
        if topic.chars().count() > MAX_CHANNEL_TOPIC_LEN {
            return Err(ChannelError::TopicTooLong);
        }
        if s.max_clients.is_some_and(|m| m == 0 || m > MAX_LIMIT) {
            return Err(ChannelError::BadLimit);
        }
        Ok((name, topic, s.max_clients))
    }
}

fn valid_file_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn singular(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Voice => "voice channel",
        ChannelKind::Category => "category",
        ChannelKind::Lobby => "lobby",
    }
}

fn plural(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Voice => "voice channels",
        ChannelKind::Category => "categories",
        ChannelKind::Lobby => "lobbies",
    }
}

fn has_joinable_only_settings(s: &ChannelSettings) -> bool {
    s.max_clients.is_some() || matches!(&s.password, PasswordChange::Set(p) if !p.is_empty())
}

impl ChannelTree for Channels {
    fn channel(&self, id: ChannelId) -> Option<&ChannelInfo> {
        self.get(id)
    }

    fn channels(&self) -> impl Iterator<Item = &ChannelInfo> {
        self.map.values().map(|c| &c.info)
    }
}
