//! Replying, editing and deleting messages, as in Discord: the "Replying to" bar over the message
//! box, a message edited in place, the actions over a hovered message, and the question before a
//! message is deleted.

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Key, KeyboardShortcut, Margin, Modifiers, Pos2, Rect, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, Message};
use crate::discord::rest::ReplyTo;
use crate::state::{Guild, Rights, Store};
use crate::theme::{self, glyph};
use crate::ui::fill;
use crate::ui::reactions;

/// The message a channel's message box answers.
#[derive(Clone, Debug)]
pub struct Reply {
    /// The message answered, as it was when Reply was clicked; it shows above the reply while
    /// the reply is sent.
    pub message: Box<Message>,
    /// Its author as the chat names them.
    pub name: String,
    /// Whether the author is pinged ("@ ON").
    pub mention: bool,
    /// The account's own message: there is no one to ping.
    pub mine: bool,
}

impl Reply {
    pub fn new(message: &Message, name: String, me: Option<Id>) -> Reply {
        let mine = me == Some(message.author.id);
        // Only what the reply line needs: not the message it answered in turn, nor its reactions.
        let message = Message { referenced_message: None, reactions: Vec::new(), ..message.clone() };
        // Discord pings the author unless "@ ON" is clicked off.
        Reply { message: Box::new(message), name, mention: !mine, mine }
    }

    /// What goes with the message sent; `guild` is the channel's server (messages loaded from
    /// history don't say it).
    pub fn target(&self, guild: Option<Id>) -> ReplyTo {
        ReplyTo { guild, channel: self.message.channel_id, message: self.message.id, mention: self.mention && !self.mine }
    }
}

/// A message being edited in place.
#[derive(Clone, Debug)]
pub struct Editing {
    pub channel: Id,
    pub message: Id,
    pub draft: String,
    original: String,
    /// The box takes the focus the first time it is drawn.
    fresh: bool,
    /// When the box was first drawn: it is kept in view while the chat around it settles.
    shown: Option<std::time::Instant>,
    /// Enter or Escape was pressed: the app saves or closes it once the chat is drawn.
    pub done: Option<Done>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    Save,
    Cancel,
}

/// What saving an edit comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The text is the same: nothing to send.
    Unchanged,
    Save(String),
    /// Nothing is left: Discord asks to delete the message instead.
    AskDelete,
}

impl Editing {
    pub fn new(message: &Message) -> Editing {
        Editing {
            channel: message.channel_id,
            message: message.id,
            draft: message.content.clone(),
            original: message.content.clone(),
            fresh: true,
            shown: None,
            done: None,
        }
    }

    /// Gives the box the focus again (after the question to delete was answered no).
    pub fn refocus(&mut self) {
        self.fresh = true;
        self.done = None;
    }

    pub fn outcome(&self) -> Outcome {
        let text = self.draft.trim();
        if text.is_empty() {
            Outcome::AskDelete
        } else if text == self.original.trim() {
            Outcome::Unchanged
        } else {
            Outcome::Save(text.to_owned())
        }
    }
}

/// A deletion waiting for a yes, with the message to show in the question.
#[derive(Clone, Debug)]
pub struct DeleteAsk {
    pub message: Box<Message>,
    /// The question was drawn before: the Enter that opened it (saving an empty edit) is not
    /// its answer.
    shown: bool,
}

impl DeleteAsk {
    pub fn new(message: &Message) -> DeleteAsk {
        DeleteAsk { message: Box::new(message.clone()), shown: false }
    }
}

/// What a menu or a button over a message asked for; the app carries it out once the frame is
/// drawn.
#[derive(Clone, Debug)]
pub enum Request {
    Reply { channel: Id, message: Id },
    Edit { channel: Id, message: Id },
    /// `ask`: show the question first; Shift held while clicking skips it.
    Delete { channel: Id, message: Id, ask: bool },
}

fn request_id() -> egui::Id {
    egui::Id::unique("message-request")
}

pub fn request(ctx: &egui::Context, request: Request) {
    ctx.data_mut(|data| data.insert_temp(request_id(), request));
}

pub fn apply(app: &mut App, ctx: &egui::Context) {
    let Some(request) = ctx.data_mut(|data| {
        let request = data.get_temp::<Request>(request_id());
        data.remove::<Request>(request_id());
        request
    }) else {
        return;
    };
    match request {
        Request::Reply { channel, message } => start_reply(app, channel, message),
        Request::Edit { channel, message } => {
            if let Some(message) = app.store.message(channel, message).filter(|m| Rights::of(m, app.store.me_id(), false).edit) {
                app.editing = Some(Editing::new(message));
            }
        }
        Request::Delete { channel, message, ask: true } => {
            if let Some(message) = app.store.message(channel, message) {
                app.delete_ask = Some(DeleteAsk::new(message));
            }
        }
        Request::Delete { channel, message, ask: false } => app.delete_message(channel, message),
    }
}

/// "Reply" on a message: the message box answers it and takes the focus.
pub fn start_reply(app: &mut App, channel: Id, message: Id) {
    let Some(message) = app.store.message(channel, message) else { return };
    let guild = app.store.channel(channel).and_then(|c| c.guild_id).and_then(|g| app.store.guild(g));
    let name = crate::ui::author_name(&app.store, guild, message).to_owned();
    let reply = Reply::new(message, name, app.store.me_id());
    app.replies.insert(channel, reply);
    app.focus_composer = true;
}

/// The text field of the message being edited.
pub fn edit_id(message: Id) -> egui::Id {
    egui::Id::unique(("edit-message", message))
}

/// "Replying to Name" over the message box, with "@ ON" (whether the author is pinged) and a
/// button that drops the reply, as does `escape` (Escape pressed in the message box). Returns
/// whether it is shown, so the box squares its top corners.
pub fn reply_bar(app: &mut App, ui: &mut Ui, channel: Id, escape: bool) -> bool {
    let Some(reply) = app.replies.get_mut(&channel) else { return false };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    let radius = theme::radius::MEDIUM;
    ui.painter().rect_filled(rect, CornerRadius { nw: radius, ne: radius, sw: 0, se: 0 }, theme::SIDEBAR);

    let close = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(24.0, 24.0));
    let response = ui
        .interact(close, egui::Id::unique(("cancel-reply", channel)), Sense::click())
        .on_hover_text(t!("Cancel Reply"))
        .on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().circle_filled(close.center(), 8.0, if response.hovered() { theme::BRIGHT } else { theme::MUTED });
    ui.painter().text(close.center(), Align2::CENTER_CENTER, glyph::CLOSE, theme::icon(7.5), theme::SIDEBAR);
    let mut cancel = response.clicked();

    let mut right = close.left() - 8.0;
    if !reply.mine {
        let (label, tip, color) = match reply.mention {
            true => (t!("@ ON"), t!("Click to stop mentioning the author"), theme::LINK),
            false => (t!("@ OFF"), t!("Click to mention the author"), theme::MUTED),
        };
        let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::bold(13.0), color);
        let toggle = Rect::from_min_size(pos2(right - galley.size().x - 12.0, rect.center().y - 12.0), vec2(galley.size().x + 12.0, 24.0));
        let response = ui
            .interact(toggle, egui::Id::unique(("reply-mention", channel)), Sense::click())
            .on_hover_text(tip)
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter().rect_filled(toggle, theme::radius::SMALL, theme::HOVER);
        }
        ui.painter().galley(toggle.center() - galley.size() / 2.0, galley, color);
        if response.clicked() {
            reply.mention = !reply.mention;
        }
        let divider = toggle.left() - 6.0;
        ui.painter().vline(divider, (rect.center().y - 8.0)..=(rect.center().y + 8.0), Stroke::new(1.0, theme::SELECTED));
        right = divider - 8.0;
    }

    let left = rect.left() + 16.0;
    let job = with_name(t!("Replying to {name}"), &reply.name, FontId::proportional(14.0), theme::MUTED, theme::TEXT, (right - left).max(40.0));
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(pos2(left, rect.center().y - galley.size().y / 2.0), galley, theme::MUTED);

    if escape {
        // Escape took the focus from the box; it stays there for typing on.
        cancel = true;
        app.focus_composer = true;
    }
    if cancel {
        app.replies.remove(&channel);
    }
    true
}

/// A sentence with a name in it, the name in bold: `template` is a translated text with a
/// `{name}` blank, so each language puts the name where it goes.
fn with_name(template: &str, name: &str, font: FontId, color: Color32, name_color: Color32, width: f32) -> LayoutJob {
    let (before, after) = template.split_once("{name}").unwrap_or((template, ""));
    let mut job = LayoutJob::default();
    let plain = TextFormat { font_id: font.clone(), color, ..Default::default() };
    job.append(before, 0.0, plain.clone());
    job.append(name, 0.0, TextFormat { font_id: theme::bold(font.size), color: name_color, ..Default::default() });
    job.append(after, 0.0, plain);
    job.wrap = TextWrapping::truncate_at_width(width);
    job
}

/// The message being edited, in place of its text: a box like the message box, then "Escape to
/// cancel • Enter to save" (both can be clicked). Enter saves, Shift+Enter starts a new line.
pub fn edit_box(ui: &mut Ui, editing: &mut Editing) {
    let id = edit_id(editing.message);
    let had_focus = ui.ctx().memory(|m| m.had_focus_last_frame(id));
    ui.add_space(2.0);
    let frame = fill(theme::INPUT).corner_radius(theme::radius::MEDIUM).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.add(
            TextEdit::multiline(&mut editing.draft)
                .id(id)
                .frame(Frame::NONE)
                .desired_rows(1)
                .desired_width(ui.available_width())
                .font(FontId::proportional(15.0))
                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
        )
    });
    let response = frame.inner;
    crate::ui::menus::text_box(&response, &mut editing.draft);
    if editing.fresh {
        editing.fresh = false;
        response.request_focus();
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(editing.draft.chars().count()))));
        state.store(ui.ctx(), id);
    }
    // Messages above can still change height right after it opens (a window being laid out,
    // pictures arriving), so it is brought into view for a moment rather than once.
    let shown = *editing.shown.get_or_insert_with(std::time::Instant::now);
    if shown.elapsed() < std::time::Duration::from_millis(600) {
        frame.response.scroll_to_me(None);
        ui.ctx().request_repaint();
    }
    if response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift) {
        editing.done = Some(Done::Save);
    } else if had_focus && ui.input(|i| i.key_pressed(Key::Escape)) {
        editing.done = Some(Done::Cancel);
    }
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let hint = |ui: &mut Ui, text: &str| {
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::LINK)).sense(Sense::click())).on_hover_cursor(CursorIcon::PointingHand)
        };
        if hint(ui, t!("Escape to cancel")).clicked() {
            editing.done = Some(Done::Cancel);
        }
        ui.label(RichText::new("•").size(12.0).color(theme::FAINT));
        if hint(ui, t!("Enter to save")).clicked() {
            editing.done = Some(Done::Save);
        }
    });
}

/// The toolbar shown last frame, and the one of this frame: (message, rect).
fn toolbar_ids() -> (egui::Id, egui::Id) {
    (egui::Id::unique("message-toolbar-last"), egui::Id::unique("message-toolbar"))
}

/// Called once per frame before the messages are drawn: the toolbar drawn in the last frame is
/// what `pointer_on` checks.
pub fn begin_toolbars(ctx: &egui::Context) {
    let (last, now) = toolbar_ids();
    ctx.data_mut(|data| {
        let shown = data.remove_temp::<Option<(Id, Rect)>>(now).flatten();
        data.insert_temp(last, shown);
    });
}

/// Whether the pointer is on a message: on its row, or on its toolbar, which reaches up over the
/// message before it (that one is then not hovered, so the two never light up together).
pub fn pointer_on(ui: &Ui, message: Id, row: Rect) -> bool {
    let shown = ui.ctx().data(|data| data.get_temp::<Option<(Id, Rect)>>(toolbar_ids().0)).flatten();
    match shown {
        Some((owner, rect)) if ui.rect_contains_pointer(rect) => owner == message,
        _ => ui.rect_contains_pointer(row),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    React,
    Reply,
    Edit,
    Delete,
}

const BUTTON: egui::Vec2 = vec2(32.0, 28.0);

/// The actions over a hovered message, at its top right as in Discord: add a reaction, reply,
/// edit (the account's own); with Shift held, delete without being asked.
pub fn toolbar(ui: &mut Ui, row: Rect, message: &Message, rights: Rights) {
    let mut actions = vec![Action::React];
    if rights.reply {
        actions.push(Action::Reply);
    }
    if rights.edit {
        actions.push(Action::Edit);
    }
    if rights.delete && ui.input(|i| i.modifiers.shift) {
        actions.push(Action::Delete);
    }
    let size = vec2(BUTTON.x * actions.len() as f32 + 4.0, BUTTON.y + 4.0);
    let top = (row.top() - 16.0).max(ui.clip_rect().top() + 2.0);
    let bar = Rect::from_min_size(pos2(row.right() - theme::GUTTER + 8.0 - size.x, top), size);
    ui.ctx().data_mut(|data| data.insert_temp(toolbar_ids().1, Some((message.id, bar))));
    ui.painter().rect(bar, theme::radius::MEDIUM, theme::CHAT, Stroke::new(1.0, theme::RAIL), egui::StrokeKind::Inside);
    for (i, action) in actions.into_iter().enumerate() {
        let rect = Rect::from_min_size(bar.min + vec2(2.0 + BUTTON.x * i as f32, 2.0), BUTTON);
        let tip = match action {
            Action::React => t!("Add Reaction"),
            Action::Reply => t!("Reply"),
            Action::Edit => t!("Edit"),
            Action::Delete => t!("Delete"),
        };
        let response = ui
            .interact(rect, egui::Id::unique(("message-action", message.id, action as u8)), Sense::click())
            .on_hover_text(tip)
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter().rect_filled(rect, theme::radius::SMALL, theme::HOVER);
        }
        let color = match (action, response.hovered()) {
            (Action::Delete, _) => theme::RED,
            (_, true) => theme::BRIGHT,
            (_, false) => theme::MUTED,
        };
        paint_action(ui, action, rect.center(), color);
        if !response.clicked() {
            continue;
        }
        let (channel, id) = (message.channel_id, message.id);
        match action {
            Action::React => reactions::request(ui.ctx(), reactions::Request::Pick { channel, message: id, at: rect.left_bottom() }),
            Action::Reply => request(ui.ctx(), Request::Reply { channel, message: id }),
            Action::Edit => request(ui.ctx(), Request::Edit { channel, message: id }),
            Action::Delete => request(ui.ctx(), Request::Delete { channel, message: id, ask: false }),
        }
    }
}

fn paint_action(ui: &Ui, action: Action, center: Pos2, color: Color32) {
    let icon = match action {
        Action::React => return reactions::smiley(ui, center, 7.0, color),
        Action::Reply => glyph::REPLY,
        Action::Edit => glyph::EDIT,
        Action::Delete => glyph::DELETE,
    };
    ui.painter().text(center, Align2::CENTER_CENTER, icon, theme::icon(16.0), color);
}

/// "Delete Message": the message as it shows in the chat, Cancel and Delete. Enter deletes.
pub fn delete_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(ask) = app.delete_ask.as_mut() else { return };
    let first = !std::mem::replace(&mut ask.shown, true);
    let ask = ask.clone();
    if first && let Some(focused) = ctx.memory(|m| m.focused()) {
        // The text box behind the question would take its Enter as well.
        ctx.memory_mut(|m| m.surrender_focus(focused));
    }
    let message = &ask.message;
    let guild = app.store.channel(message.channel_id).and_then(|c| c.guild_id).and_then(|g| app.store.guild(g));
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("confirm-delete-message")).frame(theme::dialog()).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(RichText::new(t!("Delete Message")).font(theme::bold(18.0)).color(theme::BRIGHT));
        ui.add_space(8.0);
        ui.label(RichText::new(t!("Are you sure you want to delete this message?")).size(15.0).color(theme::TEXT));
        ui.add_space(12.0);
        preview(ui, &app.store, guild, message);
        ui.add_space(12.0);
        ui.label(RichText::new(t!("Tip: hold Shift when you click Delete Message to skip this question.")).size(12.5).color(theme::MUTED));
        ui.add_space(16.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let delete = egui::Button::new(RichText::new(t!("Delete")).font(theme::bold(14.0)).color(Color32::WHITE)).fill(theme::RED).min_size(vec2(0.0, 32.0));
            if ui.add(delete).clicked() {
                answer = Some(true);
            }
            if ui.add(egui::Button::new(RichText::new(t!("Cancel")).size(14.0)).frame(false).min_size(vec2(0.0, 32.0))).clicked() {
                answer = Some(false);
            }
        });
    });
    if answer.is_none() && !first && ctx.input(|i| i.key_pressed(Key::Enter)) {
        answer = Some(true);
    }
    if answer.is_none() && !modal.should_close() {
        return;
    }
    app.delete_ask = None;
    if answer == Some(true) {
        app.delete_message(message.channel_id, message.id);
    } else if let Some(editing) = app.editing.as_mut().filter(|e| e.message == message.id) {
        // Saving an empty edit asked; a no goes back to the edit.
        editing.refocus();
    }
}

/// The message in the delete question: picture, name, time and text, without anything to click.
fn preview(ui: &mut Ui, store: &Store, guild: Option<&Guild>, message: &Message) {
    fill(theme::CHAT).corner_radius(theme::radius::MEDIUM).inner_margin(Margin::same(12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let face = egui::Image::from_uri(message.author.avatar_url(80)).corner_radius(20.0).show_loading_spinner(false);
            crate::ui::sized_picture(ui, face, vec2(40.0, 40.0), Sense::hover());
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let name = crate::ui::author_name(store, guild, message);
                    ui.label(RichText::new(name).font(theme::bold(15.5)).color(crate::ui::author_color(store, guild, message)));
                    ui.label(RichText::new(crate::ui::time_label(message.id)).size(12.0).color(theme::FAINT));
                });
                if !message.content.is_empty() {
                    let resolve = crate::ui::resolver(store, guild, message);
                    let blocks = crate::markup::parse(&message.content, &resolve);
                    crate::markup::show(ui, &blocks, theme::TEXT);
                }
                for attachment in &message.attachments {
                    ui.label(RichText::new(format!("{} {}", glyph::DOCUMENT, attachment.filename)).font(theme::icon(13.0)).color(theme::MUTED));
                }
                if message.content.is_empty() && message.attachments.is_empty() && !message.embeds.is_empty() {
                    ui.label(RichText::new(t!("Embed")).italics().color(theme::MUTED));
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use crate::discord::model::{Id, Message, User};
    use crate::discord::rest::ReplyTo;
    use crate::ui::compose::*;

    fn message(id: u64, author: u64, content: &str) -> Message {
        Message { id: Id(id), channel_id: Id(2), author: User { id: Id(author), ..Default::default() }, content: content.into(), ..Default::default() }
    }

    #[test]
    fn a_reply_pings_the_author_unless_turned_off() {
        let mut reply = Reply::new(&message(3, 7, "hi"), "Ana".into(), Some(Id(5)));
        assert!(reply.mention && !reply.mine);
        assert_eq!(reply.target(Some(Id(1))), ReplyTo { guild: Some(Id(1)), channel: Id(2), message: Id(3), mention: true });
        reply.mention = false;
        assert!(!reply.target(None).mention);
    }

    #[test]
    fn a_reply_to_oneself_pings_no_one() {
        let reply = Reply::new(&message(3, 5, "note to self"), "Ferris".into(), Some(Id(5)));
        assert!(reply.mine && !reply.mention);
        assert!(!reply.target(None).mention);
    }

    #[test]
    fn the_reply_keeps_only_what_its_line_shows() {
        let mut answered = message(3, 7, "hi");
        answered.referenced_message = Some(Box::new(message(1, 8, "older")));
        let reply = Reply::new(&answered, "Ana".into(), None);
        assert!(reply.message.referenced_message.is_none());
        assert_eq!(reply.message.content, "hi");
    }

    #[test]
    fn saving_an_edit_sends_a_change_or_asks_to_delete() {
        let mut editing = Editing::new(&message(3, 5, "helo world"));
        assert_eq!((editing.channel, editing.message, editing.draft.as_str()), (Id(2), Id(3), "helo world"));
        assert_eq!(editing.outcome(), Outcome::Unchanged);
        editing.draft = "  helo world \n".into();
        assert_eq!(editing.outcome(), Outcome::Unchanged, "only spaces around it changed");
        editing.draft = "hello world ".into();
        assert_eq!(editing.outcome(), Outcome::Save("hello world".into()));
        editing.draft = " \n ".into();
        assert_eq!(editing.outcome(), Outcome::AskDelete);
    }

    #[test]
    fn a_no_to_deleting_goes_back_to_the_edit() {
        let mut editing = Editing::new(&message(3, 5, "x"));
        editing.fresh = false;
        editing.done = Some(Done::Save);
        editing.refocus();
        assert!(editing.fresh && editing.done.is_none());
    }

    #[test]
    fn the_name_goes_where_the_language_puts_it() {
        let job = with_name("Respondiendo a {name}", "Ana", FontId::proportional(14.0), theme::MUTED, theme::TEXT, 300.0);
        assert_eq!(job.text, "Respondiendo a Ana");
        let job = with_name("{name} yanıtlanıyor", "Ana", FontId::proportional(14.0), theme::MUTED, theme::TEXT, 300.0);
        assert_eq!(job.text, "Ana yanıtlanıyor");
    }
}
