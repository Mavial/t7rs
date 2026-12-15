//! The server core: a single task that owns all state.
//!
//! Connection tasks send [`Event`]s in; the core mutates state and pushes
//! pre-encoded frames out to each connection's writer queue. One owner means
//! no locks and a total order of events, and every broadcast is serialised
//! exactly once no matter how many clients receive it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use t7_proto::files::{self as wire_files, Attachment, ChannelFile, Cursor, FileId};
use t7_proto::perms::{Override, Perm, Permissions, Rank, RoleChange, RoleId, Roles, Scope, Standing, Subject};
use t7_proto::voice::{self, ToClient, ToServer};
use t7_proto::{
    BanId, BanInfo, C2S, ChannelId, ChannelInfo, ChannelKind, ChannelSettings, Chat, ClientId, ClientInfo,
    ClientStatus, Content, Edited, Identity, LeaveReason, MAX_POKE_LEN, MAX_REASON_LEN, MAX_SEALED_LEN, MAX_TEXT_LEN,
    MAX_WATCHED, MIN_PROTOCOL_VERSION, MessageId, PREVIEW_BURST, PREVIEW_REFILL, PROTOCOL_VERSION, PasswordChange, S2C,
    ServerInfo, Speech, TextTarget, encode_frame, validate_nickname,
};
use tokio::net::UdpSocket;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::bans::{self, Bans, NewBan, describe_duration};
use crate::channels::{ChannelError, Channels};
use crate::files;
use crate::history::{History, Kept, Stored};
use crate::roles::RoleStore;

/// A complete, ready-to-write frame shared between all recipients.
pub type Frame = Arc<[u8]>;

/// Outgoing frames buffered per client before we consider it too slow.
pub const OUTBOX_CAPACITY: usize = 1024;
/// Stands in for whoever posted a file: client ids start at 1.
const NO_CONNECTION: ClientId = 0;
const MESSAGE_GONE: &str = "that message no longer exists";
const NOT_KEPT: &str = "the server couldn't keep that change; try again";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Edit,
    Delete,
}

pub enum Event {
    Join {
        addr: SocketAddr,
        protocol: u16,
        nickname: String,
        password: Option<String>,
        /// Proven on this connection; `None` if the proof didn't verify.
        identity: Option<Identity>,
        outbox: mpsc::Sender<Frame>,
        /// Receives the assigned id, or `None` if the handshake was rejected.
        reply: oneshot::Sender<Option<ClientId>>,
    },
    Message {
        id: ClientId,
        msg: C2S,
    },
    Left {
        id: ClientId,
        reason: LeaveReason,
    },
    /// A raw voice datagram, not yet authenticated.
    Voice {
        from: SocketAddr,
        data: Vec<u8>,
    },
    File(files::Core),
}

struct Client {
    info: ClientInfo,
    addr: SocketAddr,
    outbox: mpsc::Sender<Frame>,
    text_bucket: TokenBucket,
    history_bucket: TokenBucket,
    voice: voice::ServerSide,
    /// Learned from the first authenticated datagram (works behind NAT).
    voice_addr: Option<SocketAddr>,
    voice_bucket: TokenBucket,
    watching: BTreeSet<ClientId>,
    video_bucket: TokenBucket,
    over_limit_frame: Option<u32>,
    frames_over_limit: u32,
    keyframe_asked: Option<Instant>,
    previews: BTreeMap<ClientId, Preview>,
    preview_bucket: TokenBucket,
    last_sent_permissions: Permissions,
    last_sent_locations: HashMap<ClientId, ChannelId>,
    arrived: Instant,
    file_session: Option<FileSession>,
    file_password: Option<u64>,
}

struct FileSession {
    key: wire_files::SessionKey,
    slots: Arc<Semaphore>,
    bucket: TokenBucket,
    access: (Vec<ChannelId>, bool),
}

impl Client {
    fn subject(&self) -> Subject {
        Subject { client: self.info.id, identity: self.info.identity }
    }

    fn share_ended(&mut self) {
        let frames = std::mem::take(&mut self.frames_over_limit);
        if frames > 0 {
            tracing::info!(id = self.info.id, frames, "screen share went over the video rate limit");
        }
        self.over_limit_frame = None;
    }

    fn over_video_limit(&mut self, frame: u32, bytes: usize) -> bool {
        if self.over_limit_frame == Some(frame) {
            return true;
        }
        if self.video_bucket.take_n(bytes as f32) {
            return false;
        }
        self.over_limit_frame = Some(frame);
        self.frames_over_limit += 1;
        true
    }

    fn takes_preview(&mut self, sharer: ClientId, frame: u32, key: bool) -> bool {
        let Some(preview) = self.previews.get_mut(&sharer) else { return false };
        match *preview {
            Preview::Asked if key => {
                *preview = Preview::Sending { frame };
                true
            }
            Preview::Sending { frame: sending } if sending == frame => true,
            Preview::Sending { frame: sending } if sending < frame => {
                self.previews.remove(&sharer);
                false
            }
            Preview::Asked | Preview::Sending { .. } => false,
        }
    }
}

enum Preview {
    Asked,
    Sending { frame: u32 },
}

const VIDEO_BITS_PER_SEC: u32 = 12_000_000;

/// Rate limiter: `burst` tokens at once, refilled at `per_sec`.
struct TokenBucket {
    tokens: f32,
    burst: f32,
    per_sec: f32,
    last: Instant,
}

impl TokenBucket {
    /// Chat: 8 messages at once, then 2 per second.
    fn text() -> Self {
        Self::new(8.0, 2.0)
    }

    /// Pages of chat history: a few at once for the chats a client opens.
    fn history() -> Self {
        Self::new(8.0, 4.0)
    }

    /// Voice: 50 frames per second is real time; allow some jitter on top.
    fn voice() -> Self {
        Self::new(40.0, 60.0)
    }

    fn video() -> Self {
        Self::new(voice::MAX_ACCESS_UNIT as f32, VIDEO_BITS_PER_SEC as f32 / 8.0)
    }

    fn preview() -> Self {
        Self::new(PREVIEW_BURST as f32, 1.0 / PREVIEW_REFILL.as_secs_f32())
    }

    fn new(burst: f32, per_sec: f32) -> Self {
        Self { tokens: burst, burst, per_sec, last: Instant::now() }
    }

    fn take(&mut self) -> bool {
        self.take_n(1.0)
    }

    fn take_n(&mut self, cost: f32) -> bool {
        let now = Instant::now();
        let refill = now.duration_since(self.last).as_secs_f32() * self.per_sec;
        self.tokens = (self.tokens + refill).min(self.burst);
        self.last = now;
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RolesTo {
    EveryEditor,
    NewEditors,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelListsTo {
    Everyone,
    WhoseViewChanged,
}

/// What the server keeps between runs.
pub struct Stores {
    pub channels: Channels,
    pub bans: Bans,
    pub roles: RoleStore,
    pub files: files::Store,
    pub history: History,
}

pub struct Server {
    info: ServerInfo,
    password: Option<String>,
    channels: Channels,
    bans: Bans,
    roles: RoleStore,
    files: files::Store,
    history: History,
    data_dir: Option<PathBuf>,
    clients: HashMap<ClientId, Client>,
    next_id: ClientId,
    /// Clients whose outbox overflowed or closed; removed after the current event.
    dead: Vec<ClientId>,
    udp: Arc<UdpSocket>,
    datagram: Vec<u8>,
    mutes: HashSet<Identity>,
}

impl Server {
    pub fn new(cfg: &crate::config::Config, stores: Stores, data_dir: Option<PathBuf>, udp: Arc<UdpSocket>) -> Self {
        let Stores { channels, bans, roles, files, history } = stores;
        Self {
            info: ServerInfo { name: cfg.name.clone(), welcome: cfg.welcome.clone(), max_clients: cfg.max_clients },
            password: cfg.password().map(str::to_owned),
            channels,
            bans,
            roles,
            files,
            history,
            data_dir,
            clients: HashMap::new(),
            next_id: 1,
            dead: Vec::new(),
            udp,
            datagram: Vec::with_capacity(voice::MAX_DATAGRAM),
            mutes: HashSet::new(),
        }
    }

    pub async fn run(mut self, mut events: mpsc::Receiver<Event>) {
        while let Some(ev) = events.recv().await {
            self.handle(ev);
            self.reap();
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Join { addr, protocol, nickname, password, identity, outbox, reply } => {
                let id = self.join(addr, protocol, nickname, password, identity, outbox);
                let _ = reply.send(id);
            }
            Event::Message { id, msg } => self.message(id, msg),
            Event::Left { id, reason } => self.remove(id, reason),
            Event::Voice { from, mut data } => self.voice(from, &mut data),
            Event::File(request) => self.file_transfer(request),
        }
    }

    fn voice(&mut self, from: SocketAddr, data: &mut [u8]) {
        let Some(id) = voice::sender(data) else { return };
        let Some(sender) = self.clients.get_mut(&id) else { return };
        let Some(msg) = sender.voice.open(data) else { return };
        if sender.voice_addr != Some(from) {
            tracing::debug!(id, %from, "voice address learned");
            sender.voice_addr = Some(from);
        }
        match msg {
            ToServer::Ping { nonce } => {
                sender.voice.seal(ToClient::Pong { nonce }, &mut self.datagram);
                let _ = self.udp.try_send_to(&self.datagram, from);
            }
            ToServer::Audio { seq, payload } => {
                let status = sender.info.status;
                if sender.info.speech != Speech::Allowed
                    || status.muted
                    || status.deafened
                    || !sender.voice_bucket.take()
                {
                    return;
                }
                let channel = sender.info.channel;
                let listeners = self
                    .clients
                    .values_mut()
                    .filter(|c| c.info.id != id && c.info.channel == channel && !c.info.status.deafened);
                let audio = ToClient::Audio { from: id, seq, payload };
                forward(&self.udp, &mut self.datagram, audio, listeners);
            }
            ToServer::Video { frame, part, parts, key, payload } => {
                if !sender.info.sharing || sender.info.speech != Speech::Allowed {
                    return;
                }
                if sender.over_video_limit(frame, payload.len()) {
                    return;
                }
                let channel = sender.info.channel;
                let viewers = self.clients.values_mut().filter_map(|c| {
                    let previewing = c.takes_preview(id, frame, key);
                    ((c.watching.contains(&id) || previewing) && c.info.channel == channel).then_some(c)
                });
                let video = ToClient::Video { from: id, frame, part, parts, key, payload };
                forward(&self.udp, &mut self.datagram, video, viewers);
            }
        }
    }

    fn join(
        &mut self,
        addr: SocketAddr,
        protocol: u16,
        nickname: String,
        password: Option<String>,
        identity: Option<Identity>,
        outbox: mpsc::Sender<Frame>,
    ) -> Option<ClientId> {
        let reject = |reason: &str| {
            tracing::info!(%addr, reason, "rejected connection");
            let _ = outbox.try_send(encode(&S2C::Rejected { reason: reason.into() }));
            None
        };
        if protocol < MIN_PROTOCOL_VERSION {
            return reject(&format!(
                "protocol mismatch (server {PROTOCOL_VERSION}, client {protocol}); please update your T7"
            ));
        }
        if protocol > PROTOCOL_VERSION {
            return reject(&format!(
                "protocol mismatch (server {PROTOCOL_VERSION}, client {protocol}); this server needs an update"
            ));
        }
        let Some(identity) = identity else { return reject("your identity proof is invalid") };
        let now = unix_now();
        if let Some(ban) = self.bans.find(identity, addr.ip(), now) {
            return reject(&banned_message(ban, now));
        }
        if let Some(pw) = &self.password
            && password.as_deref() != Some(pw.as_str())
        {
            return reject("wrong server password");
        }
        if self.clients.len() as u32 >= self.info.max_clients {
            return reject("server is full");
        }
        let nickname = match validate_nickname(&nickname) {
            Ok(n) => self.unique_nickname(n),
            Err(e) => return reject(e),
        };

        let id = self.next_id;
        self.next_id += 1;
        let renamed = self.roles.refresh_nickname(identity, &nickname);
        let role = self.roles.roles().title(identity);
        let permissions = self.permissions_of(Subject { client: id, identity });
        let channel = self.landing_channel(&permissions, None);
        let status = ClientStatus::default();
        let speech = speech(self.mutes.contains(&identity), &permissions, channel);
        let info = ClientInfo { id, nickname, channel, status, role, identity, speech, sharing: false };
        let editor = permissions.edits_permissions();

        let seen = self.clients.values().filter(|c| permissions.sees(c.info.channel));
        let mut locations: HashMap<ClientId, ChannelId> = seen.map(|c| (c.info.id, c.info.channel)).collect();
        locations.insert(id, channel);
        let mut clients: Vec<ClientInfo> =
            self.clients.values().filter(|c| locations.contains_key(&c.info.id)).map(|c| c.info.clone()).collect();
        clients.push(info.clone());
        let mut voice_key = [0u8; 32];
        if let Err(e) = getrandom::fill(&mut voice_key) {
            tracing::error!("no system randomness for the voice key: {e}");
            return reject("server error");
        }
        let welcome = S2C::Welcome {
            your_id: id,
            voice_key,
            server: self.info.clone(),
            channels: self.channel_list(&permissions),
            clients,
            permissions: permissions.clone(),
        };
        if outbox.try_send(encode(&welcome)).is_err() {
            return None;
        }

        tracing::info!(%addr, id, nickname = %info.nickname, "client joined");
        for c in self.clients.values_mut().filter(|c| c.last_sent_permissions.sees(channel)) {
            c.last_sent_locations.insert(id, channel);
        }
        self.broadcast(&S2C::ClientJoined(info.clone()), |c| c.last_sent_locations.contains_key(&id));
        self.clients.insert(
            id,
            Client {
                info,
                addr,
                outbox,
                text_bucket: TokenBucket::text(),
                history_bucket: TokenBucket::history(),
                voice: voice::ServerSide::new(&voice_key),
                voice_addr: None,
                voice_bucket: TokenBucket::voice(),
                watching: BTreeSet::new(),
                video_bucket: TokenBucket::video(),
                over_limit_frame: None,
                frames_over_limit: 0,
                keyframe_asked: None,
                previews: BTreeMap::new(),
                preview_bucket: TokenBucket::preview(),
                last_sent_permissions: permissions,
                last_sent_locations: locations,
                arrived: Instant::now(),
                file_session: None,
                file_password: None,
            },
        );
        if renamed {
            self.save_roles();
        }
        if renamed || editor {
            let editors = |c: &Client| c.last_sent_permissions.edits_permissions() && (renamed || c.info.id == id);
            self.broadcast(&S2C::Roles(self.roles.roles().clone()), editors);
        }
        Some(id)
    }

    /// If the name is taken, append a number instead of refusing.
    fn unique_nickname(&self, base: String) -> String {
        let taken = |n: &str| self.clients.values().any(|c| c.info.nickname.eq_ignore_ascii_case(n));
        if !taken(&base) {
            return base;
        }
        (1..).map(|i| format!("{base}{i}")).find(|n| !taken(n)).expect("infinite iterator")
    }

    fn landing_channel(&self, permissions: &Permissions, leaving: Option<ChannelId>) -> ChannelId {
        let default = self.channels.default_id();
        std::iter::once(default)
            .chain(self.channels.ids_in_order())
            .find(|&ch| {
                let joinable = self.channels.get(ch).is_some_and(|c| c.kind == ChannelKind::Voice);
                let open = self.has_room(ch) && self.channels.password_ok(ch, None);
                Some(ch) != leaving && joinable && permissions.may_in(ch, Perm::View) && open
            })
            .unwrap_or(default)
    }

    fn has_room(&self, channel: ChannelId) -> bool {
        match self.channels.get(channel).and_then(|c| c.max_clients) {
            Some(max) => self.count_in(channel) < max,
            None => true,
        }
    }

    fn count_in(&self, channel: ChannelId) -> u32 {
        self.clients.values().filter(|c| c.info.channel == channel).count() as u32
    }

    fn message(&mut self, id: ClientId, msg: C2S) {
        let Some(client) = self.clients.get(&id) else { return };
        if channels_named(&msg).any(|c| !client.last_sent_permissions.sees(c)) {
            return self.error(id, "channel does not exist");
        }
        match msg {
            C2S::Hello { .. } => self.error(id, "already connected"),
            C2S::FileHello { .. } => self.error(id, "open a separate connection to transfer a file"),
            C2S::Files(command) => self.file_command(id, command),
            C2S::JoinChannel { channel, password } => self.join_channel(id, channel, password.as_deref()),
            C2S::SendText { target, text } => self.text(id, target, text),
            C2S::SendSealed { to, sealed } => self.sealed(id, to, sealed),
            C2S::EditText { id: message, content } => self.edit_text(id, message, content),
            C2S::DeleteText { id: message } => self.delete_text(id, message),
            C2S::History { chat, before } => self.history(id, chat, before),
            C2S::SetStatus(status) => {
                let client = self.clients.get_mut(&id).expect("checked above");
                if client.info.status != status {
                    client.info.status = status;
                    self.broadcast(&S2C::ClientStatus { id, status }, |c| c.last_sent_locations.contains_key(&id));
                }
            }
            C2S::Ping { nonce } => self.send(id, &S2C::Pong { nonce }),
            C2S::Goodbye => self.remove(id, LeaveReason::Disconnected),
            C2S::Poke { target, message } => self.poke(id, target, message),
            C2S::CreateChannel { parent, settings, temporary, kind } => {
                self.create_channel(id, parent, &settings, temporary, kind);
            }
            C2S::EditChannel { id: channel, settings } => self.edit_channel(id, channel, &settings),
            C2S::MoveChannel { id: channel, parent, position } => {
                let old_parent = self.channels.get(channel).and_then(|c| c.parent);
                let manages = |scope| self.may(id, Perm::ManageChannels, scope);
                if !(manages(Scope::Channel(channel))
                    && manages(Scope::within(parent))
                    && manages(Scope::within(old_parent)))
                {
                    return self.error(id, "you can't move this channel there");
                }
                match self.channels.move_to(channel, parent, position) {
                    Ok(()) => {
                        self.channels_changed();
                        self.save_channels();
                    }
                    Err(e) => self.error(id, &e.message()),
                }
            }
            C2S::DeleteChannel { id: channel } => self.delete_channel(id, channel),
            C2S::SetDefaultChannel { id: channel } => {
                if !self.may(id, Perm::ManageChannels, Scope::Server) {
                    return self.error(id, "you can't change the default channel");
                }
                match self.channels.set_default(channel) {
                    Ok(()) => {
                        self.channels_changed();
                        self.save_channels();
                    }
                    Err(e) => self.error(id, &e.message()),
                }
            }
            C2S::ClaimOwnership { token } => self.claim(id, &token),
            C2S::SetModerator { channel, identity, moderator } => {
                let mine = self.standing(id, Scope::Channel(channel));
                let roles = self.roles.roles();
                if !mine.perms.has(Perm::ManagePermissions) || mine.rank <= roles.height(RoleId::MODERATOR) {
                    return self.error(id, "you can't choose who moderates this channel");
                }
                if mine.rank <= roles.rank(identity) {
                    return self.error(id, "you can only choose moderators whose role is below yours");
                }
                let permanent = self.channels.get(channel).is_some_and(|c| !c.temporary);
                match self.channels.set_moderator(channel, identity, moderator) {
                    Ok(true) => {
                        self.channels_changed();
                        if permanent {
                            self.save_channels();
                        }
                    }
                    Ok(false) => {}
                    Err(e) => self.error(id, &e.message()),
                }
            }
            C2S::Kick { target, from_server, reason } => self.kick(id, target, from_server, &reason),
            C2S::Ban { target, duration_secs, reason, include_ip } => {
                self.ban(id, target, duration_secs, &reason, include_ip);
            }
            C2S::ListBans => self.list_bans(id),
            C2S::Unban { id: ban } => self.unban(id, ban),
            C2S::ChangeRoles(change) => self.change_roles(id, change),
            C2S::SetOverride { channel, role, allow, deny } => {
                self.set_override(id, channel, Override::allowing(role, allow).and_denying(deny));
            }
            C2S::ServerMute { target, muted } => self.server_mute(id, target, muted),
            C2S::MoveMember { target, channel } => self.move_member(id, target, channel),
            C2S::SetSharing(sharing) => self.set_sharing(id, sharing),
            C2S::Watch { sharer, on } => self.watch(id, sharer, on),
            C2S::NeedKeyframe { from } => {
                if self.clients[&id].watching.contains(&from) {
                    self.ask_for_keyframe(from);
                }
            }
            C2S::Preview { sharer } => self.preview(id, sharer),
        }
    }

    fn file_command(&mut self, id: ClientId, command: wire_files::Command) {
        use wire_files::{Command, Event};

        let event = match command {
            Command::Subscribe => {
                if self.clients[&id].file_session.is_none() {
                    let mut key = [0; 32];
                    if let Err(e) = getrandom::fill(&mut key) {
                        return self
                            .send(id, &S2C::Files(Event::Error { request: None, message: files::storage_error(e) }));
                    }
                    self.clients.get_mut(&id).expect("connected").file_session = Some(FileSession {
                        key,
                        slots: Arc::new(Semaphore::new(3)),
                        bucket: TokenBucket::new(16.0, 8.0),
                        access: (Vec::new(), false),
                    });
                }
                let key = self.clients[&id].file_session.as_ref().expect("subscribed").key;
                self.send(id, &S2C::Files(Event::Ready { limit: self.files.limit(), key }));
                self.sync_file_access(id, true);
                return;
            }
            Command::List { request, channel, before, query } => {
                let Some(session) = self.clients.get_mut(&id).and_then(|c| c.file_session.as_mut()) else { return };
                if !session.bucket.take() || query.len() > wire_files::NAME_BYTES {
                    Event::Error {
                        request: Some(request),
                        message: "Too many file requests or search text is too long".into(),
                    }
                } else if channel.is_some_and(|channel| !self.file_access(id, channel, false)) {
                    Event::Error { request: Some(request), message: files::unavailable() }
                } else {
                    let scope = self
                        .channels
                        .file_channels()
                        .filter(|&(_, ch)| channel.is_none_or(|wanted| wanted == ch) && self.file_access(id, ch, false))
                        .map(|(key, ch)| (key, (ch, self.channels.get(ch).expect("found").name.as_str())))
                        .collect();
                    let (files, next) = self.files.page(&scope, before, &query);
                    Event::Page { request, files, next }
                }
            }
            Command::Edit { id: file, name, caption } => return self.edit_file(id, file, name, caption),
            Command::Delete { id: file } => return self.delete_file(id, file),
            Command::SetLimit(bytes) => {
                if !self.may(id, Perm::ManageRoles, Scope::Server) {
                    Event::Error { request: None, message: "You can't change the upload limit".into() }
                } else if !(1..=wire_files::MAX_LIMIT).contains(&bytes) {
                    Event::Error {
                        request: None,
                        message: "Enter a positive file size within the supported range".into(),
                    }
                } else if let Err(err) = self.files.set_limit(bytes) {
                    Event::Error { request: None, message: files::storage_error(err) }
                } else {
                    self.broadcast(&S2C::Files(Event::Limit(bytes)), |c| c.file_session.is_some());
                    return;
                }
            }
        };
        self.send(id, &S2C::Files(event));
    }

    fn file_access(&self, id: ClientId, channel: ChannelId, posting: bool) -> bool {
        let Some(c) = self.clients.get(&id) else { return false };
        let may = |perm| c.last_sent_permissions.may_in(channel, perm);
        self.channels.get(channel).is_some_and(|info| info.kind == ChannelKind::Voice)
            && c.last_sent_permissions.sees(channel)
            && may(Perm::Join)
            && (may(Perm::Bypass)
                || self
                    .channels
                    .password_revision(channel)
                    .is_none_or(|revision| c.info.channel == channel && c.file_password == Some(revision)))
            && (!posting || (c.info.channel == channel && may(Perm::SendMessages)))
    }

    fn sync_file_access(&mut self, id: ClientId, force: bool) {
        let Some(client) = self.clients.get(&id).filter(|c| c.file_session.is_some()) else { return };
        let mut readable: Vec<_> = self
            .channels
            .file_channels()
            .map(|(_, id)| id)
            .filter(|&channel| self.file_access(id, channel, false))
            .collect();
        readable.sort_unstable();
        let can_post_here = self.file_access(id, client.info.channel, true);
        let state =
            &mut self.clients.get_mut(&id).expect("connected").file_session.as_mut().expect("subscribed").access;
        if force || *state != (readable.clone(), can_post_here) {
            *state = (readable.clone(), can_post_here);
            self.send(id, &S2C::Files(wire_files::Event::Access { readable, can_post_here }));
        }
    }

    fn file_transfer(&mut self, req: files::Core) {
        match req {
            files::Core::Start { client, key, identity, request, reply } => {
                let _ = reply.send(self.start_file(client, key, identity, request));
            }
            files::Core::Check { client, channel, access, reply } => {
                let allowed = match access {
                    files::Access::Post => self.file_access(client, channel, true),
                    files::Access::Read(file) => {
                        self.file_access(client, channel, false) && self.files.get(file).is_some()
                    }
                };
                let _ = reply.send(allowed);
            }
            files::Core::Publish { client, channel, record, staged, reply } => {
                let result = if reply.is_closed()
                    || !self.file_access(client, channel, true)
                    || self.channels.file_key(channel) != Some(&record.channel_key)
                {
                    Err(files::unavailable())
                } else {
                    let posted = ChannelFile { channel, attachment: record.attachment.clone() };
                    self.files.publish(record, staged).map_err(files::storage_error).map(|()| {
                        self.broadcast(&S2C::Files(wire_files::Event::Posted(posted)), |c| {
                            hears_of_file_changes(c, channel)
                        });
                    })
                };
                let _ = reply.send(result);
            }
        }
    }

    fn start_file(
        &mut self,
        id: ClientId,
        key: wire_files::SessionKey,
        identity: Option<Identity>,
        req: wire_files::Request,
    ) -> Result<files::Job, String> {
        use wire_files::Request;

        let c = self.clients.get_mut(&id).ok_or_else(files::unavailable)?;
        let session = c
            .file_session
            .as_mut()
            .filter(|s| s.key == key && Some(c.info.identity) == identity)
            .ok_or_else(files::unavailable)?;
        if !session.bucket.take() {
            return Err("Too many file requests. Try again in a moment".into());
        }
        let permit = session.slots.clone().try_acquire_owned().map_err(|_| "Too many active transfers".to_owned())?;
        let (author, nickname) = (c.info.identity, c.info.nickname.clone());
        let (channel, operation) = match req {
            Request::Upload { channel, name, size, caption } => {
                if !self.file_access(id, channel, true) {
                    return Err(files::unavailable());
                }
                if !wire_files::valid_name(&name) {
                    return Err("That file name is not supported".into());
                }
                let limit = self.files.limit();
                if size > limit {
                    return Err(format!("The file exceeds this server's {limit}-byte per-file limit"));
                }
                let caption = files::caption(caption)?;
                let channel_key = self.channels.file_key(channel).expect("checked").to_owned();
                let key = Cursor { posted_ms: 0, id: files::new_id().map_err(files::storage_error)? };
                let attachment = Attachment { key, author, nickname, name, size, caption };
                let temporary_channel = self.channels.get(channel).expect("checked").temporary;
                let record = files::Record { channel_key, temporary_channel, attachment };
                (channel, files::Operation::Upload { root: self.files.root().to_owned(), record })
            }
            Request::Download { id: file } => {
                let (channel, record) = self.readable_file(id, file).ok_or_else(files::unavailable)?;
                let size = record.attachment.size;
                (channel, files::Operation::Download { id: file, path: self.files.content(file), size })
            }
        };
        Ok(files::Job { client: id, channel, operation, permit })
    }

    /// A file `id` may see, and the channel it is in.
    fn readable_file(&self, id: ClientId, file: FileId) -> Option<(ChannelId, &files::Record)> {
        let record = self.files.get(file)?;
        let (_, channel) = self.channels.file_channels().find(|(key, _)| *key == record.channel_key)?;
        self.file_access(id, channel, false).then_some((channel, record))
    }

    fn edit_file(&mut self, id: ClientId, file: FileId, name: String, caption: String) {
        let Some((channel, record)) = self.readable_file(id, file) else {
            return self.error(id, &files::unavailable());
        };
        let author = Subject { client: NO_CONNECTION, identity: record.attachment.author };
        if let Some(why) = self.change_refusal(id, author, Some(Scope::Channel(channel)), Change::Edit) {
            return self.error(id, &why);
        }
        if !wire_files::valid_name(&name) {
            return self.error(id, "That file name is not supported");
        }
        let caption = match files::caption(caption) {
            Ok(caption) => caption,
            Err(why) => return self.error(id, &why),
        };
        if !self.takes_text(id) {
            return;
        }
        match self.files.edit(file, name, caption) {
            Ok(record) => {
                let edited = ChannelFile { channel, attachment: record.attachment.clone() };
                self.broadcast(&S2C::Files(wire_files::Event::Edited(edited)), |c| hears_of_file_changes(c, channel));
            }
            Err(e) => self.error(id, &files::storage_error(e)),
        }
    }

    fn delete_file(&mut self, id: ClientId, file: FileId) {
        let Some((channel, record)) = self.readable_file(id, file) else {
            return self.error(id, &files::unavailable());
        };
        let author = Subject { client: NO_CONNECTION, identity: record.attachment.author };
        if let Some(why) = self.change_refusal(id, author, Some(Scope::Channel(channel)), Change::Delete) {
            return self.error(id, &why);
        }
        if !self.takes_text(id) {
            return;
        }
        match self.files.remove(file) {
            Ok(()) => {
                let deleted = wire_files::Event::Deleted { channel, id: file };
                self.broadcast(&S2C::Files(deleted), |c| hears_of_file_changes(c, channel));
            }
            Err(e) => self.error(id, &files::storage_error(e)),
        }
    }

    fn set_sharing(&mut self, id: ClientId, sharing: bool) {
        let client = self.clients.get_mut(&id).expect("exists");
        if sharing && client.info.speech != Speech::Allowed {
            return self.error(id, "you can't share your screen here");
        }
        if client.info.sharing == sharing {
            return;
        }
        client.info.sharing = sharing;
        if !sharing {
            client.share_ended();
            for c in self.clients.values_mut() {
                c.watching.remove(&id);
                c.previews.remove(&id);
            }
        }
        self.broadcast(&S2C::ClientSharing { id, sharing }, |c| c.last_sent_locations.contains_key(&id));
    }

    fn watch(&mut self, id: ClientId, sharer: ClientId, on: bool) {
        let sharing_here = self.shares_with(sharer, id);
        let watching = &mut self.clients.get_mut(&id).expect("exists").watching;
        if !on {
            watching.remove(&sharer);
            return;
        }
        if !sharing_here || watching.contains(&sharer) {
            return;
        }
        if watching.len() >= MAX_WATCHED {
            return self.error(id, &format!("you can watch at most {MAX_WATCHED} screens at once"));
        }
        watching.insert(sharer);
        self.ask_for_keyframe(sharer);
    }

    fn preview(&mut self, id: ClientId, sharer: ClientId) {
        if !self.shares_with(sharer, id) {
            return;
        }
        let client = self.clients.get_mut(&id).expect("exists");
        if client.preview_bucket.take() {
            client.previews.insert(sharer, Preview::Asked);
            self.ask_for_keyframe(sharer);
        }
    }

    fn shares_with(&self, sharer: ClientId, viewer: ClientId) -> bool {
        let channel = self.clients[&viewer].info.channel;
        sharer != viewer && self.clients.get(&sharer).is_some_and(|c| c.info.sharing && c.info.channel == channel)
    }

    fn ask_for_keyframe(&mut self, sharer: ClientId) {
        let client = self.clients.get_mut(&sharer).expect("the sharer exists");
        let now = Instant::now();
        if client.keyframe_asked.is_some_and(|at| now.duration_since(at) < voice::KEYFRAME_INTERVAL) {
            return;
        }
        client.keyframe_asked = Some(now);
        self.send(sharer, &S2C::SendKeyframe);
    }

    fn move_member(&mut self, id: ClientId, target: ClientId, channel: ChannelId) {
        let Some(t) = self.clients.get(&target).filter(|_| self.knows(id, target)) else {
            return self.error(id, "that user is no longer online");
        };
        let (from, name, sees) =
            (t.info.channel, t.info.nickname.clone(), t.last_sent_permissions.may_in(channel, Perm::View));
        let Some(to) = self.channels.get(channel) else { return self.error(id, "channel does not exist") };
        let (kind, to) = (to.kind, to.name.clone());
        if kind == ChannelKind::Category {
            return self.error(id, "nobody can be in a category; move them into a channel in it");
        }
        if from == channel {
            return;
        }
        if let Some(msg) = self.refusal(id, target, (Perm::MoveMembers, "move"), Scope::Channel(from)) {
            return self.error(id, &msg);
        }
        let mine = self.standing(id, Scope::Channel(channel)).perms;
        if !mine.has(Perm::MoveMembers) {
            return self.error(id, &format!("you can't move people into {to}"));
        }
        if !sees {
            return self.error(id, &format!("{name} can't see {to}"));
        }
        if !mine.has(Perm::Bypass) && !self.channels.password_ok(channel, None) {
            return self.error(id, &format!("{to} has a password"));
        }
        if !mine.has(Perm::Bypass) && !self.has_room(channel) {
            return self.error(id, &format!("{to} is full"));
        }
        if !self.clients.get_mut(&id).expect("exists").text_bucket.take() {
            return self.error(id, "you are moving people too fast");
        }
        tracing::info!(target, by = id, channel, "client moved");
        if let Err(e) = self.enter_or_create_room(target, channel, None) {
            self.error(id, &format!("no room for {name} there: {}", e.message()));
        }
    }

    fn server_mute(&mut self, id: ClientId, target: ClientId, muted: bool) {
        let Some(t) = self.clients.get(&target).filter(|_| self.knows(id, target)) else {
            return self.error(id, "that user is no longer online");
        };
        let (channel, identity) = (t.info.channel, t.info.identity);
        let verb = if muted { "mute" } else { "unmute" };
        if let Some(msg) = self.refusal(id, target, (Perm::MuteMembers, verb), Scope::Channel(channel)) {
            return self.error(id, &msg);
        }
        let changed = if muted { self.mutes.insert(identity) } else { self.mutes.remove(&identity) };
        if !changed {
            return;
        }
        tracing::info!(target, by = id, muted, "server mute");
        let theirs: Vec<ClientId> =
            self.clients.values().filter(|c| c.info.identity == identity).map(|c| c.info.id).collect();
        for client in theirs {
            self.sync_about(client);
        }
    }

    fn set_override(&mut self, id: ClientId, channel: ChannelId, set: Override) {
        let mine = self.standing(id, Scope::Channel(channel));
        if !mine.perms.has(Perm::ManagePermissions) {
            return self.error(id, "you can't change this channel's permissions");
        }
        let roles = self.roles.roles();
        if set.role != RoleId::EVERYONE && roles.role(set.role).is_none() {
            return self.error(id, "that role does not exist");
        }
        if mine.rank <= roles.height(set.role) {
            return self.error(id, "you can only set permissions for roles below your own");
        }
        let permanent = self.channels.get(channel).is_some_and(|c| !c.temporary);
        match self.channels.set_override(channel, set) {
            Ok(true) => {
                self.channels_changed();
                if permanent {
                    self.save_channels();
                }
            }
            Ok(false) => {}
            Err(e) => self.error(id, &e.message()),
        }
    }

    fn change_roles(&mut self, id: ClientId, change: RoleChange) {
        let mine = self.standing(id, Scope::Server);
        if !mine.perms.has(Perm::ManageRoles) {
            return self.error(id, "you can't manage roles");
        }
        if mine.rank <= highest_rank_touched(self.roles.roles(), &change) {
            return self.error(id, "you can only manage roles, and the roles of people, below your own");
        }
        let mut overrides_forgotten_in = Vec::new();
        let changed = match change {
            RoleChange::Create { name } => self.roles.create(&name).map(drop),
            RoleChange::Rename { id, name } => self.roles.rename(id, &name),
            RoleChange::SetPermissions { id, perms } => self.roles.set_perms(id, perms),
            RoleChange::Move { id, position } => self.roles.move_to(id, position as usize),
            RoleChange::Delete { id } => {
                self.roles.delete(id).map(|()| overrides_forgotten_in = self.channels.forget_role(id))
            }
            RoleChange::Assign { identity, role, held: false } => self.roles.revoke(identity, role).map(drop),
            RoleChange::Assign { identity, role, held: true } => {
                let online = self.clients.values().find(|c| c.info.identity == identity);
                let Some(nickname) = online.map(|c| c.info.nickname.clone()) else {
                    return self.error(id, "they need to be online to get a role");
                };
                self.roles.grant(identity, &nickname, role).map(drop)
            }
        };
        match changed {
            Ok(()) => {
                self.save_roles();
                if self.channels.any_permanent(&overrides_forgotten_in) {
                    self.save_channels();
                }
                let channel_lists_to = if overrides_forgotten_in.is_empty() {
                    ChannelListsTo::WhoseViewChanged
                } else {
                    ChannelListsTo::Everyone
                };
                self.refresh(channel_lists_to, RolesTo::EveryEditor);
            }
            Err(e) => self.error(id, &e.message()),
        }
    }

    fn join_channel(&mut self, id: ClientId, channel: ChannelId, password: Option<&str>) {
        let Some(kind) = self.channels.get(channel).map(|c| c.kind) else {
            return self.error(id, "channel does not exist");
        };
        if kind == ChannelKind::Category {
            return self.error(id, "a category can't be joined; join a channel in it");
        }
        let already_here = self.clients[&id].info.channel == channel;
        if already_here && self.file_access(id, channel, false) {
            return;
        }
        let may = self.standing(id, Scope::Channel(channel)).perms;
        if !may.has(Perm::View) || !may.has(Perm::Join) {
            return self.error(id, "you can't join this channel");
        }
        let knows_password = self.channels.password_ok(channel, password);
        if !may.has(Perm::Bypass) && !knows_password {
            let msg = if password.is_some() { "wrong channel password" } else { "this channel needs a password" };
            return self.error(id, msg);
        }
        let grant = self.channels.password_revision(channel).filter(|_| knows_password);
        if already_here {
            self.clients.get_mut(&id).expect("connected").file_password = grant;
            self.sync_file_access(id, false);
            return;
        }
        if !may.has(Perm::Bypass) && !self.has_room(channel) {
            return self.error(id, "channel is full");
        }
        if kind == ChannelKind::Lobby && !self.clients.get_mut(&id).expect("exists").text_bucket.take() {
            return self.error(id, "you are opening rooms too fast");
        }
        if let Err(e) = self.enter_or_create_room(id, channel, grant) {
            self.error(id, &format!("no room for you there: {}", e.message()));
        }
    }

    fn enter_or_create_room(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        grant: Option<u64>,
    ) -> Result<(), ChannelError> {
        let lobby = self.channels.get(channel).is_some_and(|c| c.kind == ChannelKind::Lobby);
        let channel = if lobby {
            let name = self.channels.room_name(channel, &self.clients[&id].info.nickname);
            let room =
                ChannelSettings { name, topic: String::new(), max_clients: None, password: PasswordChange::Keep };
            let room = self.channels.create(Some(channel), &room, true, ChannelKind::Voice, id)?;
            self.channels_changed();
            room
        } else {
            channel
        };
        self.move_to_with_password(id, channel, grant);
        self.tidy_rooms();
        Ok(())
    }

    fn move_to(&mut self, id: ClientId, channel: ChannelId) {
        self.move_to_with_password(id, channel, None);
    }

    fn move_to_with_password(&mut self, id: ClientId, channel: ChannelId, grant: Option<u64>) {
        self.place(id, channel);
        self.clients.get_mut(&id).expect("connected").file_password = grant;
        self.sync_about(id);
        self.sync_file_access(id, false);
    }

    fn place(&mut self, id: ClientId, channel: ChannelId) {
        self.set_sharing(id, false);
        let client = self.clients.get_mut(&id).expect("exists");
        client.info.channel = channel;
        client.file_password = None;
        client.arrived = Instant::now();
        client.watching.clear();
        client.previews.clear();
    }

    fn sync_about(&mut self, subject: ClientId) {
        let muted = self.mutes.contains(&self.clients[&subject].info.identity);
        let client = self.clients.get_mut(&subject).expect("exists");
        let now = speech(muted, &client.last_sent_permissions, client.info.channel);
        let was = std::mem::replace(&mut client.info.speech, now);
        let info = client.info.clone();
        let (mut moved, mut shown, mut hidden) = (Vec::new(), Vec::new(), Vec::new());
        for c in self.clients.values_mut() {
            let sees = c.info.id == subject || c.last_sent_permissions.sees(info.channel);
            let was = if sees {
                c.last_sent_locations.insert(subject, info.channel)
            } else {
                c.last_sent_locations.remove(&subject)
            };
            match (was, sees) {
                (Some(at), true) if at != info.channel => moved.push(c.info.id),
                (None, true) => shown.push(c.info.id),
                (Some(_), false) => hidden.push(c.info.id),
                _ => {}
            }
        }
        let channel = info.channel;
        let news = [
            (S2C::ClientMoved { id: subject, channel }, &moved),
            (S2C::ClientShown(info), &shown),
            (S2C::ClientHidden { id: subject }, &hidden),
        ];
        for (msg, to) in &news {
            if !to.is_empty() {
                self.broadcast(msg, |c| to.contains(&c.info.id));
            }
        }
        if now != was {
            let msg = S2C::ClientSpeech { id: subject, speech: now };
            self.broadcast(&msg, |c| c.last_sent_locations.contains_key(&subject) && !shown.contains(&c.info.id));
        }
    }

    fn standing(&self, id: ClientId, scope: Scope) -> Standing {
        self.roles.roles().resolve(self.clients[&id].subject(), scope, &self.channels)
    }

    fn may(&self, id: ClientId, perm: Perm, scope: Scope) -> bool {
        self.standing(id, scope).perms.has(perm)
    }

    fn permissions_of(&self, who: Subject) -> Permissions {
        self.roles.roles().permissions(who, &self.channels)
    }

    fn refresh(&mut self, channel_lists_to: ChannelListsTo, roles_to: RolesTo) {
        let ids: Vec<ClientId> = self.clients.keys().copied().collect();
        let (mut regranted, mut lists, mut editors, mut retitled) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for &id in &ids {
            let client = &self.clients[&id];
            let (was, now) = (&client.last_sent_permissions, self.permissions_of(client.subject()));
            let editor = now.edits_permissions();
            if channel_lists_to == ChannelListsTo::Everyone
                || editor != was.edits_permissions()
                || !was.channels.keys().eq(now.channels.keys())
            {
                lists.push(id);
            }
            if editor && (roles_to == RolesTo::EveryEditor || !was.edits_permissions()) {
                editors.push(id);
            }
            if now != *was {
                regranted.push(id);
            }
            let role = self.roles.roles().title(client.info.identity);
            if role != client.info.role {
                retitled.push(id);
            }
            let client = self.clients.get_mut(&id).expect("exists");
            client.last_sent_permissions = now;
            client.info.role = role;
        }
        let default = self.channels.default_id();
        let evicted: Vec<ClientId> = self
            .clients
            .values()
            .filter(|c| !c.last_sent_permissions.may_in(c.info.channel, Perm::View))
            .map(|c| c.info.id)
            .collect();
        for &id in &evicted {
            self.place(id, default);
        }

        for id in regranted {
            self.send(id, &S2C::Permissions(self.clients[&id].last_sent_permissions.clone()));
        }
        self.send_channel_lists(&lists);
        self.sync_about_evicted_first(&evicted, &ids);
        for &id in &ids {
            self.sync_file_access(id, false);
        }
        if !editors.is_empty() {
            self.broadcast(&S2C::Roles(self.roles.roles().clone()), |c| editors.contains(&c.info.id));
        }
        for id in retitled {
            let role = self.clients[&id].info.role.clone();
            self.broadcast(&S2C::ClientRole { id, role }, |c| c.last_sent_locations.contains_key(&id));
        }
        if !evicted.is_empty() {
            self.tidy_rooms();
        }
    }

    fn sync_about_evicted_first(&mut self, evicted: &[ClientId], everyone: &[ClientId]) {
        for &id in evicted.iter().chain(everyone.iter().filter(|id| !evicted.contains(id))) {
            self.sync_about(id);
        }
    }

    fn channel_list(&self, permissions: &Permissions) -> Vec<ChannelInfo> {
        let editor = permissions.edits_permissions();
        let list = permissions.channels.keys().filter_map(|c| self.channels.get(*c));
        list.map(|c| ChannelInfo { overrides: if editor { c.overrides.clone() } else { Vec::new() }, ..c.clone() })
            .collect()
    }

    fn send_channel_lists(&mut self, to: &[ClientId]) {
        let mut frames: HashMap<(Vec<ChannelId>, bool), Frame> = HashMap::new();
        for id in to {
            let permissions = &self.clients[id].last_sent_permissions;
            let key = (permissions.channels.keys().copied().collect(), permissions.edits_permissions());
            let frame =
                frames.entry(key).or_insert_with(|| encode(&S2C::Channels(self.channel_list(permissions)))).clone();
            deliver(&mut self.dead, &self.clients[id], frame);
        }
    }

    fn create_channel(
        &mut self,
        id: ClientId,
        parent: Option<ChannelId>,
        settings: &ChannelSettings,
        temporary: bool,
        kind: ChannelKind,
    ) {
        let (needed, refusal) = if temporary && kind == ChannelKind::Voice {
            (Perm::CreateTemporary, "you can't create channels here")
        } else {
            (Perm::ManageChannels, "you can't create permanent channels here")
        };
        if !self.may(id, needed, Scope::within(parent)) {
            return self.error(id, refusal);
        }
        if !self.clients.get_mut(&id).expect("exists").text_bucket.take() {
            return self.error(id, "you are creating channels too fast");
        }
        match self.channels.create(parent, settings, temporary, kind, id) {
            Ok(channel) => {
                self.channels_changed();
                if !temporary {
                    self.save_channels();
                }
                if kind == ChannelKind::Voice && self.clients[&id].last_sent_permissions.may_in(channel, Perm::View) {
                    self.move_to_with_password(id, channel, self.channels.password_revision(channel));
                }
                self.tidy_rooms();
            }
            Err(e) => self.error(id, &e.message()),
        }
    }

    fn edit_channel(&mut self, id: ClientId, channel: ChannelId, settings: &ChannelSettings) {
        let mine = self.standing(id, Scope::Channel(channel));
        if !mine.rename {
            return self.error(id, "you can't edit this channel");
        }
        let Some(info) = self.channels.get(channel) else { return self.error(id, "channel does not exist") };
        let renames_only = settings.max_clients == info.max_clients && settings.password == PasswordChange::Keep;
        if !mine.perms.has(Perm::ManageChannels) && !renames_only {
            return self.error(id, "you can only change this channel's name and topic");
        }
        let permanent = !info.temporary;
        match self.channels.edit(channel, settings) {
            Ok(()) => {
                self.channels_changed();
                if permanent {
                    self.save_channels();
                }
            }
            Err(e) => self.error(id, &e.message()),
        }
    }

    fn delete_channel(&mut self, id: ClientId, channel: ChannelId) {
        if !self.may(id, Perm::ManageChannels, Scope::Channel(channel)) {
            return self.error(id, "you can't delete this channel");
        }
        let permanent = self.channels.get(channel).is_some_and(|c| !c.temporary);
        let keys = self.channel_file_keys(channel);
        let removed: HashSet<ChannelId> = match self.channels.delete(channel) {
            Ok(removed) => removed.into_iter().collect(),
            Err(e) => return self.error(id, &e.message()),
        };
        let default = self.channels.default_id();
        let evicted: Vec<ClientId> =
            self.clients.values().filter(|c| removed.contains(&c.info.channel)).map(|c| c.info.id).collect();
        for client in evicted {
            self.move_to(client, default);
        }
        self.channels_changed();
        if !permanent || self.save_channels() {
            self.forget_channels(&keys);
        }
        self.tidy_rooms();
    }

    fn claim(&mut self, id: ClientId, token: &str) {
        let client = self.clients.get_mut(&id).expect("exists");
        if !client.text_bucket.take() {
            return self.error(id, "too many attempts, wait a moment");
        }
        let (identity, nickname) = (client.info.identity, client.info.nickname.clone());
        if !self.roles.claim(token, identity, &nickname) {
            return self.error(id, "that claim token is wrong or was already used");
        }
        tracing::info!(id, %nickname, identity = %identity.to_hex(), "server claimed: this is its owner now");
        self.save_roles();
        self.refresh(ChannelListsTo::WhoseViewChanged, RolesTo::EveryEditor);
    }

    fn refusal(&self, id: ClientId, target: ClientId, (perm, verb): (Perm, &str), scope: Scope) -> Option<String> {
        let (mine, theirs) = (self.standing(id, scope), self.standing(target, scope));
        let (actor, target) = (&self.clients[&id].info, &self.clients[&target].info);
        let name = &target.nickname;
        if !mine.perms.has(perm) {
            Some(format!("you can't {verb} {name}"))
        } else if actor.identity == target.identity {
            Some(format!("you can't {verb} yourself"))
        } else if mine.rank <= theirs.rank {
            Some(format!("you can't {verb} {name}: their role isn't below yours"))
        } else {
            None
        }
    }

    fn kick(&mut self, id: ClientId, target: ClientId, from_server: bool, reason: &str) {
        let Some(reason) = self.reason(id, reason) else { return };
        let Some(t) = self.clients.get(&target).filter(|_| self.knows(id, target)) else {
            return self.error(id, "that user is no longer online");
        };
        let scope = if from_server { Scope::Server } else { Scope::Channel(t.info.channel) };
        if let Some(msg) = self.refusal(id, target, (Perm::Kick, "kick"), scope) {
            return self.error(id, &msg);
        }
        if scope == Scope::Channel(self.channels.default_id()) {
            let msg = format!("{} is in the default channel: there is nowhere to kick them to", t.info.nickname);
            return self.error(id, &msg);
        }
        if !self.clients.get_mut(&id).expect("exists").text_bucket.take() {
            return self.error(id, "you are kicking too fast");
        }
        self.eject(target, id, from_server, reason);
    }

    /// Tells everyone, then moves `target` where a joining client would land, or disconnects it.
    fn eject(&mut self, target: ClientId, by: ClientId, from_server: bool, reason: String) {
        tracing::info!(target, by, from_server, reason, "client kicked");
        let notice = S2C::ClientKicked { id: target, by, from_server, reason };
        self.broadcast(&notice, |c| c.last_sent_locations.contains_key(&target));
        if from_server {
            // Its writer sends the notice before it closes the connection.
            self.remove(target, LeaveReason::Kicked);
        } else {
            let t = &self.clients[&target];
            let landing = self.landing_channel(&t.last_sent_permissions, Some(t.info.channel));
            self.move_to(target, landing);
            self.tidy_rooms();
        }
    }

    /// A kick or ban reason, trimmed; `None` (with an error sent) if it's too long.
    fn reason(&mut self, id: ClientId, raw: &str) -> Option<String> {
        let reason: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
        if reason.chars().count() > MAX_REASON_LEN {
            self.error(id, &format!("reasons can have at most {MAX_REASON_LEN} characters"));
            return None;
        }
        Some(reason)
    }

    fn ban(&mut self, id: ClientId, target: ClientId, duration_secs: Option<u64>, reason: &str, include_ip: bool) {
        let Some(reason) = self.reason(id, reason) else { return };
        let Some(t) = self.clients.get(&target).filter(|_| self.knows(id, target)) else {
            return self.error(id, "that user is no longer online");
        };
        if let Some(msg) = self.refusal(id, target, (Perm::Ban, "ban"), Scope::Server) {
            return self.error(id, &msg);
        }
        if duration_secs == Some(0) {
            return self.error(id, "a ban must last at least a second");
        }
        let actor = &self.clients[&id];
        // On a shared connection (a LAN, a household) this would lock the admin out too.
        if include_ip && t.addr.ip().to_canonical() == actor.addr.ip().to_canonical() {
            return self.error(id, &format!("{} connects from your IP address; ban them without it", t.info.nickname));
        }
        let ban = NewBan {
            identity: t.info.identity,
            ip: include_ip.then(|| t.addr.ip()),
            nickname: t.info.nickname.clone(),
            reason: reason.clone(),
            banned_by: actor.info.nickname.clone(),
            duration_secs,
        };
        let ban = self.bans.add(ban, unix_now()).clone();
        tracing::info!(id = ban.id, identity = %ban.identity.to_hex(), ip = ?ban.ip, by = %ban.banned_by, "ban added");
        self.save_bans();

        let length = match duration_secs {
            Some(secs) => format!("for {}", describe_duration(secs)),
            None => "for good".into(),
        };
        let notice = if reason.is_empty() { format!("banned {length}") } else { format!("banned {length} ({reason})") };
        // Everyone the ban would keep out if they connected now: with an IP
        // ban, that includes other identities at the address.
        let connected: Vec<ClientId> = self
            .clients
            .values()
            .filter(|c| bans::covers(&ban, c.info.identity, c.addr.ip()))
            .map(|c| c.info.id)
            .collect();
        for client in connected {
            self.eject(client, id, true, notice.clone());
        }
    }

    fn list_bans(&mut self, id: ClientId) {
        if !self.may(id, Perm::Ban, Scope::Server) {
            return self.error(id, "you can't see the ban list");
        }
        if self.bans.prune(unix_now()) {
            self.save_bans();
        }
        self.send(id, &S2C::Bans(self.bans.list().to_vec()));
    }

    fn unban(&mut self, id: ClientId, ban: BanId) {
        if !self.may(id, Perm::Ban, Scope::Server) {
            return self.error(id, "you can't lift bans");
        }
        match self.bans.remove(ban) {
            Some(lifted) => {
                tracing::info!(id = ban, identity = %lifted.identity.to_hex(), "ban lifted");
                self.save_bans();
            }
            None => self.error(id, "that ban has already ended"),
        }
        self.list_bans(id);
    }

    fn save_roles(&self) {
        if let Some(path) = self.data_dir.as_ref().map(|d| d.join("roles.toml"))
            && let Err(e) = self.roles.save(&path)
        {
            tracing::error!("cannot save roles to {}: {e}", path.display());
        }
    }

    fn save_bans(&self) {
        if let Some(path) = self.data_dir.as_ref().map(|d| d.join("bans.toml"))
            && let Err(e) = self.bans.save(&path)
        {
            tracing::error!("cannot save bans to {}: {e}", path.display());
        }
    }

    fn channels_changed(&mut self) {
        self.refresh(ChannelListsTo::Everyone, RolesTo::NewEditors);
    }

    fn save_channels(&self) -> bool {
        if let Some(path) = self.data_dir.as_ref().map(|d| d.join("channels.toml"))
            && let Err(e) = self.channels.save(&path)
        {
            tracing::error!("cannot save channels to {}: {e}", path.display());
            return false;
        }
        true
    }

    fn tidy_rooms(&mut self) {
        let deleted = self.delete_empty_rooms();
        let handed = self.hand_rooms_to_new_owners();
        if deleted || handed {
            self.channels_changed();
        }
    }

    fn delete_empty_rooms(&mut self) -> bool {
        let occupied: HashSet<ChannelId> = self.clients.values().map(|c| c.info.channel).collect();
        let abandoned = self.channels.abandoned_temporaries(&occupied);
        for &channel in &abandoned {
            let keys = self.channel_file_keys(channel);
            if self.channels.delete(channel).is_ok() {
                self.forget_channels(&keys);
            }
        }
        !abandoned.is_empty()
    }

    /// Removes the files and chat of channels that are gone.
    fn forget_channels(&mut self, keys: &HashSet<String>) {
        self.files.remove_channels(keys);
        if let Err(e) = self.history.drop_channels(keys) {
            tracing::error!("couldn't remove the chat of deleted channels: {e}");
        }
    }

    fn channel_by_key(&self, key: &str) -> Option<ChannelId> {
        self.channels.file_channels().find_map(|(k, id)| (k == key).then_some(id))
    }

    fn channel_file_keys(&self, channel: ChannelId) -> HashSet<String> {
        self.channels
            .subtree(channel)
            .into_iter()
            .filter_map(|id| self.channels.file_key(id).map(str::to_owned))
            .collect()
    }

    fn hand_rooms_to_new_owners(&mut self) -> bool {
        let mut handed = false;
        for room in self.channels.temporaries() {
            let owner = self.channels.get(room).and_then(|c| c.owner);
            let inside = |c: &&Client| c.info.channel == room;
            if owner.is_some_and(|o| self.clients.get(&o).is_some_and(|c| inside(&c))) {
                continue;
            }
            let next = self.clients.values().filter(inside).min_by_key(|c| (c.arrived, c.info.id)).map(|c| c.info.id);
            if next != owner {
                tracing::info!(room, ?owner, ?next, "room handed over");
                self.channels.set_owner(room, next);
                handed = true;
            }
        }
        handed
    }

    fn poke(&mut self, id: ClientId, target: ClientId, message: String) {
        let message = message.trim();
        if message.chars().count() > MAX_POKE_LEN {
            return self.error(id, "poke message is too long");
        }
        if let Some(why) = self.unreachable(id, target) {
            return self.error(id, &why);
        }
        if !self.clients.get_mut(&id).expect("exists").text_bucket.take() {
            return self.error(id, "you are poking too fast");
        }
        self.send(target, &S2C::Poked { from: id, message: message.to_owned() });
    }

    fn text(&mut self, id: ClientId, target: TextTarget, text: String) {
        if text.trim().is_empty() {
            return;
        }
        if text.chars().count() > MAX_TEXT_LEN {
            return self.error(id, "message is too long");
        }
        let channel = self.clients[&id].info.channel;
        let scope = if target == TextTarget::Channel { Scope::Channel(channel) } else { Scope::Server };
        if !self.may(id, Perm::SendMessages, scope) {
            return self.error(id, "you can't send messages here");
        }
        if !self.clients.get_mut(&id).expect("exists").text_bucket.take() {
            return self.error(id, "you are sending messages too fast");
        }
        let everyone_who = |get: &dyn Fn(&Client) -> bool| {
            self.clients.values().filter(|c| get(c)).map(|c| c.info.id).collect::<Vec<_>>()
        };
        let key = self.channels.file_key(channel).map(str::to_owned);
        let (kept, from_channel, recipients) = match (target, key) {
            (TextTarget::Server, key) => {
                (Kept::Server, key, everyone_who(&|c| c.last_sent_locations.contains_key(&id)))
            }
            (TextTarget::Channel, Some(key)) => {
                (Kept::Channel(key), None, everyone_who(&|c| c.info.channel == channel))
            }
            (TextTarget::Channel, None) => return,
            (TextTarget::Client(_), _) => return self.error(id, "private messages must be sealed"),
        };
        let author = &self.clients[&id].info;
        let content = Content::Text(text.clone());
        let message = match self.history.add(&kept, from_channel.as_deref(), author.identity, &author.nickname, content)
        {
            Ok(message) => message,
            Err(e) => {
                tracing::error!("couldn't keep a message: {e}");
                return self.error(id, "the server couldn't keep your message; try again");
            }
        };
        let said = encode(&S2C::Said { from: id, target, channel, message });
        for client in recipients {
            deliver(&mut self.dead, &self.clients[&client], said.clone());
        }
    }

    fn sealed(&mut self, id: ClientId, to: ClientId, sealed: Vec<u8>) {
        if sealed.len() > MAX_SEALED_LEN {
            return self.error(id, "message is too long");
        }
        if !self.may(id, Perm::SendMessages, Scope::Server) {
            return self.error(id, "you can't send messages here");
        }
        if !self.clients.get_mut(&id).expect("exists").text_bucket.take() {
            return self.error(id, "you are sending messages too fast");
        }
        if let Some(why) = self.unreachable(id, to) {
            return self.error(id, &why);
        }
        let (author, peer) = (&self.clients[&id].info, self.clients[&to].info.identity);
        let (channel, kept) = (author.channel, Kept::private(author.identity, peer));
        let message = match self.history.add(&kept, None, author.identity, &author.nickname, Content::Sealed(sealed)) {
            Ok(message) => message,
            Err(e) => {
                tracing::error!("couldn't keep a private message: {e}");
                return self.error(id, "the server couldn't keep your message; try again");
            }
        };
        let frame = encode(&S2C::Said { from: id, target: TextTarget::Client(to), channel, message });
        for client in [to, id] {
            deliver(&mut self.dead, &self.clients[&client], frame.clone());
        }
    }

    /// A kept message, if `id` may read it.
    fn readable(&mut self, id: ClientId, message: MessageId) -> Option<Stored> {
        match self.history.get(message) {
            Ok(Some(stored)) if self.reads(&self.clients[&id], &stored) => return Some(stored),
            Ok(_) => self.error(id, MESSAGE_GONE),
            Err(e) => {
                tracing::error!("couldn't read message {message}: {e}");
                self.error(id, NOT_KEPT);
            }
        }
        None
    }

    fn reads(&self, client: &Client, stored: &Stored) -> bool {
        match &stored.kept {
            Kept::Server => {
                let from = stored.from_channel.as_deref().and_then(|key| self.channel_by_key(key));
                from.is_none_or(|channel| client.last_sent_permissions.may_in(channel, Perm::View))
            }
            Kept::Channel(key) => self.channel_by_key(key) == Some(client.info.channel),
            Kept::Private(a, b) => [a, b].contains(&&client.info.identity),
        }
    }

    /// Who hears of changes to a kept message: everyone who can read it now.
    fn readers(&self, stored: &Stored) -> Vec<ClientId> {
        self.clients.values().filter(|c| self.reads(c, stored)).map(|c| c.info.id).collect()
    }

    fn edit_text(&mut self, id: ClientId, message: MessageId, content: Content) {
        let Some(stored) = self.readable(id, message) else { return };
        let private = matches!(stored.kept, Kept::Private(..));
        match &content {
            Content::Sealed(sealed) if private && sealed.len() > MAX_SEALED_LEN => {
                return self.error(id, "message is too long");
            }
            Content::Sealed(_) if private => {}
            Content::Text(text) if !private && text.trim().is_empty() => {
                return self.error(id, "a message can't be empty: delete it instead");
            }
            Content::Text(text) if !private && text.chars().count() > MAX_TEXT_LEN => {
                return self.error(id, "message is too long");
            }
            Content::Text(_) if !private => {}
            _ => return self.error(id, "private messages are sealed, and only they are"),
        }
        if let Some(why) = self.post_refusal(id, &stored, Change::Edit) {
            return self.error(id, &why);
        }
        if !self.takes_text(id) {
            return;
        }
        let me = &self.clients[&id].info;
        let by = (me.identity != stored.author).then(|| me.nickname.clone());
        let edited = by.clone().map_or(Edited::ByAuthor, Edited::By);
        if let Err(e) = self.history.edit(message, &content, &edited) {
            tracing::error!("couldn't edit message {message}: {e}");
            return self.error(id, NOT_KEPT);
        }
        let readers = self.readers(&stored);
        self.broadcast(&S2C::TextEdited { id: message, content, by }, |c| readers.contains(&c.info.id));
    }

    fn delete_text(&mut self, id: ClientId, message: MessageId) {
        let Some(stored) = self.readable(id, message) else { return };
        if let Some(why) = self.post_refusal(id, &stored, Change::Delete) {
            return self.error(id, &why);
        }
        if !self.takes_text(id) {
            return;
        }
        if let Err(e) = self.history.delete(message) {
            tracing::error!("couldn't delete message {message}: {e}");
            return self.error(id, NOT_KEPT);
        }
        let readers = self.readers(&stored);
        self.broadcast(&S2C::TextDeleted { id: message }, |c| readers.contains(&c.info.id));
    }

    fn history(&mut self, id: ClientId, chat: Chat, before: Option<MessageId>) {
        let client = self.clients.get_mut(&id).expect("exists");
        if !client.history_bucket.take() {
            return self.error(id, "you are loading chat history too fast");
        }
        let kept = match chat {
            Chat::Server => Kept::Server,
            Chat::Channel(channel) if channel == client.info.channel => {
                let Some(key) = self.channels.file_key(channel) else { return };
                Kept::Channel(key.to_owned())
            }
            Chat::Channel(_) => return self.error(id, "you can only read the chat of the channel you are in"),
            Chat::Private(peer) => Kept::private(client.info.identity, peer),
        };
        let client = &self.clients[&id];
        let page = self.history.page(&kept, before, |from| {
            let channel = from.and_then(|key| self.channel_by_key(key));
            channel.is_none_or(|channel| client.last_sent_permissions.may_in(channel, Perm::View))
        });
        match page {
            Ok((messages, more)) => self.send(id, &S2C::History { chat, before, messages, more }),
            Err(e) => {
                tracing::error!("couldn't read chat history: {e}");
                self.error(id, "the server couldn't read the chat history");
            }
        }
    }

    /// Why `id` may not change this kept message, if they may not.
    fn post_refusal(&self, id: ClientId, stored: &Stored, change: Change) -> Option<String> {
        let scope = match &stored.kept {
            Kept::Server => Some(Scope::Server),
            Kept::Channel(key) => match self.channel_by_key(key) {
                Some(channel) => Some(Scope::Channel(channel)),
                None => return Some(MESSAGE_GONE.to_owned()),
            },
            Kept::Private(..) => None,
        };
        self.change_refusal(id, Subject { client: NO_CONNECTION, identity: stored.author }, scope, change)
    }

    /// Why `id` may not change what `author` posted in `scope`, or privately
    /// with `None`, if they may not.
    fn change_refusal(&self, id: ClientId, author: Subject, scope: Option<Scope>, change: Change) -> Option<String> {
        let verb = match change {
            Change::Edit => "edit",
            Change::Delete => "delete",
        };
        if self.clients[&id].info.identity == author.identity {
            let sends = self.may(id, Perm::SendMessages, scope.unwrap_or(Scope::Server));
            return (change == Change::Edit && !sends).then(|| "you can't send messages here".to_owned());
        }
        let Some(scope) = scope else { return Some(format!("you can only {verb} your own private messages")) };
        let mine = self.standing(id, scope);
        if !mine.perms.has(Perm::ManageMessages) {
            Some(format!("you can only {verb} your own messages here"))
        } else if mine.rank <= self.roles.roles().resolve(author, scope, &self.channels).rank {
            Some(format!("you can't {verb} that: its author's role isn't below yours"))
        } else {
            None
        }
    }

    /// Whether `id` may change a message or file now; tells them to slow down if not.
    fn takes_text(&mut self, id: ClientId) -> bool {
        let took = self.clients.get_mut(&id).expect("exists").text_bucket.take();
        if !took {
            self.error(id, "you are changing messages too fast");
        }
        took
    }

    fn knows(&self, id: ClientId, other: ClientId) -> bool {
        self.clients.get(&id).is_some_and(|c| c.last_sent_locations.contains_key(&other))
    }

    fn unreachable(&self, id: ClientId, target: ClientId) -> Option<String> {
        if target == id || !self.knows(id, target) {
            Some("that user is no longer online".into())
        } else if !self.knows(target, id) {
            Some(format!("{} can't see you", self.clients[&target].info.nickname))
        } else {
            None
        }
    }

    fn remove(&mut self, id: ClientId, reason: LeaveReason) {
        if let Some(mut client) = self.clients.remove(&id) {
            client.share_ended();
            tracing::info!(addr = %client.addr, id, nickname = %client.info.nickname, ?reason, "client left");
            // Dropping `client.outbox` ends its writer task, which closes the socket.
            self.broadcast(&S2C::ClientLeft { id, reason }, |c| c.last_sent_locations.contains_key(&id));
            for c in self.clients.values_mut() {
                c.last_sent_locations.remove(&id);
                c.watching.remove(&id);
                c.previews.remove(&id);
            }
            self.tidy_rooms();
        }
    }

    fn reap(&mut self) {
        while let Some(id) = self.dead.pop() {
            self.remove(id, LeaveReason::TimedOut);
        }
    }

    fn error(&mut self, id: ClientId, message: &str) {
        self.send(id, &S2C::Error { message: message.into() });
    }

    fn send(&mut self, id: ClientId, msg: &S2C) {
        self.broadcast(msg, |c| c.info.id == id);
    }

    fn broadcast(&mut self, msg: &S2C, filter: impl Fn(&Client) -> bool) {
        let frame = encode(msg);
        for client in self.clients.values().filter(|c| filter(c)) {
            deliver(&mut self.dead, client, frame.clone());
        }
    }
}

fn speech(server_muted: bool, permissions: &Permissions, channel: ChannelId) -> Speech {
    if server_muted {
        Speech::ServerMuted
    } else if permissions.may_in(channel, Perm::Speak) {
        Speech::Allowed
    } else {
        Speech::NotHere
    }
}

fn forward<'a>(udp: &UdpSocket, buf: &mut Vec<u8>, msg: ToClient<'_>, to: impl Iterator<Item = &'a mut Client>) {
    for client in to {
        let Some(addr) = client.voice_addr else { continue };
        // Sealed per listener, with their key.
        client.voice.seal(msg, buf);
        // Non-blocking: a full socket buffer drops the datagram, like any lost packet.
        let _ = udp.try_send_to(buf, addr);
    }
}

fn deliver(dead: &mut Vec<ClientId>, client: &Client, frame: Frame) {
    if client.outbox.try_send(frame).is_err() && !dead.contains(&client.info.id) {
        dead.push(client.info.id);
    }
}

fn hears_of_file_changes(client: &Client, channel: ChannelId) -> bool {
    client.file_session.as_ref().is_some_and(|s| s.access.0.binary_search(&channel).is_ok())
}

fn channels_named(msg: &C2S) -> impl Iterator<Item = ChannelId> {
    let named = match msg {
        C2S::JoinChannel { channel, .. }
        | C2S::EditChannel { id: channel, .. }
        | C2S::DeleteChannel { id: channel }
        | C2S::SetDefaultChannel { id: channel }
        | C2S::SetModerator { channel, .. }
        | C2S::SetOverride { channel, .. }
        | C2S::MoveMember { channel, .. } => [Some(*channel), None],
        C2S::CreateChannel { parent, .. } => [*parent, None],
        C2S::MoveChannel { id: channel, parent, .. } => [Some(*channel), *parent],
        _ => [None, None],
    };
    named.into_iter().flatten()
}

fn highest_rank_touched(roles: &Roles, change: &RoleChange) -> Rank {
    match change {
        RoleChange::Create { .. } => Rank::EVERYONE,
        RoleChange::Rename { id, .. } | RoleChange::SetPermissions { id, .. } | RoleChange::Delete { id } => {
            roles.height(*id)
        }
        RoleChange::Move { id, position } => roles.height(*id).max(roles.height_at(*position as usize)),
        RoleChange::Assign { identity, role, .. } => roles.height(*role).max(roles.rank(*identity)),
    }
}

fn encode(msg: &S2C) -> Frame {
    encode_frame(msg).into()
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn unix_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// What a banned client is told when it tries to join.
fn banned_message(ban: &BanInfo, now: u64) -> String {
    let mut msg = "You are banned from this server".to_owned();
    if !ban.reason.is_empty() {
        let _ = write!(msg, " ({})", ban.reason);
    }
    msg.push('.');
    if let Some(end) = ban.expires_unix {
        let _ = write!(msg, " The ban ends in {}.", describe_duration(end.saturating_sub(now)));
    }
    msg
}
