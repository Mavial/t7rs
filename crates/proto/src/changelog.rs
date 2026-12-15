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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_version_under_its_heading() {
        let text = "# Changelog\n\nAbout these notes.\n\n## 0.13.0 (2026-12-20)\n\n### New\n\n- Sound.\n\n\
                    ## 0.12.0\n- Chat.\n";
        let entries = parse(text).unwrap();
        assert_eq!(
            entries,
            [
                Entry { version: (0, 13, 0), heading: "0.13.0 (2026-12-20)", body: "### New\n\n- Sound." },
                Entry { version: (0, 12, 0), heading: "0.12.0", body: "- Chat." },
            ]
        );
    }

    #[test]
    fn reads_windows_line_ends_and_a_file_without_a_preamble() {
        let entries = parse("## 0.12.0\r\n- Chat.\r\n\r\n## 0.11.0\r\n").unwrap();
        let read: Vec<_> = entries.iter().map(|e| (e.version, e.heading, e.body)).collect();
        assert_eq!(read, [((0, 12, 0), "0.12.0", "- Chat."), ((0, 11, 0), "0.11.0", "")]);
    }

    #[test]
    fn a_file_without_entries_has_none() {
        assert_eq!(parse("# Changelog\n\nNothing yet.\n"), Ok(vec![]));
        assert_eq!(parse(""), Ok(vec![]));
    }

    #[test]
    fn refuses_a_heading_without_a_version() {
        assert!(parse("## 0.12.0\n- Chat.\n## Unreleased\n- Sound.\n").is_err());
        assert!(parse("## Next (0.13.0)\n").is_err());
        assert!(parse("## \n").is_err());
        assert!(parse("## ").is_err());
        assert!(parse("## 0.12\n").is_err());
    }

    #[test]
    fn refuses_versions_out_of_order() {
        assert!(parse("## 0.11.0\n## 0.12.0\n").is_err());
        assert!(parse("## 0.12.0\n## 0.12.0 (again)\n").is_err());
        assert!(parse("## 0.12.0\n## 0.11.9\n## 0.9.0\n").is_ok(), "compared as numbers");
    }
}
