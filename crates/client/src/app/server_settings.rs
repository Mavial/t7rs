//! The server settings dialog: roles with their permissions and members, the
//! ban list, and the upload limit.

use rune::{El, PayloadHover, PointerEvent, ScrollSpec, Span, Transition, Tx, col, el, rich, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl, Spinner, TextInput};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Perms, Rank, RoleChange, RoleId, Roles};
use t7_proto::{BanInfo, C2S, MAX_ROLE_NAME_LEN};

use super::App;
use super::files::{limit_from_gb, limit_in_gb};
use super::root::{DialogKind, Ui};
use super::widgets;
use crate::bindings::Action;
use crate::theme::{self, CONTROL_H, kit, space};

/// A role being dragged to a new place in the list.
pub(super) struct DragRole(pub(super) RoleId);

pub(super) struct ServerSettings {
    pub(super) tab: SettingsTab,
    /// The ban list; `None` until the server sends it.
    pub(super) bans: Option<Vec<BanInfo>>,
    pub(super) picked: Pick,
    /// The picked role's name as typed.
    pub(super) name_draft: rune::TextEdit,
    /// The new role's name while one is being added.
    pub(super) adding_role: Option<rune::TextEdit>,
    /// The upload limit in GB as typed.
    pub(super) limit_draft: rune::TextEdit,
    /// The limit the draft was last filled from.
    pub(super) limit_known: Option<u64>,
    /// The role `name_draft` was filled from, while its field has focus.
    pub(super) draft_of: Option<RoleId>,
    /// The role being dragged, and the place it would land.
    pub(super) dragging: Option<RoleId>,
    pub(super) drop_at: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsTab {
    Roles,
    Bans,
    Files,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    Owner,
    Role(RoleId),
    Everyone,
}

/// Element keys the submit binding looks for.
pub(super) const ROLE_NAME: &str = "new-role-name";
pub(super) const ADD_ROLE: &str = "role-add";

/// The element key of a role's name field.
pub(super) fn role_name_key(id: RoleId) -> String {
    format!("role-name-{}", id.0)
}

impl ServerSettings {
    /// What the submit binding does with `focus`, the focused element's key.
    pub(super) fn role_submit_action(&self, focus: Option<&str>) -> Option<Action> {
        if self.tab != SettingsTab::Roles {
            return None;
        }
        let focus = focus?;
        if self.adding_role.is_some() && (focus == ROLE_NAME || focus == ADD_ROLE) {
            return Some(Action::CreateRole);
        }
        (self.picked_name_key().as_deref() == Some(focus)).then_some(Action::RenameRole)
    }

    /// The element key of the picked role's name field.
    pub(super) fn picked_name_key(&self) -> Option<String> {
        match self.picked {
            Pick::Role(id) => Some(role_name_key(id)),
            Pick::Owner | Pick::Everyone => None,
        }
    }
}

pub(super) fn perm_label(perm: Perm) -> &'static str {
    match perm {
        Perm::View => "View channels",
        Perm::Join => "Join channels",
        Perm::Speak => "Speak",
        Perm::SendMessages => "Send messages",
        Perm::Bypass => "Join full or locked channels",
        Perm::CreateTemporary => "Create temporary channels",
        Perm::ManageChannels => "Manage channels",
        Perm::ManagePermissions => "Manage channel permissions",
        Perm::MoveMembers => "Move members",
        Perm::MuteMembers => "Mute members",
        Perm::Kick => "Kick",
        Perm::Ban => "Ban",
        Perm::ManageRoles => "Manage roles",
        Perm::ManageMessages => "Manage messages",
    }
}

impl App {
    pub(super) fn open_server_settings(&mut self) {
        let Some(view) = &self.view else { return };
        let tab = if view.may(Perm::ManageRoles) { SettingsTab::Roles } else { SettingsTab::Bans };
        if view.may(Perm::Ban) {
            self.net.send(C2S::ListBans);
        }
        let picked = Pick::Role(RoleId::MODERATOR);
        self.server_settings = Some(ServerSettings {
            tab,
            bans: None,
            picked,
            name_draft: rune::TextEdit::default(),
            adding_role: None,
            limit_draft: rune::TextEdit::default(),
            limit_known: None,
            draft_of: None,
            dragging: None,
            drop_at: None,
        });
    }

    /// Adds the role being named, if it has a name.
    pub(super) fn create_role(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        let Some(name) = settings.adding_role.as_ref().map(|edit| edit.text.trim().to_owned()) else { return };
        if !name.is_empty() {
            self.net.send(C2S::ChangeRoles(RoleChange::Create { name }));
            settings.adding_role = None;
        }
    }

    /// Renames the role being typed in (else the picked one) to its draft,
    /// when that is a new name.
    pub(super) fn rename_role(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let picked = match settings.picked {
            Pick::Role(id) => Some(id),
            Pick::Owner | Pick::Everyone => None,
        };
        let Some(id) = settings.draft_of.or(picked) else { return };
        let Some(role) = self.view.as_ref().and_then(|view| view.roles.as_ref()?.role(id)) else { return };
        let name = settings.name_draft.text.trim();
        if !name.is_empty() && name != role.name {
            self.net.send(C2S::ChangeRoles(RoleChange::Rename { id, name: name.to_owned() }));
        }
    }
}

/// The open settings, to change from a handler.
fn settings_mut(app: &mut App) -> Option<&mut ServerSettings> {
    app.server_settings.as_mut()
}

impl App {
    fn change_roles(&self, change: RoleChange) {
        self.net.send(C2S::ChangeRoles(change));
    }

    fn pick_role(&mut self, pick: Pick) {
        if let Some(settings) = settings_mut(self) {
            settings.picked = pick;
        }
    }

    /// A role dropped `y` points down the list: moves it to that place, or
    /// the highest one under your own role.
    fn drop_role(&mut self, id: RoleId, y: f32) {
        let Some(roles) = self.view.as_ref().and_then(|v| v.roles.as_ref()) else { return };
        let Some(view) = &self.view else { return };
        let from = roles.ranked.iter().position(|r| r.id == id);
        let to = drop_slot(roles, my_rank(view, roles), y);
        if from.is_some() && from != Some(to) {
            let position = u32::try_from(to).unwrap_or(u32::MAX);
            self.change_roles(RoleChange::Move { id, position });
        }
    }

    /// Follows a role being dragged over the list: where it would land.
    fn hover_roles(&mut self, hover: &PayloadHover) {
        let slot = match (hover.point(), self.view.as_ref()) {
            (Some(point), Some(view)) if !hover.left() => {
                view.roles.as_ref().map(|roles| drop_slot(roles, my_rank(view, roles), point.y))
            }
            _ => None,
        };
        if let Some(settings) = settings_mut(self) {
            settings.drop_at = slot;
        }
    }
}

/// The place `y` points down the ranked list is over, kept under your own role.
fn drop_slot(roles: &Roles, mine: Rank, y: f32) -> usize {
    let last = roles.ranked.len().saturating_sub(1);
    let over = ((y / ROLE_PITCH).floor().max(0.0) as usize).min(last);
    let highest = (0..roles.ranked.len()).find(|&i| mine > roles.height_at(i)).unwrap_or(last);
    over.max(highest)
}

fn my_rank(view: &ServerView, roles: &Roles) -> Rank {
    view.me().map_or(Rank::EVERYONE, |me| roles.rank(me.identity))
}

/// Taller than this the tabs leave room around them; never shorter than the floor.
const TAB_BODY_H: f32 = 480.0;
const AROUND_TAB_BODY_H: f32 = 170.0;
const ROLE_LIST_W: f32 = 180.0;
/// One role row and the gap under it.
const ROLE_PITCH: f32 = CONTROL_H + space::XXS;

/// Roles, bans and the server's file limit, on tabs that follow what you may do.
pub(super) fn server_settings_dialog(app: &App, ui: &mut Ui) {
    let (Some(settings), Some(view)) = (&app.server_settings, &app.view) else { return };
    let kind = DialogKind::ServerSettings;
    let tabs: Vec<(SettingsTab, &str)> = [
        (SettingsTab::Roles, "Roles", Perm::ManageRoles),
        (SettingsTab::Bans, "Bans", Perm::Ban),
        (SettingsTab::Files, "Files", Perm::ManageRoles),
    ]
    .into_iter()
    .filter(|(tab, _, perm)| view.may(*perm) && (*tab != SettingsTab::Files || app.files.limit.is_some()))
    .map(|(tab, label, _)| (tab, label))
    .collect();
    // A tab you lost the right to falls back to the first you still have.
    let shown = tabs.iter().map(|(tab, _)| *tab).find(|tab| *tab == settings.tab).or(tabs.first().map(|t| t.0));
    let (_, window_h) = ui.cx.window_size();
    let body_h = (window_h - AROUND_TAB_BODY_H).clamp(160.0, TAB_BODY_H);
    let body = match (shown, &view.roles) {
        (None, _) => widgets::hint("You may no longer change this server's settings."),
        (Some(SettingsTab::Roles), Some(roles)) => roles_tab(app, view, roles, settings),
        (Some(SettingsTab::Roles), None) => Spinner::new().size(18.0).build(kit()),
        (Some(SettingsTab::Bans), _) => bans_tab(settings.bans.as_deref()),
        (Some(SettingsTab::Files), _) => app.files.limit.map_or_else(el, |limit| file_settings(app, settings, limit)),
    };
    // Switching tabs cross-fades the body, so the change reads as one place.
    let tab_key = shown.map_or(0, |tab| tab as u8);
    let body = body.key(format!("server-settings-tab-{tab_key}")).transition(Transition::opacity());
    // Tabs share one height, so the dialog holds still between them. A tab on
    // its own is as tall as what it shows, up to that height.
    let body = if tabs.len() > 1 {
        el().w_full().h(body_h).child(body)
    } else {
        col().w_full().max_h(body_h).child(body.min_h(0.0))
    };
    let done = widgets::primary("Done")
        .on_press(move |app: &mut App| app.dismiss(kind))
        .build(kit())
        .key(format!("{}-done", kind.key()));
    let mut dialog = widgets::dialog(kind, "Server settings").child(body).footer(widgets::footer([done]));
    if tabs.len() > 1 {
        let labels: Vec<&str> = tabs.iter().map(|(_, label)| *label).collect();
        let order: Vec<SettingsTab> = tabs.iter().map(|(tab, _)| *tab).collect();
        let picked = order.iter().position(|tab| Some(*tab) == shown);
        let picker = SegmentedControl::new(&labels, picked)
            .key("server-settings-tabs")
            .label("Show")
            .as_tabs()
            .fit()
            .on_pick(move |app: &mut App, i: usize, _: &mut Tx| {
                if let Some(settings) = settings_mut(app) {
                    settings.tab = order[i];
                }
            })
            .build(kit());
        dialog = dialog.header_action(picker);
    }
    dialog.build(kit(), ui.layer);
}

/// The roles from the owner down to everyone on the left, the picked one on the right.
fn roles_tab(app: &App, view: &ServerView, roles: &Roles, s: &ServerSettings) -> El {
    // A role deleted while picked falls back to Everyone.
    let picked = match s.picked {
        Pick::Role(id) if roles.role(id).is_none() => Pick::Everyone,
        pick => pick,
    };
    let mine = my_rank(view, roles);
    let pick_key = match picked {
        Pick::Owner => "owner".to_owned(),
        Pick::Role(id) => id.0.to_string(),
        Pick::Everyone => "everyone".to_owned(),
    };
    // Each pick is its own page: the details fade over when you pick another role.
    let details = col()
        .w_full()
        .gap(space::MD)
        .pr(space::LG)
        .pb(space::LG)
        .children(role_details(view, roles, mine, s, picked))
        .key(format!("role-details-{pick_key}"))
        .transition(Transition::opacity());
    row().w_full().h_full().gap(space::XXL).items_start().child(role_list(app, roles, mine, s, picked)).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .child(details)
            .scroll(ScrollSpec { stick_bottom: false })
            .key("role-details"),
    )
}

/// The roles in rank order: pick one, drag one below yours to rank it, or add one.
fn role_list(app: &App, roles: &Roles, mine: Rank, s: &ServerSettings, picked: Pick) -> El {
    let below = |role: RoleId| mine > roles.height(role);
    let owner = roles.owner.and_then(|o| roles.members.get(&o)).map_or("nobody yet", |m| m.nickname.as_str());
    let pickable = |row: El, pick: Pick, key: String| {
        row.on_press(move |app: &mut App| app.pick_role(pick)).focusable(true).key(key)
    };
    let ranked = roles.ranked.iter().map(|role| {
        let holders = roles.members.values().filter(|m| m.roles.contains(&role.id)).count();
        let count = if holders == 0 { String::new() } else { holders.to_string() };
        let id = role.id;
        let row = widgets::list_row(&role.name, &count, picked == Pick::Role(id));
        // The row being dragged stays behind, dimmed, while its ghost follows the pointer.
        let row = if s.dragging == Some(id) { row.opacity(0.4) } else { row };
        let row = pickable(row, Pick::Role(id), format!("role-{}", id.0));
        if !below(id) {
            return row;
        }
        row.drag_payload(DragRole(id))
            .on_payload_drag_start(move |app: &mut App, _: &rune::DragPayload, _: &mut Tx| {
                if let Some(settings) = settings_mut(app) {
                    settings.dragging = Some(id);
                }
            })
            .on_payload_drag_end(|app: &mut App, _: rune::PayloadDragOutcome, _: &mut Tx| {
                if let Some(settings) = settings_mut(app) {
                    (settings.dragging, settings.drop_at) = (None, None);
                }
            })
    });
    // Where the dragged role would land: a line between rows that slides as the pointer moves.
    let from = s.dragging.and_then(|id| roles.ranked.iter().position(|r| r.id == id));
    let line = from.zip(s.drop_at).filter(|(from, to)| from != to).map(|(from, to)| {
        let y = if to > from { (to + 1) as f32 * ROLE_PITCH } else { to as f32 * ROLE_PITCH } - space::XXS / 2.0 - 1.0;
        el().h(2.0)
            .radius(1.0)
            .fill(kit().c.text_accent)
            .pin(Some(space::XS), Some(y), Some(space::XS), None)
            .key("role-drop-line")
            .transition(Transition::opacity())
    });
    // Once the server agrees, the rows glide to their new places: each keeps its key.
    let ranked = col()
        .w_full()
        .gap(space::XXS)
        .children(ranked)
        .children(line)
        .on_payload_hover(|app: &mut App, hover: &PayloadHover, _: &mut Tx| app.hover_roles(hover))
        .on_payload_drop_as(|app: &mut App, dragged: &DragRole, point: PointerEvent, _: &mut Tx| {
            app.drop_role(dragged.0, point.y);
        })
        .key("roles");
    let adding = (mine > Rank::EVERYONE).then(|| new_role(app, s));
    col()
        .w(ROLE_LIST_W)
        .gap(space::XXS)
        .child(pickable(widgets::list_row("Owner", owner, picked == Pick::Owner), Pick::Owner, "role-owner".to_owned()))
        .child(ranked)
        .child(pickable(
            widgets::list_row("Everyone", "", picked == Pick::Everyone),
            Pick::Everyone,
            "role-everyone".to_owned(),
        ))
        .children(adding)
}

/// "New role", or the field that names one, under the list.
fn new_role(app: &App, s: &ServerSettings) -> El {
    let Some(name) = &s.adding_role else {
        let open = Button::new("+  New role")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|app: &mut App| {
                if let Some(settings) = settings_mut(app) {
                    // The field takes the caret as it replaces the button.
                    settings.adding_role = Some(widgets::with_caret(rune::TextEdit::default()));
                }
            })
            .build(kit())
            .key("role-new");
        return el().pt(space::SM).child(open).key("role-adding-closed").transition(Transition::opacity());
    };
    let field = TextInput::new(name)
        .placeholder("Role name")
        .max_len(MAX_ROLE_NAME_LEN)
        .width(None)
        .on_edit_opt(|app: &mut App| settings_mut(app)?.adding_role.as_mut())
        .build(kit())
        .key(ROLE_NAME);
    let ready = !name.text.trim().is_empty();
    let add = widgets::primary("Add")
        .control_size(ControlSize::Small)
        .disabled(!ready)
        .help(app.settings.bindings.hint(Action::CreateRole, "Create role"))
        .on_press(|app: &mut App| app.create_role())
        .build(kit())
        .key(ADD_ROLE);
    let cancel = Button::new("Cancel")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|app: &mut App| {
            if let Some(settings) = settings_mut(app) {
                settings.adding_role = None;
            }
        })
        .build(kit())
        .key("role-add-cancel");
    // The field drops in where the button was.
    col()
        .w_full()
        .pt(space::SM)
        .gap(space::SM)
        .child(field)
        .child(row().gap(space::SM).child(add).child(cancel))
        .key("role-adding")
        .transition(Transition::opacity().combined(Transition::offset(0.0, -6.0)))
}

/// The picked role: its name, permissions and members.
fn role_details(view: &ServerView, roles: &Roles, mine: Rank, s: &ServerSettings, picked: Pick) -> Vec<El> {
    let below = |role: RoleId| mine > roles.height(role);
    match picked {
        Pick::Owner => vec![widgets::hint(
            "The owner may do everything. Only a claim token from the server's host makes someone else the owner.",
        )],
        Pick::Everyone => vec![
            widgets::hint("Everyone has this role. It's the baseline for all the others."),
            widgets::section("Permissions"),
            perm_switches(RoleId::EVERYONE, roles.everyone, below(RoleId::EVERYONE)),
        ],
        Pick::Role(id) => {
            let Some(role) = roles.role(id) else { return Vec::new() };
            let editable = below(id);
            // While its field has focus the draft is what's typed; otherwise the saved name.
            let shown =
                if s.draft_of == Some(id) { s.name_draft.clone() } else { rune::TextEdit::new(role.name.clone()) };
            let name = TextInput::new(&shown)
                .max_len(MAX_ROLE_NAME_LEN)
                .width(None)
                .disabled(!editable)
                .on_edit_opt(|app: &mut App| settings_mut(app).map(|s| &mut s.name_draft))
                .on_focus_change(move |app: &mut App, focused: bool, _: &mut Tx| {
                    if focused {
                        let saved = app.view.as_ref().and_then(|v| v.roles.as_ref()?.role(id)).map(|r| r.name.clone());
                        if let Some(settings) = settings_mut(app) {
                            // A draft without the caret would take focus away again.
                            settings.name_draft = widgets::with_caret(rune::TextEdit::new(saved.unwrap_or_default()));
                            settings.draft_of = Some(id);
                        }
                    } else {
                        app.rename_role();
                        if let Some(settings) = settings_mut(app) {
                            settings.draft_of = None;
                        }
                    }
                })
                .build(kit())
                .key(role_name_key(id));
            let mut details = vec![widgets::field("Name", name)];
            if id == RoleId::MODERATOR {
                details.push(widgets::hint(
                    "Channel moderators and owners of temporary channels also hold it, where they moderate.",
                ));
            }
            details.push(widgets::section("Permissions"));
            details.push(perm_switches(id, role.perms, editable));
            details.push(widgets::section("Members"));
            details.push(members(view, roles, mine, id, editable));
            if editable && id != RoleId::MODERATOR {
                let delete = widgets::danger("Delete role")
                    .control_size(ControlSize::Small)
                    .on_press(move |app: &mut App| app.change_roles(RoleChange::Delete { id }))
                    .build(kit())
                    .key("role-delete");
                details.push(el().pt(space::MD).child(delete));
            }
            details
        }
    }
}

/// Who holds the role, each with a button that takes it away.
fn members(view: &ServerView, roles: &Roles, mine: Rank, id: RoleId, editable: bool) -> El {
    let c = &kit().c;
    let holders: Vec<_> = roles.members.iter().filter(|(_, m)| m.roles.contains(&id)).collect();
    let empty =
        holders.is_empty().then(|| widgets::hint("Nobody yet. Right-click someone in the channel tree, then Roles."));
    let rows = holders.into_iter().map(|(identity, member)| {
        let online = view.clients.values().any(|c| c.identity == *identity);
        let identity = *identity;
        let remove = Button::new("Remove")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .disabled(!(editable && mine > roles.rank(identity)))
            .on_press(move |app: &mut App| {
                app.change_roles(RoleChange::Assign { identity, role: id, held: false });
            })
            .build(kit());
        // Someone losing the role folds out of the list once the server agrees.
        row()
            .w_full()
            .min_h(32.0)
            .gap(space::MD)
            .items_center()
            .child(widgets::avatar(&member.nickname, 20.0))
            .child(text(member.nickname.clone()).font(theme::text().body).color(c.text_base))
            .children((!online).then(|| text("offline").font(theme::text().small).color(c.text_faint)))
            .child(el().grow(1.0))
            .child(remove)
            .key(format!("member-{identity}"))
            .transition(Transition::opacity().combined(Transition::offset(0.0, -4.0)))
    });
    col().w_full().gap(space::XXS).children(empty).children(rows)
}

/// A switch per permission, in two columns.
fn perm_switches(id: RoleId, perms: Perms, enabled: bool) -> El {
    let per_column = Perm::ALL.len().div_ceil(2);
    let switch = |perm: Perm| {
        widgets::switch_row(
            &format!("role-perm-{}", perm.key()),
            perm_label(perm),
            None,
            perms.has(perm),
            enabled,
            move |app: &mut App| {
                let mut new = perms;
                new.set(perm, !perms.has(perm));
                app.change_roles(RoleChange::SetPermissions { id, perms: new });
            },
        )
    };
    let column =
        |list: &[Perm]| col().grow(1.0).min_w(0.0).gap(space::XXS).children(list.iter().map(|&perm| switch(perm)));
    let (left, right) = Perm::ALL.split_at(per_column);
    row().w_full().gap(space::XXL).items_start().child(column(left)).child(column(right))
}

/// The ban list, each ban with what it's for and a way to lift it.
fn bans_tab(bans: Option<&[BanInfo]>) -> El {
    let c = &kit().c;
    match bans {
        None => Spinner::new().size(18.0).build(kit()),
        Some([]) => text("Nobody is banned.").font(theme::text().body).color(c.text_muted),
        Some(list) => {
            let rows = list.iter().enumerate().map(|(i, ban)| ban_row(ban, i > 0));
            let list = col().w_full().radius(8.0).border(1.0, c.border_base).children(rows);
            col().w_full().h_full().child(list).scroll(ScrollSpec { stick_bottom: false })
        }
    }
}

fn ban_row(ban: &BanInfo, divided: bool) -> El {
    let c = &kit().c;
    let local = |secs: u64, format: &str| {
        chrono::DateTime::from_timestamp(secs.cast_signed(), 0)
            .map_or_default(|t| t.with_timezone(&chrono::Local).format(format).to_string())
    };
    let mut length = match ban.expires_unix {
        Some(end) => format!("until {}", local(end, "%b %-d, %H:%M")),
        None => "permanent".to_owned(),
    };
    if ban.ip.is_some() {
        length.push_str(" · IP too");
    }
    let small = rune::TextStyle { size: 11.5, ..theme::text().small };
    let first = format!("{}  · {length}", ban.nickname);
    let split = ban.nickname.len();
    let first = rich(
        first.clone(),
        vec![
            Span::new(0, split).color(c.text_base).size(13.5),
            Span::new(split, first.len()).color(c.text_faint).size(small.size),
        ],
    )
    .font(theme::text().body);
    let (reason, reason_ink) = match ban.reason.as_str() {
        "" => ("No reason given", c.text_faint),
        reason => (reason, c.text_muted),
    };
    let second = format!("{reason} · by {} on {}", ban.banned_by, local(ban.created_unix, "%b %-d"));
    let second = rich(
        second.clone(),
        vec![Span::new(0, reason.len()).color(reason_ink), Span::new(reason.len(), second.len()).color(c.text_muted)],
    )
    .font(rune::TextStyle { size: 12.0, ..theme::text().small })
    .wrap();
    let id = ban.id;
    let unban = widgets::secondary("Unban")
        .control_size(ControlSize::Small)
        .on_press(move |app: &mut App| app.net.send(C2S::Unban { id }))
        .build(kit())
        .key(format!("ban-{id}-unban"));
    let who = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(space::XXS)
        .child(first)
        .child(second)
        .help(format!("Identity {}", ban.identity));
    // A lifted ban slides out of the list once the server sends the new one.
    row()
        .w_full()
        .px(space::LG)
        .py(10.0)
        .gap(space::LG)
        .items_center()
        .border_sides([if divided { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0], c.border_base)
        .child(widgets::avatar(&ban.nickname, 28.0))
        .child(who)
        .child(unban)
        .key(format!("ban-{id}"))
        .transition(Transition::opacity().combined(Transition::offset(16.0, 0.0)))
}

/// The upload limit: the size in GB, saved with its button.
fn file_settings(app: &App, s: &ServerSettings, limit: u64) -> El {
    let c = &kit().c;
    // While the field has focus it shows what's typed; otherwise the server's limit.
    let shown =
        if s.limit_known == Some(limit) { s.limit_draft.clone() } else { rune::TextEdit::new(limit_in_gb(limit)) };
    let field = TextInput::new(&shown)
        .max_len(21)
        .width(Some(120.0))
        .on_edit_opt(|app: &mut App| {
            app.files.limit_error = None;
            settings_mut(app).map(|s| &mut s.limit_draft)
        })
        .on_focus_change(move |app: &mut App, focused: bool, _: &mut Tx| {
            let Some(limit) = app.files.limit else { return };
            if let Some(settings) = settings_mut(app) {
                if focused && settings.limit_known != Some(limit) {
                    // A draft without the caret would take focus away again.
                    settings.limit_draft = widgets::with_caret(rune::TextEdit::new(limit_in_gb(limit)));
                    settings.limit_known = Some(limit);
                } else if !focused && limit_from_gb(&settings.limit_draft.text).is_none_or(|bytes| bytes == limit) {
                    // Nothing new to save: show the server's limit again.
                    settings.limit_known = None;
                }
            }
        })
        .build(kit())
        .key("files-limit");
    let bytes = limit_from_gb(&shown.text);
    let save = widgets::primary("Save limit")
        .disabled(bytes.is_none_or(|bytes| bytes == limit))
        .on_press(move |app: &mut App| {
            let Some(bytes) = bytes else { return };
            app.files.limit_error = None;
            app.net.send(C2S::Files(t7_proto::files::Command::SetLimit(bytes)));
        })
        .build(kit())
        .key("files-save");
    let invalid = (bytes.is_none() && !shown.text.is_empty())
        .then(|| text("Enter a positive size in GB").font(theme::text().body).color(theme::red()));
    let line = row()
        .gap(space::MD)
        .items_center()
        .child(field)
        .child(text("GB").font(theme::text().body).color(c.text_muted))
        .child(save)
        .children(invalid);
    let error = app
        .files
        .limit_error
        .as_ref()
        .map(|error| text(error.clone()).font(theme::text().body).color(theme::red()).wrap());
    col()
        .w_full()
        .gap(space::MD)
        .child(widgets::section("File uploads").mt(0.0))
        .child(widgets::field("Maximum size per file", line))
        .child(widgets::hint("Applies to new uploads in every channel."))
        .children(error)
}

#[cfg(test)]
mod tests {
    use rune::Runtime;
    use t7_proto::perms::Permissions;
    use t7_proto::{Identity, S2C};

    use super::super::harness::{self, LARGE};
    use super::*;
    use crate::shell::MIN_SIZE;

    /// Server settings open for someone with only `perms` on the server, on a
    /// server with `bans` bans and no file limit, so the dialog has one tab.
    fn with_one_tab(perms: &[Perm], bans: u32, size: (f32, f32)) -> Runtime<App> {
        let mut app = harness::connected();
        let permissions = Permissions { server: Perms::of(perms), ..Permissions::default() };
        app.view.as_mut().expect("connected").apply(&S2C::Permissions(permissions));
        app.open_server_settings();
        let ban = |id| BanInfo {
            id,
            nickname: format!("Troll {id}"),
            identity: Identity([9; 32]),
            ip: None,
            reason: "Spam".into(),
            banned_by: "Marta".into(),
            created_unix: 1_763_000_000,
            expires_unix: None,
        };
        app.server_settings.as_mut().expect("open").bans = Some((1..=bans).map(ban).collect());
        let mut rt = harness::runtime(app, size);
        harness::settle(&mut rt);
        rt
    }

    /// The Bans tab.
    const BANS: &str = "server-settings-tab-1";

    fn rect(rt: &Runtime<App>, key: &str) -> [f32; 4] {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}")).rect
    }

    #[test]
    fn someone_who_may_only_ban_can_lift_a_ban() {
        let mut rt = with_one_tab(&[Perm::View, Perm::Ban], 2, LARGE);
        assert!(rt.find("server-settings-tabs").is_none(), "Bans is the only tab");
        let [_, top, _, height] = rect(&rt, BANS);
        let [_, last, _, row] = rect(&rt, "ban-2");
        assert!(last + row <= top + height + 0.5, "both bans fit the list: {height} points for two of {row}");
        assert!(height < row * 4.0, "and it is no taller than they need: {height} for rows of {row}");
        harness::click(&mut rt, "ban-2-unban");
        assert!(rt.state.net.said.lock().unwrap().contains(&C2S::Unban { id: 2 }));
    }

    #[test]
    fn a_long_ban_list_on_its_own_scrolls_within_the_window() {
        let list_height = |size: (f32, f32)| {
            let rt = with_one_tab(&[Perm::View, Perm::Ban], 40, size);
            let [_, top, _, height] = rect(&rt, BANS);
            let [_, _, _, row] = rect(&rt, "ban-1");
            assert!(height >= row * 4.0 && height < row * 40.0, "{size:?}: 40 bans of {row} scroll inside {height}");
            let [_, done, _, done_h] = rect(&rt, &format!("{}-done", DialogKind::ServerSettings.key()));
            assert!(top + height <= done && done + done_h <= size.1, "{size:?}: Done stays below it, in the window");
            height
        };
        let large = list_height(LARGE);
        let small = list_height(MIN_SIZE);
        assert!(large > small, "a larger window shows more of the list ({large} vs {small})");
    }

    #[test]
    fn roles_on_their_own_show_the_list_and_the_picked_role() {
        for size in [LARGE, MIN_SIZE] {
            let rt = with_one_tab(&[Perm::View, Perm::ManageRoles], 0, size);
            assert!(rt.find("server-settings-tabs").is_none(), "Roles is the only tab");
            let [_, top, _, height] = rect(&rt, "role-details");
            let [_, first, _, row] = rect(&rt, "role-1");
            assert!(top <= first && first + row <= top + height, "{size:?}: the roles sit beside the details");
            let [_, done, _, done_h] = rect(&rt, &format!("{}-done", DialogKind::ServerSettings.key()));
            assert!(top + height <= done && done + done_h <= size.1, "{size:?}: Done stays below them, in the window");
        }
    }

    #[test]
    fn dragging_a_role_above_another_moves_it_there() {
        use super::super::harness::{DT, LARGE, center, connected, runtime, settle};
        let mut app = connected();
        app.open_server_settings();
        let mut rt = runtime(app, LARGE);
        settle(&mut rt);
        let (x, from) = center(&rt, "role-2");
        let (_, to) = center(&rt, "role-1");
        rt.pointer_move(x, from);
        rt.frame(DT);
        rt.pointer_down(x, from);
        rt.frame(DT);
        for step in 1..=10 {
            rt.pointer_move(x, from + (to - from) * step as f32 / 10.0);
            rt.frame(DT);
        }
        assert!(rt.find("role-drop-line").is_some(), "a line shows where Moderator would land");
        rt.pointer_up(x, to);
        settle(&mut rt);
        let moved = C2S::ChangeRoles(RoleChange::Move { id: RoleId::MODERATOR, position: 0 });
        assert!(rt.state.net.said.lock().unwrap().contains(&moved), "Moderator moves above Admin");
        let settings = rt.state.server_settings.as_ref().expect("still open");
        assert!(settings.dragging.is_none() && settings.drop_at.is_none(), "the drag is over");
        assert!(rt.find("role-drop-line").is_none());
    }

    #[test]
    fn enter_adds_or_renames_the_role_being_typed_and_nothing_else() {
        use super::super::harness::{LARGE, click, connected, press, runtime, sent, settle, type_text};
        use rune::{Key, Mods};
        let mut app = connected();
        app.open_server_settings();
        let mut rt = runtime(app, LARGE);
        settle(&mut rt);
        sent(&rt);
        click(&mut rt, "role-new");
        settle(&mut rt);
        type_text(&mut rt, "Friends");
        press(&mut rt, Key::Enter, Mods::NONE);
        assert_eq!(sent(&rt), [C2S::ChangeRoles(RoleChange::Create { name: "Friends".into() })]);
        assert!(rt.state.server_settings.as_ref().is_some_and(|s| s.adding_role.is_none()), "the field closes");

        settle(&mut rt);
        click(&mut rt, "role-new");
        settle(&mut rt);
        type_text(&mut rt, "Guests");
        let name = role_name_key(RoleId::MODERATOR);
        rt.update(|_, tx| tx.scroll_into_view(role_name_key(RoleId::MODERATOR)));
        settle(&mut rt);
        click(&mut rt, &name);
        settle(&mut rt);
        press(&mut rt, Key::End, Mods::NONE);
        type_text(&mut rt, "s");
        press(&mut rt, Key::Enter, Mods::NONE);
        let renamed = RoleChange::Rename { id: RoleId::MODERATOR, name: "Moderators".into() };
        assert_eq!(sent(&rt), [C2S::ChangeRoles(renamed)], "not the role still being named below");
    }

    #[test]
    fn a_new_file_limit_is_typed_in_gigabytes_and_saved() {
        use super::super::harness::{LARGE, click, connected, press, runtime, sent, settle, shows, type_text};
        use rune::{Key, Mods};
        use t7_proto::files::{Command, Event};
        const GB: u64 = 1_000_000_000;
        let mut app = connected();
        app.file_event(Event::Ready { limit: 2 * GB, key: [0; 32] });
        app.open_server_settings();
        app.server_settings.as_mut().expect("open").tab = SettingsTab::Files;
        let mut rt = runtime(app, LARGE);
        settle(&mut rt);
        sent(&rt);
        let write = |rt: &mut Runtime<App>, limit: &str| {
            click(rt, "files-limit");
            press(rt, Key::Text("a".into()), Mods::CMD);
            type_text(rt, limit);
            settle(rt);
            click(rt, "files-save");
            settle(rt);
        };
        for wrong in ["0", "-1", "many", "2"] {
            write(&mut rt, wrong);
            assert!(wrong == "2" || shows(&rt, "Enter a positive size in GB"), "{wrong}");
            assert_eq!(sent(&rt), [], "{wrong} isn't a new limit");
        }
        write(&mut rt, "0.5");
        assert_eq!(sent(&rt), [C2S::Files(Command::SetLimit(GB / 2))]);
        rt.update(|app: &mut App, _| app.file_event(Event::Limit(GB / 2)));
        settle(&mut rt);
        assert!(shows(&rt, "0.5"), "the server's new limit");
    }

    #[test]
    fn a_role_someone_else_deletes_gives_way_to_everyone() {
        use super::super::harness::{click, connected, runtime, settle, shows};
        const EVERYONE: &str = "Everyone has this role. It's the baseline for all the others.";
        let mut app = connected();
        app.open_server_settings();
        let mut rt = runtime(app, LARGE);
        settle(&mut rt);
        click(&mut rt, &format!("role-{}", RoleId::ADMIN.0));
        settle(&mut rt);
        assert!(rt.find(&role_name_key(RoleId::ADMIN)).is_some() && !shows(&rt, EVERYONE));
        rt.update(|app: &mut App, _| {
            let mut roles = app.view.as_ref().and_then(|view| view.roles.clone()).expect("the roles");
            roles.ranked.retain(|role| role.id != RoleId::ADMIN);
            app.apply(&S2C::Roles(roles));
        });
        settle(&mut rt);
        assert!(shows(&rt, EVERYONE), "its page is gone");
    }

    /// Marta is an Admin. The owner may take them out of the role, and
    /// another Admin may not.
    #[test]
    fn only_someone_above_takes_a_person_out_of_a_role() {
        use super::super::harness::{click, click_segment, connected, runtime, sent, settle};
        let marta = Identity([2; 32]);
        for owner in [true, false] {
            let mut app = connected();
            app.open_server_settings();
            let mut roles = app.view.as_ref().and_then(|view| view.roles.clone()).expect("the roles");
            if !owner {
                roles.owner = None;
                let admin = roles.members[&marta].clone();
                roles.members.insert(Identity([1; 32]), admin);
            }
            app.on_message(S2C::Roles(roles));
            let mut rt = runtime(app, LARGE);
            settle(&mut rt);
            click(&mut rt, &format!("role-{}", RoleId::ADMIN.0));
            let row = format!("member-{marta}");
            settle(&mut rt);
            let theirs = row.clone();
            rt.update(move |_, tx| tx.scroll_into_view(theirs));
            settle(&mut rt);
            sent(&rt);
            // The button is at the end of their row.
            click_segment(&mut rt, &row, 9, 10);
            let taken = RoleChange::Assign { identity: marta, role: RoleId::ADMIN, held: false };
            assert_eq!(sent(&rt), Vec::from_iter(owner.then_some(C2S::ChangeRoles(taken))), "you own it: {owner}");
        }
    }
}
