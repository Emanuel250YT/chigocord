//! Voice and calls: who is in each voice channel, the connected-call panel, mute and deafen,
//! a voice channel's own view (everyone as a tile, and the stream going out), the call area of
//! direct messages, and the incoming-call card.

use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, User};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::ui::{paint_text, profile};
use crate::voice::CallState;

fn paint_glyph(ui: &Ui, center: Pos2, icon: &str, size: f32, color: Color32) {
    ui.painter().text(center, Align2::CENTER_CENTER, icon, theme::icon(size), color);
}

/// A red strike through an icon (deafened headphones), cut out of `background`.
fn strike(ui: &Ui, center: Pos2, size: f32, background: Color32) {
    let half = size * 0.48;
    let line = [center + vec2(half, -half), center + vec2(-half, half)];
    ui.painter().line_segment(line, Stroke::new(4.0, background));
    ui.painter().line_segment(line, Stroke::new(2.0, theme::RED));
}

fn avatar(ui: &Ui, rect: Rect, user: Option<&User>, name: &str) {
    match user {
        Some(user) => egui::Image::from_uri(user.avatar_url(128))
            .corner_radius(rect.width() / 2.0)
            .show_loading_spinner(false)
            .paint_at(ui, rect),
        None => {
            ui.painter().circle_filled(rect.center(), rect.width() / 2.0, theme::ACCENT);
            let initial: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, initial, theme::bold(rect.width() * 0.45), Color32::WHITE);
        }
    }
}

/// A square icon button, as in the account panel.
fn icon_button(ui: &mut Ui, rect: Rect, id: &str, tip: &str, icon: &str, color: Color32) -> egui::Response {
    let response = ui.interact(rect, egui::Id::unique(("voice-button", id)), Sense::click()).on_hover_text(tip);
    if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, theme::SELECTED);
    }
    let color = if response.hovered() && color == theme::MUTED { theme::TEXT } else { color };
    paint_glyph(ui, rect.center(), icon, 18.0, color);
    response
}

/// A round button for the call area and the incoming-call card.
#[allow(clippy::too_many_arguments)]
fn round_button(ui: &mut Ui, center: Pos2, radius: f32, id: &str, tip: &str, icon: &str, fill: Color32, color: Color32) -> egui::Response {
    let rect = Rect::from_center_size(center, vec2(radius * 2.0, radius * 2.0));
    let response = ui.interact(rect, egui::Id::unique(("round-button", id)), Sense::click()).on_hover_text(tip);
    let fill = if response.hovered() { fill.gamma_multiply(0.85) } else { fill };
    ui.painter().circle_filled(center, radius, fill);
    paint_glyph(ui, center, icon, radius * 0.8, color);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

// ---- Account panel and server sidebar ----------------------------------------------------------

/// Mute and deafen, ending at `right`; returns the left edge they take.
pub fn device_buttons(app: &mut App, ui: &mut Ui, right: f32, y: f32) -> f32 {
    let headphones = Rect::from_center_size(pos2(right - 16.0, y), vec2(32.0, 32.0));
    let mic = headphones.translate(vec2(-34.0, 0.0));
    let mic_off = app.muted || app.deafened;
    let (icon, color, tip) = if mic_off { (glyph::MIC_OFF, theme::RED, "Unmute") } else { (glyph::MIC, theme::MUTED, "Mute") };
    if icon_button(ui, mic, "mic", tip, icon, color).clicked() {
        app.toggle_mute();
    }
    let (color, tip) = if app.deafened { (theme::RED, "Undeafen") } else { (theme::MUTED, "Deafen") };
    let response = icon_button(ui, headphones, "deafen", tip, glyph::HEADPHONES, color);
    if app.deafened {
        strike(ui, headphones.center(), 18.0, if response.hovered() { theme::SELECTED } else { theme::PANEL });
    }
    if response.clicked() {
        app.toggle_deaf();
    }
    mic.left()
}

/// Someone in voice as a `User`, even when only their id is known.
fn voice_user(app: &App, id: Id, name: &str) -> User {
    app.store.person(id).cloned().unwrap_or_else(|| User { id, username: name.to_owned(), ..Default::default() })
}

/// The people in a voice channel, listed under it.
pub fn voice_members(app: &App, ui: &mut Ui, guild: Option<Id>, channel: Id) {
    let speaking = app.call.as_ref().filter(|c| c.channel == channel).map(|c| &c.speaking);
    let me = app.store.me_id();
    for state in app.store.voice_in(channel) {
        let name = app.store.person_name(state);
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
        if response.hovered() {
            ui.painter().rect_filled(rect.shrink2(vec2(30.0, 1.0)).translate(vec2(22.0, 0.0)), 4.0, theme::HOVER);
        }
        profile::interact(&response, &voice_user(app, state.user_id, &name), guild, me);
        let y = rect.center().y;
        let face = Rect::from_center_size(pos2(rect.left() + 46.0, y), vec2(22.0, 22.0));
        let talking = speaking.is_some_and(|s| s.contains(&state.user_id));
        avatar(ui, face, app.store.person(state.user_id), &name);
        if talking {
            ui.painter().circle_stroke(face.center(), 12.5, Stroke::new(2.0, theme::GREEN));
        }
        let mut right = rect.right() - 14.0;
        if state.self_stream {
            let galley = ui.painter().layout_no_wrap("LIVE".to_owned(), theme::bold(10.0), Color32::WHITE);
            let pill = Rect::from_min_max(pos2(right - galley.size().x - 10.0, y - 8.0), pos2(right, y + 8.0));
            ui.painter().rect_filled(pill, 8.0, theme::RED);
            ui.painter().galley(pill.center() - galley.size() / 2.0, galley, Color32::WHITE);
            right = pill.left() - 4.0;
        }
        if state.self_video {
            paint_glyph(ui, pos2(right - 8.0, y), glyph::VIDEO, 14.0, theme::MUTED);
            right -= 20.0;
        }
        if state.self_deaf || state.deaf {
            let center = pos2(right - 8.0, y);
            paint_glyph(ui, center, glyph::HEADPHONES, 14.0, theme::MUTED);
            strike(ui, center, 14.0, theme::SIDEBAR);
            right -= 20.0;
        }
        if state.self_mute || state.mute {
            paint_glyph(ui, pos2(right - 8.0, y), glyph::MIC_OFF, 14.0, theme::MUTED);
            right -= 20.0;
        }
        let color = if talking { theme::BRIGHT } else { theme::MUTED };
        let x = face.right() + 8.0;
        paint_text(ui, pos2(x, y), &name, FontId::proportional(14.0), color, right - x - 4.0);
    }
}

/// "Voice Connected" with where, and a button to hang up; above the account panel.
pub fn voice_panel(app: &mut App, ui: &mut Ui) {
    let Some(call) = app.call.clone() else { return };
    let rect = ui.max_rect();
    ui.painter().hline(rect.x_range().expand(8.0), rect.top(), Stroke::new(1.0, theme::SIDEBAR));
    let (color, status) = match &call.state {
        CallState::Connecting => (theme::YELLOW, "Connecting…"),
        CallState::Connected => (theme::GREEN, "Voice Connected"),
        CallState::Failed(_) => (theme::RED, "Voice Failed"),
    };
    let hang_up = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(32.0, 32.0));
    let share = hang_up.translate(vec2(-34.0, 0.0));
    let width = share.left() - rect.left() - 8.0;
    let status_rect = paint_text(ui, pos2(rect.left() + 4.0, rect.center().y - 9.0), status, theme::bold(14.0), color, width);
    if let CallState::Failed(reason) = &call.state {
        ui.interact(status_rect, egui::Id::unique("voice-status"), Sense::hover()).on_hover_text(reason);
    }
    let place = match call.guild {
        Some(guild) => {
            let guild = app.store.guild(guild);
            let channel = guild.and_then(|g| g.channel(call.channel)).and_then(|c| c.name.clone()).unwrap_or_default();
            format!("{channel} / {}", guild.map(|g| g.name.as_str()).unwrap_or_default())
        }
        None => app.store.dm(call.channel).map(|c| app.store.dm_name(c)).unwrap_or_else(|| "Call".to_owned()),
    };
    let place_rect = paint_text(ui, pos2(rect.left() + 4.0, rect.center().y + 9.0), &place, FontId::proportional(12.0), theme::MUTED, width);
    let place_response = ui.interact(place_rect, egui::Id::unique("voice-place"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    if place_response.hovered() {
        ui.painter().hline(place_rect.x_range(), place_rect.bottom(), Stroke::new(1.0, theme::MUTED));
    }
    if place_response.clicked() {
        app.open_call_view();
    }
    share_button(app, ui, share);
    if icon_button(ui, hang_up, "hang-up", "Disconnect", glyph::HANG_UP, theme::MUTED).clicked() {
        app.send(Command::LeaveVoice);
    }
}

/// Opens the screen picker, or stops the stream going on.
fn share_button(app: &mut App, ui: &mut Ui, rect: Rect) {
    let live = app.streaming.is_some();
    let (color, tip) = if live { (theme::GREEN, "Stop Streaming") } else { (theme::MUTED, "Share Your Screen") };
    if icon_button(ui, rect, "share-screen", tip, glyph::SCREEN, color).clicked() {
        if live {
            app.stop_stream();
        } else {
            app.open_share_picker();
        }
    }
}

// ---- Direct messages -----------------------------------------------------------------------------

/// Whether a direct message shows its call area: a call is going on there.
pub fn has_call(app: &App, channel: Id) -> bool {
    app.store.calls.contains_key(&channel) || app.call.as_ref().is_some_and(|c| c.channel == channel)
}

/// The phone button in a direct message's header; it starts a call or joins the one going on.
pub fn call_button(app: &mut App, ui: &mut Ui, center: Pos2, channel: Id) {
    let in_call = app.call.as_ref().is_some_and(|c| c.channel == channel);
    let rect = Rect::from_center_size(center, vec2(32.0, 32.0));
    let tip = if app.store.calls.contains_key(&channel) { "Join Call" } else { "Start Voice Call" };
    if in_call {
        paint_glyph(ui, center, glyph::PHONE, 18.0, theme::GREEN);
    } else if icon_button(ui, rect, "start-call", tip, glyph::PHONE, theme::MUTED).clicked() {
        app.start_call(channel);
    }
}

/// The people in a direct message's call (and those being rung), with its controls.
pub fn call_area(app: &mut App, ui: &mut Ui, channel: Id) {
    let rect = ui.max_rect();
    let in_call = app.call.as_ref().is_some_and(|c| c.channel == channel);
    let speaking = app.call.as_ref().filter(|c| c.channel == channel).map(|c| c.speaking.clone()).unwrap_or_default();

    let mut people: Vec<(Id, String, bool)> =
        app.store.voice_in(channel).iter().map(|s| (s.user_id, app.store.person_name(s), true)).collect();
    if in_call
        && let Some(me) = app.store.me.as_ref()
        && !people.iter().any(|p| p.0 == me.id)
    {
        people.insert(0, (me.id, me.display_name().to_owned(), true));
    }
    if let Some(call) = app.store.calls.get(&channel) {
        for id in &call.ringing {
            if !people.iter().any(|p| p.0 == *id) {
                let name = app.store.person(*id).map(|u| u.display_name().to_owned()).unwrap_or_default();
                people.push((*id, name, false));
            }
        }
    }

    let size = 72.0;
    let gap = 20.0;
    // The stream going out shows next to the people, as Discord shows it.
    let preview = if in_call { app.stream_preview(ui.ctx()) } else { None };
    let preview_width = size * 16.0 / 9.0;
    let total = people.len() as f32 * size
        + preview.as_ref().map_or(0.0, |_| preview_width + gap)
        + people.len().saturating_sub(1) as f32 * gap;
    let mut x = rect.center().x - total / 2.0;
    let y = rect.top() + 24.0 + size / 2.0;
    let me = app.store.me_id();
    for (id, name, present) in &people {
        let face = Rect::from_center_size(pos2(x + size / 2.0, y), vec2(size, size));
        avatar(ui, face, app.store.person(*id), name);
        if !present {
            ui.painter().circle_filled(face.center(), size / 2.0, Color32::from_black_alpha(150));
        }
        if speaking.contains(id) {
            ui.painter().circle_stroke(face.center(), size / 2.0 + 3.0, Stroke::new(3.0, theme::GREEN));
        }
        let tip = if *present { name.clone() } else { format!("{name} · Ringing…") };
        let response = ui.interact(face, egui::Id::unique(("call-face", *id)), Sense::click()).on_hover_text(tip);
        profile::interact(&response, &voice_user(app, *id, name), None, me);
        x += size + gap;
    }
    if let Some(texture) = &preview {
        let tile = Rect::from_min_size(pos2(x, y - size / 2.0), vec2(preview_width, size));
        stream_tile(ui, tile, texture);
    }

    let y = rect.bottom() - 34.0;
    let cx = rect.center().x;
    if in_call {
        call_controls(app, ui, pos2(cx, y));
    } else if join_button(ui, pos2(cx, y), "Join Call") {
        app.join_voice(None, channel);
    }
}

/// Mute, deafen, share the screen and hang up, as round buttons centered on `center`.
fn call_controls(app: &mut App, ui: &mut Ui, center: Pos2) {
    let (cx, y) = (center.x, center.y);
    let mic_off = app.muted || app.deafened;
    let (icon, color, tip) = if mic_off { (glyph::MIC_OFF, theme::RED, "Unmute") } else { (glyph::MIC, theme::BRIGHT, "Mute") };
    if round_button(ui, pos2(cx - 90.0, y), 22.0, "call-mic", tip, icon, theme::SELECTED, color).clicked() {
        app.toggle_mute();
    }
    let (color, tip) = if app.deafened { (theme::RED, "Undeafen") } else { (theme::BRIGHT, "Deafen") };
    let response = round_button(ui, pos2(cx - 30.0, y), 22.0, "call-deafen", tip, glyph::HEADPHONES, theme::SELECTED, color);
    if app.deafened {
        strike(ui, pos2(cx - 30.0, y), 17.6, theme::SELECTED);
    }
    if response.clicked() {
        app.toggle_deaf();
    }
    let live = app.streaming.is_some();
    let (fill, color, tip) = if live { (theme::GREEN, Color32::WHITE, "Stop Streaming") } else { (theme::SELECTED, theme::BRIGHT, "Share Your Screen") };
    if round_button(ui, pos2(cx + 30.0, y), 22.0, "call-share", tip, glyph::SCREEN, fill, color).clicked() {
        if live {
            app.stop_stream();
        } else {
            app.open_share_picker();
        }
    }
    if round_button(ui, pos2(cx + 90.0, y), 22.0, "call-hang-up", "Disconnect", glyph::HANG_UP, theme::RED, Color32::WHITE).clicked() {
        app.send(Command::LeaveVoice);
    }
}

/// The green pill that joins a call or voice channel; `true` when clicked.
fn join_button(ui: &mut Ui, center: Pos2, label: &str) -> bool {
    let button = Rect::from_center_size(center, vec2(136.0, 38.0));
    let response = ui.interact(button, egui::Id::unique(("join-call", label)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let fill = if response.hovered() { theme::GREEN.gamma_multiply(0.85) } else { theme::GREEN };
    ui.painter().rect_filled(button, 19.0, fill);
    paint_glyph(ui, button.left_center() + vec2(24.0, 0.0), glyph::PHONE, 15.0, Color32::WHITE);
    ui.painter().text(button.center() + vec2(12.0, 0.0), Align2::CENTER_CENTER, label, theme::bold(14.0), Color32::WHITE);
    response.clicked()
}

/// A small red pill with white bold text; returns its rectangle.
fn pill(ui: &Ui, left_top: Pos2, text: &str, fill: Color32) -> Rect {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::bold(11.0), Color32::WHITE);
    let rect = Rect::from_min_size(left_top, vec2(galley.size().x + 12.0, 20.0));
    ui.painter().rect_filled(rect, 4.0, fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
    rect
}

/// The stream going out, as the person sees it: the picture fitted in `tile`.
fn stream_tile(ui: &mut Ui, tile: Rect, texture: &egui::TextureHandle) {
    ui.painter().rect_filled(tile, 8.0, Color32::from_gray(12));
    let size = texture.resolution_vec2();
    let scale = (tile.width() / size.x).min(tile.height() / size.y);
    let picture = Rect::from_center_size(tile.center(), size * scale);
    egui::Image::new(egui::load::SizedTexture::from_handle(texture)).corner_radius(8.0).paint_at(ui, picture);
    let small = tile.height() < 120.0;
    pill(ui, tile.min + vec2(6.0, 6.0), "LIVE", theme::RED);
    if !small {
        let label = ui.painter().layout_no_wrap("Your stream".to_owned(), FontId::proportional(13.0), Color32::WHITE);
        let back = Rect::from_min_size(pos2(tile.left() + 8.0, tile.bottom() - 32.0), label.size() + vec2(16.0, 8.0));
        ui.painter().rect_filled(back, 4.0, Color32::from_black_alpha(160));
        ui.painter().galley(back.min + vec2(8.0, 4.0), label, Color32::WHITE);
    }
    if small {
        ui.interact(tile, egui::Id::unique("stream-tile"), Sense::hover()).on_hover_text("Your stream, as it goes out");
    }
}

/// Lays out `count` tiles of 16:9, as big as they fit in `area`, with the last row centered.
fn tile_grid(area: Rect, count: usize, gap: f32) -> Vec<Rect> {
    let count = count.max(1);
    let mut best = (0.0, 1, vec2(0.0, 0.0));
    for columns in 1..=count {
        let rows = count.div_ceil(columns);
        let mut width = (area.width() - gap * (columns - 1) as f32) / columns as f32;
        let mut height = width * 9.0 / 16.0;
        let room = (area.height() - gap * (rows - 1) as f32) / rows as f32;
        if height > room {
            height = room;
            width = height * 16.0 / 9.0;
        }
        if width * height > best.0 {
            best = (width * height, columns, vec2(width, height));
        }
    }
    let (_, columns, size) = best;
    let rows = count.div_ceil(columns);
    let top = area.center().y - (rows as f32 * size.y + (rows - 1) as f32 * gap) / 2.0;
    (0..count)
        .map(|i| {
            let (row, column) = (i / columns, i % columns);
            let in_row = if row == rows - 1 { count - row * columns } else { columns };
            let left = area.center().x - (in_row as f32 * size.x + (in_row - 1) as f32 * gap) / 2.0;
            Rect::from_min_size(pos2(left + column as f32 * (size.x + gap), top + row as f32 * (size.y + gap)), size)
        })
        .collect()
}

/// Someone's tile in a voice channel's view.
struct Person {
    user: User,
    name: String,
    speaking: bool,
    muted: bool,
    deafened: bool,
    live: bool,
}

fn person_tile(ui: &mut Ui, tile: Rect, person: &Person, guild: Option<Id>, me: Option<Id>) {
    let response = ui.interact(tile, egui::Id::unique(("stage-tile", person.user.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().rect_filled(tile, 8.0, if response.hovered() { theme::SELECTED } else { theme::SIDEBAR });
    let size = (tile.height() * 0.4).clamp(32.0, 112.0);
    let face = Rect::from_center_size(tile.center(), vec2(size, size));
    avatar(ui, face, Some(&person.user), &person.name);
    if person.speaking {
        ui.painter().rect_stroke(tile, 8.0, Stroke::new(3.0, theme::GREEN), StrokeKind::Inside);
        ui.painter().circle_stroke(face.center(), size / 2.0 + 3.0, Stroke::new(3.0, theme::GREEN));
    }
    if person.live {
        pill(ui, tile.min + vec2(8.0, 8.0), "LIVE", theme::RED);
    }
    // The name at the bottom left, with mute and deafen marks after it.
    let marks = usize::from(person.muted) + usize::from(person.deafened);
    let room = tile.width() - 16.0 - 16.0 - marks as f32 * 20.0;
    let name = ui.painter().layout(person.name.clone(), FontId::proportional(13.0), Color32::WHITE, room.max(20.0));
    let height = 24.0;
    let back = Rect::from_min_size(
        pos2(tile.left() + 8.0, tile.bottom() - 8.0 - height),
        vec2(name.size().x.min(room) + 16.0 + marks as f32 * 20.0, height),
    );
    ui.painter().rect_filled(back, 4.0, Color32::from_black_alpha(160));
    paint_text(ui, pos2(back.left() + 8.0, back.center().y), &person.name, FontId::proportional(13.0), Color32::WHITE, room);
    let mut x = back.left() + 8.0 + name.size().x.min(room) + 10.0;
    if person.muted {
        paint_glyph(ui, pos2(x, back.center().y), glyph::MIC_OFF, 13.0, theme::RED);
        x += 20.0;
    }
    if person.deafened {
        paint_glyph(ui, pos2(x, back.center().y), glyph::HEADPHONES, 13.0, theme::RED);
    }
    profile::interact(&response, &person.user, guild, me);
}

/// A voice channel's own view: a tile for everyone in it (and the stream going out, first), and
/// the call's buttons, or a button to join.
pub fn stage(app: &mut App, ui: &mut Ui, guild: Option<Id>, channel: Id) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
    let in_call = app.call.as_ref().is_some_and(|c| c.channel == channel);
    let speaking = app.call.as_ref().filter(|c| c.channel == channel).map(|c| c.speaking.clone()).unwrap_or_default();
    let me = app.store.me_id();
    let preview = if in_call { app.stream_preview(ui.ctx()) } else { None };
    let mut people: Vec<Person> = app
        .store
        .voice_in(channel)
        .into_iter()
        .map(|state| {
            let name = app.store.person_name(state);
            Person {
                user: voice_user(app, state.user_id, &name),
                speaking: speaking.contains(&state.user_id),
                muted: state.self_mute || state.mute,
                deafened: state.self_deaf || state.deaf,
                live: state.self_stream,
                name,
            }
        })
        .collect();
    // Connected before Discord's own voice state about it arrived.
    if in_call
        && let Some(own) = app.store.me.clone()
        && !people.iter().any(|p| p.user.id == own.id)
    {
        let name = own.display_name().to_owned();
        people.insert(0, Person { speaking: speaking.contains(&own.id), muted: app.muted, deafened: app.deafened, live: false, user: own, name });
    }

    let area = Rect::from_min_max(rect.min + vec2(16.0, 16.0), pos2(rect.right() - 16.0, rect.bottom() - 84.0));
    let count = people.len() + usize::from(preview.is_some());
    if count == 0 {
        ui.painter().text(area.center(), Align2::CENTER_CENTER, "No one is here yet", FontId::proportional(16.0), theme::MUTED);
    } else {
        let mut places = tile_grid(area, count, 8.0).into_iter();
        if let Some(texture) = &preview
            && let Some(tile) = places.next()
        {
            stream_tile(ui, tile, texture);
        }
        for (person, tile) in people.iter().zip(places) {
            person_tile(ui, tile, person, guild, me);
        }
    }

    let center = pos2(rect.center().x, rect.bottom() - 42.0);
    if in_call {
        call_controls(app, ui, center);
    } else if join_button(ui, center, "Join Voice") {
        app.join_voice(guild, channel);
    }
}

/// A card over everything while a direct-message call rings this account.
pub fn incoming_call(app: &mut App, ctx: &egui::Context) {
    let Some(channel) = app.store.incoming_call().filter(|c| !app.declined.contains(c)) else { return };
    let Some(dm) = app.store.dm(channel) else { return };
    let name = app.store.dm_name(dm);
    let icon = app.store.dm_icon(dm);
    let screen = ctx.content_rect();
    let size = vec2(240.0, 236.0);
    let mut answer = None;
    egui::Area::new(egui::Id::unique("incoming-call"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(screen.center().x - size.x / 2.0, screen.top() + 64.0))
        .show(ctx, |ui| {
            let (card, _) = ui.allocate_exact_size(size, Sense::click());
            ui.painter().add(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(120) }.as_shape(card, 12.0));
            ui.painter().rect_filled(card, 12.0, theme::RAIL);
            let face = Rect::from_center_size(pos2(card.center().x, card.top() + 64.0), vec2(80.0, 80.0));
            match icon {
                Some(url) => egui::Image::from_uri(url).corner_radius(40.0).show_loading_spinner(false).paint_at(ui, face),
                None => avatar(ui, face, None, &name),
            }
            // A soft ring pulsing while it rings.
            let t = ui.input(|i| i.time) as f32;
            let pulse = (t * 2.5).sin() * 0.5 + 0.5;
            ui.painter().circle_stroke(face.center(), 43.0 + pulse * 4.0, Stroke::new(2.0, theme::GREEN.gamma_multiply(1.0 - pulse * 0.6)));
            // 20 frames a second is enough for a slow pulse.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            ui.painter().text(pos2(card.center().x, card.top() + 124.0), Align2::CENTER_CENTER, &name, theme::bold(17.0), theme::BRIGHT);
            ui.painter().text(pos2(card.center().x, card.top() + 146.0), Align2::CENTER_CENTER, "Incoming call…", FontId::proportional(13.0), theme::MUTED);
            let y = card.bottom() - 40.0;
            if round_button(ui, pos2(card.center().x - 40.0, y), 24.0, "decline", "Decline", glyph::HANG_UP, theme::RED, Color32::WHITE).clicked() {
                answer = Some(false);
            }
            if round_button(ui, pos2(card.center().x + 40.0, y), 24.0, "accept", "Accept", glyph::PHONE, theme::GREEN, Color32::WHITE).clicked() {
                answer = Some(true);
            }
        });
    match answer {
        Some(true) => {
            app.join_voice(None, channel);
            app.open_dm(channel);
        }
        Some(false) => {
            app.declined.insert(channel);
            app.send(Command::DeclineCall(channel));
        }
        None => {}
    }
}
