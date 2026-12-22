//! The components every surface shares, built on rune-kit with T7's kit.
//! Reach for these before building a look of your own, so the window reads
//! as one app: text in T7's sizes, T7's icons on kit buttons, settings in
//! groups on cards, one dialog shell, one avatar, one status dot.

use rune::{Color, El, Live, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, IconButton, IconButtonVariant, MenuItem, Switch};

use super::App;
use super::root::{DialogKind, Ui};
use crate::icons::{self, Icon};
use crate::theme::{self, CARD_RADIUS, CONTROL_H, RADIUS, kit, space};

/// Body text in the main ink.
pub(super) fn label(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().body).color(kit().c.text_base)
}

/// Body text that steps back: a row's detail, a dialog's explanation.
pub(super) fn muted(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().body).color(kit().c.text_muted)
}

/// An explanatory line under a control. It wraps.
pub(super) fn hint(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().small).color(kit().c.text_muted).wrap()
}

/// A dialog title or the pane header.
pub(super) fn heading(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().heading).color(kit().c.text_base)
}

/// `el`, moving the window when its empty part is dragged, where the window's
/// buttons sit over T7's own header. Elsewhere the system's title bar does it.
pub(super) fn moves_window(el: El, ui: &Ui) -> El {
    if ui.cx.titlebar_inset() > 0.0 { el.window_drag() } else { el }
}

/// The name over a group of settings or menu entries.
pub(super) fn section(title: &str) -> El {
    text(title.to_owned()).font(theme::text().label).color(kit().c.text_muted).mt(space::LG)
}

/// A card for what belongs together in a dialog, a layer up from it.
pub(super) fn card() -> El {
    col().w_full().radius(CARD_RADIUS).clip_rounded(CARD_RADIUS).fill(kit().c.layer_01)
}

/// Rows that belong together, on a card with a hairline between them. A row
/// keeps its key and transition; its padding is the card's.
pub(super) fn group(rows: impl IntoIterator<Item = El>) -> El {
    let hairline = kit().c.border_muted;
    card().children(rows.into_iter().enumerate().map(|(i, row)| {
        let above = if i > 0 { 1.0 } else { 0.0 };
        row.w_full().px(space::LG).py(space::SM).border_sides([above, 0.0, 0.0, 0.0], hairline)
    }))
}

/// A setting in a [`group`]: its name, its control at the right, and a note
/// under both saying what it does.
pub(super) fn setting(name: &str, note: Option<&str>, control: El) -> El {
    setting_in(kit().c.text_base, name, note, control)
}

fn setting_in(ink: Color, name: &str, note: Option<&str>, control: El) -> El {
    let name = text(name.to_owned()).font(theme::text().body).color(ink).wrap().grow(1.0).shrink().min_w(0.0);
    let line = row().w_full().min_h(CONTROL_H).gap(space::XL).items_center().child(name).child(control);
    col().w_full().gap(space::XXS).child(line).children(note.map(|note| hint(note).w_full()))
}

/// `edit` with the caret in it. A dialog opens its first field this way:
/// the field takes the keys and wears the focus ring from the first frame.
/// (`.autofocus()` moves the keys but leaves the ring off until something
/// else redraws the window.)
pub(super) fn with_caret(mut edit: TextEdit) -> TextEdit {
    edit.focused = true;
    edit
}

/// The label above a field.
pub(super) fn field_label(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().small).color(kit().c.text_muted)
}

/// A labelled field: the label, then the field (a built `TextInput`, `Select`, ...).
pub(super) fn field(label: &str, field: El) -> El {
    col().gap(space::XS).w_full().child(field_label(label)).child(field)
}

/// One of T7's icons, `size` points square.
pub(super) fn icon(icon: &'static Icon, size: f32, color: Color) -> El {
    icons::icon(icon, size, color)
}

/// A square ghost button showing a T7 icon. `label` names it for screen
/// readers and shows as its tooltip. Add `.on_press(..)`, then `.build(kit())`.
pub(super) fn icon_button(icon: &'static Icon, label: &str) -> IconButton {
    IconButton::from_el_with(move |ink| icons::icon(icon, 16.0, ink))
        .variant(IconButtonVariant::Ghost)
        .label(label)
        .help(label)
}

/// The main action of a dialog or form.
pub(super) fn primary(label: &str) -> Button {
    Button::new(label).variant(ButtonVariant::Submit)
}

pub(super) fn secondary(label: &str) -> Button {
    Button::new(label).variant(ButtonVariant::Neutral)
}

/// An action that removes something for everyone: white on red.
pub(super) fn danger(label: &str) -> Button {
    let [fill, hover, pressed] = theme::danger_fills();
    let k = kit();
    let sheen = [k.on(k.c.submit_highlight, fill), k.light(0.0)];
    Button::new(label)
        .variant(ButtonVariant::Submit)
        .skin_with(move |skin| skin.fill(fill).sheen(Some(sheen)).hover(hover).pressed(pressed))
}

/// A round avatar: the person's colour and initial.
pub(crate) fn avatar(name: &str, size: f32) -> El {
    let initial: String = name.chars().next().map_or_default(|c| c.to_uppercase().collect());
    let (style, top) = initial_style(size);
    col()
        .size(size, size)
        .radius(size / 2.0)
        .fill(theme::avatar_color(name))
        .items_center()
        .child(text(initial).font(style).color(theme::on_accent()).mt(top))
}

/// How an avatar `size` points wide sets its initial, and how far down.
///
/// Rune centres a line's box, not its letters, and rounds the font's ascent
/// and the space around it to whole pixels, which left some sizes a pixel
/// high. So the ascent is a whole number of points here, with no space to
/// round, and the capitals' height is centred. Every initial shares one
/// baseline: É's accent and Q's tail don't move them.
fn initial_style(size: f32) -> (rune::TextStyle, f32) {
    let style = rune::TextStyle::new(size * 0.55, 600.0);
    let (ascent, descent) = text::primary_extents(style).unwrap_or((0.97, 0.24));
    let baseline = (style.size * ascent).round();
    let em = baseline / ascent;
    // Room for the descent as 1x and 2x round it, and less than 2 pixels over,
    // which would move the baseline.
    let below = ((em * descent * 2.0).round() / 2.0).ceil();
    let style = rune::TextStyle::new(em, 600.0).lh(baseline + below);
    let capitals = text::ink("H", style).map_or(em * 0.73, |ink| ink.bounds[3]);
    (style, f32::midpoint(size, capitals) - baseline)
}

/// The gap between an avatar and the ring a talking person gets, and the ring.
const RING_GAP: f32 = 1.0;
const RING: f32 = 1.5;

/// How wide an avatar `size` points wide is with the ring around it.
pub(super) const fn ring_size(size: f32) -> f32 {
    size + 2.0 * (RING_GAP + RING)
}

/// How wide the loudest voice makes the halo, in ring widths. In the channel
/// tree that is the height of a row, so two neighbours who talk at once never
/// light up the same spot.
pub(super) const HALO: f32 = 1.2;

/// Someone's voice as their avatar shows it: a green ring while they talk,
/// and a halo around it, wider and brighter the louder they are. The halo
/// moves without a new view.
pub(super) struct VoiceRing {
    talking: bool,
    /// How loud they are, 0 to 1, evened out.
    loudness: f32,
    /// The halo's size, of its widest.
    size: Live<f32>,
    light: Live<f32>,
}

impl VoiceRing {
    /// The levels, in dBFS, where the halo starts to show and where it is widest.
    const QUIET_DB: f32 = -45.0;
    const LOUD_DB: f32 = -12.0;
    /// How far the halo goes towards a new level each time it follows: it
    /// rises with a syllable and falls slower, so it breathes instead of
    /// flickering.
    const RISE: f32 = 0.6;
    const FALL: f32 = 0.25;
    /// A smaller change can't be seen, so it isn't drawn.
    const STEPS: f32 = 32.0;

    /// Shows a voice at `level_db`, or silence. True when they started or
    /// stopped talking, which takes a new view.
    ///
    /// Drawing is what a voice costs, so while they talk the halo moves only
    /// when this is called. A spring would draw every frame of the display.
    pub(super) fn follow(&mut self, level_db: Option<f32>) -> bool {
        if let Some(db) = level_db {
            let heard = ((db - Self::QUIET_DB) / (Self::LOUD_DB - Self::QUIET_DB)).clamp(0.0, 1.0);
            self.loudness += (heard - self.loudness) * if heard > self.loudness { Self::RISE } else { Self::FALL };
            let shown = (self.loudness * Self::STEPS).round() / Self::STEPS;
            self.size.snap(Self::size_at(shown));
            self.light.snap(shown);
        } else {
            self.loudness = 0.0;
            self.size.set(Self::size_at(0.0));
            self.light.set(0.0);
        }
        std::mem::replace(&mut self.talking, level_db.is_some()) != self.talking
    }

    pub(super) fn talking(&self) -> bool {
        self.talking
    }

    /// The halo's size at a loudness. At 0 it hides behind the ring.
    fn size_at(loudness: f32) -> f32 {
        (1.0 + (HALO - 1.0) * loudness) / HALO
    }

    /// The halo behind a ring `ring` points wide. It goes on a spring, with
    /// the ring, when they stop.
    fn halo(&self, ring: f32) -> El {
        let size = ring * HALO;
        let out = (size - ring) / 2.0;
        let leave = kit().motion.control;
        el().key("halo")
            .pin(Some(-out), Some(-out), None, None)
            .size(size, size)
            .radius(size / 2.0)
            // Only a band, so the gap inside the ring stays clear. Its inner
            // edge is under the ring.
            .border(out + 0.5, theme::green().alpha(0.35))
            // Not `live_scale`: Rune draws on for 100 ms after a change of
            // scale, so a voice would keep it drawing all the time.
            .live_w_frac(self.size.smooth(leave))
            .live_h_frac(self.size.smooth(leave))
            .live_opacity(self.light.smooth(leave))
    }
}

impl Default for VoiceRing {
    fn default() -> Self {
        Self { talking: false, loudness: 0.0, size: Live::new(Self::size_at(0.0)), light: Live::new(0.0) }
    }
}

/// An avatar with room for the ring and halo of someone's voice, once they
/// have one. The ring hugs the avatar with a hairline gap and fades in and
/// out on the kit's spring. Under Reduce Motion there is only the ring.
pub(super) fn talking_avatar(name: &str, size: f32, voice: Option<&VoiceRing>, ui: &Ui) -> El {
    let ink = if voice.is_some_and(VoiceRing::talking) { theme::green() } else { theme::green().alpha(0.0) };
    let outer = ring_size(size);
    // Keyed, so the ring still fades in when the first halo joins it.
    let ring = el().key("ring").size(outer, outer).radius(outer / 2.0).border(RING, ink).center();
    let ring = ring.child(avatar(name, size));
    let halo = voice.filter(|_| !ui.cx.is_reduced_motion()).map(|voice| voice.halo(outer));
    el().size(outer, outer).children(halo).child(ring)
}

/// A setting that's on or off: its label with the switch at the right, and
/// a note under both saying what it does. `toggle` flips it. The row is
/// keyed `key` and the switch `{key}-switch`.
pub(super) fn switch_row(
    key: &str,
    label: &str,
    note: Option<&str>,
    on: bool,
    enabled: bool,
    toggle: impl Fn(&mut App) + 'static,
) -> El {
    let ink = if enabled { kit().c.text_base } else { kit().c.text_faint };
    let switch = Switch::new(on)
        .label(label)
        .hide_label()
        .disabled(!enabled)
        .on_toggle(toggle)
        .build(kit())
        .key(format!("{key}-switch"));
    setting_in(ink, label, note, switch).key(key)
}

/// LIVE in white on red by someone sharing their screen, or WATCHING in a
/// red outline once you watch it. The one badge changes colour, so starting
/// to watch reads as a change of state.
pub(super) fn live_badge(watching: bool) -> El {
    let [red, ..] = theme::danger_fills();
    let (label, fill, ink) =
        if watching { ("WATCHING", red.alpha(0.0), theme::red()) } else { ("LIVE", red, Color::WHITE) };
    el().h(14.0)
        .px(space::XS)
        .radius(3.0)
        .fill(fill)
        .border(1.0, red)
        .center()
        .child(text(label).font(rune::TextStyle::new(9.5, 600.0)).color(ink))
}

/// A muted note with a mark ahead of it, a warning sign or a spinner `mark_h`
/// tall, which sits on the middle of the note's first line however many
/// lines it runs to.
pub(super) fn note(mark: Option<El>, mark_h: f32, s: impl Into<String>) -> El {
    let style = theme::text().body;
    row()
        .w_full()
        .gap(space::MD)
        .items_start()
        .children(mark.map(|mark| mark.mt((style.line_height - mark_h) / 2.0)))
        .child(text(s.into()).font(style).color(kit().c.text_muted).wrap().grow(1.0).shrink().min_w(0.0))
}

/// The side of a toggle in your panel: the mic, the sound and the share
/// button.
pub(super) const TOGGLE: f32 = 32.0;

/// A toggle in your panel that's on in red, as muted or sharing is: it sits
/// on a red wash, which fades in and out.
pub(super) fn red_wash(on: bool, button: El) -> El {
    el().radius(RADIUS).fill(theme::red().alpha(if on { 0.18 } else { 0.0 })).child(button)
}

/// A small round status light.
pub(super) fn dot(color: Color, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).fill(color)
}

/// A row in a list you pick from: label on the left, a faint note on the right.
pub(super) fn list_row(label_text: &str, note: &str, picked: bool) -> El {
    let c = &kit().c;
    let fill = if picked { c.pressed } else { c.hover.alpha(0.0) };
    row()
        .w_full()
        .h(CONTROL_H)
        .px(10.0)
        .gap(space::MD)
        .items_center()
        .radius(RADIUS)
        .fill(fill)
        .child(text(label_text.to_owned()).font(theme::text().body).color(if picked {
            c.text_base
        } else {
            c.text_muted
        }))
        .child(el().grow(1.0))
        .child(text(note.to_owned()).font(theme::text().small).color(c.text_faint))
}

/// A menu entry with a T7 icon in front, red when it ends or removes something.
pub(super) fn menu_item(label: &str, icon: &'static Icon, danger: bool) -> MenuItem {
    let ink = if danger { theme::red() } else { kit().c.icon_muted };
    MenuItem::new(label).lead(icons::icon(icon, 14.0, ink)).danger(danger)
}

/// T7's dialog shell: the kit's dialog sized to its content, which scrolls in
/// a window too short for it, with padding,
/// the title, and closing (Escape, the close button) wired to
/// [`App::dismiss`]. Add `.description(..)`, `.child(..)` and
/// `.footer(footer([..]))`, then `.build(kit(), ui.layer)`.
pub(super) fn dialog(kind: DialogKind, title: &str) -> Dialog {
    Dialog::new(kind.key(), title)
        .open(true)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .width(kind.width())
        .on_close(move |app: &mut App| app.dismiss(kind))
}

/// The right-aligned button row that ends a dialog: the main action last.
pub(super) fn footer(buttons: impl IntoIterator<Item = El>) -> El {
    row().w_full().gap(space::MD).justify_end().children(buttons)
}

/// The dialog's Cancel button, keyed `<dialog>-cancel`.
pub(super) fn cancel(kind: DialogKind) -> El {
    secondary("Cancel")
        .on_press(move |app: &mut App| app.dismiss(kind))
        .build(kit())
        .key(format!("{}-cancel", kind.key()))
}

/// The dialog's main button, keyed `<dialog>-submit`: does what its submit
/// shortcut does.
pub(super) fn submit(kind: DialogKind, label: &str, ready: bool) -> El {
    primary(label)
        .disabled(!ready)
        .on_press(move |app: &mut App| app.submit(kind))
        .build(kit())
        .key(format!("{}-submit", kind.key()))
}

/// Element keys that more than one surface (and the scene harness) names.
/// Every person, channel, message and file row is keyed this way wherever
/// it shows, so tests and pointed scenes find it.
pub(super) mod key {
    use t7_proto::files::ChannelFile;
    use t7_proto::{ChannelId, ClientId, MessageId};

    /// A person's row in the channel tree.
    pub(in crate::app) fn user(id: ClientId) -> String {
        format!("user-{id}")
    }

    /// A channel's row in the channel tree.
    pub(in crate::app) fn channel(id: ChannelId) -> String {
        format!("channel-{id}")
    }

    /// A message in the chat; its toolbar buttons are `message-{id}-edit` and `message-{id}-delete`.
    pub(in crate::app) fn message(id: MessageId) -> String {
        format!("message-{id}")
    }

    /// A file, in the chat, the drawer or the library.
    pub(in crate::app) fn file(file: &ChannelFile) -> String {
        use std::fmt::Write;
        let mut key = format!("file-{}-", file.channel);
        for byte in file.attachment.key.id {
            let _ = write!(key, "{byte:02x}");
        }
        key
    }
}
