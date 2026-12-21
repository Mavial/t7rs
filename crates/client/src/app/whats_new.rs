//! What's new: the notes in `CHANGELOG.md`, offered once in the sidebar after
//! T7 updates, and shown again from Settings → About.

use std::sync::LazyLock;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use rune::El;
use t7_proto::changelog::{self, Entry};
use t7_proto::update::parse_version;

use super::App;
use super::root::{DialogKind, Ui};
use super::widgets;

/// Built into T7, so no server or `latest.json` can change them.
static CHANGELOG: LazyLock<Vec<Entry<'static>>> = LazyLock::new(|| {
    changelog::parse(include_str!("../../../../CHANGELOG.md")).expect("a test checks that CHANGELOG.md reads")
});

/// The entries after `notes_seen`, up to the version running. A `notes_seen`
/// that is missing or isn't a version counts as the version before this one,
/// so only this version's notes are new.
fn unseen<'e, 'a>(notes_seen: Option<&str>, running: (u64, u64, u64), entries: &'e [Entry<'a>]) -> &'e [Entry<'a>] {
    let seen = notes_seen.and_then(parse_version);
    if seen.is_some_and(|seen| seen >= running) {
        return &[];
    }
    // Newest first, so the unseen entries are next to each other.
    let newest = entries.partition_point(|e| e.version > running);
    let oldest = entries.partition_point(|e| seen.map_or(e.version >= running, |seen| e.version > seen));
    &entries[newest..oldest]
}

/// Every entry, newest first, read once when the dialog opens.
pub(super) struct Dialog {
    pub(super) notes: Vec<Note>,
}

pub(super) struct Note {
    pub(super) version: String,
    /// What the heading says after the version: its date.
    pub(super) date: Option<String>,
    /// Unseen when the dialog opened.
    pub(super) new: bool,
    pub(super) sections: Vec<Section>,
}

/// The items under a `### ` heading.
#[derive(Debug, PartialEq)]
pub(super) struct Section {
    /// Empty for items before the first heading.
    pub(super) title: String,
    pub(super) items: Vec<Vec<Span>>,
}

/// A run of an item's text, styled by what it was in the Markdown.
#[derive(Debug, PartialEq)]
pub(super) enum Span {
    /// `**…**`: the item's lead-in, or the name of something to click.
    Strong(String),
    Text(String),
    /// `` `…` ``: the name of a file or setting.
    Code(String),
}

impl Dialog {
    /// Reads every entry's notes, marking those in `unseen` as new.
    pub(super) fn new(entries: &[Entry], unseen: &[Entry]) -> Self {
        let note = |e: &Entry| {
            let (version, rest) = e.heading.split_once(char::is_whitespace).unwrap_or((e.heading, ""));
            let date = rest.trim().trim_start_matches(['(', '-', '–', '—']).trim_end_matches(')').trim();
            Note {
                version: version.to_owned(),
                date: (!date.is_empty()).then(|| date.to_owned()),
                new: unseen.iter().any(|u| u.version == e.version),
                sections: sections(e.body),
            }
        };
        Self { notes: entries.iter().map(note).collect() }
    }
}

/// Reads an entry's Markdown: `### ` headings start sections, and each
/// top-level list item or paragraph is an item. Bold, code and plain text
/// keep their kind; anything else, like a link or a nested list, is read as
/// its plain text.
fn sections(markdown: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    let (mut depth, mut strong) = (0usize, 0usize);
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Heading { .. }) => end_item(&mut sections, &mut spans),
            Event::End(TagEnd::Heading(_)) => {
                let title = spans.drain(..).map(Span::into_text).collect::<String>().trim().to_owned();
                sections.push(Section { title, items: Vec::new() });
            }
            Event::Start(Tag::Item) => {
                if depth == 0 {
                    end_item(&mut sections, &mut spans);
                } else {
                    push(&mut spans, Span::Text(" ".into()));
                }
                depth += 1;
            }
            Event::End(TagEnd::Item) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end_item(&mut sections, &mut spans);
                }
            }
            Event::Start(Tag::Paragraph | Tag::CodeBlock(_) | Tag::BlockQuote(_)) => {
                push(&mut spans, Span::Text(" ".into()));
            }
            Event::End(TagEnd::Paragraph | TagEnd::CodeBlock | TagEnd::BlockQuote(_)) if depth == 0 => {
                end_item(&mut sections, &mut spans);
            }
            Event::Start(Tag::Strong) => strong += 1,
            Event::End(TagEnd::Strong) => strong = strong.saturating_sub(1),
            Event::Text(text) => {
                let text = text.replace('\n', " ");
                push(&mut spans, if strong > 0 { Span::Strong(text) } else { Span::Text(text) });
            }
            Event::Code(code) => push(&mut spans, Span::Code(code.into_string())),
            Event::SoftBreak | Event::HardBreak => push(&mut spans, Span::Text(" ".into())),
            _ => {}
        }
    }
    end_item(&mut sections, &mut spans);
    sections
}

impl Span {
    pub(super) fn text(&self) -> &str {
        match self {
            Self::Strong(t) | Self::Text(t) | Self::Code(t) => t,
        }
    }

    fn into_text(self) -> String {
        match self {
            Self::Strong(t) | Self::Text(t) | Self::Code(t) => t,
        }
    }
}

/// Adds `span` to the item being read, joining it to the last span of its kind.
fn push(spans: &mut Vec<Span>, span: Span) {
    match (spans.last_mut(), span) {
        (Some(Span::Strong(a)), Span::Strong(b)) | (Some(Span::Text(a)), Span::Text(b)) => a.push_str(&b),
        // The space that keeps two blocks apart; none at the start or after one.
        (None, Span::Text(b)) if b.trim().is_empty() => {}
        (_, span) => spans.push(span),
    }
}

/// Ends the item being read, trimmed, unless it has no text.
fn end_item(sections: &mut Vec<Section>, spans: &mut Vec<Span>) {
    let mut item: Vec<Span> = std::mem::take(spans);
    if let Some(Span::Strong(t) | Span::Text(t)) = item.first_mut() {
        *t = t.trim_start().to_owned();
    }
    if let Some(Span::Strong(t) | Span::Text(t)) = item.last_mut() {
        *t = t.trim_end().to_owned();
    }
    item.retain(|span| !span.text().is_empty());
    if item.is_empty() {
        return;
    }
    if sections.is_empty() {
        sections.push(Section { title: String::new(), items: Vec::new() });
    }
    sections.last_mut().expect("a section").items.push(item);
}

impl App {
    /// What T7 offers until the person opens or closes it.
    pub(super) fn unseen_notes(&self) -> &'static [Entry<'static>] {
        let Some(running) = parse_version(self.version) else { return &[] };
        unseen(self.settings.notes_seen.as_deref(), running, &CHANGELOG)
    }

    pub(super) fn open_whats_new(&mut self) {
        self.whats_new = Some(Dialog::new(&CHANGELOG, self.unseen_notes()));
        self.saw_notes();
    }

    /// Ends the offer by recording this version in `notes_seen`. With nothing
    /// unseen it changes nothing, so `notes_seen` never goes down.
    pub(super) fn saw_notes(&mut self) {
        if !self.unseen_notes().is_empty() {
            self.settings.notes_seen = Some(self.version.to_owned());
        }
    }
}

/// The release notes. U2 stub; S4 draws them.
pub(super) fn whats_new_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::WhatsNew, "What's new", None, ui);
}

/// The sidebar's "what's new" banner, while this version's notes are unseen.
/// U2 stub; S4 draws it and S1 places it.
pub(super) fn banner(_app: &App, _ui: &mut Ui) -> Option<El> {
    None
}

#[cfg(test)]
mod tests {
    use t7_proto::model::ServerView;
    use t7_proto::perms::Permissions;
    use t7_proto::{PROTOCOL_VERSION, ServerInfo};

    use super::*;
    use crate::app::sidebar::Banner;
    use crate::app::{Conn, Login};
    use crate::net::{Ended, ServerKey};
    use crate::settings::Settings;
    use crate::update::{Release, Status, Updater, VERSION};

    #[test]
    fn the_changelog_reads_and_has_notes_up_to_this_version() {
        let newest = CHANGELOG.first().expect("CHANGELOG.md has an entry");
        let this = parse_version(VERSION).unwrap();
        assert!(newest.version >= this, "CHANGELOG.md has no notes for {VERSION}: add them");
    }

    #[test]
    fn reads_bold_text_and_code_in_order_and_anything_else_as_text() {
        use Span::{Code, Strong, Text};
        let markdown = "### New\n\n- **Lead.** Text with `code` in it.\n- A [link](https://example.com) and\n  \
                        - a nested item\n\nA paragraph, *emphasized*.\n\n### Changed\n\n- Last.\n";
        let s = str::to_owned;
        let new = vec![
            vec![Strong(s("Lead.")), Text(s(" Text with ")), Code(s("code")), Text(s(" in it."))],
            vec![Text(s("A link and a nested item"))],
            vec![Text(s("A paragraph, emphasized."))],
        ];
        let changed = vec![vec![Text(s("Last."))]];
        assert_eq!(
            sections(markdown),
            [Section { title: s("New"), items: new }, Section { title: s("Changed"), items: changed }]
        );
    }

    #[test]
    fn reads_the_date_after_the_version() {
        let entries = changelog::parse("## 0.13.0 (2026-12-20)\n- Sound.\n## 0.12.0\n- Chat.\n").unwrap();
        let dialog = Dialog::new(&entries, &entries[..1]);
        let read: Vec<_> = dialog.notes.iter().map(|n| (n.version.as_str(), n.date.as_deref(), n.new)).collect();
        assert_eq!(read, [("0.13.0", Some("2026-12-20"), true), ("0.12.0", None, false)]);
    }

    /// The cases of the What's new flow that depend on `notes_seen` and the
    /// version running alone.
    #[test]
    fn offers_the_notes_after_seen_up_to_this_version() {
        let entries = changelog::parse("## 0.14.0\n## 0.13.0\n## 0.12.0\n## 0.11.9\n## 0.9.0\n").unwrap();
        #[rustfmt::skip]
        let cases: [(&str, Option<&str>, &str, &[&str]); 14] = [
            ("first start: the new settings have this version", Some("0.12.0"), "0.12.0", &[]),
            ("updated from 0.11, whose settings have no notes_seen", None, "0.12.0", &["0.12.0"]),
            ("updated from 0.12 to 0.13", Some("0.12.0"), "0.13.0", &["0.13.0"]),
            ("skipped from 0.12 to 0.14", Some("0.12.0"), "0.14.0", &["0.14.0", "0.13.0"]),
            ("started the same version again after opening or closing", Some("0.13.0"), "0.13.0", &[]),
            ("ignored the offer and quit", Some("0.12.0"), "0.13.0", &["0.13.0"]),
            ("went back from 0.13 to 0.12", Some("0.13.0"), "0.12.0", &[]),
            ("settings set aside, so no notes_seen", None, "0.13.0", &["0.13.0"]),
            ("notes_seen edited into something else", Some("thirteen"), "0.13.0", &["0.13.0"]),
            ("restarted into an update that came while 0.13 was unseen", Some("0.12.0"), "0.14.0", &["0.14.0", "0.13.0"]),
            ("dev build with no notes for its version", Some("0.13.0"), "0.13.1", &[]),
            ("dev build with no notes for its version, no notes_seen", None, "0.13.1", &[]),
            ("notes newer than the version running", Some("0.11.9"), "0.13.0", &["0.13.0", "0.12.0"]),
            ("versions compare as numbers", Some("0.9.0"), "0.12.0", &["0.12.0", "0.11.9"]),
        ];
        for (case, seen, running, offered) in cases {
            let got: Vec<_> =
                unseen(seen, parse_version(running).unwrap(), &entries).iter().map(|e| e.heading).collect();
            assert_eq!(got, offered, "{case}");
        }
    }

    /// T7 0.12.0, whose notes are in `CHANGELOG.md`.
    fn running_0_12(notes_seen: Option<&str>) -> App {
        let settings = Settings { notes_seen: notes_seen.map(str::to_owned), ..Settings::default() };
        let mut app = App::new(settings, None);
        app.version = "0.12.0";
        app
    }

    #[test]
    fn the_banner_slot_shows_a_lost_connection_then_an_update_then_whats_new() {
        let mut app = running_0_12(None);
        assert!(matches!(app.banner(), Some(Banner::WhatsNew)));
        app.updater = Updater::showing(Status::Ready(Release { version: "0.13.0".into(), protocol: PROTOCOL_VERSION }));
        assert!(matches!(app.banner(), Some(Banner::UpdateReady(_))), "an update downloaded while it's unseen");

        let address = "127.0.0.1:9";
        let login = Login { address: address.into(), password: String::new() };
        app.conn = Conn::Connected { server: ServerKey::of(address), login };
        let info = ServerInfo { name: "Friday Night".into(), welcome: String::new(), max_clients: 32 };
        app.view = Some(ServerView::new(1, info, vec![], vec![], Permissions::default()));
        app.on_closed(Ended::Failed("timed out".into()));
        assert!(matches!(app.banner(), Some(Banner::Lost(_))), "a lost connection comes first");

        app.updater = Updater::showing(Status::UpToDate);
        assert!(matches!(app.banner(), Some(Banner::Lost(_))));
        app.reconnect();
        assert!(matches!(app.banner(), Some(Banner::WhatsNew)), "the offer is back after reconnecting");
        assert_eq!(app.settings().notes_seen, None, "showing the offer doesn't record it");
    }

    #[test]
    fn opening_or_closing_the_offer_records_this_version() {
        let mut app = running_0_12(Some("0.11.0"));
        app.open_whats_new();
        assert_eq!(app.settings().notes_seen.as_deref(), Some("0.12.0"));
        assert!(app.banner().is_none());
        let dialog = app.whats_new.as_ref().expect("the dialog is open");
        let newest = &dialog.notes[0];
        assert_eq!((newest.version.as_str(), newest.new), ("0.12.0", true), "and still marks what was new");

        let mut app = running_0_12(Some("0.11.0"));
        app.saw_notes();
        assert_eq!(app.settings().notes_seen.as_deref(), Some("0.12.0"));
        assert!(app.banner().is_none());
        assert!(app.whats_new.is_none(), "closing the offer doesn't open it");

        let restarted = running_0_12(app.settings().notes_seen.as_deref());
        assert!(restarted.banner().is_none(), "no offer until the next update");
    }

    #[test]
    fn going_back_to_an_older_version_never_lowers_notes_seen() {
        let mut app = running_0_12(Some("0.13.0"));
        assert!(app.banner().is_none());
        app.open_whats_new();
        app.saw_notes();
        assert_eq!(app.settings().notes_seen.as_deref(), Some("0.13.0"));
        let dialog = app.whats_new.as_ref().expect("the dialog is open");
        assert!(dialog.notes.iter().all(|note| !note.new));
    }

    #[test]
    fn opening_it_with_nothing_new_changes_nothing() {
        let mut seen = running_0_12(Some("0.12.0"));
        let mut dev_build = running_0_12(None);
        dev_build.version = "0.12.1";
        for app in [&mut seen, &mut dev_build] {
            let before = app.settings().clone();
            app.open_whats_new();
            assert!(app.whats_new.is_some());
            assert_eq!(app.settings(), &before);
        }
    }
}
