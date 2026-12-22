//! Dialogs about one channel: creating or editing it and its permissions,
//! joining with a password, deleting it, and claiming the server.

use rune::{El, Transition, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, NumberField, NumberFieldState, SegmentedControl, Select, SelectAppearance,
    SelectOption, Spinner, State, TextInput,
};
use t7_proto::model::ServerView;
use t7_proto::perms::{Override, Perm, Perms, RoleId, Scope, Setting};
use t7_proto::{
    C2S, ChannelId, ChannelInfo, ChannelKind, ChannelSettings, Identity, MAX_CHANNEL_DEPTH, MAX_CHANNEL_NAME_LEN,
    MAX_CHANNEL_TOPIC_LEN, PasswordChange,
};

use super::root::{DialogKind, Ui};
use super::server_settings::perm_label;
use super::widgets;
use super::{App, default_channel_name, manages};
use crate::bindings::Action;
use crate::icons;
use crate::theme::{self, kit, space};

/// The channel-related dialog on screen, if any (one at a time).
pub(super) enum ChannelDialog {
    Form(Box<ChannelForm>),
    Password { channel: ChannelId, name: String, password: rune::TextEdit },
    Delete { channel: ChannelId, name: String, sub_channels: Vec<String>, occupants: usize },
    ClaimOwnership { token: rune::TextEdit },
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
    pub(super) overrides: Vec<Override>,
    pub(super) permissions_role: RoleId,
    /// The size limit's field while it's being typed in; `limit` holds the number.
    pub(super) limit_field: NumberFieldState,
    /// Whether the permissions tab's role menu is open.
    pub(super) role_menu: bool,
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
            self.channel_dialog = Some(ChannelDialog::Password {
                channel,
                name,
                password: widgets::with_caret(rune::TextEdit::default()),
            });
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
            name: widgets::with_caret(rune::TextEdit::default()),
            topic: rune::TextEdit::default(),
            limited: false,
            limit: 5,
            had_password: false,
            protected: false,
            password: rune::TextEdit::default(),
            temporary: !permanent || parent_temporary,
            overrides: Vec::new(),
            permissions_role: RoleId::EVERYONE,
            limit_field: NumberFieldState::empty(),
            role_menu: false,
        })));
    }

    pub(super) fn open_edit_channel(&mut self, channel: ChannelId) {
        let Some(view) = &self.view else { return };
        let Some(ch) = view.channels.get(&channel) else { return };
        let may_rename = view.may_rename(channel);
        let tab = if may_rename { FormTab::Channel } else { FormTab::Permissions };
        let mut name = rune::TextEdit::new(ch.name.clone());
        name.focused = may_rename;
        self.channel_dialog = Some(ChannelDialog::Form(Box::new(ChannelForm {
            editing: Some(channel),
            parent: ch.parent,
            kind: ch.kind,
            tab,
            name,
            topic: rune::TextEdit::new(ch.topic.clone()),
            limited: ch.max_clients.is_some(),
            limit: ch.max_clients.unwrap_or(5),
            had_password: ch.has_password,
            protected: ch.has_password,
            password: rune::TextEdit::default(),
            temporary: ch.temporary,
            overrides: ch.overrides.clone(),
            permissions_role: RoleId::EVERYONE,
            limit_field: NumberFieldState::empty(),
            role_menu: false,
        })));
    }

    pub(super) fn open_claim_ownership(&mut self) {
        self.channel_dialog =
            Some(ChannelDialog::ClaimOwnership { token: widgets::with_caret(rune::TextEdit::default()) });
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

/// The open channel form, to edit from a handler.
fn form_mut(app: &mut App) -> Option<&mut ChannelForm> {
    match &mut app.channel_dialog {
        Some(ChannelDialog::Form(form)) => Some(&mut **form),
        _ => None,
    }
}

impl App {
    /// Sets what the channel being edited says about `perm` for `role`.
    fn set_channel_override(&mut self, role: RoleId, perm: Perm, setting: Setting) {
        let Some(form) = form_mut(self) else { return };
        let mut set = override_of(&form.overrides, role);
        set.set(perm, setting);
        form.overrides.retain(|o| o.role != role);
        if !set.is_empty() {
            form.overrides.push(set);
        }
    }
}

/// Create, edit, join with a password, delete, or claim ownership.
pub(super) fn channel_dialog(app: &App, ui: &mut Ui) {
    let Some(dialog) = &app.channel_dialog else { return };
    let kind = DialogKind::Channel;
    match dialog {
        ChannelDialog::Form(form) => channel_form(app, form, ui),
        ChannelDialog::Password { name, password, .. } => {
            let input = TextInput::new(password)
                .secure()
                .width(None)
                .on_edit_opt(|app: &mut App| match &mut app.channel_dialog {
                    Some(ChannelDialog::Password { password, .. }) => Some(password),
                    _ => None,
                })
                .build(kit())
                .key("dialog-channel-password");
            let ready = !password.text.is_empty();
            widgets::dialog(kind, &format!("Join {name}"))
                .description("This channel has a password.")
                .child(widgets::field("Password", input))
                .footer(widgets::footer([widgets::cancel(kind), widgets::submit(kind, "Join", ready)]))
                .build(kit(), ui.layer);
        }
        ChannelDialog::Delete { name, sub_channels, occupants, .. } => {
            let default = app.view.as_ref().map_or_else(|| "the default channel".to_owned(), default_channel_name);
            // Deleting has no shortcut, so the button acts itself.
            let delete = widgets::danger("Delete")
                .on_press(|app: &mut App| app.submit_channel_dialog())
                .build(kit())
                .key(format!("{}-submit", kind.key()));
            widgets::dialog(kind, &format!("Delete {name}?"))
                .description(delete_note(sub_channels, *occupants, &default))
                .body_padded(false)
                .footer(widgets::footer([widgets::cancel(kind), delete]))
                .build(kit(), ui.layer);
        }
        ChannelDialog::ClaimOwnership { token, .. } => {
            let input = TextInput::new(token)
                .secure()
                .placeholder("Paste the token from the server log")
                .width(None)
                .on_edit_opt(|app: &mut App| match &mut app.channel_dialog {
                    Some(ChannelDialog::ClaimOwnership { token, .. }) => Some(token),
                    _ => None,
                })
                .build(kit())
                .key("dialog-channel-token");
            let ready = !token.text.trim().is_empty();
            widgets::dialog(kind, "Claim ownership")
                .description(
                    "The owner can do everything and hands out roles. The server prints a claim token in its \
                     log until someone claims it. It works once.",
                )
                .child(widgets::field("Claim token", input))
                .footer(widgets::footer([widgets::cancel(kind), widgets::submit(kind, "Claim", ready)]))
                .build(kit(), ui.layer);
        }
    }
}

/// Creating or editing a channel: its settings, or its permissions and moderators.
fn channel_form(app: &App, form: &ChannelForm, ui: &mut Ui) {
    let kind = DialogKind::Channel;
    let cx = FormContext::new(app.view.as_ref(), form);
    let (noun, general) = match form.kind {
        ChannelKind::Voice => ("channel", "Channel"),
        ChannelKind::Category => ("category", "Category"),
        ChannelKind::Lobby => ("lobby", "Lobby"),
    };
    let title = match (&form.editing, &cx.parent_name) {
        (Some(_), _) => format!("Edit {}", form.name.text),
        (None, Some(parent)) => format!("New {noun} in {parent}"),
        (None, None) => format!("New {noun}"),
    };
    let tabs = if cx.moderators.is_some() {
        let picked = usize::from(form.tab == FormTab::Permissions);
        let tabs = SegmentedControl::new(&[general, "Permissions"], Some(picked))
            .key("channel-form-tab")
            .label("Show")
            .width(None)
            .as_tabs()
            .on_pick(|app: &mut App, i: usize, _: &mut Tx| {
                if let Some(form) = form_mut(app) {
                    form.tab = if i == 0 { FormTab::Channel } else { FormTab::Permissions };
                }
            })
            .build(kit());
        Some(tabs)
    } else if cx.kinds.len() > 1 {
        let labels: Vec<&str> = cx.kinds.iter().map(|(_, label)| *label).collect();
        let kinds: Vec<ChannelKind> = cx.kinds.iter().map(|(kind, _)| *kind).collect();
        let picked = kinds.iter().position(|k| *k == form.kind);
        let kinds = SegmentedControl::new(&labels, picked)
            .key("channel-form-kind")
            .label("Kind")
            .width(None)
            .on_pick(move |app: &mut App, i: usize, _: &mut Tx| {
                if let Some(form) = form_mut(app) {
                    form.kind = kinds[i];
                }
            })
            .build(kit());
        Some(kinds)
    } else {
        None
    };

    let saved = cx.saved_overrides.as_deref().unwrap_or_default();
    let mut menus = Vec::new();
    let permissions = app.view.as_ref().zip(form.editing).filter(|_| form.tab == FormTab::Permissions);
    let body = if let Some((view, channel)) = permissions {
        col()
            .w_full()
            .gap(space::MD)
            .child(permissions_tab(view, channel, form, &mut menus))
            .children(cx.moderators.as_deref().and_then(|list| moderator_list(form.kind, list)))
    } else {
        let note = (cx.kinds.len() > 1 || form.kind != ChannelKind::Voice).then(|| {
            // The note follows the kind picked, so it changes with the picker.
            widgets::hint(kind_note(form.kind))
                .key(format!("channel-kind-note-{}", form.kind as u8))
                .transition(Transition::opacity())
        });
        let moderator_note = (cx.may_rename && !cx.may_manage)
            .then(|| widgets::hint("As its moderator you can change the name and topic."));
        col().w_full().gap(space::LG).children(note).child(channel_fields(form, &cx)).children(moderator_note)
    };

    let ready = !form.name.text.trim().is_empty();
    let changes = if form.tab == FormTab::Permissions { form.changed_settings(saved) } else { 0 };
    let counted = (changes > 0).then(|| {
        let words = if changes == 1 { "1 change".to_owned() } else { format!("{changes} changes") };
        text(words)
            .font(theme::text().small)
            .color(kit().c.text_faint)
            .key("channel-form-changes")
            .transition(Transition::opacity())
    });
    let label = if form.editing.is_some() { "Save" } else { "Create" };
    let footer = row()
        .w_full()
        .gap(space::MD)
        .items_center()
        .children(counted)
        .child(el().grow(1.0))
        .child(widgets::cancel(kind))
        .child(widgets::submit(kind, label, ready));
    widgets::dialog(kind, &title)
        .child(col().w_full().gap(space::LG).children(tabs).child(body))
        .footer(footer)
        .build(kit(), ui.layer);
    // The role menu opens over the dialog, so it goes on the layer after it.
    ui.layer.extend(menus);
}

/// The channel tab: name, topic, password and size limit. A category or lobby
/// has only the first two, and only those who manage the channel change the
/// last two.
fn channel_fields(form: &ChannelForm, cx: &FormContext) -> El {
    let name = TextInput::new(&form.name)
        .placeholder("e.g. Squad")
        .max_len(MAX_CHANNEL_NAME_LEN)
        .width(None)
        .disabled(!cx.may_rename)
        .on_edit_opt(|app: &mut App| form_mut(app).map(|form| &mut form.name))
        .build(kit())
        .key("channel-name");
    let topic = TextInput::new(&form.topic)
        .placeholder("Optional")
        .max_len(MAX_CHANNEL_TOPIC_LEN)
        .width(None)
        .disabled(!cx.may_rename)
        .on_edit_opt(|app: &mut App| form_mut(app).map(|form| &mut form.topic))
        .build(kit())
        .key("channel-topic");
    let mut fields =
        col().w_full().gap(space::LG).child(widgets::field("Name", name)).child(widgets::field("Topic", topic));
    if form.kind != ChannelKind::Voice {
        return fields;
    }
    let manage = cx.may_manage;
    if form.had_password {
        let protect = widgets::switch_row(
            "channel-protected",
            "Password protected",
            None,
            form.protected,
            manage,
            |app: &mut App| {
                if let Some(form) = form_mut(app) {
                    form.protected = !form.protected;
                }
            },
        );
        fields = fields.child(protect);
    }
    if !form.had_password || form.protected {
        let (label, note) =
            if form.had_password { ("New password", "Empty keeps the current one") } else { ("Password", "Optional") };
        let password = TextInput::new(&form.password)
            .secure()
            .placeholder(note)
            .width(None)
            .disabled(!manage)
            .on_edit_opt(|app: &mut App| form_mut(app).map(|form| &mut form.password))
            .build(kit())
            .key("channel-password");
        // Turning protection back on brings the field back in.
        fields = fields.child(
            widgets::field(label, password)
                .key("channel-password-field")
                .transition(Transition::opacity().combined(Transition::offset(0.0, -6.0))),
        );
    }
    let limit = widgets::switch_row(
        "channel-limited",
        "Limit how many can join",
        None,
        form.limited,
        manage,
        |app: &mut App| {
            if let Some(form) = form_mut(app) {
                form.limited = !form.limited;
            }
        },
    );
    fields = fields.child(limit);
    if form.limited {
        let number = NumberField::new(&form.limit_field)
            .label("Most people")
            .range(1.0..=1000.0)
            .integer()
            .stepper(true)
            .width(Some(110.0))
            .controlled_value(Some(f64::from(form.limit)))
            .disabled(!manage)
            .on_edit_opt(|app: &mut App| form_mut(app).map(|form| &mut form.limit_field))
            .on_change(|app: &mut App, value: Option<f64>| {
                if let (Some(form), Some(value)) = (form_mut(app), value) {
                    // In range and whole, as the field allows.
                    form.limit = value.clamp(1.0, 1000.0) as u32;
                }
            })
            .build(kit())
            .key("channel-limit");
        let ink = if manage { kit().c.text_muted } else { kit().c.text_faint };
        // The number slides in under the switch that asked for it.
        let line = row()
            .gap(space::MD)
            .items_center()
            .child(number)
            .child(text("people").font(theme::text().body).color(ink))
            .key("channel-limit-row")
            .transition(Transition::opacity().combined(Transition::offset(0.0, -6.0)));
        fields = fields.child(line);
    }
    if form.editing.is_none() {
        fields = if cx.may_create_permanent {
            let temporary = widgets::switch_row(
                "channel-temporary",
                "Temporary",
                Some("Deleted when the last person leaves."),
                form.temporary,
                true,
                |app: &mut App| {
                    if let Some(form) = form_mut(app) {
                        form.temporary = !form.temporary;
                    }
                },
            );
            fields.child(temporary)
        } else {
            fields.child(widgets::hint("Temporary: deleted when the last person leaves. You'll move into it."))
        };
    }
    fields
}

/// What the channel says about each permission for one role, picked from a menu.
fn permissions_tab(view: &ServerView, channel: ChannelId, form: &ChannelForm, menus: &mut Vec<El>) -> El {
    let (Some(roles), Some(saved)) = (&view.roles, view.channels.get(&channel)) else {
        return Spinner::new().size(18.0).build(kit());
    };
    // A role deleted while the dialog is open falls back to Everyone.
    let role = Some(form.permissions_role).filter(|&r| roles.role(r).is_some()).unwrap_or(RoleId::EVERYONE);
    let name = |role: RoleId| roles.role(role).map_or("Everyone", |r| r.name.as_str());
    let options: Vec<SelectOption> = roles
        .ranked
        .iter()
        .map(|r| r.id)
        .chain([RoleId::EVERYONE])
        .map(|id| {
            let set = form.overrides.iter().any(|o| o.role == id);
            let label = if set { format!("{}  •", name(id)) } else { name(id).to_owned() };
            SelectOption::new(id.0.to_string(), label)
        })
        .collect();
    let picker = Select::options("channel-permissions-role", &options)
        .label("Role")
        .current(Some(&role.0.to_string()))
        .current_label(Some(name(role)))
        .appearance(SelectAppearance::Field)
        .fill()
        .open(form.role_menu)
        .on_toggle(|app: &mut App| {
            if let Some(form) = form_mut(app) {
                form.role_menu = !form.role_menu;
            }
        })
        .on_close(|app: &mut App| {
            if let Some(form) = form_mut(app) {
                form.role_menu = false;
            }
        })
        .on_choose(|app: &mut App, id: &str, _: &mut Tx| {
            if let (Some(form), Ok(id)) = (form_mut(app), id.parse()) {
                form.permissions_role = RoleId(id);
                form.role_menu = false;
            }
        })
        .build(kit(), menus);
    let editable = view.my_rank_in(channel) > roles.height(role);
    let note = if editable {
        "A dash inherits from the channel above. The grey word is what that gives."
    } else {
        "Only roles below yours can be changed."
    };
    let here = ChannelInfo { overrides: form.overrides.clone(), ..saved.clone() };
    let inherited = roles.inherited(role, &here, view);
    let was = override_of(&saved.overrides, role);
    let now = override_of(&form.overrides, role);
    let rows = Perms::CHANNEL.iter().map(|perm| {
        let setting = now.get(perm);
        let gives = (setting == Setting::Inherit).then(|| if inherited.has(perm) { "allowed" } else { "denied" });
        permission_row(perm, setting, gives, setting != was.get(perm), editable, role)
    });
    // Each role's settings are a new list: picking another role fades it in.
    let list = widgets::group(rows).key(format!("channel-permissions-{}", role.0)).transition(Transition::opacity());
    col().w_full().gap(space::SM).child(widgets::field("Role", picker)).child(widgets::hint(note)).child(list)
}

/// One permission: its name, a dot when it differs from what's saved, what
/// inheriting gives, and deny / inherit / allow.
fn permission_row(
    perm: Perm,
    setting: Setting,
    gives: Option<&str>,
    changed: bool,
    editable: bool,
    role: RoleId,
) -> El {
    let c = &kit().c;
    const SETTINGS: [Setting; 3] = [Setting::Deny, Setting::Inherit, Setting::Allow];
    let picked = SETTINGS.iter().position(|s| *s == setting);
    let mut tri = SegmentedControl::new(&["Deny", "Inherit", "Allow"], picked)
        .key(format!("perm-{}", perm.key()))
        .label(perm_label(perm))
        .icon_only(true)
        .segment_size(30.0, 24.0)
        .icon_with(0, |ink| icons::icon(&icons::CLOSE, 14.0, ink))
        .icon_with(1, |ink| icons::icon(&icons::MINUS, 14.0, ink))
        .icon_with(2, |ink| icons::icon(&icons::CHECK, 14.0, ink))
        .help(0, "Deny")
        .help(1, "Inherit")
        .help(2, "Allow")
        .segment_active_tint(0, c.danger.bg, c.danger.fg)
        .segment_active_tint(2, c.success.bg, c.success.fg)
        .on_pick(move |app: &mut App, i: usize, _: &mut Tx| app.set_channel_override(role, perm, SETTINGS[i]));
    if !editable {
        for i in 0..SETTINGS.len() {
            tri = tri.segment_state(i, State::Disabled);
        }
    }
    let ink = if editable { c.text_base } else { c.text_faint };
    // The dot pops in on the first change and out when it's put back.
    let dot = changed.then(|| {
        widgets::dot(c.text_accent, 6.0)
            .key(format!("perm-{}-changed", perm.key()))
            .transition(Transition::scale(0.2).allow_small_scale().combined(Transition::opacity()))
    });
    let gives = gives.map(|word| {
        text(word.to_owned())
            .font(theme::text().small)
            .color(c.text_faint)
            .key(format!("perm-{}-gives", perm.key()))
            .transition(Transition::opacity())
    });
    row()
        .gap(space::MD)
        .items_center()
        .child(text(perm_label(perm)).font(theme::text().body).color(ink))
        .children(dot)
        .child(el().grow(1.0))
        .children(gives)
        .child(tri.build(kit()))
}

/// The channel's moderators, each with a button that takes them off. A
/// category nobody moderates shows nothing.
fn moderator_list(kind: ChannelKind, list: &[(Identity, Option<String>)]) -> Option<El> {
    if kind == ChannelKind::Category && list.is_empty() {
        return None;
    }
    let c = &kit().c;
    let empty = widgets::hint("Nobody yet. Right-click someone in this channel to make them a moderator.");
    let rows = list.iter().map(|(identity, nickname)| {
        let who = match nickname {
            Some(name) => row()
                .gap(space::MD)
                .items_center()
                .child(widgets::avatar(name, 20.0))
                .child(text(name.clone()).font(theme::text().body).color(c.text_base)),
            None => row()
                .gap(space::MD)
                .items_center()
                .child(text(identity.to_string()).font(theme::text().mono).color(c.text_muted))
                .child(text("offline").font(theme::text().small).color(c.text_faint)),
        };
        let identity = *identity;
        let remove = Button::new("Remove")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |app: &mut App| app.remove_moderator(identity))
            .build(kit());
        // A moderator taken off folds away once the server agrees.
        row()
            .gap(space::MD)
            .items_center()
            .child(who)
            .child(el().grow(1.0))
            .child(remove)
            .key(format!("moderator-{identity}"))
            .transition(Transition::opacity().combined(Transition::offset(0.0, -4.0)))
    });
    let list = if list.is_empty() { empty } else { widgets::group(rows) };
    Some(col().w_full().gap(space::SM).child(widgets::section("Moderators")).child(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_a_short_window_the_permissions_scroll_above_the_buttons() {
        use super::super::harness::{DT, center, click_segment, connected, rect, runtime, settle};
        const STAFF: ChannelId = 7;
        let mut app = connected();
        app.open_edit_channel(STAFF);
        let mut rt = runtime(app, crate::shell::MIN_SIZE);
        settle(&mut rt);
        click_segment(&mut rt, "channel-form-tab", 1, 2);
        settle(&mut rt);
        let last = Perms::CHANNEL.iter().last().expect("a permission");
        let last_key = format!("perm-{}", last.key());
        let buttons = rect(&rt, &format!("{}-submit", DialogKind::Channel.key()))[1];
        assert!(center(&rt, &last_key).1 > buttons, "the last permission starts out of sight");
        let (x, y) = center(&rt, &format!("perm-{}", Perm::View.key()));
        rt.wheel(x, y, -2000.0);
        rt.frame(DT);
        settle(&mut rt);
        assert!(center(&rt, &last_key).1 < buttons);
        click_segment(&mut rt, &last_key, 0, 3);
        settle(&mut rt);
        let form = form_mut(&mut rt.state).expect("the form");
        assert_eq!(override_of(&form.overrides, form.permissions_role).get(last), Setting::Deny);
    }

    #[test]
    fn saving_permissions_sends_only_the_roles_that_changed() {
        use super::super::harness::{Rt, SMALL, click, click_segment, connected, runtime, sent, settle, shows};
        const STAFF: ChannelId = 7;
        let edit = || {
            let mut app = connected();
            app.open_edit_channel(STAFF);
            let mut rt = runtime(app, (SMALL.0, 1100.0));
            settle(&mut rt);
            click_segment(&mut rt, "channel-form-tab", 1, 2);
            settle(&mut rt);
            sent(&rt);
            rt
        };
        // Everyone may not see Staff, and moderators may.
        let set = |rt: &mut Rt, role: RoleId, perm: Perm, segment: usize| {
            rt.update(move |app: &mut App, _| form_mut(app).expect("the form").permissions_role = role);
            settle(rt);
            click_segment(rt, &format!("perm-{}", perm.key()), segment, 3);
            settle(rt);
        };
        let (deny, inherit, allow) = (0, 1, 2);
        let overrides = |rt: &Rt| -> Vec<C2S> {
            sent(rt).into_iter().filter(|said| matches!(said, C2S::SetOverride { .. })).collect()
        };

        let mut rt = edit();
        set(&mut rt, RoleId::MODERATOR, Perm::View, inherit);
        assert!(shows(&rt, "1 change"));
        set(&mut rt, RoleId::ADMIN, Perm::Speak, allow);
        set(&mut rt, RoleId::ADMIN, Perm::Join, deny);
        assert!(shows(&rt, "3 changes"));
        click(&mut rt, "dialog-channel-submit");
        let (speak, join) = (Perms::of(&[Perm::Speak]), Perms::of(&[Perm::Join]));
        let mut said = overrides(&rt);
        said.sort_by_key(|said| matches!(said, C2S::SetOverride { role: RoleId::ADMIN, .. }));
        assert_eq!(
            said,
            [
                C2S::SetOverride {
                    channel: STAFF,
                    role: RoleId::MODERATOR,
                    allow: Perms::default(),
                    deny: Perms::default()
                },
                C2S::SetOverride { channel: STAFF, role: RoleId::ADMIN, allow: speak, deny: join },
            ],
            "Everyone's setting is as it was, so it isn't sent"
        );

        let mut rt = edit();
        set(&mut rt, RoleId::EVERYONE, Perm::View, allow);
        set(&mut rt, RoleId::EVERYONE, Perm::View, deny);
        assert!(!shows(&rt, "1 change"), "put back");
        click(&mut rt, "dialog-channel-submit");
        assert_eq!(overrides(&rt), []);
    }

    #[test]
    fn a_dash_says_what_it_gives_with_the_changes_so_far() {
        use super::super::harness::{Rt, SMALL, click_segment, connected, runtime, settle};
        // Everyone may not see Staff, and moderators may.
        let mut app = connected();
        app.open_edit_channel(7);
        let mut rt = runtime(app, (SMALL.0, 1100.0));
        settle(&mut rt);
        click_segment(&mut rt, "channel-form-tab", 1, 2);
        let mut view_of = |role: RoleId, segment: usize| {
            rt.update(move |app: &mut App, _| form_mut(app).expect("the form").permissions_role = role);
            settle(&mut rt);
            click_segment(&mut rt, "perm-view", segment, 3);
            settle(&mut rt);
            let gives = |rt: &Rt| {
                rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some("perm-view-gives"))?.text
            };
            gives(&rt)
        };
        let (deny, inherit, allow) = (0, 1, 2);
        assert_eq!(view_of(RoleId::MODERATOR, inherit).as_deref(), Some("denied"), "as everyone is");
        assert_eq!(view_of(RoleId::EVERYONE, allow), None, "it says so itself");
        assert_eq!(view_of(RoleId::MODERATOR, inherit).as_deref(), Some("allowed"));
        assert_eq!(view_of(RoleId::EVERYONE, inherit).as_deref(), Some("allowed"), "as in the whole server");
        assert_eq!(view_of(RoleId::EVERYONE, deny), None);
    }

    /// A moderator may rename a channel, others may set its permissions, and
    /// some may do both. A new name can be typed only by those who may rename.
    #[test]
    fn people_change_only_what_they_may_about_a_channel() {
        use t7_proto::S2C;
        use t7_proto::perms::{ChannelPerms, Permissions};

        use super::super::harness::{
            LARGE, Rt, click, click_segment, connected, runtime, sent, settle, shows, type_text,
        };
        const RANKED: ChannelId = 3;
        const NOTE: &str = "As its moderator you can change the name and topic.";
        for (perm, rename) in [
            (Perm::Kick, true),
            (Perm::ManagePermissions, false),
            (Perm::ManagePermissions, true),
            (Perm::ManageChannels, true),
        ] {
            let mut app = connected();
            let view = app.view.as_mut().expect("connected");
            let may = ChannelPerms { perms: Perms::of(&[Perm::View, Perm::Join, perm]), rename };
            let channels = view.channels.keys().map(|&c| (c, may)).collect();
            view.apply(&S2C::Permissions(Permissions { server: Perms::of(&[Perm::View]), channels }));
            app.open_edit_channel(RANKED);
            let mut rt = runtime(app, LARGE);
            settle(&mut rt);
            let has = |rt: &Rt, key: &str| rt.elements().iter().any(|e| e.key.as_deref() == Some(key));
            let case = format!("{perm:?}, may rename: {rename}");
            assert_eq!(has(&rt, "channel-form-tab"), perm == Perm::ManagePermissions, "{case}");
            assert_eq!(has(&rt, "channel-name"), rename, "{case}: opens where there is something to change");
            assert_eq!(shows(&rt, NOTE), rename && perm != Perm::ManageChannels, "{case}");
            sent(&rt);
            if !rename {
                click_segment(&mut rt, "channel-form-tab", 0, 2);
                settle(&mut rt);
                click(&mut rt, "channel-name");
            }
            type_text(&mut rt, "!");
            click(&mut rt, "dialog-channel-submit");
            let said = sent(&rt);
            let renamed =
                |said: &C2S| matches!(said, C2S::EditChannel { id: RANKED, settings } if settings.name.contains('!'));
            assert_eq!(said.iter().filter(|said| renamed(said)).count(), usize::from(rename), "{case}: {said:?}");
            assert_eq!(said.len(), usize::from(rename), "{case}: {said:?}");
        }
    }

    #[test]
    fn creating_a_channel_sends_what_was_typed() {
        use super::super::harness::{LARGE, click, connected, runtime, settle, type_text};
        let mut app = connected();
        app.open_create_channel(Some(2));
        let mut rt = runtime(app, LARGE);
        settle(&mut rt);
        click(&mut rt, "channel-name");
        type_text(&mut rt, "Squad");
        click(&mut rt, "channel-topic");
        type_text(&mut rt, "Duos only");
        click(&mut rt, "channel-password");
        type_text(&mut rt, "hunter2");
        click(&mut rt, "channel-limited-switch");
        click(&mut rt, "channel-temporary-switch");
        settle(&mut rt);
        click(&mut rt, "dialog-channel-submit");
        let settings = ChannelSettings {
            name: "Squad".into(),
            topic: "Duos only".into(),
            max_clients: Some(5),
            password: PasswordChange::Set("hunter2".into()),
        };
        let create = C2S::CreateChannel { parent: Some(2), settings, temporary: true, kind: ChannelKind::Voice };
        assert_eq!(rt.state.net.said.lock().unwrap().last(), Some(&create));
        assert!(rt.state.channel_dialog.is_none(), "the dialog closes once it's sent");
    }

    #[test]
    fn deleting_says_what_goes_with_it_and_where_people_go() {
        use super::super::harness::{LARGE, connected, runtime, settle, shows};
        for (channel, note) in [
            (6, "Nobody is in it."),
            (4, "Nobody is in it."),
            (5, "The person inside moves to Lobby."),
            (3, "Duo queue is deleted with it. The 2 people inside move to Lobby."),
            (2, "Ranked and Duo queue are deleted with it. The 5 people inside move to Lobby."),
            (7, "Office and Meeting room are deleted with it. The person inside moves to Lobby."),
        ] {
            let mut app = connected();
            app.open_delete_channel(channel);
            let mut rt = runtime(app, LARGE);
            settle(&mut rt);
            assert!(shows(&rt, note), "deleting channel {channel}: {:?}", super::super::harness::visible_strings(&rt));
        }
    }
}
