//! The soundboard and voice reactions of a call: their buttons in the call's controls, the
//! soundboard's grid of sounds, the emoji picker for reactions, and reactions floating up over
//! the people who sent them.

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::app::{App, VOICE_FX_LIFE};
use crate::discord::model::{Emoji, Id};
use crate::session::Command;
use crate::soundboard::Sound;
use crate::theme::{self, glyph};
use crate::ui::{menus, paint_text};

const SOUNDBOARD_WIDTH: f32 = 396.0;
const TILE_HEIGHT: f32 = 40.0;

/// An emoji in `rect`: the picture of a custom one, the color font for the others.
fn paint_emoji(ui: &Ui, emoji: &Emoji, rect: Rect, alpha: f32) {
    match crate::media::emoji(emoji) {
        Some(url) => egui::Image::from_uri(url).tint(Color32::WHITE.gamma_multiply(alpha)).show_loading_spinner(false).paint_at(ui, rect),
        None => {
            let name = emoji.name.as_deref().unwrap_or_default();
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, name, FontId::proportional(rect.height() * 0.82), Color32::WHITE.gamma_multiply(alpha));
        }
    }
}

/// Reactions sent by `user` in the last seconds, rising from the bottom of `area` (their tile or
/// face) and fading.
pub fn paint_reactions(app: &App, ui: &Ui, user: Id, area: Rect) {
    let mut alive = false;
    for (n, fx) in app.voice_effects.iter().filter(|fx| fx.user == user).enumerate() {
        let t = fx.at.elapsed().as_secs_f32() / VOICE_FX_LIFE.as_secs_f32();
        if t >= 1.0 {
            continue;
        }
        alive = true;
        // Glides up on a strong ease-out with a gentle sway, and fades over its last third;
        // reactions sent close together leave from different places.
        let rise = 1.0 - (1.0 - t).powi(3);
        let lane = ((n % 3) as f32 - 1.0) * area.width() * 0.18;
        let sway = (t * 7.0 + n as f32 * 1.7).sin() * area.width() * 0.04;
        let alpha = if t < 0.66 { 1.0 } else { 1.0 - (t - 0.66) / 0.34 };
        let size = (area.width() * 0.42).clamp(22.0, 48.0) * (0.85 + 0.15 * (t * 8.0).min(1.0));
        let bottom = area.bottom() - size / 2.0;
        let center = pos2(area.center().x + lane + sway, bottom - rise * (area.height() - size) * 0.9);
        paint_emoji(ui, &fx.emoji, Rect::from_center_size(center, vec2(size, size)), alpha);
    }
    if alive {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

fn popup_id(what: &str) -> egui::Id {
    egui::Id::unique(("call-popup", what))
}

/// For demo screenshots: opens the soundboard (`"soundboard"`) or the reaction picker
/// (`"reactions"`).
pub fn open(ctx: &egui::Context, what: &str) {
    egui::Popup::open_id(ctx, popup_id(what));
}

/// The reaction button of the call's controls, opening an emoji picker; a pick floats over
/// this account's tile for everyone in the call.
pub fn reaction_button(app: &mut App, ui: &mut Ui, center: Pos2) {
    let Some((guild, channel)) = app.call.as_ref().map(|c| (c.guild, c.channel)) else { return };
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id("reactions"));
    let fill = if open { theme::ACCENT } else { theme::SELECTED };
    let response = crate::ui::call::round_button(ui, center, 22.0, "call-reactions", t!("Send a Reaction"), glyph::EMOJI, fill, theme::BRIGHT);
    let mut chosen = None;
    egui::Popup::menu(&response)
        .id(popup_id("reactions"))
        .align(egui::RectAlign::TOP)
        .gap(theme::space::S)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            menus::look(ui);
            ui.set_width(352.0);
            ui.set_height(300.0);
            chosen = crate::ui::reactions::emoji_grid(ui, &app.store, guild, "", "voice-reactions");
        });
    if let Some(emoji) = chosen {
        if app.demo {
            // Seen here only: the demo sends nothing.
            if let Some(me) = app.store.me_id() {
                app.voice_effects.push(crate::app::VoiceFx { user: me, emoji, at: std::time::Instant::now() });
            }
        } else {
            app.send(Command::VoiceReaction { channel, emoji });
        }
    }
}

/// The soundboard button of the call's controls, opening the grid of sounds: the server's
/// own (in a server's voice channel) and Discord's. A click plays one for everyone; the
/// speaker at its right plays it only here.
pub fn button(app: &mut App, ui: &mut Ui, center: Pos2) {
    let Some((guild, channel)) = app.call.as_ref().map(|c| (c.guild, c.channel)) else { return };
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id("soundboard"));
    let fill = if open { theme::ACCENT } else { theme::SELECTED };
    let response = crate::ui::call::round_button(ui, center, 22.0, "call-soundboard", t!("Soundboard"), glyph::SOUNDBOARD, fill, theme::BRIGHT);
    if response.clicked() {
        app.load_sounds(guild);
    }
    let mut groups: Vec<(String, Vec<Sound>)> = Vec::new();
    if let Some(guild) = guild
        && let Some(sounds) = app.sounds.get(&Some(guild)).filter(|s| !s.is_empty())
    {
        let name = app.store.guilds.iter().find(|g| g.id == guild).map(|g| g.name.to_uppercase()).unwrap_or_default();
        groups.push((name, sounds.clone()));
    }
    if let Some(sounds) = app.sounds.get(&None) {
        groups.push((t!("DEFAULT").into(), sounds.clone()));
    }
    let loading = !app.sounds.contains_key(&None);
    let mut pick: Option<(Sound, bool)> = None;
    egui::Popup::menu(&response)
        .id(popup_id("soundboard"))
        .align(egui::RectAlign::TOP)
        .gap(theme::space::S)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            menus::look(ui);
            ui.set_width(SOUNDBOARD_WIDTH);
            ui.horizontal(|ui| {
                ui.add_space(theme::space::XS);
                ui.label(RichText::new(t!("Soundboard")).font(theme::bold(15.0)).color(theme::BRIGHT));
            });
            ui.add_space(theme::space::S);
            if loading {
                ui.add_space(theme::space::L);
                ui.vertical_centered(|ui| ui.add(egui::Spinner::new().size(20.0).color(theme::FAINT)));
                ui.add_space(theme::space::L);
                return;
            }
            egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                for (title, sounds) in &groups {
                    ui.label(RichText::new(title).font(theme::bold(12.0)).color(theme::MUTED));
                    ui.add_space(theme::space::XS);
                    for row in sounds.chunks(3) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::space::S;
                            for sound in row {
                                if let Some(local) = tile(ui, sound) {
                                    pick = Some((sound.clone(), local));
                                }
                            }
                        });
                        ui.add_space(theme::space::S);
                    }
                    ui.add_space(theme::space::S);
                }
            });
        });
    match pick {
        Some((sound, true)) if !app.demo => {
            let volume = sound.volume * app.settings.soundboard_volume;
            app.send(Command::PlaySound { sound: sound.sound_id, volume });
        }
        Some((sound, false)) if !app.demo => {
            app.send(Command::SendSound { channel, sound: sound.sound_id, guild: sound.guild_id });
        }
        Some((sound, _)) => {
            if let (Some(emoji), Some(me)) = (sound.emoji(), app.store.me_id()) {
                app.voice_effects.push(crate::app::VoiceFx { user: me, emoji, at: std::time::Instant::now() });
            }
        }
        None => {}
    }
}

/// One sound: its emoji and name, and a speaker to hear it first. `Some(false)` when played for
/// everyone, `Some(true)` when only previewed.
fn tile(ui: &mut Ui, sound: &Sound) -> Option<bool> {
    let width = (SOUNDBOARD_WIDTH - 2.0 * theme::space::S - 14.0) / 3.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, TILE_HEIGHT), if sound.available { Sense::click() } else { Sense::hover() });
    let speaker = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(24.0, 24.0));
    let preview = ui.interact(speaker, egui::Id::unique(("sound-preview", sound.sound_id)), Sense::click());
    let hovered = response.hovered() || preview.hovered();
    let fill = if hovered && sound.available { theme::SELECTED } else { theme::SIDEBAR };
    ui.painter().rect_filled(rect, theme::radius::MEDIUM, fill);
    if hovered {
        ui.painter().rect_stroke(rect, theme::radius::MEDIUM, Stroke::new(1.0, theme::MENU_BORDER), StrokeKind::Inside);
    }
    let fade = if sound.available { 1.0 } else { 0.4 };
    let mut x = rect.left() + 10.0;
    if let Some(emoji) = sound.emoji() {
        paint_emoji(ui, &emoji, Rect::from_center_size(pos2(x + 9.0, rect.center().y), vec2(18.0, 18.0)), fade);
        x += 24.0;
    }
    let room = speaker.left() - 4.0 - x;
    paint_text(ui, pos2(x, rect.center().y), &sound.name, FontId::proportional(13.5), theme::TEXT.gamma_multiply(fade), room);
    if hovered && sound.available {
        let color = if preview.hovered() { theme::BRIGHT } else { theme::MUTED };
        ui.painter().text(speaker.center(), Align2::CENTER_CENTER, glyph::SPEAKER, theme::icon(14.0), color);
    }
    if preview.on_hover_text(t!("Preview")).clicked() && sound.available {
        return Some(true);
    }
    let response = if sound.available { response.on_hover_text(&sound.name) } else { response.on_hover_text(t!("Not available: the server lost the boosts it needs.")) };
    response.clicked().then_some(false)
}
