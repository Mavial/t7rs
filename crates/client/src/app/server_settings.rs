//! The server settings dialog: roles with their permissions and members, and
//! the ban list.

use t7_proto::perms::{Perm, RoleChange, RoleId};
use t7_proto::{BanInfo, C2S};

use super::App;
use super::root::{DialogKind, Ui};
use super::widgets;
use crate::bindings::Action;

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
        match self.picked {
            Pick::Role(id) if focus == role_name_key(id) => Some(Action::RenameRole),
            _ => None,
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

    /// Renames the picked role to its draft, when that is a new name.
    pub(super) fn rename_role(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let Pick::Role(id) = settings.picked else { return };
        let Some(role) = self.view.as_ref().and_then(|view| view.roles.as_ref()?.role(id)) else { return };
        let name = settings.name_draft.text.trim();
        if !name.is_empty() && name != role.name {
            self.net.send(C2S::ChangeRoles(RoleChange::Rename { id, name: name.to_owned() }));
        }
    }
}

/// Roles, bans and the server's file limit. U2 stub; S6 draws it.
pub(super) fn server_settings_dialog(_app: &App, ui: &mut Ui) {
    widgets::stub_dialog(DialogKind::ServerSettings, "Server settings", None, ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_name_shortcut_follows_the_focused_editor() {
        let s = ServerSettings {
            tab: SettingsTab::Roles,
            bans: None,
            picked: Pick::Role(RoleId::MODERATOR),
            name_draft: rune::TextEdit::new("Moderator"),
            adding_role: Some(rune::TextEdit::new("Friends")),
            limit_draft: rune::TextEdit::default(),
            limit_known: None,
        };
        let rename = role_name_key(RoleId::MODERATOR);
        for (focus, expected) in [
            (Some(ROLE_NAME), Some(Action::CreateRole)),
            (Some(ADD_ROLE), Some(Action::CreateRole)),
            (Some(rename.as_str()), Some(Action::RenameRole)),
            (Some("unrelated"), None),
            (None, None),
        ] {
            assert_eq!(s.role_submit_action(focus), expected);
        }
    }
}
