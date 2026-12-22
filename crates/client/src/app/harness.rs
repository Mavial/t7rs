//! T7's scenes: the app in every state worth looking at, built without a
//! server, and the helpers that drive one headless. Behaviour tests in the
//! surface modules use these helpers; the tests here render every scene.
//!
//! - `cargo test -p t7-client snapshots -- --ignored` writes `<scene>.png`
//!   and `<scene>.txt` (its visible strings, sorted) to `target/snapshots`,
//!   or `$T7_SNAPSHOT_DIR`. `T7_SNAPSHOT_SCALE=2` renders at Retina scale.
//! - `cargo test -p t7-client rune_parity -- --ignored --nocapture` lists the
//!   strings the previous UI showed that this one doesn't.
//! - `cargo test -p t7-client --release frame_time -- --ignored --nocapture`
//!   times a full redraw.
//!
//! `T7_SNAPSHOT=part` limits all three to scenes whose name contains `part`.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use rune::tooling::headless::{HeadlessStepper, HeadlessStepperConfig};
use rune::{Chrome, Env, KeyEvent, Runtime};
use t7_proto::perms::{ChannelPerms, Member, Override, Perm, Permissions, Perms, RoleId, Roles, Setting};
use t7_proto::tls::Fingerprint;
use t7_proto::{
    BanInfo, ChannelInfo, ChannelKind, Chat, ClientInfo, ClientStatus, Identity, PROTOCOL_VERSION, S2C, ServerInfo,
    Speech,
};

use super::channel_dialog::FormTab;
use super::chat::{Backlog, Line, LineKind, TabKind};
use super::outdated::Outdated;
use super::posts::{Editing, Owned, Post};
use super::server_settings::{Pick, SettingsTab};
use super::sharing::Watching;
use super::shelf::Card;
use super::voice::SettingsPage;
use super::*;
use crate::bindings::{Binding, Chord};
use crate::keys::{Key, Mods};
use crate::settings::{Recent, Severity};
use crate::update::{Release, Status, Updater};

pub(super) type Rt = Runtime<App>;

/// One frame at 60 fps.
pub(super) const DT: f64 = 1.0 / 60.0;
pub(super) const LARGE: (f32, f32) = (1100.0, 720.0);
pub(super) const SMALL: (f32, f32) = (760.0, 480.0);
const TALL: (f32, f32) = (1100.0, 760.0);
pub(super) const FILES: (f32, f32) = (1100.0, 820.0);

// ---------------------------------------------------------------------------
// Fixtures

fn channel(id: u32, parent: Option<u32>, name: &str, order: u32) -> ChannelInfo {
    ChannelInfo {
        id,
        parent,
        name: name.into(),
        topic: String::new(),
        max_clients: None,
        order,
        temporary: false,
        has_password: false,
        default: false,
        owner: None,
        moderators: Vec::new(),
        kind: ChannelKind::Voice,
        overrides: Vec::new(),
    }
}

pub(super) fn client(id: u32, name: &str, channel: u32, status: ClientStatus) -> ClientInfo {
    let identity = Identity([id as u8; 32]);
    ClientInfo {
        id,
        nickname: name.into(),
        channel,
        status,
        role: None,
        identity,
        speech: Speech::Allowed,
        sharing: false,
    }
}

/// Friday Night: eleven channels, ten people, Santi (1) the owner.
pub(super) fn view() -> ServerView {
    let mut lobby = channel(1, None, "Lobby", 0);
    lobby.default = true;
    lobby.topic = "Hang out here".into();
    let mut games = channel(2, None, "Games", 1);
    games.topic = "Ranked tonight at 9".into();
    games.moderators.push(Identity([3; 32]));
    let mut ranked = channel(3, Some(2), "Ranked", 0);
    ranked.max_clients = Some(5);
    let mut duo = channel(4, Some(3), "Duo queue", 0);
    duo.has_password = true;
    let mut afk = channel(5, None, "AFK", 3);
    afk.temporary = true;
    afk.owner = Some(7);
    let music = channel(6, None, "Music", 4);
    let mut staff = channel(7, None, "Staff", 5);
    staff.kind = ChannelKind::Category;
    let view_only = Perms::of(&[Perm::View]);
    staff.overrides =
        vec![Override::denying(RoleId::EVERYONE, view_only), Override::allowing(RoleId::MODERATOR, view_only)];
    let office = channel(8, Some(7), "Office", 0);
    let meeting = channel(9, Some(7), "Meeting room", 1);
    let mut rooms = channel(10, None, "Create a room", 2);
    rooms.kind = ChannelKind::Lobby;
    rooms.topic = "Join to open a room of your own".into();
    let mut room = channel(11, Some(10), "Dmitri's room", 0);
    (room.temporary, room.owner) = (true, Some(6));
    let muted = ClientStatus { muted: true, ..Default::default() };
    let deaf = ClientStatus { muted: true, deafened: true, ..Default::default() };
    let away = ClientStatus { away: true, ..Default::default() };
    let mut me = client(1, "Santi", 2, ClientStatus::default());
    me.role = Some("Owner".into());
    let mut marta = client(2, "Marta", 2, ClientStatus::default());
    marta.role = Some("Admin".into());
    marta.sharing = true;
    let mut kenji = client(3, "Kenji", 2, muted);
    kenji.role = Some("Moderator".into());
    let clients = vec![
        me,
        marta,
        kenji,
        ClientInfo { sharing: true, ..client(4, "Ola", 3, deaf) },
        client(5, "Priya", 3, ClientStatus::default()),
        client(6, "Dmitri", 11, ClientStatus::default()),
        client(10, "Mei", 11, ClientStatus::default()),
        client(7, "Lucas", 5, away),
        client(8, "Ines", 1, ClientStatus::default()),
        ClientInfo { role: Some("Moderator".into()), ..client(9, "Jonas", 8, ClientStatus::default()) },
    ];
    let info = ServerInfo { name: "Friday Night".into(), welcome: String::new(), max_clients: 32 };
    let channels = vec![lobby, games, ranked, duo, afk, music, staff, office, meeting, rooms, room];
    let everything = ChannelPerms { perms: Perms::ALL, rename: true };
    let everywhere = channels.iter().map(|c| (c.id, everything)).collect();
    let mut view =
        ServerView::new(1, info, channels, clients, Permissions { server: Perms::ALL, channels: everywhere });
    let mut roles = Roles { owner: Some(Identity([1; 32])), ..Roles::default() };
    for (id, nickname, held) in [
        (1, "Santi", &[][..]),
        (2, "Marta", &[RoleId::ADMIN][..]),
        (3, "Kenji", &[RoleId::MODERATOR][..]),
        (9, "Jonas", &[RoleId::MODERATOR][..]),
    ] {
        roles.members.insert(Identity([id; 32]), Member { nickname: nickname.into(), roles: held.to_vec() });
    }
    view.roles = Some(roles);
    view
}

fn line(time: &str, kind: LineKind, text: &str) -> Line {
    let time = chrono::NaiveTime::parse_from_str(time, "%H:%M").expect("a clock time");
    Line::new(chrono::Local::now().date_naive().and_time(time), kind, text.into())
}

fn poke(from: u32, name: &str, message: &str, time: &str) -> PokeAlert {
    PokeAlert { from, name: name.into(), message: message.into(), time: time.into() }
}

/// A message in `chat`, which the server numbered `id`.
fn kept(chat: Chat, time: &str, id: u64, from: u32, name: &str, text: &str) -> Line {
    let author = Identity([from as u8; 32]);
    let post = Post { id, author, mine: from == 1, chat, text: Some(text.into()) };
    line(time, LineKind::Msg { name: name.into(), post }, text)
}

/// A private message from Marta, sealed for an identity other than Santi's.
fn sealed_elsewhere(time: &str, id: u64) -> Line {
    let marta = Identity([2; 32]);
    let post = Post { id, author: marta, mine: false, chat: Chat::Private(marta), text: None };
    line(time, LineKind::Msg { name: "Marta".into(), post }, history::UNREADABLE)
}

/// A message in Games.
fn said(time: &str, id: u64, from: u32, name: &str, text: &str) -> Line {
    kept(Chat::Channel(2), time, id, from, name, text)
}

/// A private message between Santi and Marta.
fn private(time: &str, id: u64, from: u32, name: &str, text: &str) -> Line {
    kept(Chat::Private(Identity([2; 32])), time, id, from, name, text)
}

fn recents() -> Vec<Recent> {
    vec![
        Recent { address: "friday.example.com".into(), server_name: "Friday Night".into() },
        Recent { address: "10.0.0.12:9988".into(), server_name: "LAN party".into() },
    ]
}

/// A square picture of `size` pixels: `tint` inside a transparent margin.
fn swatch(size: usize, [r, g, b]: [u8; 3]) -> crate::rgba::Image {
    let margin = size / 8;
    let inside = margin..size - margin;
    let pixels = (0..size * size)
        .map(|i| if inside.contains(&(i % size)) && inside.contains(&(i / size)) { [r, g, b, 255] } else { [0; 4] })
        .collect();
    crate::rgba::Image { size: [size, size], pixels }
}

fn fake_share_sources() -> crate::screen::PickerSources {
    use crate::screen::{AppWindows, Handle, PickerSources, Source, SourceInfo};
    let source = |id, name: &str| SourceInfo { source: Source::Window(Handle::fake(id)), name: name.into() };
    let app = |name: &str, tint: Option<[u8; 3]>, windows| AppWindows {
        name: name.into(),
        icon: tint.map(|tint| swatch(32, tint)),
        windows,
    };
    PickerSources {
        screens: vec![
            SourceInfo { source: Source::Monitor(Handle::fake(1)), name: "Screen 1 (2560 × 1440)".into() },
            SourceInfo { source: Source::Monitor(Handle::fake(2)), name: "Screen 2 (1920 × 1080)".into() },
        ],
        apps: vec![
            app("Discord", Some([88, 101, 242]), vec![source(10, "#general - Discord")]),
            app(
                "Google Chrome",
                Some([234, 67, 53]),
                vec![source(11, "Patch notes 14.3 - Google Chrome"), source(12, "Tournament bracket - Google Chrome")],
            ),
            app("League of Legends", Some([200, 160, 60]), vec![source(13, "League of Legends")]),
            app("Spotify", Some([30, 215, 96]), vec![source(14, "Daft Punk - Something About Us")]),
            app("Untitled tool", None, vec![source(15, "Untitled tool")]),
        ],
    }
}

fn share_picker() -> App {
    let mut app = connected();
    app.share_sources = fake_share_sources;
    app
}

/// Santi's settings, with this version's notes seen.
fn santi() -> Settings {
    Settings { nickname: "Santi".into(), notes_seen: Some(crate::update::VERSION.into()), ..Default::default() }
}

/// Just updated from 0.11 to 0.12, whose notes are in `CHANGELOG.md`.
fn updated(mut app: App) -> App {
    app.version = "0.12.0";
    app.settings.notes_seen = None;
    app
}

/// Santi in Games on Friday Night, with a chat going.
pub(super) fn connected() -> App {
    let mut settings = Settings { recent: recents(), ..santi() };
    settings.user_volumes.insert("Marta".into(), 0.6);
    let mut app = App::new(settings, None);
    app.view = Some(view());
    let login = Login { address: "friday.example.com".into(), password: String::new() };
    app.conn = Conn::Connected { server: ServerKey::of("friday.example.com:9988"), login };
    app.ping = Some(Duration::from_millis(23));
    app.tabs[1].title = "Games".into();
    app.active_tab = 1;
    app.tabs[0].unread = 3;
    app.tabs.push(Tab { unread: 1, ..Tab::new(TabKind::Private(2), "Marta", Some(Identity([2; 32]))) });
    app.tabs[1].lines = vec![
        line("20:14", LineKind::System, "You joined Games"),
        said("20:14", 1, 2, "Marta", "hey! ready for ranked?"),
        said("20:15", 2, 1, "Santi", "two minutes, grabbing a drink"),
        said("20:15", 3, 3, "Kenji", "my mic is acting up again, I'll type for now"),
        said("20:15", 4, 3, "Kenji", "can someone check if Ola is still around?"),
        line("20:16", LineKind::System, "Ola joined Ranked"),
        line("20:17", LineKind::Error, "Couldn't open the microphone: device in use"),
        said(
            "20:18",
            5,
            2,
            "Marta",
            "long message to check wrapping: we should probably set up a channel for the tournament next \
             week and get everyone's availability sorted before Thursday",
        ),
    ];
    app.tabs[1].lines[2].edit(Some("two minutes, grabbing a drink".into()), None);
    app
}

/// Santi editing "two minutes, grabbing a drink" in place.
fn editing_message(mut app: App) -> App {
    let mut editing = Editing::new(Owned::Message(post_of(&app, 2)));
    editing.text = rune::TextEdit::new(format!("{} and some snacks", editing.text.text));
    app.editing = Some(editing);
    app
}

pub(super) fn shared_file(app: &App) -> t7_proto::files::ChannelFile {
    app.tabs[1]
        .lines
        .iter()
        .find_map(|line| match &line.kind {
            LineKind::File(file) => Some(file.clone()),
            _ => None,
        })
        .expect("a file in the thread")
}

/// A stand-in for a shared screen: a dark window with lines of text in `tint`.
fn fake_still(tint: [u8; 3]) -> rune::Pixels {
    let [w, h] = shelf::still_size(1.0);
    picture(w, h, tint).to_pixels()
}

fn picture(w: usize, h: usize, tint: [u8; 3]) -> crate::rgba::Image {
    let shade = |k: u8| [tint[0] + k, tint[1] + k, tint[2] + k, 255];
    let pixel = |x: usize, y: usize| {
        let (x, y) = (x * 320 / w, y * 180 / h);
        let (left, right) = ((12..90).contains(&x), (100..308).contains(&x));
        let body = (30..168).contains(&y);
        let text = right && body && (y - 30) % 14 < 5 && x < 130 + (y * 37) % 170;
        if y < 18 {
            shade(28)
        } else if text {
            shade(60)
        } else if body && (left || right) {
            shade(14)
        } else {
            shade(0)
        }
    };
    let pixels = (0..h).flat_map(|y| (0..w).map(move |x| pixel(x, y))).collect();
    crate::rgba::Image { size: [w, h], pixels }
}

fn three_sharing() -> App {
    let mut app = connected();
    let view = app.view.as_mut().expect("connected");
    view.apply(&S2C::ClientSharing { id: 3, sharing: true });
    view.apply(&S2C::ClientMoved { id: 5, channel: 2 });
    view.apply(&S2C::ClientSharing { id: 5, sharing: true });
    let tints = [(2, [0x14, 0x1c, 0x2a]), (3, [0x26, 0x20, 0x12]), (5, [0x22, 0x14, 0x2a])];
    app.shelf.cards = (tints.into_iter())
        .map(|(sharer, tint)| Card { sharer, still: Some(fake_still(tint)), asked: Some(Instant::now()) })
        .collect();
    app
}

fn watching(sharers: &[u32]) -> Vec<Watching> {
    sharers.iter().map(|&sharer| Watching { sharer, frames: Arc::default() }).collect()
}

/// The start screen, with two servers in the recent list.
pub(super) fn disconnected() -> App {
    let settings = Settings { recent: recents(), ..santi() };
    App::new(settings, None)
}

/// The first start: no servers saved yet.
fn first_run() -> App {
    App::new(santi(), None)
}

fn settings_on(page: SettingsPage) -> App {
    let mut app = connected();
    app.settings_dialog = Some(SettingsDialog {
        page,
        packs: vec![("Custom folder".into(), "custom".into())],
        inputs: vec!["Microphone (USB)".into()],
        outputs: vec!["Headphones".into()],
        capture: None,
        binding_error: None,
    });
    app
}

/// Started after setting aside a settings file T7 couldn't read, with or
/// without the identity in it.
fn set_aside(mut app: App, kept: bool) -> App {
    let notice = if kept {
        "T7 couldn't read its settings and started fresh. The old file is settings.toml.broken. Your identity was kept."
    } else {
        "T7 couldn't read its settings and started fresh. The old file is settings.toml.broken. To stay the same \
         person, copy identity_key from it into the new settings file."
    };
    let severity = if kept { Severity::Warning } else { Severity::Error };
    app.tell(Notice { text: notice.into(), severity });
    app
}

/// Settings → About in a build that updates itself.
fn about_with_updates() -> App {
    let mut app = settings_on(SettingsPage::About);
    app.updater = Updater::showing(Status::UpToDate);
    app
}

/// What's new with two versions' notes, the newer one not seen yet.
fn two_versions_of_notes() -> App {
    const NOTES: &str = "## 0.12.0 (2026-12-20)\n\n### New\n\n\
        - **Edit and delete.** Hover a message and click the pencil to edit it right where it is.\n\
        - **What's new.** These notes, shown once after each update.\n\n\
        ### Changed\n\n\
        - Only you can read `settings.toml`.\n\n\
        ## 0.11.0 (2026-11-28)\n\n### New\n\n\
        - **Screen sharing.** Share a screen or a window with your channel.\n\
        - **Sound packs.** Put WAV files in the `sounds` folder to replace T7's chimes.\n";
    let mut app = connected();
    let entries = t7_proto::changelog::parse(NOTES).expect("the notes read");
    app.whats_new = Some(whats_new::Dialog::new(&entries, &entries[..1]));
    app
}

/// Three files posted in Games, the first two with thumbnails.
pub(super) fn attachment_thread() -> App {
    use t7_proto::files::{Attachment, ChannelFile, Cursor, Event};
    let screenshot = picture(860, 480, [0x10, 0x10, 0x10]).to_pixels();
    let mut app = connected();
    app.settings.status.muted = true;
    let channel = app.view.as_ref().and_then(ServerView::my_channel).expect("in a channel");
    app.file_event(Event::Access { readable: vec![channel], can_post_here: true });
    app.files_joined(channel);
    app.tabs[1].lines.clear();
    app.shelf.folded.insert(channel);
    for (id, nickname, name, caption, size) in [
        (1, "Marta", "channel-layout.png", "Here’s the channel layout.", 106_500),
        (2, "Kenji", "lobby-recording.mp4", "And here’s the recording.", 5_830_000),
        (3, "Kenji", "session-notes.pdf", "", 48_900),
    ] {
        let file = ChannelFile {
            channel,
            attachment: Attachment {
                key: Cursor { id: [id; 16], posted_ms: 0 },
                author: Identity([if id == 1 { 1 } else { 2 }; 32]),
                nickname: nickname.into(),
                name: name.into(),
                caption: caption.into(),
                size,
            },
        };
        if id <= 2 {
            app.files.seed_thumbnail(&file, screenshot.clone());
        }
        app.tabs[1].lines.push(line("20:16", LineKind::File(file), ""));
    }
    app
}

pub(super) fn post_of(app: &App, id: u64) -> Post {
    app.tabs
        .iter()
        .flat_map(|tab| &tab.lines)
        .find_map(|line| match &line.kind {
            LineKind::Msg { post, .. } if post.id == id => Some(post.clone()),
            _ => None,
        })
        .expect("a message with that id")
}

fn channel_form(app: &mut App) -> &mut channel_dialog::ChannelForm {
    match &mut app.channel_dialog {
        Some(ChannelDialog::Form(form)) => form,
        _ => panic!("the channel form is open"),
    }
}

// ---------------------------------------------------------------------------
// Scenes

/// A state of the window, `steps` after it first settles.
pub(super) struct Scene {
    pub(super) name: &'static str,
    pub(super) size: (f32, f32),
    pub(super) make: fn() -> App,
    pub(super) steps: &'static [Step<'static>],
}

/// Pointer input against an element key (see the key names in the contract).
#[derive(Clone, Copy, Debug)]
pub(super) enum Step<'a> {
    Click(&'a str),
    RightClick(&'a str),
    Hover(&'a str),
    /// Presses on the element and keeps holding: the start of a drag.
    Hold(&'a str),
    /// Moves a held press onto the element in small steps, without letting go.
    DragTo(&'a str),
}

const fn scene(name: &'static str, size: (f32, f32), make: fn() -> App) -> Scene {
    Scene { name, size, make, steps: &[] }
}

const fn menu(name: &'static str, make: fn() -> App, steps: &'static [Step<'static>]) -> Scene {
    Scene { name, size: LARGE, make, steps }
}

pub(super) const SCENES: &[Scene] = &[
    scene("chat-attachments", FILES, attachment_thread),
    scene("68-earlier-messages", LARGE, || {
        let mut app = connected();
        app.tabs[1].backlog = Backlog::Partial;
        app
    }),
    scene("69-private-chat", LARGE, || {
        let mut app = connected();
        app.active_tab = 2;
        app.tabs[2].backlog = Backlog::Loading;
        app.tabs[2].lines =
            vec![sealed_elsewhere("20:02", 40), private("20:21", 41, 2, "Marta", "come help in Ranked?")];
        app
    }),
    scene("71-needs-newer-ready", LARGE, || {
        let mut app = disconnected();
        let release = Release { version: "0.12.0".into(), protocol: PROTOCOL_VERSION + 1 };
        app.updater = Updater::showing(Status::Ready(release));
        app.outdated = Some(Outdated { address: "friday.example.com".into(), min_protocol: PROTOCOL_VERSION + 1 });
        app
    }),
    scene("72-needs-newer-none", LARGE, || {
        let mut app = disconnected();
        app.updater = Updater::showing(Status::UpToDate);
        app.outdated = Some(Outdated { address: "friday.example.com".into(), min_protocol: PROTOCOL_VERSION + 1 });
        app
    }),
    scene("74-whats-new-banner", LARGE, || updated(disconnected())),
    scene("75-whats-new-banner-small", SMALL, || updated(connected())),
    scene("76-whats-new", LARGE, || {
        let mut app = updated(connected());
        app.open_whats_new();
        app
    }),
    scene("77-whats-new-small", SMALL, || {
        let mut app = updated(connected());
        app.open_whats_new();
        app
    }),
    scene("78-whats-new-two-versions", LARGE, two_versions_of_notes),
    scene("79-whats-new-two-versions-small", SMALL, two_versions_of_notes),
    scene("70-settings-set-aside", LARGE, || set_aside(first_run(), true)),
    scene("70-settings-set-aside-small", SMALL, || set_aside(first_run(), true)),
    scene("70-settings-set-aside-join", LARGE, || set_aside(disconnected(), false)),
    scene("70-settings-set-aside-join-small", SMALL, || set_aside(disconnected(), false)),
    scene("61-edit-message", LARGE, || editing_message(connected())),
    scene("61-edit-message-small", SMALL, || editing_message(connected())),
    scene("62-edit-file", FILES, || {
        let mut app = attachment_thread();
        app.editing = Some(Editing::new(Owned::File(shared_file(&app))));
        app
    }),
    scene("63-delete-file", FILES, || {
        let mut app = attachment_thread();
        app.deleting = Some(Owned::File(shared_file(&app)));
        app
    }),
    scene("63-delete-message", LARGE, || {
        let mut app = connected();
        app.deleting = Some(Owned::Message(post_of(&app, 5)));
        app
    }),
    scene("64-file-detail-edit", FILES, || {
        let mut app = attachment_thread();
        let file = shared_file(&app);
        app.files.open_detail(file.clone());
        app.editing = Some(Editing::new(Owned::File(file)));
        app
    }),
    scene("64-file-detail", FILES, || {
        let mut app = attachment_thread();
        let mut file = shared_file(&app);
        file.attachment.name = "notes.pdf".into();
        app.files.open_detail(file);
        app
    }),
    scene("01-empty", LARGE, disconnected),
    scene("02-connected", LARGE, connected),
    scene("03-connected-small", SMALL, connected),
    scene("04-connect-dialog", LARGE, || {
        let mut app = disconnected();
        app.open_connect_form();
        app.last_error = Some("Couldn't reach friday.example.com: connection refused".into());
        app
    }),
    scene("05-voice-settings", LARGE, || settings_on(SettingsPage::Voice)),
    scene("40-settings-cleanup", LARGE, || settings_on(SettingsPage::Cleanup)),
    scene("41-settings-notifications", LARGE, || settings_on(SettingsPage::Notifications)),
    scene("42-settings-sharing", LARGE, || settings_on(SettingsPage::Sharing)),
    scene("43-settings-about", LARGE, || settings_on(SettingsPage::About)),
    scene("43-settings-about-updates", LARGE, about_with_updates),
    scene("43-settings-about-updates-small", SMALL, about_with_updates),
    scene("44-settings-push-to-talk", LARGE, || {
        let mut app = settings_on(SettingsPage::Voice);
        app.settings.audio.mode = audio::TxMode::PushToTalk;
        app
    }),
    scene("45-settings-small", SMALL, || settings_on(SettingsPage::Voice)),
    scene("46-key-bindings", LARGE, || settings_on(SettingsPage::KeyBindings)),
    scene("47-key-bindings-small", SMALL, || settings_on(SettingsPage::KeyBindings)),
    scene("06-edit-channel", LARGE, || {
        let mut app = connected();
        app.open_edit_channel(2);
        app
    }),
    scene("07-create-channel", LARGE, || {
        let mut app = connected();
        app.open_create_channel(Some(2));
        app
    }),
    scene("08-kick", LARGE, || {
        let mut app = connected();
        app.open_kick(3, false);
        app
    }),
    scene("09-ban", LARGE, || {
        let mut app = connected();
        app.open_ban(3);
        app
    }),
    scene("10-bans", LARGE, || {
        let mut app = connected();
        app.open_server_settings();
        let settings = app.server_settings.as_mut().expect("open");
        settings.tab = SettingsTab::Bans;
        settings.bans = Some(vec![
            BanInfo {
                id: 1,
                nickname: "Troll".into(),
                identity: Identity([9; 32]),
                ip: None,
                reason: "Spamming the lobby".into(),
                banned_by: "Santi".into(),
                created_unix: 1_763_000_000,
                expires_unix: Some(1_763_600_000),
            },
            BanInfo {
                id: 2,
                nickname: "griefer42".into(),
                identity: Identity([11; 32]),
                ip: Some("203.0.113.7".parse().expect("an address")),
                reason: String::new(),
                banned_by: "Marta".into(),
                created_unix: 1_762_050_000,
                expires_unix: None,
            },
        ]);
        app
    }),
    scene("46-no-bans", LARGE, || {
        let mut app = connected();
        app.open_server_settings();
        let settings = app.server_settings.as_mut().expect("open");
        settings.tab = SettingsTab::Bans;
        settings.bans = Some(Vec::new());
        app
    }),
    scene("11-poke", LARGE, || {
        let mut app = connected();
        app.open_poke(2);
        app
    }),
    scene("12-poked", LARGE, || {
        let mut app = connected();
        app.pokes.push_back(poke(4, "Ola", "come help in Ranked, we're one short", "20:21"));
        app
    }),
    scene("47-poked-several", LARGE, || {
        let mut app = connected();
        app.pokes.extend([
            poke(5, "Priya", "", "20:12"),
            poke(3, "Kenji", "", "20:17"),
            poke(4, "Ola", "come help in Ranked, we're one short", "20:19"),
            poke(2, "Marta", "we're starting!", "20:21"),
        ]);
        app
    }),
    scene("13-delete-channel", LARGE, || {
        let mut app = connected();
        app.open_delete_channel(3);
        app
    }),
    scene("48-delete-empty-channel", LARGE, || {
        let mut app = connected();
        app.open_delete_channel(6);
        app
    }),
    scene("49-kick-from-server", LARGE, || {
        let mut app = connected();
        app.open_kick(3, true);
        app
    }),
    scene("50-permissions-changed", TALL, || {
        let mut app = connected();
        app.open_edit_channel(8);
        let form = channel_form(&mut app);
        form.tab = FormTab::Permissions;
        let mut everyone = Override::inheriting(RoleId::EVERYONE);
        everyone.set(Perm::Speak, Setting::Deny);
        everyone.set(Perm::MoveMembers, Setting::Allow);
        form.overrides = vec![everyone];
        app
    }),
    scene("51-create-channel-filled", LARGE, || {
        let mut app = connected();
        app.open_create_channel(Some(2));
        let form = channel_form(&mut app);
        form.name = rune::TextEdit::new("Squad");
        form.limited = true;
        app
    }),
    scene("14-cert-change", LARGE, || {
        let mut app = disconnected();
        app.cert_change = Some(CertChange {
            address: "friday.example.com".into(),
            password: String::new(),
            pinned: Fingerprint([0xab; 32]),
            presented: Fingerprint([0x3c; 32]),
        });
        app
    }),
    scene("15-claim-ownership", LARGE, || {
        let mut app = connected();
        app.open_claim_ownership();
        app
    }),
    scene("17-roles", TALL, || {
        let mut app = connected();
        app.open_server_settings();
        app
    }),
    scene("18-roles-everyone", TALL, || {
        let mut app = connected();
        app.open_server_settings();
        app.server_settings.as_mut().expect("open").picked = Pick::Everyone;
        app
    }),
    scene("20-channel-permissions", TALL, || {
        let mut app = connected();
        app.open_edit_channel(8);
        channel_form(&mut app).tab = FormTab::Permissions;
        app
    }),
    scene("21-category-permissions", TALL, || {
        let mut app = connected();
        app.open_edit_channel(7);
        channel_form(&mut app).tab = FormTab::Permissions;
        app
    }),
    scene("22-create-category", LARGE, || {
        let mut app = connected();
        app.open_create_channel(None);
        channel_form(&mut app).kind = ChannelKind::Category;
        app
    }),
    scene("23-folded-category", LARGE, || {
        let mut app = connected();
        app.settings.folded.insert(ServerKey::of("friday.example.com:9988"), ["Staff".to_owned()].into());
        app
    }),
    scene("25-create-lobby", LARGE, || {
        let mut app = connected();
        app.open_create_channel(Some(2));
        let form = channel_form(&mut app);
        form.kind = ChannelKind::Lobby;
        form.name = rune::TextEdit::new("Squads");
        app
    }),
    scene("52-create-lobby-no-longer-offered", LARGE, || {
        let mut app = connected();
        app.open_create_channel(Some(2));
        channel_form(&mut app).kind = ChannelKind::Lobby;
        let view = app.view.as_mut().expect("connected");
        let member = ChannelPerms { perms: Perms::of(&[Perm::View, Perm::Join, Perm::Speak]), rename: false };
        let channels = view.channels.keys().map(|&c| (c, member)).collect();
        view.apply(&S2C::Permissions(Permissions { server: Perms::of(&[Perm::View]), channels }));
        app
    }),
    scene("26-cant-speak", LARGE, || {
        let mut app = connected();
        for id in [1, 5] {
            app.apply(&S2C::ClientSpeech { id, speech: Speech::NotHere });
        }
        app
    }),
    scene("27-voice-settings-cant-speak", LARGE, || {
        let mut app = settings_on(SettingsPage::Voice);
        app.apply(&S2C::ClientSpeech { id: 1, speech: Speech::NotHere });
        app
    }),
    scene("28-server-muted", LARGE, || {
        let mut app = connected();
        for (id, speech) in [(1, Speech::ServerMuted), (5, Speech::ServerMuted), (8, Speech::NotHere)] {
            app.apply(&S2C::ClientSpeech { id, speech });
        }
        app
    }),
    scene("24-moderator-edit", LARGE, || {
        let mut app = connected();
        let view = app.view.as_mut().expect("connected");
        let moderator =
            ChannelPerms { perms: Perms::of(&[Perm::View, Perm::Join, Perm::Speak, Perm::Kick]), rename: true };
        let channels = view.channels.keys().map(|&c| (c, moderator)).collect();
        view.apply(&S2C::Permissions(Permissions { server: Perms::of(&[Perm::View]), channels }));
        app.open_edit_channel(3);
        app
    }),
    scene("36-private-chat", LARGE, || {
        let mut app = connected();
        app.active_tab = 2;
        app.tabs[2].unread = 0;
        app.tabs[2].lines = vec![
            private("20:12", 30, 2, "Marta", "can you bring the spare headset tomorrow?"),
            private("20:13", 31, 1, "Santi", "yep"),
            private("20:19", 32, 2, "Marta", "thanks!"),
        ];
        app
    }),
    scene("73-empty-private-chat", LARGE, || {
        let mut app = connected();
        (app.active_tab, app.tabs[2].unread) = (2, 0);
        app
    }),
    scene("37-empty-channel", LARGE, || {
        let mut app = connected();
        app.apply(&S2C::ClientMoved { id: 1, channel: 6 });
        app.tabs[1].title = "Music".into();
        app.tabs[1].lines = vec![line("20:20", LineKind::System, "You joined Music")];
        app
    }),
    scene("38-kicked", LARGE, || {
        let mut app = connected();
        let Conn::Connected { server, login } = std::mem::replace(&mut app.conn, Conn::Disconnected) else {
            unreachable!("connected() connects")
        };
        let why = Lost { headline: "Kicked from the server".into(), detail: "by Marta: \"take a break\"".into() };
        let last = Box::new(app.view.take().expect("connected"));
        app.conn = Conn::Lost { server, login, why, last };
        app
    }),
    scene("39-first-run", LARGE, first_run),
    scene("33-update-ready", LARGE, || {
        let mut app = connected();
        app.updater = Updater::showing(Status::Ready(Release { version: "0.7.0".into(), protocol: PROTOCOL_VERSION }));
        app
    }),
    scene("16-connecting", LARGE, || {
        let mut app = disconnected();
        app.conn = Conn::Connecting(Login { address: "friday.example.com".into(), password: String::new() });
        app
    }),
    scene("53-shelf-one", LARGE, || {
        let mut app = connected();
        let still = Some(fake_still([0x14, 0x1c, 0x2a]));
        app.shelf.cards = vec![Card { sharer: 2, still, asked: Some(Instant::now()) }];
        app
    }),
    scene("54-shelf-three", LARGE, three_sharing),
    scene("55-shelf-watching-two", LARGE, || {
        let mut app = three_sharing();
        app.watching = watching(&[2, 3]);
        app
    }),
    scene("56-shelf-folded", LARGE, || {
        let mut app = three_sharing();
        app.watching = watching(&[3]);
        app.shelf.folded.insert(2);
        app
    }),
    scene("57-shelf-small", SMALL, three_sharing),
    scene("58-shelf-one-watching", LARGE, || {
        let mut app = connected();
        app.shelf.cards = vec![Card { sharer: 2, still: None, asked: Some(Instant::now()) }];
        app.watching = watching(&[2]);
        app
    }),
];

/// Scenes reached by pointing: menus, hovers and a drag, each from the
/// connected window. The keys are the element keys the surfaces give.
pub(super) const MENUS: &[Scene] = &[
    menu("19-user-roles", connected, &[Step::RightClick("user-2"), Step::Hover("menu-user-roles")]),
    menu("29-user-move-to", connected, &[Step::RightClick("user-5"), Step::Hover("menu-user-move-to")]),
    menu("30-server-menu", connected, &[Step::Click("server-menu"), Step::Hover("menu-server-settings")]),
    menu("31-your-menu", connected, &[Step::Click("your-menu"), Step::Hover("menu-you-settings")]),
    menu("32-channel-menu", connected, &[Step::RightClick("channel-3"), Step::Hover("menu-channel-join")]),
    menu("59-share-picker", share_picker, &[Step::Click("share-button"), Step::Hover("share-screen-0")]),
    menu("60-share-picker-expanded", share_picker, &[Step::Click("share-button"), Step::Click("share-app-1")]),
    menu("34-hover-channel", connected, &[Step::Hover("channel-6")]),
    menu("65-hover-message", connected, &[Step::Hover("message-2")]),
    menu("66-message-menu", connected, &[Step::RightClick("message-2"), Step::Hover("menu-message-edit")]),
    menu("67-message-toolbar", connected, &[Step::Hover("message-2"), Step::Hover("message-2-delete")]),
    menu("35-drag-member", connected, &[Step::Hold("user-5"), Step::DragTo("channel-1")]),
];

/// Every scene, the pointed ones last.
pub(super) fn all_scenes() -> impl Iterator<Item = &'static Scene> {
    SCENES.iter().chain(MENUS)
}

/// The scene called `name`.
pub(super) fn named(name: &str) -> &'static Scene {
    all_scenes().find(|scene| scene.name == name).unwrap_or_else(|| panic!("no scene named {name}"))
}

/// Whether `$T7_SNAPSHOT` (or `when_unset`) picks the scene `name`.
fn picked(name: &str, when_unset: &str) -> bool {
    name.contains(&std::env::var("T7_SNAPSHOT").unwrap_or_else(|_| when_unset.to_owned()))
}

// ---------------------------------------------------------------------------
// Driving a scene headless

/// T7's window around `app` with the system's own frame around it, as Windows
/// and Linux draw it on every machine that runs the tests.
fn window(app: App) -> rune::App<App> {
    crate::shell::app(app).chrome(Chrome { full_size_content: false, traffic_lights: None, drag_regions: false })
}

/// T7's window around `app`, headless at `size`, after its first frame.
pub(super) fn runtime(app: App, size: (f32, f32)) -> Rt {
    let mut rt = window(app).headless_runtime(size, Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

/// The scene called `name`, settled, its steps taken. Panics on a step
/// whose key isn't on screen.
pub(super) fn open(name: &str) -> Rt {
    let scene = named(name);
    let mut rt = runtime((scene.make)(), scene.size);
    settle(&mut rt);
    for &step in scene.steps {
        for input in inputs(&rt, step).unwrap_or_else(|missing| panic!("{name}: {missing}")) {
            input.send(&mut rt);
            rt.frame(DT);
        }
    }
    settle(&mut rt);
    rt
}

/// Runs frames until animations rest.
pub(super) fn settle(rt: &mut Rt) {
    for _ in 0..3 {
        rt.frame(DT);
    }
    rt.settle_all();
    rt.frame(DT);
}

/// The middle of the element keyed `key`.
pub(super) fn center(rt: &Rt, key: &str) -> (f32, f32) {
    rt.find(key).unwrap_or_else(|| panic!("no element keyed {key} on screen"))
}

pub(super) fn click(rt: &mut Rt, key: &str) {
    run_step(rt, Step::Click(key));
}

pub(super) fn right_click(rt: &mut Rt, key: &str) {
    run_step(rt, Step::RightClick(key));
}

pub(super) fn hover(rt: &mut Rt, key: &str) {
    run_step(rt, Step::Hover(key));
}

fn run_step(rt: &mut Rt, step: Step) {
    for input in inputs(rt, step).unwrap_or_else(|missing| panic!("{missing}")) {
        input.send(rt);
        rt.frame(DT);
    }
}

/// Types `text` into whatever has focus.
pub(super) fn type_text(rt: &mut Rt, text: &str) {
    for ch in text.chars() {
        let key = if ch == '\n' { rune::Key::Enter } else { rune::Key::Text(ch.to_string()) };
        rt.key(KeyEvent::from(key));
    }
    rt.frame(DT);
}

/// Presses and releases `key` with `mods` held, as the keyboard sends it.
pub(super) fn press(rt: &mut Rt, key: rune::Key, mods: rune::Mods) {
    let event = KeyEvent { key, mods };
    rt.key(event.clone());
    rt.frame(DT);
    rt.key_up(event);
    rt.frame(DT);
}

/// Binds `action` to `key` with `mods`, as the key bindings page saves it.
pub(super) fn bind(app: &mut App, action: Action, key: Key, mods: Mods) {
    let settings = &mut app.settings;
    let chord = Chord { mods, key };
    settings.bindings.set(action, &mut settings.audio.ptt_key, Some(Binding::Chord(chord))).expect("a free chord");
}

/// Every string the window shows: drawn text, behind a dialog too, and the
/// names of icon buttons (which show as tooltips). Multi-line text counts
/// line by line, as the previous UI's baselines do.
pub(super) fn visible_strings(rt: &Rt) -> BTreeSet<String> {
    let (w, h) = rt.viewport();
    let on_screen = |[x, y, rw, rh]: [f32; 4]| rw > 0.0 && rh > 0.0 && x < w && y < h && x + rw > 0.0 && y + rh > 0.0;
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.opacity > 0.01 && e.layer_opacity > 0.01 && on_screen(e.rect))
        .flat_map(|e| [e.text, e.accessible_name])
        .flatten()
        .flat_map(|s| s.lines().map(str::to_owned).collect::<Vec<_>>())
        .filter(|s| !s.trim().is_empty())
        .collect()
}

/// Whether the window shows `text` anywhere.
pub(super) fn shows(rt: &Rt, text: &str) -> bool {
    visible_strings(rt).contains(text)
}

/// Whether the last frame painted the focus ring round the element keyed
/// `key`: an outline in the kit's focus colour on the element's edge.
pub(super) fn ringed(rt: &Rt, key: &str) -> bool {
    let Some(field) = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)) else { return false };
    let ring = crate::theme::kit().c.border_focus.premul_srgb(1.0);
    let near = |a: &[f32], b: &[f32], by: f32| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by);
    rt.instances().iter().any(|i| i.params[0] > 0.0 && near(&i.rect, &field.rect, 1.0) && near(&i.border, &ring, 0.01))
}

/// One pointer event of a step, resolved to a point.
enum Pointer {
    Move(f32, f32),
    Down(f32, f32),
    Up(f32, f32),
    SecondaryDown(f32, f32),
    SecondaryUp(f32, f32),
}

impl Pointer {
    fn send(&self, rt: &mut Rt) {
        match *self {
            Self::Move(x, y) => rt.pointer_move(x, y),
            Self::Down(x, y) => rt.pointer_down(x, y),
            Self::Up(x, y) => rt.pointer_up(x, y),
            Self::SecondaryDown(x, y) => rt.secondary_down(x, y),
            Self::SecondaryUp(x, y) => rt.secondary_up(x, y),
        }
    }
}

/// The pointer events `step` makes, each to be followed by a frame; an
/// error names the key that isn't on screen.
fn inputs(rt: &Rt, step: Step) -> Result<Vec<Pointer>, String> {
    let at = |key: &str| rt.find(key).ok_or_else(|| format!("no element keyed {key} on screen"));
    Ok(match step {
        Step::Click(key) => {
            let (x, y) = at(key)?;
            vec![Pointer::Move(x, y), Pointer::Down(x, y), Pointer::Up(x, y)]
        }
        Step::RightClick(key) => {
            let (x, y) = at(key)?;
            vec![Pointer::Move(x, y), Pointer::SecondaryDown(x, y), Pointer::SecondaryUp(x, y)]
        }
        Step::Hover(key) => {
            let (x, y) = at(key)?;
            vec![Pointer::Move(x, y)]
        }
        Step::Hold(key) => {
            let (x, y) = at(key)?;
            vec![Pointer::Move(x, y), Pointer::Down(x, y)]
        }
        Step::DragTo(key) => {
            let (x, y) = at(key)?;
            let (fx, fy) = rt.pointer().unwrap_or((x, y));
            (1..=10)
                .map(|i| {
                    let t = i as f32 / 10.0;
                    Pointer::Move(fx + (x - fx) * t, fy + (y - fy) * t)
                })
                .collect()
        }
    })
}

// ---------------------------------------------------------------------------
// Renders

fn snapshot_dir() -> PathBuf {
    std::env::var_os("T7_SNAPSHOT_DIR").map_or_else(|| workspace().join("target/snapshots"), PathBuf::from)
}

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The GPU-rendered window for `scene` at `scale`, settled and stepped.
fn stepper(scene: &Scene, scale: f32) -> HeadlessStepper<App> {
    let config = HeadlessStepperConfig { size: Some(scene.size), scale, ..Default::default() };
    let mut stepper = window((scene.make)()).headless_stepper(config).expect("a headless GPU");
    stepper.step_frames(30).expect("frames");
    for &step in scene.steps {
        match inputs(stepper.runtime(), step) {
            Ok(inputs) => {
                for input in inputs {
                    input.send(stepper.runtime_mut());
                    stepper.step_frame().expect("a frame");
                }
            }
            // A surface that isn't ported yet has no such key; show the scene as it is.
            Err(missing) => println!("{}: {missing}", scene.name),
        }
    }
    stepper.step_frames(60).expect("frames");
    stepper
}

#[test]
#[ignore = "writes PNGs and text dumps for review"]
fn snapshots() {
    let dir = snapshot_dir();
    std::fs::create_dir_all(&dir).expect("snapshot dir");
    // 2 matches a Retina display, where misalignment of a pixel shows.
    let scale = std::env::var("T7_SNAPSHOT_SCALE").map_or(1.0, |s| s.parse().expect("T7_SNAPSHOT_SCALE is a number"));
    let mut written = 0;
    for scene in all_scenes().filter(|scene| picked(scene.name, "")) {
        let mut stepper = stepper(scene, scale);
        let frame = stepper.read_rgba_buffer().expect("the frame");
        rune::render::write_png(&dir.join(format!("{}.png", scene.name)), frame.width, frame.height, &frame.bytes)
            .expect("write png");
        let text: String = visible_strings(stepper.runtime()).into_iter().map(|s| s + "\n").collect();
        std::fs::write(dir.join(format!("{}.txt", scene.name)), text).expect("write text");
        written += 1;
    }
    println!("snapshots: wrote {written} scenes to {}", dir.display());
}

#[test]
#[ignore = "measures redraw time; run it in release"]
fn frame_time() {
    const FRAMES: usize = 260;
    const KEPT: usize = 200;
    let scene = all_scenes().find(|scene| picked(scene.name, "02-connected")).expect("a scene");
    let mut stepper = stepper(scene, 1.0);
    let mut times: Vec<f64> = (0..FRAMES)
        .map(|_| {
            let started = Instant::now();
            stepper.runtime_mut().invalidate();
            stepper.step_frame().expect("a frame");
            started.elapsed().as_secs_f64() * 1000.0
        })
        .skip(FRAMES - KEPT)
        .collect();
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times[((KEPT - 1) as f64 * q).round() as usize];
    let (w, h) = scene.size;
    println!(
        "frame_time {} {w}x{h}, last {KEPT} of {FRAMES} frames: median {:.3} ms, p10 {:.3} ms, p90 {:.3} ms",
        scene.name,
        at(0.5),
        at(0.1),
        at(0.9)
    );
}

// ---------------------------------------------------------------------------
// Parity with the previous UI

/// The previous UI's visible strings, one `<scene>.txt` per scene:
/// `$T7_PARITY_BASELINE`, or the `baseline-*` folder in `target/rune-port`.
fn baseline_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("T7_PARITY_BASELINE") {
        return Some(dir.into());
    }
    let port = workspace().join("target/rune-port");
    std::fs::read_dir(port).ok()?.flatten().map(|entry| entry.path()).find(|path| {
        path.is_dir() && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("baseline-"))
    })
}

/// (scene, string) pairs allowed to go missing, from
/// `.audit/rune-port-allowed.tsv` and any `.audit/rune-port-allowed-*.tsv`
/// next to it. Columns: scene (or `*` for every scene), string, reason.
fn allowed() -> BTreeSet<(String, String)> {
    let audit = workspace().join(".audit");
    let files = std::fs::read_dir(&audit).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| {
        let named = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rune-port-allowed"));
        named && path.extension().is_some_and(|e| e == "tsv")
    });
    let mut allowed = BTreeSet::new();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read the allow list");
        for row in text.lines().skip(1).filter(|row| !row.trim().is_empty()) {
            let mut columns = row.split('\t');
            let (Some(scene), Some(string), Some(reason)) = (columns.next(), columns.next(), columns.next()) else {
                panic!("{}: a row needs scene, string and reason: {row:?}", file.display());
            };
            assert!(!reason.trim().is_empty(), "{}: say why {string:?} may go missing", file.display());
            allowed.insert((scene.to_owned(), string.to_owned()));
        }
    }
    allowed
}

#[test]
#[ignore = "compares every scene's text with the previous UI's"]
fn rune_parity() {
    let baselines = baseline_dir().filter(|dir| dir.is_dir()).expect(
        "no baselines in target/rune-port; set T7_PARITY_BASELINE to the main checkout's target/rune-port/baseline-* folder",
    );
    let allowed = allowed();
    let filtered = std::env::var("T7_SNAPSHOT").is_ok();
    let (mut scenes, mut short, mut missing_total, mut allowed_total) = (0, 0, 0, 0);
    for scene in all_scenes().filter(|scene| picked(scene.name, "")) {
        let path = baselines.join(format!("{}.txt", scene.name));
        let baseline = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mut rt = runtime((scene.make)(), scene.size);
        settle(&mut rt);
        for &step in scene.steps {
            match inputs(&rt, step) {
                Ok(inputs) => {
                    for input in inputs {
                        input.send(&mut rt);
                        rt.frame(DT);
                    }
                }
                Err(missing) => println!("{}: {missing}", scene.name),
            }
        }
        settle(&mut rt);
        let shown = visible_strings(&rt);
        let is_allowed = |s: &str| {
            allowed.contains(&(scene.name.to_owned(), s.to_owned()))
                || allowed.contains(&("*".to_owned(), s.to_owned()))
        };
        let gone: Vec<&str> = baseline.lines().filter(|s| !s.trim().is_empty() && !shown.contains(*s)).collect();
        let (excused, missing): (Vec<&str>, Vec<&str>) = gone.into_iter().partition(|s| is_allowed(s));
        scenes += 1;
        allowed_total += excused.len();
        if !missing.is_empty() {
            short += 1;
            missing_total += missing.len();
            println!("{}: {} missing", scene.name, missing.len());
            if filtered {
                for s in &missing {
                    println!("    {s}");
                }
            }
        }
    }
    println!(
        "rune_parity: {short} of {scenes} scenes miss {missing_total} strings ({allowed_total} allowed by the list)"
    );
    assert_eq!(missing_total, 0, "strings the previous UI showed are missing; list them with T7_SNAPSHOT=<scene>");
}

// ---------------------------------------------------------------------------
// The shell's own behaviour

#[test]
fn only_the_top_dialog_uses_its_submit_binding() {
    use rune::Key as K;
    let mut app = connected();
    app.open_poke(2);
    app.open_edit_channel(2);
    bind(&mut app, Action::SendPoke, Key::F6, Mods::NONE);
    bind(&mut app, Action::EditChannel, Key::F6, Mods::NONE);
    bind(&mut app, Action::DismissDialog, Key::F7, Mods::NONE);
    let mut rt = runtime(app, SMALL);
    settle(&mut rt);
    press(&mut rt, K::Enter, rune::Mods::NONE);
    press(&mut rt, K::Escape, rune::Mods::NONE);
    assert!(rt.state.channel_dialog.is_some() && rt.state.poke_form.is_some());
    press(&mut rt, K::Function(7), rune::Mods::NONE);
    assert!(rt.state.channel_dialog.is_none() && rt.state.poke_form.is_some());
    press(&mut rt, K::Function(6), rune::Mods::NONE);
    assert!(rt.state.poke_form.is_none());
}

#[cfg(windows)]
#[test]
fn background_shortcuts_toggle_without_a_frame_and_follow_the_settings() {
    use crate::hotkey::{Backend, Hotkeys, State};
    struct Accept;
    impl Backend for Accept {
        fn register(&mut self, _: i32, _: crate::bindings::Hotkey) -> Result<(), String> {
            Ok(())
        }
        fn unregister(&mut self, _: i32) {}
    }
    let mut app = connected();
    app.hotkeys = Hotkeys::with_backend(Box::new(Accept));
    let mut rt = runtime(app, SMALL);
    assert_eq!(rt.state.hotkeys.state(Action::ToggleMic), &State::Off);
    assert!(!rt.state.background_hotkey(1), "nothing is registered until it is opted in");

    rt.state.settings.background.set(Action::ToggleMic, true);
    rt.frame(DT);
    let (id, _) = (1..=2).find_map(|id| rt.state.hotkeys.resolve(id).map(|found| (id, found))).expect("registered");
    assert!(rt.state.background_hotkey(id));
    let status = rt.state.settings.status;
    assert!(status.muted && !status.deafened, "only the microphone toggles");
    assert!(rt.state.background_hotkey(id));
    assert!(!rt.state.settings.status.muted);
    assert!(!rt.state.background_hotkey(id + 40), "an unknown registration is ignored");

    bind(&mut rt.state, Action::ToggleMic, Key::F11, Mods::NONE);
    assert!(!rt.state.background_hotkey(id), "a message for the old chord is dropped");
    rt.frame(DT);
    assert!(matches!(
        rt.state.hotkeys.state(Action::ToggleMic),
        State::Failed(why) if why.contains(Action::ToggleFullscreen.label())
    ));
    assert!(rt.state.hotkeys.resolve(id).is_none());

    rt.state.settings.background.set(Action::ToggleMic, false);
    rt.frame(DT);
    assert_eq!(rt.state.hotkeys.state(Action::ToggleMic), &State::Off);
}
