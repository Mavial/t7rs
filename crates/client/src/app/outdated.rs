//! When a server needs a newer T7: find a release that speaks its protocol,
//! fetch it, and restart into it, connecting to that server.

use rune_kit::Loader;

use super::App;
use super::root::{DialogKind, Ui};
use super::widgets;
use crate::theme::kit;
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

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

impl Offer {
    /// What the dialog says about it.
    fn text(&self) -> String {
        match self {
            Self::Manual => "This build of T7 doesn't update itself. Install a newer one, then connect again.".into(),
            Self::Looking => "Looking for a newer version…".into(),
            Self::Downloading(version) => format!("Downloading T7 {version}…"),
            Self::Restart(version) => format!("T7 {version} is ready. T7 restarts with it and joins this server."),
            Self::NoRelease => {
                "No released version of T7 can join this server yet. It may run a build that hasn't been released."
                    .into()
            }
            Self::Failed(e) => capitalized(e),
        }
    }

    /// Still on its way: the dialog spins while it is.
    fn working(&self) -> bool {
        matches!(self, Self::Looking | Self::Downloading(_))
    }
}

/// The server needs a newer T7: T7 looks for one that can join it, fetches
/// it, and offers to restart into it. The line under the title follows
/// along, so the dialog grows no buttons until there is something to do.
pub(super) fn outdated_dialog(app: &App, ui: &mut Ui) {
    let Some(outdated) = &app.outdated else { return };
    let kind = DialogKind::Outdated;
    let k = kit();
    let offer = offer(app.updater.enabled(), app.updater.status(), outdated.min_protocol);
    let working = offer
        .working()
        .then(|| Loader::new().size(14.0).color(k.c.text_accent).essential(true).build(k).key("outdated-working"));
    let line = widgets::note(working, 14.0, offer.text()).key("outdated-status");
    let close = |label: &str| {
        widgets::secondary(label)
            .on_press(move |app: &mut App| app.dismiss(kind))
            .build(k)
            .key(format!("{}-cancel", kind.key()))
    };
    let main = |label: &str, press: fn(&mut App)| {
        widgets::primary(label).on_press(press).build(k).key(format!("{}-submit", kind.key()))
    };
    let buttons = match &offer {
        Offer::Restart(_) => vec![close("Not now"), main("Restart and connect", App::restart_into_update)],
        Offer::Failed(_) => vec![close("Close"), main("Try again", |app| app.updater.check_now())],
        _ => vec![close("Close")],
    };
    widgets::dialog(kind, &format!("{} needs a newer T7", outdated.address))
        .child(line)
        .footer(widgets::footer(buttons))
        .build(k, ui.layer);
}

impl App {
    /// Restarts into the update that can join the server that asked for it.
    fn restart_into_update(&mut self) {
        if let Some(outdated) = self.outdated.take() {
            self.restart_to_update(Some(&outdated.address));
        }
    }
}

#[cfg(test)]
mod tests {
    use t7_proto::PROTOCOL_VERSION;

    use super::*;
    use crate::app::{App, Conn, Login};
    use crate::net::Ended;
    use crate::settings::Settings;
    use crate::update::{Release, Updater};

    #[test]
    fn only_a_release_that_speaks_the_servers_protocol_is_offered() {
        use crate::app::harness::{LARGE, disconnected, runtime, settle, shows, visible_strings};
        const NONE_YET: &str = "No released version of T7 can join this server yet. It may run a build that hasn't \
                                been released.";
        const MANUAL: &str = "This build of T7 doesn't update itself. Install a newer one, then connect again.";
        let min = PROTOCOL_VERSION + 1;
        let release = |protocol| Release { version: "0.13.0".into(), protocol };
        let ready = "T7 0.13.0 is ready. T7 restarts with it and joins this server.";
        for (status, says, button) in [
            (None, MANUAL, None),
            (Some(Status::Checking), "Looking for a newer version…", None),
            (Some(Status::Downloading(release(min))), "Downloading T7 0.13.0…", None),
            (Some(Status::Ready(release(min))), ready, Some("Restart and connect")),
            (Some(Status::Ready(release(min + 1))), ready, Some("Restart and connect")),
            // Newer than this build but still too old for the server.
            (Some(Status::Downloading(release(min - 1))), NONE_YET, None),
            (Some(Status::Ready(release(min - 1))), NONE_YET, None),
            (Some(Status::UpToDate), NONE_YET, None),
            (Some(Status::Failed("couldn't reach it".into())), "Couldn't reach it", Some("Try again")),
        ] {
            let mut app = disconnected();
            app.outdated = Some(Outdated { address: "friday.example.com".into(), min_protocol: min });
            if let Some(status) = status {
                app.updater = Updater::showing(status);
            }
            let mut rt = runtime(app, LARGE);
            settle(&mut rt);
            assert!(shows(&rt, "friday.example.com needs a newer T7"));
            assert!(shows(&rt, says), "{says}: {:?}", visible_strings(&rt));
            assert_eq!(rt.find("dialog-outdated-submit").is_some(), button.is_some(), "{says}");
            assert!(button.is_none_or(|button| shows(&rt, button)), "{says}");
        }
    }

    #[test]
    fn a_server_that_needs_a_newer_t7_starts_the_search() {
        let mut app = App::new(Settings::default(), None);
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
