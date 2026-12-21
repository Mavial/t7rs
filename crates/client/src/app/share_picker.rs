//! What there is to share: screens, and apps with their windows, gathered off
//! the UI thread.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::screen::{PickerSources, SourceInfo};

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

impl Picker {
    /// Starts gathering the sources on their own thread.
    pub(super) fn open(wake: crate::Wake, load: fn() -> PickerSources) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if tx.send(load()).is_ok() {
                wake();
            }
        });
        Self::Loading(rx)
    }

    /// True when the sources arrived, or gathering them failed.
    pub(super) fn poll_arrived(&mut self) -> bool {
        let Self::Loading(rx) = self else { return false };
        match rx.try_recv() {
            Ok(sources) => {
                let apps = sources
                    .apps
                    .into_iter()
                    .map(|app| AppRow {
                        icon: app.icon.map(|image| image.to_pixels()),
                        name: app.name,
                        windows: app.windows,
                        expanded: false,
                    })
                    .collect();
                *self = Self::Ready { screens: sources.screens, apps };
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                *self = Self::Failed;
                true
            }
        }
    }
}
