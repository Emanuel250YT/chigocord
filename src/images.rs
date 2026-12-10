//! Avatars, server icons, emojis and attachments: fetched once, then served from a disk cache so
//! the next launch paints them on the first frame.
//!
//! Memory stays small: a picture is kept in memory only as its texture once drawn (its file and
//! decoded pixels are dropped), an animation has one texture rewritten as it plays and is
//! decoded at the size it is drawn (a big GIF a frame at a time, as it plays), and whatever was
//! not drawn for `KEEP_UNUSED` leaves memory (the disk cache still has it).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use std::io::Cursor;
use std::time::{Duration, Instant};

use egui::load::{
    BytesLoadResult, BytesLoader, BytesPoll, ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint, SizedTexture,
    TextureLoadResult, TextureLoader, TexturePoll,
};
use egui::{ColorImage, FrameDurations, TextureHandle, TextureOptions, Vec2};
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
    entries: Arc<Mutex<HashMap<String, (Entry, Instant)>>>,
    runtime: tokio::runtime::Handle,
    http: reqwest::Client,
    dir: PathBuf,
    sweep: Sweep,
}

pub fn install(ctx: &egui::Context, runtime: tokio::runtime::Handle, http: reqwest::Client) {
    egui_extras::install_image_loaders(ctx);
    let dir = images_dir();
    let _ = std::fs::create_dir_all(&dir);
    ctx.add_bytes_loader(Arc::new(CachedHttpLoader { entries: Default::default(), runtime, http, dir, sweep: Sweep::default() }));
    ctx.add_image_loader(Arc::new(AnimationLoader::default()));
    ctx.add_texture_loader(Arc::new(TextureCache::default()));
}

fn images_dir() -> PathBuf {
    data_dir().join("images")
}

/// Where a picture's file is kept on disk.
fn cache_file(dir: &Path, uri: &str) -> PathBuf {
    let digest = Sha256::digest(uri.as_bytes());
    dir.join(digest.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// A picture's file as downloaded, and its format, from the disk cache (the copy in memory is
/// dropped once the picture is drawn).
pub fn stored(uri: &str) -> Option<(Vec<u8>, Option<&'static str>)> {
    let bytes = std::fs::read(cache_file(&images_dir(), uri)).ok()?;
    let mime = sniff(&bytes);
    Some((bytes, mime))
}

/// Pictures not drawn for this long leave memory; the disk cache keeps them.
const KEEP_UNUSED: Duration = Duration::from_secs(20);

/// Paces the look for unused pictures, which egui would otherwise run after every frame.
struct Sweep(Mutex<Instant>);

impl Default for Sweep {
    fn default() -> Self {
        Self(Mutex::new(Instant::now()))
    }
}

impl Sweep {
    fn due(&self) -> bool {
        let mut last = self.0.lock().expect("sweep lock");
        let due = last.elapsed() >= Duration::from_secs(2);
        if due {
            *last = Instant::now();
        }
        due
    }
}

/// Pictures bigger than this are not drawn inline (a link stays).
const MAX_DOWNLOAD: usize = 40 << 20;
/// Each decoded frame is at most this wide and tall; the same as the textures' limit
/// (`MAX_TEXTURE_SIDE`).
const MAX_SIDE: u32 = crate::ui::MAX_TEXTURE_SIDE as u32;
/// Decoded frames of one animation stop here; the rest is dropped and it loops early.
const MAX_ANIMATION_BYTES: usize = 64 << 20;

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
        match entries.get_mut(uri) {
            Some((Entry::Ready(bytes, mime), used)) => {
                *used = Instant::now();
                return Ok(BytesPoll::Ready {
                    size: None,
                    bytes: egui::load::Bytes::Shared(bytes.clone()),
                    mime: mime.map(str::to_owned),
                });
            }
            Some((Entry::Pending, _)) => return Ok(BytesPoll::Pending { size: None }),
            Some((Entry::Failed(error), _)) => return Err(LoadError::Loading(error.clone())),
            None => {}
        }
        entries.insert(uri.to_owned(), (Entry::Pending, Instant::now()));
        drop(entries);

        let uri = uri.to_owned();
        let file = cache_file(&self.dir, &uri);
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
            entries.lock().expect("image cache lock").insert(uri, (entry, Instant::now()));
            ctx.request_repaint();
        });
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.entries.lock().expect("image cache lock").remove(uri);
    }

    fn forget_all(&self) {
        // Downloads under way finish into the cache again; their entries stay.
        self.entries.lock().expect("image cache lock").retain(|_, (entry, _)| matches!(entry, Entry::Pending));
    }

    fn end_pass(&self, _: u64) {
        if self.sweep.due() {
            self.entries
                .lock()
                .expect("image cache lock")
                .retain(|_, (entry, used)| !matches!(entry, Entry::Ready(..)) || used.elapsed() < KEEP_UNUSED);
        }
    }

    fn byte_size(&self) -> usize {
        self.entries
            .lock()
            .expect("image cache lock")
            .values()
            .map(|(entry, _)| match entry {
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

/// Animations bigger than this at the size they are drawn (all their frames together) play a
/// frame at a time instead of being decoded whole. Only GIFs: they are the big ones in chats.
const PLAY_ABOVE: usize = 4 << 20;

/// A picture file in memory, for the decoders to read.
#[derive(Clone)]
struct Data(egui::load::Bytes);

impl AsRef<[u8]> for Data {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

enum Frames {
    /// Every frame, decoded up front.
    All(Arc<Vec<Arc<ColorImage>>>),
    /// A GIF decoded as it plays.
    Playing(Box<GifPlayer>),
}

impl Frames {
    fn frame(&mut self, index: usize) -> Result<Arc<ColorImage>, String> {
        match self {
            Frames::All(frames) => Ok(frames[index % frames.len()].clone()),
            Frames::Playing(player) => player.frame(index),
        }
    }

    fn byte_size(&self) -> usize {
        match self {
            Frames::All(frames) => frames.iter().map(|f| f.pixels().len() * 4).sum(),
            Frames::Playing(player) => player.byte_size(),
        }
    }
}

/// One decoded animation.
struct Animation {
    frames: Result<Frames, String>,
    /// The box its frames were scaled down to fit; `None` when they are at the file's own size.
    fit: Option<[u32; 2]>,
    used: Instant,
}

/// Every frame of an animated GIF, WebP or PNG (Discord's animated stickers), for the `uri#frame`
/// requests egui makes, scaled down to the size they are drawn at. It replaces egui's own GIF
/// and WebP loaders, which keep every frame at full size and have no limits: here a hostile file
/// can't take more than `MAX_ANIMATION_BYTES`.
#[derive(Default)]
pub struct AnimationLoader {
    cache: Mutex<HashMap<String, Animation>>,
    sweep: Sweep,
}

/// The box (in pixels) a picture is drawn in, from egui's size hint; `None` for its own size.
fn drawn_box(hint: SizeHint) -> Option<[u32; 2]> {
    match hint {
        SizeHint::Size { width, height, .. } => Some([width.max(1), height.max(1)]),
        SizeHint::Width(width) => Some([width.max(1), MAX_SIDE]),
        SizeHint::Height(height) => Some([MAX_SIDE, height.max(1)]),
        SizeHint::Scale(_) => None,
    }
}

/// Whether frames scaled to `have` look sharp drawn in `want` (a little enlarging is fine).
fn covers(have: Option<[u32; 2]>, want: Option<[u32; 2]>) -> bool {
    match (have, want) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(have), Some(want)) => have[0] * 5 >= want[0] * 4 && have[1] * 5 >= want[1] * 4,
    }
}

impl ImageLoader for AnimationLoader {
    fn id(&self) -> &str {
        egui::generate_loader_id!(AnimationLoader)
    }

    fn load(&self, ctx: &egui::Context, frame_uri: &str, hint: SizeHint) -> ImageLoadResult {
        let (uri, index) = egui::decode_animated_image_uri(frame_uri).map_err(|_| LoadError::NotSupported)?;
        let want = drawn_box(hint);
        let mut fit = want;
        if let Some(animation) = self.cache.lock().expect("animation cache lock").get_mut(uri) {
            match &mut animation.frames {
                Ok(frames) if covers(animation.fit, want) => {
                    animation.used = Instant::now();
                    return frames.frame(index).map(|image| ImagePoll::Ready { image }).map_err(LoadError::Loading);
                }
                Err(error) => return Err(LoadError::Loading(error.clone())),
                // Drawn bigger than decoded (the picture viewer): decode again, bigger.
                Ok(_) => fit = animation.fit.zip(want).map(|(have, want)| [have[0].max(want[0]), have[1].max(want[1])]),
            }
        }
        let bytes = match ctx.try_load_bytes(uri)? {
            BytesPoll::Ready { bytes, .. } => bytes,
            BytesPoll::Pending { size } => return Ok(ImagePoll::Pending { size }),
        };
        if !matches!(sniff(&bytes), Some("image/png" | "image/gif" | "image/webp")) {
            return Err(LoadError::NotSupported);
        }
        let (frames, fit) = match open_animation(Data(bytes), fit) {
            Ok((frames, durations, scaled)) => {
                ctx.data_mut(|data| *data.get_temp_mut_or_default(egui::Id::unique(uri)) = FrameDurations::new(durations));
                (Ok(frames), if scaled { fit } else { None })
            }
            Err(error) => (Err(error), None),
        };
        let mut animation = Animation { frames, fit, used: Instant::now() };
        let answer = match &mut animation.frames {
            Ok(frames) => frames.frame(index).map(|image| ImagePoll::Ready { image }).map_err(LoadError::Loading),
            Err(error) => Err(LoadError::Loading(error.clone())),
        };
        self.cache.lock().expect("animation cache lock").insert(uri.to_owned(), animation);
        answer
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().expect("animation cache lock").remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().expect("animation cache lock").clear();
    }

    fn end_pass(&self, _: u64) {
        if self.sweep.due() {
            self.cache.lock().expect("animation cache lock").retain(|_, animation| animation.used.elapsed() < KEEP_UNUSED);
        }
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .expect("animation cache lock")
            .values()
            .map(|a| a.frames.as_ref().map(Frames::byte_size).unwrap_or(0))
            .sum()
    }
}

/// A picture on the graphics card.
struct Uploaded {
    handle: TextureHandle,
    size: Vec2,
    /// The animation frame it shows; `None` for a still picture.
    frame: Option<usize>,
    used: Instant,
}

/// Textures for every picture, in place of egui's own cache, which keeps them all until the
/// end: here what was not drawn for `KEEP_UNUSED` is let go, an animation is one texture that
/// gets the next frame's pixels instead of one texture per frame, and a still picture's file and
/// pixels leave memory once it is on the graphics card.
#[derive(Default)]
pub struct TextureCache {
    textures: Mutex<HashMap<(String, TextureOptions), Uploaded>>,
    sweep: Sweep,
}

/// The picture a request is for, and the frame when it is one of an animation (`uri#3`).
fn picture_of(uri: &str) -> (&str, Option<usize>) {
    match egui::decode_animated_image_uri(uri) {
        Ok((picture, frame)) => (picture, Some(frame)),
        Err(_) => (uri, None),
    }
}

impl TextureLoader for TextureCache {
    fn id(&self) -> &str {
        egui::generate_loader_id!(TextureCache)
    }

    fn load(&self, ctx: &egui::Context, uri: &str, options: TextureOptions, hint: SizeHint) -> TextureLoadResult {
        let (picture, frame) = picture_of(uri);
        let key = (picture.to_owned(), options);
        if let Some(uploaded) = self.textures.lock().expect("texture cache lock").get_mut(&key)
            && uploaded.frame == frame
        {
            uploaded.used = Instant::now();
            return Ok(TexturePoll::Ready { texture: SizedTexture::new(uploaded.handle.id(), uploaded.size) });
        }
        let image = match ctx.try_load_image(uri, hint)? {
            ImagePoll::Pending { size } => return Ok(TexturePoll::Pending { size }),
            ImagePoll::Ready { image } => image,
        };
        let size = image.source_size();
        let mut textures = self.textures.lock().expect("texture cache lock");
        let id = match textures.get_mut(&key) {
            Some(uploaded) => {
                uploaded.handle.set(image, options);
                uploaded.frame = frame;
                uploaded.size = size;
                uploaded.used = Instant::now();
                uploaded.handle.id()
            }
            None => {
                let handle = ctx.load_texture(picture, image, options);
                let id = handle.id();
                textures.insert(key, Uploaded { handle, size, frame, used: Instant::now() });
                id
            }
        };
        drop(textures);
        if frame.is_none() {
            // On the graphics card now; the file and the decoded pixels are not needed again
            // unless the texture goes, and then they come back from the disk cache.
            let loaders = ctx.loaders();
            loaders.include.forget(uri);
            for loader in loaders.bytes.lock().iter() {
                loader.forget(uri);
            }
            for loader in loaders.image.lock().iter() {
                loader.forget(uri);
            }
        }
        Ok(TexturePoll::Ready { texture: SizedTexture::new(id, size) })
    }

    fn forget(&self, uri: &str) {
        let (picture, _) = picture_of(uri);
        self.textures.lock().expect("texture cache lock").retain(|(key, _), _| key != picture);
    }

    fn forget_all(&self) {
        self.textures.lock().expect("texture cache lock").clear();
    }

    fn end_pass(&self, _: u64) {
        if self.sweep.due() {
            self.textures.lock().expect("texture cache lock").retain(|_, uploaded| uploaded.used.elapsed() < KEEP_UNUSED);
        }
    }

    fn byte_size(&self) -> usize {
        self.textures.lock().expect("texture cache lock").values().map(|t| (t.size.x * t.size.y * 4.0) as usize).sum()
    }
}

/// How long a frame shows. Like browsers, very short delays play at 10 fps instead of as fast as
/// possible.
fn frame_delay(delay: Duration) -> Duration {
    if delay < Duration::from_millis(11) { Duration::from_millis(100) } else { delay }
}

/// An animation ready to play: big GIFs decode as they play, the rest is decoded whole. Also
/// returns the frame delays and whether the frames are scaled down.
fn open_animation(data: Data, fit: Option<[u32; 2]>) -> Result<(Frames, Vec<Duration>, bool), String> {
    if sniff(data.as_ref()) == Some("image/gif") {
        let (size, durations) = survey_gif(data.as_ref())?;
        let [width, height] = fitted(size, fit);
        if durations.len() * width as usize * height as usize * 4 > PLAY_ABOVE {
            let scaled = [width, height] != size;
            let player = GifPlayer::open(data, size, durations.len(), fit)?;
            return Ok((Frames::Playing(Box::new(player)), durations, scaled));
        }
    }
    let (frames, durations, scaled) = decode_animation(data.as_ref(), fit)?;
    Ok((Frames::All(Arc::new(frames)), durations, scaled))
}

/// A GIF's size and frame delays, read without decoding its pixels.
fn survey_gif(bytes: &[u8]) -> Result<([u32; 2], Vec<Duration>), String> {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    let mut decoder = options.read_info(bytes).map_err(|e| e.to_string())?;
    let size = [u32::from(decoder.width()), u32::from(decoder.height())];
    if size[0] > MAX_SIDE || size[1] > MAX_SIDE || size.contains(&0) {
        return Err("picture too large".into());
    }
    let mut durations = Vec::new();
    loop {
        match decoder.read_next_frame() {
            Ok(Some(frame)) => durations.push(frame_delay(Duration::from_millis(u64::from(frame.delay) * 10))),
            Ok(None) => break,
            // A broken frame ends the animation.
            Err(_) if !durations.is_empty() => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    if durations.is_empty() {
        return Err("empty animation".into());
    }
    Ok((size, durations))
}

fn gif_decoder(data: &Data) -> Result<gif::Decoder<Cursor<Data>>, String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.read_info(Cursor::new(data.clone())).map_err(|e| e.to_string())
}

/// A GIF decoded as it plays: in memory are its file, the frame on screen and the picture the
/// next frame is drawn over, instead of every frame.
struct GifPlayer {
    data: Data,
    decoder: gif::Decoder<Cursor<Data>>,
    size: [u32; 2],
    fit: Option<[u32; 2]>,
    /// What the next frame is drawn over: the frames so far, less what they disposed of.
    canvas: Vec<u8>,
    /// The number of the frame the decoder gives next.
    next: usize,
    count: usize,
    shown: Option<(usize, Arc<ColorImage>)>,
}

impl GifPlayer {
    fn open(data: Data, size: [u32; 2], count: usize, fit: Option<[u32; 2]>) -> Result<Self, String> {
        let decoder = gif_decoder(&data)?;
        let canvas = vec![0; size[0] as usize * size[1] as usize * 4];
        Ok(Self { data, decoder, size, fit, canvas, next: 0, count: count.max(1), shown: None })
    }

    fn rewind(&mut self) -> Result<(), String> {
        self.decoder = gif_decoder(&self.data)?;
        self.canvas.fill(0);
        self.next = 0;
        Ok(())
    }

    /// Frame `index` (wrapping around), decoding on from the last one; going back starts over.
    fn frame(&mut self, index: usize) -> Result<Arc<ColorImage>, String> {
        let mut index = index % self.count;
        if let Some((shown, image)) = &self.shown
            && *shown == index
        {
            return Ok(image.clone());
        }
        if index < self.next {
            self.rewind()?;
        }
        loop {
            match self.advance() {
                Ok(Some(pixels)) if self.next - 1 == index => {
                    let [width, height] = self.size;
                    let buffer = image::RgbaImage::from_raw(width, height, pixels).ok_or("broken frame")?;
                    let image = color_image(&shrink(buffer, self.fit).0);
                    self.shown = Some((index, image.clone()));
                    return Ok(image);
                }
                Ok(Some(_)) => {}
                // Fewer frames than counted, or a broken one: the animation loops there.
                Ok(None) | Err(_) if self.next > 0 => {
                    self.count = self.next;
                    index %= self.count;
                    self.rewind()?;
                }
                Ok(None) => return Err("empty animation".into()),
                Err(error) => return Err(error),
            }
        }
    }

    /// Draws the next frame over the canvas: the whole picture, or `None` past the last frame.
    /// The same blending as the `image` crate's GIF frames.
    fn advance(&mut self) -> Result<Option<Vec<u8>>, String> {
        let Some(frame) = self.decoder.read_next_frame().map_err(|e| e.to_string())? else { return Ok(None) };
        let width = self.size[0] as usize;
        let height = self.size[1] as usize;
        let (left, top) = (usize::from(frame.left), usize::from(frame.top));
        let (frame_width, frame_height) = (usize::from(frame.width), usize::from(frame.height));
        if frame.buffer.len() < frame_width * frame_height * 4 {
            return Err("broken frame".into());
        }
        let mut picture = self.canvas.clone();
        for y in 0..frame_height.min(height.saturating_sub(top)) {
            for x in 0..frame_width.min(width.saturating_sub(left)) {
                let source = &frame.buffer[(y * frame_width + x) * 4..][..4];
                let at = ((top + y) * width + left + x) * 4;
                if source[3] != 0 {
                    picture[at..at + 4].copy_from_slice(source);
                }
                match frame.dispose {
                    gif::DisposalMethod::Any | gif::DisposalMethod::Keep => self.canvas[at..at + 4].copy_from_slice(&picture[at..at + 4]),
                    gif::DisposalMethod::Background => self.canvas[at..at + 4].fill(0),
                    gif::DisposalMethod::Previous => {}
                }
            }
        }
        self.next += 1;
        Ok(Some(picture))
    }

    fn byte_size(&self) -> usize {
        self.data.as_ref().len() + self.canvas.len() + self.shown.as_ref().map_or(0, |(_, image)| image.pixels().len() * 4)
    }
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ANIMATION_BYTES as u64);
    limits
}

/// Frames, their delays, and whether they were scaled down to fit.
type Decoded = (Vec<Arc<ColorImage>>, Vec<Duration>, bool);

/// Frames and their delays, scaled down to fit in `fit`; a still picture comes back as one frame.
fn decode_animation(bytes: &[u8], fit: Option<[u32; 2]>) -> Result<Decoded, String> {
    let error = |e: image::ImageError| e.to_string();
    match sniff(bytes) {
        Some("image/png") => {
            let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits()).map_err(error)?;
            if decoder.is_apng().map_err(error)? {
                frames(decoder.apng().map_err(error)?.into_frames(), fit)
            } else {
                still(decoder, fit)
            }
        }
        Some("image/gif") => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(error)?;
            decoder.set_limits(limits()).map_err(error)?;
            frames(decoder.into_frames(), fit)
        }
        Some("image/webp") => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(error)?;
            decoder.set_limits(limits()).map_err(error)?;
            if decoder.has_animation() { frames(decoder.into_frames(), fit) } else { still(decoder, fit) }
        }
        _ => Err("not a picture".into()),
    }
}

/// A picture's size scaled down (never up) to fit in `fit`.
fn fitted(size: [u32; 2], fit: Option<[u32; 2]>) -> [u32; 2] {
    let Some([width, height]) = fit else { return size };
    let scale = (width as f32 / size[0] as f32).min(height as f32 / size[1] as f32);
    if scale >= 1.0 {
        return size;
    }
    [((size[0] as f32 * scale).round() as u32).max(1), ((size[1] as f32 * scale).round() as u32).max(1)]
}

/// The picture, scaled down (never up) to fit in `fit`; `true` when it was scaled.
fn shrink(buffer: image::RgbaImage, fit: Option<[u32; 2]>) -> (image::RgbaImage, bool) {
    let [w, h] = fitted([buffer.width(), buffer.height()], fit);
    if [w, h] == [buffer.width(), buffer.height()] {
        return (buffer, false);
    }
    (image::imageops::resize(&buffer, w, h, image::imageops::FilterType::Triangle), true)
}

fn color_image(buffer: &image::RgbaImage) -> Arc<ColorImage> {
    Arc::new(ColorImage::from_rgba_unmultiplied([buffer.width() as usize, buffer.height() as usize], buffer.as_raw()))
}

fn still(decoder: impl ImageDecoder, fit: Option<[u32; 2]>) -> Result<Decoded, String> {
    let image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?.to_rgba8();
    let (image, scaled) = shrink(image, fit);
    Ok((vec![color_image(&image)], vec![Duration::from_secs(1)], scaled))
}

fn frames(frames: image::Frames, fit: Option<[u32; 2]>) -> Result<Decoded, String> {
    let mut images = Vec::new();
    let mut durations = Vec::new();
    let mut total = 0;
    let mut scaled = false;
    for frame in frames {
        let frame = match frame {
            Ok(frame) => frame,
            // A broken frame ends the animation; what decoded so far still plays.
            Err(error) if images.is_empty() => return Err(error.to_string()),
            Err(_) => break,
        };
        let delay: Duration = frame.delay().into();
        let (buffer, shrunk) = shrink(frame.into_buffer(), fit);
        scaled |= shrunk;
        total += buffer.as_raw().len();
        if total > MAX_ANIMATION_BYTES && !images.is_empty() {
            break;
        }
        images.push(color_image(&buffer));
        durations.push(frame_delay(delay));
    }
    if images.is_empty() {
        return Err("empty animation".into());
    }
    Ok((images, durations, scaled))
}

#[cfg(test)]
mod tests {
    use crate::images::sniff;

    #[test]
    fn decodes_every_apng_frame() {
        let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/three-frames.png"));
        let (frames, durations, scaled) = crate::images::decode_animation(bytes, None).unwrap();
        assert!(!scaled);
        assert_eq!(frames.len(), 3);
        assert_eq!(durations.len(), 3);
        assert_eq!(frames[0].resolution(), [8, 8]);
    }

    #[test]
    fn animations_are_decoded_at_the_size_they_are_drawn() {
        let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/three-frames.png"));
        let (frames, _, scaled) = crate::images::decode_animation(bytes, Some([4, 4])).unwrap();
        assert!(scaled);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[2].resolution(), [4, 4]);
        let (frames, _, scaled) = crate::images::decode_animation(bytes, Some([100, 60])).unwrap();
        assert!(!scaled, "never enlarged");
        assert_eq!(frames[0].resolution(), [8, 8]);
    }

    #[test]
    fn drawing_much_bigger_decodes_again() {
        use crate::images::covers;
        assert!(covers(None, Some([900, 900])), "already at its own size");
        assert!(covers(Some([300, 300]), Some([320, 320])), "a little enlarging is fine");
        assert!(!covers(Some([300, 300]), Some([900, 600])));
        assert!(!covers(Some([300, 300]), None));
    }

    /// An 8×8 GIF whose frames cover parts of it, with transparency and every disposal method.
    fn layered_gif() -> Vec<u8> {
        use gif::{DisposalMethod, Encoder, Frame};
        let mut palette = vec![255, 0, 0, 0, 0, 255, 0, 255, 0, 255, 255, 255];
        palette.resize(8 * 3, 0);
        let mut bytes = Vec::new();
        {
            let mut encoder = Encoder::new(&mut bytes, 8, 8, &palette).unwrap();
            let layers: [(u16, u16, u16, u8, DisposalMethod); 4] = [
                (0, 0, 8, 0, DisposalMethod::Keep),
                (2, 2, 4, 1, DisposalMethod::Background),
                (0, 0, 2, 2, DisposalMethod::Previous),
                (5, 5, 3, 3, DisposalMethod::Keep),
            ];
            for (left, top, side, color, dispose) in layers {
                // Past the first frame every third pixel is see-through (index 4).
                let pixels: Vec<u8> =
                    (0..side * side).map(|i| if color != 0 && i % 3 == 0 { 4 } else { color }).collect();
                let frame = Frame {
                    left,
                    top,
                    width: side,
                    height: side,
                    dispose,
                    delay: 5,
                    transparent: (color != 0).then_some(4),
                    buffer: std::borrow::Cow::Owned(pixels),
                    ..Frame::default()
                };
                encoder.write_frame(&frame).unwrap();
            }
        }
        bytes
    }

    fn played(bytes: &[u8], order: &[usize]) -> Vec<std::sync::Arc<egui::ColorImage>> {
        let data = crate::images::Data(egui::load::Bytes::Shared(bytes.into()));
        let (size, durations) = crate::images::survey_gif(bytes).unwrap();
        let mut player = crate::images::GifPlayer::open(data, size, durations.len(), None).unwrap();
        order.iter().map(|i| player.frame(*i).unwrap()).collect()
    }

    #[test]
    fn gifs_played_a_frame_at_a_time_match_decoding_them_whole() {
        for bytes in [layered_gif(), crate::LOGO_GIF.to_vec()] {
            let (whole, durations, _) = crate::images::decode_animation(&bytes, None).unwrap();
            let in_order: Vec<usize> = (0..whole.len()).collect();
            assert_eq!(played(&bytes, &in_order), whole);
            let (_, surveyed) = crate::images::survey_gif(&bytes).unwrap();
            assert_eq!(surveyed, durations);
        }
    }

    #[test]
    fn a_playing_gif_can_jump_back_and_wrap_around() {
        let bytes = layered_gif();
        let (whole, _, _) = crate::images::decode_animation(&bytes, None).unwrap();
        let shown = played(&bytes, &[2, 0, 3, 3, 1, 5]);
        let expected: Vec<_> = [2, 0, 3, 3, 1, 1].iter().map(|i| whole[*i].clone()).collect();
        assert_eq!(shown, expected);
    }

    #[test]
    fn only_big_gifs_play_a_frame_at_a_time() {
        use crate::images::{Data, Frames, open_animation};
        let small = Data(egui::load::Bytes::Shared(layered_gif().into()));
        assert!(matches!(open_animation(small, None).unwrap().0, Frames::All(_)));
        // 40 frames of 400×300 are about 19 MB decoded.
        let palette = [0, 0, 0, 255, 255, 255];
        let mut bytes = Vec::new();
        {
            let mut encoder = gif::Encoder::new(&mut bytes, 400, 300, &palette).unwrap();
            for i in 0..40u8 {
                let pixels = vec![i % 2; 400 * 300];
                let frame = gif::Frame { width: 400, height: 300, buffer: std::borrow::Cow::Owned(pixels), ..Default::default() };
                encoder.write_frame(&frame).unwrap();
            }
        }
        let big = Data(egui::load::Bytes::Shared(bytes.into()));
        let (frames, durations, scaled) = open_animation(big.clone(), None).unwrap();
        assert!(matches!(frames, Frames::Playing(_)));
        assert_eq!(durations.len(), 40);
        assert!(!scaled);
        // Drawn small it fits in memory whole.
        assert!(matches!(open_animation(big, Some([40, 30])).unwrap().0, Frames::All(_)));
    }

    #[test]
    fn sniffs_formats() {
        assert_eq!(sniff(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8"), Some("image/webp"));
        assert_eq!(sniff(b"hello"), None);
    }
}
