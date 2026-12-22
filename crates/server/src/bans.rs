//! The ban list and its saved format. Pure state, no networking, and no
//! clock: callers pass the time, in Unix seconds.

use std::net::IpAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};
use t7_proto::{BanId, BanInfo, Identity};

/// `bans.toml`.
#[derive(Default, Serialize, Deserialize)]
struct BansFile {
    /// The id the next ban gets. Files from before it was saved lack it.
    #[serde(default)]
    next_id: BanId,
    #[serde(default)]
    bans: Vec<BanInfo>,
}

/// Who is banned, as the admin asked for it.
pub struct NewBan {
    pub identity: Identity,
    pub ip: Option<IpAddr>,
    pub nickname: String,
    pub reason: String,
    pub banned_by: String,
    /// `None`: for good.
    pub duration_secs: Option<u64>,
}

pub struct Bans {
    list: Vec<BanInfo>,
    /// Ids only count up, so a stale ban list can't lift someone else's ban.
    next_id: BanId,
}

impl Default for Bans {
    fn default() -> Self {
        Self { list: Vec::new(), next_id: 1 }
    }
}

impl Bans {
    pub fn load(path: &Path, now: u64) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let file: BansFile = toml::from_str(&text).map_err(std::io::Error::other)?;
        // Counted before pruning: an expired ban's id stays used.
        let highest = file.bans.iter().map(|b| b.id).max().unwrap_or(0);
        let mut bans = Self { next_id: file.next_id.max(highest + 1), list: file.bans };
        bans.prune(now);
        Ok(bans)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let header = "# Banned identities and IP addresses, kept up to date by the server as\n\
                      # admins ban and unban people in T7. Edit it only while the server is stopped.\n\n";
        let body = toml::to_string(&BansFile { next_id: self.next_id, bans: self.list.clone() })
            .map_err(std::io::Error::other)?;
        crate::write_atomic(path, |tmp| std::fs::write(tmp, format!("{header}{body}")))
    }

    pub fn add(&mut self, ban: NewBan, now: u64) -> &BanInfo {
        let id = self.next_id;
        self.next_id += 1;
        self.list.push(BanInfo {
            id,
            identity: ban.identity,
            ip: ban.ip.map(|ip| ip.to_canonical()),
            nickname: ban.nickname,
            reason: ban.reason,
            banned_by: ban.banned_by,
            created_unix: now,
            expires_unix: ban.duration_secs.map(|d| now.saturating_add(d)),
        });
        self.list.last().expect("just pushed")
    }

    pub fn remove(&mut self, id: BanId) -> Option<BanInfo> {
        let at = self.list.iter().position(|b| b.id == id)?;
        Some(self.list.remove(at))
    }

    /// The ban that keeps this identity, or anyone at this address, out right now.
    pub fn find(&self, identity: Identity, ip: IpAddr, now: u64) -> Option<&BanInfo> {
        self.list.iter().find(|b| active(b, now) && covers(b, identity, ip))
    }

    /// The bans still in force. Expired ones are dropped; returns whether any were.
    pub fn prune(&mut self, now: u64) -> bool {
        let before = self.list.len();
        self.list.retain(|b| active(b, now));
        self.list.len() != before
    }

    pub fn list(&self) -> &[BanInfo] {
        &self.list
    }
}

fn active(ban: &BanInfo, now: u64) -> bool {
    ban.expires_unix.is_none_or(|end| now < end)
}

/// Whether the ban is on this identity, or on everyone at this address.
pub fn covers(ban: &BanInfo, identity: Identity, ip: IpAddr) -> bool {
    ban.identity == identity || ban.ip == Some(ip.to_canonical())
}

/// Rounded down to the largest whole unit: "3 days", "1 hour", "less than a minute".
pub fn describe_duration(secs: u64) -> String {
    let (n, unit) = match secs {
        s if s >= 86_400 => (s / 86_400, "day"),
        s if s >= 3_600 => (s / 3_600, "hour"),
        s if s >= 60 => (s / 60, "minute"),
        _ => return "less than a minute".into(),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn ipv4_mapped_ipv6_bans_match_both_forms() {
        let v4 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));
        let mapped = IpAddr::V6(Ipv4Addr::new(192, 0, 2, 10).to_ipv6_mapped());
        let other_v4 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11));
        let (banned, stranger) = (Identity([1; 32]), Identity([2; 32]));

        for stored in [mapped, v4] {
            let mut bans = Bans::default();
            let entry = bans
                .add(
                    NewBan {
                        identity: banned,
                        ip: Some(stored),
                        nickname: "mallory".into(),
                        reason: String::new(),
                        banned_by: "admin".into(),
                        duration_secs: None,
                    },
                    100,
                )
                .clone();
            assert_eq!(entry.ip, Some(v4), "stored from {stored}");
            assert!(covers(&entry, stranger, v4), "stored from {stored} covers {v4}");
            assert!(covers(&entry, stranger, mapped), "stored from {stored} covers {mapped}");
            assert!(bans.find(stranger, v4, 100).is_some(), "stored from {stored} blocks {v4}");
            assert!(bans.find(stranger, mapped, 100).is_some(), "stored from {stored} blocks {mapped}");
            assert!(bans.find(stranger, other_v4, 100).is_none(), "stored from {stored} spares {other_v4}");
        }
    }
}
