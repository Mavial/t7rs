//! What's new: the notes in `CHANGELOG.md`, offered once in the sidebar after
//! T7 updates, and shown again from Settings → About.

use std::ops::Range;
use std::sync::{Arc, LazyLock};

use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, Galley, Painter, Rect, Sense, pos2, vec2};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use t7_proto::changelog::{self, Entry};
use t7_proto::update::parse_version;

use super::App;
use super::key_bindings::modal_closed;
use super::widgets::{dialog_footer, dialog_header};
use crate::bindings::Action;
use crate::theme::{self, Btn};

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
    notes: Vec<Note>,
}

struct Note {
    version: String,
    /// What the heading says after the version: its date.
    date: Option<String>,
    /// Unseen when the dialog opened.
    new: bool,
    sections: Vec<Section>,
}

/// The items under a `### ` heading.
#[derive(Debug, PartialEq)]
struct Section {
    /// Empty for items before the first heading.
    title: String,
    items: Vec<Vec<Span>>,
}

/// A run of an item's text, styled by what it was in the Markdown.
#[derive(Debug, PartialEq)]
enum Span {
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
    fn text(&self) -> &str {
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

/// Outer width of the dialog, and its least distance from the window's edges.
const DIALOG_W: f32 = 520.0;
const WINDOW_MARGIN: f32 = 24.0;
/// Height of every row of an item, whatever fonts it mixes, so rows are evenly spaced.
const LINE_H: f32 = 20.0;
const BULLET_D: f32 = 4.0;
/// From the bullets' left edge to the items' text.
const TEXT_X: f32 = 16.0;
/// Kept clear on the right for the scroll bar.
const BAR_GUTTER: f32 = 10.0;
const ITEM_GAP: f32 = 8.0;
const LABEL_ABOVE: f32 = 14.0;
const LABEL_BELOW: f32 = 6.0;
/// Above and below the line between two versions.
const RULE_GAP: f32 = 16.0;
const PILL_H: f32 = 18.0;
const PILL_PAD: f32 = 7.0;
const TEXT_SIZE: f32 = 13.5;
const CODE_SIZE: f32 = 12.0;
const CODE_BG_H: f32 = 16.0;
/// Left under the last row a viewport shows, clear of the next row's ink and
/// code backgrounds.
const BREAK_AIR: f32 = 2.0;

/// The notes laid out at one width, top to bottom.
struct Page {
    blocks: Vec<(f32, Block)>,
    height: f32,
    /// Where the viewport can end without cutting through a line: under each row.
    breaks: Vec<f32>,
}

enum Block {
    Version {
        version: Arc<Galley>,
        date: Option<Arc<Galley>>,
        new: Option<Arc<Galley>>,
    },
    Label(Arc<Galley>),
    /// `text` leaves room for the code spans, which `code` paints.
    Item {
        text: Arc<Galley>,
        code: Vec<Code>,
    },
    Rule,
}

/// A code span's part on one row of an item, relative to the item's text.
struct Code {
    background: Rect,
    pos: egui::Pos2,
    text: Arc<Galley>,
}

impl Page {
    fn new(p: &Painter, notes: &[Note], width: f32) -> Self {
        let mut page = Self { blocks: Vec::new(), height: 0.0, breaks: Vec::new() };
        let text_w = width - TEXT_X - BAR_GUTTER;
        let row_baseline = baseline(&p.layout_job(LayoutJob::single_section(" ".into(), row_format(theme::TEXT))));
        for (i, note) in notes.iter().enumerate() {
            if i > 0 {
                page.height += RULE_GAP;
                page.add(Block::Rule, 1.0);
                page.height += RULE_GAP;
            }
            let version = p.layout_no_wrap(note.version.clone(), FontId::proportional(15.0), theme::TEXT);
            let date = note.date.clone().map(|d| p.layout_no_wrap(d, FontId::proportional(12.0), theme::TEXT_FAINT));
            let new = note.new.then(|| p.layout_no_wrap("New".into(), FontId::proportional(11.0), theme::ACCENT_TEXT));
            let height = version.size().y.max(PILL_H);
            page.add(Block::Version { version, date, new }, height);
            page.breaks.push(page.height + BREAK_AIR);
            for section in &note.sections {
                if section.title.is_empty() {
                    page.height += ITEM_GAP;
                } else {
                    page.height += LABEL_ABOVE;
                    // The sidebar's group labels, like SERVERS.
                    let label = section.title.to_uppercase();
                    let label = p.layout_no_wrap(label, FontId::proportional(11.0), theme::TEXT_FAINT);
                    let height = label.size().y;
                    page.add(Block::Label(label), height);
                    page.height += LABEL_BELOW;
                }
                for (i, item) in section.items.iter().enumerate() {
                    if i > 0 {
                        page.height += ITEM_GAP;
                    }
                    let (job, code) = item_job(item, text_w);
                    let text = p.layout_job(job);
                    let code = code_spans(p, &text, &code, row_baseline);
                    let top = page.height;
                    page.breaks.extend(text.rows.iter().map(|row| top + row.rect().bottom() + BREAK_AIR));
                    let height = text.size().y;
                    page.add(Block::Item { text, code }, height);
                }
            }
        }
        page
    }

    fn add(&mut self, block: Block, height: f32) {
        self.blocks.push((self.height, block));
        self.height += height;
    }

    /// The tallest viewport up to `max` that ends under a row.
    fn viewport(&self, max: f32) -> f32 {
        if self.height <= max {
            return self.height;
        }
        self.breaks.iter().copied().filter(|&b| b <= max).reduce(f32::max).unwrap_or(max)
    }

    fn show(&self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), self.height), Sense::hover());
        let p = ui.painter();
        for (y, block) in &self.blocks {
            let top = rect.left_top() + vec2(0.0, *y);
            match block {
                Block::Version { version, date, new } => {
                    let center_y = top.y + version.size().y.max(PILL_H) / 2.0;
                    let pos = pos2(top.x, center_y - version.size().y / 2.0);
                    let mut right = pos.x + version.size().x;
                    if let Some(date) = date {
                        // On the version's baseline.
                        let y = pos.y + baseline(version) - baseline(date);
                        p.galley(pos2(right + 8.0, y), date.clone(), theme::TEXT_FAINT);
                        right += 8.0 + date.size().x;
                    }
                    p.galley(pos, version.clone(), theme::TEXT);
                    if let Some(new) = new {
                        let pill = Rect::from_min_size(
                            pos2(right + 8.0, center_y - PILL_H / 2.0),
                            vec2(new.size().x + 2.0 * PILL_PAD, PILL_H),
                        );
                        p.rect_filled(pill, PILL_H / 2.0, theme::ACCENT_BG);
                        p.galley(pill.center() - new.size() / 2.0, new.clone(), theme::ACCENT_TEXT);
                    }
                }
                Block::Label(label) => {
                    p.galley(top, label.clone(), theme::TEXT_FAINT);
                }
                Block::Item { text, code } => {
                    let first = text.rows.first().map_or(LINE_H / 2.0, |row| row.rect().center().y);
                    p.circle_filled(pos2(top.x + BULLET_D / 2.0, top.y + first), BULLET_D / 2.0, theme::TEXT_FAINT);
                    let origin = top + vec2(TEXT_X, 0.0);
                    p.galley(origin, text.clone(), theme::TEXT_DIM);
                    for code in code {
                        p.rect_filled(code.background.translate(origin.to_vec2()), 4.0, theme::SURFACE_ACTIVE);
                        p.galley(origin + code.pos.to_vec2(), code.text.clone(), theme::TEXT);
                    }
                }
                Block::Rule => {
                    p.rect_filled(Rect::from_min_size(top, vec2(rect.width(), 1.0)), 0.0, theme::BORDER);
                }
            }
        }
    }
}

/// Distance from a one-line galley's top to its baseline.
fn baseline(galley: &Galley) -> f32 {
    galley.rows.first().and_then(|row| row.glyphs.first()).map_or(0.0, |g| g.pos.y)
}

/// Every row of an item is `LINE_H` tall, whatever fonts it mixes.
fn row_format(color: egui::Color32) -> TextFormat {
    TextFormat { font_id: FontId::proportional(TEXT_SIZE), color, line_height: Some(LINE_H), ..Default::default() }
}

/// One item as one job, and the characters of each code span with the
/// no-break space on either side that pads its background. The job only
/// keeps room for the code: centered in the row like the job would put it,
/// it would sit higher than the text around it.
fn item_job(item: &[Span], width: f32) -> (LayoutJob, Vec<Range<usize>>) {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    let mut code = Vec::new();
    let mut chars = 0;
    for span in item {
        let text = span.text();
        let count = text.chars().count();
        match span {
            Span::Strong(_) => job.append(text, 0.0, row_format(theme::TEXT)),
            Span::Text(_) => job.append(text, 0.0, row_format(theme::TEXT_DIM)),
            Span::Code(_) => {
                let font_id = FontId::monospace(CODE_SIZE);
                job.append("\u{a0}", 0.0, row_format(theme::TEXT));
                job.append(text, 0.0, TextFormat { font_id, ..row_format(egui::Color32::TRANSPARENT) });
                job.append("\u{a0}", 0.0, row_format(theme::TEXT));
                code.push(chars..chars + count + 2);
                chars += 2;
            }
        }
        chars += count;
    }
    (job, code)
}

/// Each row's part of each code span: its text on the row's baseline, and a
/// background `CODE_BG_H` tall that never makes the row taller.
fn code_spans(p: &Painter, galley: &Galley, code: &[Range<usize>], row_baseline: f32) -> Vec<Code> {
    let mut spans = Vec::new();
    let mut first = 0;
    for row in &galley.rows {
        let in_row = |range: Range<usize>| {
            row.glyphs.iter().enumerate().filter(move |(i, _)| range.contains(&(first + i))).map(|(_, g)| g)
        };
        for range in code {
            let padded = in_row(range.clone());
            let Some((left, right)) = padded.map(|g| (g.pos.x, g.max_x())).reduce(|(l, _), (_, r)| (l, r)) else {
                continue;
            };
            let mut inner = in_row(range.start + 1..range.end - 1).peekable();
            let Some(x) = inner.peek().map(|g| g.pos.x) else { continue };
            let text = p.layout_no_wrap(inner.map(|g| g.chr).collect(), FontId::monospace(CODE_SIZE), theme::TEXT);
            let pos = row.pos + vec2(x, row_baseline - baseline(&text));
            let center = pos2(row.pos.x + f32::midpoint(left, right), pos.y + text.size().y / 2.0);
            let background = Rect::from_center_size(center, vec2(right - left, CODE_BG_H));
            spans.push(Code { background, pos, text });
        }
        first += row.glyphs.len() + usize::from(row.ends_with_newline);
    }
    spans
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

    pub(super) fn whats_new_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.whats_new else { return };
        let window = ctx.content_rect().size();
        let width = DIALOG_W.min(window.x - 2.0 * WINDOW_MARGIN);
        let max_h = (window.y - 200.0).clamp(140.0, 520.0);
        let mut close = false;
        let modal = theme::modal("whats-new").show(ctx, |ui| {
            ui.set_width(width - theme::modal_frame().total_margin().sum().x);
            dialog_header(ui, "What's new", "");
            let page = Page::new(ui.painter(), &dialog.notes, ui.available_width());
            let viewport = page.viewport(max_h);
            // Exactly `viewport` tall from the first frame, while the modal
            // still has less room than that.
            let scroll = egui::ScrollArea::vertical().min_scrolled_height(viewport).max_height(viewport);
            let scroll = scroll.auto_shrink(false);
            let shown = scroll.show(ui, |ui| page.show(ui)).inner_rect;
            if page.height > viewport {
                let line = Rect::from_min_size(shown.left_bottom(), vec2(shown.width(), 1.0));
                ui.painter().rect_filled(line, 0.0, theme::BORDER);
            }
            dialog_footer(ui, |ui| close = ui.add(Btn::secondary("Close")).clicked());
        });
        if close || modal_closed(&modal, self.pressed.contains(&Action::DismissDialog)) {
            self.whats_new = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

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
        let mut app = App::new(&egui::Context::default(), settings, None, Arc::new(|| {}));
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
