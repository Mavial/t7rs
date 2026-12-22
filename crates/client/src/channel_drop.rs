//! Where a dragged channel lands in the tree, checked against the same rules
//! the server applies in `Channels::move_to`, so a drop it would refuse is
//! shown as not allowed instead of failing after the fact.

use std::collections::HashMap;

use t7_proto::perms::Perm;
use t7_proto::{ChannelId, ChannelInfo, ChannelKind, MAX_CHANNEL_DEPTH};

/// Which part of the hovered row the pointer is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Before,
    Into,
    After,
}

impl Zone {
    /// `fraction` is the pointer's height within the row: 0 at the top, 1 at the bottom.
    pub fn at(fraction: f32) -> Self {
        if fraction < 0.3 {
            Zone::Before
        } else if fraction > 0.7 {
            Zone::After
        } else {
            Zone::Into
        }
    }
}

/// The arguments of `C2S::MoveChannel`: `position` is the index among the new
/// siblings once the dragged channel has left its old place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropTarget {
    pub parent: Option<ChannelId>,
    pub position: u32,
}

/// Why the server would refuse a drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    CategoryPlacement,
    IntoItself,
    PermanentUnderTemporary,
    TooDeep,
    HidesDefault,
    NameTaken,
}

impl Refusal {
    pub fn message(self) -> String {
        match self {
            Refusal::CategoryPlacement => "Categories stay at the top level".into(),
            Refusal::IntoItself => "A channel can't go inside itself".into(),
            Refusal::PermanentUnderTemporary => "Permanent channels can't go inside a temporary one".into(),
            Refusal::TooDeep => format!("Channels nest at most {MAX_CHANNEL_DEPTH} levels deep"),
            Refusal::HidesDefault => "Everyone must be able to see the default channel".into(),
            Refusal::NameTaken => "A channel with that name is already there".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Move(DropTarget),
    /// Dropping here leaves the tree as it is.
    Nothing,
    NotAllowed(Refusal),
}

/// What dropping `dragged` on `zone` of the row for `hovered` would do.
pub fn drop_target(
    channels: &HashMap<ChannelId, ChannelInfo>,
    dragged: ChannelId,
    hovered: ChannelId,
    zone: Zone,
) -> Outcome {
    let (Some(moving), Some(row)) = (channels.get(&dragged), channels.get(&hovered)) else {
        return Outcome::Nothing;
    };
    if dragged == hovered {
        return Outcome::Nothing;
    }
    let parent = match zone {
        Zone::Into => Some(hovered),
        Zone::Before | Zone::After => row.parent,
    };
    let siblings: Vec<ChannelId> = children_of(channels, parent).into_iter().filter(|&s| s != dragged).collect();
    let position = match zone {
        Zone::Into => siblings.len(),
        Zone::Before => siblings.iter().position(|&s| s == hovered).unwrap_or(0),
        Zone::After => siblings.iter().position(|&s| s == hovered).map_or(siblings.len(), |i| i + 1),
    };

    if let Some(p) = parent {
        if moving.kind == ChannelKind::Category {
            return Outcome::NotAllowed(Refusal::CategoryPlacement);
        }
        if is_within(channels, p, dragged) {
            return Outcome::NotAllowed(Refusal::IntoItself);
        }
        if channels[&p].temporary && !moving.temporary {
            return Outcome::NotAllowed(Refusal::PermanentUnderTemporary);
        }
        if depth(channels, p) + height(channels, dragged) > MAX_CHANNEL_DEPTH {
            return Outcome::NotAllowed(Refusal::TooDeep);
        }
        let holds_default = channels.values().any(|c| c.default && is_within(channels, c.id, dragged));
        if holds_default && known_to_hide_from_some_role(channels, p) {
            return Outcome::NotAllowed(Refusal::HidesDefault);
        }
    }
    if parent == moving.parent {
        let current = siblings_now(channels, dragged);
        if current == Some(position) {
            return Outcome::Nothing;
        }
    } else {
        let taken = channels
            .values()
            .any(|c| c.parent == parent && c.id != dragged && c.name.eq_ignore_ascii_case(&moving.name));
        if taken {
            return Outcome::NotAllowed(Refusal::NameTaken);
        }
    }
    Outcome::Move(DropTarget { parent, position: position as u32 })
}

fn children_of(channels: &HashMap<ChannelId, ChannelInfo>, parent: Option<ChannelId>) -> Vec<ChannelId> {
    let mut kids: Vec<&ChannelInfo> = channels.values().filter(|c| c.parent == parent).collect();
    kids.sort_by_key(|c| (c.order, c.id));
    kids.into_iter().map(|c| c.id).collect()
}

/// `id`'s index among its current siblings.
fn siblings_now(channels: &HashMap<ChannelId, ChannelInfo>, id: ChannelId) -> Option<usize> {
    children_of(channels, channels[&id].parent).iter().position(|&s| s == id)
}

/// Whether `id` is `ancestor` or somewhere below it.
fn is_within(channels: &HashMap<ChannelId, ChannelInfo>, id: ChannelId, ancestor: ChannelId) -> bool {
    let mut cur = Some(id);
    while let Some(c) = cur {
        if c == ancestor {
            return true;
        }
        cur = channels.get(&c).and_then(|c| c.parent);
    }
    false
}

fn known_to_hide_from_some_role(channels: &HashMap<ChannelId, ChannelInfo>, id: ChannelId) -> bool {
    let mut cur = channels.get(&id);
    while let Some(c) = cur {
        if c.overrides.iter().any(|o| o.deny().has(Perm::View)) {
            return true;
        }
        cur = c.parent.and_then(|p| channels.get(&p));
    }
    false
}

/// Top level is depth 1.
fn depth(channels: &HashMap<ChannelId, ChannelInfo>, id: ChannelId) -> usize {
    let mut depth = 1;
    let mut cur = channels.get(&id).and_then(|c| c.parent);
    while let Some(p) = cur {
        depth += 1;
        cur = channels.get(&p).and_then(|c| c.parent);
    }
    depth
}

fn height(channels: &HashMap<ChannelId, ChannelInfo>, id: ChannelId) -> usize {
    let below = children_of(channels, Some(id)).into_iter().map(|k| height(channels, k)).max().unwrap_or(0);
    (1 + below).max(channels.get(&id).map_or(1, |c| c.kind.levels_including_rooms()))
}
