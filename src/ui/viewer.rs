//! A picture opened large over everything, as Discord does when one is clicked.

use egui::{Color32, Key, Rect, RichText, Sense, Vec2, pos2, vec2};

use crate::app::{App, Viewer};
use crate::discord::model::{Attachment, EmbedMedia};
use crate::theme;
use crate::ui::menus;

/// Stills are fetched at most this big on their longest side: enough for the screen without
/// holding a 50-megapixel photo in memory.
const LARGEST: f32 = 2048.0;

fn natural(width: Option<u32>, height: Option<u32>) -> Option<(u32, u32)> {
    Some((width.filter(|w| *w > 0)?, height.filter(|h| *h > 0)?))
}

/// A still through Discord's resizing proxy at up to `LARGEST`; animations as they are drawn in
/// the chat (their original, which the resize would flatten).
fn sized(proxy: &str, size: Option<(u32, u32)>) -> String {
    let Some((w, h)) = size else { return proxy.to_owned() };
    let scale = (LARGEST / w.max(h) as f32).min(1.0);
    let joiner = if proxy.contains('?') { '&' } else { '?' };
    format!("{proxy}{joiner}width={}&height={}", (w as f32 * scale).round() as u32, (h as f32 * scale).round() as u32)
}

pub fn for_attachment(attachment: &Attachment) -> Viewer {
    let size = natural(attachment.width, attachment.height);
    let proxy = attachment.proxy_url.as_deref().unwrap_or(&attachment.url);
    let uri = crate::media::attachment_animation(attachment).unwrap_or_else(|| sized(proxy, size));
    Viewer { uri, size, link: attachment.url.clone() }
}

/// `animation` is the moving picture the chat shows for this media, if it moves.
pub fn for_media(media: &EmbedMedia, animation: Option<String>, link: Option<&str>) -> Viewer {
    let size = natural(media.width, media.height);
    let proxy = media.proxy_url.as_deref().unwrap_or(&media.url);
    let uri = animation.unwrap_or_else(|| sized(proxy, size));
    Viewer { uri, size, link: link.unwrap_or(&media.url).to_owned() }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(viewer) = app.viewer.clone() else { return };
    let screen = ctx.content_rect();
    let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
    // Ctrl+C copies the picture, as its menu's Copy Image does.
    if ctx.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::Copy))) {
        menus::copy_picture(ctx, &viewer);
    }
    egui::Area::new(egui::Id::unique("picture-viewer")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (rect, backdrop) = ui.allocate_exact_size(screen.size(), Sense::click());
        ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(220));
        let room = rect.shrink2(vec2(72.0, 64.0)).size();
        let size = fit(viewer.size, room);
        let picture = Rect::from_center_size(rect.center() - vec2(0.0, 12.0), size);
        let image = ui.put(picture, egui::Image::from_uri(&viewer.uri).fit_to_exact_size(size).corner_radius(4.0).sense(Sense::click()));
        image.context_menu(|ui| {
            ui.set_min_width(170.0);
            menus::picture_items(ui, &viewer);
        });
        let link_rect = Rect::from_min_size(pos2(picture.left(), picture.bottom() + 8.0), vec2(160.0, 20.0));
        let link = ui.put(
            link_rect,
            egui::Label::new(RichText::new("Open in Browser").size(14.0).color(theme::TEXT)).sense(Sense::click()),
        );
        if link.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            ctx.open_url(egui::OpenUrl::new_tab(&viewer.link));
        }
        // Clicking around the picture closes it, as in Discord.
        if backdrop.clicked() {
            close = true;
        }
    });
    if close {
        app.viewer = None;
    }
}

/// The picture's own size, shrunk to fit; small pictures are shown at least half the room's
/// height so a 100-pixel GIF is not a stamp on a black screen.
fn fit(size: Option<(u32, u32)>, room: Vec2) -> Vec2 {
    let Some((w, h)) = size else { return room * 0.8 };
    let natural = vec2(w as f32, h as f32);
    let grow = (room.y * 0.5 / natural.y).clamp(1.0, 3.0);
    let wanted = natural * grow;
    let scale = (room.x / wanted.x).min(room.y / wanted.y).min(1.0);
    wanted * scale
}

#[cfg(test)]
mod tests {
    use egui::vec2;

    use crate::ui::viewer::*;

    #[test]
    fn big_pictures_shrink_and_small_ones_grow_a_little() {
        let room = vec2(1200.0, 800.0);
        assert_eq!(fit(Some((4000, 2000)), room), vec2(1200.0, 600.0));
        assert_eq!(fit(Some((100, 100)), room), vec2(300.0, 300.0));
        assert_eq!(fit(Some((600, 500)), room), vec2(600.0, 500.0));
    }

    #[test]
    fn stills_are_fetched_at_a_sane_size() {
        assert_eq!(sized("https://p/a.png", Some((8192, 4096))), "https://p/a.png?width=2048&height=1024");
        assert_eq!(sized("https://p/a.png?x=1", Some((640, 480))), "https://p/a.png?x=1&width=640&height=480");
    }
}
