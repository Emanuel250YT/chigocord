//! The overlay: a small see-through window over games, for people with one screen. It shows who
//! is in the call (lit while they talk) and new messages for a few seconds, never taking the
//! focus and letting clicks through to the game. Its key opens the chat in it, to read and answer
//! without leaving the game; the key again or Escape goes back to the game. While the overlay
//! is off nothing of it runs, and while it has nothing to show it has no window.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, CornerRadius, FontId, Key, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, Message};
use crate::overlay::{Corner, Front, Hotkey, Signal, Watcher};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::markup;

/// Its window's title, which also finds it to place it.
pub const TITLE: &str = "Chigocord Overlay";
/// The window while it only shows: wide enough for a name and two lines of a message.
pub const SHOWING: Vec2 = vec2(320.0, 460.0);
/// The window while its chat is open.
const CHATTING: Vec2 = vec2(420.0, 560.0);
const MARGIN: f32 = 16.0;
const GAP: f32 = 8.0;
/// How long a new message stays, the last part of it fading out.
const TOAST_LIFE: Duration = Duration::from_secs(8);
const FADE: Duration = Duration::from_millis(600);
const MOST_TOASTS: usize = 3;
/// Call members listed before "and N more".
const MOST_ROWS: usize = 10;
const ROW: f32 = 28.0;
const TOAST: f32 = 70.0;
/// Messages kept in the open chat's list.
const CHAT_MESSAGES: usize = 50;

#[derive(Default)]
pub struct Overlay {
    /// The thread holding the key, and the key it holds (or failed to start with: not retried).
    watcher: Option<(Hotkey, Option<Watcher>)>,
    presses: Arc<AtomicU32>,
    seen: u32,
    /// Its chat is open and has the focus.
    pub open: bool,
    /// The window to give the focus back to when the chat closes.
    give_back: Option<isize>,
    toasts: VecDeque<Toast>,
    /// The chat shown while open, and the ones to switch to there (newest first).
    channel: Option<Id>,
    recent: VecDeque<Id>,
    /// Channels whose messages were asked for here.
    loaded: HashSet<Id>,
    draft: String,
    front: Front,
    /// Where the window was last put: open, corner, screen.
    placed: Option<(bool, Corner, [i32; 4])>,
    had_focus: bool,
    focus_composer: bool,
    /// Another program holds the overlay's key.
    pub key_taken: bool,
    /// Demo screenshots capture the main window only: the overlay is drawn there instead.
    pub inline: bool,
}

/// A new message as it shows: what it needs is copied, since Chigocord keeps no messages for
/// channels it has not loaded.
struct Toast {
    author: crate::discord::model::User,
    name: String,
    place: String,
    text: String,
    at: Instant,
}

impl Toast {
    fn of(app: &App, message: &Message) -> Toast {
        let guild = message.guild_id.and_then(|g| app.store.guild(g));
        Toast {
            author: message.author.clone(),
            name: crate::ui::author_name(&app.store, guild, message).to_owned(),
            place: place_name(app, message.channel_id),
            text: summary(app, message),
            at: Instant::now(),
        }
    }
}

/// Every frame, also while Chigocord is hidden: the key, the messages' time, and whether the
/// window has to be drawn.
pub fn logic(app: &mut App, ctx: &egui::Context) {
    if !app.settings.overlay {
        if app.overlay.watcher.is_some() || app.overlay.open || !app.overlay.toasts.is_empty() {
            let inline = app.overlay.inline;
            app.overlay = Overlay { inline, ..Default::default() };
        }
        return;
    }
    let key = app.settings.overlay_key;
    if !app.demo && app.overlay.watcher.as_ref().is_none_or(|(held, _)| *held != key) {
        // The old key is let go before the new one is taken.
        app.overlay.watcher = None;
        let (presses, ctx) = (app.overlay.presses.clone(), ctx.clone());
        let watcher = Watcher::start(key, move |signal| {
            if let Signal::Key = signal {
                presses.fetch_add(1, Ordering::Relaxed);
            }
            ctx.request_repaint();
        });
        if watcher.is_none() {
            crate::cache::debug_log("overlay: the key's thread did not start");
        }
        app.overlay.key_taken = watcher.as_ref().is_some_and(|w| w.key_taken);
        app.overlay.watcher = Some((key, watcher));
    }
    let presses = app.overlay.presses.load(Ordering::Relaxed);
    if presses != app.overlay.seen {
        app.overlay.seen = presses;
        if app.overlay.open { close(app, true) } else { open(app) }
    }
    if !app.demo {
        app.overlay.front = crate::overlay::front();
    }
    let now = Instant::now();
    app.overlay.toasts.retain(|toast| now.duration_since(toast.at) < TOAST_LIFE);
    if visible(app) && ctx.input(|i| i.viewport().visible()) == Some(false) {
        // A hidden window runs no ui, and the overlay is drawn from it.
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
    }
}

/// Opens the chat, on the channel open in Chigocord or else the last one a message came from.
pub fn open(app: &mut App) {
    let viewing = app.view.channel().filter(|c| app.store.channel(*c).is_some_and(|c| !c.is_voice()));
    let overlay = &mut app.overlay;
    overlay.channel = viewing.or(overlay.channel).or_else(|| overlay.recent.front().copied());
    if let Some(channel) = overlay.channel {
        remember(overlay, channel);
    }
    let front = crate::overlay::focused_window();
    overlay.give_back = (!overlay.front.ours && front != 0).then_some(front);
    overlay.open = true;
    overlay.placed = None;
    overlay.had_focus = false;
    overlay.focus_composer = true;
}

fn close(app: &mut App, give_focus: bool) {
    let overlay = &mut app.overlay;
    overlay.open = false;
    overlay.placed = None;
    if let Some(window) = overlay.give_back.take()
        && give_focus
    {
        crate::overlay::give_focus_back(window);
    }
}

fn remember(overlay: &mut Overlay, channel: Id) {
    overlay.recent.retain(|c| *c != channel);
    overlay.recent.push_front(channel);
    overlay.recent.truncate(5);
}

/// A new message: shown for a while if it is in the channel open in Chigocord, a direct message,
/// or mentions you, and its channel is not muted.
pub fn message(app: &mut App, message: &Message, viewing: Option<Id>) {
    if !app.settings.overlay || !app.settings.overlay_messages || app.overlay.front.ours {
        return;
    }
    let store = &app.store;
    let me = store.me_id();
    if Some(message.author.id) == me {
        return;
    }
    let channel = message.channel_id;
    let mentioned = message.mentions.iter().any(|u| Some(u.id) == me);
    let direct = store.dm(channel).is_some();
    let guild_muted = message.guild_id.and_then(|g| store.guild(g)).is_some_and(|g| g.muted);
    let muted = guild_muted || store.muted_channels.contains(&channel);
    if !(mentioned || ((direct || viewing == Some(channel)) && !muted)) {
        return;
    }
    let toast = Toast::of(app, message);
    let overlay = &mut app.overlay;
    overlay.toasts.push_front(toast);
    overlay.toasts.truncate(MOST_TOASTS);
    remember(overlay, channel);
}

/// Over the window in front: always while the chat is open, else when there is something to
/// show and Chigocord is not in front (and, if asked, only over full-screen programs).
fn visible(app: &App) -> bool {
    let overlay = &app.overlay;
    if overlay.open {
        return true;
    }
    let over = !overlay.front.ours && (!app.settings.overlay_full_screen_only || overlay.front.full_screen);
    (over || overlay.inline) && (!overlay.toasts.is_empty() || !voice_rows(app).is_empty())
}

/// Draws the overlay's window, or nothing.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.settings.overlay || !visible(app) {
        app.overlay.placed = None;
        return;
    }
    let open = app.overlay.open;
    let size = if open { CHATTING } else { SHOWING };
    if app.overlay.inline {
        let screen = ctx.content_rect();
        let corner = app.settings.overlay_corner;
        let x = if corner.right() { screen.right() - size.x - MARGIN } else { screen.left() + MARGIN };
        let y = if corner.bottom() { screen.bottom() - size.y - MARGIN } else { screen.top() + MARGIN };
        egui::Area::new(egui::Id::unique("overlay-screenshot")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            draw(app, ui, rect);
        });
        return;
    }
    let builder = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size(size)
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_active(open)
        .with_mouse_passthrough(!open);
    let id = egui::ViewportId::from_hash_of("overlay");
    ctx.show_viewport_immediate(id, builder, |ui, _| {
        let rect = ui.max_rect();
        draw(app, ui, rect);
    });
    let corner = app.settings.overlay_corner;
    let screen = app.overlay.front.screen;
    if app.overlay.placed != Some((open, corner, screen)) && crate::overlay::place(TITLE, corner, screen, size, MARGIN, open).is_some() {
        app.overlay.placed = Some((open, corner, screen));
        if open {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }
    }
}

fn draw(app: &mut App, ui: &mut Ui, rect: Rect) {
    if app.overlay.open {
        chat(app, ui, rect);
    } else {
        showing(app, ui, rect);
    }
}

/// A card's background at the chosen opacity.
fn card(ui: &Ui, rect: Rect, opacity: f32) {
    let fill = Color32::from_rgba_unmultiplied(0x1e, 0x1f, 0x22, (opacity.clamp(0.2, 1.0) * 255.0) as u8);
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().rect_stroke(rect, 8.0, Stroke::new(1.0, Color32::from_white_alpha(18)), StrokeKind::Inside);
}

struct VoiceRow {
    user: crate::discord::model::User,
    name: String,
    speaking: bool,
    muted: bool,
    deafened: bool,
}

/// Who to list from the call: everyone, or only who is talking.
fn voice_rows(app: &App) -> Vec<VoiceRow> {
    let Some(call) = app.call.as_ref().filter(|_| app.settings.overlay_voice) else { return Vec::new() };
    let only_talking = app.settings.overlay_voice_talking_only;
    let me = app.store.me_id();
    let mut rows: Vec<VoiceRow> = app
        .store
        .voice_in(call.channel)
        .into_iter()
        .map(|state| {
            let name = app.store.person_name(state);
            let own = Some(state.user_id) == me;
            VoiceRow {
                user: crate::ui::call::voice_user(app, state.user_id, &name),
                speaking: call.speaking.contains(&state.user_id),
                muted: state.self_mute || state.mute || (own && app.muted),
                deafened: state.self_deaf || state.deaf || (own && app.deafened),
                name,
            }
        })
        .filter(|row| row.speaking || !only_talking)
        .collect();
    rows.sort_by_key(|row| !row.speaking);
    rows
}

/// The call and the new messages, stacked from the overlay's corner.
fn showing(app: &mut App, ui: &mut Ui, rect: Rect) {
    let opacity = app.settings.overlay_opacity;
    let bottom = app.settings.overlay_corner.bottom();
    let rows = voice_rows(app);
    let mut heights = Vec::new();
    if !rows.is_empty() {
        heights.push(26.0 + rows.len().min(MOST_ROWS) as f32 * ROW + if rows.len() > MOST_ROWS { 20.0 } else { 0.0 } + 8.0);
    }
    heights.extend(app.overlay.toasts.iter().map(|_| TOAST));
    // From the corner out: the call nearest to it, then the newest message.
    let mut y = if bottom { rect.bottom() } else { rect.top() };
    let mut next = |height: f32| {
        let top = if bottom { y - height } else { y };
        y = if bottom { y - height - GAP } else { y + height + GAP };
        Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), height))
    };
    let mut heights = heights.into_iter();
    if !rows.is_empty()
        && let Some(height) = heights.next()
    {
        voice_card(app, ui, next(height), &rows, opacity);
    }
    let now = Instant::now();
    let mut soonest: Option<Duration> = None;
    for toast in &app.overlay.toasts {
        let Some(height) = heights.next() else { break };
        let card_rect = next(height);
        if card_rect.top() < rect.top() || card_rect.bottom() > rect.bottom() {
            break;
        }
        let left = TOAST_LIFE.saturating_sub(now.duration_since(toast.at));
        let fade = (left.as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        // Repainted only to fade, then once more when it goes.
        let wait = if left > FADE { left - FADE } else { Duration::from_millis(33) };
        soonest = Some(soonest.map_or(wait, |s| s.min(wait)));
        ui.scope(|ui| {
            ui.multiply_opacity(fade);
            toast_card(ui, card_rect, toast, opacity);
        });
    }
    if let Some(wait) = soonest {
        ui.ctx().request_repaint_after(wait);
    }
}

fn voice_card(app: &App, ui: &mut Ui, rect: Rect, rows: &[VoiceRow], opacity: f32) {
    card(ui, rect, opacity);
    let channel = app.call.as_ref().and_then(|c| app.store.channel(c.channel));
    let title = match channel {
        Some(c) if c.guild_id.is_none() => app.store.dm_name(c),
        Some(c) => c.name.clone().unwrap_or_default(),
        None => t!("Voice Call").to_owned(),
    };
    let header = pos2(rect.left() + 10.0, rect.top() + 14.0);
    ui.painter().text(header, Align2::LEFT_CENTER, glyph::SPEAKER, theme::icon(12.0), theme::MUTED);
    crate::ui::paint_text(ui, header + vec2(18.0, 0.0), &title, FontId::proportional(12.0), theme::MUTED, rect.width() - 36.0);
    let mut y = rect.top() + 26.0;
    for row in rows.iter().take(MOST_ROWS) {
        let face = Rect::from_min_size(pos2(rect.left() + 10.0, y + 3.0), vec2(22.0, 22.0));
        crate::ui::call::avatar(ui, face, Some(&row.user), &row.name);
        if row.speaking {
            ui.painter().circle_stroke(face.center(), 12.5, Stroke::new(2.0, theme::GREEN));
        }
        let color = if row.speaking { theme::BRIGHT } else { theme::TEXT };
        let font = if row.speaking { theme::bold(13.5) } else { FontId::proportional(13.5) };
        crate::ui::paint_text(ui, pos2(face.right() + 8.0, face.center().y), &row.name, font, color, rect.width() - 84.0);
        let mut x = rect.right() - 14.0;
        for (on, icon) in [(row.deafened, glyph::HEADPHONES), (row.muted, glyph::MIC_OFF)] {
            if on {
                ui.painter().text(pos2(x, y + ROW / 2.0), Align2::CENTER_CENTER, icon, theme::icon(12.0), theme::RED);
                x -= 18.0;
            }
        }
        y += ROW;
    }
    if rows.len() > MOST_ROWS {
        let more = t!("and {count} more", count = rows.len() - MOST_ROWS);
        ui.painter().text(pos2(rect.left() + 40.0, y + 8.0), Align2::LEFT_CENTER, more, FontId::proportional(12.0), theme::MUTED);
    }
}

/// Where a message was posted, as its toast names it.
fn place_name(app: &App, channel: Id) -> String {
    match app.store.channel(channel) {
        Some(c) if c.guild_id.is_none() => app.store.dm_name(c),
        Some(c) => format!("#{}", c.name.as_deref().unwrap_or_default()),
        None => String::new(),
    }
}

fn toast_card(ui: &mut Ui, rect: Rect, toast: &Toast, opacity: f32) {
    card(ui, rect, opacity);
    let face = Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 10.0), vec2(32.0, 32.0));
    crate::ui::call::avatar(ui, face, Some(&toast.author), &toast.name);
    let x = face.right() + 10.0;
    let width = rect.right() - 10.0 - x;
    let name_rect = crate::ui::paint_text(ui, pos2(x, rect.top() + 18.0), &toast.name, theme::bold(13.5), theme::BRIGHT, width * 0.6);
    let place_width = rect.right() - 10.0 - name_rect.right() - 6.0;
    crate::ui::paint_text(ui, pos2(name_rect.right() + 6.0, rect.top() + 18.0), &toast.place, FontId::proportional(12.0), theme::MUTED, place_width);
    let mut job = egui::text::LayoutJob::simple(toast.text.clone(), FontId::proportional(13.0), theme::TEXT, width);
    job.wrap.max_rows = 2;
    job.wrap.overflow_character = Some('…');
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(pos2(x, rect.top() + 30.0), galley, theme::TEXT);
}

/// A message as one line of plain text: mentions and emoji by name, files and stickers named.
fn summary(app: &App, message: &Message) -> String {
    let guild = message.guild_id.and_then(|g| app.store.guild(g));
    let resolve = crate::ui::resolver(&app.store, guild, message);
    let mut text = markup::plain(&markup::parse(&message.content, &resolve));
    for sticker in &message.sticker_items {
        push_part(&mut text, &format!("[{}]", sticker.name));
    }
    for file in &message.attachments {
        push_part(&mut text, &format!("[{}]", file.filename));
    }
    // A link alone shows its preview in the chat; here, what it is.
    if text.is_empty() {
        for embed in &message.embeds {
            let name = match (embed.title.as_deref(), embed.kind.as_deref()) {
                (Some(title), _) => title,
                (None, Some("gifv")) => "GIF",
                (None, Some("image")) => t!("Image"),
                (None, Some("video")) => t!("Video"),
                _ => t!("Link"),
            };
            push_part(&mut text, &t!("[{name}]", name = name));
        }
    }
    text
}

fn push_part(text: &mut String, part: &str) {
    if !text.is_empty() {
        text.push(' ');
    }
    text.push_str(part);
}

/// The open chat: the channel's last messages, the channels to switch to, and a box to answer.
fn chat(app: &mut App, ui: &mut Ui, rect: Rect) {
    let focused = ui.input(|i| i.focused);
    if app.overlay.had_focus && !focused && !app.overlay.inline {
        // Clicked back into the game: the chat closes, and the game keeps its focus.
        close(app, false);
        return;
    }
    app.overlay.had_focus |= focused;
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        close(app, true);
        return;
    }
    let opacity = app.settings.overlay_opacity.max(0.92);
    card(ui, rect, opacity);
    let inner = rect.shrink(12.0);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    let ui = &mut ui;
    let channel = app.overlay.channel;

    // The header: where, and how to go back.
    ui.horizontal(|ui| {
        let title = channel.map(|c| place_name(app, c)).unwrap_or_else(|| t!("Chat").to_owned());
        ui.label(egui::RichText::new(title).font(theme::bold(15.0)).color(theme::BRIGHT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close_button = ui.add(egui::Button::new(egui::RichText::new(glyph::CLOSE).font(theme::icon(11.0))).frame(false));
            if close_button.on_hover_text(t!("Back to the game (Esc)")).clicked() {
                close(app, true);
            }
            let hint = t!("{key} or Esc to go back", key = app.settings.overlay_key.label());
            ui.label(egui::RichText::new(hint).size(11.0).color(theme::FAINT));
        });
    });
    if !app.overlay.open {
        return;
    }
    // The channels messages came from, to switch between.
    if app.overlay.recent.len() > 1 {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let recent: Vec<Id> = app.overlay.recent.iter().copied().collect();
            for other in recent {
                let selected = channel == Some(other);
                if ui.selectable_label(selected, place_name(app, other)).clicked() {
                    app.overlay.channel = Some(other);
                    app.overlay.focus_composer = true;
                }
            }
        });
    }
    ui.add_space(6.0);
    let Some(channel) = app.overlay.channel else {
        ui.add_space(24.0);
        ui.label(egui::RichText::new(t!("Open a channel in Chigocord, or wait for a message, to chat here.")).color(theme::MUTED));
        return;
    };
    load(app, channel);

    let composer_height = 44.0;
    let list_height = (ui.available_height() - composer_height - 8.0).max(80.0);
    egui::ScrollArea::vertical().max_height(list_height).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        let messages: Vec<&Message> = app.store.logs.get(&channel).map(|log| log.messages.values().rev().take(CHAT_MESSAGES).collect()).unwrap_or_default();
        if messages.is_empty() {
            ui.label(egui::RichText::new(t!("No messages yet.")).color(theme::MUTED));
        }
        for message in messages.into_iter().rev() {
            chat_line(app, ui, message);
        }
    });
    ui.add_space(8.0);
    let hint = t!("Message {place}", place = place_name(app, channel));
    let edit = egui::TextEdit::multiline(&mut app.overlay.draft).hint_text(hint).desired_rows(1).desired_width(f32::INFINITY).return_key(None);
    let response = egui::Frame::new().fill(theme::INPUT).corner_radius(CornerRadius::same(8)).inner_margin(8.0).show(ui, |ui| ui.add(edit)).inner;
    if std::mem::take(&mut app.overlay.focus_composer) {
        response.request_focus();
    }
    // Enter sends; Shift+Enter starts a new line.
    let enter = ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
    if response.has_focus() && enter {
        let text = std::mem::take(&mut app.overlay.draft).trim().to_owned();
        if !text.is_empty() {
            app.send_message(channel, text);
        }
        response.request_focus();
    }
}

fn chat_line(app: &App, ui: &mut Ui, message: &Message) {
    let guild = message.guild_id.and_then(|g| app.store.guild(g));
    ui.horizontal_top(|ui| {
        let (face, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
        crate::ui::call::avatar(ui, face, Some(&message.author), message.author_name());
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let color = crate::ui::author_color(&app.store, guild, message);
                ui.label(egui::RichText::new(crate::ui::author_name(&app.store, guild, message)).font(theme::bold(13.0)).color(color));
                ui.label(egui::RichText::new(crate::ui::time_label(message.id)).size(11.0).color(theme::FAINT));
            });
            let text = summary(app, message);
            if !text.is_empty() {
                ui.add(egui::Label::new(egui::RichText::new(text).size(13.5).color(theme::TEXT)).wrap());
            }
        });
    });
    ui.add_space(6.0);
}

/// Asks once for the messages of a channel Chigocord has not loaded.
fn load(app: &mut App, channel: Id) {
    if app.demo || app.is_opened(channel) || !app.overlay.loaded.insert(channel) {
        return;
    }
    app.store.log(channel).loading = true;
    app.send(Command::LoadMessages { channel, before: None });
}

/// For `--demo-overlay` and `--demo-overlay-chat`: the overlay drawn in the main window, with
/// two new messages, or its chat open on the general channel.
pub fn demo(app: &mut App, chat: bool) {
    app.settings.overlay = true;
    app.overlay.inline = true;
    let log: Vec<Message> = app.store.logs.values().flat_map(|log| log.messages.values().filter(|m| !m.content.is_empty()).cloned()).collect();
    for message in log.iter().rev().take(2) {
        let toast = Toast::of(app, message);
        app.overlay.toasts.push_back(toast);
        remember(&mut app.overlay, message.channel_id);
    }
    if chat {
        open(app);
    }
}
