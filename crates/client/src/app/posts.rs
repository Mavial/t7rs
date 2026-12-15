//! Changing what was posted: editing and deleting chat messages and files.

use egui::{CornerRadius, FontId, Margin, Rect, RectAlign, RichText, Sense, Shape, vec2};
use t7_proto::files::{ChannelFile, Command, FileId, valid_name};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{C2S, Chat, Content, Identity, MAX_TEXT_LEN, MessageId};

use super::App;
use super::key_bindings::modal_closed;
use super::widgets::{Item, dialog_footer, dialog_header, field, field_label, menu_style, text_input};
use crate::bindings::Action;
use crate::icons::{self, Icon};
use crate::theme::{self, Btn};

/// A message the server keeps.
#[derive(Clone, Debug)]
pub(super) struct Post {
    pub(super) id: MessageId,
    pub(super) author: Identity,
    pub(super) mine: bool,
    pub(super) chat: Chat,
    /// As its author wrote it, opened if it was sealed.
    pub(super) text: String,
}

impl Post {
    /// Where permissions to change it apply: `None` for a private message.
    pub(super) fn scope(&self) -> Option<Scope> {
        match self.chat {
            Chat::Server => Some(Scope::Server),
            Chat::Channel(channel) => Some(Scope::Channel(channel)),
            Chat::Private(_) => None,
        }
    }
}

/// What this client may offer to do to something posted. The server also
/// requires the author's role to be below yours for someone else's post.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Rights {
    pub(super) edit: bool,
    pub(super) delete: bool,
}

impl Rights {
    pub(super) fn of(view: &ServerView, mine: bool, scope: Option<Scope>) -> Self {
        let may = |perm| match scope.unwrap_or(Scope::Server) {
            Scope::Server => view.may(perm),
            Scope::Channel(channel) => view.may_in(channel, perm),
        };
        let manages = scope.is_some() && may(Perm::ManageMessages);
        Self { edit: mine && may(Perm::SendMessages) || manages, delete: mine || manages }
    }

    pub(super) fn of_file(view: &ServerView, file: &ChannelFile) -> Self {
        let mine = view.me().is_some_and(|me| me.identity == file.attachment.author);
        Self::of(view, mine, Some(Scope::Channel(file.channel)))
    }

    pub(super) fn any(self) -> bool {
        self.edit || self.delete
    }
}

#[derive(Clone, Copy)]
pub(super) enum Picked<'a> {
    Message(&'a Post),
    File(&'a ChannelFile),
}

pub(super) enum PostAction {
    Edit(Owned),
    Delete(Owned),
}

pub(super) enum Owned {
    Message(Post),
    File(ChannelFile),
}

impl Picked<'_> {
    fn owned(self) -> Owned {
        match self {
            Self::Message(post) => Owned::Message(post.clone()),
            Self::File(file) => Owned::File(file.clone()),
        }
    }
}

/// A line of chat with a menu to change it, on right-click or from ⋯ while
/// the pointer is over it.
pub(super) fn changeable(
    ui: &mut egui::Ui,
    rights: Rights,
    picked: Picked<'_>,
    action: &mut Option<PostAction>,
    add: impl FnOnce(&mut egui::Ui),
) {
    let key = match picked {
        Picked::Message(post) => ("message", post.id.to_le_bytes().to_vec()),
        Picked::File(file) => ("file", file.attachment.key.id.to_vec()),
    };
    ui.push_id(key, |ui| {
        let background = ui.painter().add(Shape::Noop);
        let response = ui
            .scope(|ui| {
                ui.set_min_width(ui.available_width());
                add(ui);
            })
            .response;
        let more_id = ui.scope_id().with("more");
        let open = |id| egui::Popup::is_id_open(ui.ctx(), id);
        let menu_open = open(more_id.with("popup")) || open(egui::Popup::default_response_id(&response));
        if menu_open || ui.is_enabled() && ui.rect_contains_pointer(response.rect) {
            let row = response.rect.expand2(vec2(6.0, 1.0));
            ui.painter().set(background, Shape::rect_filled(row, CornerRadius::same(5), theme::SURFACE));
            let more = Rect::from_center_size(egui::pos2(row.right() - 14.0, row.top() + 12.0), vec2(22.0, 22.0));
            let more_resp = ui.interact(more, more_id, Sense::click());
            let lit = menu_open || more_resp.hovered();
            ui.painter().rect_filled(
                more,
                CornerRadius::same(5),
                if lit { theme::SURFACE_ACTIVE } else { theme::PANEL },
            );
            let ink = if lit { theme::TEXT } else { theme::TEXT_DIM };
            icons::paint(ui.painter(), Rect::from_center_size(more.center(), vec2(16.0, 16.0)), Icon::Dots, ink);
            let more_resp = more_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            egui::Popup::menu(&more_resp).align(RectAlign::BOTTOM_END).show(|ui| menu(ui, rights, picked, action));
        }
        response.container_context_menu(|ui| menu(ui, rights, picked, action));
    });
}

fn menu(ui: &mut egui::Ui, rights: Rights, picked: Picked<'_>, action: &mut Option<PostAction>) {
    menu_style(ui, 180.0);
    let noun = match picked {
        Picked::Message(_) => "message",
        Picked::File(_) => "file",
    };
    if rights.edit && ui.add(Item::new(Icon::Pencil, &format!("Edit {noun}…"))).clicked() {
        *action = Some(PostAction::Edit(picked.owned()));
        ui.close();
    }
    if rights.delete && ui.add(Item::new(Icon::Trash, &format!("Delete {noun}…")).danger()).clicked() {
        *action = Some(PostAction::Delete(picked.owned()));
        ui.close();
    }
}

pub(super) enum PostDialog {
    EditMessage { post: Post, text: String, focused: bool },
    EditFile { file: ChannelFile, name: String, caption: String, focused: bool },
    Delete(Owned),
}

impl PostDialog {
    pub(super) fn submit_action(&self) -> Option<Action> {
        matches!(self, Self::EditMessage { .. } | Self::EditFile { .. }).then_some(Action::SaveEdit)
    }

    pub(super) fn is_about_message(&self, message: MessageId) -> bool {
        match self {
            Self::EditMessage { post, .. } | Self::Delete(Owned::Message(post)) => post.id == message,
            _ => false,
        }
    }

    pub(super) fn is_about_file(&self, file: FileId) -> bool {
        match self {
            Self::EditFile { file: f, .. } | Self::Delete(Owned::File(f)) => f.attachment.key.id == file,
            _ => false,
        }
    }
}

fn multiline(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::multiline(text)
        .desired_rows(4)
        .desired_width(f32::INFINITY)
        .margin(Margin::symmetric(10, 8))
        .font(FontId::proportional(14.0))
        .char_limit(MAX_TEXT_LEN)
}

impl App {
    pub(super) fn act_on_post(&mut self, action: PostAction) {
        self.post_dialog = Some(match action {
            PostAction::Edit(Owned::Message(post)) => {
                PostDialog::EditMessage { text: post.text.clone(), post, focused: false }
            }
            PostAction::Edit(Owned::File(file)) => PostDialog::EditFile {
                name: file.attachment.name.clone(),
                caption: file.attachment.caption.clone(),
                file,
                focused: false,
            },
            PostAction::Delete(owned) => PostDialog::Delete(owned),
        });
    }

    pub(super) fn post_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.post_dialog else { return };
        let save = dialog.submit_action().is_some_and(|action| self.pressed.remove(&action));
        let mut send = None;
        let mut save_edit = None;
        let mut cancel = false;
        let modal = theme::modal("post-dialog").show(ctx, |ui| {
            ui.set_width(460.0);
            match dialog {
                PostDialog::EditMessage { post, text, focused } => {
                    dialog_header(ui, "Edit message", "Everyone who can read it sees the change.");
                    let edit = ui.add(multiline(text));
                    if !std::mem::replace(focused, true) {
                        edit.request_focus();
                    }
                    let ready = !text.trim().is_empty();
                    dialog_footer(ui, |ui| {
                        if ui.add_enabled(ready, Btn::primary("Save")).clicked() || ready && save {
                            save_edit = Some((post.id, post.chat, text.clone()));
                        }
                        cancel = ui.add(Btn::secondary("Cancel")).clicked();
                    });
                }
                PostDialog::EditFile { file, name, caption, focused } => {
                    dialog_header(ui, "Edit file", "Everyone who sees the channel's files sees the change.");
                    let edit = field(ui, "Name", text_input(name).char_limit(t7_proto::files::NAME_BYTES));
                    if !std::mem::replace(focused, true) {
                        edit.request_focus();
                    }
                    let ready = valid_name(name);
                    if !ready {
                        ui.label(RichText::new("That file name is not supported").size(12.0).color(theme::RED));
                        ui.add_space(8.0);
                    }
                    field_label(ui, "Message");
                    ui.add(multiline(caption).hint_text("Optional"));
                    dialog_footer(ui, |ui| {
                        if ui.add_enabled(ready, Btn::primary("Save")).clicked() || ready && save {
                            let (id, name, caption) = (file.attachment.key.id, name.clone(), caption.clone());
                            send = Some(Ok(C2S::Files(Command::Edit { id, name, caption })));
                        }
                        cancel = ui.add(Btn::secondary("Cancel")).clicked();
                    });
                }
                PostDialog::Delete(owned) => {
                    let (title, note, message) = match owned {
                        Owned::Message(post) => (
                            "Delete this message?".to_owned(),
                            "It is removed from the server for everyone.",
                            C2S::DeleteText { id: post.id },
                        ),
                        Owned::File(file) => (
                            format!("Delete {}?", file.attachment.name),
                            "It is removed from the server for everyone.",
                            C2S::Files(Command::Delete { id: file.attachment.key.id }),
                        ),
                    };
                    dialog_header(ui, &title, note);
                    dialog_footer(ui, |ui| {
                        if ui.add(Btn::danger("Delete")).clicked() {
                            send = Some(Ok(message));
                        }
                        cancel = ui.add(Btn::secondary("Cancel")).clicked();
                    });
                }
            }
        });
        if let Some((id, chat, text)) = save_edit {
            let content = match chat {
                Chat::Private(peer) => self.seal(peer, &text).map(Content::Sealed),
                Chat::Server | Chat::Channel(_) => Some(Content::Text(text)),
            };
            send = Some(
                content.map_or_else(|| Err(super::history::CANT_SEAL), |content| Ok(C2S::EditText { id, content })),
            );
        }
        if let Some(message) = send {
            match message {
                Ok(message) => self.net.send(message),
                Err(why) => self.push(self.active_tab, super::chat::LineKind::Error, why),
            }
            self.post_dialog = None;
        } else if cancel || modal_closed(&modal, self.pressed.contains(&Action::DismissDialog)) {
            self.post_dialog = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use t7_proto::perms::{ChannelPerms, Permissions, Perms};
    use t7_proto::{ChannelInfo, ChannelKind, ClientInfo, ClientStatus, Identity, ServerInfo, Speech};

    use super::*;

    const HERE: u32 = 1;

    fn view(server: &[Perm], here: &[Perm]) -> ServerView {
        let channel = ChannelInfo {
            id: HERE,
            parent: None,
            name: "Lobby".into(),
            topic: String::new(),
            max_clients: None,
            order: 0,
            temporary: false,
            has_password: false,
            default: true,
            owner: None,
            moderators: Vec::new(),
            kind: ChannelKind::Voice,
            overrides: Vec::new(),
        };
        let me = ClientInfo {
            id: 1,
            nickname: "me".into(),
            channel: HERE,
            status: ClientStatus::default(),
            role: None,
            identity: Identity([1; 32]),
            speech: Speech::Allowed,
            sharing: false,
        };
        let channels = [(HERE, ChannelPerms { perms: Perms::of(here), rename: false })].into();
        let permissions = Permissions { server: Perms::of(server), channels };
        let info = ServerInfo { name: "T7".into(), welcome: String::new(), max_clients: 8 };
        ServerView::new(1, info, vec![channel], vec![me], permissions)
    }

    #[test]
    fn rights_follow_authorship_and_manage_messages_where_it_was_posted() {
        let (here, server) = (Some(Scope::Channel(HERE)), Some(Scope::Server));
        let sender = view(&[Perm::SendMessages], &[Perm::SendMessages]);
        assert_eq!(Rights::of(&sender, true, here), Rights { edit: true, delete: true });
        assert_eq!(Rights::of(&sender, false, here), Rights::default());
        let muted = view(&[], &[]);
        assert_eq!(Rights::of(&muted, true, here), Rights { edit: false, delete: true }, "can't send, can delete");
        let manager = view(&[], &[Perm::ManageMessages]);
        assert_eq!(Rights::of(&manager, false, here), Rights { edit: true, delete: true });
        assert_eq!(Rights::of(&manager, false, server), Rights::default(), "only in that channel");
        let admin = view(&[Perm::ManageMessages], &[]);
        assert_eq!(Rights::of(&admin, false, None), Rights::default(), "private messages stay their authors'");
    }
}
