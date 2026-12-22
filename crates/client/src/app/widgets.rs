//! The components every surface shares, built on rune-kit with T7's kit.
//! Reach for these before building a look of your own, so the window reads
//! as one app: text in T7's sizes, T7's icons on kit buttons, one dialog
//! shell, one avatar, one status dot.

use rune::{Color, El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, IconButton, IconButtonVariant, MenuItem, Switch};

use super::App;
use super::root::{DialogKind, Ui};
use crate::icons::{self, Icon};
use crate::theme::{self, CONTROL_H, RADIUS, kit, space};

/// Body text in the main ink.
pub(super) fn label(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().body).color(kit().c.text_base)
}

/// Body text that steps back: a row's detail, a dialog's explanation.
pub(super) fn muted(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().body).color(kit().c.text_muted)
}

/// A faint explanatory line under a control. It wraps.
pub(super) fn hint(s: impl Into<String>) -> El {
    text(s.into()).font(theme::text().small).color(kit().c.text_faint).wrap()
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

/// Starts a group of settings or menu entries: a small caps label.
pub(super) fn section(title: &str) -> El {
    text(title.to_uppercase()).font(theme::text().small.lh(14.0)).color(kit().c.text_faint).mt(space::LG)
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
pub(super) fn icon(icon: Icon, size: f32, color: Color) -> El {
    icons::icon(icon, size, color)
}

/// A square ghost button showing a T7 icon. `label` names it for screen
/// readers and shows as its tooltip. Add `.on_press(..)`, then `.build(kit())`.
pub(super) fn icon_button(icon: Icon, label: &str) -> IconButton {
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

/// An avatar with the green ring a talking person gets. The ring hugs the
/// avatar with a hairline gap and fades in and out on the kit's spring.
pub(super) fn talking_avatar(name: &str, size: f32, talking: bool) -> El {
    const GAP: f32 = 1.0;
    const RING: f32 = 1.5;
    let ring = if talking { theme::green() } else { theme::green().alpha(0.0) };
    let outer = size + 2.0 * (GAP + RING);
    el().size(outer, outer).radius(outer / 2.0).border(RING, ring).center().child(avatar(name, size))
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
    let line = row()
        .w_full()
        .min_h(CONTROL_H)
        .gap(space::LG)
        .items_center()
        .child(text(label.to_owned()).font(theme::text().body).color(ink).wrap().grow(1.0).shrink().min_w(0.0))
        .child(switch);
    col().key(key).w_full().gap(space::XXS).child(line).children(note.map(|note| hint(note).w_full()))
}

/// LIVE in white on red by someone sharing their screen, or WATCHING in a
/// red outline once you watch it. The one badge changes colour, so starting
/// to watch reads as a change of state.
pub(super) fn live_badge(watching: bool) -> El {
    let red = theme::red();
    let (label, fill, ink) = if watching { ("WATCHING", red.alpha(0.0), red) } else { ("LIVE", red, Color::WHITE) };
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
    let style = theme::text().note;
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
    let fill = if picked { c.layer_03 } else { c.layer_03.alpha(0.0) };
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
pub(super) fn menu_item(label: &str, icon: Icon, danger: bool) -> MenuItem {
    let ink = if danger { theme::red() } else { kit().c.icon_muted };
    MenuItem::new(label).lead(icons::icon(icon, 14.0, ink)).danger(danger)
}

/// T7's dialog shell: the kit's dialog sized to its content, with padding,
/// the title, and closing (Escape, the close button) wired to
/// [`App::dismiss`]. Add `.description(..)`, `.child(..)` and
/// `.footer(footer([..]))`, then `.build(kit(), ui.layer)`.
pub(super) fn dialog(kind: DialogKind, title: &str) -> Dialog {
    Dialog::new(kind.key(), title)
        .open(true)
        .fit()
        .body_padded(true)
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
