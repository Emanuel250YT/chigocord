//! Which URL to draw for each kind of media, so GIFs, animated emojis and stickers move.
//!
//! egui animates an image when its URI ends in `.gif` or `.webp`, but Discord's URLs end in query
//! strings. A `#.gif` fragment marks them: servers never see fragments, and the loaders in
//! `crate::images` decode every frame (GIF, and APNG for stickers).

use crate::discord::model::{Attachment, CDN, Embed, Emoji, StickerItem};

const ANIMATED: &str = "#.gif";

pub fn animated(url: &str) -> String {
    format!("{url}{ANIMATED}")
}

pub fn is_gif(attachment: &Attachment) -> bool {
    attachment.content_type.as_deref() == Some("image/gif") || attachment.filename.to_ascii_lowercase().ends_with(".gif")
}

/// The original file for GIFs (the resizing proxy would flatten them), else `None`.
pub fn attachment_animation(attachment: &Attachment) -> Option<String> {
    is_gif(attachment).then(|| animated(&attachment.url))
}

/// A GIF for a "gifv" embed (Tenor, Giphy), which Discord describes as an MP4 video.
pub fn gifv(embed: &Embed) -> Option<String> {
    let video = embed.video.as_ref()?;
    tenor_gif(&video.url).or_else(|| giphy_gif(&video.url)).map(|url| animated(&url))
}

/// `media.tenor.com/<id><format>/<name>.mp4` → the "mediumgif" rendition (format `AAAAd`).
fn tenor_gif(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://media.tenor.com/")?;
    let (segment, file) = rest.split_once('/')?;
    let name = file.split(['?', '.']).next()?;
    let id = segment.get(..segment.len().checked_sub(5)?)?;
    (!id.is_empty()).then(|| format!("https://media.tenor.com/{id}AAAAd/{name}.gif"))
}

/// `media*.giphy.com/media/<id>/giphy.mp4` → `giphy.gif` next to it.
fn giphy_gif(url: &str) -> Option<String> {
    let (base, file) = url.split('?').next()?.rsplit_once('/')?;
    (base.contains(".giphy.com/media/") && file.ends_with(".mp4")).then(|| format!("{base}/giphy.gif"))
}

/// Embed pictures that are GIFs, drawn from the original instead of a resized still.
pub fn embed_picture(url: &str, proxy_url: Option<&str>) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.to_ascii_lowercase().ends_with(".gif").then(|| animated(proxy_url.unwrap_or(url)))
}

pub fn emoji(emoji: &Emoji) -> Option<String> {
    let id = emoji.id?;
    Some(match emoji.animated {
        true => animated(&format!("{CDN}/emojis/{id}.gif?size=48")),
        false => format!("{CDN}/emojis/{id}.png?size=48"),
    })
}

/// PNG, APNG and GIF stickers; Lottie ones (format 3) have no picture here.
pub fn sticker(sticker: &StickerItem) -> Option<String> {
    let base = format!("https://media.discordapp.net/stickers/{}", sticker.id);
    match sticker.format_type {
        1 => Some(format!("{base}.png?size=160")),
        2 => Some(animated(&format!("{base}.png?size=160"))),
        4 => Some(animated(&format!("{base}.gif?size=160"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::media::*;

    #[test]
    fn tenor_video_becomes_its_gif() {
        assert_eq!(
            tenor_gif("https://media.tenor.com/gu_pecZ_PLoAAAPo/discord-uwu.mp4").as_deref(),
            Some("https://media.tenor.com/gu_pecZ_PLoAAAAd/discord-uwu.gif")
        );
        assert_eq!(tenor_gif("https://example.com/a.mp4"), None);
    }

    #[test]
    fn giphy_video_becomes_its_gif() {
        assert_eq!(
            giphy_gif("https://media2.giphy.com/media/abc123/giphy.mp4?cid=1").as_deref(),
            Some("https://media2.giphy.com/media/abc123/giphy.gif")
        );
    }

    #[test]
    fn gif_pictures_are_marked_animated() {
        assert_eq!(embed_picture("https://x.com/a.GIF?w=1", None).as_deref(), Some("https://x.com/a.GIF?w=1#.gif"));
        assert_eq!(embed_picture("https://x.com/a.png", None), None);
    }
}
