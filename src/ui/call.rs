//! Voice and calls: who is in each voice channel, the connected-call panel, mute and deafen,
//! a voice channel's own view (everyone as a tile, and the stream going out), the call area of
//! direct messages, the incoming-call card, and ringing (the ringtone, the taskbar flash and the
//! incoming call in a corner of the screen while Chigocord is not in front).

use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::app::{App, StreamSource};
use crate::discord::model::{Id, User};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::ui::{paint_text, profile, soundboard};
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

pub(crate) fn avatar(ui: &Ui, rect: Rect, user: Option<&User>, name: &str) {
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
pub fn round_button(ui: &mut Ui, center: Pos2, radius: f32, id: &str, tip: &str, icon: &str, fill: Color32, color: Color32) -> egui::Response {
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
    let (icon, color, tip) = if mic_off { (glyph::MIC_OFF, theme::RED, t!("Unmute")) } else { (glyph::MIC, theme::MUTED, t!("Mute")) };
    if icon_button(ui, mic, "mic", tip, icon, color).clicked() {
        app.toggle_mute();
    }
    let (color, tip) = if app.deafened { (theme::RED, t!("Undeafen")) } else { (theme::MUTED, t!("Deafen")) };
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
pub(crate) fn voice_user(app: &App, id: Id, name: &str) -> User {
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
            let galley = ui.painter().layout_no_wrap(t!("LIVE").to_owned(), theme::bold(10.0), Color32::WHITE);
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
        CallState::Connecting => (theme::YELLOW, t!("Connecting…")),
        CallState::Connected => (theme::GREEN, t!("Voice Connected")),
        CallState::Failed(_) => (theme::RED, t!("Voice Failed")),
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
        None => app.store.dm(call.channel).map(|c| app.store.dm_name(c)).unwrap_or_else(|| t!("Voice Call").to_owned()),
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
    if icon_button(ui, hang_up, "hang-up", t!("Disconnect"), glyph::HANG_UP, theme::MUTED).clicked() {
        app.send(Command::LeaveVoice);
    }
}

/// Opens the screen picker, or stops the stream going on.
fn share_button(app: &mut App, ui: &mut Ui, rect: Rect) {
    let live = app.streaming.is_some();
    let (color, tip) = if live { (theme::GREEN, t!("Stop Streaming")) } else { (theme::MUTED, t!("Share Your Screen")) };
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
    let tip = if app.store.calls.contains_key(&channel) { t!("Join Call") } else { t!("Start Voice Call") };
    if in_call {
        paint_glyph(ui, center, glyph::PHONE, 18.0, theme::GREEN);
    } else if icon_button(ui, rect, "start-call", tip, glyph::PHONE, theme::MUTED).clicked() {
        app.start_call(channel);
    }
}

/// Someone shown in a direct-message call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    In,
    Ringing,
    /// A group member not in the call and not being rung.
    Away,
}

/// The people in a direct message's call (and those being rung), with its controls.
pub fn call_area(app: &mut App, ui: &mut Ui, channel: Id) {
    let rect = ui.max_rect();
    let cameras = cameras_in(app, channel);
    let in_call = app.call.as_ref().is_some_and(|c| c.channel == channel);
    let speaking = app.call.as_ref().filter(|c| c.channel == channel).map(|c| c.speaking.clone()).unwrap_or_default();

    let mut people: Vec<(Id, String, Presence)> =
        app.store.voice_in(channel).iter().map(|s| (s.user_id, app.store.person_name(s), Presence::In)).collect();
    if in_call
        && let Some(me) = app.store.me.as_ref()
        && !people.iter().any(|p| p.0 == me.id)
    {
        people.insert(0, (me.id, me.display_name().to_owned(), Presence::In));
    }
    if let Some(call) = app.store.calls.get(&channel) {
        for id in &call.ringing {
            if !people.iter().any(|p| p.0 == *id) {
                let name = app.store.person(*id).map(|u| u.display_name().to_owned()).unwrap_or_default();
                people.push((*id, name, Presence::Ringing));
            }
        }
    }
    // In a group call, the others can be rung (again) from here.
    if in_call
        && let Some(dm) = app.store.dm(channel).filter(|c| c.kind == crate::discord::model::channel_kind::GROUP_DM)
    {
        for user in &dm.recipients {
            if !people.iter().any(|p| p.0 == user.id) {
                people.push((user.id, user.display_name().to_owned(), Presence::Away));
            }
        }
    }

    let gap = 20.0;
    // The stream going out and the one watched show next to the people, as Discord shows them;
    // faces shrink to fit a big group.
    let preview = if in_call { app.stream_preview(ui.ctx()) } else { None };
    let watched = app.watching.as_ref().map(|w| w.user).filter(|user| in_call && people.iter().any(|p| p.0 == *user));
    let streams = usize::from(preview.is_some()) + usize::from(watched.is_some());
    // With a camera on, everyone takes a tile of a video's shape, as tall as there is room for.
    let tiled = !cameras.is_empty();
    let shape = 16.0 / 9.0;
    let slots = people.len() as f32 * if tiled { shape } else { 1.0 } + streams as f32 * shape;
    let tallest = if tiled { rect.height() - 24.0 - 72.0 } else { 72.0 };
    let gaps = if tiled { (people.len() + streams).saturating_sub(1) as f32 } else { (slots - 1.0).max(0.0) };
    let size = ((rect.width() - 48.0 - gaps * gap) / slots.max(1.0)).clamp(40.0, tallest.max(40.0));
    let preview_width = size * shape;
    let slot = if tiled { preview_width } else { size };
    let total = people.len() as f32 * slot + streams as f32 * (preview_width + gap) + people.len().saturating_sub(1) as f32 * gap;
    // Who is streaming in the call, from their voice states.
    let live: Vec<Id> = app.store.voice_in(channel).into_iter().filter(|s| s.self_stream).map(|s| s.user_id).collect();
    let mut watch = None;
    let mut x = rect.center().x - total / 2.0;
    let y = rect.top() + 24.0 + tallest.max(40.0) / 2.0;
    let me = app.store.me_id();
    let mut ring = None;
    for (id, name, presence) in &people {
        let tile = Rect::from_center_size(pos2(x + slot / 2.0, y), vec2(slot, size));
        let side = if tiled { (size * 0.4).max(32.0) } else { size };
        let face = Rect::from_center_size(tile.center(), vec2(side, side));
        if tiled {
            ui.painter().rect_filled(tile, 8.0, theme::SIDEBAR);
        }
        if !(cameras.contains(id) && camera_tile(app, ui, tile, *id)) {
            avatar(ui, face, app.store.person(*id), name);
            if *presence != Presence::In {
                ui.painter().circle_filled(face.center(), side / 2.0, Color32::from_black_alpha(150));
            }
        }
        if tiled {
            name_tag(ui, tile, name);
        }
        if speaking.contains(id) {
            match tiled {
                true => ui.painter().rect_stroke(tile, 8.0, Stroke::new(3.0, theme::GREEN), StrokeKind::Inside),
                false => ui.painter().circle_stroke(face.center(), size / 2.0 + 3.0, Stroke::new(3.0, theme::GREEN)),
            };
        }
        soundboard::paint_reactions(app, ui, *id, tile);
        let response = ui.interact(tile, egui::Id::unique(("call-face", *id)), Sense::click());
        // Streaming: a LIVE mark under the face that opens their stream.
        if live.contains(id) && Some(*id) != me && watched != Some(*id) {
            let galley = ui.painter().layout_no_wrap(t!("LIVE").to_owned(), theme::bold(9.0), Color32::WHITE);
            let mark = Rect::from_center_size(pos2(face.center().x, face.bottom()), galley.size() + vec2(8.0, 3.0));
            ui.painter().rect_filled(mark.expand(2.0), 4.0, theme::RAIL);
            ui.painter().rect_filled(mark, 3.0, theme::RED);
            ui.painter().galley(mark.center() - galley.size() / 2.0, galley, Color32::WHITE);
            let mark = ui.interact(mark.expand(2.0), egui::Id::unique(("call-watch", *id)), Sense::click());
            if mark.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(t!("Watch {name}'s stream", name = name)).clicked() {
                watch = Some(*id);
            }
        }
        match presence {
            Presence::In => {
                let response = response.on_hover_text(name.as_str());
                profile::interact(&response, &voice_user(app, *id, name), None, me);
            }
            Presence::Ringing => {
                let response = response.on_hover_text(t!("{name} · Ringing…", name = name));
                profile::interact(&response, &voice_user(app, *id, name), None, me);
            }
            Presence::Away => {
                // A phone badge: clicking rings them.
                let badge = face.right_bottom() - vec2(side * 0.16, side * 0.16);
                ui.painter().circle_filled(badge, side * 0.17, theme::RAIL);
                ui.painter().circle_filled(badge, side * 0.14, theme::GREEN);
                paint_glyph(ui, badge, glyph::PHONE, side * 0.16, Color32::WHITE);
                let response = response.on_hover_text(t!("Ring {name}", name = name)).on_hover_cursor(CursorIcon::PointingHand);
                if response.clicked() {
                    ring = Some(*id);
                }
            }
        }
        x += slot + gap;
    }
    if let Some(user) = ring {
        app.send(Command::Ring { channel, users: vec![user] });
    }
    if let Some(texture) = &preview {
        let tile = Rect::from_min_size(pos2(x, y - size / 2.0), vec2(preview_width, size));
        stream_tile(app, ui, tile, StreamSource::Own, Some(texture), t!("Your stream"));
        x += preview_width + gap;
    }
    // A stream watched in this call: small here, as big as wanted in its own window.
    if let Some(user) = watched {
        let name = people.iter().find(|p| p.0 == user).map_or(String::new(), |p| p.1.clone());
        let tile = Rect::from_min_size(pos2(x, y - size / 2.0), vec2(preview_width, size));
        let texture = app.watched_frame(ui.ctx());
        stream_tile(app, ui, tile, StreamSource::Watched, texture.as_ref(), &t!("{name}'s stream", name = name));
    }
    if let Some(user) = watch {
        app.watch(user);
        app.stream_window = Some((StreamSource::Watched, false));
    }

    let y = rect.bottom() - 34.0;
    let cx = rect.center().x;
    if in_call {
        call_controls(app, ui, pos2(cx, y));
    } else if join_button(ui, pos2(cx, y), t!("Join Call")) {
        app.join_voice(None, channel);
    }
}

/// Mute, deafen, share the screen, react, the soundboard and hang up, as round buttons
/// centered on `center`.
fn call_controls(app: &mut App, ui: &mut Ui, center: Pos2) {
    let (cx, y) = (center.x, center.y);
    let mic_off = app.muted || app.deafened;
    let (icon, color, tip) = if mic_off { (glyph::MIC_OFF, theme::RED, t!("Unmute")) } else { (glyph::MIC, theme::BRIGHT, t!("Mute")) };
    if round_button(ui, pos2(cx - 150.0, y), 22.0, "call-mic", tip, icon, theme::SELECTED, color).clicked() {
        app.toggle_mute();
    }
    let (color, tip) = if app.deafened { (theme::RED, t!("Undeafen")) } else { (theme::BRIGHT, t!("Deafen")) };
    let response = round_button(ui, pos2(cx - 90.0, y), 22.0, "call-deafen", tip, glyph::HEADPHONES, theme::SELECTED, color);
    if app.deafened {
        strike(ui, pos2(cx - 90.0, y), 17.6, theme::SELECTED);
    }
    if response.clicked() {
        app.toggle_deaf();
    }
    let live = app.streaming.is_some();
    let (fill, color, tip) = if live { (theme::GREEN, Color32::WHITE, t!("Stop Streaming")) } else { (theme::SELECTED, theme::BRIGHT, t!("Share Your Screen")) };
    if round_button(ui, pos2(cx - 30.0, y), 22.0, "call-share", tip, glyph::SCREEN, fill, color).clicked() {
        if live {
            app.stop_stream();
        } else {
            app.open_share_picker();
        }
    }
    soundboard::reaction_button(app, ui, pos2(cx + 30.0, y));
    soundboard::button(app, ui, pos2(cx + 90.0, y));
    if round_button(ui, pos2(cx + 150.0, y), 22.0, "call-hang-up", t!("Disconnect"), glyph::HANG_UP, theme::RED, Color32::WHITE).clicked() {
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

/// A stream in `tile`: the account's own as it goes out, or the one it watches. The picture is
/// fitted in and made as big as it is drawn; on hover, buttons pop it out or make it full
/// screen (and stop watching).
fn stream_tile(app: &mut App, ui: &mut Ui, tile: Rect, source: StreamSource, texture: Option<&egui::TextureHandle>, label: &str) {
    ui.painter().rect_filled(tile, 8.0, Color32::from_gray(12));
    match texture {
        Some(texture) => {
            let size = texture.resolution_vec2();
            let scale = (tile.width() / size.x).min(tile.height() / size.y);
            let picture = Rect::from_center_size(tile.center(), size * scale);
            app.want_pictures(ui.ctx(), source, picture.width());
            if source == StreamSource::Watched {
                app.mini.drawn(ui, picture);
            }
            egui::Image::new(egui::load::SizedTexture::from_handle(texture)).corner_radius(8.0).paint_at(ui, picture);
        }
        None => {
            app.want_pictures(ui.ctx(), source, tile.width());
            let connected = source == StreamSource::Own || app.watching.as_ref().is_some_and(|w| w.connected);
            let text = if connected { t!("Waiting for the picture…") } else { t!("Connecting…") };
            if tile.height() >= 80.0 {
                ui.put(Rect::from_center_size(tile.center() - vec2(0.0, 14.0), vec2(20.0, 20.0)), egui::Spinner::new().color(theme::MUTED));
                ui.painter().text(tile.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, text, FontId::proportional(13.0), theme::MUTED);
            }
        }
    }
    let small = tile.height() < 120.0;
    pill(ui, tile.min + vec2(6.0, 6.0), t!("LIVE"), theme::RED);
    if !small {
        let label = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(13.0), Color32::WHITE);
        let back = Rect::from_min_size(pos2(tile.left() + 8.0, tile.bottom() - 32.0), label.size() + vec2(16.0, 8.0));
        ui.painter().rect_filled(back, 4.0, Color32::from_black_alpha(160));
        ui.painter().galley(back.min + vec2(8.0, 4.0), label, Color32::WHITE);
    }
    // Bigger: in a window of its own, or over the whole screen.
    let hovered = ui.rect_contains_pointer(tile);
    if hovered && tile.height() >= 60.0 {
        let mut buttons = Vec::new();
        if source == StreamSource::Watched {
            buttons.push(("stop-watching", t!("Stop Watching"), glyph::CLOSE, None));
        }
        if app.stream_window.is_none() {
            buttons.push(("stream-full", t!("Full Screen"), glyph::FULL_SCREEN, Some(true)));
            buttons.push(("stream-pop", t!("Pop Out"), glyph::POP_OUT, Some(false)));
        }
        let side = if small { 24.0 } else { 32.0 };
        let mut x = tile.right() - 6.0 - side / 2.0;
        for (id, tip, icon, full) in buttons {
            let rect = Rect::from_center_size(pos2(x, tile.top() + 6.0 + side / 2.0), vec2(side, side));
            ui.painter().rect_filled(rect, theme::radius::MEDIUM, Color32::from_black_alpha(170));
            let id = format!("{id}-{}", if source == StreamSource::Own { "own" } else { "watched" });
            if icon_button(ui, rect, &id, tip, icon, Color32::WHITE).clicked() {
                match full {
                    Some(full) => app.stream_window = Some((source, full)),
                    None => app.stop_watching(),
                }
            }
            x -= side + 8.0;
        }
    }
    if small && source == StreamSource::Own {
        ui.interact(tile, egui::Id::unique("stream-tile"), Sense::hover()).on_hover_text(t!("Your stream, as it goes out"));
    }
}

/// A stream in a window of its own (or full screen), the account's own or the one it watches:
/// as big as the window, at 30 frames a second. A double click or F11 switches full screen;
/// Escape leaves it, then closes.
pub fn stream_window(app: &mut App, ctx: &egui::Context) {
    let Some((source, full)) = app.stream_window else { return };
    let (texture, title) = match source {
        StreamSource::Own if app.streaming.is_some() => (app.stream_preview(ctx), t!("Chigocord - Your stream").to_owned()),
        StreamSource::Watched if app.watching.is_some() => {
            let user = app.watching.as_ref().map(|w| w.user);
            let name = user.and_then(|id| app.store.person(id)).map_or(t!("Someone").to_owned(), |u| u.display_name().to_owned());
            (app.watched_frame(ctx), t!("Chigocord - {name}'s stream", name = name))
        }
        // The stream is over.
        _ => {
            app.stream_window = None;
            return;
        }
    };
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([1280.0, 720.0])
        .with_min_inner_size([320.0, 180.0])
        .with_fullscreen(full)
        // The demo's window never takes the focus (screenshots run in the background).
        .with_active(!app.demo);
    let mut close = false;
    let mut want = 0.0;
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("stream-window"), builder, |ui, _| {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
        want = rect.width();
        match &texture {
            Some(texture) => {
                let size = texture.resolution_vec2();
                let scale = (rect.width() / size.x).min(rect.height() / size.y);
                let picture = Rect::from_center_size(rect.center(), size * scale);
                want = picture.width();
                egui::Image::new(egui::load::SizedTexture::from_handle(texture)).paint_at(ui, picture);
            }
            None => {
                ui.put(Rect::from_center_size(rect.center() - vec2(0.0, 16.0), vec2(24.0, 24.0)), egui::Spinner::new().color(theme::MUTED));
                ui.painter().text(rect.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, t!("Waiting for the picture…"), FontId::proportional(14.0), theme::MUTED);
            }
        }
        let response = ui.interact(rect, egui::Id::unique("stream-window-area"), Sense::click());
        let fullscreen = ui.input(|i| i.viewport().fullscreen).unwrap_or(false);
        if response.double_clicked() || ui.input(|i| i.key_pressed(egui::Key::F11)) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if fullscreen && !full {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            } else {
                close = true;
            }
        }
        if ui.input(|i| i.viewport().close_requested()) {
            close = true;
        }
        if response.hovered() && !fullscreen {
            response.on_hover_text(t!("Double-click for full screen"));
        }
    });
    app.want_pictures(ctx, source, want);
    if close {
        app.stream_window = None;
    }
}

/// Whose cameras are on in `channel`, when the account is in that call.
fn cameras_in(app: &App, channel: Id) -> Vec<Id> {
    if app.call.as_ref().is_some_and(|call| call.channel == channel) { app.cameras_on() } else { Vec::new() }
}

/// How tall the call area over a direct message is: more with cameras on, to see them.
pub fn area_height(app: &App, channel: Id) -> f32 {
    if cameras_in(app, channel).is_empty() { 190.0 } else { 340.0 }
}

/// `user`'s camera over the whole tile; `false` while no picture has come.
fn camera_tile(app: &mut App, ui: &Ui, tile: Rect, user: Id) -> bool {
    let Some(texture) = app.camera_frame(ui.ctx(), user, tile.width()) else { return false };
    app.mini.drawn(ui, tile);
    camera_picture(ui, tile, &texture, 8.0);
    true
}

/// A camera's picture filling `tile`, what does not fit left out; one taller than wide (a phone's)
/// shows whole instead.
pub fn camera_picture(ui: &Ui, tile: Rect, texture: &egui::TextureHandle, radius: f32) {
    let size = texture.resolution_vec2();
    let image = egui::Image::new(egui::load::SizedTexture::from_handle(texture));
    if size.y > size.x {
        let scale = (tile.width() / size.x).min(tile.height() / size.y);
        image.paint_at(ui, Rect::from_center_size(tile.center(), size * scale));
        return;
    }
    image.uv(filling(size, tile.size())).corner_radius(radius).paint_at(ui, tile);
}

/// The middle part of a picture of `size` with the shape of `into`, in texture coordinates.
fn filling(size: egui::Vec2, into: egui::Vec2) -> Rect {
    let scale = (into.x / size.x).max(into.y / size.y);
    Rect::from_center_size(pos2(0.5, 0.5), into / (size * scale))
}

/// Whose tile it is, at its bottom left; nothing on tiles too small for it.
pub fn name_tag(ui: &Ui, tile: Rect, name: &str) {
    if tile.height() < 60.0 {
        return;
    }
    let room = tile.width() - 28.0;
    let galley = ui.painter().layout_no_wrap(name.to_owned(), FontId::proportional(12.0), Color32::WHITE);
    let back = Rect::from_min_size(pos2(tile.left() + 6.0, tile.bottom() - 26.0), vec2(galley.size().x.min(room) + 12.0, 20.0));
    ui.painter().rect_filled(back, 4.0, Color32::from_black_alpha(160));
    paint_text(ui, pos2(back.left() + 6.0, back.center().y), name, FontId::proportional(12.0), Color32::WHITE, room);
}

/// Lays out `count` tiles of 16:9, as big as they fit in `area`, with the last row centered.
pub fn tile_grid(area: Rect, count: usize, gap: f32) -> Vec<Rect> {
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
    camera: bool,
}

/// Someone's tile in a voice channel. Returns true when their stream's Watch button was clicked.
fn person_tile(app: &mut App, ui: &mut Ui, tile: Rect, person: &Person, guild: Option<Id>, me: Option<Id>) -> bool {
    let response = ui.interact(tile, egui::Id::unique(("stage-tile", person.user.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().rect_filled(tile, 8.0, if response.hovered() { theme::SELECTED } else { theme::SIDEBAR });
    let size = (tile.height() * 0.4).clamp(32.0, 112.0);
    let face = Rect::from_center_size(tile.center(), vec2(size, size));
    let shown = person.camera && camera_tile(app, ui, tile, person.user.id);
    if !shown {
        avatar(ui, face, Some(&person.user), &person.name);
    }
    if person.speaking {
        ui.painter().rect_stroke(tile, 8.0, Stroke::new(3.0, theme::GREEN), StrokeKind::Inside);
        if !shown {
            ui.painter().circle_stroke(face.center(), size / 2.0 + 3.0, Stroke::new(3.0, theme::GREEN));
        }
    }
    let mut watch = false;
    if person.live {
        let live = pill(ui, tile.min + vec2(8.0, 8.0), t!("LIVE"), theme::RED);
        let watched = app.watching.as_ref().is_some_and(|w| w.user == person.user.id);
        if Some(person.user.id) != me && !watched {
            // A button under the face; on small tiles the LIVE mark is the button.
            let button = if tile.height() >= 120.0 {
                let galley = ui.painter().layout_no_wrap(t!("Watch Stream").to_owned(), theme::bold(13.0), Color32::WHITE);
                let rect = Rect::from_center_size(pos2(tile.center().x, face.bottom() + 22.0), galley.size() + vec2(24.0, 12.0));
                let response = ui.interact(rect, egui::Id::unique(("watch-stream", person.user.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                let fill = if response.hovered() { theme::ACCENT.gamma_multiply(0.85) } else { theme::ACCENT };
                ui.painter().rect_filled(rect, theme::radius::MEDIUM, fill);
                ui.painter().galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
                response
            } else {
                ui.interact(live, egui::Id::unique(("watch-stream", person.user.id)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(t!("Watch Stream"))
            };
            watch = button.clicked();
        }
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
    soundboard::paint_reactions(app, ui, person.user.id, tile);
    profile::interact(&response, &person.user, guild, me);
    watch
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
    let cameras = cameras_in(app, channel);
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
                camera: cameras.contains(&state.user_id),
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
        people.insert(0, Person { speaking: speaking.contains(&own.id), muted: app.muted, deafened: app.deafened, live: false, camera: false, user: own, name });
    }

    let mut area = Rect::from_min_max(rect.min + vec2(16.0, 16.0), pos2(rect.right() - 16.0, rect.bottom() - 84.0));
    // A stream being watched here takes the stage; everyone else goes to a strip under it.
    let watched = app.watching.as_ref().map(|w| w.user).filter(|user| in_call && people.iter().any(|p| p.user.id == *user));
    if let Some(user) = watched {
        let strip = (area.height() * 0.2).clamp(72.0, 150.0);
        let main = Rect::from_min_max(area.min, pos2(area.right(), area.bottom() - strip - 8.0));
        let name = people.iter().find(|p| p.user.id == user).map_or(String::new(), |p| p.name.clone());
        let texture = app.watched_frame(ui.ctx());
        stream_tile(app, ui, main, StreamSource::Watched, texture.as_ref(), &t!("{name}'s stream", name = name));
        area = Rect::from_min_max(pos2(area.left(), area.bottom() - strip), area.max);
    }
    let count = people.len() + usize::from(preview.is_some());
    let mut watch = None;
    if count == 0 {
        ui.painter().text(area.center(), Align2::CENTER_CENTER, t!("No one is here yet"), FontId::proportional(16.0), theme::MUTED);
    } else {
        let mut places = tile_grid(area, count, 8.0).into_iter();
        if let Some(texture) = &preview
            && let Some(tile) = places.next()
        {
            stream_tile(app, ui, tile, StreamSource::Own, Some(texture), t!("Your stream"));
        }
        for (person, tile) in people.iter().zip(places) {
            if person_tile(app, ui, tile, person, guild, me) {
                watch = Some(person.user.id);
            }
        }
    }
    if let Some(user) = watch {
        app.watch(user);
    }

    let center = pos2(rect.center().x, rect.bottom() - 42.0);
    if in_call {
        call_controls(app, ui, center);
    } else if join_button(ui, center, t!("Join Voice")) {
        app.join_voice(guild, channel);
    }
}

// ---- Ringing ---------------------------------------------------------------------------------------

/// The title of the incoming-call window, which is how it is found to be moved to its corner.
const CALL_WINDOW_TITLE: &str = "Chigocord - Incoming call";
const CALL_WINDOW_SIZE: egui::Vec2 = vec2(336.0, 92.0);

/// This account is in a direct-message call alone while the others are still being rung.
fn calling_out(app: &App) -> bool {
    let Some(call) = app.call.as_ref().filter(|c| c.guild.is_none()) else { return false };
    let Some(ringing) = app.store.calls.get(&call.channel) else { return false };
    let me = app.store.me_id();
    !ringing.ringing.is_empty() && app.store.voice_in(call.channel).iter().all(|s| Some(s.user_id) == me)
}

/// Runs every tick, also while the window is hidden: the ringtone or ring back, the taskbar
/// button flashing, and the incoming call in a corner of the screen while the window is not in
/// front.
pub fn ring(app: &mut App, ctx: &egui::Context) {
    use crate::ringer::{Ringer, Tone};
    let incoming = app.store.incoming_call().filter(|c| !app.declined.contains(c));
    let tone = if incoming.is_some() {
        Some(Tone::Incoming)
    } else if calling_out(app) {
        Some(Tone::Outgoing)
    } else {
        None
    };
    // The demo never makes a sound.
    let tone = tone.filter(|_| app.settings.call_sound && !app.demo);
    if app.ringer.as_ref().map(|r| r.tone) != tone {
        app.ringer = tone.map(|tone| Ringer::start(tone, app.settings.output_device.clone(), app.settings.call_volume));
    }
    if app.ring_test.as_ref().is_some_and(|(_, until)| std::time::Instant::now() >= *until) {
        app.ring_test = None;
    }

    let focused = ctx.input(|i| i.focused);
    let flash = incoming.is_some() && !focused;
    if flash != app.flashing
        && let Some(hwnd) = app.hwnd
    {
        app.flashing = flash;
        crate::attention::flash(hwnd, flash);
    }

    app.call_window = incoming.filter(|_| app.settings.call_window && !focused && (!app.demo || app.demo_call_window));
    if app.call_window.is_some() && crate::attention::screen_busy() {
        // Checked again in a moment; the ringtone and the flash go on meanwhile.
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        app.call_window = None;
    }
    if app.call_window.is_none() {
        app.call_window_placed = false;
    } else if ctx.input(|i| i.viewport().visible()) == Some(false) {
        // A hidden or minimized window runs no ui; the call window is drawn from it.
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
    }
}

/// The incoming call in its own small window over everything, in the bottom-right corner of
/// the main screen, without taking the focus (`ring` decides when).
pub fn call_window(app: &mut App, ctx: &egui::Context) {
    let Some(channel) = app.call_window else { return };
    let Some(dm) = app.store.dm(channel) else { return };
    let name = app.store.dm_name(dm);
    let icon = app.store.dm_icon(dm);
    let group = dm.recipients.len() > 1;
    let monitor = ctx.input(|i| i.viewport().monitor_size).unwrap_or(vec2(1920.0, 1080.0));
    let builder = egui::ViewportBuilder::default()
        .with_title(CALL_WINDOW_TITLE)
        .with_inner_size(CALL_WINDOW_SIZE)
        .with_position((monitor - CALL_WINDOW_SIZE - vec2(16.0, 64.0)).to_pos2())
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_active(false)
        .with_always_on_top();
    let mut answer = None;
    if app.call_window_inline {
        // A demo screenshot captures the main window only: the card is drawn there instead.
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("call-window-screenshot"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.max - CALL_WINDOW_SIZE - vec2(16.0, 16.0))
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(CALL_WINDOW_SIZE, Sense::hover());
                answer = call_card(ui, rect, &name, icon.as_deref(), group);
            });
        return;
    }
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("incoming-call-window"), builder, |ui, _| {
        answer = call_card(ui, ui.max_rect(), &name, icon.as_deref(), group);
    });
    if !app.call_window_placed {
        app.call_window_placed = crate::attention::place_in_corner(CALL_WINDOW_TITLE, 16);
    }
    match answer {
        Some(true) => {
            app.join_voice(None, channel);
            app.open_dm(channel);
            // The call is answered in the window, which comes to the front.
            use egui::ViewportCommand;
            for command in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, command);
            }
        }
        Some(false) => {
            app.declined.insert(channel);
            app.send(Command::DeclineCall(channel));
        }
        None => {}
    }
}

/// The incoming-call window's content in `rect`: who calls, Decline and Accept (`Some(true)`
/// when accepted).
fn call_card(ui: &mut Ui, rect: Rect, name: &str, icon: Option<&str>, group: bool) -> Option<bool> {
    let mut answer = None;
    ui.painter().rect_filled(rect, 0.0, theme::RAIL);
    ui.painter().rect_stroke(rect.shrink(0.5), 0.0, Stroke::new(1.0, theme::MENU_BORDER), StrokeKind::Inside);
    let face = Rect::from_center_size(pos2(rect.left() + 16.0 + 26.0, rect.center().y), vec2(52.0, 52.0));
    match icon {
        Some(url) => egui::Image::from_uri(url).corner_radius(26.0).show_loading_spinner(false).paint_at(ui, face),
        None => avatar(ui, face, None, name),
    }
    // A soft ring pulsing while it rings, at 20 frames a second.
    let t = ui.input(|i| i.time) as f32;
    let pulse = (t * 2.5).sin() * 0.5 + 0.5;
    ui.painter().circle_stroke(face.center(), 29.0 + pulse * 3.0, Stroke::new(2.0, theme::GREEN.gamma_multiply(1.0 - pulse * 0.6)));
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    let x = face.right() + 14.0;
    let text_width = rect.right() - 112.0 - x;
    paint_text(ui, pos2(x, rect.center().y - 10.0), name, theme::bold(15.5), theme::BRIGHT, text_width);
    let what = if group { t!("Incoming group call…") } else { t!("Incoming call…") };
    ui.painter().text(pos2(x, rect.center().y + 11.0), Align2::LEFT_CENTER, what, FontId::proportional(13.0), theme::MUTED);
    let y = rect.center().y;
    if round_button(ui, pos2(rect.right() - 82.0, y), 20.0, "window-decline", t!("Decline"), glyph::HANG_UP, theme::RED, Color32::WHITE).clicked() {
        answer = Some(false);
    }
    if round_button(ui, pos2(rect.right() - 34.0, y), 20.0, "window-accept", t!("Accept"), glyph::PHONE, theme::GREEN, Color32::WHITE).clicked() {
        answer = Some(true);
    }
    answer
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
            ui.painter().text(pos2(card.center().x, card.top() + 146.0), Align2::CENTER_CENTER, t!("Incoming call…"), FontId::proportional(13.0), theme::MUTED);
            let y = card.bottom() - 40.0;
            if round_button(ui, pos2(card.center().x - 40.0, y), 24.0, "decline", t!("Decline"), glyph::HANG_UP, theme::RED, Color32::WHITE).clicked() {
                answer = Some(false);
            }
            if round_button(ui, pos2(card.center().x + 40.0, y), 24.0, "accept", t!("Accept"), glyph::PHONE, theme::GREEN, Color32::WHITE).clicked() {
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

#[cfg(test)]
mod tests {
    use crate::ui::call::*;

    #[test]
    fn cameras_fill_their_tile_from_the_middle() {
        // The same shape: all of it.
        assert_eq!(filling(vec2(640.0, 360.0), vec2(320.0, 180.0)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));
        // A 4:3 camera in a 16:9 tile loses an eighth above and below, and nothing at the sides.
        assert_eq!(filling(vec2(640.0, 480.0), vec2(320.0, 180.0)), Rect::from_min_max(pos2(0.0, 0.125), pos2(1.0, 0.875)));
    }

    #[test]
    fn tiles_stay_inside_their_area() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(400.0, 225.0));
        for count in 1..=4 {
            let tiles = tile_grid(area, count, 2.0);
            assert_eq!(tiles.len(), count);
            assert!(tiles.iter().all(|tile| area.expand(0.5).contains_rect(*tile)), "{count}: {tiles:?}");
        }
    }
}
