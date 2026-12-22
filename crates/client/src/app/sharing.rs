use std::sync::Arc;

use rune::{El, Tx, col, text};
use rune_kit::{IconButton, IconButtonVariant, Placement, Popover, SegmentedControl};
use t7_proto::model::ServerView;
use t7_proto::{C2S, ClientId, MAX_WATCHED, Speech};

use super::chat::LineKind;
use super::root::Ui;
use super::share_picker::{self, Picker};
use super::widgets;
use super::{App, Conn};
use crate::icons::{self, Icon};
use crate::screen::{Quality, Share, Source};
use crate::theme::{self, kit, space};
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
    // Tests draw the picker on every system; capture itself still fails off Windows.
    if !cfg!(any(windows, test)) {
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

    /// Opens the list of what to share, gathering it afresh.
    pub(super) fn open_share_picker(&mut self) {
        self.open_menu(PICKER, None);
        self.share_picker = Some(Picker::open(self.wake.clone(), self.share_sources));
    }

    pub(super) fn close_share_picker(&mut self) {
        if self.menu(PICKER).is_some() {
            self.close_menu();
        }
        self.share_picker = None;
    }

    /// True when the open picker's sources arrived.
    pub(super) fn poll_share_picker(&mut self) -> bool {
        if cannot_share(self).is_some() || self.menu(PICKER).is_none() {
            let open = self.share_picker.is_some();
            self.close_share_picker();
            return open;
        }
        self.share_picker.as_mut().is_some_and(Picker::poll_arrived)
    }

    /// Shares `source`, closing the picker.
    pub(super) fn share(&mut self, source: Source) {
        self.close_share_picker();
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

/// The menu key of the share picker.
const PICKER: &str = "share-picker";

/// The sidebar's share button, keyed `share-button` whatever it shows: why
/// you can't share, the way to stop, or the picker of what to share. Like
/// the voice toggles beside it, it sits on a red wash while it's on.
pub(super) fn share_button(app: &App, ui: &mut Ui) -> El {
    let red = theme::red();
    if let Some(tip) = cannot_share(app) {
        let button = widgets::icon_button(Icon::Screen, "Share your screen")
            .help(tip)
            .side(widgets::TOGGLE)
            .aria_disabled(true)
            .build(kit())
            .key("share-button");
        return widgets::red_wash(false, button);
    }
    if app.sharing.is_some() {
        let tip = "Stop sharing your screen";
        let button = IconButton::from_el_with(move |_| icons::icon(Icon::ScreenStop, 16.0, red))
            .variant(IconButtonVariant::Ghost)
            .label(tip)
            .help(tip)
            .side(widgets::TOGGLE)
            .pressed(true)
            .on_press(|app: &mut App| app.stop_sharing())
            .build(kit())
            .key("share-button");
        return widgets::red_wash(true, button);
    }
    let open = app.menu(PICKER).is_some();
    let button = widgets::icon_button(Icon::Screen, "Share your screen")
        .side(widgets::TOGGLE)
        .expanded(open)
        .on_press(move |app: &mut App| if open { app.close_share_picker() } else { app.open_share_picker() })
        .build(kit())
        .key("share-button");
    let quality = QUALITIES.iter().position(|&(q, _)| q == app.settings.screen_quality);
    let labels = QUALITIES.map(|(_, label)| label);
    let picker = Popover::new(PICKER)
        .trigger(button)
        .open(open)
        .placement(Placement::TopEnd)
        .width(320.0)
        .title("Share your screen")
        .child(
            col()
                .w_full()
                .gap(space::SM)
                .child(text("Quality").font(theme::text().small).color(kit().c.text_faint))
                .child(
                    SegmentedControl::new(&labels, quality)
                        .key("share-quality")
                        .width(None)
                        .on_pick(|app: &mut App, i, _: &mut Tx| app.settings.screen_quality = QUALITIES[i].0)
                        .build(kit()),
                )
                .child(share_picker::list(app.share_picker.as_ref())),
        )
        .on_close(|app: &mut App| app.close_share_picker())
        .build(kit(), ui.layer);
    widgets::red_wash(false, picker)
}

impl App {
    /// Opens, updates or closes the Screens window to match what is watched,
    /// on every poll. True when a screen's first picture or a new size
    /// arrived, which the window lays out; Rune repaints the rest itself.
    pub(crate) fn sync_screens_window(&mut self, tx: &mut Tx) -> bool {
        self.shelf.window.sync(!self.watching.is_empty(), tx);
        if self.shelf.take_moved() {
            // Cards come and go with what others do, not with your input.
            tx.animated();
        }
        self.watching.iter().fold(false, |news, w| w.frames.take_news() | news)
    }

    pub(crate) fn screens_window(&self) -> &watch::Window {
        &self.shelf.window
    }

    pub(crate) fn screens_window_mut(&mut self) -> &mut watch::Window {
        &mut self.shelf.window
    }
}

#[cfg(test)]
mod tests {
    use rune::Env;

    use super::super::harness::{self, Rt};
    use super::*;
    use crate::screen::Picture;

    /// The Screens window alone, watching `sharers` (Marta 2, Kenji 3, Priya 5
    /// in the fixture), at its opening size.
    fn screens(sharers: &[ClientId]) -> Rt {
        let mut app = harness::connected();
        app.watching = sharers.iter().map(|&sharer| Watching { sharer, frames: Arc::default() }).collect();
        let mut rt = watch::alone(app).headless_runtime((960.0, 540.0), Env::new(true, 1.0));
        harness::settle(&mut rt);
        rt
    }

    /// Where the screen of `sharer` sits, once it has settled; none when it
    /// isn't shown.
    fn tile(rt: &Rt, sharer: ClientId) -> Option<[f32; 4]> {
        let key = format!("screen-{sharer}");
        rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(&*key)).map(|e| e.rect)
    }

    fn tiles(rt: &Rt, sharers: &[ClientId]) -> Vec<Option<[f32; 4]>> {
        sharers.iter().map(|&sharer| tile(rt, sharer)).collect()
    }

    /// A stand-in for a shared screen at 1280×720: a window in `tint` with
    /// lines of text in it.
    fn fake_screen(tint: [u32; 3]) -> Picture {
        let (width, height) = (1280, 720);
        let shade = |k: u32| (tint[0] + k) << 16 | (tint[1] + k) << 8 | (tint[2] + k);
        let pixel = |x: u32, y: u32| {
            let (left, right, body) = ((40..300).contains(&x), (340..1240).contains(&x), (80..680).contains(&y));
            let text = right && body && (y - 80) % 36 < 12 && x < 420 + (y * 37) % 760;
            if y < 48 {
                shade(28)
            } else if text {
                shade(70)
            } else if body && (left || right) {
                shade(14)
            } else {
                shade(0)
            }
        };
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| pixel(x, y))).collect();
        Picture { width, height, pixels }
    }

    /// Renders the Screens window: side by side, then Kenji's large with the
    /// controls showing, then waiting for a screen, to target/snapshots.
    #[test]
    #[ignore = "writes PNGs of the Screens window for review"]
    fn screens_window_snapshots() {
        use rune::tooling::headless::HeadlessStepperConfig;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
        std::fs::create_dir_all(&dir).expect("snapshot dir");
        let mut app = harness::connected();
        let tints = [(2, [0x14, 0x1c, 0x2a]), (3, [0x26, 0x20, 0x12]), (5, [0x22, 0x14, 0x2a])];
        app.watching = (tints.into_iter())
            .map(|(sharer, tint)| {
                let frames = Arc::<Frames>::default();
                frames.show(&fake_screen(tint), &mut Vec::new());
                Watching { sharer, frames }
            })
            .collect();
        app.watching.push(Watching { sharer: 4, frames: Arc::default() });
        let config = HeadlessStepperConfig { size: Some((960.0, 540.0)), scale: 2.0, ..Default::default() };
        let mut stepper = watch::alone(app).headless_stepper(config).expect("a headless GPU");
        let shoot = |stepper: &mut rune::tooling::headless::HeadlessStepper<App>, name: &str| {
            stepper.step_frames(60).expect("frames");
            let frame = stepper.read_rgba_buffer().expect("the frame");
            let path = dir.join(format!("screens-{name}.png"));
            rune::render::write_png(&path, frame.width, frame.height, &frame.bytes).expect("write png");
        };
        shoot(&mut stepper, "grid");
        harness::click(stepper.runtime_mut(), "screen-3");
        shoot(&mut stepper, "focus");
        harness::hover(stepper.runtime_mut(), "screen-2");
        shoot(&mut stepper, "strip-hover");
    }

    #[test]
    fn screens_sit_side_by_side_until_one_is_picked_to_show_large_above_the_others() {
        let mut rt = screens(&[2, 3, 5]);
        let grid = tiles(&rt, &[2, 3, 5]);
        let [Some([x2, y2, w2, h2]), Some([x3, y3, w3, h3]), Some([x5, y5, w5, h5])] = grid[..] else {
            panic!("all three screens should show: {grid:?}");
        };
        assert_eq!((w2, h2), (w3, h3), "equal tiles in the grid");
        assert_eq!((w2, h2), (w5, h5), "equal tiles in the grid");
        assert!(y2 == y3 && x2 + w2 < x3, "two to a row");
        assert!(y5 > y2 + h2 && ((x5 + w5 / 2.0) - 480.0).abs() <= 1.0, "the last centred below");

        harness::click(&mut rt, "screen-3");
        harness::settle(&mut rt);
        let focused = tiles(&rt, &[2, 3, 5]);
        let [Some([x2, y2, w2, h2]), Some(large), Some([x5, y5, w5, h5])] = focused[..] else {
            panic!("all three screens should still show: {focused:?}");
        };
        assert!(large[1] + large[3] <= y2 && y2 == y5 && x2 + w2 < x5, "Kenji above the strip of others");
        assert_eq!((w2, h2), (w5, h5), "equal tiles in the strip");
        assert!(large[2] * large[3] > w2 * h2 * 4.0, "Kenji is much larger than the strip");

        harness::click(&mut rt, "screen-5");
        harness::settle(&mut rt);
        assert_eq!(tile(&rt, 5), Some(large), "a screen in the strip takes its place");
        assert!(tile(&rt, 3).is_some_and(|[_, y, w, h]| y == y2 && (w, h) == (w2, h2)), "Kenji moves into the strip");

        harness::click(&mut rt, "screens-show-all");
        harness::settle(&mut rt);
        assert_eq!(tiles(&rt, &[2, 3, 5]), grid, "Show all goes back");
    }

    /// Every number of screens, side by side and with one shown large, in
    /// windows from the smallest it goes to a whole display, and full screen:
    /// each screen shown is inside the window, none covers another, and the
    /// large one is the largest.
    #[test]
    fn screens_never_overlap_or_leave_the_window() {
        const EVERYONE: [ClientId; 4] = [2, 3, 4, 5];
        for count in 1..=EVERYONE.len() {
            let watched = &EVERYONE[..count];
            for (width, height) in [(480.0, 270.0), (960.0, 540.0), (700.0, 1000.0), (1920.0, 1080.0)] {
                for (large, full_screen) in [(false, false), (true, false), (true, true)] {
                    let mut rt = screens(watched);
                    if large && count > 1 {
                        harness::click(&mut rt, "screen-3");
                    }
                    rt.set_viewport((width, height), 1.0);
                    rt.set_full_screen(full_screen);
                    harness::settle(&mut rt);
                    let case = format!("{count} at {width}x{height}, large {large}, full screen {full_screen}");
                    let shown: Vec<_> = watched.iter().filter_map(|&s| Some((s, tile(&rt, s)?))).collect();
                    for (n, &(sharer, [x, y, w, h])) in shown.iter().enumerate() {
                        assert!(w > 0.0 && h > 0.0, "{case}: {sharer} has no room");
                        assert!(
                            x >= 0.0 && y >= 0.0 && x + w <= width && y + h <= height,
                            "{case}: {sharer} sticks out"
                        );
                        for &(other, [ox, oy, ow, oh]) in &shown[..n] {
                            let apart = x >= ox + ow || ox >= x + w || y >= oy + oh || oy >= y + h;
                            assert!(apart, "{case}: {sharer} covers {other}");
                        }
                    }
                    // The others keep their strip where there is room for one.
                    let alone = large && count > 1 && (full_screen || height < 300.0);
                    if alone {
                        assert_eq!(shown, [(3, [0.0, 0.0, width, height])], "{case}: it has the window to itself");
                    } else {
                        assert_eq!(shown.len(), count, "{case}: everyone is on screen");
                    }
                    if large && count > 1 {
                        let area = |sharer| shown.iter().find(|s| s.0 == sharer).map_or(0.0, |(_, [.., w, h])| w * h);
                        assert!(watched.iter().all(|&s| s == 3 || area(s) < area(3)), "{case}: 3 is the largest");
                    }
                }
            }
        }
    }

    /// The Screens window has keys of its own, and follows the settings.
    #[test]
    fn its_keys_enter_and_leave_full_screen() {
        use crate::bindings::Action;
        use rune::{Key as K, Mods as M};
        let mut rt = screens(&[2]);
        // What the key asks of the system; Rune gives the type no public name.
        let press = |rt: &mut Rt, key: K| {
            harness::press(rt, key, M::NONE);
            rt.core_mut().take_full_screen_request().map(|asked| format!("{asked:?}"))
        };
        assert_eq!(press(&mut rt, K::Function(11)).as_deref(), Some("Toggle"));
        assert_eq!(press(&mut rt, K::Escape).as_deref(), Some("Set(false)"));
        assert_eq!(press(&mut rt, K::Function(6)), None);

        harness::bind(&mut rt.state, Action::ExitFullscreen, crate::keys::Key::F6, crate::keys::Mods::NONE);
        assert_eq!(press(&mut rt, K::Escape), None, "Escape is no longer bound");
        assert_eq!(press(&mut rt, K::Function(6)).as_deref(), Some("Set(false)"));
    }

    #[test]
    fn screens_come_and_go_with_what_you_watch() {
        let mut rt = screens(&[2]);
        assert_eq!(tile(&rt, 2), Some([0.0, 0.0, 960.0, 540.0]), "one screen fills the window");
        assert!(harness::shows(&rt, "Waiting for Marta's screen…"));

        rt.state.watching.push(Watching { sharer: 3, frames: Arc::default() });
        rt.invalidate();
        harness::settle(&mut rt);
        let [Some([x2, y2, w2, h2]), Some([x3, y3, w3, h3])] = tiles(&rt, &[2, 3])[..] else {
            panic!("both watched screens should show");
        };
        assert!(y2 == y3 && (w2, h2) == (w3, h3) && x2 + w2 < x3, "two screens sit side by side");
        assert!(x2 >= 0.0 && y2 >= 0.0 && x3 + w3 <= 960.0 && y3 + h3 <= 540.0);

        harness::click(&mut rt, "screen-3");
        harness::settle(&mut rt);
        harness::click(&mut rt, "screen-3-stop");
        harness::settle(&mut rt);
        assert_eq!(rt.state.watching.iter().map(|w| w.sharer).collect::<Vec<_>>(), [2], "× stops watching Kenji");
        assert_eq!(tiles(&rt, &[2, 3]), [Some([0.0, 0.0, 960.0, 540.0]), None], "Marta fills the window again");
    }

    #[test]
    fn a_screen_stops_waiting_when_its_first_picture_arrives() {
        let mut rt = screens(&[2]);
        assert!(harness::shows(&rt, "Waiting for Marta's screen…"));
        let picture = Picture { width: 4, height: 2, pixels: vec![0x00ff_8000; 8] };
        rt.state.watching[0].frames.show(&picture, &mut Vec::new());
        // As the decoder thread does: no input, no other change, just the picture.
        rt.frame(harness::DT);
        rt.frame(harness::DT);
        assert!(!harness::shows(&rt, "Waiting for Marta's screen…"));
    }

    #[test]
    fn the_controls_show_while_the_pointer_moves_and_hide_when_it_rests() {
        let mut rt = screens(&[2]);
        assert!(rt.find("screen-2-stop").is_none(), "hidden until the pointer moves");
        harness::hover(&mut rt, "screen-2");
        harness::settle(&mut rt);
        assert!(harness::shows(&rt, "Marta"), "who shares it");
        assert!(rt.find("screen-2-stop").is_some() && rt.find("screen-2-full-screen").is_some());
        for _ in 0..150 {
            rt.frame(harness::DT);
        }
        harness::settle(&mut rt);
        assert!(rt.find("screen-2-stop").is_none(), "gone after the pointer rests");
    }

    #[test]
    fn the_share_button_lists_what_to_share_and_an_app_opens_to_its_windows() {
        // The scene clicks the share button with fake screens and apps to share.
        let mut rt = harness::open("59-share-picker");
        let button = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("share-button")).expect("the button");
        assert_eq!(button.rect[2..], [widgets::TOGGLE, widgets::TOGGLE], "fits the sidebar's toggle slot");
        assert!(harness::shows(&rt, "Share your screen") && harness::shows(&rt, "1080p 60"));
        assert!(harness::shows(&rt, "Screen 1 (2560 × 1440)") && harness::shows(&rt, "2 windows"));
        assert!(!harness::shows(&rt, "Tournament bracket - Google Chrome"), "Chrome's windows wait in it");

        harness::click(&mut rt, "share-app-1");
        harness::settle(&mut rt);
        assert!(harness::shows(&rt, "Tournament bracket - Google Chrome"), "Chrome opens to its windows");

        harness::click(&mut rt, "share-app-1-window-1");
        harness::settle(&mut rt);
        assert!(rt.find("share-app-1").is_none(), "picking a window closes the picker");
        assert!(rt.state.share_picker.is_none());
    }
}
