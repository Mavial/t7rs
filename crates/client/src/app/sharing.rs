use std::sync::Arc;

use rune::El;
use t7_proto::model::ServerView;
use t7_proto::{C2S, ClientId, MAX_WATCHED, Speech};

use super::chat::LineKind;
use super::root::Ui;
use super::share_picker::Picker;
use super::widgets;
use super::{App, Conn};
use crate::screen::{Quality, Share, Source};
use crate::watch::{self, Frames, Stream};

pub(super) const QUALITIES: [(Quality, &str); 3] =
    [(Quality::P720_30, "720p 30"), (Quality::P1080_30, "1080p 30"), (Quality::P1080_60, "1080p 60")];

pub(super) struct Sharing {
    share: Share,
    state: ShareState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShareState {
    Requested,
    Live,
}

impl Sharing {
    fn ended_by_server(&self, shared: Option<bool>) -> bool {
        matches!((shared, self.state), (None, _) | (Some(false), ShareState::Live))
    }
}

pub(super) struct Watching {
    pub(super) sharer: ClientId,
    pub(super) frames: Arc<Frames>,
}

/// Why you can't share your screen right now, if you can't.
pub(super) fn cannot_share(app: &App) -> Option<&'static str> {
    if !cfg!(windows) {
        Some("Screen sharing is Windows-only for now")
    } else if !matches!(app.conn, Conn::Connected { .. }) {
        Some("Connect to a server to share your screen")
    } else if app.sharing.is_none() && app.my_speech() != Speech::Allowed {
        Some("You can't share your screen in this channel")
    } else {
        None
    }
}

impl App {
    pub fn screens(&self) -> Vec<Stream> {
        let name = |id| self.view.as_ref().and_then(|v| v.nickname(id)).unwrap_or("Someone").to_owned();
        self.watching
            .iter()
            .map(|w| Stream { sharer: w.sharer, name: name(w.sharer), frames: w.frames.clone() })
            .collect()
    }

    pub fn stop_watching(&mut self, sharer: ClientId) {
        if let Some(i) = self.watching.iter().position(|w| w.sharer == sharer) {
            self.watching.remove(i);
            self.net.unwatch(sharer);
        }
    }

    pub fn stop_watching_all(&mut self) {
        for w in std::mem::take(&mut self.watching) {
            self.net.unwatch(w.sharer);
        }
    }

    pub(super) fn watch(&mut self, sharer: ClientId) {
        let Some(view) = &self.view else { return };
        if sharer == view.my_id || self.watching.iter().any(|w| w.sharer == sharer) {
            return;
        }
        let name = view.nickname(sharer).unwrap_or("Someone").to_owned();
        if self.watching.len() >= MAX_WATCHED {
            let tab = self.active_tab;
            let line = format!("You can watch {MAX_WATCHED} screens at once. Close one to watch {name}'s.");
            return self.push(tab, LineKind::System, line);
        }
        match watch::start(self.wake.clone()) {
            Ok((frames, sink)) => {
                self.net.watch(sharer, sink);
                self.watching.push(Watching { sharer, frames });
            }
            Err(e) => {
                let tab = self.active_tab;
                self.push(tab, LineKind::Error, format!("Can't show {name}'s screen: {e}"));
            }
        }
    }

    /// Opens the list of what to share, gathering it if it isn't open yet.
    pub(super) fn open_share_picker(&mut self) {
        if self.share_picker.is_none() {
            self.share_picker = Some(Picker::open(self.wake.clone(), self.share_sources));
        }
    }

    pub(super) fn close_share_picker(&mut self) {
        self.share_picker = None;
    }

    /// True when the open picker's sources arrived.
    pub(super) fn poll_share_picker(&mut self) -> bool {
        if cannot_share(self).is_some() {
            return self.share_picker.take().is_some();
        }
        self.share_picker.as_mut().is_some_and(Picker::poll_arrived)
    }

    /// Shares `source`, closing the picker.
    pub(super) fn share(&mut self, source: Source) {
        self.share_picker = None;
        self.start_sharing(source);
    }

    fn start_sharing(&mut self, source: Source) {
        let video = self.net.video_sink();
        let wake = self.wake.clone();
        match Share::start(source, self.settings.screen_quality, move |au| video(au), move || wake()) {
            Ok(share) => {
                tracing::info!(encoder = share.encoder(), "sharing the screen");
                self.net.send(C2S::SetSharing(true));
                self.sharing = Some(Sharing { share, state: ShareState::Requested });
            }
            Err(e) => {
                let tab = self.active_tab;
                self.push(tab, LineKind::Error, format!("Couldn't share your screen: {e}"));
            }
        }
    }

    pub(super) fn stop_sharing(&mut self) {
        let Some(sharing) = self.sharing.take() else { return };
        self.net.send(C2S::SetSharing(false));
        let stats = sharing.share.take_stats();
        let latency = stats.latency_total.checked_div(stats.encoded).unwrap_or_default();
        let (captured, encoded, bytes, max) = (stats.captured, stats.encoded, stats.bytes, stats.latency_max);
        let sent = self.net.take_video_sent();
        let (parts, socket_refused, too_large, stale, skipped) =
            (sent.parts, sent.socket_refused, sent.too_large, sent.stale, sent.skipped);
        tracing::info!(
            captured,
            encoded,
            bytes,
            ?latency,
            ?max,
            parts,
            socket_refused,
            too_large,
            stale,
            skipped,
            "stopped sharing the screen"
        );
    }

    pub(super) fn send_keyframe(&self) {
        if let Some(sharing) = &self.sharing {
            sharing.share.request_keyframe();
        }
    }

    /// Ends a share the server or the system ended, and stops watching who left;
    /// true when anything stopped.
    pub(super) fn sync_screens(&mut self) -> bool {
        let shared = self.view.as_ref().and_then(ServerView::me).map(|c| c.sharing);
        let watched = self.watching.len();
        let was_sharing = self.sharing.as_ref().map(|s| s.state);
        if let Some(sharing) = &mut self.sharing {
            if shared == Some(true) {
                sharing.state = ShareState::Live;
            }
            if sharing.share.ended() {
                self.stop_sharing();
                let tab = self.active_tab;
                self.push(tab, LineKind::System, "Stopped sharing: the shared window or screen is gone");
            } else if sharing.ended_by_server(shared) {
                self.stop_sharing();
            }
        }
        let still_there = |id| {
            let v = self.view.as_ref();
            v.is_some_and(|v| v.clients.get(&id).is_some_and(|c| c.sharing && Some(c.channel) == v.my_channel()))
        };
        let gone: Vec<ClientId> = self.watching.iter().map(|w| w.sharer).filter(|&id| !still_there(id)).collect();
        for sharer in gone {
            self.stop_watching(sharer);
        }
        self.watching.len() != watched || self.sharing.as_ref().map(|s| s.state) != was_sharing
    }
}

/// The sidebar's share button and its picker. U2 stub; S7 draws them and S1 places them.
pub(super) fn share_button(_app: &App, _ui: &mut Ui) -> El {
    widgets::stub("Share button (S7)")
}

impl App {
    /// Opens, updates or closes the Screens window to match what is watched.
    /// The shell calls it on every poll. U2 stub; S7 fills it.
    #[expect(clippy::unused_self, reason = "U2 stub: S7 opens the Screens window here")]
    pub(crate) fn sync_screens_window(&mut self, _tx: &mut rune::Tx) -> bool {
        false
    }
}
