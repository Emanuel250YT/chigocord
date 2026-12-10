//! Avatars, server icons, emojis and attachments: fetched once, then served from a disk cache so
//! the next launch paints them on the first frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use std::io::Cursor;
use std::time::Duration;

use egui::load::{BytesLoadResult, BytesLoader, BytesPoll, ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use egui::{ColorImage, FrameDurations};
use image::AnimationDecoder;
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
    ctx.add_image_loader(Arc::new(ApngLoader::default()));
}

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
        if !uri.starts_with("https://") {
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
    let response = http
        .get(target)
        .header(reqwest::header::USER_AGENT, user_agent())
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    response.bytes().await.map(|b| b.to_vec()).map_err(|e| e.without_url().to_string())
}

type Frames = Arc<Vec<Arc<ColorImage>>>;

/// Every frame of an animated PNG (Discord's animated stickers). egui only animates GIF and WebP
/// itself; this loader takes the same `uri#frame` requests for PNG bytes.
#[derive(Default)]
pub struct ApngLoader {
    cache: Mutex<HashMap<String, Result<Frames, String>>>,
}

impl ImageLoader for ApngLoader {
    fn id(&self) -> &str {
        egui::generate_loader_id!(ApngLoader)
    }

    fn load(&self, ctx: &egui::Context, frame_uri: &str, _: SizeHint) -> ImageLoadResult {
        let (uri, index) = egui::decode_animated_image_uri(frame_uri).map_err(|_| LoadError::NotSupported)?;
        if let Some(entry) = self.cache.lock().expect("apng cache lock").get(uri) {
            return match entry {
                Ok(frames) => Ok(ImagePoll::Ready { image: frames[index % frames.len()].clone() }),
                Err(error) => Err(LoadError::Loading(error.clone())),
            };
        }
        let bytes = match ctx.try_load_bytes(uri)? {
            BytesPoll::Ready { bytes, .. } => bytes,
            BytesPoll::Pending { size } => return Ok(ImagePoll::Pending { size }),
        };
        if !bytes.starts_with(b"\x89PNG") {
            return Err(LoadError::NotSupported);
        }
        let entry: Result<Frames, String> = decode_apng(&bytes).map(|(frames, durations)| {
            ctx.data_mut(|data| *data.get_temp_mut_or_default(egui::Id::unique(uri)) = FrameDurations::new(durations));
            Arc::new(frames)
        });
        let answer = match &entry {
            Ok(frames) => Ok(ImagePoll::Ready { image: frames[index % frames.len()].clone() }),
            Err(error) => Err(LoadError::Loading(error.clone())),
        };
        self.cache.lock().expect("apng cache lock").insert(uri.to_owned(), entry);
        answer
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().expect("apng cache lock").remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().expect("apng cache lock").clear();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .expect("apng cache lock")
            .values()
            .map(|entry| entry.as_ref().map(|frames| frames.iter().map(|f| f.pixels().len() * 4).sum()).unwrap_or(0))
            .sum()
    }
}

/// Frames and their delays; a plain PNG comes back as one frame.
fn decode_apng(bytes: &[u8]) -> Result<(Vec<Arc<ColorImage>>, Vec<Duration>), String> {
    let decoder = image::codecs::png::PngDecoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    if !decoder.is_apng().map_err(|e| e.to_string())? {
        let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?.to_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        return Ok((vec![Arc::new(ColorImage::from_rgba_unmultiplied(size, image.as_raw()))], vec![Duration::from_secs(1)]));
    }
    let mut frames = Vec::new();
    let mut durations = Vec::new();
    for frame in decoder.apng().map_err(|e| e.to_string())?.into_frames() {
        let frame = frame.map_err(|e| e.to_string())?;
        let delay: Duration = frame.delay().into();
        let buffer = frame.into_buffer();
        let size = [buffer.width() as usize, buffer.height() as usize];
        frames.push(Arc::new(ColorImage::from_rgba_unmultiplied(size, buffer.as_raw())));
        // Like browsers, very short delays play at 10 fps instead of as fast as possible.
        durations.push(if delay < Duration::from_millis(11) { Duration::from_millis(100) } else { delay });
    }
    if frames.is_empty() {
        return Err("empty animation".into());
    }
    Ok((frames, durations))
}

#[cfg(test)]
mod tests {
    use crate::images::sniff;

    #[test]
    fn decodes_every_apng_frame() {
        let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/three-frames.png"));
        let (frames, durations) = crate::images::decode_apng(bytes).unwrap();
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
