use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use rune::{Color, El, SurfaceFit, Transition, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use t7_proto::model::ServerView;
use t7_proto::{ChannelId, ClientId};

use super::root::Ui;
use super::{App, widgets};
use crate::icons;
use crate::preview::{self, Still};
use crate::theme::{self, CARD_RADIUS, RADIUS, kit, space};

const ASK_AGAIN: Duration = Duration::from_secs(2);
/// A card's still, in points.
pub(super) const STILL: [f32; 2] = [176.0, 99.0];
pub(super) const CARD_PAD: f32 = 6.0;
pub(super) const CARD_W: f32 = STILL[0] + 2.0 * CARD_PAD;

pub(super) struct Shelf {
    pub(super) cards: Vec<Card>,
    still_tx: Sender<Still>,
    still_rx: Receiver<Still>,
    pub(super) folded: BTreeSet<ChannelId>,
    pointed: Option<ClientId>,
    /// Someone started or stopped sharing since the window last looked.
    moved: bool,
    /// The Screens window, which shows the cards you watch.
    pub(super) window: crate::watch::Window,
}

pub(super) struct Card {
    pub(super) sharer: ClientId,
    pub(super) still: Option<rune::Pixels>,
    pub(super) asked: Option<Instant>,
}

impl Shelf {
    pub(super) fn new() -> Self {
        let (still_tx, still_rx) = mpsc::channel();
        Self {
            cards: Vec::new(),
            still_tx,
            still_rx,
            folded: BTreeSet::new(),
            pointed: None,
            moved: false,
            window: crate::watch::Window::default(),
        }
    }

    /// True once after the cards changed, so their coming and going animates.
    pub(super) fn take_moved(&mut self) -> bool {
        std::mem::take(&mut self.moved)
    }

    fn follow(&mut self, sharers: &[ClientId]) {
        self.cards.retain(|c| sharers.contains(&c.sharer));
        for &sharer in sharers {
            if !self.cards.iter().any(|c| c.sharer == sharer) {
                self.cards.push(Card { sharer, still: None, asked: None });
            }
        }
    }

    fn card(&mut self, sharer: ClientId) -> Option<&mut Card> {
        self.cards.iter_mut().find(|c| c.sharer == sharer)
    }
}

/// A card as the shelf shows it.
pub(super) struct Shown<'a> {
    pub(super) sharer: ClientId,
    pub(super) name: &'a str,
    pub(super) still: Option<&'a rune::Pixels>,
    pub(super) watched: bool,
}

impl App {
    /// Follows who shares in your channel and takes the stills that arrived; true when
    /// the shelf changed.
    pub(super) fn sync_shelf(&mut self) -> bool {
        let sharers = self.sharers_here();
        let before: Vec<ClientId> = self.shelf.cards.iter().map(|c| c.sharer).collect();
        self.shelf.follow(&sharers);
        let mut changed = self.shelf.cards.iter().map(|c| c.sharer).ne(before);
        self.shelf.moved |= changed;
        while let Ok((sharer, image)) = self.shelf.still_rx.try_recv() {
            if let Some(card) = self.shelf.card(sharer) {
                card.still = Some(image.to_pixels());
                changed = true;
            }
        }
        self.ask_unasked();
        changed
    }

    /// The cards with what the shelf shows on each.
    pub(super) fn shelf_cards(&self) -> Vec<Shown<'_>> {
        let Some(view) = &self.view else { return Vec::new() };
        (self.shelf.cards.iter())
            .map(|c| Shown {
                sharer: c.sharer,
                name: view.nickname(c.sharer).unwrap_or("Someone"),
                still: c.still.as_ref(),
                watched: self.watching.iter().any(|w| w.sharer == c.sharer),
            })
            .collect()
    }

    /// The pointer moved onto `sharer`'s card, or off it: a card pointed at
    /// asks for a fresh still when its last is old.
    pub(super) fn point_at_card(&mut self, sharer: ClientId, inside: bool) {
        let pointed = match inside {
            true => Some(sharer),
            false if self.shelf.pointed == Some(sharer) => None,
            false => return,
        };
        if pointed == self.shelf.pointed {
            return;
        }
        self.shelf.pointed = pointed;
        if let Some(sharer) = pointed
            && self.shelf.card(sharer).is_some_and(|c| c.asked.is_none_or(|at| at.elapsed() >= ASK_AGAIN))
        {
            self.ask_still(sharer);
        }
    }

    /// Folds the shelf in your channel, or unfolds it and asks for stills.
    pub(super) fn fold_shelf(&mut self, folded: bool) {
        let Some(channel) = self.view.as_ref().and_then(ServerView::my_channel) else { return };
        if folded {
            self.shelf.folded.insert(channel);
        } else {
            self.shelf.folded.remove(&channel);
            self.ask_unasked();
        }
    }

    fn sharers_here(&self) -> Vec<ClientId> {
        let Some(view) = &self.view else { return Vec::new() };
        let Some(channel) = view.my_channel() else { return Vec::new() };
        view.clients_in(channel).iter().filter(|c| c.sharing && c.id != view.my_id).map(|c| c.id).collect()
    }

    fn ask_unasked(&mut self) {
        if self.view.as_ref().and_then(ServerView::my_channel).is_some_and(|c| self.shelf.folded.contains(&c)) {
            return;
        }
        let unasked: Vec<ClientId> = self.shelf.cards.iter().filter(|c| c.asked.is_none()).map(|c| c.sharer).collect();
        for sharer in unasked {
            self.ask_still(sharer);
        }
    }

    fn ask_still(&mut self, sharer: ClientId) {
        self.shelf.card(sharer).expect("a card for each sharer asked").asked = Some(Instant::now());
        let size = still_size(self.scale);
        let sink = preview::spawn_decode(sharer, size, self.shelf.still_tx.clone(), self.wake.clone());
        self.net.preview(sharer, sink);
    }
}

/// The line above the cards, or all the folded shelf shows.
pub(super) fn summary(shown: &[Shown], channel: &str, folded: bool) -> String {
    let watched = shown.iter().filter(|c| c.watched).count();
    match (shown, watched) {
        ([lone], 1) => format!("You're watching {} in the Screens window", lone.name),
        ([lone], _) => format!("{} is sharing their screen", lone.name),
        (_, 0) if folded => format!("{} people are sharing", shown.len()),
        (_, 0) => format!("{} people are sharing in {channel}", shown.len()),
        (_, watched) => format!("You're watching {watched} of {}", shown.len()),
    }
}

/// A still's size in pixels at `scale` pixels per point.
pub(super) fn still_size(scale: f32) -> [usize; 2] {
    STILL.map(|side| (side * scale).round() as usize)
}

/// The screens being shared in your channel, above the chat: a still of
/// each with Watch under it, or one line once folded.
pub(super) fn shelf(app: &App, _ui: &mut Ui) -> El {
    let shelf = col().key("shelf").w_full().pl(space::XXL).pr(space::LG).gap(space::MD);
    let Some(view) = &app.view else { return shelf };
    let shown = app.shelf_cards();
    let Some(channel) = view.my_channel().filter(|_| !shown.is_empty()) else { return shelf };
    let folded = app.shelf.folded.contains(&channel);
    let channel_name = view.channels.get(&channel).map_or("", |c| c.name.as_str());
    let line = summary(&shown, channel_name, folded);
    match &shown[..] {
        _ if folded => shelf.py(space::SM).child(one_line(&line, true)),
        [lone] => shelf.py(space::LG).child(lone_card(lone)),
        _ => shelf.py(space::LG).child(one_line(&line, false)).child(
            row()
                .key("shelf-cards")
                .w_full()
                .gap(space::LG)
                .scroll_x()
                // Fades only while cards are hidden past the edge.
                .scroll_edge_fade(24.0)
                .transition(Transition::opacity())
                .children(shown.iter().map(card)),
        ),
    }
}

/// LIVE, the summary, and the button that folds or unfolds the shelf.
fn one_line(line: &str, folded: bool) -> El {
    row()
        .w_full()
        .h(24.0)
        .gap(space::MD)
        .items_center()
        .child(widgets::live_badge(false))
        .child(widgets::muted(line).truncate().help_when_truncated(line).grow(1.0).min_w(0.0).shrink())
        .child(fold_button(folded))
}

fn fold_button(folded: bool) -> El {
    let (label, icon) = if folded { ("Show", &icons::CHEVRON_RIGHT) } else { ("Hide", &icons::CHEVRON_DOWN) };
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .leading_with(move |ink| widgets::icon(icon, 12.0, ink))
        .on_press(move |app: &mut App| app.fold_shelf(!folded))
        .build(kit())
        .key("shelf-fold")
}

/// A card: the still, then who shares it and Watch or Stop.
fn card(c: &Shown) -> El {
    let k = kit();
    let sharer = c.sharer;
    let border = if c.watched { k.c.bg_accent } else { k.c.border_base };
    let label = if c.watched { "Stop" } else { "Watch" };
    col()
        .key(format!("shelf-card-{sharer}"))
        .w(CARD_W)
        .padding(CARD_PAD)
        .gap(space::SM)
        .radius(CARD_RADIUS)
        .fill(k.c.layer_01)
        .border(1.0, border)
        .transition(Transition::scale(0.96).combined(Transition::opacity()))
        .on_hover_change(move |app: &mut App, inside: bool, tx: &mut Tx| {
            app.point_at_card(sharer, inside);
            tx.live_only();
        })
        .child(still(c.still, c.watched))
        .child(
            row()
                .w_full()
                .h(24.0)
                .gap(space::SM)
                .items_center()
                .child(widgets::avatar(c.name, 18.0))
                .child(widgets::label(c.name).truncate().help_when_truncated(c.name).grow(1.0).min_w(0.0).shrink())
                .child(watch_button(sharer, c.watched, label)),
        )
}

/// The one person sharing: a larger card, with Hide beside it.
fn lone_card(c: &Shown) -> El {
    let note = if c.watched { "In the Screens window" } else { "Sharing their screen" };
    let label = if c.watched { "Stop watching" } else { "Watch" };
    let sharer = c.sharer;
    row()
        .key(format!("shelf-card-{sharer}"))
        .w_full()
        .gap(space::XL)
        .transition(Transition::opacity())
        .on_hover_change(move |app: &mut App, inside: bool, tx: &mut Tx| {
            app.point_at_card(sharer, inside);
            tx.live_only();
        })
        .child(still(c.still, false))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h(STILL[1])
                .gap(space::XS)
                .child(
                    row()
                        .gap(space::MD)
                        .items_center()
                        .child(widgets::avatar(c.name, 20.0))
                        .child(
                            text(c.name.to_owned())
                                .font(theme::text().strong)
                                .color(kit().c.text_base)
                                .truncate()
                                .shrink(),
                        )
                        .child(widgets::live_badge(c.watched)),
                )
                .child(widgets::muted(note))
                .child(el().grow(1.0))
                .child(row().child(watch_button(sharer, c.watched, label))),
        )
        .child(col().child(fold_button(false)))
}

/// Watch, or stop watching: one button whose look follows.
fn watch_button(sharer: ClientId, watched: bool, label: &str) -> El {
    let button = if watched { widgets::secondary(label) } else { widgets::primary(label) };
    button
        .control_size(ControlSize::Small)
        .on_press(move |app: &mut App| if watched { app.stop_watching(sharer) } else { app.watch(sharer) })
        .build(kit())
        .key(format!("shelf-card-{sharer}-watch"))
}

/// The latest still of a screen, or a placeholder until one arrives. A
/// screen you watch says so on its still.
fn still(still: Option<&rune::Pixels>, watched: bool) -> El {
    let c = &kit().c;
    let [width, height] = STILL;
    let frame = el().size(width, height).radius(RADIUS).clip_rounded(RADIUS);
    let frame = if let Some(still) = still {
        frame.fill(Color::BLACK).pixels_fit(still, SurfaceFit::Fill)
    } else {
        // A dark screen, on the pane and on a card alike.
        let screen = widgets::icon(&icons::SCREEN, 24.0, c.icon_faint);
        frame.fill(c.bg_deep).border(1.0, c.border_muted).center().child(screen)
    };
    frame.children(watched.then(|| {
        el().absolute(space::SM, space::SM).radius(3.0).fill(Color::BLACK.alpha(0.9)).child(widgets::live_badge(true))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_follow_who_shares_in_the_order_they_started() {
        use super::super::harness;
        use t7_proto::{C2S, S2C};
        let mut rt = harness::runtime(harness::connected(), harness::LARGE);
        harness::settle(&mut rt);
        harness::sent(&rt);
        // The cards from left to right.
        let cards = |rt: &harness::Rt| {
            let mut cards: Vec<(f32, ClientId)> =
                (1..=10).filter_map(|id| Some((rt.find(&format!("shelf-card-{id}"))?.0, id))).collect();
            cards.sort_by(|a, b| a.0.total_cmp(&b.0));
            cards.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
        };
        let sharing = |rt: &mut harness::Rt, id, sharing| {
            rt.update(move |app: &mut App, _| app.on_message(S2C::ClientSharing { id, sharing }));
            harness::settle(rt);
        };
        let moved = |rt: &mut harness::Rt, id, channel| {
            rt.update(move |app: &mut App, _| app.on_message(S2C::ClientMoved { id, channel }));
            harness::settle(rt);
        };
        // Ola shares in Ranked, and comes over; then Kenji starts, and Marta stops.
        moved(&mut rt, 4, 2);
        assert_eq!(cards(&rt), [2, 4]);
        assert_eq!(harness::sent(&rt), [C2S::Preview { sharer: 4 }], "asked for a still when it appeared");
        sharing(&mut rt, 3, true);
        assert_eq!(cards(&rt), [2, 4, 3], "a new sharer goes last");
        assert_eq!(harness::sent(&rt), [C2S::Preview { sharer: 3 }]);
        sharing(&mut rt, 2, false);
        assert_eq!(cards(&rt), [4, 3], "one stopped");
        assert_eq!(harness::sent(&rt), [], "the others keep their stills");
        sharing(&mut rt, 1, true);
        assert_eq!(cards(&rt), [4, 3], "your own screen has no card");
        assert_eq!(harness::sent(&rt), []);
        moved(&mut rt, 1, 3);
        assert!(cards(&rt).is_empty(), "nor do those of a channel you left");
    }

    #[test]
    fn hide_folds_the_shelf_to_one_line_and_show_brings_the_cards_back() {
        use super::super::harness;
        let mut rt = harness::open("54-shelf-three");
        assert!(rt.find("shelf-card-3").is_some());
        harness::click(&mut rt, "shelf-fold");
        harness::settle(&mut rt);
        assert!(rt.find("shelf-card-3").is_none(), "no cards folded");
        assert!(harness::shows(&rt, "3 people are sharing") && harness::shows(&rt, "Show"));
        harness::click(&mut rt, "shelf-fold");
        harness::settle(&mut rt);
        assert!(rt.find("shelf-card-3").is_some() && harness::shows(&rt, "3 people are sharing in Games"));
    }

    #[test]
    fn pointing_at_a_card_asks_for_a_fresh_still_once_its_last_is_old() {
        use super::super::harness;
        use t7_proto::C2S;
        let mut rt = harness::open("54-shelf-three");
        for card in &mut rt.state.shelf.cards {
            card.asked = Some(Instant::now());
        }
        harness::sent(&rt);
        harness::hover(&mut rt, "shelf-card-3");
        assert_eq!(harness::sent(&rt), [], "a fresh still isn't old");
        harness::hover(&mut rt, "shelf-fold");
        for card in &mut rt.state.shelf.cards {
            card.asked = card.asked.and_then(|at| at.checked_sub(ASK_AGAIN));
        }
        harness::hover(&mut rt, "shelf-card-3");
        assert_eq!(harness::sent(&rt), [C2S::Preview { sharer: 3 }], "asked again");
    }
}
