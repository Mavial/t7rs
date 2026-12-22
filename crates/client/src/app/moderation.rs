//! Pokes, kicks and bans: the poke form and the card that shows pokes, and the
//! dialogs that kick or ban someone.

use rune::{Edge, El, Span, Spring, Transition, Tx, col, rich, row, text};
use rune_kit::{ControlSize, SegmentedControl, TextInput};
use t7_proto::model::ServerView;
use t7_proto::{C2S, ChannelId, ClientId, MAX_REASON_LEN};

use super::chat::LineKind;
use super::root::{DialogKind, Ui};
use super::widgets;
use super::{App, Lost, default_channel_name};
use crate::bindings::Action;
use crate::icons::Icon;
use crate::sounds::Sound;
use crate::theme::{self, RADIUS, kit, space};

pub(super) struct PokeForm {
    pub(super) target: ClientId,
    pub(super) name: String,
    pub(super) message: rune::TextEdit,
}

/// The moderation dialog on screen, if any.
pub(super) enum Moderation {
    Kick { target: ClientId, name: String, from_server: bool, reason: rune::TextEdit },
    Ban { target: ClientId, name: String, reason: rune::TextEdit, length: Option<u64>, include_ip: bool },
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

pub(super) fn card_title<'a>(pokes: impl DoubleEndedIterator<Item = &'a PokeAlert>) -> CardTitle {
    let mut names: Vec<&str> = Vec::new();
    let mut count = 0;
    for p in pokes.rev() {
        count += 1;
        if !names.contains(&p.name.as_str()) {
            names.push(&p.name);
        }
    }
    let rest = match (names.len(), count) {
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
        let reason = widgets::with_caret(rune::TextEdit::default());
        self.moderation = Some(Moderation::Kick { target, name, from_server, reason });
    }

    pub(super) fn open_ban(&mut self, target: ClientId) {
        let Some(name) = self.view.as_ref().and_then(|v| v.nickname(target)) else { return };
        let name = name.to_owned();
        let length = BAN_LENGTHS[1].duration_secs;
        let reason = widgets::with_caret(rune::TextEdit::default());
        self.moderation = Some(Moderation::Ban { target, name, reason, length, include_ip: true });
    }

    pub(super) fn open_poke(&mut self, target: ClientId) {
        let Some(name) = self.view.as_ref().and_then(|v| v.nickname(target)) else { return };
        let message = widgets::with_caret(rune::TextEdit::default());
        self.poke_form = Some(PokeForm { target, name: name.to_owned(), message });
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

/// Who a moderation dialog is about: their avatar and name, and where
/// they are now, so the action can't land on the wrong person.
fn who(app: &App, target: ClientId, name: &str) -> El {
    let place = app.view.as_ref().and_then(|v| v.clients.get(&target)).map(|c| app.channel_name(c.channel));
    row().gap(space::MD).items_center().child(widgets::avatar(name, 28.0)).child(
        col()
            .gap(space::XXS)
            .child(text(name.to_owned()).font(theme::text().strong).color(kit().c.text_base))
            .children(place.map(|place| widgets::hint(format!("In {place}")))),
    )
}

/// A field that edits the open moderation dialog's reason.
fn reason_field(reason: &rune::TextEdit) -> El {
    let input = TextInput::new(reason)
        .placeholder("Optional, they see it")
        .max_len(MAX_REASON_LEN)
        .width(None)
        .on_edit_opt(|app: &mut App| match &mut app.moderation {
            Some(Moderation::Kick { reason, .. } | Moderation::Ban { reason, .. }) => Some(reason),
            None => None,
        })
        .build(kit())
        .key("dialog-moderation-reason");
    widgets::field("Reason", input)
}

/// Poking someone: an optional message, then the poke.
pub(super) fn poke_dialog(app: &App, ui: &mut Ui) {
    let Some(form) = &app.poke_form else { return };
    let kind = DialogKind::Poke;
    let message = TextInput::new(&form.message)
        .placeholder("Optional")
        .max_len(t7_proto::MAX_POKE_LEN)
        .width(None)
        .on_edit_opt(|app: &mut App| app.poke_form.as_mut().map(|form| &mut form.message))
        .build(kit())
        .key("dialog-poke-message");
    widgets::dialog(kind, &format!("Poke {}", form.name))
        .description("They get a notification and a sound.")
        .child(
            col()
                .w_full()
                .gap(space::LG)
                .child(who(app, form.target, &form.name))
                .child(widgets::field("Message", message)),
        )
        .footer(widgets::footer([widgets::cancel(kind), widgets::submit(kind, "Poke", true)]))
        .build(kit(), ui.layer);
}

/// Kicking someone from their channel or the server, or banning them.
pub(super) fn moderation_dialog(app: &App, ui: &mut Ui) {
    let (Some(dialog), Some(view)) = (&app.moderation, &app.view) else { return };
    let kind = DialogKind::Moderation;
    let danger = |label: &str| {
        widgets::danger(label)
            .on_press(move |app: &mut App| app.submit(kind))
            .build(kit())
            .key(format!("{}-submit", kind.key()))
    };
    let (title, note, body, button) = match dialog {
        Moderation::Kick { target, name, from_server, reason, .. } => {
            let (title, note) = if *from_server {
                (format!("Kick {name} from the server"), "They can connect again right away.".to_owned())
            } else {
                let channel = view.clients.get(target).and_then(|c| view.channels.get(&c.channel));
                let place = channel.map_or_else(|| "the channel".to_owned(), |c| c.name.clone());
                let default = default_channel_name(view);
                let note = format!("They move to {default}, or to the first open channel if it's full or locked.");
                (format!("Kick {name} from {place}"), note)
            };
            let body = col().w_full().gap(space::LG).child(who(app, *target, name)).child(reason_field(reason));
            (title, note, body, danger("Kick"))
        }
        Moderation::Ban { target, name, reason, length, include_ip, .. } => {
            let labels = BAN_LENGTHS.map(|l| l.label);
            let picked = BAN_LENGTHS.iter().position(|l| l.duration_secs == *length);
            let lengths = SegmentedControl::new(&labels, picked)
                .key("dialog-moderation-length")
                .label("Length")
                .width(None)
                .on_pick(|app: &mut App, i: usize, _: &mut Tx| {
                    if let Some(Moderation::Ban { length, .. }) = &mut app.moderation {
                        *length = BAN_LENGTHS[i].duration_secs;
                    }
                })
                .build(kit());
            let ip = widgets::switch_row(
                "dialog-moderation-ip",
                "Also ban their IP address",
                Some("Stops them making a new identity. Can also block others on the same network."),
                *include_ip,
                true,
                |app: &mut App| {
                    if let Some(Moderation::Ban { include_ip, .. }) = &mut app.moderation {
                        *include_ip = !*include_ip;
                    }
                },
            );
            let body = col()
                .w_full()
                .gap(space::LG)
                .child(who(app, *target, name))
                .child(reason_field(reason))
                .child(col().w_full().gap(space::SM).child(widgets::section("Length").mt(0.0)).child(lengths))
                .child(ip);
            let note = "They are kicked off the server and can't connect again until the ban ends.";
            (format!("Ban {name}"), note.to_owned(), body, danger(&ban_button(*length)))
        }
    };
    widgets::dialog(kind, &title)
        .description(note)
        .child(body)
        .footer(widgets::footer([widgets::cancel(kind), button]))
        .build(kit(), ui.layer);
}

/// Where the poke card sits: under the pane's header, at the right.
const CARD_TOP: f32 = 64.0;
const CARD_W: f32 = 300.0;

/// The card for pokes that came in, at the top right, over the window but
/// not modal. It slides in when the first poke lands; each later one drops
/// into the stack and the avatar pops, so a second poke is as hard to miss
/// as the first. It stays until dismissed or answered.
pub(super) fn poke_cards(app: &App, ui: &mut Ui) {
    let pokes = &app.pokes;
    let Some(newest) = pokes.back() else { return };
    let k = kit();
    let c = &k.c;
    let view = app.view.as_ref();
    let online = view.is_some_and(|v| v.clients.contains_key(&newest.from));
    let join = view.and_then(|v| channel_to_join(v, newest.from));
    let title = card_title(pokes.iter());
    let several = pokes.len() > 1;

    let heading = format!("{}{}", title.newest_poker, title.rest);
    let split = title.newest_poker.len();
    let headline = rich(
        heading,
        vec![
            Span::new(0, split).color(c.text_base).weight(500.0),
            Span::new(split, split + title.rest.len()).color(c.text_muted),
        ],
    )
    .font(theme::text().body)
    .wrap()
    .key(format!("poke-title-{}", pokes.len()))
    .transition(Transition::opacity());
    // A new poke remounts the avatar, which pops in: the card asks to be looked at again.
    let avatar = widgets::avatar(&newest.name, 28.0)
        .key(format!("poke-avatar-{}", pokes.len()))
        .transition(Transition::scale(0.6).allow_small_scale())
        .motion(Spring::new(0.4, 0.45));
    let dismiss = widgets::icon_button(Icon::Cross, "Dismiss")
        .on_press(|app: &mut App| app.answer_pokes(CardAction::Dismiss))
        .build(k)
        .key("poke-dismiss");
    let top = row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(avatar)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(headline)
                .child(text(newest.time.clone()).font(theme::text().small).color(c.text_faint)),
        )
        .child(dismiss);

    let first_shown = pokes.len().saturating_sub(POKES_SHOWN);
    let lines = pokes
        .iter()
        .enumerate()
        .skip(first_shown)
        .rev()
        .filter(|(_, p)| several || !p.message.is_empty())
        .map(|(i, p)| poke_line(p, several).key(format!("poke-line-{i}")));
    let older = first_shown;
    let earlier = (older > 0).then(|| {
        text(format!("and {older} earlier")).font(theme::text().small).color(c.text_faint).key("poke-earlier")
    });

    let actions = online.then(|| {
        let reply = widgets::secondary("Reply")
            .control_size(ControlSize::Small)
            .on_press({
                let from = newest.from;
                move |app: &mut App| app.answer_pokes(CardAction::Reply(from))
            })
            .build(k)
            .key("poke-reply");
        let join = join.as_ref().map(|(channel, name)| {
            let channel = *channel;
            widgets::primary(&format!("Join {name}"))
                .control_size(ControlSize::Small)
                .on_press(move |app: &mut App| app.answer_pokes(CardAction::Join(channel)))
                .build(k)
                .key("poke-join")
        });
        row().w_full().gap(space::MD).justify_end().mt(space::XS).child(reply).children(join)
    });

    let card = col()
        .key("poke-card")
        .w(CARD_W)
        .pin(None, Some(CARD_TOP), Some(space::XL), None)
        .padding(14.0)
        .gap(space::SM)
        .radius(10.0)
        .fill(c.bg_base)
        .border(1.0, c.border_strong)
        .role("alert")
        .label(heading_label(&title))
        .child(top)
        .children(lines)
        .children(earlier)
        .children(actions)
        .transition(Transition::move_edge(Edge::Trailing).combined(Transition::opacity()))
        .motion(Spring::new(0.42, 0.22));
    ui.layer.push(k.elevate(card, &k.elevation.overlay));
}

fn heading_label(title: &CardTitle) -> String {
    format!("{}{}", title.newest_poker, title.rest)
}

/// One poke in the card: who and when (when there are several), and what they said.
fn poke_line(poke: &PokeAlert, named: bool) -> El {
    let c = &kit().c;
    let who = named.then(|| {
        row()
            .gap(space::SM)
            .items_center()
            .child(
                text(poke.name.clone()).font(rune::TextStyle { size: 12.5, ..theme::text().body }).color(c.text_base),
            )
            .child(text(poke.time.clone()).font(theme::text().small).color(c.text_faint))
    });
    let said = (!poke.message.is_empty())
        .then(|| text(poke.message.clone()).font(theme::text().body).color(c.text_base).wrap());
    col()
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(space::XXS)
        .radius(RADIUS)
        .fill(c.layer_01)
        .children(who)
        .children(said)
        .transition(Transition::offset(0.0, -10.0).combined(Transition::opacity()))
}

#[cfg(test)]
mod tests {
    use t7_proto::S2C;

    use super::*;

    #[test]
    fn pokes_stack_on_one_card_that_answers_the_newest_or_joins_them() {
        use super::super::harness::{LARGE, click, connected, runtime, sent, settle, shows};
        let mut rt = runtime(connected(), LARGE);
        settle(&mut rt);
        for (from, message, title) in [
            (4, "come help in Ranked", "Ola poked you"),
            (4, "", "Ola poked you 2 times"),
            (3, "", "Kenji and Ola poked you"),
            (2, "we're starting!", "Marta and 2 others poked you"),
        ] {
            rt.state.on_poked(from, message.into());
            settle(&mut rt);
            assert!(shows(&rt, title), "{title}");
            assert!(shows(&rt, message) || message.is_empty(), "{message}");
        }
        assert!(shows(&rt, "and 1 earlier"), "the oldest gives way");
        click(&mut rt, "poke-reply");
        settle(&mut rt);
        assert!(rt.find("poke-card").is_none(), "answering clears the card");
        let tab = &rt.state.tabs[rt.state.active_tab];
        assert_eq!(tab.peer, Some(t7_proto::Identity([2; 32])), "Reply talks to the newest poker, Marta");

        rt.state.on_poked(2, String::new());
        settle(&mut rt);
        assert!(rt.find("poke-join").is_none(), "Marta is where you are");
        rt.state.on_poked(4, String::new());
        settle(&mut rt);
        sent(&rt);
        click(&mut rt, "poke-join");
        settle(&mut rt);
        assert_eq!(sent(&rt), [C2S::JoinChannel { channel: 3, password: None }], "Ola is in Ranked");
        assert!(rt.find("poke-card").is_none());
    }

    /// You, Marta and Kenji are in Games, and Ola is in Ranked.
    #[test]
    fn a_kick_is_told_where_it_concerns_you() {
        use super::super::harness::connected;
        let [me, marta, kenji, ola]: [ClientId; 4] = [1, 2, 3, 4];
        for (who, by, from_server, reason, server_tab, channel_tab) in [
            (me, marta, false, "", None, Some("Marta kicked you from the channel")),
            (me, marta, true, "spam", Some("Marta kicked you from the server: spam"), None),
            (kenji, marta, false, "spam", None, Some("Kenji was kicked from the channel by Marta: spam")),
            (
                kenji,
                marta,
                true,
                "",
                Some("Kenji was kicked from the server by Marta"),
                Some("Kenji was kicked from the server by Marta"),
            ),
            (ola, marta, false, "", None, None),
            (ola, me, false, "", Some("Ola was kicked from Ranked by Santi"), None),
            (ola, marta, true, "", Some("Ola was kicked from the server by Marta"), None),
        ] {
            let mut app = connected();
            let before = [app.tabs[0].lines.len(), app.tabs[1].lines.len()];
            app.on_message(S2C::ClientKicked { id: who, by, from_server, reason: reason.into() });
            for (tab, told) in [server_tab, channel_tab].into_iter().enumerate() {
                let new: Vec<_> = app.tabs[tab].lines[before[tab]..].iter().map(|line| line.shown().0).collect();
                assert_eq!(
                    new,
                    Vec::from_iter(told),
                    "{who} kicked by {by}, from the server: {from_server}, tab {tab}"
                );
            }
        }
    }

    #[test]
    fn the_ban_button_says_how_long_the_ban_it_sends_lasts() {
        use super::super::harness::{LARGE, click, click_segment, connected, runtime, sent, settle, shows};
        const DAY: u64 = 86_400;
        let mut rt = runtime(connected(), LARGE);
        settle(&mut rt);
        for (picked, button, duration_secs) in [
            (None, "Ban for 1 day", Some(DAY)),
            (Some(0), "Ban for 1 hour", Some(DAY / 24)),
            (Some(2), "Ban for 1 week", Some(7 * DAY)),
            (Some(3), "Ban permanently", None),
        ] {
            rt.state.open_ban(4);
            settle(&mut rt);
            if let Some(length) = picked {
                click_segment(&mut rt, "dialog-moderation-length", length, 4);
            }
            settle(&mut rt);
            assert!(shows(&rt, button), "{button}");
            sent(&rt);
            click(&mut rt, "dialog-moderation-submit");
            assert_eq!(sent(&rt), [C2S::Ban { target: 4, duration_secs, reason: String::new(), include_ip: true }]);
        }
    }
}
