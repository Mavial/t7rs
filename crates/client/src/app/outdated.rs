//! When a server needs a newer T7: find a release that speaks its protocol,
//! fetch it, and restart into it, connecting to that server.

use super::App;
use super::root::{DialogKind, Ui};
use super::widgets;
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

/// The server needs a newer T7. U2 stub; S4 draws it.
pub(super) fn outdated_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::Outdated, "Update T7", None, ui);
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
