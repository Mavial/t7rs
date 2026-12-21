use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use rune::{El, el};
use t7_proto::model::ServerView;
use t7_proto::{ChannelId, ClientId};

use super::App;
use super::root::Ui;
use super::widgets;
use crate::preview::{self, Still};
use crate::theme::space;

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
            window: crate::watch::Window::default(),
        }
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

    /// The pointer moved onto a card, or off them all: a card pointed at asks for a
    /// fresh still when its last is old.
    pub(super) fn point_at_card(&mut self, pointed: Option<ClientId>) {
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

const SPARE: usize = 1;

/// A still's size in pixels at `scale` pixels per point.
pub(super) fn still_size(scale: f32) -> [usize; 2] {
    STILL.map(|side| (side * scale).round() as usize + SPARE)
}

/// The screens being shared in the channel, as cards above the chat. U2 stub; S7 draws it.
pub(super) fn shelf(_app: &App, _ui: &mut Ui) -> El {
    el().w_full().px(space::MD).child(widgets::stub("Shelf (S7)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sharers(shelf: &Shelf) -> Vec<ClientId> {
        shelf.cards.iter().map(|c| c.sharer).collect()
    }

    #[test]
    fn cards_follow_who_shares_in_the_order_they_started() {
        let mut shelf = Shelf::new();
        shelf.follow(&[4, 2]);
        shelf.cards[1].asked = Some(Instant::now());
        shelf.follow(&[1, 2, 4]);
        assert_eq!(sharers(&shelf), [4, 2, 1], "a new sharer goes last");
        shelf.follow(&[1, 2]);
        assert_eq!(sharers(&shelf), [2, 1], "one stopped");
        assert!(shelf.cards[0].asked.is_some(), "the others keep their stills");
    }
}
