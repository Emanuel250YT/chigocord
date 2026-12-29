//! What someone is doing, on their profile: the game, music or stream with its picture, details
//! and how long it has been going on, as in Discord.

use egui::{Align2, Color32, FontId, Rect, RichText, Sense, Ui, pos2, vec2};

use crate::discord::model::Activity;
use crate::state::UserStatus;
use crate::theme;
use crate::ui::paint_text;

const PICTURE: f32 = 60.0;
const LINE: f32 = 18.0;

/// The line someone wrote as their custom status.
pub fn custom(presence: &UserStatus) -> Option<String> {
    presence.activities.iter().find(|a| a.kind == 4).and_then(Activity::line)
}

/// The first thing they are doing, as the line under a name says it.
pub fn first(presence: &UserStatus) -> Option<String> {
    presence.activities.iter().find(|a| shown(a)).and_then(Activity::line)
}

/// Whether there is anything for `cards` to show.
pub fn any(presence: &UserStatus) -> bool {
    presence.activities.iter().any(shown)
}

fn shown(activity: &Activity) -> bool {
    matches!(activity.kind, 0..=3 | 5) && !activity.name.is_empty()
}

/// A card for each thing they are doing.
pub fn cards(ui: &mut Ui, presence: &UserStatus) {
    let now = chrono::Utc::now().timestamp_millis();
    for activity in presence.activities.iter().filter(|a| shown(a)) {
        ui.label(RichText::new(heading(activity)).font(theme::bold(12.0)).color(theme::MUTED));
        ui.add_space(4.0);
        card(ui, activity, now);
        ui.add_space(10.0);
        if activity.timestamps.is_some() {
            // The clock moves.
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        }
    }
}

fn heading(activity: &Activity) -> String {
    match activity.kind {
        1 => t!("STREAMING").to_owned(),
        2 => t!("LISTENING TO {name}", name = activity.name.to_uppercase()),
        3 => t!("WATCHING").to_owned(),
        5 => t!("COMPETING").to_owned(),
        _ => t!("PLAYING").to_owned(),
    }
}

fn card(ui: &mut Ui, activity: &Activity, now: i64) {
    // Music names the song first; everything else, itself.
    let music = activity.kind == 2;
    let mut lines: Vec<&str> = Vec::new();
    if !music {
        lines.push(&activity.name);
    }
    lines.extend([activity.details.as_deref(), activity.state.as_deref()].into_iter().flatten().filter(|text| !text.trim().is_empty()));
    if lines.is_empty() {
        lines.push(&activity.name);
    }
    let times = activity.timestamps.unwrap_or_default();
    let track = track(times.start, times.end);
    let clock = match track {
        Some(_) => None,
        None => times.start.map(|start| t!("{time} elapsed", time = clock(now.saturating_sub(start)))),
    };
    let text_height = LINE * (lines.len() + usize::from(clock.is_some()) + usize::from(track.is_some())) as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), text_height.max(PICTURE)), Sense::hover());
    let picture = Rect::from_min_size(rect.min, vec2(PICTURE, PICTURE));
    ui.painter().rect_filled(picture, theme::radius::MEDIUM, theme::SELECTED);
    let assets = activity.assets.as_ref();
    match assets.and_then(|a| a.large_image.as_deref()).and_then(|image| activity.picture(image)) {
        Some(url) => {
            egui::Image::from_uri(url).corner_radius(theme::radius::MEDIUM).show_loading_spinner(false).paint_at(ui, picture);
            if let Some(small) = assets.and_then(|a| a.small_image.as_deref()).and_then(|image| activity.picture(image)) {
                let badge = Rect::from_center_size(picture.right_bottom() - vec2(6.0, 6.0), vec2(20.0, 20.0));
                ui.painter().circle_filled(badge.center(), 12.0, theme::RAIL);
                egui::Image::from_uri(small).corner_radius(10.0).show_loading_spinner(false).paint_at(ui, badge);
            }
        }
        // Most games say nothing but their name: their icon, or its first letter when it is not
        // known.
        None if activity.icon_url().is_some() => {
            let icon = activity.icon_url().unwrap_or_default();
            egui::Image::from_uri(icon).corner_radius(theme::radius::MEDIUM).show_loading_spinner(false).paint_at(ui, picture);
        }
        None => {
            let letter: String = activity.name.chars().next().into_iter().flat_map(char::to_uppercase).collect();
            ui.painter().text(picture.center(), Align2::CENTER_CENTER, letter, theme::bold(26.0), theme::MUTED);
        }
    }
    let left = picture.right() + 12.0;
    let width = rect.right() - left;
    let mut y = rect.center().y - text_height / 2.0 + LINE / 2.0;
    for (index, line) in lines.iter().enumerate() {
        let (font, color) = if index == 0 { (theme::bold(14.0), theme::BRIGHT) } else { (FontId::proportional(13.0), theme::TEXT) };
        paint_text(ui, pos2(left, y), line, font, color, width);
        y += LINE;
    }
    if let Some(clock) = clock {
        paint_text(ui, pos2(left, y), &clock, FontId::proportional(13.0), theme::MUTED, width);
    }
    if let Some((start, length)) = track {
        progress(ui, pos2(left, y), width, now.saturating_sub(start).clamp(0, length), length);
    }
}

/// When a song or video started and how long it is. Whoever it belongs to chose both numbers, so
/// they may be anything.
fn track(start: Option<i64>, end: Option<i64>) -> Option<(i64, i64)> {
    let start = start?;
    end?.checked_sub(start).filter(|length| *length > 0).map(|length| (start, length))
}

/// How far a song or video is, between its two times.
fn progress(ui: &Ui, at: egui::Pos2, width: f32, position: i64, length: i64) {
    let font = FontId::proportional(12.0);
    let start = ui.painter().text(at, Align2::LEFT_CENTER, clock(position), font.clone(), theme::MUTED);
    let end = ui.painter().text(at + vec2(width, 0.0), Align2::RIGHT_CENTER, clock(length), font, theme::MUTED);
    let bar = Rect::from_min_max(pos2(start.right() + 8.0, at.y - 1.5), pos2((end.left() - 8.0).max(start.right() + 8.0), at.y + 1.5));
    ui.painter().rect_filled(bar, 1.5, theme::SELECTED);
    let done = bar.width() * position as f32 / length as f32;
    ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(done, bar.height())), 1.5, Color32::WHITE);
}

/// `1:02:03`, or `2:03` under an hour.
fn clock(milliseconds: i64) -> String {
    let seconds = (milliseconds / 1000).max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

#[cfg(test)]
mod tests {
    use crate::ui::activity::*;

    #[test]
    fn clocks_read_like_a_player() {
        assert_eq!(clock(123_000), "2:03");
        assert_eq!(clock(3_723_000), "1:02:03");
        // A computer whose clock is behind.
        assert_eq!(clock(-5_000), "0:00");
    }

    #[test]
    fn absurd_times_are_left_out() {
        assert_eq!(track(Some(1_000), Some(4_000)), Some((1_000, 3_000)));
        assert_eq!(track(Some(i64::MIN), Some(i64::MAX)), None);
        assert_eq!(track(Some(5), Some(5)), None);
        assert_eq!(track(None, Some(5)), None);
        clock(0i64.saturating_sub(i64::MIN));
    }

    #[test]
    fn pictures_come_from_discord_and_spotify_only() {
        let activity = Activity { application_id: Some(crate::discord::model::Id(5)), ..Default::default() };
        let picture = |image: &str| activity.picture(image);
        assert_eq!(picture("77").as_deref(), Some("https://cdn.discordapp.com/app-assets/5/77.png?size=160"));
        assert_eq!(picture("mp:external/abc/https/x.y/z.png").as_deref(), Some("https://media.discordapp.net/external/abc/https/x.y/z.png"));
        assert_eq!(picture("spotify:ab67").as_deref(), Some("https://i.scdn.co/image/ab67"));
        assert_eq!(picture("spotify:../x"), None);
        assert_eq!(picture("https://somewhere.else/pixel.png"), None);
        assert!(["77", "mp:external/a/b", "spotify:ab"].iter().all(|i| crate::media::allowed(&picture(i).unwrap())));
    }
}
