use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::{El, FileDialogFilesResult, FileDialogOptions, FileDialogResult, Tx, col, el};
use t7_proto::files::{self, ChannelFile, Command, Cursor, Event, FileId, GB, MAX_LIMIT, valid_name};
use t7_proto::model::ServerView;
use t7_proto::{C2S, ChannelId};
use ureq::http::Uri;

use super::App;
use super::chat::{Line, LineKind};
use super::posts::Editing;
use super::root::{DialogKind, Ui};
use super::widgets;
use crate::file_transfer::{self, Cancel, Download, Operation, Outcome, Source, Task, Update};
use crate::image_preview;
use crate::image_preview::ImageSize;
use crate::net::Net;
use crate::rgba::Image;
use crate::theme::space;

const MAX_STAGED: usize = 4;
const MAX_TEXTURES: usize = 16;
const MAX_PREVIEW_ENTRIES: usize = 2048;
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
    thumbnail: Option<rune::Pixels>,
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
    Ready(rune::Pixels),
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
    pub(super) fn seed_thumbnail(&mut self, file: &ChannelFile, picture: rune::Pixels) {
        self.track_image(
            PreviewKey::File(file.channel, file.attachment.key.id, ImageSize::Thumbnail),
            Preview::Ready(picture),
        );
    }

    #[cfg(test)]
    pub(super) fn open_detail(&mut self, file: ChannelFile) {
        self.detail = Some(file);
    }

    #[cfg(test)]
    pub(super) fn linked_preview_ready(&self, url: &Uri) -> bool {
        matches!(self.previews.get(&PreviewKey::Link(url.clone())), Some((_, Preview::Ready(_))))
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

    /// True when a file worker finished something.
    pub(super) fn poll_file_workers(&mut self) -> bool {
        let (changed, next) = self.files.poll_workers(&self.net);
        if let Some(delay) = next {
            self.wake_after(delay);
        }
        changed
    }

    pub(super) fn close_file_detail(&mut self) {
        if let Some(file) = self.files.detail.take() {
            self.files.previews.remove(&PreviewKey::File(file.channel, file.attachment.key.id, ImageSize::Expanded));
            if self.editing.as_ref().is_some_and(|editing| editing.target.is_file(file.attachment.key.id)) {
                self.editing = None;
            }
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

/// The file buttons at the right of the pane header. U2 stub; S3 draws them.
pub(super) fn header_tools(_app: &App, _ui: &mut Ui) -> El {
    el().padding(space::MD).child(widgets::stub("File tools (S3)"))
}

/// Uploads and downloads in progress. U2 stub; S3 draws them.
pub(super) fn transfers(_app: &App, _ui: &mut Ui) -> El {
    el().w_full().px(space::MD).child(widgets::stub("Transfers (S3)"))
}

/// Every file on the server, in place of the chat while it is open. U2 stub; S3 draws it.
pub(super) fn library(app: &App, _ui: &mut Ui) -> Option<El> {
    let shown = app.files.library_open && app.view.is_some();
    shown.then(|| col().grow(1.0).min_h(0.0).padding(space::MD).child(widgets::stub("Library (S3)")))
}

/// The channel's files above its chat. U2 stub; S3 draws it.
pub(super) fn drawer(app: &App, _ui: &mut Ui) -> Option<El> {
    let shown = app.files.drawer_open && app.view.is_some();
    shown.then(|| el().w_full().px(space::MD).child(widgets::stub("Files drawer (S3)")))
}

/// One file, large, with what can be done to it. U2 stub; S3 draws it.
pub(super) fn file_detail(app: &App, ui: &mut Ui) {
    let editing = app.files.editing_detail(app.editing.as_ref());
    let (title, submit) = if editing { ("Edit file", Some("Save")) } else { ("File", None) };
    widgets::stub_dialog(DialogKind::FileDetail, title, submit, ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use t7_proto::{Identity, files::Attachment};

    #[test]
    fn a_live_post_keeps_older_pages_and_the_next_cursor() {
        let make = |n: u8, channel| ChannelFile {
            channel,
            attachment: Attachment {
                key: Cursor { posted_ms: u64::from(n), id: [n; 16] },
                author: Identity([0; 32]),
                nickname: "Mira".into(),
                name: format!("{n}.png"),
                size: 1,
                caption: String::new(),
            },
        };
        let rows: Vec<_> = (2..=49).rev().map(|n| make(n, 1)).collect();
        let next = rows.last().map(|f| f.attachment.key);
        let mut lib = Library { rows, next, scope: Some(1), query: rune::TextEdit::new("MIRA"), ..Default::default() };
        let post = make(50, 1);
        lib.posted(&post, "Lobby");
        lib.posted(&post, "Lobby");
        lib.posted(&make(50, 2), "Studio");
        assert_eq!(lib.rows.len(), 49);
        assert_eq!(lib.rows[0], post);
        assert_eq!(lib.next, next);

        let delayed = make(1, 1);
        lib.posted(&delayed, "Lobby");
        lib.insert(delayed.clone());
        lib.insert(make(0, 1));
        assert_eq!(lib.rows.len(), 51);
        assert_eq!(lib.rows[49], delayed);
        assert_eq!(lib.rows[50].attachment.key.posted_ms, 0);
    }
}
