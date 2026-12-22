//! Files: attaching and uploading them, the transfers under way, the
//! channel's files above its chat, every file in the All files library,
//! file posts in the chat, and one file's details.
//!
//! Images load when their place comes on screen (`on_visible`), one file
//! preview and two linked images at a time; what left the screen waits.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::{
    Color, El, FileDialogFilesResult, FileDialogOptions, FileDialogResult, Pixels, ScrollSpec, SurfaceFit, Transition,
    Tx, col, el, row, text,
};
use rune_kit::{IconButtonVariant, Link, Progress, Select, SelectOption, Spinner, TextArea, TextInput};
use t7_proto::files::{self, ChannelFile, Command, Cursor, Event, FileId, GB, MAX_LIMIT, valid_name};
use t7_proto::model::ServerView;
use t7_proto::{C2S, ChannelId};
use ureq::http::Uri;

use super::App;
use super::chat::{Line, LineKind, TabKind};
use super::posts::{Editing, Owned, PostAction, Rights};
use super::root::{DialogKind, Ui};
use super::shortcuts::{EDITOR, EDITOR_NAME};
use super::widgets::{self, key};
use crate::bindings::Action;
use crate::file_transfer::{self, Cancel, Download, Operation, Outcome, Source, Task, Update};
use crate::icons;
use crate::image_preview::{self, ImageSize};
use crate::net::Net;
use crate::rgba::Image;
use crate::theme::{self, CARD_RADIUS, RADIUS, kit, space};

const MAX_STAGED: usize = 4;
const MAX_TEXTURES: usize = 16;
const MAX_PREVIEW_ENTRIES: usize = 2048;
/// Image places on screen that still want their picture; more are forgotten oldest first.
const MAX_WANTED: usize = 64;
const SEARCH_DELAY: Duration = Duration::from_millis(240);
const MAX_REMOTE_REQUESTS: usize = 2;
static REMOTE_REQUESTS: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
pub(super) struct Files {
    pub limit: Option<u64>,
    pub(super) drawer_open: bool,
    pub(super) library_open: bool,
    pub(super) limit_error: Option<String>,
    pub(super) notice: Option<(String, bool)>,
    readable: Vec<ChannelId>,
    can_post_here: bool,
    channel: Option<ChannelId>,
    serial: u64,
    recent: Vec<ChannelFile>,
    recent_request: Option<u64>,
    library: Library,
    staged: Vec<Staged>,
    queued: VecDeque<Operation>,
    uploading: Option<Active>,
    downloading: Option<Active>,
    playing: Option<tempfile::TempPath>,
    previewing: Option<(u64, PreviewKey, Cancel)>,
    pub(super) detail: Option<ChannelFile>,
    jump: Option<ChannelFile>,
    scroll_to: Option<FileId>,
    dialog: bool,
    workers: Workers,
    previews: HashMap<PreviewKey, (u64, Preview)>,
    preview_touch: u64,
    /// Images whose place is on screen, oldest first: the next to load.
    wanted: Vec<Want>,
}

/// An image a place on screen shows once it loads.
#[derive(Clone)]
enum Want {
    File(ChannelFile, ImageSize),
    Link(Uri),
}

impl Want {
    fn key(&self) -> PreviewKey {
        match self {
            Self::File(file, size) => PreviewKey::File(file.channel, file.attachment.key.id, *size),
            Self::Link(url) => PreviewKey::Link(url.clone()),
        }
    }
}

#[derive(Default)]
struct Library {
    query: rune::TextEdit,
    scope: Option<ChannelId>,
    rows: Vec<ChannelFile>,
    next: Option<Cursor>,
    pending: Option<(u64, bool)>,
    search_at: Option<Instant>,
    error: Option<String>,
}

impl Library {
    fn posted(&mut self, file: &ChannelFile, channel_name: &str) {
        if self.scope.is_some_and(|id| id != file.channel)
            || !file.attachment.matches_query(channel_name, &self.query.text.trim().to_lowercase())
        {
            return;
        }
        self.insert(file.clone());
    }

    fn insert(&mut self, file: ChannelFile) {
        let pos = self.rows.partition_point(|row| row.attachment.key > file.attachment.key);
        if self.rows.get(pos).is_none_or(|row| row.attachment.key != file.attachment.key) {
            self.rows.insert(pos, file);
        }
    }
}

struct Staged {
    name: String,
    size: u64,
    source: DraftSource,
    thumbnail: Option<Pixels>,
}

enum DraftSource {
    Preparing(u64),
    Ready(Source),
}

struct Active {
    id: u64,
    name: String,
    channel: ChannelId,
    total: u64,
    bytes: u64,
    finalizing: bool,
    stopping: bool,
    cancel: Cancel,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum PreviewKey {
    File(ChannelId, FileId, ImageSize),
    Link(Uri),
}

enum Preview {
    Loading,
    Ready(Pixels),
    Failed,
    NotImage,
    Evicted,
}

struct Workers {
    tx: mpsc::Sender<WorkerResult>,
    rx: mpsc::Receiver<WorkerResult>,
}

impl Default for Workers {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }
}

enum WorkerResult {
    Paste(u64, Result<Vec<u8>, String>),
    Image(PreviewKey, Result<Option<Image>, String>),
}

impl Files {
    fn next_id(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    /// The file whose details are open.
    pub(super) fn detail_id(&self) -> Option<FileId> {
        self.detail.as_ref().map(|file| file.attachment.key.id)
    }

    /// Whether `editing` is about the file whose details are open.
    pub(super) fn editing_detail(&self, editing: Option<&Editing>) -> bool {
        editing.is_some_and(|editing| self.detail_id().is_some_and(|id| editing.target.is_file(id)))
    }

    #[cfg(test)]
    pub(super) fn seed_thumbnail(&mut self, file: &ChannelFile, picture: Pixels) {
        self.track_image(
            PreviewKey::File(file.channel, file.attachment.key.id, ImageSize::Thumbnail),
            Preview::Ready(picture),
        );
    }

    #[cfg(test)]
    pub(super) fn seed_recent(&mut self, files: &[ChannelFile]) {
        for file in files {
            self.remember_recent(file);
        }
    }

    #[cfg(test)]
    pub(super) fn open_detail(&mut self, file: ChannelFile) {
        self.detail = Some(file);
    }

    pub fn can_post(&self) -> bool {
        self.can_post_here && self.limit.is_some()
    }

    pub fn has_staged(&self) -> bool {
        !self.staged.is_empty()
    }

    pub fn preparing_image(&self) -> bool {
        self.staged.iter().any(|file| matches!(file.source, DraftSource::Preparing(_)))
    }

    pub(super) fn reads(&self, channel: ChannelId) -> bool {
        self.readable.binary_search(&channel).is_ok()
    }

    fn error(&mut self, error: String) {
        self.notice = Some((error, false));
    }

    fn channel_changed(&mut self, channel: ChannelId, net: &Net) -> Option<ChannelFile> {
        self.channel = Some(channel);
        self.staged.clear();
        self.queued.clear();
        if let Some(transfer) = &mut self.uploading {
            transfer.stopping = transfer.cancel.request();
        }
        self.recent.clear();
        self.recent_request = None;
        self.request_recent(net);
        self.jump.take().filter(|f| f.channel == channel)
    }

    fn request_recent(&mut self, net: &Net) {
        let Some(channel) = self.channel.filter(|&ch| self.reads(ch)) else { return };
        let request = self.next_id();
        self.recent_request = Some(request);
        net.send(C2S::Files(Command::List { request, channel: Some(channel), before: None, query: String::new() }));
    }

    fn request_library(&mut self, net: &Net, append: bool) {
        let request = self.next_id();
        let list = &mut self.library;
        let before = if append { list.next } else { None };
        list.pending = Some((request, append));
        list.search_at = None;
        list.error = None;
        net.send(C2S::Files(Command::List { request, channel: list.scope, before, query: list.query.text.clone() }));
    }

    pub fn open_library(&mut self, net: &Net) {
        self.library_open = true;
        self.request_library(net, false);
    }

    fn receive(&mut self, event: Event, net: &Net, view: Option<&ServerView>) -> Vec<ChannelFile> {
        match event {
            Event::Ready { limit, .. } | Event::Limit(limit) => {
                self.limit = Some(limit);
                self.limit_error = None;
            }
            Event::Access { mut readable, can_post_here } => {
                readable.sort_unstable();
                self.readable = readable;
                self.can_post_here = can_post_here;
                let reads = |id| self.readable.binary_search(&id).is_ok();
                if !can_post_here {
                    self.queued.clear();
                    self.staged.clear();
                }
                if self.detail.as_ref().is_some_and(|f| !reads(f.channel)) {
                    self.detail = None;
                }
                self.library.rows.retain(|f| reads(f.channel));
                if self.library.scope.is_some_and(|channel| !reads(channel)) {
                    self.library.scope = None;
                }
                self.previews.retain(|key, _| !matches!(key, PreviewKey::File(channel, _, _) if !reads(*channel)));
                if let Some((_, PreviewKey::File(channel, _, _), cancel)) = &self.previewing
                    && !reads(*channel)
                {
                    cancel.request();
                }
                if let Some(active) = &mut self.downloading
                    && !reads(active.channel)
                {
                    active.stopping = active.cancel.request();
                }
                if self.channel.is_some_and(reads) {
                    self.request_recent(net);
                } else {
                    self.recent.clear();
                    self.recent_request = None;
                }
                if self.library_open {
                    self.request_library(net, false);
                }
            }
            Event::Page { request, mut files, .. } if self.recent_request == Some(request) => {
                self.recent_request = None;
                files.retain(|f| self.channel == Some(f.channel) && self.reads(f.channel));
                for file in &files {
                    self.remember_recent(file);
                }
                return files;
            }
            Event::Page { request, mut files, next } => {
                if let Some((wanted, append)) = self.library.pending
                    && request == wanted
                {
                    files.retain(|f| self.reads(f.channel));
                    self.library.pending = None;
                    if !append {
                        self.library.rows.clear();
                    }
                    for file in files {
                        self.library.insert(file);
                    }
                    self.library.next = next;
                }
            }
            Event::Posted(file) if self.reads(file.channel) => {
                if self.library_open
                    && let Some(ch) = view.and_then(|view| view.channels.get(&file.channel))
                {
                    self.library.posted(&file, &ch.name);
                }
                if self.channel == Some(file.channel) {
                    self.remember_recent(&file);
                    return vec![file];
                }
            }
            Event::Error { request: Some(request), message } => {
                if self.library.pending.is_some_and(|(wanted, _)| wanted == request) {
                    self.library.pending = None;
                    self.library.error = Some(message);
                } else if self.recent_request == Some(request) {
                    self.recent_request = None;
                    self.error(message);
                }
            }
            Event::Error { request: None, message } => {
                self.limit_error = Some(message.clone());
                self.error(message);
            }
            Event::Edited(file) => {
                let key = file.attachment.key;
                for row in self.recent.iter_mut().chain(&mut self.library.rows).chain(&mut self.detail) {
                    if row.attachment.key == key {
                        row.clone_from(&file);
                    }
                }
                self.forget_previews(key.id);
            }
            Event::Deleted { id, .. } => {
                self.recent.retain(|f| f.attachment.key.id != id);
                self.library.rows.retain(|f| f.attachment.key.id != id);
                self.wanted.retain(|want| !matches!(want, Want::File(f, _) if f.attachment.key.id == id));
                for kept in [&mut self.detail, &mut self.jump] {
                    if kept.as_ref().is_some_and(|f| f.attachment.key.id == id) {
                        *kept = None;
                    }
                }
                self.forget_previews(id);
            }
            _ => {}
        }
        Vec::new()
    }

    fn forget_previews(&mut self, file: FileId) {
        self.previews.retain(|key, _| !matches!(key, PreviewKey::File(_, id, _) if *id == file));
        if let Some((_, PreviewKey::File(_, id, _), cancel)) = &self.previewing
            && *id == file
        {
            cancel.request();
        }
    }

    fn remember_recent(&mut self, file: &ChannelFile) {
        let at = self.recent.partition_point(|f| f.attachment.key > file.attachment.key);
        if self.recent.get(at).is_none_or(|f| f.attachment.key != file.attachment.key) {
            self.recent.insert(at, file.clone());
            self.recent.truncate(files::PAGE_SIZE);
        }
    }

    fn worker(&self, wake: &crate::Wake, run: impl FnOnce() -> WorkerResult + Send + 'static) {
        let tx = self.workers.tx.clone();
        let wake = wake.clone();
        std::thread::spawn(move || {
            let _ = tx.send(run());
            wake();
        });
    }

    /// Asks the system's file dialog for files to attach.
    pub fn pick(&mut self, tx: &mut Tx) {
        let Some(channel) = self.channel.filter(|_| self.can_post() && !self.dialog) else { return };
        self.dialog = true;
        let options = FileDialogOptions { title: "Attach files".into(), ..FileDialogOptions::default() };
        tx.open_files(options, move |app: &mut App, picked: FileDialogFilesResult, _| {
            app.files.picked(channel, picked);
        });
    }

    fn picked(&mut self, channel: ChannelId, picked: FileDialogFilesResult) {
        self.dialog = false;
        if self.channel != Some(channel) || !self.can_post() {
            return;
        }
        match picked {
            Ok(paths) => paths.into_iter().flatten().take(MAX_STAGED + 1).for_each(|path| self.stage(stage_file(path))),
            Err(error) => self.error(error.to_string()),
        }
    }

    pub fn paste(&mut self, wake: &crate::Wake, image: Image) {
        if self.channel.is_none() || !self.can_post() {
            return;
        }
        if self.staged.len() >= MAX_STAGED {
            self.error(format!("Attach up to {MAX_STAGED} files per message"));
            return;
        }
        let thumb = match image_preview::clipboard_thumbnail(&image) {
            Ok(thumb) => thumb,
            Err(error) => return self.error(error),
        };
        let id = self.next_id();
        self.staged.push(Staged {
            name: "Clipboard image.png".into(),
            size: 0,
            source: DraftSource::Preparing(id),
            thumbnail: Some(thumb.to_pixels()),
        });
        self.worker(wake, move || WorkerResult::Paste(id, image_preview::clipboard_png(&image)));
    }

    /// Asks the system's save dialog where `file` goes, then downloads it there.
    fn save(&mut self, tx: &mut Tx, file: ChannelFile) {
        if self.dialog || self.downloading.is_some() {
            return;
        }
        self.dialog = true;
        let options = FileDialogOptions {
            title: "Save file".into(),
            file_name: Some(file.attachment.name.clone()),
            ..FileDialogOptions::default()
        };
        tx.save_file(options, move |app: &mut App, path: FileDialogResult, _| {
            app.files.save_to(file, path, &app.net);
        });
    }

    fn save_to(&mut self, file: ChannelFile, path: FileDialogResult, net: &Net) {
        self.dialog = false;
        match path {
            Ok(Some(path)) if self.reads(file.channel) && self.downloading.is_none() => {
                let ChannelFile { channel, attachment: a } = file;
                let op = Operation::Download { file: a.key.id, size: a.size, target: Download::Save(path) };
                self.downloading = Some(self.start(net, channel, a.name, a.size, op));
            }
            Ok(Some(_)) => self.error("This file is unavailable".into()),
            Ok(None) => {}
            Err(error) => self.error(error.to_string()),
        }
    }

    /// Plays a video in the system's player, once it has downloaded.
    fn play(&mut self, file: &ChannelFile, net: &Net) {
        let a = &file.attachment;
        let Some(suffix) = video_suffix(&a.name).filter(|_| self.downloading.is_none() && !self.dialog) else {
            return;
        };
        let op = Operation::Download { file: a.key.id, size: a.size, target: Download::Video(suffix) };
        self.downloading = Some(self.start(net, file.channel, a.name.clone(), a.size, op));
    }

    /// Stops an upload (and the ones queued after it) or a download.
    fn cancel(&mut self, upload: bool) {
        let slot = if upload { &mut self.uploading } else { &mut self.downloading };
        if let Some(active) = slot.as_mut().filter(|a| !a.finalizing && !a.stopping) {
            active.stopping = active.cancel.request();
            if upload && active.stopping {
                self.queued.clear();
            }
        }
    }

    fn unstage(&mut self, index: usize) {
        if index < self.staged.len() {
            self.staged.remove(index);
        }
    }

    fn search_changed(&mut self) {
        let list = &mut self.library;
        list.rows.clear();
        list.pending = None;
        list.next = None;
        list.search_at = Some(Instant::now() + SEARCH_DELAY);
    }

    fn scope_library(&mut self, scope: Option<ChannelId>, net: &Net) {
        if self.library.scope != scope {
            self.library.scope = scope;
            self.library.rows.clear();
            self.library.next = None;
            self.request_library(net, false);
        }
    }

    fn preview(&self, key: &PreviewKey) -> Option<&Preview> {
        self.previews.get(key).map(|(_, state)| state)
    }

    fn file_preview(&self, file: &ChannelFile, size: ImageSize) -> Option<&Preview> {
        self.preview(&PreviewKey::File(file.channel, file.attachment.key.id, size))
    }

    /// An image's place came on screen, or left it. What is on screen loads
    /// on the next pump; what left waits, and an evicted picture is let go.
    fn seen(&mut self, want: Want, visible: bool) {
        let key = want.key();
        self.see_image(&key, visible);
        self.wanted.retain(|w| w.key() != key);
        if visible {
            if self.wanted.len() >= MAX_WANTED {
                self.wanted.remove(0);
            }
            self.wanted.push(want);
        }
    }

    /// Starts loading what the screen wants and nobody loads yet: one file
    /// preview through the server, and linked images up to the shared limit.
    fn load_wanted(&mut self, net: &Net, wake: &crate::Wake) {
        let fresh = |previews: &HashMap<PreviewKey, _>, want: &Want| !previews.contains_key(&want.key());
        let file = self.previewing.is_none().then(|| {
            self.wanted.iter().find_map(|want| match want {
                Want::File(file, size) if self.reads(file.channel) && fresh(&self.previews, want) => {
                    preview_target(file, *size)
                        .map(|target| (want.key(), file.attachment.key.id, file.attachment.size, target))
                }
                _ => None,
            })
        });
        if let Some((key, file, size, target)) = file.flatten() {
            let id = self.next_id();
            let (cancel, token) = file_transfer::cancellation();
            self.previewing = Some((id, key.clone(), cancel));
            self.track_image(key, Preview::Loading);
            net.transfer(Task { id, operation: Operation::Download { file, size, target }, cancel: token });
        }
        let links: Vec<Uri> = self
            .wanted
            .iter()
            .filter_map(|want| match want {
                Want::Link(url) if fresh(&self.previews, want) => Some(url.clone()),
                _ => None,
            })
            .collect();
        for url in links {
            let slot = REMOTE_REQUESTS.try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_REMOTE_REQUESTS).then_some(count + 1)
            });
            if slot.is_err() {
                break;
            }
            let key = PreviewKey::Link(url.clone());
            self.track_image(key.clone(), Preview::Loading);
            self.worker(wake, move || {
                let result = image_preview::fetch(&url);
                REMOTE_REQUESTS.fetch_sub(1, Ordering::AcqRel);
                WorkerResult::Image(key, result)
            });
        }
    }

    fn stage(&mut self, file: Result<Staged, String>) {
        match file {
            Ok(_) if self.staged.len() >= MAX_STAGED => {
                self.error(format!("Attach up to {MAX_STAGED} files per message"));
            }
            Ok(file) if self.limit.is_some_and(|limit| file.size <= limit) => self.staged.push(file),
            Ok(file) => self.error(format!("{} exceeds this server's per-file limit", file.name)),
            Err(error) => self.error(error),
        }
    }

    pub fn queue_uploads(&mut self, caption: &str, net: &Net) -> bool {
        if self.preparing_image() {
            return false;
        }
        let Some(channel) = self.channel.filter(|_| self.can_post() && self.uploading.is_none()) else { return false };
        if self.staged.iter().any(|file| self.limit.is_none_or(|limit| file.size > limit)) {
            self.error("A selected file exceeds the server's per-file limit".into());
            return false;
        }
        self.queued.extend(self.staged.drain(..).enumerate().map(|(i, stage)| {
            let DraftSource::Ready(source) = stage.source else { unreachable!("all staged files are ready") };
            Operation::Upload {
                channel,
                name: stage.name,
                size: stage.size,
                source,
                caption: if i == 0 { caption.to_owned() } else { String::new() },
            }
        }));
        self.start_next(net);
        true
    }

    fn start_next(&mut self, net: &Net) {
        if self.uploading.is_none()
            && let Some(op @ Operation::Upload { .. }) = self.queued.pop_front()
            && let Operation::Upload { channel, name, size, .. } = &op
        {
            self.uploading = Some(self.start(net, *channel, name.clone(), *size, op));
        }
    }

    fn start(&mut self, net: &Net, channel: ChannelId, name: String, total: u64, operation: Operation) -> Active {
        let id = self.next_id();
        let (cancel, token) = file_transfer::cancellation();
        net.transfer(Task { id, operation, cancel: token });
        Active { id, name, channel, total, cancel, bytes: 0, finalizing: false, stopping: false }
    }

    pub fn transfer_update(&mut self, id: u64, update: Update, net: &Net) {
        if self.previewing.as_ref().is_some_and(|(wanted, ..)| *wanted == id) {
            if let Update::Finished(result) = update {
                let (_, key, _) = self.previewing.take().expect("checked");
                if let PreviewKey::File(channel, id, size) = key
                    && self.reads(channel)
                    && (size == ImageSize::Thumbnail
                        || self.detail.as_ref().is_some_and(|f| f.channel == channel && f.attachment.key.id == id))
                {
                    self.finish_image(
                        key,
                        result.and_then(|outcome| match outcome {
                            Outcome::Preview(image) => Ok(image),
                            _ => Err(String::new()),
                        }),
                    );
                } else {
                    // Nobody shows it any more: don't ask for it again.
                    self.previews.remove(&key);
                    self.wanted.retain(|want| want.key() != key);
                }
            }
            return;
        }
        let uploading = self.uploading.as_ref().is_some_and(|transfer| transfer.id == id);
        let slot = if uploading { &mut self.uploading } else { &mut self.downloading };
        let Some(transfer) = slot.as_mut().filter(|transfer| transfer.id == id) else { return };
        match update {
            Update::Progress { bytes, finalizing } => {
                transfer.bytes = bytes;
                transfer.finalizing = finalizing;
            }
            Update::Finished(result) => {
                let transfer = slot.take().expect("checked");
                let name = transfer.name;
                match result {
                    Ok(Outcome::Uploaded) if self.queued.is_empty() => {
                        self.notice = Some((format!("Uploaded {name}"), true));
                    }
                    Ok(Outcome::Saved) => self.notice = Some((format!("Saved {name}"), true)),
                    Ok(Outcome::Video(path)) if self.reads(transfer.channel) => {
                        let opener = if cfg!(windows) {
                            "explorer.exe"
                        } else if cfg!(target_os = "macos") {
                            "open"
                        } else {
                            "xdg-open"
                        };
                        match std::process::Command::new(opener).arg(path.as_os_str()).spawn() {
                            Ok(_) => self.playing = Some(path),
                            Err(error) => self.error(format!("Could not open the video player: {error}")),
                        }
                    }
                    Ok(Outcome::Canceled) => self.notice = Some((format!("Canceled {name}"), true)),
                    Err(error) => self.error(format!("{name}: {error}")),
                    _ => {}
                }
                if uploading {
                    self.start_next(net);
                }
            }
        }
    }

    /// Applies what the worker threads finished: true when anything did, and when to look
    /// again for a pending library search.
    fn poll_workers(&mut self, net: &Net) -> (bool, Option<Duration>) {
        let mut changed = false;
        while let Ok(result) = self.workers.rx.try_recv() {
            changed = true;
            match result {
                WorkerResult::Paste(id, result) => {
                    let Some(index) = self
                        .staged
                        .iter()
                        .position(|f| matches!(f.source, DraftSource::Preparing(wanted) if wanted == id))
                    else {
                        continue;
                    };
                    match result {
                        Ok(bytes) if self.limit.is_some_and(|limit| bytes.len() as u64 <= limit) => {
                            let file = &mut self.staged[index];
                            file.size = bytes.len() as u64;
                            file.source = DraftSource::Ready(Source::Clipboard(bytes));
                        }
                        other => {
                            let file = self.staged.remove(index);
                            self.error(
                                other
                                    .err()
                                    .unwrap_or_else(|| format!("{} exceeds this server's per-file limit", file.name)),
                            );
                        }
                    }
                }
                WorkerResult::Image(key, Ok(None)) => self.track_image(key, Preview::NotImage),
                WorkerResult::Image(key, Ok(Some(image))) => self.finish_image(key, Ok(image)),
                WorkerResult::Image(key, Err(_)) => self.track_image(key, Preview::Failed),
            }
        }
        let mut next = None;
        if self.library_open
            && let Some(at) = self.library.search_at
        {
            if let Some(delay) = at.checked_duration_since(Instant::now()) {
                next = Some(delay);
            } else {
                self.request_library(net, false);
                changed = true;
            }
        }
        (changed, next)
    }

    fn track_image(&mut self, key: PreviewKey, state: Preview) {
        if matches!(state, Preview::Ready(_)) {
            let textures = self.previews.values().filter(|(_, state)| matches!(state, Preview::Ready(_)));
            if textures.count() >= MAX_TEXTURES
                && let Some((_, oldest)) = self
                    .previews
                    .values_mut()
                    .filter(|(_, state)| matches!(state, Preview::Ready(_)))
                    .min_by_key(|(age, _)| *age)
            {
                *oldest = Preview::Evicted;
            }
        }
        if self.previews.len() >= MAX_PREVIEW_ENTRIES
            && !self.previews.contains_key(&key)
            && let Some((oldest, _)) = self
                .previews
                .iter()
                .filter(|(_, (_, state))| !matches!(state, Preview::Loading))
                .min_by_key(|(_, (age, _))| *age)
        {
            self.previews.remove(&oldest.clone());
        }
        self.preview_touch += 1;
        self.previews.insert(key, (self.preview_touch, state));
    }

    fn finish_image(&mut self, key: PreviewKey, result: Result<Image, String>) {
        let state = match result {
            Ok(image) => Preview::Ready(image.to_pixels()),
            Err(_) => Preview::Failed,
        };
        self.track_image(key, state);
    }

    fn see_image(&mut self, key: &PreviewKey, visible: bool) -> Option<&Preview> {
        if !visible && matches!(self.previews.get(key), Some((_, Preview::Evicted))) {
            self.previews.remove(key);
            return None;
        }
        self.preview_touch += 1;
        let (age, image) = self.previews.get_mut(key)?;
        if visible {
            *age = self.preview_touch;
        }
        Some(image)
    }
}

impl App {
    pub(super) fn file_event(&mut self, event: Event) {
        match &event {
            Event::Edited(file) => {
                for line in &mut self.tabs[1].lines {
                    if let LineKind::File(shown) = &line.kind
                        && shown.attachment.key == file.attachment.key
                    {
                        *line = Line::new(line.at, LineKind::File(file.clone()), String::new());
                    }
                }
            }
            Event::Deleted { id, .. } => {
                self.tabs[1]
                    .lines
                    .retain(|line| !matches!(&line.kind, LineKind::File(f) if f.attachment.key.id == *id));
                if self.deleting.as_ref().is_some_and(|target| target.is_file(*id)) {
                    self.deleting = None;
                }
                if self.editing.as_ref().is_some_and(|editing| editing.target.is_file(*id)) {
                    self.editing = None;
                }
            }
            _ => {}
        }
        for file in self.files.receive(event, &self.net, self.view.as_ref()) {
            self.insert_file_post(file);
        }
        let files = &self.files;
        self.tabs[1].lines.retain(|line| !matches!(&line.kind, LineKind::File(file) if !files.reads(file.channel)));
    }

    pub(super) fn files_joined(&mut self, channel: ChannelId) {
        self.tabs[1].lines.retain(|line| !matches!(line.kind, LineKind::File(_)));
        if let Some(file) = self.files.channel_changed(channel, &self.net) {
            self.active_tab = 1;
            self.files.library_open = false;
            self.files.drawer_open = false;
            self.files.scroll_to = Some(file.attachment.key.id);
            self.insert_file_post(file);
        }
    }

    fn insert_file_post(&mut self, file: ChannelFile) {
        let a = &file.attachment;
        let Some(at) = chrono::DateTime::from_timestamp_millis(a.key.posted_ms as i64) else { return };
        let at = at.with_timezone(&chrono::Local).naive_local();
        let tab = &mut self.tabs[1];
        let id = a.key.id;
        if tab.lines.iter().any(|line| matches!(&line.kind, LineKind::File(f) if f.attachment.key.id == id)) {
            return;
        }
        let i = tab.lines.partition_point(|line| line.at <= at);
        tab.lines.insert(i, Line::new(at, LineKind::File(file), String::new()));
        if i == 0 && self.files.scroll_to == Some(id) && tab.lines.len() > super::chat::MAX_LINES {
            tab.lines.remove(1);
        } else {
            super::chat::trim_lines(&mut tab.lines);
        }
    }

    /// True when a file worker finished something. Also starts loading the
    /// images that came on screen.
    pub(super) fn poll_file_workers(&mut self) -> bool {
        let (changed, next) = self.files.poll_workers(&self.net);
        if let Some(delay) = next {
            self.wake_after(delay);
        }
        let loading = (self.files.previewing.is_some(), self.files.previews.len());
        self.files.load_wanted(&self.net, &self.wake);
        changed || loading != (self.files.previewing.is_some(), self.files.previews.len())
    }

    pub(super) fn close_file_detail(&mut self) {
        if let Some(file) = self.files.detail.take() {
            self.files.previews.remove(&PreviewKey::File(file.channel, file.attachment.key.id, ImageSize::Expanded));
            self.files.wanted.retain(|want| !matches!(want, Want::File(_, ImageSize::Expanded)));
            if self.editing.as_ref().is_some_and(|editing| editing.target.is_file(file.attachment.key.id)) {
                self.editing = None;
            }
        }
    }

    /// Shows `file`'s post in the chat: in this channel's tab, or after
    /// joining its channel.
    fn show_in_chat(&mut self, file: ChannelFile) {
        let here = self.view.as_ref().and_then(ServerView::my_channel) == Some(file.channel);
        self.close_file_detail();
        if here {
            self.active_tab = 1;
            self.files.library_open = false;
            self.files.drawer_open = false;
            self.files.scroll_to = Some(file.attachment.key.id);
            self.insert_file_post(file);
        } else {
            let channel = file.channel;
            self.files.jump = Some(file);
            self.join_channel(channel);
        }
    }
}

fn stage_file(path: PathBuf) -> Result<Staged, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| valid_name(n))
        .ok_or("That file name is not supported")?
        .to_owned();
    let metadata = path.metadata().map_err(|e| format!("{name}: {e}"))?;
    if !metadata.is_file() {
        return Err(format!("{name} is not a regular file"));
    }
    Ok(Staged { name, size: metadata.len(), source: DraftSource::Ready(Source::Disk(path)), thumbnail: None })
}

/// What to download to show `file` at `size`: a decoded image, or on
/// Windows a video's poster frame. Nothing for other files, or files too
/// big to decode.
fn preview_target(file: &ChannelFile, size: ImageSize) -> Option<Download> {
    if file.attachment.size > image_preview::MAX_ENCODED {
        return None;
    }
    if image_preview::is_image_name(&file.attachment.name) {
        return Some(Download::Preview(size));
    }
    #[cfg(windows)]
    if size == ImageSize::Thumbnail {
        return video_suffix(&file.attachment.name).map(Download::VideoPoster);
    }
    None
}

fn video_suffix(name: &str) -> Option<&'static str> {
    let extension = std::path::Path::new(name).extension()?.to_str()?;
    [".mp4", ".m4v", ".webm", ".mov", ".mkv", ".avi", ".mpeg", ".mpg", ".ogv"]
        .into_iter()
        .find(|suffix| extension.eq_ignore_ascii_case(&suffix[1..]))
}

fn posted_date(file: &ChannelFile) -> String {
    chrono::DateTime::from_timestamp_millis(file.attachment.key.posted_ms as i64)
        .map_or_default(|t| t.with_timezone(&chrono::Local).format("%b %-d · %H:%M").to_string())
}

pub(super) fn size_label(size: u64) -> String {
    if size >= GB {
        format!("{:.2} GB", size as f64 / GB as f64)
    } else if size >= 1_000_000 {
        format!("{:.1} MB", size as f64 / 1_000_000.0)
    } else if size >= 1000 {
        format!("{:.1} KB", size as f64 / 1000.0)
    } else {
        format!("{size} B")
    }
}

pub(super) fn limit_from_gb(text: &str) -> Option<u64> {
    let (whole, decimals) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    if decimals.len() > 9 || !decimals.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole = if whole.is_empty() { 0 } else { whole.parse::<u64>().ok()? };
    let fraction = if decimals.is_empty() { 0 } else { decimals.parse::<u64>().ok()? };
    let size = whole.checked_mul(GB)?.checked_add(fraction * 10_u64.pow(9 - decimals.len() as u32))?;
    (1..=MAX_LIMIT).contains(&size).then_some(size)
}

pub(super) fn limit_in_gb(size: u64) -> String {
    let fraction = size % GB;
    let whole = size / GB;
    if fraction == 0 { whole.to_string() } else { format!("{whole}.{fraction:09}").trim_end_matches('0').to_owned() }
}

// ---------------------------------------------------------------------------
// What the files look like

/// The biggest a picture shows in the chat.
const CHAT_IMAGE: (f32, f32) = (480.0, 300.0);
/// The biggest a linked picture shows under its message.
const LINK_IMAGE: (f32, f32) = (410.0, 200.0);
/// The widest a video's or a document's tile gets in the chat.
const TILE_W: f32 = 320.0;
const STAGED_TILE: f32 = 68.0;
/// The narrowest and widest the channel's files panel gets.
const DRAWER_W: (f32, f32) = (174.0, 246.0);
const DRAWER_SHARE_OF_PANE: f32 = 0.34;

/// How a file comes into a list or the chat: it rises a little as it fades in.
fn arrive() -> Transition {
    Transition::offset(0.0, 6.0).combined(Transition::opacity())
}

/// A quiet band under the header for the file transfers.
fn tray(key: &str) -> El {
    col()
        .key(key)
        .mx(space::LG)
        .mb(space::SM)
        .px(space::LG)
        .py(space::SM)
        .gap(space::SM)
        .radius(CARD_RADIUS)
        .fill(kit().c.layer_01)
        .border(1.0, kit().c.border_muted)
        .transition(Transition::offset(0.0, -6.0).combined(Transition::opacity()))
}

fn small(s: impl Into<String>, color: Color) -> El {
    text(s.into()).font(theme::text().small).color(color)
}

fn ghost(label: &str) -> rune_kit::Button {
    rune_kit::Button::new(label).variant(rune_kit::ButtonVariant::Ghost)
}

/// The picture of `pixels` at its own shape, no bigger than it is nor than `max`.
fn picture(pixels: &Pixels, max: (f32, f32)) -> El {
    let (w, h) = pixels.size();
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    el().aspect_fit(w / h)
        .max_w(w.min(max.0))
        .max_h(h.min(max.1))
        .radius(CARD_RADIUS)
        .pixels_fit(pixels, SurfaceFit::Fill)
}

/// `element` asks for `file`'s picture at `size` while it is on screen.
fn wants_picture(element: El, file: &ChannelFile, size: ImageSize) -> El {
    if preview_target(file, size).is_none() {
        return element;
    }
    let want = Want::File(file.clone(), size);
    element.on_visible(move |app: &mut App, on: bool, _: &mut Tx| app.files.seen(want.clone(), on))
}

/// The id a picture keeps while it grows from the chat into its details.
fn flight(file: &ChannelFile) -> String {
    format!("picture-{}", key::file(file))
}

/// A square of `size` showing the file: its thumbnail, a blank square while
/// one is on its way, or its kind.
fn thumb(files: &Files, file: &ChannelFile, size: f32) -> El {
    let tile = el().size(size, size).radius(RADIUS);
    let coming = files.reads(file.channel) && preview_target(file, ImageSize::Thumbnail).is_some();
    match files.file_preview(file, ImageSize::Thumbnail) {
        Some(Preview::Ready(pixels)) => tile.pixels_fit(pixels, SurfaceFit::Fill),
        Some(Preview::Failed | Preview::NotImage) => file_tile(tile, size),
        _ if coming => tile.fill(kit().c.layer_02),
        _ => file_tile(tile, size),
    }
}

fn file_tile(tile: El, size: f32) -> El {
    tile.fill(theme::accent_wash()).center().child(widgets::icon(&icons::FILE, size * 0.5, kit().c.text_accent))
}

/// A file's name over a line about it, both cut short to fit.
fn name_over(name: &str, meta: String) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(name.to_owned())
                .font(theme::text().strong)
                .color(kit().c.text_base)
                .truncate()
                .help_when_truncated(name.to_owned()),
        )
        .child(small(meta, kit().c.text_muted).truncate())
}

/// Opens `file`'s details when pressed.
fn opens(element: El, file: &ChannelFile) -> El {
    let open = file.clone();
    element
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(file.attachment.name.clone())
        .on_press(move |app: &mut App| app.files.detail = Some(open.clone()))
}

/// A file in the All files library: thumbnail, name, size, who and when.
/// A file in a list: its picture or kind, its name, its size and who posted
/// it, and in the library the day.
fn file_row(files: &Files, file: &ChannelFile, dated: bool) -> El {
    let a = &file.attachment;
    let mut meta = format!("{} · {}", size_label(a.size), a.nickname);
    if dated {
        meta = format!("{meta} · {}", posted_date(file));
    }
    let row = row()
        .key(key::file(file))
        .w_full()
        .h(46.0)
        .px(space::SM)
        .gap(space::LG)
        .items_center()
        .radius(RADIUS)
        .hover_fill(kit().c.hover)
        .hover_group()
        .child(thumb(files, file, 32.0))
        .child(name_over(&a.name, meta))
        .child(widgets::icon(&icons::CHEVRON_RIGHT, 12.0, kit().c.text_faint).group_opacity(0.35, 1.0))
        .transition(arrive());
    wants_picture(opens(row, file), file, ImageSize::Thumbnail)
}

/// The file buttons at the right of the pane header: attach, the channel's
/// files and All files; Back to chat while All files is open.
pub(super) fn header_tools(app: &App, _ui: &mut Ui) -> El {
    let files = &app.files;
    let tools = row().key("file-tools").items_center().gap(space::XS).pr(space::LG);
    let Some(limit) = files.limit else { return tools };
    if files.library_open {
        let back = widgets::secondary("Back to chat")
            .on_press(|app: &mut App| app.files.library_open = false)
            .build(kit())
            .key("files-back");
        return tools.child(back);
    }
    let attach_tip = app.settings.bindings.get(Action::ChatPaste, None).map_or_else(
        || "Attach files".to_owned(),
        |binding| format!("Attach files · Paste an image ({})", binding.label()),
    );
    let attach = widgets::icon_button(&icons::PLUS, "Attach files")
        .help(format!("{attach_tip} · {} per file", size_label(limit)))
        .disabled(!files.can_post() || files.dialog)
        .on_press(|app: &mut App, tx: &mut Tx| app.files.pick(tx))
        .build(kit())
        .key("files-attach");
    let channel_tab = app.tabs[app.active_tab].kind == TabKind::Channel;
    let drawer = channel_tab.then(|| {
        widgets::secondary("Files")
            .pressed(files.drawer_open)
            .on_press(|app: &mut App| app.files.drawer_open = !app.files.drawer_open)
            .build(kit())
            .key("files-drawer-toggle")
    });
    let all =
        ghost("All files").on_press(|app: &mut App| app.files.open_library(&app.net)).build(kit()).key("files-all");
    tools.child(attach).children(drawer).child(all)
}

/// Uploads and downloads under way, and what became of the last one.
pub(super) fn transfers(app: &App, _ui: &mut Ui) -> El {
    let files = &app.files;
    let rows: Vec<El> = [
        files.uploading.as_ref().map(|active| transfer_row(active, true)),
        files.downloading.as_ref().map(|active| transfer_row(active, false)),
        files.notice.as_ref().map(|(message, ok)| notice_row(message, *ok)),
    ]
    .into_iter()
    .flatten()
    .collect();
    if rows.is_empty() {
        return col().key("file-transfers");
    }
    tray("file-transfers").children(rows)
}

fn transfer_row(active: &Active, upload: bool) -> El {
    let status = if active.stopping {
        "Canceling"
    } else if active.finalizing {
        "Finishing"
    } else if upload {
        "Uploading"
    } else {
        "Downloading"
    };
    let fraction =
        if active.total == 0 { f32::from(active.finalizing) } else { active.bytes as f32 / active.total as f32 };
    let fraction = fraction.clamp(0.0, 1.0);
    let ink = if active.stopping { kit().c.text_faint } else { kit().c.bg_accent };
    let cancel = ghost("Cancel")
        .disabled(active.finalizing || active.stopping)
        .on_press(move |app: &mut App| app.files.cancel(upload))
        .build(kit())
        .key(if upload { "upload-cancel" } else { "download-cancel" });
    row()
        .key(format!("transfer-{}", active.id))
        .w_full()
        .gap(space::MD)
        .items_center()
        .child(widgets::icon(if upload { &icons::ARROW_UP } else { &icons::ARROW_DOWN }, 14.0, kit().c.text_accent))
        .child(
            text(format!("{status} {}", active.name))
                .font(theme::text().body)
                .color(kit().c.text_base)
                .truncate()
                .help_when_truncated(active.name.clone())
                .shrink()
                .min_w(0.0),
        )
        .child(el().grow(1.0))
        .child(el().w(120.0).child(Progress::new(Some(fraction)).height(4.0).color(ink).build(kit())))
        .child(small(format!("{}%", (fraction * 100.0).round()), kit().c.text_muted).w(34.0))
        .child(cancel)
}

fn notice_row(message: &str, ok: bool) -> El {
    row()
        .key("file-notice")
        .w_full()
        .gap(space::MD)
        .items_center()
        .child(
            small(message.to_owned(), if ok { kit().c.text_muted } else { theme::red() })
                .truncate()
                .help_when_truncated(message.to_owned())
                .shrink()
                .min_w(0.0),
        )
        .child(el().grow(1.0))
        .child(
            ghost("Dismiss").on_press(|app: &mut App| app.files.notice = None).build(kit()).key("file-notice-dismiss"),
        )
}

/// Every file on the server, in place of the chat while it is open: search
/// by name, uploader or channel, narrow to one channel, pick one to see it.
pub(super) fn library(app: &App, ui: &mut Ui) -> Option<El> {
    let view = app.view.as_ref().filter(|_| app.files.library_open)?;
    let files = &app.files;
    let list = &files.library;
    let mut channels: Vec<_> = files.readable.iter().filter_map(|id| view.channels.get(id)).collect();
    channels.sort_by(|a, b| a.name.cmp(&b.name));

    let search = TextInput::new(&list.query)
        .placeholder("Search files")
        .label("Search files")
        .max_len(60)
        .width(None)
        .on_edit(|app: &mut App| &mut app.files.library.query)
        .on_change(|app: &mut App, _: &mut Tx| app.files.search_changed())
        .build(kit())
        .key("files-search")
        .grow(1.0)
        .min_w(0.0);
    let options = std::iter::once(SelectOption::new("all", "All channels"))
        .chain(channels.iter().map(|ch| SelectOption::new(ch.id.to_string(), ch.name.clone())));
    let current = list.scope.map_or_else(|| "all".to_owned(), |id| id.to_string());
    let scope = Select::options("files-scope", options)
        .current(Some(current.as_str()))
        .width(200.0)
        .on_choose(|app: &mut App, id: &str, _: &mut Tx| app.files.scope_library(id.parse().ok(), &app.net))
        .build(kit(), ui.layer);

    let status = if let Some(error) = &list.error {
        let retry = ghost("Retry").on_press(|app: &mut App| app.files.request_library(&app.net, false));
        Some(
            row()
                .gap(space::MD)
                .items_center()
                .child(widgets::label(error.clone()).color(theme::red()))
                .child(retry.build(kit()).key("files-retry")),
        )
    } else if list.rows.is_empty() {
        let loading = list.pending.is_some() || list.search_at.is_some();
        let hint = if loading { "Loading files…" } else { "No files match this view" };
        Some(
            row()
                .key("files-hint")
                .gap(space::SM)
                .items_center()
                .py(space::SM)
                .children(loading.then(|| Spinner::new().build(kit())))
                .child(widgets::muted(hint)),
        )
    } else {
        None
    };

    let mut grouped = HashMap::<ChannelId, Vec<&ChannelFile>>::new();
    for file in &list.rows {
        grouped.entry(file.channel).or_default().push(file);
    }
    let groups = channels.iter().filter_map(|channel| {
        let rows = grouped.get(&channel.id)?;
        Some(
            col()
                .key(format!("files-group-{}", channel.id))
                .w_full()
                .gap(space::XXS)
                .child(
                    text(channel.name.clone())
                        .font(theme::text().strong)
                        .color(kit().c.text_muted)
                        .px(space::SM)
                        .pt(space::LG)
                        .pb(space::XS),
                )
                .children(rows.iter().map(|file| file_row(files, file, true))),
        )
    });
    let more = list.next.is_some().then(|| {
        widgets::secondary("Load more")
            .disabled(list.pending.is_some())
            .on_press(|app: &mut App| app.files.request_library(&app.net, true))
            .build(kit())
            .key("files-more")
            .mt(space::MD)
    });

    let top = col()
        .w_full()
        .px(space::XXL)
        .pt(space::SM)
        .pb(space::MD)
        .gap(space::MD)
        .child(widgets::heading("All files"))
        .child(row().w_full().gap(space::MD).items_center().child(search).child(scope));
    let rows = col()
        .key("files-library-rows")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(space::LG)
        .pb(space::XL)
        .scroll(ScrollSpec::default())
        .children(status.map(|status| status.px(space::SM)))
        .children(groups)
        .children(more);
    Some(
        col()
            .key("files-library")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(top)
            .child(rows)
            .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity())),
    )
}

/// The channel's files, in a tray above its chat.
pub(super) fn drawer(app: &App, ui: &mut Ui) -> Option<El> {
    let files = &app.files;
    let view = app.view.as_ref()?;
    if !files.drawer_open || app.tabs[app.active_tab].kind != TabKind::Channel {
        return None;
    }
    let c = &kit().c;
    let channel = files.channel.and_then(|id| view.channels.get(&id));
    let unlock = channel
        .filter(|ch| ch.has_password && !files.reads(ch.id) && view.may_in(ch.id, t7_proto::perms::Perm::Join))
        .map(|ch| {
            let id = ch.id;
            widgets::secondary("Unlock files")
                .on_press(move |app: &mut App| app.join_channel(id))
                .build(kit())
                .key("files-unlock")
        });
    let header = row()
        .w_full()
        .gap(space::SM)
        .items_center()
        .child(text("Channel files").font(theme::text().strong).color(c.text_base).truncate().grow(1.0).min_w(0.0))
        .child(
            widgets::icon_button(&icons::CLOSE, "Close files")
                .on_press(|app: &mut App| app.files.drawer_open = false)
                .build(kit())
                .key("files-drawer-close"),
        );
    let actions = col().items_start().gap(space::XS).children(unlock).child(
        ghost("View all files")
            .on_press(|app: &mut App| app.files.open_library(&app.net))
            .build(kit())
            .key("files-view-all"),
    );
    let list = if files.recent.is_empty() {
        let hint = if files.recent_request.is_some() {
            "Loading files…"
        } else if files.channel.is_some_and(|id| files.reads(id)) {
            "No files shared here yet"
        } else {
            "Files are unavailable in this channel"
        };
        row()
            .key("files-drawer-hint")
            .w_full()
            .gap(space::SM)
            .items_center()
            .children(files.recent_request.is_some().then(|| Spinner::new().build(kit())))
            .child(widgets::muted(hint).wrap().grow(1.0).min_w(0.0))
    } else {
        col()
            .key("files-drawer-list")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(space::XXS)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(24.0)
            .children(files.recent.iter().map(|file| file_row(files, file, false)))
    };
    let width = ui
        .cx
        .layout("main-pane")
        .map_or(DRAWER_W.1, |[_, _, w, _]| (w * DRAWER_SHARE_OF_PANE).clamp(DRAWER_W.0, DRAWER_W.1));
    let drawer = col()
        .key("files-drawer")
        .w(width)
        .h_full()
        .min_h(0.0)
        .padding(space::LG)
        .gap(space::SM)
        .border_sides([0.0, 0.0, 0.0, 1.0], c.border_muted)
        .child(header)
        .children(channel.map(|ch| small(ch.name.clone(), c.text_muted).truncate().w_full()))
        .child(actions)
        .child(list)
        .transition(Transition::offset(8.0, 0.0).combined(Transition::opacity()));
    Some(drawer)
}

/// A file post's attachment in the chat: its picture, a video's player
/// tile, or a document's tile. The chat log places it under the post.
pub(super) fn attachment(app: &App, _ui: &mut Ui, file: &ChannelFile) -> El {
    let files = &app.files;
    let a = &file.attachment;
    let preview = files.file_preview(file, ImageSize::Thumbnail);
    let body = if video_suffix(&a.name).is_some() {
        let poster = match preview {
            Some(Preview::Ready(pixels)) => Some(pixels),
            _ => None,
        };
        video_tile(files, file, poster)
    } else if let Some(Preview::Ready(pixels)) = preview {
        chat_picture(files, file, pixels)
    } else {
        let detail = match preview {
            Some(Preview::Loading) => "Loading image…".to_owned(),
            Some(Preview::Failed) => format!("Preview unavailable · {}", size_label(a.size)),
            _ => size_label(a.size),
        };
        document_tile(file, detail)
    };
    let id = a.key.id;
    let shown = key::file(file);
    let body = body.key(shown.clone()).transition(arrive()).on_mount(move |app: &mut App, tx: &mut Tx| {
        if app.files.scroll_to == Some(id) {
            app.files.scroll_to = None;
            tx.scroll_into_view(shown.clone());
        }
    });
    wants_picture(body, file, ImageSize::Thumbnail)
}

/// A picture in the chat. While its details are open it stands aside as an
/// empty frame, so the picture itself can grow into the dialog and back.
fn chat_picture(files: &Files, file: &ChannelFile, pixels: &Pixels) -> El {
    let frame = picture(pixels, CHAT_IMAGE);
    if files.detail_id() == Some(file.attachment.key.id) {
        return frame.pixels_fit(pixels, SurfaceFit::Fill).opacity(0.0).fill(kit().c.layer_01);
    }
    let name = &file.attachment.name;
    opens(frame.matched(flight(file)).cursor(rune::Cursor::ZoomIn).help(name.clone()), file)
        .cursor(rune::Cursor::ZoomIn)
        .hover_scale(1.01)
}

/// A document in the chat: its kind, name and size.
fn document_tile(file: &ChannelFile, detail: String) -> El {
    let a = &file.attachment;
    let tile = row()
        .w_full()
        .max_w(TILE_W)
        .h(46.0)
        .px(space::MD)
        .gap(space::MD)
        .items_center()
        .radius(CARD_RADIUS)
        .fill(kit().c.layer_01)
        .hover_fill(kit().c.layer_02)
        .help(a.name.clone())
        .child(widgets::icon(&icons::FILE, 20.0, kit().c.text_accent))
        .child(name_over(&a.name, detail));
    opens(tile, file)
}

/// A video in the chat: its poster where there is one, a play button that
/// opens it in the system's player, and a footer that opens its details.
fn video_tile(files: &Files, file: &ChannelFile, poster: Option<&Pixels>) -> El {
    let a = &file.attachment;
    let available = files.downloading.is_none() && !files.dialog;
    let ink = if available { kit().c.text_base } else { kit().c.text_faint };
    let mut play = el()
        .key("play")
        .size(42.0, 42.0)
        .radius(21.0)
        .fill(kit().c.page)
        .center()
        .role("button")
        .label(format!("Play {}", a.name))
        .child(widgets::icon(&icons::PLAY, 14.0, ink));
    if available {
        let video = file.clone();
        play = play
            .hover_fill(kit().c.bg_accent)
            .press_scale(0.94)
            .cursor(rune::Cursor::Pointer)
            .help("Play in your video player")
            .on_press(move |app: &mut App| app.files.play(&video, &app.net));
    }
    let mut screen = el().key("screen").w_full().h(TILE_W * 9.0 / 16.0 - 32.0).fill(kit().c.layer_02).center();
    if let Some(pixels) = poster {
        screen = screen.pixels_fit(pixels, SurfaceFit::Fit);
    }
    let footer = row()
        .key("details")
        .w_full()
        .h(32.0)
        .px(space::MD)
        .gap(space::MD)
        .items_center()
        .hover_fill(kit().c.layer_02)
        .help("File details")
        .child(
            text(a.name.clone())
                .font(theme::text().strong)
                .color(kit().c.text_base)
                .truncate()
                .help_when_truncated(a.name.clone())
                .shrink()
                .min_w(0.0),
        )
        .child(el().grow(1.0))
        .child(small(size_label(a.size), kit().c.text_muted));
    let footer = opens(footer, file).label(format!("File details for {}", a.name));
    col()
        .w_full()
        .max_w(TILE_W)
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .fill(kit().c.layer_01)
        .child(screen.child(play))
        .child(footer)
}

/// A picture linked in a message, under it: the link, then the picture
/// once it loads (two at a time across the app).
pub(super) fn linked_image(app: &App, _ui: &mut Ui, url: &Uri) -> El {
    let key = PreviewKey::Link(url.clone());
    let shown = match app.files.preview(&key) {
        Some(Preview::Ready(pixels)) => Some(picture(pixels, LINK_IMAGE).transition(Transition::opacity())),
        Some(Preview::Loading) => Some(small("Loading image…", kit().c.text_muted)),
        Some(Preview::Failed) => Some(small("Image preview unavailable", kit().c.text_muted)),
        Some(Preview::NotImage | Preview::Evicted) | None => None,
    };
    let want = Want::Link(url.clone());
    col()
        .key(format!("linked-{url}"))
        .gap(space::XS)
        .items_start()
        .on_visible(move |app: &mut App, on: bool, _: &mut Tx| app.files.seen(want.clone(), on))
        .child(Link::new(url.host().unwrap_or("Open original")).href(url.to_string()).build(kit()))
        .children(shown)
}

/// The files attached to the message being written, for above the
/// composer's field: pictures as tiles, other files as rows.
pub(super) fn staged(app: &App, _ui: &mut Ui) -> Option<El> {
    let files = &app.files;
    if files.staged.is_empty() {
        return None;
    }
    let tiles: Vec<El> = files
        .staged
        .iter()
        .enumerate()
        .filter_map(|(i, file)| file.thumbnail.as_ref().map(|pixels| staged_tile(i, file, pixels)))
        .collect();
    let rows = files.staged.iter().enumerate().filter(|(_, file)| file.thumbnail.is_none()).map(|(i, file)| {
        row()
            .key(format!("staged-{i}"))
            .w_full()
            .gap(space::MD)
            .items_center()
            .px(space::SM)
            .py(space::XS)
            .radius(RADIUS)
            .fill(kit().c.layer_02)
            .child(widgets::icon(&icons::FILE, 16.0, kit().c.text_accent))
            .child(name_over(&file.name, size_label(file.size)))
            .child(
                ghost("Remove")
                    .on_press(move |app: &mut App| app.files.unstage(i))
                    .build(kit())
                    .key(format!("staged-{i}-remove")),
            )
            .transition(arrive())
    });
    Some(
        col()
            .key("staged-files")
            .w_full()
            .gap(space::SM)
            .children((!tiles.is_empty()).then(|| row().gap(space::SM).children(tiles)))
            .children(rows),
    )
}

fn staged_tile(i: usize, file: &Staged, pixels: &Pixels) -> El {
    let preparing = matches!(file.source, DraftSource::Preparing(_));
    let detail = if preparing { "Preparing image…".to_owned() } else { size_label(file.size) };
    let remove = el()
        .key(format!("staged-{i}-remove"))
        .size(20.0, 20.0)
        .radius(10.0)
        .fill(Color::BLACK.alpha(0.76))
        .hover_fill(kit().c.layer_03)
        .center()
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(format!("Remove {}", file.name))
        .help("Remove image")
        .on_press(move |app: &mut App| app.files.unstage(i))
        .child(widgets::icon(&icons::CLOSE, 11.0, theme::on_accent()));
    col()
        .key(format!("staged-{i}"))
        .size(STAGED_TILE, STAGED_TILE)
        .radius(RADIUS)
        .fill(kit().c.layer_03)
        .pixels_fit(pixels, SurfaceFit::Fill)
        .items_end()
        .padding(space::XS)
        .help(format!("{}\n{detail}", file.name))
        .opacity(if preparing { 0.6 } else { 1.0 })
        .child(remove)
        .transition(Transition::scale(0.92).combined(Transition::opacity()))
}

/// One file, large, with what can be done to it: save it, show its post,
/// edit its name and message, delete it.
pub(super) fn file_detail(app: &App, ui: &mut Ui) {
    let (Some(file), Some(view)) = (&app.files.detail, &app.view) else { return };
    if let Some(editing) = app.editing.as_ref().filter(|_| app.files.editing_detail(app.editing.as_ref())) {
        return edit_detail(editing, ui);
    }
    let files = &app.files;
    let a = &file.attachment;
    let kind = DialogKind::FileDetail;
    let here = view.my_channel() == Some(file.channel);
    let channel = view.channels.get(&file.channel).map_or("Channel", |ch| ch.name.as_str());
    let rights = Rights::of_file(view, file);
    let (window_w, window_h) = ui.cx.window_size();
    let wide = if image_preview::is_image_name(&a.name) { 960.0 } else { kind.width() };
    let width = wide.min(window_w - 48.0).max(1.0);

    let edit = rights.edit.then(|| {
        let target = file.clone();
        widgets::icon_button(&icons::EDIT, "Edit file")
            .on_press(move |app: &mut App| app.act_on_post(PostAction::Edit(Owned::File(target.clone()))))
            .build(kit())
            .key("file-detail-edit")
    });
    let delete = rights.delete.then(|| {
        let target = file.clone();
        widgets::icon_button(&icons::TRASH, "Delete file")
            .variant(IconButtonVariant::GhostDanger)
            .on_press(move |app: &mut App| {
                app.act_on_post(PostAction::Delete(Owned::File(target.clone())));
                app.close_file_detail();
            })
            .build(kit())
            .key("file-detail-delete")
    });

    let caption = (!a.caption.is_empty()).then(|| widgets::label(a.caption.clone()).wrap());
    let meta = col()
        .gap(space::XXS)
        .child(small(format!("{} · {channel}", size_label(a.size)), kit().c.text_muted))
        .child(small(format!("Uploaded by {} · {}", a.nickname, posted_date(file)), kit().c.text_muted));
    let body =
        col().w_full().gap(space::MD).children(detail_picture(files, file, window_h)).children(caption).child(meta);

    let save = {
        let target = file.clone();
        widgets::primary("Save file…")
            .disabled(files.dialog || files.downloading.is_some())
            .on_press(move |app: &mut App, tx: &mut Tx| {
                app.files.save(tx, target.clone());
                app.close_file_detail();
            })
            .build(kit())
            .key("file-detail-save")
    };
    let jump = {
        let target = file.clone();
        let shown = key::file(file);
        widgets::secondary(if here { "Show in chat" } else { "Join and show in chat" })
            .on_press(move |app: &mut App, tx: &mut Tx| {
                app.show_in_chat(target.clone());
                tx.scroll_into_view(shown.clone());
            })
            .build(kit())
            .key("file-detail-show")
    };
    widgets::dialog(kind, &a.name)
        .width(width)
        .header_actions(edit.into_iter().chain(delete))
        .child(body)
        .footer(widgets::footer([jump, save]))
        .build(kit(), ui.layer);
}

/// The detail's picture: the full one once it loads, the chat's thumbnail
/// grown to its place until then. `None` for files without a picture.
fn detail_picture(files: &Files, file: &ChannelFile, window_h: f32) -> Option<El> {
    let bounds = (f32::INFINITY, (window_h - 240.0).max(120.0));
    let expanded = files.file_preview(file, ImageSize::Expanded);
    let shown = match (expanded, files.file_preview(file, ImageSize::Thumbnail)) {
        (Some(Preview::Ready(pixels)), _) => picture(pixels, bounds).matched(flight(file)),
        (Some(Preview::Failed), _) => small("Image preview unavailable", kit().c.text_muted),
        _ if preview_target(file, ImageSize::Expanded).is_none() => return None,
        (_, Some(Preview::Ready(pixels))) => {
            let (w, h) = pixels.size();
            let ratio = w.max(1) as f32 / h.max(1) as f32;
            el().aspect_fit(ratio)
                .max_h(bounds.1)
                .radius(RADIUS)
                .pixels_fit(pixels, SurfaceFit::Fill)
                .matched(flight(file))
        }
        _ => el().w_full().h(200.0_f32.min(bounds.1)).radius(RADIUS).fill(kit().c.layer_01).center().child(
            row()
                .gap(space::SM)
                .items_center()
                .child(Spinner::new().build(kit()))
                .child(small("Loading image…", kit().c.text_muted)),
        ),
    };
    let place = col().key("file-detail-picture").w_full().items_center().child(shown);
    Some(wants_picture(place, file, ImageSize::Expanded))
}

/// The detail of a file being edited: its name and its message.
fn edit_detail(editing: &Editing, ui: &mut Ui) {
    let kind = DialogKind::FileDetail;
    let (window_w, _) = ui.cx.window_size();
    let valid = valid_name(&editing.name.text);
    let name = TextInput::new(&editing.name)
        .label("Name")
        .max_len(files::NAME_BYTES)
        .width(None)
        .invalid(!valid)
        .on_edit_opt(|app: &mut App| app.editing.as_mut().map(|editing| &mut editing.name))
        .on_submit(|app: &mut App, _: &mut Tx| app.save_edit())
        .build(kit())
        .key(EDITOR_NAME)
        .on_mount(|app: &mut App, tx: &mut Tx| {
            if app.editing.as_mut().is_some_and(|editing| std::mem::take(&mut editing.focus)) {
                tx.focus(EDITOR_NAME, false);
            }
        });
    let warning = (!valid).then(|| small("That file name is not supported", theme::red()));
    let message = TextArea::new(&editing.text)
        .placeholder("Optional")
        .label("Message")
        .max_len(t7_proto::MAX_TEXT_LEN)
        .width(None)
        .auto_grow(3, 8)
        .return_inserts_newline(true)
        .on_edit_opt(|app: &mut App| app.editing.as_mut().map(|editing| &mut editing.text))
        .on_submit(|app: &mut App, _: &mut Tx| app.save_edit())
        .build(kit())
        .key(EDITOR);
    let fields = col()
        .w_full()
        .gap(space::LG)
        // Escape, wherever focus is, leaves the edit for the file behind it.
        // It is heard here before the dialog's own close, which a click
        // outside also sends.
        .on_escape(move |app: &mut App, _: &mut Tx| app.dismiss(kind))
        .child(col().w_full().gap(space::XS).child(widgets::field("Name", name)).children(warning))
        .child(widgets::field("Message", message));
    widgets::dialog(kind, "Edit file")
        .description("Everyone who can see the channel's files sees the change.")
        .width(kind.width().min(window_w - 48.0).max(1.0))
        // A click on the dimmed window closes the file too. No close
        // button: Cancel is it.
        .close_button(false)
        .on_close(|app: &mut App| app.close_file_detail())
        .child(fields)
        .footer(widgets::footer([widgets::cancel(kind), widgets::submit(kind, "Save", editing.ready())]))
        .build(kit(), ui.layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::harness::{self, DT, LARGE, Rt, click, settle};
    use t7_proto::{Identity, files::Attachment};

    /// A file `name` posted by Marta in `channel`.
    fn posted(channel: ChannelId, n: u8, name: &str) -> ChannelFile {
        ChannelFile {
            channel,
            attachment: Attachment {
                key: Cursor { posted_ms: 1_700_000_000_000 + u64::from(n), id: [n; 16] },
                author: Identity([1; 32]),
                nickname: "Marta".into(),
                name: name.into(),
                size: 106_500,
                caption: "Here’s the channel layout.".into(),
            },
        }
    }

    /// Connected, in Games, where this client may read and post files.
    fn with_files() -> (App, ChannelId) {
        let mut app = harness::connected();
        let channel = app.view.as_ref().and_then(ServerView::my_channel).expect("in a channel");
        app.file_event(Event::Ready { limit: GB, key: [0; 32] });
        app.file_event(Event::Access { readable: vec![channel], can_post_here: true });
        app.files_joined(channel);
        (app, channel)
    }

    /// Frames until `done`, pumping the app as the shell's poll does.
    fn until(rt: &mut Rt, done: impl Fn(&App) -> bool) {
        let started = Instant::now();
        while !done(&rt.state) {
            assert!(started.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(5));
            rt.update(|app: &mut App, _| {
                app.poll_file_workers();
            });
            rt.frame(DT);
        }
        settle(rt);
    }

    fn rect(rt: &Rt, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("no element keyed {key}"))
            .rect
    }

    fn filled(w: usize, h: usize, rgb: [u8; 3]) -> Image {
        Image { size: [w, h], pixels: vec![[rgb[0], rgb[1], rgb[2], 255]; w * h] }
    }

    #[test]
    fn pasted_images_wait_above_the_message_until_removed() {
        let (app, _) = with_files();
        let mut rt = harness::runtime(app, LARGE);
        settle(&mut rt);
        let wake = rt.state.wake.clone();
        rt.state.files.paste(&wake, filled(640, 240, [21, 215, 93]));
        rt.state.files.paste(&wake, filled(80, 240, [38, 102, 212]));
        assert!(rt.state.files.preparing_image(), "a pasted image is prepared off the UI thread");
        until(&mut rt, |app| !app.files.preparing_image());
        assert!(rt.state.files.staged.iter().all(|file| file.size > 0), "both are ready to send");

        let (first, second) = (rect(&rt, "staged-0"), rect(&rt, "staged-1"));
        let composer = rect(&rt, super::super::shortcuts::COMPOSER);
        assert!(first[1] + first[3] <= composer[1] + 0.5, "staged above the message: {first:?} {composer:?}");
        assert!(second[0] >= first[0] + first[2], "the tiles sit side by side: {first:?} {second:?}");
        assert!((first[1] - second[1]).abs() < 1.0);

        click(&mut rt, "staged-0-remove");
        settle(&mut rt);
        assert!(rt.state.files.has_staged());
        assert_eq!(rt.state.files.staged.len(), 1);
        click(&mut rt, "staged-0-remove");
        settle(&mut rt);
        assert!(!rt.state.files.has_staged());
    }

    #[test]
    fn picking_a_file_in_the_library_shows_its_post() {
        let (mut app, channel) = with_files();
        let file = posted(channel, 7, "channel-layout.png");
        app.files.open_library(&app.net);
        let (request, _) = app.files.library.pending.expect("asked for the first page");
        app.file_event(Event::Page { request, files: vec![file.clone()], next: None });
        app.active_tab = 0;
        let mut rt = harness::runtime(app, LARGE);
        settle(&mut rt);
        assert!(harness::shows(&rt, "channel-layout.png"));
        assert!(!rt.state.tabs[1].lines.iter().any(|line| matches!(&line.kind, LineKind::File(f) if *f == file)));

        click(&mut rt, &key::file(&file));
        settle(&mut rt);
        assert_eq!(rt.state.files.detail.as_ref(), Some(&file));
        click(&mut rt, "file-detail-show");
        settle(&mut rt);

        let app = &rt.state;
        assert!(!app.files.library_open && app.files.detail.is_none());
        assert_eq!(app.active_tab, 1, "the channel's tab");
        assert!(app.tabs[1].lines.iter().any(|line| matches!(&line.kind, LineKind::File(f) if *f == file)));
        let scrolling = app.files.scroll_to == Some(file.attachment.key.id);
        assert!(
            scrolling || rt.find(&key::file(&file)).is_some(),
            "the post is on screen, or scrolls there once shown"
        );
    }

    #[test]
    fn the_system_dialogs_attach_files_and_choose_where_one_is_saved() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let paths: Vec<PathBuf> = ["notes.pdf", "clip.mp4"].map(|name| dir.path().join(name)).into();
        for path in &paths {
            std::fs::write(path, b"t7").expect("write");
        }
        let (mut app, channel) = with_files();
        let file = posted(channel, 9, "channel-layout.png");
        app.files.open_detail(file.clone());
        let mut rt = harness::runtime(app, LARGE);
        settle(&mut rt);

        click(&mut rt, "file-detail-save");
        let (_, options) = rt.file_dialog().expect("the save dialog is open");
        assert_eq!(options.file_name.as_deref(), Some("channel-layout.png"));
        let target = dir.path().join("saved.png");
        rt.resolve_file_dialog(Some(target)).expect("answered");
        settle(&mut rt);
        let downloading = rt.state.files.downloading.as_ref().expect("the download started");
        assert_eq!(downloading.name, "channel-layout.png");
        assert!(rt.state.files.detail.is_none());

        click(&mut rt, "files-attach");
        assert!(rt.file_dialog_multiple(), "several files at once");
        rt.resolve_file_dialog_files(Some(paths)).expect("answered");
        settle(&mut rt);
        let staged: Vec<_> = rt.state.files.staged.iter().map(|file| (file.name.as_str(), file.size)).collect();
        assert_eq!(staged, [("notes.pdf", 2), ("clip.mp4", 2)]);
        assert!(!rt.state.files.dialog);
    }

    /// Your channel's files in the library, as pages and posts come in.
    #[test]
    fn the_library_stays_in_order_and_takes_what_its_search_and_channel_allow() {
        const OTHER: ChannelId = 1;
        let (mut app, here) = with_files();
        app.file_event(Event::Access { readable: vec![OTHER, here], can_post_here: true });
        let asked = |rt: &Rt| {
            harness::sent(rt).into_iter().rev().find_map(|said| match said {
                C2S::Files(Command::List { request, channel, before, query }) => {
                    Some((request, channel, before, query))
                }
                _ => None,
            })
        };
        let mut rt = harness::runtime(app, (1100.0, 1400.0));
        settle(&mut rt);
        click(&mut rt, "files-all");
        settle(&mut rt);
        harness::sent(&rt);
        rt.update(move |app: &mut App, _| app.files.scope_library(Some(here), &app.net));
        click(&mut rt, "files-search");
        harness::type_text(&mut rt, "MARTA");
        let started = Instant::now();
        let (request, channel, before, query) = loop {
            assert!(started.elapsed() < Duration::from_secs(10), "it never searched");
            std::thread::sleep(Duration::from_millis(20));
            rt.update(|app: &mut App, _| {
                app.poll_file_workers();
            });
            rt.frame(DT);
            if let Some(list) = asked(&rt).filter(|(.., query)| !query.is_empty()) {
                break list;
            }
        };
        assert_eq!((channel, before, query.as_str()), (Some(here), None, "MARTA"));

        // The names on screen, from the top.
        let listed = |rt: &Rt| {
            let mut rows: Vec<(f32, u8)> =
                (0..=60).filter_map(|n| Some((rt.find(&key::file(&posted(here, n, "")))?.1, n))).collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            rows.into_iter().map(|(_, n)| n).collect::<Vec<_>>()
        };
        let tell = |rt: &mut Rt, event: Event| {
            rt.update(move |app: &mut App, _| app.file_event(event));
            settle(rt);
        };
        let page = |numbers: &[u8]| numbers.iter().map(|&n| posted(here, n, "a.png")).collect::<Vec<_>>();
        let next = Some(posted(here, 10, "").attachment.key);
        tell(&mut rt, Event::Page { request: request + 100, files: page(&[60]), next: None });
        assert!(listed(&rt).is_empty(), "an answer to another question");
        tell(&mut rt, Event::Page { request, files: page(&[30, 20, 10]), next });
        assert_eq!(listed(&rt), [30, 20, 10]);

        for file in [posted(here, 50, "a.png"), posted(here, 50, "a.png"), posted(here, 25, "delayed.png")] {
            tell(&mut rt, Event::Posted(file));
        }
        let mut by_another = posted(here, 51, "a.png");
        by_another.attachment.nickname = "Kenji".into();
        tell(&mut rt, Event::Posted(by_another));
        tell(&mut rt, Event::Posted(posted(OTHER, 52, "a.png")));
        assert_eq!(listed(&rt), [50, 30, 25, 20, 10], "each once, newest first, only what was searched for");
        assert!(rt.find(&key::file(&posted(OTHER, 52, ""))).is_none(), "nor another channel's");

        click(&mut rt, "files-more");
        let (request, _, before, _) = asked(&rt).expect("the next page");
        assert_eq!(before, next, "live posts don't move where the next page starts");
        tell(&mut rt, Event::Page { request, files: page(&[10, 5]), next: None });
        assert_eq!(listed(&rt), [50, 30, 25, 20, 10, 5]);
        assert!(rt.find("files-more").is_none(), "that was the last page");
    }

    /// While a file is being edited, Escape leaves only the edit, and a click
    /// on the dimmed window around it closes the file as well.
    #[test]
    fn a_click_outside_the_file_edit_closes_the_file() {
        let editing = || {
            let mut app = harness::attachment_thread();
            let file = harness::shared_file(&app);
            app.files.open_detail(file.clone());
            app.editing = Some(Editing::new(Owned::File(file)));
            let mut rt = harness::runtime(app, harness::FILES);
            settle(&mut rt);
            rt
        };
        let mut rt = editing();
        harness::press(&mut rt, rune::Key::Escape, rune::Mods::NONE);
        assert!(rt.state.editing.is_none(), "Escape leaves the edit");
        assert!(rt.state.files.detail.is_some(), "and goes back to the file");

        let mut rt = editing();
        let (x, y) = (8.0, 300.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.frame(DT);
        rt.pointer_up(x, y);
        rt.frame(DT);
        assert!(rt.state.editing.is_none(), "a click outside leaves the edit");
        assert!(rt.state.files.detail.is_none(), "and closes the file");
    }

    #[test]
    fn the_channel_files_sit_beside_the_chat() {
        let mut app = harness::attachment_thread();
        app.files.seed_recent(&[harness::shared_file(&app)]);
        app.files.drawer_open = true;
        let mut rt = harness::runtime(app, LARGE);
        settle(&mut rt);
        let drawer = rect(&rt, "files-drawer");
        assert!((174.0..=246.0).contains(&drawer[2]), "a third of the pane: {drawer:?}");
        for part in ["chat-log", "composer-area"] {
            let [x, y, w, h] = rect(&rt, part);
            assert!(x + w <= drawer[0] + 0.5, "{part} ends where the files begin: {:?} {drawer:?}", [x, y, w, h]);
            assert!(y < drawer[1] + drawer[3] && drawer[1] < y + h, "{part} sits beside the files");
        }
    }

    #[test]
    fn file_limits_parse_format_and_reject_overflow() {
        assert_eq!(limit_from_gb("2"), Some(2_000_000_000));
        assert_eq!(limit_from_gb(" 2.5 "), Some(2_500_000_000));
        assert_eq!(limit_from_gb(".05"), Some(50_000_000));
        assert_eq!(limit_from_gb("0.000000001"), Some(1));
        assert_eq!(limit_from_gb("9223372036.854775807"), Some(MAX_LIMIT));

        for invalid in
            ["", ".", "0", "0.0", "-1", "1.+5", "1.2.3", "0.0000000001", "9223372036.854775808", "99999999999"]
        {
            assert_eq!(limit_from_gb(invalid), None, "{invalid:?} should be rejected");
        }

        assert_eq!(limit_in_gb(2_000_000_000), "2");
        assert_eq!(limit_in_gb(2_500_000_000), "2.5");
        assert_eq!(limit_in_gb(50_000_000), "0.05");
        assert_eq!(limit_in_gb(1), "0.000000001");
        assert_eq!(limit_in_gb(MAX_LIMIT), "9223372036.854775807");

        for bytes in [1, 50_000_000, 123_456_789, 2_500_000_000, MAX_LIMIT] {
            assert_eq!(limit_from_gb(&limit_in_gb(bytes)), Some(bytes));
        }
    }
}
