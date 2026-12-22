//! What there is to share: screens, and apps with their windows, gathered off
//! the UI thread.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use rune::{Cursor, El, SurfaceFit, col, el, row, text};

use super::{App, widgets};
use crate::icons::{self, Icon};
use crate::screen::{PickerSources, Source, SourceInfo};
use crate::theme::{self, RADIUS, kit, space};

pub(super) enum Picker {
    Loading(Receiver<PickerSources>),
    Ready { screens: Vec<SourceInfo>, apps: Vec<AppRow> },
    Failed,
}

pub(super) struct AppRow {
    pub(super) name: String,
    pub(super) windows: Vec<SourceInfo>,
    pub(super) icon: Option<rune::Pixels>,
    /// Whether the row lists its windows.
    pub(super) expanded: bool,
}

/// How long opening the picker waits for the list before it says it is
/// looking: a list that comes this fast shows at once, without the picker
/// jumping from the note to the list.
const PROMPT: Duration = Duration::from_millis(50);

impl Picker {
    /// Starts gathering the sources on their own thread.
    pub(super) fn open(wake: crate::Wake, load: fn() -> PickerSources) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if tx.send(load()).is_ok() {
                wake();
            }
        });
        match rx.recv_timeout(PROMPT) {
            Ok(sources) => Self::ready(sources),
            Err(RecvTimeoutError::Timeout) => Self::Loading(rx),
            Err(RecvTimeoutError::Disconnected) => Self::Failed,
        }
    }

    fn ready(sources: PickerSources) -> Self {
        let apps = (sources.apps.into_iter())
            .map(|app| AppRow {
                icon: app.icon.map(|image| image.to_pixels()),
                name: app.name,
                windows: app.windows,
                expanded: false,
            })
            .collect();
        Self::Ready { screens: sources.screens, apps }
    }

    /// True when the sources arrived, or gathering them failed.
    pub(super) fn poll_arrived(&mut self) -> bool {
        let Self::Loading(rx) = self else { return false };
        *self = match rx.try_recv() {
            Ok(sources) => Self::ready(sources),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Self::Failed,
        };
        true
    }
}

/// The list in the share picker: screens, then apps. An app with one window
/// shares it; one with several opens to list them.
pub(super) fn list(picker: Option<&Picker>) -> El {
    let Some(Picker::Ready { screens, apps }) = picker else {
        let note = match picker {
            Some(Picker::Failed) => "Couldn't list screens and apps. Reopen to try again.",
            _ => "Finding screens and apps…",
        };
        return widgets::muted(note).key("share-picker-note");
    };
    let mut rows = Vec::new();
    if !screens.is_empty() {
        rows.push(widgets::section("Screens"));
        for (i, screen) in screens.iter().enumerate() {
            rows.push(pick(
                source_row(&screen.name, "", Leading::Icon(&icons::SCREEN), None),
                screen.source,
                format!("share-screen-{i}"),
            ));
        }
    }
    rows.push(widgets::section("Apps"));
    if apps.is_empty() {
        rows.push(widgets::hint("Open or restore an app window to share it."));
    }
    for (i, app) in apps.iter().enumerate() {
        let leading = app.icon.as_ref().map_or(Leading::Icon(&icons::WINDOW), Leading::Image);
        let key = format!("share-app-{i}");
        if let [window] = app.windows.as_slice() {
            let title = if window.name == app.name { "" } else { &window.name };
            rows.push(pick(source_row(&app.name, title, leading, None), window.source, key));
            continue;
        }
        let detail = format!("{} windows", app.windows.len());
        rows.push(
            source_row(&app.name, &detail, leading, Some(app.expanded))
                .key(key)
                .on_press(move |app: &mut App| app.expand_share_app(i)),
        );
        if app.expanded {
            for (j, window) in app.windows.iter().enumerate() {
                let row = source_row(&window.name, "", Leading::Indent, None).transition(rune::Transition::opacity());
                rows.push(pick(row, window.source, format!("share-app-{i}-window-{j}")));
            }
        }
    }
    col()
        .key("share-picker-list")
        .w_full()
        .max_h(380.0)
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .children(rows)
}

impl App {
    fn expand_share_app(&mut self, i: usize) {
        if let Some(Picker::Ready { apps, .. }) = &mut self.share_picker
            && let Some(app) = apps.get_mut(i)
        {
            app.expanded = !app.expanded;
        }
    }
}

fn pick(row: El, source: Source, key: String) -> El {
    row.key(key).on_press(move |app: &mut App| app.share(source))
}

enum Leading<'a> {
    Image(&'a rune::Pixels),
    Icon(&'static Icon),
    /// A window under its app, indented past the app's icon.
    Indent,
}

/// One thing to share: its icon, its name and a detail under it, and a
/// chevron on an app that lists its windows.
fn source_row(name: &str, detail: &str, leading: Leading<'_>, expanded: Option<bool>) -> El {
    let c = &kit().c;
    let height = match (&leading, detail.is_empty()) {
        (Leading::Indent, _) => 28.0,
        (_, true) => 32.0,
        (_, false) => 42.0,
    };
    let icon = match leading {
        Leading::Image(image) => el().size(24.0, 24.0).pixels_fit(image, SurfaceFit::Fit),
        Leading::Icon(icon) => el().size(24.0, 24.0).center().child(icons::icon(icon, 20.0, c.text_accent)),
        Leading::Indent => el().size(24.0, 1.0),
    };
    let label = if detail.is_empty() { name.to_owned() } else { format!("{name}\n{detail}") };
    let mut words = col().grow(1.0).min_w(0.0).child(
        text(name.to_owned()).font(theme::text().body).color(c.text_base).truncate().help_when_truncated(label.clone()),
    );
    if !detail.is_empty() {
        words = words.child(
            text(detail.to_owned()).font(theme::text().small).color(c.text_muted).truncate().help_when_truncated(label),
        );
    }
    let chevron = expanded.map(|open| {
        let icon = if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT };
        icons::icon(icon, 12.0, c.text_muted)
    });
    row()
        .w_full()
        .h(height)
        .pl(space::SM)
        .pr(space::MD)
        .gap(space::MD)
        .items_center()
        .radius(RADIUS)
        .hover_fill(c.hover)
        .cursor(Cursor::Pointer)
        .child(icon)
        .child(words)
        .children(chevron)
}
