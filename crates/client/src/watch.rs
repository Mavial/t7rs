//! Watching shared screens: a decoder thread per stream, and how the Screens
//! window lays the streams out and reads its keys.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use t7_proto::ClientId;

use crate::bindings::{Action as KeyAction, Bindings, Chord};
use crate::keys::Input;
use crate::net::ScreenSink;
use crate::screen::scale::Area;
use crate::screen::{AccessUnit, Decoder, Picture};

const QUEUE: usize = 4;

const DOUBLE_CLICK: Duration = Duration::from_millis(500);

const CONTROLS_LINGER: Duration = Duration::from_secs(2);

const PAD_PT: f32 = 8.0;
const STRIP_HEIGHT_PT: f32 = 92.0;

#[derive(Default)]
pub struct Frames(Mutex<Slots>);

#[derive(Default)]
struct Slots {
    newest: Option<Picture>,
    spare: Option<Picture>,
}

impl Frames {
    fn put(&self, picture: Picture) -> Option<Picture> {
        let mut slots = self.0.lock().unwrap();
        slots.newest.replace(picture).or_else(|| slots.spare.take())
    }

    fn take_newest(&self, shown: &mut Option<Picture>) -> bool {
        let mut slots = self.0.lock().unwrap();
        let Some(newest) = slots.newest.take() else { return false };
        slots.spare = shown.replace(newest);
        true
    }
}

/// Starts decoding a screen on its own thread. The returned sink goes to the
/// net layer; the thread ends when the sink is dropped.
pub fn start(wake: crate::Wake) -> Result<(Arc<Frames>, ScreenSink), String> {
    let decoder = Decoder::new()?;
    let frames = Arc::new(Frames::default());
    let failed = Arc::new(AtomicBool::new(false));
    let (queue, units) = mpsc::sync_channel(QUEUE);
    std::thread::Builder::new()
        .name("screen decoder".into())
        .spawn({
            let (frames, failed) = (frames.clone(), failed.clone());
            move || decode(&units, decoder, &frames, &failed, &*wake)
        })
        .map_err(|e| format!("screen decoder thread: {e}"))?;
    let sink: ScreenSink = Box::new(move |au| {
        let failed = failed.swap(false, Relaxed);
        queue.try_send(au).is_ok() && !failed
    });
    Ok((frames, sink))
}

fn decode(units: &Receiver<AccessUnit>, mut decoder: Decoder, frames: &Frames, failed: &AtomicBool, wake: &dyn Fn()) {
    while let Ok(au) = units.recv() {
        match decoder.decode(&au) {
            Ok(Some(picture)) => {
                if let Some(old) = frames.put(picture) {
                    decoder.recycle(old);
                }
                wake();
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("screen decode: {e}");
                failed.store(true, Relaxed);
            }
        }
    }
}

pub struct Stream {
    pub sharer: ClientId,
    pub name: String,
    pub frames: Arc<Frames>,
}

pub enum Action {
    Close,
    Stop(ClientId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Grid,
    Focus(ClientId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Button {
    ShowAll,
    Fullscreen,
    Stop,
}

fn fullscreen_action(bindings: &Bindings, event: Input) -> Option<KeyAction> {
    let (chord, false) = Chord::from_press(event)? else { return None };
    [KeyAction::ToggleFullscreen, KeyAction::ExitFullscreen]
        .into_iter()
        .find(|&action| bindings.chord(action) == Some(chord))
}

fn buttons(layout: Layout, count: usize, sharer: ClientId) -> &'static [Button] {
    match layout {
        _ if count == 1 => &[Button::Stop, Button::Fullscreen],
        Layout::Focus(focused) if focused == sharer => &[Button::Stop, Button::Fullscreen, Button::ShowAll],
        Layout::Focus(_) => &[],
        Layout::Grid => &[Button::Stop],
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Strip {
    Shown,
    Hidden,
}

fn arrange(size: (usize, usize), ppp: f32, count: usize, focus: Option<usize>, strip: Strip) -> Vec<Option<Area>> {
    let (width, height) = size;
    if count <= 1 {
        return vec![Some(Area::whole(width, height)); count];
    }
    let px = |points: f32| (points * ppp).round() as usize;
    let (pad, strip_h) = (px(PAD_PT), px(STRIP_HEIGHT_PT));
    let (inner_w, inner_h) = (width.saturating_sub(2 * pad), height.saturating_sub(2 * pad));
    let area = |x, y, width, height| Some(Area { x, y, width, height });
    match focus {
        Some(focused) if strip == Strip::Hidden || inner_h < 3 * strip_h => {
            (0..count).map(|i| if i == focused { area(0, 0, width, height) } else { None }).collect()
        }
        Some(focused) => {
            let others = count - 1;
            let thumb_w = (strip_h * 16 / 9).min(inner_w.saturating_sub(pad * (others - 1)) / others);
            let strip_y = height - pad - strip_h;
            let mut x = pad;
            (0..count)
                .map(|i| {
                    if i == focused {
                        return area(pad, pad, inner_w, inner_h - pad - strip_h);
                    }
                    let at = x;
                    x += thumb_w + pad;
                    area(at, strip_y, thumb_w, strip_h)
                })
                .collect()
        }
        None => {
            let (cols, rows) = (2, count.div_ceil(2));
            let cell_w = inner_w.saturating_sub(pad) / cols;
            let cell_h = inner_h.saturating_sub(pad * (rows - 1)) / rows;
            (0..count)
                .map(|i| {
                    let (row, col) = (i / cols, i % cols);
                    let in_row = (count - row * cols).min(cols);
                    let indent = (inner_w - (in_row * cell_w + (in_row - 1) * pad)) / 2;
                    area(pad + indent + col * (cell_w + pad), pad + row * (cell_h + pad), cell_w, cell_h)
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{Key, Mods};

    #[test]
    fn fullscreen_actions_follow_the_live_profile_bindings() {
        let mut bindings = Bindings::default();
        let mut hold = None;
        let down = |key| Input::Key { key, physical: key, pressed: true, repeat: false, mods: Mods::NONE };
        assert_eq!(fullscreen_action(&bindings, down(Key::F11)), Some(KeyAction::ToggleFullscreen));
        assert_eq!(fullscreen_action(&bindings, down(Key::Escape)), Some(KeyAction::ExitFullscreen));
        let f6 = down(Key::F6);
        let binding = crate::bindings::Binding::Chord(Chord::from_press(f6).unwrap().0);
        bindings.set(KeyAction::ExitFullscreen, &mut hold, Some(binding)).unwrap();
        assert_eq!(fullscreen_action(&bindings, down(Key::Escape)), None);
        assert_eq!(fullscreen_action(&bindings, f6), Some(KeyAction::ExitFullscreen));
    }

    fn area(x: usize, y: usize, width: usize, height: usize) -> Area {
        Area { x, y, width, height }
    }

    #[test]
    fn one_screen_fills_the_window() {
        assert_eq!(arrange((960, 540), 1.0, 1, None, Strip::Shown), [Some(area(0, 0, 960, 540))]);
        assert_eq!(arrange((960, 540), 1.0, 1, Some(0), Strip::Shown), [Some(area(0, 0, 960, 540))]);
    }

    #[test]
    fn two_sit_side_by_side_and_three_or_four_in_two_rows() {
        assert_eq!(
            arrange((960, 540), 1.0, 2, None, Strip::Shown),
            [Some(area(8, 8, 468, 524)), Some(area(484, 8, 468, 524))]
        );
        let three = arrange((960, 540), 1.0, 3, None, Strip::Shown);
        assert_eq!(
            three,
            [Some(area(8, 8, 468, 258)), Some(area(484, 8, 468, 258)), Some(area(246, 274, 468, 258))],
            "last one centered"
        );
        let four = arrange((1920, 1080), 2.0, 4, None, Strip::Shown);
        assert_eq!(four[3], Some(area(968, 548, 936, 516)), "in pixels at 200%");
    }

    #[test]
    fn a_focused_screen_fills_the_window_above_a_strip_of_the_others() {
        let focused = arrange((960, 540), 1.0, 3, Some(1), Strip::Shown);
        assert_eq!(focused, [Some(area(8, 440, 163, 92)), Some(area(8, 8, 944, 424)), Some(area(179, 440, 163, 92))]);
        let full = arrange((1920, 1080), 1.0, 3, Some(2), Strip::Hidden);
        assert_eq!(full, [None, None, Some(area(0, 0, 1920, 1080))], "full screen shows only the focused one");
        let low = arrange((960, 270), 1.0, 2, Some(0), Strip::Shown);
        assert_eq!(low, [Some(area(0, 0, 960, 270)), None], "no room for the strip");
    }

    #[test]
    fn a_new_picture_replaces_the_one_shown() {
        let frames = Frames::default();
        let mut shown = None;
        assert!(!frames.take_newest(&mut shown), "nothing yet");
        frames.put(Picture { width: 1, ..Picture::default() });
        assert!(frames.take_newest(&mut shown));
        assert_eq!(shown.as_ref().map(|p| p.width), Some(1));
        assert!(!frames.take_newest(&mut shown), "already shown");
    }
}
