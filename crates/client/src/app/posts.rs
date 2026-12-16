//! Changing what was posted: editing chat messages and files in place, and
//! deleting them after a confirmation that shows what goes.

use egui::epaint::Shadow;
use egui::layers::ShapeIdx;
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, CornerRadius, FontId, Margin, Rangef, Rect, RichText, Sense, Shape, Stroke, vec2};
use t7_proto::files::{ChannelFile, Command, FileId, NAME_BYTES, valid_name};
use t7_proto::model::ServerView;
use t7_proto::perms::{Perm, Scope};
use t7_proto::{C2S, Chat, Content, Identity, MAX_TEXT_LEN, MessageId};

use super::App;
use super::chat::{Line, LineKind};
use super::key_bindings::{EDITOR, EDITOR_NAME, modal_closed};
use super::widgets::{Item, dialog_footer, dialog_header, menu_style, paint_avatar};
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
    /// As its author wrote it, opened if it was sealed. `None` when it was
    /// sealed for an identity this one isn't.
    pub(super) text: Option<String>,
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

    /// A message nobody here can read can still go, but not be edited.
    pub(super) fn of_post(view: &ServerView, post: &Post) -> Self {
        let rights = Self::of(view, post.mine, post.scope());
        Self { edit: rights.edit && post.text.is_some(), ..rights }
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

#[derive(Clone)]
pub(super) enum Owned {
    Message(Post),
    File(ChannelFile),
}

impl Owned {
    pub(super) fn is_message(&self, id: MessageId) -> bool {
        matches!(self, Self::Message(post) if post.id == id)
    }

    pub(super) fn is_file(&self, id: FileId) -> bool {
        matches!(self, Self::File(file) if file.attachment.key.id == id)
    }

    /// Whether `line` shows this post.
    pub(super) fn shown_by(&self, line: &Line) -> bool {
        match &line.kind {
            LineKind::Msg { post, .. } => self.is_message(post.id),
            LineKind::File(file) => self.is_file(file.attachment.key.id),
            LineKind::System | LineKind::Error => false,
        }
    }
}

impl Picked<'_> {
    fn owned(self) -> Owned {
        match self {
            Self::Message(post) => Owned::Message(post.clone()),
            Self::File(file) => Owned::File(file.clone()),
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Message(_) => "message",
            Self::File(_) => "file",
        }
    }
}

/// A post being changed in place: a message in the chat, or a file in the
/// chat or in its details.
pub(super) struct Editing {
    pub(super) target: Owned,
    /// The message, or the file's caption.
    pub(super) text: String,
    /// The file's name; empty for a message.
    pub(super) name: String,
    /// Puts the caret at the end of the text on the next frame.
    pub(super) focus: bool,
}

impl Editing {
    pub(super) fn new(target: Owned) -> Self {
        let (text, name) = match &target {
            Owned::Message(post) => (post.text.clone().unwrap_or_default(), String::new()),
            Owned::File(file) => (file.attachment.caption.clone(), file.attachment.name.clone()),
        };
        Self { target, text, name, focus: true }
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.target, Owned::Message(_)) || valid_name(&self.name)
    }
}

/// The keys that end an edit, as named under the editor.
pub(super) struct EditKeys {
    pub(super) save: Option<String>,
    pub(super) cancel: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Outcome {
    Save,
    Cancel,
}

/// Where a changeable line's highlight goes: across the chat column, and up
/// over its sender's name and picture when it is the first of a run.
pub(super) struct Band {
    pub(super) x: Rangef,
    pub(super) top: Option<f32>,
    /// Painted under the line, and under the name above it.
    pub(super) slot: ShapeIdx,
}

const TOOL: f32 = 26.0;
const TOOLBAR_PAD: f32 = 2.0;

/// A line of chat that lights up under the pointer, with buttons to edit or
/// delete it, and the same in a menu on right-click.
pub(super) fn changeable(
    ui: &mut egui::Ui,
    band: Band,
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
        let content = ui
            .scope(|ui| {
                ui.set_min_width(ui.available_width());
                add(ui);
            })
            .response;
        let top = band.top.unwrap_or(content.rect.top() - 1.0);
        let row = Rect::from_x_y_ranges(band.x, top..=content.rect.bottom() + 1.0);
        let tools = [rights.edit.then_some(Icon::Pencil), rights.delete.then_some(Icon::Trash)];
        let count = tools.iter().flatten().count() as f32;
        let size = vec2(count * TOOL + 2.0 * TOOLBAR_PAD, TOOL + 2.0 * TOOLBAR_PAD);
        // Astride the top edge, as far into view as the chat lets it.
        let toolbar_top = (row.top() - size.y / 2.0).max(ui.clip_rect().top() + 2.0);
        let toolbar = Rect::from_min_size(egui::pos2(row.right() - 8.0 - size.x, toolbar_top), size);
        let hover = ui.interact(row, ui.scope_id().with("row"), Sense::hover());
        let menu_open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&hover));
        let pointer_in = ui.is_enabled() && (ui.rect_contains_pointer(row) || ui.rect_contains_pointer(toolbar));
        if menu_open || pointer_in {
            ui.painter().set(band.slot, Shape::rect_filled(row, CornerRadius::same(6), theme::SURFACE));
        }
        if pointer_in && !menu_open {
            let shadow = Shadow { offset: [0, 2], blur: 8, spread: 0, color: egui::Color32::from_black_alpha(90) };
            ui.painter().add(shadow.as_shape(toolbar, CornerRadius::same(7)));
            ui.painter().rect(
                toolbar,
                CornerRadius::same(7),
                theme::SURFACE_HOVER,
                Stroke::new(1.0, theme::BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
            let mut x = toolbar.left() + TOOLBAR_PAD;
            for icon in tools.into_iter().flatten() {
                let rect = Rect::from_min_size(egui::pos2(x, toolbar.top() + TOOLBAR_PAD), vec2(TOOL, TOOL));
                x += TOOL;
                let (verb, danger) = match icon {
                    Icon::Pencil => ("Edit", false),
                    _ => ("Delete", true),
                };
                let resp = ui.interact(rect, ui.scope_id().with(verb), Sense::click());
                let lit = resp.hovered();
                if lit {
                    ui.painter().rect_filled(rect, CornerRadius::same(5), theme::SURFACE_ACTIVE);
                }
                let ink = match (lit, danger) {
                    (true, true) => theme::RED,
                    (true, false) => theme::TEXT,
                    (false, _) => theme::TEXT_DIM,
                };
                icons::paint(ui.painter(), Rect::from_center_size(rect.center(), vec2(16.0, 16.0)), icon, ink);
                let label = format!("{verb} {}", picked.noun());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(verb).clicked() {
                    let owned = picked.owned();
                    *action = Some(if danger { PostAction::Delete(owned) } else { PostAction::Edit(owned) });
                }
            }
        }
        hover.container_context_menu(|ui| menu(ui, rights, picked, action));
    });
}

fn menu(ui: &mut egui::Ui, rights: Rights, picked: Picked<'_>, action: &mut Option<PostAction>) {
    menu_style(ui, 180.0);
    let noun = picked.noun();
    if rights.edit && ui.add(Item::new(Icon::Pencil, &format!("Edit {noun}"))).clicked() {
        *action = Some(PostAction::Edit(picked.owned()));
        ui.close();
    }
    if rights.delete && ui.add(Item::new(Icon::Trash, &format!("Delete {noun}…")).danger()).clicked() {
        *action = Some(PostAction::Delete(picked.owned()));
        ui.close();
    }
}

/// `editing` where its post was: the text in a box like the one you write
/// in, a file's name under it, and how to save or cancel.
pub(super) fn editor(ui: &mut egui::Ui, editing: &mut Editing, keys: &EditKeys) -> Option<Outcome> {
    ui.scope(|ui| {
        // Rows as tall as their text, not as a button.
        ui.spacing_mut().interact_size.y = 0.0;
        editor_fields(ui, editing, keys)
    })
    .inner
}

fn editor_fields(ui: &mut egui::Ui, editing: &mut Editing, keys: &EditKeys) -> Option<Outcome> {
    let text_id = egui::Id::unique(EDITOR);
    let file = matches!(editing.target, Owned::File(_));
    let mut layouter = super::markdown::draft_galley;
    let edit = egui::TextEdit::multiline(&mut editing.text)
        .id(text_id)
        .desired_rows(1)
        .return_key(None)
        .frame(egui::Frame::NONE)
        .desired_width(f32::INFINITY)
        .font(FontId::proportional(14.0))
        .char_limit(MAX_TEXT_LEN)
        .hint_text(RichText::new(if file { "Add a message" } else { "" }).color(theme::TEXT_FAINT))
        .layouter(&mut layouter);
    let output = field_frame(ui, text_id).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("post-editor").max_height(240.0).show(ui, |ui| edit.show(ui)).inner
    });
    let mut text = output.inner;
    if std::mem::take(&mut editing.focus) {
        text.response.request_focus();
        let end = CCursor::new(editing.text.chars().count());
        text.state.cursor.set_char_range(Some(CCursorRange::one(end)));
        text.state.store(ui.ctx(), text_id);
        ui.scroll_to_rect(output.response.rect.expand(24.0), None);
    }
    if file {
        ui.add_space(6.0);
        let name_id = egui::Id::unique(EDITOR_NAME);
        let width = ui.available_width().min(360.0);
        field_frame(ui, name_id).show(ui, |ui| {
            ui.set_width(width - 22.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon, _) = ui.allocate_exact_size(vec2(14.0, 20.0), Sense::hover());
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(icon.center(), vec2(14.0, 14.0)),
                    Icon::File,
                    theme::TEXT_FAINT,
                );
                ui.add(
                    egui::TextEdit::singleline(&mut editing.name)
                        .id(name_id)
                        .frame(egui::Frame::NONE)
                        .desired_width(f32::INFINITY)
                        .font(FontId::proportional(13.5))
                        .char_limit(NAME_BYTES),
                );
            });
        });
        if !valid_name(&editing.name) {
            ui.add_space(4.0);
            ui.label(RichText::new("That file name is not supported").size(12.0).color(theme::RED));
        }
    }
    ui.add_space(4.0);
    let mut outcome = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let faint = |text: &str| RichText::new(text).size(11.5).color(theme::TEXT_FAINT);
        for (i, (key, verb, end)) in
            [(&keys.cancel, "cancel", Outcome::Cancel), (&keys.save, "save", Outcome::Save)].into_iter().enumerate()
        {
            if i > 0 {
                ui.label(faint(" · "));
            }
            if let Some(key) = key {
                ui.label(faint(&format!("{key} to ")));
            }
            let link = ui
                .add(egui::Label::new(RichText::new(verb).size(11.5).color(theme::ACCENT_TEXT)).sense(Sense::click()));
            if link.hovered() {
                let under = link.rect.left_bottom() + vec2(0.0, -1.0)..=link.rect.right_bottom() + vec2(0.0, -1.0);
                ui.painter().line_segment([*under.start(), *under.end()], Stroke::new(1.0, theme::ACCENT_TEXT));
            }
            if link.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                outcome = Some(end);
            }
        }
    });
    outcome
}

/// The box around an editor's field, lit while it has the caret.
fn field_frame(ui: &egui::Ui, id: egui::Id) -> egui::Frame {
    let focused = ui.memory(|m| m.has_focus(id));
    egui::Frame::new()
        .fill(theme::SURFACE)
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, if focused { theme::ACCENT } else { theme::BORDER_STRONG }))
        .inner_margin(Margin { left: 12, right: 10, top: 8, bottom: 8 })
}

impl App {
    pub(super) fn act_on_post(&mut self, action: PostAction) {
        match action {
            PostAction::Edit(owned) => self.editing = Some(Editing::new(owned)),
            PostAction::Delete(owned) => self.deleting = Some(owned),
        }
    }

    /// Your newest message in the open tab that you may edit, opened for
    /// editing: Up in an empty message box.
    pub(super) fn edit_last_message(&mut self) -> bool {
        let Some(view) = &self.view else { return false };
        let post = self.tabs[self.active_tab].lines.iter().rev().find_map(|line| match &line.kind {
            LineKind::Msg { post, .. } if post.mine && Rights::of_post(view, post).edit => Some(post.clone()),
            _ => None,
        });
        post.map(|post| self.act_on_post(PostAction::Edit(Owned::Message(post)))).is_some()
    }

    /// Ends the edit and sends what changed. Emptying a message asks to
    /// delete it instead.
    pub(super) fn save_edit(&mut self) {
        if !self.editing.as_ref().is_some_and(Editing::ready) {
            return;
        }
        let Some(Editing { target, text, name, .. }) = self.editing.take() else { return };
        let message = match target {
            Owned::Message(post) => {
                if post.text.as_deref() == Some(text.as_str()) {
                    return;
                }
                if text.trim().is_empty() {
                    self.deleting = Some(Owned::Message(post));
                    return;
                }
                let content = match post.chat {
                    Chat::Private(peer) => self.seal(peer, &text).map(Content::Sealed),
                    Chat::Server | Chat::Channel(_) => Some(Content::Text(text)),
                };
                content.map(|content| C2S::EditText { id: post.id, content })
            }
            Owned::File(file) => {
                let a = &file.attachment;
                if a.name == name && a.caption == text {
                    return;
                }
                Some(C2S::Files(Command::Edit { id: a.key.id, name, caption: text }))
            }
        };
        match message {
            Some(message) => self.net.send(message),
            None => self.push(self.active_tab, LineKind::Error, super::history::CANT_SEAL),
        }
    }

    pub(super) fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(target) = &self.deleting else { return };
        let mut delete = false;
        let mut cancel = false;
        let shown = self.tabs.iter().flat_map(|tab| &tab.lines).find(|line| target.shown_by(line));
        let modal = theme::modal("delete-post").show(ctx, |ui| {
            ui.set_width(420.0);
            let title = match target {
                Owned::Message(_) => "Delete this message?",
                Owned::File(_) => "Delete this file?",
            };
            dialog_header(ui, title, "It is removed from the server for everyone. You can't undo this.");
            preview(ui, target, shown);
            dialog_footer(ui, |ui| {
                delete = ui.add(Btn::danger("Delete")).clicked();
                cancel = ui.add(Btn::secondary("Cancel")).clicked();
            });
        });
        if delete {
            let message = match target {
                Owned::Message(post) => C2S::DeleteText { id: post.id },
                Owned::File(file) => C2S::Files(Command::Delete { id: file.attachment.key.id }),
            };
            self.net.send(message);
            self.deleting = None;
        } else if cancel || modal_closed(&modal, self.pressed.contains(&Action::DismissDialog)) {
            self.deleting = None;
        }
    }
}

/// What a delete takes away: the message as it reads in the chat, or the
/// file's name and size.
fn preview(ui: &mut egui::Ui, target: &Owned, shown: Option<&Line>) {
    let frame = egui::Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 10));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        match target {
            Owned::Message(post) => {
                let name = match shown.map(|line| &line.kind) {
                    Some(LineKind::Msg { name, .. }) => name.as_str(),
                    _ => "",
                };
                let width = ui.available_width() - 34.0;
                let p = ui.painter();
                let header = p.layout_no_wrap(name.to_owned(), FontId::proportional(13.5), theme::avatar_color(name));
                let time = shown.map_or_else(String::new, |line| line.time.clone());
                let time = p.layout_no_wrap(time, FontId::proportional(11.0), theme::TEXT_FAINT);
                let mut job = LayoutJob::single_section(
                    post.text.clone().unwrap_or_else(|| "A sealed message".to_owned()),
                    TextFormat::simple(FontId::proportional(13.5), theme::TEXT_DIM),
                );
                job.wrap =
                    TextWrapping {
                        max_width: width, max_rows: 4, overflow_character: Some('…'), ..Default::default()
                    };
                let body = p.layout_job(job);
                let height = header.size().y + 2.0 + body.size().y;
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height.max(24.0)), Sense::hover());
                let p = ui.painter();
                paint_avatar(p, rect.left_top() + vec2(12.0, 12.0), 12.0, name);
                let x = rect.left() + 34.0;
                let header_h = header.size().y;
                let time_x = x + header.size().x + 6.0;
                p.galley(egui::pos2(time_x, rect.top() + header_h - time.size().y - 1.0), time, theme::TEXT_FAINT);
                p.galley(egui::pos2(x, rect.top()), header, theme::TEXT);
                p.galley(egui::pos2(x, rect.top() + header_h + 2.0), body, theme::TEXT_DIM);
            }
            Owned::File(file) => {
                let a = &file.attachment;
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                let p = ui.painter();
                let icon = Rect::from_center_size(egui::pos2(rect.left() + 10.0, rect.center().y), vec2(18.0, 18.0));
                icons::paint(p, icon, Icon::File, theme::TEXT_DIM);
                let x = rect.left() + 32.0;
                let name =
                    super::widgets::truncated(ui, &a.name, FontId::proportional(13.5), theme::TEXT, rect.right() - x);
                let size = super::files::size_label(a.size);
                let p = ui.painter();
                p.galley(egui::pos2(x, rect.top() + 1.0), name, theme::TEXT);
                p.text(
                    egui::pos2(x, rect.bottom() - 1.0),
                    Align2::LEFT_BOTTOM,
                    size,
                    FontId::proportional(11.5),
                    theme::TEXT_FAINT,
                );
            }
        }
    });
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
