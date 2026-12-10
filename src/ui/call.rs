//! Voice and calls: who is in each voice channel, the connected-call panel, mute and deafen,
//! the call area of direct messages, and the incoming-call card.

use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, User};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::ui::paint_text;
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

/// The people in a voice channel, listed under it.
pub fn voice_members(app: &App, ui: &mut Ui, channel: Id) {
    let speaking = app.call.as_ref().filter(|c| c.channel == channel).map(|c| &c.speaking);
    for state in app.store.voice_in(channel) {
        let name = app.store.person_name(state);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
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
    let width = hang_up.left() - rect.left() - 8.0;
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
        match call.guild {
            Some(guild) => app.open_guild(guild),
            None => app.open_dm(call.channel),
        }
    }
    if icon_button(ui, hang_up, "hang-up", "Disconnect", glyph::HANG_UP, theme::MUTED).clicked() {
        app.send(Command::LeaveVoice);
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
    let total = people.len() as f32 * size + people.len().saturating_sub(1) as f32 * gap;
    let mut x = rect.center().x - total / 2.0;
    let y = rect.top() + 24.0 + size / 2.0;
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
        ui.interact(face, egui::Id::unique(("call-face", *id)), Sense::hover()).on_hover_text(tip);
        x += size + gap;
    }

    let y = rect.bottom() - 34.0;
    let cx = rect.center().x;
    if in_call {
        let mic_off = app.muted || app.deafened;
        let (icon, color, tip) = if mic_off { (glyph::MIC_OFF, theme::RED, "Unmute") } else { (glyph::MIC, theme::BRIGHT, "Mute") };
        if round_button(ui, pos2(cx - 60.0, y), 22.0, "call-mic", tip, icon, theme::SELECTED, color).clicked() {
            app.toggle_mute();
        }
        let (color, tip) = if app.deafened { (theme::RED, "Undeafen") } else { (theme::BRIGHT, "Deafen") };
        let response = round_button(ui, pos2(cx, y), 22.0, "call-deafen", tip, glyph::HEADPHONES, theme::SELECTED, color);
        if app.deafened {
            strike(ui, pos2(cx, y), 17.6, theme::SELECTED);
        }
        if response.clicked() {
            app.toggle_deaf();
        }
        if round_button(ui, pos2(cx + 60.0, y), 22.0, "call-hang-up", "Disconnect", glyph::HANG_UP, theme::RED, Color32::WHITE).clicked() {
            app.send(Command::LeaveVoice);
        }
    } else {
        let button = Rect::from_center_size(pos2(cx, y), vec2(128.0, 38.0));
        let response = ui.interact(button, egui::Id::unique("join-call"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let fill = if response.hovered() { theme::GREEN.gamma_multiply(0.85) } else { theme::GREEN };
        ui.painter().rect_filled(button, 19.0, fill);
        paint_glyph(ui, button.left_center() + vec2(26.0, 0.0), glyph::PHONE, 15.0, Color32::WHITE);
        ui.painter().text(button.center() + vec2(12.0, 0.0), Align2::CENTER_CENTER, "Join Call", theme::bold(14.0), Color32::WHITE);
        if response.clicked() {
            app.join_voice(None, channel);
        }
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
