//! `CHANGELOG.md`: one `## ` entry per version, newest first. The client shows
//! the entries as What's new, and the release tool publishes each as its
//! release notes.

use crate::update::parse_version;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<'a> {
    pub version: (u64, u64, u64),
    /// The text after `## `, which starts with the version, e.g. `0.12.0 (2026-12-20)`.
    pub heading: &'a str,
    /// Markdown, up to the next entry.
    pub body: &'a str,
}

/// Every entry, newest first. Text above the first `## ` heading is skipped.
/// Fails on a `## ` heading that doesn't start with a version, and on
/// versions that don't go strictly down.
pub fn parse(text: &str) -> Result<Vec<Entry<'_>>, String> {
    let Some(sections) = text.strip_prefix("## ").or_else(|| text.split_once("\n## ").map(|(_, rest)| rest)) else {
        return Ok(Vec::new());
    };
    let mut entries: Vec<Entry> = Vec::new();
    for section in sections.split("\n## ") {
        let (heading, body) = section.split_once('\n').unwrap_or((section, ""));
        let heading = heading.trim();
        let version = heading
            .split_whitespace()
            .next()
            .and_then(parse_version)
            .ok_or_else(|| format!("`## {heading}` doesn't start with a version"))?;
        if let Some(newer) = entries.last()
            && version >= newer.version
        {
            return Err(format!("`## {heading}` follows `## {}`: versions go newest first, once each", newer.heading));
        }
        entries.push(Entry { version, heading, body: body.trim() });
    }
    Ok(entries)
}
