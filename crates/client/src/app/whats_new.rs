//! What's new: the notes in `CHANGELOG.md`, offered once in the sidebar after
//! T7 updates, and shown again from Settings → About.

use std::sync::LazyLock;

use egui::{CornerRadius, Margin, RichText};
use t7_proto::changelog::{self, Entry};
use t7_proto::update::parse_version;

use super::App;
use super::key_bindings::modal_closed;
use super::markdown::Body;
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

/// Every entry, newest first.
pub(super) struct Dialog {
    notes: Vec<Note>,
}

struct Note {
    heading: &'static str,
    /// Unseen when the dialog opened.
    new: bool,
    body: Body,
}

impl App {
    /// What T7 offers until the person opens or closes it.
    pub(super) fn unseen_notes(&self) -> &'static [Entry<'static>] {
        let Some(running) = parse_version(self.version) else { return &[] };
        unseen(self.settings.notes_seen.as_deref(), running, &CHANGELOG)
    }

    pub(super) fn open_whats_new(&mut self) {
        let unseen = self.unseen_notes();
        let note = |e: &'static Entry| Note {
            heading: e.heading,
            new: unseen.iter().any(|u| u.version == e.version),
            body: Body::parse(e.body.to_owned()),
        };
        self.whats_new = Some(Dialog { notes: CHANGELOG.iter().map(note).collect() });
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
        let mut close = false;
        let height = (ctx.content_rect().height() - 220.0).clamp(160.0, 480.0);
        let modal = theme::modal("whats-new").show(ctx, |ui| {
            ui.set_width(500.0);
            dialog_header(ui, "What's new", "");
            egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                for (i, note) in dialog.notes.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(18.0);
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(note.heading).size(16.0).strong().color(theme::TEXT));
                        if note.new {
                            new_tag(ui);
                        }
                    });
                    ui.add_space(2.0);
                    note.body.show(ui, &mut self.markdown_cache, None);
                }
            });
            dialog_footer(ui, |ui| close = ui.add(Btn::secondary("Close")).clicked());
        });
        if close || modal_closed(&modal, self.pressed.contains(&Action::DismissDialog)) {
            self.whats_new = None;
        }
    }
}

fn new_tag(ui: &mut egui::Ui) {
    let frame = egui::Frame::new().fill(theme::ACCENT_BG).corner_radius(CornerRadius::same(4));
    frame.inner_margin(Margin::symmetric(6, 1)).show(ui, |ui| {
        ui.label(RichText::new("New").size(11.0).color(theme::ACCENT_TEXT));
    });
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
        assert_eq!((newest.heading, newest.new), ("0.12.0", true), "and still marks what was new");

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
