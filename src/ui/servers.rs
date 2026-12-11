//! Joining a server by invite (the rail's + button) and its preview.

use egui::{Color32, Rect, RichText, Sense, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::Invite;
use crate::session::Command;
use crate::theme;
use crate::ui::paint_text;

/// The Join a Server dialog: the link typed, the code last looked up, and what it leads to.
#[derive(Clone, Debug, Default)]
pub struct JoinDialog {
    pub text: String,
    /// The invite code being (or last) looked up.
    pub asked: Option<String>,
    pub preview: Option<Result<Box<Invite>, String>>,
    pub joining: bool,
}

/// The invite code in what was typed: a bare code, or a discord.gg / discord.com/invite link.
pub fn invite_code(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.split(['?', '#']).next()?.trim_end_matches('/');
    if text.contains('/') {
        let lower = text.to_lowercase();
        let hosts = ["discord.gg/", "discord.com/invite/", "discordapp.com/invite/", "ptb.discord.com/invite/", "canary.discord.com/invite/"];
        if !hosts.iter().any(|host| lower.contains(host)) {
            return None;
        }
    }
    let code = text.rsplit('/').next()?;
    let valid = !code.is_empty() && code.len() <= 64 && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    valid.then(|| code.to_owned())
}

/// The + at the end of the server rail.
pub fn add_button(ui: &mut Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(72.0, 56.0), Sense::click());
    let response = response.on_hover_text(t!("Add a Server")).on_hover_cursor(egui::CursorIcon::PointingHand);
    let circle = Rect::from_center_size(rect.center(), vec2(48.0, 48.0));
    let hovered = response.hovered();
    ui.painter().rect_filled(circle, if hovered { 16.0 } else { 24.0 }, if hovered { theme::GREEN } else { theme::SIDEBAR });
    let color = if hovered { Color32::WHITE } else { theme::GREEN };
    let stroke = egui::Stroke::new(2.0, color);
    ui.painter().hline((circle.center().x - 8.0)..=(circle.center().x + 8.0), circle.center().y, stroke);
    ui.painter().vline(circle.center().x, (circle.center().y - 8.0)..=(circle.center().y + 8.0), stroke);
    response
}

pub fn join_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(mut dialog) = app.join.clone() else { return };
    let mut look_up = None;
    let mut join = None;
    let mut open = None;
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("join-server")).frame(theme::dialog()).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(t!("Join a Server")).font(theme::bold(22.0)).color(theme::BRIGHT));
            ui.add_space(4.0);
            ui.label(RichText::new(t!("Enter an invite below to join an existing server.")).size(14.0).color(theme::MUTED));
        });
        ui.add_space(16.0);
        ui.label(RichText::new(t!("INVITE LINK")).font(theme::bold(12.0)).color(theme::MUTED));
        ui.add_space(4.0);
        let edit = ui.add(egui::TextEdit::singleline(&mut dialog.text).hint_text("https://discord.gg/rust-club").desired_width(f32::INFINITY).margin(egui::Margin::symmetric(8, 8)));
        crate::ui::menus::text_box(&edit, &mut dialog.text);
        let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(6.0);
        ui.label(RichText::new("Invites look like discord.gg/rust-club, rust-club or https://discord.com/invite/rust-club.").size(12.0).color(theme::FAINT));
        let code = invite_code(&dialog.text);
        let previewed = code.is_some() && code == dialog.asked;
        ui.add_space(14.0);
        match (&dialog.preview, previewed) {
            (Some(Ok(invite)), true) => {
                preview(ui, invite);
                ui.add_space(14.0);
            }
            (Some(Err(error)), true) => {
                ui.label(RichText::new(error).size(14.0).color(theme::RED));
                ui.add_space(10.0);
            }
            (None, true) => {
                ui.label(RichText::new(t!("Looking up the invite…")).size(14.0).color(theme::MUTED));
                ui.add_space(10.0);
            }
            _ => {}
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let ready = match (&dialog.preview, previewed) {
                (Some(Ok(invite)), true) => Some(invite.clone()),
                _ => None,
            };
            let member = ready.as_ref().and_then(|i| i.guild.as_ref()).map(|g| g.id).filter(|id| app.store.guild(*id).is_some());
            let (label, enabled) = match (&ready, member) {
                (_, Some(_)) => (t!("Open Server"), true),
                (Some(_), None) => (if dialog.joining { t!("Joining…") } else { t!("Join Server") }, !dialog.joining),
                (None, None) => (t!("Continue"), code.is_some() && !previewed),
            };
            let button = egui::Button::new(RichText::new(label).font(theme::bold(14.0)).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(120.0, 36.0));
            let clicked = ui.add_enabled(enabled, button).clicked() || (entered && enabled);
            if clicked {
                match (ready, member) {
                    (_, Some(guild)) => open = Some(guild),
                    (Some(invite), None) => join = Some(invite),
                    (None, None) => look_up = code.clone(),
                }
            }
            if ui.add(egui::Button::new(RichText::new(t!("Cancel")).size(14.0)).frame(false).min_size(vec2(0.0, 36.0))).clicked() {
                close = true;
            }
        });
    });
    if let Some(code) = look_up {
        dialog.asked = Some(code.clone());
        dialog.preview = None;
        if !app.demo {
            app.send(Command::PreviewInvite(code));
        }
    }
    if let Some(invite) = join {
        dialog.joining = true;
        if !app.demo {
            app.send(Command::JoinGuild(invite));
        }
    }
    if let Some(guild) = open {
        app.join = None;
        app.open_guild(guild);
        return;
    }
    if close || modal.should_close() {
        app.join = None;
    } else if app.join.is_some() {
        app.join = Some(dialog);
    }
}

/// The server an invite leads to: icon, name, who is online.
fn preview(ui: &mut Ui, invite: &Invite) {
    let Some(guild) = invite.guild.as_ref() else {
        ui.label(RichText::new(t!("This invite is not for a server.")).color(theme::MUTED));
        return;
    };
    egui::Frame::new().fill(theme::RAIL).corner_radius(8.0).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
        let face = Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), vec2(52.0, 52.0));
        match &guild.icon {
            Some(hash) => {
                let url = format!("https://cdn.discordapp.com/icons/{}/{hash}.png?size=128", guild.id);
                egui::Image::from_uri(url).corner_radius(16.0).show_loading_spinner(false).paint_at(ui, face);
            }
            None => {
                ui.painter().rect_filled(face, 16.0, theme::SELECTED);
                let initials: String = guild.name.split_whitespace().filter_map(|w| w.chars().next()).take(3).collect();
                ui.painter().text(face.center(), egui::Align2::CENTER_CENTER, initials, theme::bold(16.0), theme::BRIGHT);
            }
        }
        let left = face.right() + 14.0;
        let width = rect.right() - left;
        if let Some(inviter) = &invite.inviter {
            paint_text(ui, pos2(left, rect.top() + 8.0), &t!("{name} invited you to join", name = inviter.display_name()), egui::FontId::proportional(12.5), theme::MUTED, width);
        }
        paint_text(ui, pos2(left, rect.center().y + 2.0), &guild.name, theme::bold(17.0), theme::BRIGHT, width);
        let counts = match (invite.approximate_presence_count, invite.approximate_member_count) {
            (Some(online), Some(members)) => t!("{online} Online   ·   {members} Members", online = thousands(online), members = thousands(members)),
            (None, Some(members)) => t!("{members} Members", members = thousands(members)),
            _ => String::new(),
        };
        paint_text(ui, pos2(left, rect.bottom() - 7.0), &counts, egui::FontId::proportional(12.5), theme::MUTED, width);
        if let Some(description) = guild.description.as_deref().filter(|d| !d.trim().is_empty()) {
            ui.add_space(8.0);
            ui.label(RichText::new(description).size(13.0).color(theme::TEXT));
        }
    });
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::ui::servers::{invite_code, thousands};

    #[test]
    fn invite_codes_come_out_of_links() {
        assert_eq!(invite_code("rust-club").as_deref(), Some("rust-club"));
        assert_eq!(invite_code(" https://discord.gg/hTKzmak ").as_deref(), Some("hTKzmak"));
        assert_eq!(invite_code("discord.com/invite/abc123?event=1").as_deref(), Some("abc123"));
        assert_eq!(invite_code("https://discord.com/invite/abc123/").as_deref(), Some("abc123"));
        assert_eq!(invite_code("https://example.com/abc123"), None);
        assert_eq!(invite_code("not a code"), None);
        assert_eq!(invite_code(""), None);
    }

    #[test]
    fn counts_have_separators() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
