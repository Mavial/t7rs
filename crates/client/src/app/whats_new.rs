//! What's new: the notes in `CHANGELOG.md`, offered once in the sidebar after
//! T7 updates, and shown again from Settings → About.

use std::sync::LazyLock;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use rune::{Color, Cursor, El, ScrollSpec, TextStyle, Transition, col, rich, row, rule, text};
use rune_kit::ControlSize;
use t7_proto::changelog::{self, Entry};
use t7_proto::update::parse_version;

use super::App;
use super::root::{DialogKind, Ui};
use super::sidebar::Banner;
use super::widgets;
use crate::icons::Icon;
use crate::theme::{self, kit, space};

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

// ---------------------------------------------------------------------------
// The notes

/// Every row of an item is this tall, whatever fonts it mixes, so rows are evenly spaced.
const LINE_H: f32 = 20.0;
const TEXT_SIZE: f32 = 13.5;
const CODE_SIZE: f32 = 12.0;
const BULLET_D: f32 = 4.0;
/// Kept clear on the right for the scroll bar.
const BAR_GUTTER: f32 = 10.0;
const ITEM_GAP: f32 = 8.0;
/// Above and below the line between two versions.
const RULE_GAP: f32 = 16.0;
const PILL_H: f32 = 18.0;

/// The release notes, newest first, the versions not seen yet marked New.
/// The notes are as tall as they need, up to a viewport that leaves the
/// window room around the dialog; past that they scroll, their edge fading
/// where more is hidden. Its size is known from the first frame, so it holds
/// still while it opens.
pub(super) fn whats_new_dialog(app: &App, ui: &mut Ui) {
    let Some(dialog) = &app.whats_new else { return };
    let kind = DialogKind::WhatsNew;
    let k = kit();
    let (_, window_h) = ui.cx.window_size();
    let viewport = (window_h - 200.0).clamp(140.0, 520.0);
    let notes = col()
        .key("whats-new-notes")
        .w_full()
        .max_h(viewport)
        .min_h(0.0)
        .shrink()
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(24.0)
        .child(col().w_full().pr(BAR_GUTTER).children(dialog.notes.iter().enumerate().map(|(i, n)| note(n, i == 0))));
    let close = widgets::secondary("Close")
        .on_press(move |app: &mut App| app.dismiss(kind))
        .build(k)
        .key(format!("{}-cancel", kind.key()));
    widgets::dialog(kind, "What's new").child(notes).footer(widgets::footer([close])).build(k, ui.layer);
}

/// One version's notes: its number, date and whether it is new, then its
/// sections.
fn note(note: &Note, first: bool) -> El {
    let c = &kit().c;
    let heading = row()
        .key(format!("whats-new-{}", note.version))
        .h(PILL_H.max(20.0))
        .gap(space::MD)
        .items_center()
        .child(text(note.version.clone()).font(TextStyle::new(15.0, 600.0).lh(20.0)).color(c.text_base))
        .children(note.date.clone().map(|date| text(date).font(TextStyle::new(12.0, 400.0)).color(c.text_faint)))
        .children(note.new.then(new_pill));
    col()
        .w_full()
        .children((!first).then(|| rule(1.0, c.border_base).w_full().my(RULE_GAP)))
        .child(heading)
        .children(note.sections.iter().map(section))
}

/// Marks the versions T7 updated past since the notes were last seen.
fn new_pill() -> El {
    row()
        .h(PILL_H)
        .px(7.0)
        .radius(PILL_H / 2.0)
        .fill(theme::accent_wash())
        .items_center()
        .child(text("New").font(TextStyle::new(11.0, 500.0)).color(kit().c.text_accent))
}

/// A `### ` heading's items, under the heading in small capitals as the
/// sidebar's group labels are.
fn section(section: &Section) -> El {
    let label = (!section.title.is_empty()).then(|| widgets::section(&section.title).mt(14.0).mb(6.0));
    col()
        .w_full()
        .gap(ITEM_GAP)
        .pt(if label.is_some() { 0.0 } else { ITEM_GAP })
        .children(label)
        .children(section.items.iter().map(|spans| item(spans)))
}

/// One item: a bullet on its first line, then its text with what was bold
/// in the main ink and code in a mono chip.
fn item(spans: &[Span]) -> El {
    let c = &kit().c;
    let mut content = String::new();
    let mut styled = Vec::new();
    for span in spans {
        let start = content.len();
        match span {
            Span::Strong(t) => {
                content.push_str(t);
                styled.push(rune::Span::new(start, content.len()).weight(500.0).color(c.text_base));
            }
            Span::Text(t) => content.push_str(t),
            Span::Code(t) => {
                // A no-break space on either side keeps the chip clear of its neighbours.
                content.push('\u{a0}');
                let start = content.len();
                content.push_str(t);
                let chip = rune::Span::new(start, content.len()).mono().size(CODE_SIZE).color(c.text_base);
                styled.push(chip.bg(c.layer_03, 3.0));
                content.push('\u{a0}');
            }
        }
    }
    row()
        .w_full()
        .gap(space::MD + space::XS)
        .items_start()
        .child(widgets::dot(c.text_faint, BULLET_D).mt((LINE_H - BULLET_D) / 2.0))
        .child(
            rich(content, styled)
                .font(TextStyle::new(TEXT_SIZE, 400.0).lh(LINE_H))
                .color(c.text_muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

// ---------------------------------------------------------------------------
// The banner

/// The banner above your name in the sidebar, when something wants you: the
/// connection was lost, an update is ready, or this version's notes are
/// unseen, in that order. S1 places it. It rises into its slot as it
/// arrives, and its slot closes as it leaves.
pub(super) fn banner(app: &App, _ui: &mut Ui) -> Option<El> {
    let k = kit();
    let shell = |fill: Color| {
        row()
            .key("banner")
            .w_full()
            .min_h(40.0)
            .px(10.0)
            .py(space::MD)
            .gap(space::MD)
            .items_center()
            .radius(8.0)
            .fill(fill)
            .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()).hold_layout())
    };
    let small = |button: rune_kit::Button, help: &str| {
        button.control_size(ControlSize::Small).help(help).build(k).key("banner-action")
    };
    Some(match app.banner()? {
        Banner::UpdateReady(version) => shell(theme::accent_wash())
            .child(widgets::icon(Icon::Update, 14.0, k.c.text_accent))
            .child(headline(format!("T7 {version} is ready"), None))
            .child(small(
                widgets::primary("Restart").on_press(|app: &mut App| app.restart_to_update(None)),
                "T7 restarts with the update and reconnects.",
            )),
        Banner::Lost(why) => shell(theme::red().alpha(0.12))
            .child(widgets::icon(Icon::Warning, 14.0, theme::red()))
            .child(headline(why.headline, Some(why.detail)))
            .child(small(
                widgets::secondary("Reconnect").on_press(|app: &mut App| app.reconnect()),
                "Connect to this server again",
            )),
        Banner::WhatsNew => {
            // All of it opens the notes but its ✕, which ends the offer.
            let offer = format!("What's new in T7 {}", app.version);
            let close = widgets::icon_button(Icon::Cross, "Close")
                .on_press(|app: &mut App| app.saw_notes())
                .build(k)
                .key("banner-close")
                .size(20.0, 20.0);
            shell(theme::accent_wash())
                .hover(k.c.bg_accent.alpha(0.26))
                .cursor(Cursor::Pointer)
                .role("button")
                .label(offer.clone())
                .help("See what changed")
                .on_press(|app: &mut App| app.open_whats_new())
                .child(widgets::icon(Icon::Star, 14.0, k.c.text_accent))
                .child(
                    text(offer)
                        .font(TextStyle::new(12.5, 500.0))
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(close)
        }
    })
}

/// A banner's text: what happened, and why under it when there is a why.
fn headline(headline: String, detail: Option<String>) -> El {
    let c = &kit().c;
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(1.0)
        .child(text(headline).font(TextStyle::new(12.5, 500.0)).color(c.text_base).wrap())
        .children(detail.map(|detail| text(detail).font(theme::text().small).color(c.text_muted).wrap()))
}

#[cfg(test)]
mod tests {
    use t7_proto::model::ServerView;
    use t7_proto::perms::Permissions;
    use t7_proto::{PROTOCOL_VERSION, ServerInfo};

    use rune::{ElementInfo, TouchPhase};

    use super::*;
    use crate::app::harness::{self, DT, LARGE, Rt, SMALL, click, connected, hover, runtime, settle};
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

    // -----------------------------------------------------------------------
    // In the window

    /// Santi on Friday Night in T7 0.12.0, its notes not seen yet.
    fn updated(mut app: App) -> App {
        app.version = "0.12.0";
        app.settings.notes_seen = None;
        app
    }

    /// The same, with Settings open on About.
    fn about() -> App {
        updated((harness::named("43-settings-about").make)())
    }

    /// The window around `app`, its first animations over.
    fn window(app: App, size: (f32, f32)) -> Rt {
        let mut rt = runtime(app, size);
        settle(&mut rt);
        rt
    }

    /// Opens the notes from Settings → About: with its What's new button
    /// once the settings view has one (`settings-whats-new`), till then the
    /// way that button does.
    fn open_from_about(rt: &mut Rt, tapped: bool) {
        match rt.find("settings-whats-new") {
            Some(_) if tapped => tap(rt, "settings-whats-new"),
            Some(_) => click(rt, "settings-whats-new"),
            None => rt.update(|app, _| app.open_whats_new()),
        }
        settle(rt);
    }

    /// A finger's tap on the element keyed `key`.
    fn tap(rt: &mut Rt, key: &str) {
        let (x, y) = harness::center(rt, key);
        rt.touch(1, TouchPhase::Started, x, y, 0.0);
        rt.frame(DT);
        rt.touch(1, TouchPhase::Ended, x, y, 0.05);
        rt.frame(DT);
    }

    fn element(rt: &Rt, key: &str) -> Option<ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key))
    }

    #[test]
    fn whats_new_opens_from_the_banner_and_from_about() {
        let mut rt = window(updated(connected()), LARGE);
        click(&mut rt, "banner");
        assert!(rt.state.whats_new.is_some(), "the banner opens it");
        assert_eq!(rt.state.settings().notes_seen.as_deref(), Some("0.12.0"));
        assert!(rt.state.banner().is_none());
        settle(&mut rt);
        assert!(rt.find("banner").is_none(), "and the banner goes");
        click(&mut rt, "dialog-whats-new-cancel");
        assert!(rt.state.whats_new.is_none());

        let mut rt = window(about(), LARGE);
        open_from_about(&mut rt, false);
        assert!(rt.state.whats_new.is_some(), "Settings → About opens it");
        assert_eq!(rt.state.settings().notes_seen.as_deref(), Some("0.12.0"));
        click(&mut rt, "dialog-whats-new-cancel");
        assert!(rt.state.whats_new.is_none() && rt.state.settings_dialog.is_some(), "back in Settings");
    }

    #[test]
    fn whats_new_holds_still_from_the_first_frame_it_shows() {
        let opened: fn() -> App = || {
            let mut app = updated(connected());
            app.open_whats_new();
            app
        };
        let two_versions = harness::named("79-whats-new-two-versions-small").make;
        for (name, make, size) in
            [("large", opened, LARGE), ("small", opened, SMALL), ("two versions", two_versions, SMALL)]
        {
            // The runtime has drawn its first frame.
            let mut rt = runtime(make(), size);
            let first = rt.state.whats_new.as_ref().map(|dialog| dialog.notes[0].version.clone()).expect("open");
            let keys = ["dialog-whats-new-cancel", "whats-new-notes", &format!("whats-new-{first}")];
            let mut frames = Vec::new();
            for _ in 0..8 {
                let laid_out: Vec<_> = keys.iter().map(|key| element(&rt, key).map(|e| e.target)).collect();
                frames.push(laid_out);
                rt.frame(DT);
            }
            for (key, at) in keys.iter().zip(&frames[0]) {
                assert!(at.is_some(), "{name}: {key} shows from the first frame");
            }
            // It opens with an animation, but where everything lands is
            // known from the first frame: nothing moves once it shows.
            assert!(frames.windows(2).all(|w| w[0] == w[1]), "{name}: the notes moved: {frames:?}");
        }
    }

    #[test]
    fn all_of_the_banner_opens_the_notes() {
        let [x, y, w, h] = element(&window(updated(connected()), LARGE), "banner").expect("the banner").target;
        // Its star at the left end, its text, and the space before the ✕.
        for (what, at) in [("star", x + 18.0), ("text", x + 70.0), ("space", x + w - 44.0)] {
            let mut rt = window(updated(connected()), LARGE);
            let y = y + h / 2.0;
            rt.pointer_move(at, y);
            rt.frame(DT);
            rt.pointer_down(at, y);
            rt.frame(DT);
            rt.pointer_up(at, y);
            rt.frame(DT);
            assert!(rt.state.whats_new.is_some(), "a click on the banner's {what} opens the notes");
        }
    }

    #[test]
    fn whats_new_tapped_open_in_settings_shows_on_top() {
        let mut rt = window(updated(connected()), LARGE);
        tap(&mut rt, "banner");
        settle(&mut rt);
        tap(&mut rt, "dialog-whats-new-cancel");
        assert!(rt.state.whats_new.is_none());

        // Opened from the banner first, the notes would sit below a
        // Settings opened later, unless only one of the two is drawn.
        rt.update(|app, _| app.settings_dialog = about().settings_dialog);
        settle(&mut rt);
        open_from_about(&mut rt, true);
        tap(&mut rt, "dialog-whats-new-cancel");
        assert!(rt.state.whats_new.is_none(), "its Close button is on top and takes the tap");
        assert!(rt.state.settings_dialog.is_some(), "back in Settings");
    }

    #[test]
    fn ignoring_the_banner_keeps_the_offer_and_closing_it_ends_it() {
        let mut rt = window(updated(connected()), LARGE);
        hover(&mut rt, "banner");
        settle(&mut rt);
        let saved = rt.state.settings().clone();
        assert_eq!(saved.notes_seen, None, "showing the offer records nothing");
        let mut next_launch = App::new(saved, None);
        next_launch.version = "0.12.0";
        assert!(matches!(next_launch.banner(), Some(Banner::WhatsNew)), "so the next launch offers it again");

        let [.., tall] = element(&rt, "banner").expect("the banner").target;
        click(&mut rt, "banner-close");
        assert_eq!(rt.state.settings().notes_seen.as_deref(), Some("0.12.0"));
        assert!(rt.state.banner().is_none() && rt.state.whats_new.is_none(), "the ✕ ends the offer, notes unopened");
        // It leaves by closing its slot, not as a ghost over what moved up.
        rt.frame(DT);
        let leaving = element(&rt, "banner").filter(|e| e.exiting).expect("the banner animates out");
        assert!(leaving.rect[3] < tall, "its slot closes as it goes: {:?}", leaving.rect);
        settle(&mut rt);
        assert!(element(&rt, "banner").is_none());
    }
}
