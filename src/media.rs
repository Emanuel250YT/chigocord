//! Which URL to draw for each kind of media, so GIFs, animated emojis and stickers move.
//!
//! egui animates an image when its URI ends in `.gif` or `.webp`, but Discord's URLs end in query
//! strings. A `#.gif` or `#.webp` fragment marks them: servers never see fragments, and the
//! loaders in `crate::images` decode every frame (GIF, WebP, and APNG for stickers).

use reqwest::Url;

use crate::discord::model::{Attachment, CDN, Embed, EmbedMedia, Emoji, MEDIA_IS_ANIMATED, StickerItem};

/// Hosts pictures are fetched from. Everything else is loaded through Discord's media proxy
/// (`proxy_url`), as the official client does, so a posted link can't learn anyone's IP. The GIF
/// services are fetched directly because their GIF renditions have no proxied URL; KLIPY's
/// previews are what Discord's own GIF picker loads. `i.scdn.co` has Spotify's album covers, for
/// what someone listens to; Discord loads them from there too.
const HOSTS: &[&str] = &["cdn.discordapp.com", "media.discordapp.net", "media.tenor.com", "i.imgur.com", "i.giphy.com", "static.klipy.com", "i.scdn.co"];
const HOST_SUFFIXES: &[&str] = &[".discordapp.net", ".giphy.com"];

/// Hosts of the GIF sites searched in this run, added as their results arrive: the picker loads
/// their previews straight from them, which searching them already reveals.
static SEARCHED: std::sync::RwLock<std::collections::BTreeSet<String>> = std::sync::RwLock::new(std::collections::BTreeSet::new());

pub fn allowed(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else { return false };
    url.scheme() == "https"
        && url.port().is_none()
        && url.host_str().is_some_and(|host| {
            HOSTS.contains(&host)
                || HOST_SUFFIXES.iter().any(|suffix| host.ends_with(suffix))
                || SEARCHED.read().is_ok_and(|searched| searched.contains(host))
        })
}

/// Lets the picker load a search result's preview from its site.
pub fn allow_searched(url: &str) {
    if let Ok(url) = Url::parse(url)
        && url.scheme() == "https"
        && url.port().is_none()
        && let Some(host) = url.host_str()
        && let Ok(mut searched) = SEARCHED.write()
    {
        searched.insert(host.to_owned());
    }
}

pub fn animated(url: &str, extension: &str) -> String {
    format!("{url}#.{extension}")
}

/// `gif` or `webp` when the file is (or may be) animated.
fn animation_kind(name: &str, content_type: Option<&str>, flags: u64) -> Option<&'static str> {
    let path = name.split(['?', '#']).next().unwrap_or(name).to_ascii_lowercase();
    let content_type = content_type.unwrap_or_default();
    if path.ends_with(".gif") || content_type == "image/gif" {
        Some("gif")
    } else if (path.ends_with(".webp") || content_type == "image/webp") && flags & MEDIA_IS_ANIMATED != 0 {
        Some("webp")
    } else {
        None
    }
}

/// The original file for GIFs and animated WebPs (the resizing proxy would flatten them).
pub fn attachment_animation(attachment: &Attachment) -> Option<String> {
    let kind = animation_kind(&attachment.filename, attachment.content_type.as_deref(), attachment.flags)?;
    Some(animated(&attachment.url, kind))
}

/// The moving picture for a "gifv" embed, which Discord describes as an MP4 video. Tenor, Giphy
/// and Imgur keep a GIF next to the video; the others (KLIPY and the like) give an animated WebP
/// or GIF as the thumbnail.
pub fn gifv(embed: &Embed) -> Option<String> {
    let video = embed.video.as_ref()?;
    if let Some(gif) = tenor_gif(&video.url).or_else(|| giphy_gif(&video.url)).or_else(|| imgur_gif(&video.url)) {
        return Some(animated(&gif, "gif"));
    }
    let thumbnail = embed.thumbnail.as_ref()?;
    let kind = animation_kind(&thumbnail.url, thumbnail.content_type.as_deref(), thumbnail.flags | MEDIA_IS_ANIMATED)?;
    Some(animated(thumbnail.proxy_url.as_deref()?, kind))
}

fn parse(url: &str, host: impl Fn(&str) -> bool) -> Option<Url> {
    let url = Url::parse(url).ok()?;
    (url.scheme() == "https" && url.port().is_none() && host(url.host_str()?)).then_some(url)
}

/// `media.tenor.com/<id><format>/<name>.mp4` → the "mediumgif" rendition (format `AAAAd`).
fn tenor_gif(url: &str) -> Option<String> {
    let url = parse(url, |host| host == "media.tenor.com")?;
    let mut segments = url.path_segments()?;
    let (segment, file) = (segments.next()?, segments.next()?);
    let name = file.strip_suffix(".mp4")?;
    let id = segment.get(..segment.len().checked_sub(5)?)?;
    let valid = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    (valid(id) && valid(name) && segments.next().is_none()).then(|| format!("https://media.tenor.com/{id}AAAAd/{name}.gif"))
}

/// `media<n>.giphy.com/media/<id>/giphy.mp4` → `i.giphy.com/media/<id>/giphy.gif`.
fn giphy_gif(url: &str) -> Option<String> {
    let url = parse(url, |host| host.ends_with(".giphy.com"))?;
    let segments: Vec<&str> = url.path_segments()?.collect();
    let ["media", id, "giphy.mp4"] = segments.as_slice() else { return None };
    id.chars().all(|c| c.is_ascii_alphanumeric()).then(|| format!("https://i.giphy.com/media/{id}/giphy.gif"))
}

/// `i.imgur.com/<id>.mp4` → `i.imgur.com/<id>.gif`.
fn imgur_gif(url: &str) -> Option<String> {
    let url = parse(url, |host| host == "i.imgur.com")?;
    let id = url.path().strip_prefix('/')?.strip_suffix(".mp4")?;
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).then(|| format!("https://i.imgur.com/{id}.gif"))
}

/// Embed pictures that move, drawn from the proxied original instead of a resized still.
pub fn embed_picture(media: &EmbedMedia) -> Option<String> {
    let kind = animation_kind(&media.url, media.content_type.as_deref(), media.flags)?;
    Some(animated(media.proxy_url.as_deref()?, kind))
}

pub fn emoji(emoji: &Emoji) -> Option<String> {
    let id = emoji.id?;
    Some(match emoji.animated {
        true => animated(&format!("{CDN}/emojis/{id}.gif?size=48"), "gif"),
        false => format!("{CDN}/emojis/{id}.png?size=48"),
    })
}

/// PNG, APNG and GIF stickers; Lottie ones (format 3) have no picture here.
pub fn sticker(sticker: &StickerItem) -> Option<String> {
    let base = format!("https://media.discordapp.net/stickers/{}", sticker.id);
    match sticker.format_type {
        1 => Some(format!("{base}.png?size=160")),
        2 => Some(animated(&format!("{base}.png?size=160"), "gif")),
        4 => Some(animated(&format!("{base}.gif?size=160"), "gif")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::discord::model::{Embed, EmbedMedia, MEDIA_IS_ANIMATED};
    use crate::media::*;

    #[test]
    fn tenor_video_becomes_its_gif() {
        assert_eq!(
            tenor_gif("https://media.tenor.com/gu_pecZ_PLoAAAPo/discord-uwu.mp4").as_deref(),
            Some("https://media.tenor.com/gu_pecZ_PLoAAAAd/discord-uwu.gif")
        );
        assert_eq!(tenor_gif("https://example.com/a.mp4"), None);
        assert_eq!(tenor_gif("https://media.tenor.com.evil.com/gu_pecZ_PLoAAAPo/a.mp4"), None);
    }

    #[test]
    fn giphy_video_becomes_its_gif() {
        assert_eq!(
            giphy_gif("https://media2.giphy.com/media/abc123/giphy.mp4?cid=1").as_deref(),
            Some("https://i.giphy.com/media/abc123/giphy.gif")
        );
        assert_eq!(giphy_gif("https://evil.com/x.giphy.com/media/abc/giphy.mp4"), None);
        assert_eq!(giphy_gif("https://media2.giphy.com/media/../giphy.mp4"), None);
    }

    #[test]
    fn imgur_video_becomes_its_gif() {
        assert_eq!(imgur_gif("https://i.imgur.com/AbC12.mp4").as_deref(), Some("https://i.imgur.com/AbC12.gif"));
        assert_eq!(imgur_gif("https://i.imgur.com/a/b.mp4"), None);
    }

    #[test]
    fn klipy_plays_its_animated_thumbnail_through_the_proxy() {
        let embed = Embed {
            kind: Some("gifv".into()),
            video: Some(EmbedMedia { url: "https://static2.klipy.com/ii/x/4c/a7/clip.mp4".into(), ..Default::default() }),
            thumbnail: Some(EmbedMedia {
                url: "https://static2.klipy.com/ii/x/4c/a7/clip.webp".into(),
                proxy_url: Some("https://images-ext-1.discordapp.net/external/sig/https/static2.klipy.com/clip.webp".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            gifv(&embed).as_deref(),
            Some("https://images-ext-1.discordapp.net/external/sig/https/static2.klipy.com/clip.webp#.webp")
        );
    }

    #[test]
    fn pictures_that_move_are_marked_and_proxied() {
        let gif = EmbedMedia { url: "https://x.com/a.GIF?w=1".into(), proxy_url: Some("https://images-ext-1.discordapp.net/a".into()), ..Default::default() };
        assert_eq!(embed_picture(&gif).as_deref(), Some("https://images-ext-1.discordapp.net/a#.gif"));
        let still_webp = EmbedMedia { url: "https://x.com/a.webp".into(), proxy_url: Some("https://p/a".into()), ..Default::default() };
        assert_eq!(embed_picture(&still_webp), None);
        let moving_webp = EmbedMedia { flags: MEDIA_IS_ANIMATED, ..still_webp };
        assert_eq!(embed_picture(&moving_webp).as_deref(), Some("https://p/a#.webp"));
        let unproxied = EmbedMedia { url: "https://x.com/a.gif".into(), ..Default::default() };
        assert_eq!(embed_picture(&unproxied), None);
    }

    #[test]
    fn only_discord_and_gif_hosts_are_fetched() {
        assert!(allowed("https://cdn.discordapp.com/avatars/1/a.png?size=64"));
        assert!(allowed("https://images-ext-1.discordapp.net/external/x#.gif"));
        assert!(allowed("https://media3.giphy.com/media/a/giphy.gif"));
        assert!(!allowed("https://evil.com/cdn.discordapp.com/a.png"));
        assert!(!allowed("https://discordapp.net.evil.com/a.png"));
        assert!(!allowed("http://cdn.discordapp.com/a.png"));
        assert!(!allowed("https://cdn.discordapp.com:8443/a.png"));
    }
}
