//! Dialogs about one channel: creating or editing it and its permissions,
//! joining with a password, deleting it, and claiming the server.

use t7_proto::model::ServerView;
use t7_proto::perms::{Override, Perm, Perms, RoleId, Scope};
use t7_proto::{C2S, ChannelId, ChannelKind, ChannelSettings, Identity, MAX_CHANNEL_DEPTH, PasswordChange};

use super::root::{DialogKind, Ui};
use super::widgets;
use super::{App, manages};
use crate::bindings::Action;

/// The channel-related dialog on screen, if any (one at a time).
pub(super) enum ChannelDialog {
    Form(Box<ChannelForm>),
    Password { channel: ChannelId, name: String, password: rune::TextEdit, focused: bool },
    Delete { channel: ChannelId, name: String, sub_channels: Vec<String>, occupants: usize },
    ClaimOwnership { token: rune::TextEdit, focused: bool },
}

impl ChannelDialog {
    pub(super) fn submit_action(&self) -> Option<Action> {
        Some(match self {
            Self::Form(form) if form.editing.is_some() => Action::EditChannel,
            Self::Form(form) if form.parent.is_some() => Action::CreateSubchannel,
            Self::Form(_) => Action::CreateChannel,
            Self::Password { .. } => Action::JoinPassword,
            Self::ClaimOwnership { .. } => Action::ClaimOwnership,
            Self::Delete { .. } => return None,
        })
    }
}

/// Creating (`editing: None`) or editing a channel.
pub(super) struct ChannelForm {
    pub(super) editing: Option<ChannelId>,
    pub(super) parent: Option<ChannelId>,
    pub(super) kind: ChannelKind,
    pub(super) tab: FormTab,
    pub(super) name: rune::TextEdit,
    pub(super) topic: rune::TextEdit,
    pub(super) limited: bool,
    pub(super) limit: u32,
    /// Editing a channel that already has a password: keep protection on?
    pub(super) had_password: bool,
    pub(super) protected: bool,
    pub(super) password: rune::TextEdit,
    pub(super) temporary: bool,
    pub(super) focused: bool,
    pub(super) overrides: Vec<Override>,
    pub(super) permissions_role: RoleId,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FormTab {
    Channel,
    Permissions,
}

fn override_of(list: &[Override], role: RoleId) -> Override {
    list.iter().find(|o| o.role == role).copied().unwrap_or(Override::inheriting(role))
}

impl ChannelForm {
    fn roles_touched(&self, saved: &[Override]) -> std::collections::BTreeSet<RoleId> {
        self.overrides.iter().chain(saved).map(|o| o.role).collect()
    }

    fn override_changes(&self, channel: ChannelId, saved: &[Override]) -> Vec<C2S> {
        let roles = self.roles_touched(saved);
        let changed = roles
            .into_iter()
            .map(|role| override_of(&self.overrides, role))
            .filter(|o| *o != override_of(saved, o.role));
        changed.map(|o| C2S::SetOverride { channel, role: o.role, allow: o.allow(), deny: o.deny() }).collect()
    }

    /// How many permission settings differ from the saved ones.
    pub(super) fn changed_settings(&self, saved: &[Override]) -> usize {
        let roles = self.roles_touched(saved);
        let differ = |role| {
            let (now, was) = (override_of(&self.overrides, role), override_of(saved, role));
            Perms::CHANNEL.iter().filter(|&perm| now.get(perm) != was.get(perm)).count()
        };
        roles.into_iter().map(differ).sum()
    }

    fn settings(&self) -> ChannelSettings {
        let password = if self.had_password && !self.protected {
            PasswordChange::Remove
        } else if self.password.text.is_empty() {
            PasswordChange::Keep
        } else {
            PasswordChange::Set(self.password.text.clone())
        };
        ChannelSettings {
            name: self.name.text.trim().to_owned(),
            topic: self.topic.text.trim().to_owned(),
            max_clients: self.limited.then_some(self.limit),
            password,
        }
    }
}

pub(super) fn kind_note(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Voice => "A place to talk. People join it from the tree.",
        ChannelKind::Lobby => "Joining it opens a temporary room in it that you own. Nobody stays in the lobby itself.",
        ChannelKind::Category => "A heading for the channels in it, at the top of the tree. Nobody joins it.",
    }
}

pub(super) fn delete_note(sub_channels: &[String], occupants: usize, default: &str) -> String {
    let channels = match sub_channels {
        [] => String::new(),
        [one] => format!("{one} is deleted with it. "),
        [a, b] => format!("{a} and {b} are deleted with it. "),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more are deleted with it. ", rest.len()),
    };
    let people = match occupants {
        0 if sub_channels.is_empty() => "Nobody is in it.".to_owned(),
        0 => String::new(),
        1 => format!("The person inside moves to {default}."),
        n => format!("The {n} people inside move to {default}."),
    };
    format!("{channels}{people}").trim_end().to_owned()
}

impl App {
    pub(super) fn join_channel(&mut self, channel: ChannelId) {
        let Some(view) = &self.view else { return };
        let Some(ch) = view.channels.get(&channel) else { return };
        if view.my_channel() == Some(channel)
            && !(ch.has_password && self.files.limit.is_some() && !self.files.reads(channel))
        {
            return;
        }
        if ch.has_password && !view.may_in(channel, Perm::Bypass) {
            let name = ch.name.clone();
            self.channel_dialog =
                Some(ChannelDialog::Password { channel, name, password: rune::TextEdit::default(), focused: false });
        } else {
            self.net.send(C2S::JoinChannel { channel, password: None });
        }
    }

    pub(super) fn open_create_channel(&mut self, parent: Option<ChannelId>) {
        let parent_temporary =
            parent.and_then(|p| self.view.as_ref()?.channels.get(&p).map(|c| c.temporary)).unwrap_or(false);
        let permanent = self.view.as_ref().is_some_and(|v| manages(v, Scope::within(parent)));
        self.channel_dialog = Some(ChannelDialog::Form(Box::new(ChannelForm {
            editing: None,
            parent,
            kind: ChannelKind::Voice,
            tab: FormTab::Channel,
            name: rune::TextEdit::default(),
            topic: rune::TextEdit::default(),
            limited: false,
            limit: 5,
            had_password: false,
            protected: false,
            password: rune::TextEdit::default(),
            temporary: !permanent || parent_temporary,
            focused: false,
            overrides: Vec::new(),
            permissions_role: RoleId::EVERYONE,
        })));
    }

    pub(super) fn open_edit_channel(&mut self, channel: ChannelId) {
        let Some(view) = &self.view else { return };
        let Some(ch) = view.channels.get(&channel) else { return };
        let tab = if view.may_rename(channel) { FormTab::Channel } else { FormTab::Permissions };
        self.channel_dialog = Some(ChannelDialog::Form(Box::new(ChannelForm {
            editing: Some(channel),
            parent: ch.parent,
            kind: ch.kind,
            tab,
            name: rune::TextEdit::new(ch.name.clone()),
            topic: rune::TextEdit::new(ch.topic.clone()),
            limited: ch.max_clients.is_some(),
            limit: ch.max_clients.unwrap_or(5),
            had_password: ch.has_password,
            protected: ch.has_password,
            password: rune::TextEdit::default(),
            temporary: ch.temporary,
            focused: false,
            overrides: ch.overrides.clone(),
            permissions_role: RoleId::EVERYONE,
        })));
    }

    pub(super) fn open_claim_ownership(&mut self) {
        self.channel_dialog = Some(ChannelDialog::ClaimOwnership { token: rune::TextEdit::default(), focused: false });
    }

    pub(super) fn open_delete_channel(&mut self, channel: ChannelId) {
        let Some(view) = &self.view else { return };
        let Some(ch) = view.channels.get(&channel) else { return };
        let occupants = view.clients.values().filter(|c| view.within(c.channel, channel)).count();
        let sub_channels = view
            .tree()
            .iter()
            .filter(|&&(_, id)| id != channel && view.within(id, channel))
            .map(|(_, id)| view.channels[id].name.clone())
            .collect();
        self.channel_dialog = Some(ChannelDialog::Delete { channel, name: ch.name.clone(), sub_channels, occupants });
    }
}

impl App {
    /// Closes a dialog about a channel that just disappeared (deleted, or an
    /// emptied temporary channel); true when one closed.
    pub(super) fn close_stale_channel_dialog(&mut self) -> bool {
        let about = match &self.channel_dialog {
            Some(ChannelDialog::Form(f)) => f.editing.or(f.parent),
            Some(ChannelDialog::Password { channel, .. } | ChannelDialog::Delete { channel, .. }) => Some(*channel),
            _ => None,
        };
        let gone = about.is_some_and(|id| !self.view.as_ref().is_some_and(|v| v.channels.contains_key(&id)));
        if gone {
            self.channel_dialog = None;
        }
        gone
    }

    /// What the channel form offers, if it is open.
    pub(super) fn channel_form_context(&self) -> Option<FormContext> {
        match &self.channel_dialog {
            Some(ChannelDialog::Form(form)) => Some(FormContext::new(self.view.as_ref(), form)),
            _ => None,
        }
    }

    /// Does what the dialog's main button says, then closes it. A dialog with
    /// nothing filled in that needs it stays open.
    pub(super) fn submit_channel_dialog(&mut self) {
        let Some(dialog) = &self.channel_dialog else { return };
        let mut send = Vec::new();
        match dialog {
            ChannelDialog::Form(form) => {
                if form.name.text.trim().is_empty() {
                    return;
                }
                let cx = FormContext::new(self.view.as_ref(), form);
                let settings = form.settings();
                match form.editing {
                    Some(id) => {
                        if cx.may_rename {
                            send.push(C2S::EditChannel { id, settings });
                        }
                        send.extend(form.override_changes(id, cx.saved_overrides.as_deref().unwrap_or_default()));
                    }
                    None => send.push(C2S::CreateChannel {
                        parent: form.parent,
                        settings,
                        temporary: form.temporary && form.kind == ChannelKind::Voice,
                        kind: form.kind,
                    }),
                }
            }
            ChannelDialog::Password { channel, password, .. } => {
                if password.text.is_empty() {
                    return;
                }
                send.push(C2S::JoinChannel { channel: *channel, password: Some(password.text.clone()) });
            }
            ChannelDialog::Delete { channel, .. } => send.push(C2S::DeleteChannel { id: *channel }),
            ChannelDialog::ClaimOwnership { token, .. } => {
                let token = token.text.trim();
                if token.is_empty() {
                    return;
                }
                send.push(C2S::ClaimOwnership { token: token.to_owned() });
            }
        }
        for message in send {
            self.net.send(message);
        }
        self.channel_dialog = None;
    }

    /// Takes a moderator off the channel being edited, leaving the dialog open.
    pub(super) fn remove_moderator(&mut self, identity: Identity) {
        let Some(ChannelDialog::Form(form)) = &self.channel_dialog else { return };
        let Some(channel) = form.editing else { return };
        self.net.send(C2S::SetModerator { channel, identity, moderator: false });
    }
}

/// What the channel form offers, worked out from the view before drawing it.
pub(super) struct FormContext {
    pub(super) may_create_permanent: bool,
    pub(super) may_rename: bool,
    pub(super) may_manage: bool,
    pub(super) saved_overrides: Option<Vec<Override>>,
    /// The channel's moderators, with nicknames for those online; `None`
    /// unless you may change them, which also adds the Permissions tab.
    pub(super) moderators: Option<Vec<(Identity, Option<String>)>>,
    pub(super) parent_name: Option<String>,
    /// The kinds a new channel may be; empty when there is no choice.
    pub(super) kinds: Vec<(ChannelKind, &'static str)>,
}

impl FormContext {
    fn new(view: Option<&ServerView>, form: &ChannelForm) -> Self {
        let (parent, editing) = (form.parent, form.editing);
        let may_create_permanent = view.is_some_and(|v| manages(v, Scope::within(parent)));
        let saved_overrides = view.zip(editing).and_then(|(v, id)| v.channels.get(&id)).map(|c| c.overrides.clone());
        let moderators = view
            .zip(editing)
            .filter(|(v, id)| v.may_in(*id, Perm::ManagePermissions))
            .and_then(|(v, id)| v.channels.get(&id).map(|ch| (v, ch)))
            .map(|(v, ch)| {
                let online = |m: &Identity| v.clients.values().find(|c| c.identity == *m).map(|c| c.nickname.clone());
                ch.moderators.iter().map(|m| (*m, online(m))).collect()
            });
        let parent_name = match editing {
            None => parent.and_then(|id| view?.channels.get(&id).map(|c| c.name.clone())),
            Some(_) => None,
        };
        let kinds = match (view, editing) {
            (Some(v), None) if may_create_permanent => {
                let above = parent.and_then(|p| v.tree().iter().find(|(_, id)| *id == p));
                let parent_depth = above.map_or(0, |(d, _)| d + 1);
                let lobby_fits = parent_depth + ChannelKind::Lobby.levels_including_rooms() <= MAX_CHANNEL_DEPTH;
                let in_temporary = parent.and_then(|p| v.channels.get(&p)).is_some_and(|c| c.temporary);
                let lobby = (lobby_fits && !in_temporary).then_some((ChannelKind::Lobby, "Lobby"));
                let category = parent.is_none().then_some((ChannelKind::Category, "Category"));
                [Some((ChannelKind::Voice, "Channel")), lobby, category].into_iter().flatten().collect()
            }
            _ => Vec::new(),
        };
        Self {
            may_create_permanent,
            may_rename: editing.is_none_or(|id| view.is_some_and(|v| v.may_rename(id))),
            may_manage: editing.is_none_or(|id| view.is_some_and(|v| v.may_in(id, Perm::ManageChannels))),
            saved_overrides,
            moderators,
            parent_name,
            kinds,
        }
    }
}

/// Create, edit, join with a password, delete, or claim ownership. U2 stub; S6 draws it.
pub(super) fn channel_dialog(app: &App, ui: &mut Ui) {
    let title = match &app.channel_dialog {
        Some(ChannelDialog::Form(form)) if form.editing.is_some() => "Edit channel",
        Some(ChannelDialog::Form(_)) => "Create channel",
        Some(ChannelDialog::Password { .. }) => "Join channel",
        Some(ChannelDialog::Delete { .. }) => "Delete channel",
        Some(ChannelDialog::ClaimOwnership { .. }) | None => "Claim ownership",
    };
    let submit = app.channel_dialog.as_ref().and_then(ChannelDialog::submit_action).map(Action::label);
    widgets::stub_dialog(DialogKind::Channel, title, submit, ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_sends_only_the_roles_whose_settings_changed() {
        let view = Perms::of(&[Perm::View]);
        let saved = [
            Override::denying(RoleId::EVERYONE, view),
            Override::allowing(RoleId::MODERATOR, view),
            Override::allowing(RoleId::ADMIN, view),
        ];
        let mut form = ChannelForm {
            editing: Some(4),
            parent: None,
            kind: ChannelKind::Voice,
            tab: FormTab::Permissions,
            name: rune::TextEdit::new("Staff"),
            topic: rune::TextEdit::default(),
            limited: false,
            limit: 5,
            had_password: false,
            protected: false,
            password: rune::TextEdit::default(),
            temporary: false,
            focused: false,
            overrides: saved.to_vec(),
            permissions_role: RoleId::EVERYONE,
        };
        assert_eq!(form.override_changes(4, &saved), []);
        assert_eq!(form.changed_settings(&saved), 0);
        let dj = Override::allowing(RoleId(7), Perms::of(&[Perm::Speak]));
        form.overrides = vec![saved[0], saved[2], dj];
        let set = |o: Override| C2S::SetOverride { channel: 4, role: o.role, allow: o.allow(), deny: o.deny() };
        let cleared = Override::inheriting(RoleId::MODERATOR);
        assert_eq!(form.override_changes(4, &saved), [set(cleared), set(dj)]);
        assert_eq!(form.changed_settings(&saved), 2);
    }

    #[test]
    fn deleting_says_what_goes_with_it_and_where_people_go() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(delete_note(&[], 0, "Lobby"), "Nobody is in it.");
        assert_eq!(delete_note(&names(&["Duo queue"]), 0, "Lobby"), "Duo queue is deleted with it.");
        assert_eq!(
            delete_note(&names(&["Duo queue"]), 2, "Lobby"),
            "Duo queue is deleted with it. The 2 people inside move to Lobby."
        );
        assert_eq!(
            delete_note(&names(&["A", "B", "C", "D"]), 1, "Lobby"),
            "A, B and 2 more are deleted with it. The person inside moves to Lobby."
        );
    }
}
