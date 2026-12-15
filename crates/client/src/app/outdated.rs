//! When a server needs a newer T7: find a release that speaks its protocol,
//! fetch it, and restart into it, connecting to that server.

use egui::RichText;

use super::App;
use super::key_bindings::modal_closed;
use super::widgets::dialog_footer;
use crate::bindings::Action;
use crate::theme::{self, Btn};
use crate::update::Status;

/// A server refused this build as too old.
pub(super) struct Outdated {
    pub(super) address: String,
    /// The oldest protocol the server accepts.
    pub(super) min_protocol: u16,
}

#[derive(Debug, PartialEq, Eq)]
enum Offer {
    /// This build doesn't update itself.
    Manual,
    Looking,
    Downloading(String),
    Restart(String),
    /// Even the newest release is too old for the server.
    NoRelease,
    Failed(String),
}

/// Only a release that speaks the server's protocol is offered, so
/// restarting into it can't lead back here.
fn offer(enabled: bool, status: Status, min_protocol: u16) -> Offer {
    if !enabled {
        return Offer::Manual;
    }
    match status {
        Status::Idle | Status::Checking => Offer::Looking,
        Status::Downloading(r) if r.protocol >= min_protocol => Offer::Downloading(r.version),
        Status::Ready(r) if r.protocol >= min_protocol => Offer::Restart(r.version),
        Status::Downloading(_) | Status::Ready(_) | Status::UpToDate => Offer::NoRelease,
        Status::Failed(e) => Offer::Failed(e),
    }
}

impl App {
    pub(super) fn outdated_dialog(&mut self, ctx: &egui::Context) {
        let Some(outdated) = &self.outdated else { return };
        let offer = offer(self.updater.enabled(), self.updater.status(), outdated.min_protocol);
        let title = format!("{} needs a newer T7", outdated.address);
        let (mut restart, mut retry, mut close) = (false, false, false);
        let modal = theme::modal("outdated").show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new(title).size(16.0).color(theme::TEXT));
            ui.add_space(6.0);
            let text = match &offer {
                Offer::Manual => {
                    "This build of T7 doesn't update itself. Install a newer one, then connect again.".into()
                }
                Offer::Looking => "Looking for a newer version…".into(),
                Offer::Downloading(version) => format!("Downloading T7 {version}…"),
                Offer::Restart(version) => format!("T7 {version} is ready. T7 restarts with it and joins this server."),
                Offer::NoRelease => "No released version of T7 can join this server yet. \
                                     It may run a build that hasn't been released."
                    .into(),
                Offer::Failed(e) => capitalized(e),
            };
            ui.horizontal_wrapped(|ui| {
                if matches!(offer, Offer::Looking | Offer::Downloading(_)) {
                    ui.add(egui::Spinner::new().size(13.0).color(theme::ACCENT_TEXT));
                }
                ui.label(RichText::new(text).size(12.5).color(theme::TEXT_DIM));
            });
            dialog_footer(ui, |ui| match &offer {
                Offer::Restart(_) => {
                    restart = ui.add(Btn::primary("Restart and connect")).clicked();
                    close = ui.add(Btn::secondary("Not now")).clicked();
                }
                Offer::Failed(_) => {
                    retry = ui.add(Btn::primary("Try again")).clicked();
                    close = ui.add(Btn::secondary("Close")).clicked();
                }
                _ => close = ui.add(Btn::secondary("Close")).clicked(),
            });
        });
        if restart {
            let address = self.outdated.take().expect("dialog open").address;
            self.restart_to_update(Some(&address));
        } else if retry {
            self.updater.check_now();
        } else if close || modal_closed(&modal, self.pressed.contains(&Action::DismissDialog)) {
            self.outdated = None;
        }
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use t7_proto::PROTOCOL_VERSION;

    use super::*;
    use crate::app::{Conn, Login};
    use crate::net::Ended;
    use crate::settings::Settings;
    use crate::update::{Release, Updater};

    #[test]
    fn only_a_release_that_speaks_the_servers_protocol_is_offered() {
        let min = PROTOCOL_VERSION + 1;
        let release = |protocol| Release { version: "0.12.0".into(), protocol };
        assert_eq!(offer(false, Status::Ready(release(min)), min), Offer::Manual);
        assert_eq!(offer(true, Status::Checking, min), Offer::Looking);
        assert_eq!(offer(true, Status::Downloading(release(min)), min), Offer::Downloading("0.12.0".into()));
        assert_eq!(offer(true, Status::Ready(release(min)), min), Offer::Restart("0.12.0".into()));
        // Newer than this build but still too old for the server.
        assert_eq!(offer(true, Status::Downloading(release(min - 1)), min), Offer::NoRelease);
        assert_eq!(offer(true, Status::Ready(release(min - 1)), min), Offer::NoRelease);
        assert_eq!(offer(true, Status::UpToDate, min), Offer::NoRelease);
        assert_eq!(offer(true, Status::Failed("couldn't".into()), min), Offer::Failed("couldn't".into()));
    }

    #[test]
    fn a_server_that_needs_a_newer_t7_starts_the_search() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), None, Arc::new(|| {}));
        app.updater = Updater::showing(Status::UpToDate);
        app.conn = Conn::Connecting(Login { address: "friday.example.com".into(), password: String::new() });
        app.on_closed(Ended::Outdated { min_protocol: PROTOCOL_VERSION + 1 });
        let outdated = app.outdated.as_ref().expect("asks for a newer T7");
        assert_eq!(outdated.address, "friday.example.com");
        assert_eq!(outdated.min_protocol, PROTOCOL_VERSION + 1);
        assert!(app.form.is_none(), "the connect form can't fix this");
        assert_eq!(app.updater.status(), Status::Checking);
    }
}
