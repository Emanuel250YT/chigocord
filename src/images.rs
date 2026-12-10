//! Avatars, server icons, emojis and attachments: fetched once, then served from a disk cache so
//! the next launch paints them on the first frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use std::io::Cursor;
use std::time::Duration;

use egui::load::{BytesLoadResult, BytesLoader, BytesPoll, ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use egui::{ColorImage, FrameDurations};
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, DynamicImage, ImageDecoder};
use sha2::{Digest, Sha256};

use crate::cache::data_dir;
use crate::discord::props::user_agent;

#[derive(Clone)]
enum Entry {
    Pending,
    Ready(Arc<[u8]>, Option<&'static str>),
    Failed(String),
}

pub struct CachedHttpLoader {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    runtime: tokio::runtime::Handle,
    http: reqwest::Client,
    dir: PathBuf,
}

pub fn install(ctx: &egui::Context, runtime: tokio::runtime::Handle, http: reqwest::Client) {
    egui_extras::install_image_loaders(ctx);
    let dir = data_dir().join("images");
    let _ = std::fs::create_dir_all(&dir);
    ctx.add_bytes_loader(Arc::new(CachedHttpLoader { entries: Default::default(), runtime, http, dir }));
    ctx.add_image_loader(Arc::new(AnimationLoader::default()));
}

/// Pictures bigger than this are not drawn inline (a link stays).
const MAX_DOWNLOAD: usize = 40 << 20;
/// Each decoded frame is at most this wide and tall.
const MAX_SIDE: u32 = 4096;
/// Decoded frames of one animation stop here; the rest is dropped and it loops early.
const MAX_ANIMATION_BYTES: usize = 160 << 20;

/// The image format from its first bytes; Discord's URLs carry query strings, not extensions.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

impl BytesLoader for CachedHttpLoader {
    fn id(&self) -> &str {
        egui::generate_loader_id!(CachedHttpLoader)
    }

    fn load(&self, ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !crate::media::allowed(uri) {
            return Err(LoadError::NotSupported);
        }
        let mut entries = self.entries.lock().expect("image cache lock");
        match entries.get(uri) {
            Some(Entry::Ready(bytes, mime)) => {
                return Ok(BytesPoll::Ready {
                    size: None,
                    bytes: egui::load::Bytes::Shared(bytes.clone()),
                    mime: mime.map(str::to_owned),
                });
            }
            Some(Entry::Pending) => return Ok(BytesPoll::Pending { size: None }),
            Some(Entry::Failed(error)) => return Err(LoadError::Loading(error.clone())),
            None => {}
        }
        entries.insert(uri.to_owned(), Entry::Pending);
        drop(entries);

        let uri = uri.to_owned();
        let digest = Sha256::digest(uri.as_bytes());
        let file = self.dir.join(digest.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let entries = self.entries.clone();
        let http = self.http.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let result = match tokio::fs::read(&file).await {
                Ok(bytes) => Ok(bytes),
                Err(_) => fetch(&http, &uri).await.inspect(|bytes| {
                    let _ = std::fs::write(&file, bytes);
                }),
            };
            let entry = match result {
                Ok(bytes) => {
                    let mime = sniff(&bytes);
                    Entry::Ready(bytes.into(), mime)
                }
                Err(error) => Entry::Failed(error),
            };
            entries.lock().expect("image cache lock").insert(uri, entry);
            ctx.request_repaint();
        });
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.entries.lock().expect("image cache lock").remove(uri);
    }

    fn forget_all(&self) {
        self.entries.lock().expect("image cache lock").clear();
    }

    fn byte_size(&self) -> usize {
        self.entries
            .lock()
            .expect("image cache lock")
            .values()
            .map(|e| match e {
                Entry::Ready(bytes, _) => bytes.len(),
                _ => 0,
            })
            .sum()
    }
}

async fn fetch(http: &reqwest::Client, uri: &str) -> Result<Vec<u8>, String> {
    // Fragments (the `#.gif` animation mark) are not part of the request.
    let target = uri.split('#').next().unwrap_or(uri);
    let mut response = http
        .get(target)
        .header(reqwest::header::USER_AGENT, user_agent())
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let too_big = || format!("larger than {} MB", MAX_DOWNLOAD >> 20);
    if response.content_length().is_some_and(|length| length > MAX_DOWNLOAD as u64) {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url().to_string())? {
        if bytes.len() + chunk.len() > MAX_DOWNLOAD {
            return Err(too_big());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

type Frames = Arc<Vec<Arc<ColorImage>>>;

/// Every frame of an animated GIF, WebP or PNG (Discord's animated stickers), for the `uri#frame`
/// requests egui makes. It replaces egui's own GIF and WebP loaders, which have no size limits:
/// here a hostile file can't take more than `MAX_ANIMATION_BYTES`.
#[derive(Default)]
pub struct AnimationLoader {
    cache: Mutex<HashMap<String, Result<Frames, String>>>,
}

impl ImageLoader for AnimationLoader {
    fn id(&self) -> &str {
        egui::generate_loader_id!(AnimationLoader)
    }

    fn load(&self, ctx: &egui::Context, frame_uri: &str, _: SizeHint) -> ImageLoadResult {
        let (uri, index) = egui::decode_animated_image_uri(frame_uri).map_err(|_| LoadError::NotSupported)?;
        if let Some(entry) = self.cache.lock().expect("animation cache lock").get(uri) {
            return match entry {
                Ok(frames) => Ok(ImagePoll::Ready { image: frames[index % frames.len()].clone() }),
                Err(error) => Err(LoadError::Loading(error.clone())),
            };
        }
        let bytes = match ctx.try_load_bytes(uri)? {
            BytesPoll::Ready { bytes, .. } => bytes,
            BytesPoll::Pending { size } => return Ok(ImagePoll::Pending { size }),
        };
        if !matches!(sniff(&bytes), Some("image/png" | "image/gif" | "image/webp")) {
            return Err(LoadError::NotSupported);
        }
        let entry: Result<Frames, String> = decode_animation(&bytes).map(|(frames, durations)| {
            ctx.data_mut(|data| *data.get_temp_mut_or_default(egui::Id::unique(uri)) = FrameDurations::new(durations));
            Arc::new(frames)
        });
        let answer = match &entry {
            Ok(frames) => Ok(ImagePoll::Ready { image: frames[index % frames.len()].clone() }),
            Err(error) => Err(LoadError::Loading(error.clone())),
        };
        self.cache.lock().expect("animation cache lock").insert(uri.to_owned(), entry);
        answer
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().expect("animation cache lock").remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().expect("animation cache lock").clear();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .expect("animation cache lock")
            .values()
            .map(|entry| entry.as_ref().map(|frames| frames.iter().map(|f| f.pixels().len() * 4).sum()).unwrap_or(0))
            .sum()
    }
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ANIMATION_BYTES as u64);
    limits
}

type Decoded = (Vec<Arc<ColorImage>>, Vec<Duration>);

/// Frames and their delays; a still picture comes back as one frame.
fn decode_animation(bytes: &[u8]) -> Result<Decoded, String> {
    let error = |e: image::ImageError| e.to_string();
    match sniff(bytes) {
        Some("image/png") => {
            let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits()).map_err(error)?;
            if decoder.is_apng().map_err(error)? {
                frames(decoder.apng().map_err(error)?.into_frames())
            } else {
                still(decoder)
            }
        }
        Some("image/gif") => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(error)?;
            decoder.set_limits(limits()).map_err(error)?;
            frames(decoder.into_frames())
        }
        Some("image/webp") => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(error)?;
            decoder.set_limits(limits()).map_err(error)?;
            if decoder.has_animation() { frames(decoder.into_frames()) } else { still(decoder) }
        }
        _ => Err("not a picture".into()),
    }
}

fn still(decoder: impl ImageDecoder) -> Result<Decoded, String> {
    let image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok((vec![Arc::new(ColorImage::from_rgba_unmultiplied(size, image.as_raw()))], vec![Duration::from_secs(1)]))
}

fn frames(frames: image::Frames) -> Result<Decoded, String> {
    let mut images = Vec::new();
    let mut durations = Vec::new();
    let mut total = 0;
    for frame in frames {
        let frame = match frame {
            Ok(frame) => frame,
            // A broken frame ends the animation; what decoded so far still plays.
            Err(error) if images.is_empty() => return Err(error.to_string()),
            Err(_) => break,
        };
        let delay: Duration = frame.delay().into();
        let buffer = frame.into_buffer();
        total += buffer.as_raw().len();
        if total > MAX_ANIMATION_BYTES && !images.is_empty() {
            break;
        }
        let size = [buffer.width() as usize, buffer.height() as usize];
        images.push(Arc::new(ColorImage::from_rgba_unmultiplied(size, buffer.as_raw())));
        // Like browsers, very short delays play at 10 fps instead of as fast as possible.
        durations.push(if delay < Duration::from_millis(11) { Duration::from_millis(100) } else { delay });
    }
    if images.is_empty() {
        return Err("empty animation".into());
    }
    Ok((images, durations))
}

#[cfg(test)]
mod tests {
    use crate::images::sniff;

    #[test]
    fn decodes_every_apng_frame() {
        let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/three-frames.png"));
        let (frames, durations) = crate::images::decode_animation(bytes).unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(durations.len(), 3);
        assert_eq!(frames[0].resolution(), [8, 8]);
    }

    #[test]
    fn sniffs_formats() {
        assert_eq!(sniff(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8"), Some("image/webp"));
        assert_eq!(sniff(b"hello"), None);
    }
}
