//! Networking runs on its own thread with a small single-threaded tokio
//! runtime, so the UI thread never blocks on I/O. The UI talks to it through
//! channels and wakes it only when something arrives.
//!
//! Each session has a TLS control connection and, once welcomed, a UDP voice
//! link to the same server address.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::net::SocketAddr;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use t7_proto::identity::IdentityKey;
use t7_proto::tls::{self, ConnectError, Fingerprint};
use t7_proto::voice::{self, ToClient, ToServer};
use t7_proto::{
    C2S, ClientId, DEFAULT_PORT, FrameError, PING_INTERVAL_SECS, PROTOCOL_VERSION, S2C, read_frame, write_frame,
};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;

use crate::Wake;
use crate::audio::{Playback, VoiceSink};
use crate::file_transfer;
use crate::screen::AccessUnit;
use crate::screen::packet::{Assembled, Assembler, Pacer, Pushed, VideoPart};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
/// Also keeps NAT mappings alive, so it must stay well under typical UDP timeouts.
const VOICE_PING_INTERVAL: Duration = Duration::from_secs(1);

enum Command {
    Connect(Attempt),
    Send(C2S),
    Voice { seq: u32, payload: Vec<u8> },
    Video { au: AccessUnit, encoded_at: Instant },
    File(file_transfer::Task),
    Disconnect,
}

/// What a session connects to and with.
struct Attempt {
    address: String,
    nickname: String,
    password: Option<String>,
    /// The certificate fingerprint seen here before, if any.
    pinned: Option<Fingerprint>,
    key: IdentityKey,
}

/// What a session sends.
enum Out {
    Control(C2S),
    Voice { seq: u32, payload: Vec<u8> },
    Video { au: AccessUnit, encoded_at: Instant },
    File(file_transfer::Task),
}

/// Each connection attempt gets a fresh session id; the UI ignores events
/// from stale sessions.
pub type SessionId = u64;

pub enum NetEvent {
    Message(SessionId, S2C),
    Ping(SessionId, Duration),
    /// Round trip of a voice datagram: proof that UDP gets through.
    VoicePing(SessionId, Duration),
    /// TLS is up, and this is the server's certificate.
    Secured(SessionId, Fingerprint),
    NeedKeyframe(SessionId),
    Closed(SessionId, Ended),
    File(SessionId, u64, file_transfer::Update),
}

/// Why a session ended.
pub enum Ended {
    /// The user disconnected on purpose.
    ByUser,
    Failed(String),
    /// The server only accepts clients from `min_protocol` on.
    Outdated {
        min_protocol: u16,
    },
    /// The server's certificate is not the one pinned for its address.
    CertChanged {
        pinned: Fingerprint,
        presented: Fingerprint,
    },
}

pub type VideoSink = Arc<dyn Fn(AccessUnit) + Send + Sync>;

/// Takes each decodable frame of one screen watched, in order, on the
/// network thread: keep it quick. Returning false says it could not take the
/// frame: the screen then waits for its next keyframe, which the net layer
/// asks for, as it does after a lost frame.
pub type ScreenSink = Box<dyn FnMut(AccessUnit) -> bool + Send>;

pub type PreviewSink = Box<dyn FnOnce(AccessUnit) + Send>;

pub struct Net {
    tx: mpsc::UnboundedSender<Command>,
    pub rx: std_mpsc::Receiver<NetEvent>,
    session: SessionId,
    viewer: Arc<Mutex<Viewer>>,
    sent: Arc<Mutex<VideoSent>>,
    /// What the app sent, for tests to read.
    #[cfg(test)]
    pub said: Mutex<Vec<C2S>>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct VideoSent {
    pub parts: u32,
    pub socket_refused: u32,
    pub too_large: u32,
    pub stale: u32,
    pub skipped: u32,
}

impl Net {
    pub fn spawn(repaint: Wake, playback: Arc<Playback>) -> Self {
        let (tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, rx) = std_mpsc::channel();
        let viewer = Arc::new(Mutex::new(Viewer::default()));
        let net_viewer = viewer.clone();
        let sent = Arc::new(Mutex::new(VideoSent::default()));
        let net_sent = sent.clone();
        std::thread::Builder::new()
            .name("t7-net".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to start network runtime");
                rt.block_on(command_loop(cmd_rx, Events { tx: ev_tx, repaint }, playback, net_viewer, net_sent));
            })
            .expect("failed to spawn network thread");
        Self {
            tx,
            rx,
            session: 0,
            viewer,
            sent,
            #[cfg(test)]
            said: Mutex::default(),
        }
    }

    /// Starts a new connection and returns its session id. `pinned` is the
    /// certificate fingerprint to insist on; with `None` the server's is trusted.
    pub fn connect(
        &mut self,
        address: String,
        nickname: String,
        password: Option<String>,
        pinned: Option<Fingerprint>,
        key: IdentityKey,
    ) -> SessionId {
        self.session += 1;
        let _ = self.tx.send(Command::Connect(Attempt { address, nickname, password, pinned, key }));
        self.session
    }

    pub fn send(&self, msg: C2S) {
        #[cfg(test)]
        self.said.lock().unwrap().push(msg.clone());
        let _ = self.tx.send(Command::Send(msg));
    }

    pub fn transfer(&self, task: file_transfer::Task) {
        let _ = self.tx.send(Command::File(task));
    }

    pub fn disconnect(&self) {
        let _ = self.tx.send(Command::Disconnect);
    }

    /// Where the capture thread sends encoded frames.
    pub fn voice_sink(&self) -> VoiceSink {
        let tx = self.tx.clone();
        Arc::new(move |seq, payload: &[u8]| {
            let _ = tx.send(Command::Voice { seq, payload: payload.to_vec() });
        })
    }

    pub fn video_sink(&self) -> VideoSink {
        let tx = self.tx.clone();
        Arc::new(move |au| {
            let _ = tx.send(Command::Video { au, encoded_at: Instant::now() });
        })
    }

    pub fn take_video_sent(&self) -> VideoSent {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }

    pub fn watch(&self, sharer: ClientId, sink: ScreenSink) {
        self.viewer.lock().unwrap().watched.insert(sharer, Watched::new(sink, Instant::now()));
        self.send(C2S::Watch { sharer, on: true });
    }

    pub fn unwatch(&self, sharer: ClientId) {
        self.viewer.lock().unwrap().watched.remove(&sharer);
        self.send(C2S::Watch { sharer, on: false });
    }

    pub fn preview(&self, sharer: ClientId, sink: PreviewSink) {
        self.viewer.lock().unwrap().previews.insert(sharer, Asked { sink, assembler: Assembler::default() });
        self.send(C2S::Preview { sharer });
    }
}

#[derive(Default)]
struct Viewer {
    watched: BTreeMap<ClientId, Watched>,
    previews: BTreeMap<ClientId, Asked>,
}

struct Asked {
    sink: PreviewSink,
    assembler: Assembler,
}

struct Watched {
    sink: ScreenSink,
    assembler: Assembler,
    next_ask: Instant,
    seen: Seen,
}

#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    shown: u32,
    undecodable: u32,
    keyframes_asked: u32,
}

impl Watched {
    fn new(sink: ScreenSink, watch_sent: Instant) -> Watched {
        let next_ask = watch_sent + voice::KEYFRAME_INTERVAL;
        Watched { sink, assembler: Assembler::default(), next_ask, seen: Seen::default() }
    }

    fn due(&self) -> Option<Instant> {
        if self.assembler.waiting_for_keyframe() { Some(self.next_ask) } else { self.assembler.deadline() }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        let Seen { shown, undecodable, keyframes_asked } = self.seen;
        let abandoned = self.assembler.abandoned();
        tracing::info!(shown, undecodable, abandoned, keyframes_asked, "stopped watching a screen");
    }
}

impl Viewer {
    fn push(&mut self, from: ClientId, part: VideoPart<'_>, now: Instant) {
        if let Some(w) = self.watched.get_mut(&from) {
            match w.assembler.push(part, now) {
                Some(Assembled::Frame(au)) => {
                    if (w.sink)(au) {
                        w.seen.shown += 1;
                    } else {
                        w.seen.undecodable += 1;
                        w.assembler.wait_for_keyframe();
                    }
                }
                Some(Assembled::NeedKeyframe) => w.seen.undecodable += 1,
                None => {}
            }
        }
        if let Entry::Occupied(mut asked) = self.previews.entry(from)
            && let Some(Assembled::Frame(au)) = asked.get_mut().assembler.push(part, now)
        {
            (asked.remove().sink)(au);
        }
    }

    fn due(&self) -> Option<Instant> {
        self.watched.values().filter_map(Watched::due).min()
    }

    fn give_up_on_overdue_frames(&mut self, now: Instant) {
        for w in self.watched.values_mut() {
            w.assembler.give_up_if_overdue(now);
        }
    }

    fn ask(&mut self, now: Instant) -> Vec<ClientId> {
        let mut ask = Vec::new();
        for (&sharer, w) in &mut self.watched {
            if w.assembler.waiting_for_keyframe() && w.next_ask <= now {
                w.next_ask = now + voice::KEYFRAME_INTERVAL;
                w.seen.keyframes_asked += 1;
                ask.push(sharer);
            }
        }
        ask
    }

    fn share_ended(&mut self, sharer: ClientId) {
        self.watched.remove(&sharer);
        self.previews.remove(&sharer);
    }
}

#[derive(Clone)]
struct Events {
    tx: std_mpsc::Sender<NetEvent>,
    repaint: Wake,
}

impl Events {
    fn emit(&self, ev: NetEvent) {
        if self.tx.send(ev).is_ok() {
            (self.repaint)();
        }
    }
}

async fn command_loop(
    mut cmds: mpsc::UnboundedReceiver<Command>,
    events: Events,
    playback: Arc<Playback>,
    viewer: Arc<Mutex<Viewer>>,
    sent: Arc<Mutex<VideoSent>>,
) {
    let mut session: SessionId = 0;
    let mut current: Option<(mpsc::UnboundedSender<Out>, tokio::task::JoinHandle<()>)> = None;

    while let Some(cmd) = cmds.recv().await {
        let out = match cmd {
            Command::Connect(attempt) => {
                if let Some((tx, task)) = current.take() {
                    let _ = tx.send(Out::Control(C2S::Goodbye));
                    // Give the goodbye a moment to flush, then stop the old session.
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        task.abort();
                    });
                }
                session += 1;
                let (tx, rx) = mpsc::unbounded_channel();
                let run =
                    run_session(session, attempt, rx, events.clone(), playback.clone(), viewer.clone(), sent.clone());
                current = Some((tx, tokio::spawn(run)));
                continue;
            }
            Command::Send(msg) => Out::Control(msg),
            Command::Voice { seq, payload } => Out::Voice { seq, payload },
            Command::Video { au, encoded_at } => Out::Video { au, encoded_at },
            Command::File(task) => Out::File(task),
            Command::Disconnect => {
                if let Some((tx, _)) = current.take() {
                    let _ = tx.send(Out::Control(C2S::Goodbye));
                }
                continue;
            }
        };
        if let Some((tx, _)) = &current {
            let _ = tx.send(out);
        }
    }
}

async fn run_session(
    id: SessionId,
    attempt: Attempt,
    outgoing: mpsc::UnboundedReceiver<Out>,
    events: Events,
    playback: Arc<Playback>,
    viewer: Arc<Mutex<Viewer>>,
    sent: Arc<Mutex<VideoSent>>,
) {
    let ended = session(id, attempt, outgoing, &events, &playback, &viewer, &sent).await;
    playback.clear();
    *viewer.lock().unwrap() = Viewer::default();
    events.emit(NetEvent::Closed(id, ended));
}

/// The key under which a server's certificate is pinned: one per host and port.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServerKey(String);

impl ServerKey {
    pub fn of(address: &str) -> ServerKey {
        ServerKey(with_default_port(address).to_ascii_lowercase())
    }
}

/// Adds the default port when the user typed just a host name.
pub fn with_default_port(address: &str) -> String {
    let a = address.trim();
    let has_port = match a.rsplit_once(':') {
        // IPv6 literals contain colons; require brackets for a port there.
        Some((host, port)) => port.parse::<u16>().is_ok() && (!host.contains(':') || host.ends_with(']')),
        None => false,
    };
    if has_port {
        a.to_owned()
    } else if a.contains(':') && !a.starts_with('[') {
        format!("[{a}]:{DEFAULT_PORT}")
    } else {
        format!("{a}:{DEFAULT_PORT}")
    }
}

/// The UDP side of a session, available once the server has welcomed us.
struct VoiceLink {
    sock: Arc<UdpSocket>,
    crypto: voice::ClientSide,
    buf: Vec<u8>,
}

impl VoiceLink {
    async fn open(server: SocketAddr, id: ClientId, key: &voice::VoiceKey) -> std::io::Result<Self> {
        let local: SocketAddr = if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().expect("valid");
        let sock = UdpSocket::bind(local).await?;
        sock.connect(server).await?;
        let crypto = voice::ClientSide::new(id, key);
        Ok(Self { sock: Arc::new(sock), crypto, buf: Vec::with_capacity(voice::MAX_DATAGRAM) })
    }

    async fn send(&mut self, msg: ToServer<'_>) {
        self.crypto.seal(msg, &mut self.buf);
        // Voice is best effort: a failed send is just a lost frame.
        let _ = self.sock.send(&self.buf).await;
    }

    fn try_send(&mut self, msg: ToServer<'_>) -> std::io::Result<()> {
        self.crypto.seal(msg, &mut self.buf);
        self.sock.try_send(&self.buf).map(drop)
    }
}

/// Runs one connection to completion and says why it ended.
async fn session(
    id: SessionId,
    attempt: Attempt,
    mut outgoing: mpsc::UnboundedReceiver<Out>,
    events: &Events,
    playback: &Playback,
    viewer: &Mutex<Viewer>,
    sent: &Mutex<VideoSent>,
) -> Ended {
    let target = with_default_port(&attempt.address);
    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&target)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Ended::Failed(format!("Could not connect to {target}: {e}")),
        Err(_) => return Ended::Failed(format!("Connection to {target} timed out")),
    };
    let _ = stream.set_nodelay(true);
    let server = stream.peer_addr().ok();
    let (stream, fingerprint) = match tokio::time::timeout(CONNECT_TIMEOUT, tls::connect(stream, attempt.pinned)).await
    {
        Ok(Ok(secured)) => secured,
        Ok(Err(ConnectError::CertChanged { pinned, presented })) => return Ended::CertChanged { pinned, presented },
        Ok(Err(e)) => {
            return Ended::Failed(format!("Could not connect securely to {target} ({e}). Is it an older T7 server?"));
        }
        // A server from before TLS waits for the rest of a frame instead of answering.
        Err(_) => {
            return Ended::Failed(format!("{target} did not answer the secure handshake. Is it an older T7 server?"));
        }
    };
    events.emit(NetEvent::Secured(id, fingerprint));
    let identity = attempt.key.prove(&tls::exporter(stream.get_ref().1));
    let (read, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);

    let hello =
        C2S::Hello { protocol: PROTOCOL_VERSION, nickname: attempt.nickname, password: attempt.password, identity };
    if let Err(e) = write_frame(&mut writer, &hello).await {
        return Ended::Failed(format!("Connection lost: {e}"));
    }

    // Reading happens in its own task: `read_frame` must not be cancelled mid-frame.
    let (in_tx, mut incoming) = mpsc::unbounded_channel::<Result<S2C, FrameError>>();
    let read_task = tokio::spawn(async move {
        let mut scratch = Vec::with_capacity(1024);
        loop {
            let res = read_frame::<_, S2C>(&mut reader, &mut scratch).await;
            let stop = res.is_err();
            if in_tx.send(res).is_err() || stop {
                break;
            }
        }
    });
    let _guard = AbortOnDrop(read_task);

    let epoch = Instant::now();
    let mut ping = tokio::time::interval(Duration::from_secs(PING_INTERVAL_SECS));
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut voice_ping = tokio::time::interval(VOICE_PING_INTERVAL);
    voice_ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut voice: Option<VoiceLink> = None;
    let mut pacer = Pacer::default();
    let mut transfers = tokio::task::JoinSet::new();
    let mut client = None;
    let mut file_key = None;

    loop {
        let sock = voice.as_ref().map(|v| v.sock.clone());
        let udp_recv = async move {
            match sock {
                Some(sock) => {
                    let mut buf = [0u8; 1500];
                    let n = sock.recv(&mut buf).await;
                    (n, buf)
                }
                None => std::future::pending().await,
            }
        };
        let video_due = until(pacer.next_at());
        let viewer_due = until(viewer.lock().unwrap().due());
        tokio::select! {
            msg = incoming.recv() => match msg {
                Some(Ok(S2C::Pong { nonce })) => {
                    let sent = Duration::from_micros(nonce);
                    events.emit(NetEvent::Ping(id, epoch.elapsed().saturating_sub(sent)));
                }
                Some(Ok(S2C::Rejected { reason })) => return Ended::Failed(reason),
                Some(Ok(S2C::UpdateRequired { min_protocol })) => return Ended::Outdated { min_protocol },
                Some(Ok(msg)) => {
                    if let (S2C::Welcome { your_id, voice_key, .. }, Some(server)) = (&msg, server) {
                        client = Some(*your_id);
                        match VoiceLink::open(server, *your_id, voice_key).await {
                            Ok(link) => voice = Some(link),
                            Err(e) => tracing::warn!("voice socket: {e}"),
                        }
                        voice_ping.reset_immediately();
                    }
                    if let S2C::Files(t7_proto::files::Event::Ready { key, .. }) = &msg {
                        file_key = Some(*key);
                    }
                    if let S2C::ClientSharing { id: sharer, sharing: false } | S2C::ClientLeft { id: sharer, .. } = &msg {
                        viewer.lock().unwrap().share_ended(*sharer);
                    }
                    events.emit(NetEvent::Message(id, msg));
                }
                Some(Err(FrameError::Io(_))) | None => return Ended::Failed("Connection to the server was lost".into()),
                Some(Err(e)) => return Ended::Failed(format!("Protocol error: {e}")),
            },
            _ = transfers.join_next(), if !transfers.is_empty() => {}
            (res, mut buf) = udp_recv => {
                // Errors here are usually ICMP "unreachable" bounces on Windows; keep listening.
                if let (Ok(n), Some(v)) = (res, &mut voice) {
                    match v.crypto.open(&mut buf[..n]) {
                        Some(ToClient::Audio { from, seq, payload }) => playback.push(from, seq, payload),
                        Some(ToClient::Video { from, frame, part, parts, key, payload }) => {
                            viewer.lock().unwrap().push(from, VideoPart { frame, part, parts, key, payload }, Instant::now());
                        }
                        Some(ToClient::Pong { nonce }) => {
                            let sent = Duration::from_micros(nonce);
                            events.emit(NetEvent::VoicePing(id, epoch.elapsed().saturating_sub(sent)));
                        }
                        None => {}
                    }
                }
            }
            () = viewer_due => {
                let due = {
                    let now = Instant::now();
                    let mut viewer = viewer.lock().unwrap();
                    viewer.give_up_on_overdue_frames(now);
                    viewer.ask(now)
                };
                for from in due {
                    if let Err(e) = write_frame(&mut writer, &C2S::NeedKeyframe { from }).await {
                        return Ended::Failed(format!("Connection lost: {e}"));
                    }
                }
            }
            () = video_due => {
                if let Some(v) = &mut voice {
                    let (mut count, mut refused) = (0, 0);
                    pacer.send_due(Instant::now(), |p| {
                        let VideoPart { frame, part, parts, key, payload } = p;
                        count += 1;
                        refused += u32::from(v.try_send(ToServer::Video { frame, part, parts, key, payload }).is_err());
                    });
                    let mut sent = sent.lock().unwrap();
                    sent.parts += count;
                    sent.socket_refused += refused;
                }
            }
            out = outgoing.recv() => match out {
                Some(Out::File(task)) => {
                    let connection = server.zip(client).zip(file_key).map(|((address, client), key)| {
                        file_transfer::Connection { address, fingerprint, client, key, identity: attempt.key.clone() }
                    });
                    let events = events.clone();
                    let transfer_id = task.id;
                    transfers.spawn(file_transfer::run(connection, task, move |update| {
                        events.emit(NetEvent::File(id, transfer_id, update));
                    }));
                }
                Some(Out::Voice { seq, payload }) => {
                    if let Some(v) = &mut voice {
                        v.send(ToServer::Audio { seq, payload: &payload }).await;
                    }
                }
                Some(Out::Video { au, encoded_at }) => {
                    if voice.is_some() {
                        let pushed = pacer.push(au, encoded_at, Instant::now());
                        let mut sent = sent.lock().unwrap();
                        match pushed {
                            Pushed::Queued => {}
                            Pushed::TooLarge => sent.too_large += 1,
                            Pushed::Stale => sent.stale += 1,
                            Pushed::Skipped => sent.skipped += 1,
                        }
                        if matches!(pushed, Pushed::TooLarge | Pushed::Stale) {
                            events.emit(NetEvent::NeedKeyframe(id));
                        }
                    }
                }
                Some(Out::Control(msg)) => {
                    let bye = matches!(msg, C2S::Goodbye);
                    if let Err(e) = write_frame(&mut writer, &msg).await {
                        return Ended::Failed(format!("Connection lost: {e}"));
                    }
                    if bye {
                        let _ = writer.shutdown().await;
                        return Ended::ByUser;
                    }
                }
                None => {
                    let _ = write_frame(&mut writer, &C2S::Goodbye).await;
                    return Ended::ByUser;
                }
            },
            _ = ping.tick() => {
                let nonce = epoch.elapsed().as_micros() as u64;
                if let Err(e) = write_frame(&mut writer, &C2S::Ping { nonce }).await {
                    return Ended::Failed(format!("Connection lost: {e}"));
                }
            }
            _ = voice_ping.tick() => {
                if let Some(v) = &mut voice {
                    v.send(ToServer::Ping { nonce: epoch.elapsed().as_micros() as u64 }).await;
                }
            }
        }
    }
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashMap};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    use super::*;
    use crate::screen::packet::{FRAME_PACE, PART_GAP_TIMEOUT, STALE_AFTER, packetize};

    /// Whatever way a server's address is typed, T7 calls the address the
    /// standard library reads in it, on T7's port when none is given, and
    /// knows it as the same server.
    #[test]
    fn however_an_address_is_typed_it_names_one_server() {
        let mut rng = fastrand::Rng::with_seed(1);
        for _ in 0..500 {
            let ip = match rng.u8(0..4) {
                0 => IpAddr::V4(Ipv4Addr::from_bits(rng.u32(..))),
                1 => IpAddr::V6(Ipv6Addr::LOCALHOST),
                // Runs of zeros, written as "::".
                2 => IpAddr::V6(Ipv6Addr::from_bits(rng.u128(..) & 0xffff_0000_0000_0000_0000_0000_0000_ffff)),
                _ => IpAddr::V6(Ipv6Addr::from_bits(rng.u128(..))),
            };
            let port = rng.u16(1..);
            let on = |port| SocketAddr::new(ip, port);
            let spaced = |typed: String| format!("  {typed} ");
            assert_eq!(with_default_port(&spaced(ip.to_string())).parse(), Ok(on(DEFAULT_PORT)), "{ip}");
            assert_eq!(with_default_port(&spaced(on(port).to_string())).parse(), Ok(on(port)), "{ip} on {port}");
            let typed = ip.to_string().to_uppercase();
            assert_eq!(ServerKey::of(&typed), ServerKey::of(&on(DEFAULT_PORT).to_string()));
            assert_eq!(ServerKey::of(&typed) == ServerKey::of(&on(port).to_string()), port == DEFAULT_PORT);
        }
        assert_eq!(with_default_port("example.com"), format!("example.com:{DEFAULT_PORT}"));
        assert_eq!(ServerKey::of(" Example.COM "), ServerKey::of("example.com:9988"));
    }

    // ---- watching a screen over a bad network -------------------------------

    /// How long a datagram or a request is under way, in milliseconds.
    const TRIP: u64 = 20;
    const FRAME_GAP: u64 = 33;
    const KEYFRAME_INTERVAL: u64 = voice::KEYFRAME_INTERVAL.as_millis() as u64;
    /// Once the network is well again, a screen is live after this long: a
    /// last broken frame is given up on, a keyframe is asked for as soon as
    /// the last request allows, and it is made and arrives.
    const RECOVERY: u64 = PART_GAP_TIMEOUT.as_millis() as u64
        + KEYFRAME_INTERVAL
        + 2 * TRIP
        + FRAME_GAP
        + FRAME_PACE.as_millis() as u64
        + 10;

    /// One datagram of video: a part of a frame, by its place in what was
    /// made. A strange one disagrees with the frame it claims to be part of.
    #[derive(Clone, Copy)]
    struct Datagram {
        frame: usize,
        part: usize,
        strange: Option<u8>,
    }

    /// Someone sharing their screen: their encoder, their pacer, and the
    /// network between them and the person watching.
    struct Sharer {
        pacer: Pacer,
        made: Arc<Mutex<Vec<AccessUnit>>>,
        key_wanted: bool,
        next_frame: u64,
        /// What is on its way, by when it arrives.
        under_way: BTreeMap<(u64, u64), Datagram>,
        sent: u64,
        arrived: HashMap<usize, BTreeSet<usize>>,
    }

    /// What the network and the two computers are like right now.
    #[derive(Clone, Copy)]
    enum Weather {
        /// Datagrams swap places and come twice, but none is lost.
        Clear,
        /// This part of a thousand is lost, some come very late or mangled,
        /// and both computers fall behind now and then.
        Rough(u32),
    }

    impl Sharer {
        fn new(now: u64) -> Self {
            Self {
                pacer: Pacer::default(),
                made: Arc::default(),
                key_wanted: true,
                next_frame: now,
                under_way: BTreeMap::new(),
                sent: 0,
                arrived: HashMap::new(),
            }
        }

        /// Makes the frame due at `now`, if any, and sends what the pacer
        /// says is due. A still screen makes a frame only when asked for a keyframe.
        fn step(&mut self, now: u64, start: Instant, still: bool, weather: Weather, rng: &mut fastrand::Rng) {
            let clock = start + Duration::from_millis(now);
            let rough = matches!(weather, Weather::Rough(_));
            if now >= self.next_frame && (!still || self.key_wanted) {
                self.next_frame = now + FRAME_GAP;
                let key = std::mem::take(&mut self.key_wanted);
                let too_large = rough && rng.u8(..) == 0;
                let size = match (key, rng.u8(..)) {
                    _ if too_large => voice::MAX_ACCESS_UNIT + 1,
                    (true, _) => rng.usize(1..100_000),
                    (false, 0..20) => rng.usize(1..40_000),
                    (false, _) => rng.usize(1..4_000),
                };
                let mut made = self.made.lock().unwrap();
                let frame = made.len() as u32;
                let data = (0..size).map(|i| (i ^ (i >> 8)) as u8 ^ frame as u8).collect();
                let au = AccessUnit { frame, key, data };
                made.push(au.clone());
                let held_up = if rough && rng.u8(..) < 5 { STALE_AFTER * 2 } else { Duration::ZERO };
                if let Pushed::TooLarge | Pushed::Stale =
                    self.pacer.push(au, clock.checked_sub(held_up).unwrap(), clock)
                {
                    self.key_wanted = true;
                }
            }
            if self.pacer.next_at().is_some_and(|at| at <= clock) {
                let (under_way, sent) = (&mut self.under_way, &mut self.sent);
                self.pacer.send_due(clock, |part| {
                    // How long each copy of this part takes, and the one that is mangled.
                    let copies = match weather {
                        Weather::Clear => {
                            let again = (rng.u8(..) < 10).then(|| TRIP + rng.u64(0..60));
                            [Some(TRIP + rng.u64(0..4)), again, None]
                        }
                        Weather::Rough(loss) => {
                            let late = if rng.u8(..) < 10 { 200 } else { 4 };
                            let arrives = rng.u32(..1000) >= loss;
                            let mangled = (rng.u8(..) < 3).then(|| rng.u64(0..60));
                            [arrives.then(|| TRIP + rng.u64(0..late)), None, mangled]
                        }
                    };
                    for (copy, trip) in copies.into_iter().enumerate() {
                        let Some(trip) = trip else { continue };
                        *sent += 1;
                        let strange = (copy == 2).then(|| rng.u8(..));
                        let datagram = Datagram { frame: part.frame as usize, part: usize::from(part.part), strange };
                        under_way.insert((now + trip, *sent), datagram);
                    }
                });
            }
        }

        /// Hands the viewer what arrives by `now`, and says which frame that
        /// completes, if one.
        fn arrive(&mut self, from: ClientId, now: u64, start: Instant, viewer: &mut Viewer) -> Option<u32> {
            let mut completed = None;
            while let Some(entry) = self.under_way.first_entry().filter(|e| e.key().0 <= now) {
                let datagram = entry.remove();
                let au = self.made.lock().unwrap()[datagram.frame].clone();
                let mut part = packetize(&au).nth(datagram.part).expect("a part of the frame");
                match datagram.strange.map(|way| way % 3) {
                    // A frame of one part has nothing to disagree with.
                    Some(0) if part.parts > 1 => part.key = !part.key,
                    Some(1) => part.parts += 1,
                    Some(_) => part.part = part.parts,
                    None => {
                        let arrived = self.arrived.entry(datagram.frame).or_default();
                        let was_new = arrived.insert(datagram.part);
                        if was_new && arrived.len() == usize::from(part.parts) {
                            completed = Some(part.frame);
                        }
                    }
                }
                viewer.push(from, part, start + Duration::from_millis(now));
            }
            completed
        }
    }

    /// Everything a watched screen's sink was offered, and whether it took it.
    type Shown = Arc<Mutex<Vec<(u32, bool)>>>;

    /// A sink that checks each frame as it comes: exactly what was made, never
    /// one twice or an older one, and one that can be decoded after the last
    /// it took. It takes nothing while `busy`.
    fn checked_sink(made: Arc<Mutex<Vec<AccessUnit>>>, busy: Arc<AtomicBool>) -> (ScreenSink, Shown) {
        let shown = Shown::default();
        let log = shown.clone();
        let sink: ScreenSink = Box::new(move |au| {
            let mut log = log.lock().unwrap();
            assert!(au == made.lock().unwrap()[au.frame as usize], "frame {} is not what was made", au.frame);
            let last = log.last().copied();
            assert!(last.is_none_or(|(frame, _)| frame < au.frame), "frame {} after {last:?}", au.frame);
            let follows = last.is_some_and(|(frame, taken)| taken && frame + 1 == au.frame);
            assert!(au.key || follows, "frame {} can't be decoded after {last:?}", au.frame);
            let taken = !busy.load(Relaxed);
            log.push((au.frame, taken));
            taken
        });
        (sink, shown)
    }

    /// Two screens watched at once for 40 seconds, one over a good network
    /// and one over a network that goes bad and gets well again, with a
    /// preview asked for now and then. The bad one never shows a frame it
    /// can't decode, asks for keyframes no more often than the server allows,
    /// and is live again soon after the network is. The good one misses nothing.
    #[test]
    fn a_watched_screen_recovers_from_whatever_the_network_does() {
        const GOOD: ClientId = 1;
        const BAD: ClientId = 2;
        const NOBODY: ClientId = 3;
        for seed in 0..12 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let start = Instant::now() + Duration::from_secs(1);
            let at = |ms: u64| start + Duration::from_millis(ms);
            let mut viewer = Viewer::default();
            let mut sharers = BTreeMap::new();
            let mut shown = HashMap::new();
            let busy = Arc::new(AtomicBool::new(false));
            let watch = |viewer: &mut Viewer, sharers: &mut BTreeMap<_, _>, shown: &mut HashMap<_, _>, id, now| {
                let sharer = Sharer::new(now);
                let busy = if id == BAD { busy.clone() } else { Arc::default() };
                let (sink, log) = checked_sink(sharer.made.clone(), busy);
                viewer.watched.insert(id, Watched::new(sink, at(now)));
                sharers.insert(id, sharer);
                shown.insert(id, log);
            };
            watch(&mut viewer, &mut sharers, &mut shown, GOOD, 0);
            watch(&mut viewer, &mut sharers, &mut shown, BAD, 0);
            let mut requests: Vec<(u64, ClientId)> = Vec::new();
            let mut last_ask = BTreeMap::from([(GOOD, 0), (BAD, 0)]);
            let mut asked = 0;
            let (mut weather, mut clear_since, mut turns) = (Weather::Clear, 0, 1000);
            let (mut still, mut ended) = (false, None);
            let preview = Arc::new(Mutex::new(None));

            for now in 0..40_000 {
                if now == turns {
                    turns = now + rng.u64(RECOVERY + 300..3000);
                    weather = match weather {
                        Weather::Clear => Weather::Rough(rng.u32(1..100)),
                        Weather::Rough(_) => {
                            clear_since = now;
                            Weather::Clear
                        }
                    };
                    busy.store(false, Relaxed);
                    still = rng.bool();
                    // Now and then the share ends as the network gets well.
                    if matches!(weather, Weather::Clear) && ended.is_none() && rng.u8(..) < 80 {
                        viewer.share_ended(BAD);
                        ended = Some((now, shown[&BAD].lock().unwrap().len()));
                    }
                }
                if let Weather::Rough(_) = weather
                    && rng.u8(..) == 0
                {
                    busy.store(rng.bool(), Relaxed);
                }
                match ended {
                    // Nothing of the old share is under way any more: a new one starts.
                    Some((then, seen)) if now == then + 250 => {
                        assert_eq!(shown[&BAD].lock().unwrap().len(), seen, "seed {seed}: shown after the share ended");
                        watch(&mut viewer, &mut sharers, &mut shown, BAD, now);
                        last_ask.insert(BAD, now);
                        (ended, clear_since) = (None, now);
                    }
                    _ => {}
                }

                requests.retain(|&(when, from)| {
                    let due = when <= now;
                    if due {
                        sharers.get_mut(&from).unwrap().key_wanted = true;
                    }
                    !due
                });
                sharers.get_mut(&GOOD).unwrap().step(now, start, false, Weather::Clear, &mut rng);
                if ended.is_none() {
                    sharers.get_mut(&BAD).unwrap().step(now, start, still, weather, &mut rng);
                }

                for (&id, sharer) in &mut sharers {
                    let completed = sharer.arrive(id, now, start, &mut viewer);
                    let well = id == GOOD
                        || ended.is_none() && matches!(weather, Weather::Clear) && now > clear_since + RECOVERY;
                    if let Some(frame) = completed.filter(|_| well) {
                        let last = shown[&id].lock().unwrap().last().copied();
                        assert_eq!(last, Some((frame, true)), "seed {seed}, {now} ms: {id}'s screen isn't live");
                    }
                }

                // As the session does when the viewer says something is due.
                if viewer.due().is_some_and(|due| due <= at(now)) {
                    viewer.give_up_on_overdue_frames(at(now));
                    for from in viewer.ask(at(now)) {
                        assert_eq!(from, BAD, "seed {seed}, {now} ms: nothing of the good one was lost");
                        assert!(ended.is_none(), "seed {seed}: asked someone who stopped sharing");
                        let before = last_ask.insert(from, now).unwrap();
                        assert!(now - before >= KEYFRAME_INTERVAL, "seed {seed}: asked at {before} and {now} ms");
                        requests.push((now + TRIP, from));
                        asked += 1;
                    }
                    assert!(viewer.due().is_none_or(|due| due > at(now)), "seed {seed}: due again at once");
                }

                // A preview of either screen is one whole keyframe, beside the watch or not.
                if now % 5000 == 2500 {
                    assert!(viewer.previews.is_empty(), "seed {seed}: a preview never came");
                    let got = preview.clone();
                    let made = sharers[&GOOD].made.clone();
                    let from = made.lock().unwrap().len() as u32;
                    let sink: PreviewSink = Box::new(move |au| {
                        assert!(au.key && au.frame >= from && au == made.lock().unwrap()[au.frame as usize]);
                        assert_eq!(got.lock().unwrap().replace(au.frame), None, "one preview at a time");
                    });
                    viewer.previews.insert(GOOD, Asked { sink, assembler: Assembler::default() });
                    requests.push((now + TRIP, GOOD));
                    // One for a share that ends first never comes, nor does one from someone else.
                    let sink: PreviewSink = Box::new(|_| panic!("a preview from nobody"));
                    viewer.previews.insert(NOBODY, Asked { sink, assembler: Assembler::default() });
                    viewer.share_ended(NOBODY);
                }
                if now % 5000 == 4000 {
                    assert!(preview.lock().unwrap().take().is_some(), "seed {seed}: no preview by {now} ms");
                }
            }

            let good = shown[&GOOD].lock().unwrap();
            assert!(
                good.iter().enumerate().all(|(i, &(frame, _))| i as u32 == frame),
                "seed {seed}: a frame is missing"
            );
            assert!(good.len() > 1000 && asked > 5, "seed {seed}: {} shown, {asked} asked for", good.len());
        }
    }

    /// A server that speaks a newer protocol than this T7 says so instead of
    /// a welcome, over a real connection.
    #[test]
    fn a_server_that_needs_a_newer_protocol_says_which() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let pair = rcgen::generate_simple_self_signed(["t7".to_owned()]).unwrap();
        let acceptor = tls::acceptor(pair.cert.der().to_vec(), pair.signing_key.serialize_der()).unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        rt.spawn(async move {
            let mut stream = acceptor.accept(listener.accept().await.unwrap().0).await.unwrap();
            let _: C2S = read_frame(&mut stream, &mut Vec::new()).await.unwrap();
            write_frame(&mut stream, &S2C::UpdateRequired { min_protocol: PROTOCOL_VERSION + 1 }).await.unwrap();
            let _ = read_frame::<_, C2S>(&mut stream, &mut Vec::new()).await;
        });
        let repaint: Wake = Arc::new(|| {});
        let mut net = Net::spawn(repaint.clone(), Playback::new(repaint));
        let session = net.connect(address, "a".into(), None, None, IdentityKey::from_seed([1; 32]));
        let ended = loop {
            match net.rx.recv_timeout(Duration::from_secs(5)).expect("the session ends") {
                NetEvent::Closed(s, ended) if s == session => break ended,
                _ => {}
            }
        };
        assert!(matches!(ended, Ended::Outdated { min_protocol } if min_protocol == PROTOCOL_VERSION + 1));
    }
}
