//! Watching shared screens. A decoder thread per stream hands each picture
//! straight to Rune, which repaints only the window showing it; the Screens
//! window lays out up to four streams and reads its own keys.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver};

use rune::{
    Color, ColorScheme, Cursor, Cx, El, KeyEvent, LineCap, Pixels, PointerEvent, Shape, SharedWindowSpec, SurfaceFit,
    TextStyle, Transition, Tx, WakeKey, WindowHandle, canvas, el, row, text,
};
use rune_kit::{IconButton, IconButtonVariant};
use t7_proto::ClientId;

use crate::app::App;
use crate::bindings::{Action as KeyAction, Bindings, Chord};
use crate::icons::{self, Icon};
use crate::keys::{Input, Key, Mods};
use crate::net::ScreenSink;
use crate::screen::{AccessUnit, Decoder, Picture};
use crate::theme::{self, kit};

const QUEUE: usize = 4;

/// The Screens window's key among the app's windows.
const WINDOW: &str = "screens";
const SIZE: (f32, f32) = (960.0, 540.0);
const MIN_SIZE: (f32, f32) = (480.0, 270.0);

/// How long the controls stay after the pointer last moved, in seconds.
const CONTROLS_LINGER: f64 = 2.0;
const CONTROLS_HIDE: WakeKey = WakeKey::new(0x5c2e_e115);

const PAD: f32 = 8.0;
const STRIP_HEIGHT: f32 = 92.0;

/// The newest picture of one stream, as Rune shows it. The decoder thread
/// replaces it, and only the window showing it repaints.
#[derive(Default)]
pub struct Frames {
    pixels: Pixels,
    /// Set when the first picture or a new size arrives: the window stops
    /// waiting for the screen.
    news: AtomicBool,
}

impl Frames {
    /// Shows `picture`, built in `rgba`, a buffer kept between pictures.
    /// True when it is the first picture or a new size.
    pub(crate) fn show(&self, picture: &Picture, rgba: &mut Vec<u8>) -> bool {
        let (width, height) = (picture.width, picture.height);
        let Some(pixels) = picture.pixels.get(..(width * height) as usize) else { return false };
        rgba.resize(pixels.len() * 4, 0);
        for (out, &pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
            *out = (pixel << 8 | 0xFF).to_be_bytes();
        }
        let resized = self.pixels.size() != (width, height);
        *rgba = self.pixels.replace(width, height, std::mem::take(rgba));
        if resized {
            self.news.store(true, Relaxed);
        }
        resized
    }

    fn arrived(&self) -> bool {
        self.pixels.size() != (0, 0)
    }

    /// True once after the first picture or a new size arrived.
    pub fn take_news(&self) -> bool {
        self.news.swap(false, Relaxed)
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

/// Wakes the UI only when a picture changes what the window lays out; Rune
/// repaints the window showing the rest on its own.
fn decode(units: &Receiver<AccessUnit>, mut decoder: Decoder, frames: &Frames, failed: &AtomicBool, wake: &dyn Fn()) {
    let mut rgba = Vec::new();
    while let Ok(au) = units.recv() {
        match decoder.decode(&au) {
            Ok(Some(picture)) => {
                let news = frames.show(&picture, &mut rgba);
                decoder.recycle(picture);
                if news {
                    wake();
                }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Layout {
    /// Side by side, two to a row.
    #[default]
    Grid,
    /// One large, the others in a strip under it.
    Focus(ClientId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Button {
    ShowAll,
    Fullscreen,
    Stop,
}

/// The Screens window: whether it is open, and how it shows what you watch.
#[derive(Default)]
pub struct Window {
    handle: Option<WindowHandle>,
    layout: Layout,
    /// When the controls hide, on the window's clock; none while hidden.
    controls_until: Option<f64>,
    /// The streams it showed when it last looked, to greet one that joins.
    shown: Vec<ClientId>,
    title: String,
}

impl Window {
    /// Opens the window while anything is watched, and closes it when
    /// nothing is.
    pub fn sync(&mut self, watching: bool, tx: &mut Tx) {
        let open = self.handle.as_ref().is_some_and(|window| !window.is_closed());
        if watching && !open {
            *self = Self { handle: Some(tx.open_shared_window(spec())), ..Self::default() };
        } else if !watching && let Some(window) = self.handle.take() {
            window.close();
        }
    }

    fn pointer_moved(&mut self, tx: &mut Tx) {
        let until = tx.clock() + CONTROLS_LINGER;
        let shown = self.controls_until.replace(until).is_some();
        tx.wake_at_key(CONTROLS_HIDE, until);
        if shown {
            tx.live_only();
        }
    }
}

fn spec() -> SharedWindowSpec<App> {
    SharedWindowSpec::new(WINDOW, "Screens — T7", SIZE, view)
        .min_size(MIN_SIZE)
        .color_scheme(ColorScheme::Dark)
        .poll(poll)
        .on_key_capture(key_down)
        .on_close(|app: &mut App, _: &mut Tx| app.stop_watching_all())
}

/// The window's own look at the app whenever it wakes: it comes forward for
/// a screen that joins and animates it in, shows all again when the one it
/// showed large leaves, keeps its title, lays out a picture that arrived, and
/// hides the controls once the pointer rests.
fn poll(app: &mut App, _now: f64, tx: &mut Tx) -> bool {
    let streams = app.screens();
    let title = match streams.as_slice() {
        [one] => format!("{}'s screen — T7", one.name),
        _ => "Screens — T7".to_owned(),
    };
    let news = streams.iter().fold(false, |news, s| s.frames.take_news() | news);
    let window = app.screens_window_mut();
    let sharers: Vec<ClientId> = streams.iter().map(|s| s.sharer).collect();
    if sharers != window.shown {
        if sharers.iter().any(|s| !window.shown.contains(s)) {
            tx.focus_window(WINDOW);
        }
        if let Layout::Focus(focused) = window.layout
            && !sharers.contains(&focused)
        {
            window.layout = Layout::Grid;
        }
        window.shown = sharers;
        tx.animated();
    }
    if title != window.title {
        tx.set_title(title.clone());
        window.title = title;
    }
    let idle = window.controls_until.is_some_and(|until| until <= tx.clock());
    if idle {
        window.controls_until = None;
    }
    idle || news
}

fn key_down(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(action) = input(event, tx).and_then(|input| fullscreen_action(&app.settings().bindings, input)) else {
        return false;
    };
    if action == KeyAction::ToggleFullscreen {
        tx.toggle_full_screen();
    } else {
        tx.set_full_screen(false);
    }
    tx.live_only();
    true
}

/// The key as T7 names it: the function key or Escape it names, else where
/// it sits on the keyboard.
fn input(event: &KeyEvent, tx: &Tx) -> Option<Input> {
    let named = match &event.key {
        rune::Key::Function(n) => Key::from_name(&format!("F{n}")),
        rune::Key::Escape => Some(Key::Escape),
        _ => None,
    };
    let key = named.or_else(|| tx.physical_key().and_then(|code| Key::from_name(&format!("{code:?}"))))?;
    let m = event.mods;
    let mods = Mods { command: m.cmd, control: cfg!(target_os = "macos") && m.ctrl, alt: m.alt, shift: m.shift };
    Some(Input::Key { key, physical: key, pressed: true, repeat: tx.key_repeat(), mods })
}

fn fullscreen_action(bindings: &Bindings, event: Input) -> Option<KeyAction> {
    let (chord, false) = Chord::from_press(event)? else { return None };
    [KeyAction::ToggleFullscreen, KeyAction::ExitFullscreen]
        .into_iter()
        .find(|&action| bindings.chord(action) == Some(chord))
}

#[derive(Clone, Copy)]
struct Look {
    layout: Layout,
    count: usize,
    controls: bool,
    full_screen: bool,
}

fn view(app: &App, cx: &mut Cx<App>) -> El {
    let streams = app.screens();
    let window = app.screens_window();
    let full_screen = cx.is_full_screen();
    let controls = window.controls_until.is_some();
    let focus = match window.layout {
        Layout::Focus(sharer) => streams.iter().position(|s| s.sharer == sharer),
        Layout::Grid => None,
    };
    let strip = if full_screen { Strip::Hidden } else { Strip::Shown };
    let areas = arrange(cx.window_size(), streams.len(), focus, strip);
    let layout = if focus.is_some() { window.layout } else { Layout::Grid };
    let look = Look { layout, count: streams.len(), controls, full_screen };
    let tiles = streams.iter().zip(areas).filter_map(|(stream, area)| Some(tile(stream, area?, look)));
    let root = el()
        .key("screens")
        .w_full()
        .h_full()
        .fill(kit().c.page)
        .children(tiles)
        .on_pointer_move_local(|app: &mut App, _: PointerEvent, tx: &mut Tx| {
            app.screens_window_mut().pointer_moved(tx);
        })
        .on_hover_change(|app: &mut App, inside: bool, tx: &mut Tx| {
            let window = app.screens_window_mut();
            if inside || window.controls_until.take().is_none() {
                tx.live_only();
            }
        });
    if full_screen && !controls { root.cursor(Cursor::Hidden) } else { root }
}

/// One screen at `area`: its picture as large as fits, and while the
/// pointer moves, who shares it and what you can do with it.
fn tile(stream: &Stream, area: Area, look: Look) -> El {
    let sharer = stream.sharer;
    let c = &kit().c;
    let mut tile = el()
        .key(format!("screen-{sharer}"))
        .absolute(area.x, area.y)
        .size(area.width, area.height)
        .fill(Color::BLACK)
        .center()
        .hover_group()
        .pixels_fit(&stream.frames.pixels, SurfaceFit::Fit)
        .transition(Transition::scale(0.96).combined(Transition::opacity()))
        .on_double_press(|_: &mut App, tx: &mut Tx| {
            tx.toggle_full_screen();
            tx.live_only();
        });
    if area.x > 0.0 || area.y > 0.0 {
        tile = tile.radius(theme::RADIUS).clip_rounded(theme::RADIUS);
    }
    if look.count > 1 && look.layout != Layout::Focus(sharer) {
        tile = tile
            .cursor(Cursor::Pointer)
            .on_press(move |app: &mut App| app.screens_window_mut().layout = Layout::Focus(sharer));
    }
    if !stream.frames.arrived() {
        let waiting = format!("Waiting for {}'s screen…", stream.name);
        let font = if area.height < 2.0 * STRIP_HEIGHT { theme::text().small } else { theme::text().body };
        tile = tile.child(text(waiting).font(font).color(c.text_muted).align(rune::Align::Center).wrap().px(PAD));
    }
    if look.controls {
        tile = tile.child(name_tag(&stream.name, area)).children(buttons_group(sharer, look));
    }
    tile
}

/// Translucent black behind the controls, so they read over any picture.
fn control_fill() -> Color {
    Color::srgb(0x0f0f0f).alpha(0.92)
}

fn name_tag(name: &str, area: Area) -> El {
    let small = area.height < 2.0 * STRIP_HEIGHT;
    let (inset, avatar, height, size) = if small { (6.0, 16.0, 22.0, 12.0) } else { (10.0, 20.0, 28.0, 12.5) };
    let initial: String = name.chars().next().map_or_default(|c| c.to_uppercase().collect());
    let c = &kit().c;
    row()
        .absolute(inset, inset)
        .max_w(area.width - 2.0 * inset)
        .h(height)
        .pl((height - avatar) / 2.0)
        .pr(10.0)
        .gap(6.0)
        .items_center()
        .radius(8.0)
        .fill(control_fill())
        .border(1.0, c.border_strong)
        .transition(Transition::opacity())
        .child(
            el().size(avatar, avatar)
                .radius(avatar / 2.0)
                .fill(theme::avatar_color(name))
                .center()
                .child(text(initial).font(TextStyle::new(avatar * 0.55, 600.0)).color(theme::on_accent())),
        )
        .child(text(name.to_owned()).font(TextStyle::new(size, 400.0)).color(c.text_base).truncate().shrink())
}

/// The buttons a tile shows, rightmost first.
fn buttons(layout: Layout, count: usize, sharer: ClientId) -> &'static [Button] {
    match layout {
        _ if count == 1 => &[Button::Stop, Button::Fullscreen],
        Layout::Focus(focused) if focused == sharer => &[Button::Stop, Button::Fullscreen, Button::ShowAll],
        Layout::Focus(_) => &[],
        Layout::Grid => &[Button::Stop],
    }
}

fn buttons_group(sharer: ClientId, look: Look) -> Option<El> {
    let shown = buttons(look.layout, look.count, sharer);
    if shown.is_empty() {
        return None;
    }
    let group = row()
        .pin(None, Some(10.0), Some(10.0), None)
        .padding(4.0)
        .gap(4.0)
        .radius(8.0)
        .fill(control_fill())
        .border(1.0, kit().c.border_strong)
        .transition(Transition::opacity())
        .children(shown.iter().rev().map(|&button| control(sharer, button, look.full_screen)));
    // Side by side, only the screen under the pointer offers its buttons.
    Some(if look.layout == Layout::Grid && look.count > 1 { group.group_opacity(0.0, 1.0) } else { group })
}

fn control(sharer: ClientId, button: Button, full_screen: bool) -> El {
    let (label, key) = match button {
        Button::Stop => ("Stop watching", format!("screen-{sharer}-stop")),
        Button::Fullscreen if full_screen => ("Exit full screen", format!("screen-{sharer}-full-screen")),
        Button::Fullscreen => ("Full screen", format!("screen-{sharer}-full-screen")),
        Button::ShowAll => ("Show all", "screens-show-all".to_owned()),
    };
    IconButton::from_el_with(move |ink| match button {
        Button::Stop => icons::icon(Icon::Cross, 16.0, ink),
        Button::Fullscreen => canvas(full_screen_glyph(full_screen, ink)).size(16.0, 16.0),
        Button::ShowAll => canvas(grid_glyph(ink)).size(16.0, 16.0),
    })
    .variant(IconButtonVariant::Ghost)
    .label(label)
    .help(label)
    .on_press(move |app: &mut App, tx: &mut Tx| match button {
        Button::Stop => app.stop_watching(sharer),
        Button::Fullscreen => {
            tx.toggle_full_screen();
            tx.live_only();
        }
        Button::ShowAll => app.screens_window_mut().layout = Layout::Grid,
    })
    .build(kit())
    .key(key)
}

const GLYPH_STROKE: f32 = 1.5;

/// Four corners pointing out, or in when `exit` takes you back.
fn full_screen_glyph(exit: bool, color: Color) -> Shape {
    let (near, far, arm) = (3.5, 20.5, 6.0);
    let corners = [(near, near, 1.0, 1.0), (far, near, -1.0, 1.0), (near, far, 1.0, -1.0), (far, far, -1.0, -1.0)];
    corners.into_iter().fold(Shape::new().view_box(24.0, 24.0), |shape, (x, y, dx, dy)| {
        let points = if exit {
            let (ex, ey) = (x + dx * arm, y + dy * arm);
            vec![[x, ey], [ex, ey], [ex, y]]
        } else {
            vec![[x, y + dy * arm], [x, y], [x + dx * arm, y]]
        };
        shape.stroke_with(points, false, GLYPH_STROKE, LineCap::Round, color)
    })
}

/// Four squares: every screen side by side.
fn grid_glyph(color: Color) -> Shape {
    let (start, cell, gap) = (4.0, 7.0, 2.0);
    let squares = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
    squares.into_iter().fold(Shape::new().view_box(24.0, 24.0), |shape, (col, row)| {
        let (x, y) = (start + col * (cell + gap), start + row * (cell + gap));
        let square = vec![[x, y], [x + cell, y], [x + cell, y + cell], [x, y + cell]];
        shape.stroke_with(square, true, GLYPH_STROKE, LineCap::Round, color)
    })
}

/// A rectangle in the window, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Strip {
    Shown,
    Hidden,
}

/// Where each of `count` screens goes in a window of `size` points; none
/// for a screen the layout leaves out. Every screen gets a rectangle of its
/// own, so a change of layout moves and resizes them on springs.
fn arrange(size: (f32, f32), count: usize, focus: Option<usize>, strip: Strip) -> Vec<Option<Area>> {
    let (width, height) = size;
    let whole = Area { x: 0.0, y: 0.0, width, height };
    if count <= 1 {
        return vec![Some(whole); count];
    }
    let (inner_w, inner_h) = ((width - 2.0 * PAD).max(0.0), (height - 2.0 * PAD).max(0.0));
    let area = |x, y, width, height| Some(Area { x, y, width, height });
    match focus {
        Some(focused) if strip == Strip::Hidden || inner_h < 3.0 * STRIP_HEIGHT => {
            (0..count).map(|i| (i == focused).then_some(whole)).collect()
        }
        Some(focused) => {
            let others = (count - 1) as f32;
            let thumb_w = (STRIP_HEIGHT * 16.0 / 9.0).floor().min((inner_w - PAD * (others - 1.0)) / others);
            let strip_y = height - PAD - STRIP_HEIGHT;
            let mut x = PAD;
            (0..count)
                .map(|i| {
                    if i == focused {
                        return area(PAD, PAD, inner_w, inner_h - PAD - STRIP_HEIGHT);
                    }
                    let at = x;
                    x += thumb_w + PAD;
                    area(at, strip_y, thumb_w, STRIP_HEIGHT)
                })
                .collect()
        }
        None => {
            let rows = count.div_ceil(2);
            let cell_w = (inner_w - PAD) / 2.0;
            let cell_h = (inner_h - PAD * (rows - 1) as f32) / rows as f32;
            (0..count)
                .map(|i| {
                    let (row, col) = (i / 2, (i % 2) as f32);
                    let in_row = (count - row * 2).min(2) as f32;
                    let indent = (inner_w - (in_row * cell_w + (in_row - 1.0) * PAD)) / 2.0;
                    area(PAD + indent + col * (cell_w + PAD), PAD + row as f32 * (cell_h + PAD), cell_w, cell_h)
                })
                .collect()
        }
    }
}

/// The Screens window on its own, with its poll and keys, to drive headless.
#[cfg(test)]
pub(crate) fn alone(app: App) -> rune::App<App> {
    let mut spec = rune::AppSpec::without_init("Screens", SIZE, view);
    spec.poll = Some(poll);
    rune::App::new(spec).with_state(app).on_key_capture(key_down)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn area(x: f32, y: f32, width: f32, height: f32) -> Area {
        Area { x, y, width, height }
    }

    #[test]
    fn one_screen_fills_the_window() {
        assert_eq!(arrange((960.0, 540.0), 1, None, Strip::Shown), [Some(area(0.0, 0.0, 960.0, 540.0))]);
        assert_eq!(arrange((960.0, 540.0), 1, Some(0), Strip::Shown), [Some(area(0.0, 0.0, 960.0, 540.0))]);
    }

    #[test]
    fn two_sit_side_by_side_and_three_or_four_in_two_rows() {
        assert_eq!(
            arrange((960.0, 540.0), 2, None, Strip::Shown),
            [Some(area(8.0, 8.0, 468.0, 524.0)), Some(area(484.0, 8.0, 468.0, 524.0))]
        );
        let three = arrange((960.0, 540.0), 3, None, Strip::Shown);
        assert_eq!(
            three,
            [
                Some(area(8.0, 8.0, 468.0, 258.0)),
                Some(area(484.0, 8.0, 468.0, 258.0)),
                Some(area(246.0, 274.0, 468.0, 258.0))
            ],
            "last one centered"
        );
        let four = arrange((960.0, 540.0), 4, None, Strip::Shown);
        assert_eq!(four[3], Some(area(484.0, 274.0, 468.0, 258.0)));
    }

    #[test]
    fn a_focused_screen_fills_the_window_above_a_strip_of_the_others() {
        let focused = arrange((960.0, 540.0), 3, Some(1), Strip::Shown);
        assert_eq!(
            focused,
            [
                Some(area(8.0, 440.0, 163.0, 92.0)),
                Some(area(8.0, 8.0, 944.0, 424.0)),
                Some(area(179.0, 440.0, 163.0, 92.0))
            ]
        );
        let full = arrange((1920.0, 1080.0), 3, Some(2), Strip::Hidden);
        assert_eq!(full, [None, None, Some(area(0.0, 0.0, 1920.0, 1080.0))], "full screen shows only the focused one");
        let low = arrange((960.0, 270.0), 2, Some(0), Strip::Shown);
        assert_eq!(low, [Some(area(0.0, 0.0, 960.0, 270.0)), None], "no room for the strip");
    }

    #[test]
    fn pictures_reach_rune_as_rgba_and_only_a_new_size_is_news() {
        let frames = Frames::default();
        let mut rgba = Vec::new();
        assert!(!frames.arrived() && !frames.take_news(), "nothing yet");
        let picture = |width, pixel| Picture { width, height: 1, pixels: vec![pixel; width as usize] };
        assert!(frames.show(&picture(2, 0x0012_3456), &mut rgba), "the first picture");
        assert!(frames.arrived() && frames.take_news() && !frames.take_news(), "news once");
        assert!(!frames.show(&picture(2, 0x00ab_cdef), &mut rgba), "same size: Rune repaints, the view stays");
        assert_eq!(
            frames.pixels.to_rgba().map(|(.., rgba)| rgba),
            Some(vec![0xab, 0xcd, 0xef, 0xFF, 0xab, 0xcd, 0xef, 0xFF])
        );
        assert!(frames.show(&picture(3, 0), &mut rgba) && frames.take_news(), "a new size");
        assert!(
            !frames.show(&Picture { width: 4, height: 4, pixels: vec![0; 3] }, &mut rgba),
            "short pictures are dropped"
        );
        assert_eq!(frames.pixels.size(), (3, 1));
    }
}
