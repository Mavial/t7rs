//! Pokes, kicks and bans: the poke form and the card that shows pokes, and the
//! dialogs that kick or ban someone.

use rune::el;
use t7_proto::model::ServerView;
use t7_proto::{C2S, ChannelId, ClientId};

use super::chat::LineKind;
use super::root::{DialogKind, Ui};
use super::widgets;
use super::{App, Lost};
use crate::bindings::Action;
use crate::sounds::Sound;
use crate::theme::space;

pub(super) struct PokeForm {
    pub(super) target: ClientId,
    pub(super) name: String,
    pub(super) message: rune::TextEdit,
    /// Set once the message field took focus.
    pub(super) focus_requested: bool,
}

/// The moderation dialog on screen, if any.
pub(super) enum Moderation {
    Kick { target: ClientId, name: String, from_server: bool, reason: rune::TextEdit, focused: bool },
    Ban { target: ClientId, name: String, reason: rune::TextEdit, length: Option<u64>, include_ip: bool, focused: bool },
}

impl Moderation {
    pub(super) fn submit_action(&self) -> Action {
        match self {
            Self::Kick { from_server: true, .. } => Action::KickServer,
            Self::Kick { from_server: false, .. } => Action::KickChannel,
            Self::Ban { .. } => Action::Ban,
        }
    }
}

pub(super) struct BanLength {
    pub(super) duration_secs: Option<u64>,
    pub(super) label: &'static str,
}

pub(super) const BAN_LENGTHS: [BanLength; 4] = [
    BanLength { duration_secs: Some(3600), label: "1 hour" },
    BanLength { duration_secs: Some(86_400), label: "1 day" },
    BanLength { duration_secs: Some(7 * 86_400), label: "1 week" },
    BanLength { duration_secs: None, label: "Permanent" },
];

pub(super) fn ban_button(length: Option<u64>) -> String {
    match BAN_LENGTHS.iter().find(|l| l.duration_secs == length) {
        Some(BanLength { duration_secs: Some(_), label }) => format!("Ban for {label}"),
        _ => "Ban permanently".to_owned(),
    }
}

pub(super) struct PokeAlert {
    pub(super) from: ClientId,
    pub(super) name: String,
    pub(super) message: String,
    pub(super) time: String,
}

const POKES_SHOWN: usize = 3;

pub(super) struct CardTitle {
    pub(super) newest_poker: String,
    pub(super) rest: String,
}

pub(super) fn card_title(pokes: &[PokeAlert]) -> CardTitle {
    let mut names: Vec<&str> = Vec::new();
    for p in pokes.iter().rev() {
        if !names.contains(&p.name.as_str()) {
            names.push(&p.name);
        }
    }
    let rest = match (names.len(), pokes.len()) {
        (1, 1) => " poked you".to_owned(),
        (1, n) => format!(" poked you {n} times"),
        (2, _) => format!(" and {} poked you", names[1]),
        (n, _) => format!(" and {} others poked you", n - 1),
    };
    CardTitle { newest_poker: names[0].to_owned(), rest }
}

pub(super) fn channel_to_join(view: &ServerView, poker: ClientId) -> Option<(ChannelId, String)> {
    let channel = view.clients.get(&poker)?.channel;
    let name = &view.channels.get(&channel)?.name;
    (view.my_channel() != Some(channel)).then(|| (channel, name.clone()))
}

/// What the poke card's buttons do; each one also clears the card.
pub(super) enum CardAction {
    Dismiss,
    Reply(ClientId),
    Join(ChannelId),
}

impl App {
    pub(super) fn on_kicked(&mut self, id: ClientId, by: ClientId, from_server: bool, reason: &str) {
        let Some(view) = &self.view else { return };
        let name = |id| view.nickname(id).unwrap_or("Someone").to_owned();
        let (target, actor) = (name(id), name(by));
        let Some(channel) = view.clients.get(&id).map(|c| c.channel) else { return };
        let here = view.my_channel() == Some(channel);
        let my_id = view.my_id;
        let why = if reason.is_empty() { String::new() } else { format!(": {reason}") };
        let place = if from_server {
            "the server".to_owned()
        } else if here {
            "the channel".to_owned()
        } else {
            self.channel_name(channel)
        };
        if id == my_id {
            let line = format!("{actor} kicked you from {place}{why}");
            if from_server {
                let quoted = if reason.is_empty() { String::new() } else { format!(": \"{reason}\"") };
                let detail = format!("by {actor}{quoted}");
                self.kicked = Some(Lost { headline: "Kicked from the server".into(), detail });
            }
            self.push(usize::from(!from_server), LineKind::Error, line);
            return;
        }
        let line = format!("{target} was kicked from {place} by {actor}{why}");
        if here {
            self.push(1, LineKind::System, line.clone());
        }
        if from_server || (!here && by == my_id) {
            self.push(0, LineKind::System, line);
        }
    }

    pub(super) fn on_poked(&mut self, from: ClientId, message: String) {
        let name = self.view.as_ref().and_then(|v| v.nickname(from)).unwrap_or("Someone").to_owned();
        let line =
            if message.is_empty() { format!("{name} poked you") } else { format!("{name} poked you: {message}") };
        self.push(0, LineKind::System, line);
        self.sound(Sound::Poke);
        let time = chrono::Local::now().format("%H:%M").to_string();
        self.pokes.push_back(PokeAlert { from, name, message, time });
        self.attention = true;
    }

    pub(super) fn open_kick(&mut self, target: ClientId, from_server: bool) {
        let Some(name) = self.view.as_ref().and_then(|v| v.nickname(target)) else { return };
        let name = name.to_owned();
        let reason = rune::TextEdit::default();
        self.moderation = Some(Moderation::Kick { target, name, from_server, reason, focused: false });
    }

    pub(super) fn open_ban(&mut self, target: ClientId) {
        let Some(name) = self.view.as_ref().and_then(|v| v.nickname(target)) else { return };
        let name = name.to_owned();
        let length = BAN_LENGTHS[1].duration_secs;
        let reason = rune::TextEdit::default();
        self.moderation = Some(Moderation::Ban { target, name, reason, length, include_ip: true, focused: false });
    }

    pub(super) fn open_poke(&mut self, target: ClientId) {
        let Some(name) = self.view.as_ref().and_then(|v| v.nickname(target)) else { return };
        let message = rune::TextEdit::default();
        self.poke_form = Some(PokeForm { target, name: name.to_owned(), message, focus_requested: false });
    }

    /// Sends the poke being written.
    pub(super) fn send_poke(&mut self) {
        let Some(form) = self.poke_form.take() else { return };
        self.net.send(C2S::Poke { target: form.target, message: form.message.text.trim().to_owned() });
        self.push(0, LineKind::System, format!("You poked {}", form.name));
    }

    /// Kicks or bans as the open moderation dialog says.
    pub(super) fn submit_moderation(&mut self) {
        let Some(dialog) = self.moderation.take() else { return };
        self.net.send(match dialog {
            Moderation::Kick { target, from_server, reason, .. } => {
                C2S::Kick { target, from_server, reason: reason.text.trim().to_owned() }
            }
            Moderation::Ban { target, reason, length, include_ip, .. } => {
                C2S::Ban { target, duration_secs: length, reason: reason.text.trim().to_owned(), include_ip }
            }
        });
    }

    /// Closes a moderation dialog about someone who has left; true when one closed.
    pub(super) fn close_stale_moderation(&mut self) -> bool {
        let online = |id: &ClientId| self.view.as_ref().is_some_and(|v| v.clients.contains_key(id));
        let gone = match &self.moderation {
            Some(Moderation::Kick { target, .. } | Moderation::Ban { target, .. }) => !online(target),
            None => false,
        };
        if gone {
            self.moderation = None;
        }
        gone
    }

    /// Clears the poke card and does what its button said.
    pub(super) fn answer_pokes(&mut self, action: CardAction) {
        self.pokes.clear();
        match action {
            CardAction::Dismiss => {}
            CardAction::Reply(id) => self.open_private(id),
            CardAction::Join(channel) => self.join_channel(channel),
        }
    }
}

/// Poking someone. U2 stub; S6 draws it.
pub(super) fn poke_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::Poke, "Poke", Some("Poke"), ui);
}

/// Kicking or banning someone. U2 stub; S6 draws it.
pub(super) fn moderation_dialog(app: &App, ui: &mut Ui) {
    let submit = app.moderation.as_ref().map(|m| m.submit_action().label());
    widgets::stub_dialog(DialogKind::Moderation, "Moderate", submit, ui);
}

/// The cards for pokes that came in, over the window but not modal. U2 stub; S6 draws them.
pub(super) fn poke_cards(app: &App, ui: &mut Ui) {
    if !app.pokes.is_empty() {
        ui.layer.push(el().padding(space::XL).child(widgets::stub("Poke cards (S6)")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poke(from: ClientId, name: &str) -> PokeAlert {
        PokeAlert { from, name: name.into(), message: String::new(), time: "20:21".into() }
    }

    #[test]
    fn the_card_names_the_newest_poker_and_counts_the_rest() {
        let title = |pokes: &[PokeAlert]| {
            let title = card_title(pokes);
            title.newest_poker + &title.rest
        };
        assert_eq!(title(&[poke(2, "Marta")]), "Marta poked you");
        assert_eq!(title(&[poke(2, "Marta"), poke(2, "Marta")]), "Marta poked you 2 times");
        assert_eq!(title(&[poke(3, "Kenji"), poke(2, "Marta")]), "Marta and Kenji poked you");
        let three = [poke(4, "Ola"), poke(3, "Kenji"), poke(2, "Marta"), poke(3, "Kenji")];
        assert_eq!(title(&three), "Kenji and 2 others poked you");
    }

    #[test]
    fn the_ban_button_says_how_long() {
        assert_eq!(ban_button(Some(86_400)), "Ban for 1 day");
        assert_eq!(ban_button(None), "Ban permanently");
    }
}
