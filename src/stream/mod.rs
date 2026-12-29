//! Screen sharing ("Go Live"): the chosen monitors are captured, put together into one picture,
//! encoded to H.264 by the graphics card (NVIDIA NVENC, AMD AMF, Intel Quick Sync) or the CPU, and
//! sent over a stream connection of their own. Discord allows one stream per person, so several
//! monitors share the same video.

pub mod capture;
mod connection;
pub mod cameras;
mod decoder;
pub mod encoder;
mod incoming;
mod rate;
mod receive;
mod rtp;
pub mod watch;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use crate::discord::gateway::GatewayCommand;
use crate::discord::model::Id;
use crate::stream::capture::{Capturer, Monitor};
use crate::stream::connection::{Frame, Target, Video};
use crate::stream::encoder::{Choice, Encoder};
use crate::stream::rtp::{NAL_IDR, NAL_PPS, NAL_SPS, annex_b, nal_type, nal_units};
use crate::stream::watch::WatchEvent;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    #[default]
    P720,
    P1080,
    P1080Smooth,
    P1440Smooth,
}

impl Quality {
    pub const ALL: [Quality; 4] = [Quality::P720, Quality::P1080, Quality::P1080Smooth, Quality::P1440Smooth];

    pub fn label(self) -> &'static str {
        match self {
            Quality::P720 => t!("720p · 30 fps"),
            Quality::P1080 => t!("1080p · 30 fps"),
            Quality::P1080Smooth => t!("1080p · 60 fps"),
            Quality::P1440Smooth => t!("1440p · 60 fps"),
        }
    }

    /// The largest picture; several monitors are scaled together to fit inside it.
    pub fn size(self) -> (u32, u32) {
        match self {
            Quality::P720 => (1280, 720),
            Quality::P1080 | Quality::P1080Smooth => (1920, 1080),
            Quality::P1440Smooth => (2560, 1440),
        }
    }

    pub fn fps(self) -> u32 {
        match self {
            Quality::P720 | Quality::P1080 => 30,
            Quality::P1080Smooth | Quality::P1440Smooth => 60,
        }
    }

    pub fn bitrate(self) -> u32 {
        match self {
            Quality::P720 => 2_500_000,
            Quality::P1080 => 4_500_000,
            Quality::P1080Smooth => 7_000_000,
            Quality::P1440Smooth => 10_000_000,
        }
    }

    /// Discord limits streams above 720p 30 fps to Nitro subscribers.
    pub fn needs_nitro(self) -> bool {
        self != Quality::P720
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub monitors: Vec<Monitor>,
    pub quality: Quality,
    pub encoder: Choice,
    /// Where the capture thread leaves small copies of the picture for the person's own screen.
    pub preview: Arc<Preview>,
}

/// A copy of what is being streamed, so the person sees it in the app: as big as the app draws
/// it, 30 a second when big and 10 when small, and none while nothing shows it.
#[derive(Default)]
pub struct Preview {
    frame: Mutex<Option<Arc<PreviewFrame>>>,
    /// How wide (pixels) the app draws it, and when it last said so.
    asked: Mutex<Option<Asked>>,
}

#[derive(Clone)]
pub struct PreviewFrame {
    /// Grows with every new picture.
    pub serial: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(t!("Preview"))
    }
}

impl PartialEq for Preview {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Preview {
    /// The newest picture, when it is newer than `seen`.
    pub fn newer_than(&self, seen: u64) -> Option<Arc<PreviewFrame>> {
        self.frame.lock().ok()?.as_ref().filter(|f| f.serial > seen).cloned()
    }

    pub fn put(&self, width: u32, height: u32, rgba: Vec<u8>) {
        if let Ok(mut frame) = self.frame.lock() {
            let serial = frame.as_ref().map_or(1, |f| f.serial + 1);
            *frame = Some(Arc::new(PreviewFrame { serial, width, height, rgba }));
        }
    }

    /// The app draws the preview `width` pixels wide this frame (the widest place wins).
    pub fn want(&self, width: u32) {
        let now = Instant::now();
        if let Ok(mut asked) = self.asked.lock() {
            *asked = Some(match *asked {
                Some(before) if now.duration_since(before.window) < ASK_WINDOW => Asked { widest: before.widest.max(width), at: now, ..before },
                // A new window: the last one's widest still counts until this one ends.
                Some(before) if now.duration_since(before.window) < ASK_WINDOW * 2 => Asked { widest: width, before: before.widest, window: now, at: now },
                _ => Asked { widest: width, before: 0, window: now, at: now },
            });
        }
    }

    /// How often a new preview comes: 30 a second when it is drawn big, else 10.
    pub fn interval(&self) -> Duration {
        match self.wanted() {
            Some(width) if width >= PREVIEW_BIG => Duration::from_millis(33),
            _ => Duration::from_millis(100),
        }
    }

    /// How wide (pixels) to make pictures, within what is ever made; `None` once nothing has
    /// drawn one for a second.
    pub fn wanted_width(&self) -> Option<u32> {
        self.wanted().map(|width| width.clamp(PREVIEW_NARROWEST, PREVIEW_WIDEST))
    }

    /// How wide to make previews; `None` once nothing has drawn one for a second.
    fn wanted(&self) -> Option<u32> {
        let asked = (*self.asked.lock().ok()?)?;
        (asked.at.elapsed() < Duration::from_secs(1)).then_some(asked.widest.max(asked.before))
    }

    /// Lets go of the last picture (nothing shows it any more).
    fn clear(&self) {
        if let Ok(mut frame) = self.frame.lock()
            && let Some(old) = frame.take()
        {
            *frame = Some(Arc::new(PreviewFrame { serial: old.serial, width: 0, height: 0, rgba: Vec::new() }));
        }
    }
}

/// Views ask for pictures every frame; the widest ask of a window this long counts.
const ASK_WINDOW: Duration = Duration::from_millis(100);

/// The asks for pictures: the widest of the current window and of the one before.
#[derive(Clone, Copy)]
struct Asked {
    widest: u32,
    before: u32,
    window: Instant,
    at: Instant,
}

/// The narrowest and widest previews made.
const PREVIEW_NARROWEST: u32 = 160;
const PREVIEW_WIDEST: u32 = 2560;
/// Wider than this, the preview is big on screen and comes 30 times a second instead of 10.
const PREVIEW_BIG: u32 = 400;
/// Asking for pictures this wide (pixels) makes them come 30 times a second.
pub const SMOOTH: u32 = PREVIEW_BIG;

/// An NV12 picture (BT.601, limited range, as the encoder gets it) scaled down to at most
/// `max_width` wide, as RGBA. Shrinking averages four samples per pixel, so small text stays
/// readable instead of breaking into stray pixels.
pub fn thumbnail(nv12: &[u8], width: u32, height: u32, max_width: u32) -> (u32, u32, Vec<u8>) {
    let scale = (width as f32 / max_width as f32).max(1.0);
    let (out_w, out_h) = (((width as f32 / scale) as u32).max(1), ((height as f32 / scale) as u32).max(1));
    let (w, h) = (width as usize, height as usize);
    let chroma = &nv12[w * h..];
    // Four luma samples a quarter of a pixel's footprint around its center; one when not shrinking.
    let spread = if scale > 1.01 { scale / 4.0 } else { 0.0 };
    let at = |v: f32, most: usize| (v.max(0.0) as usize).min(most - 1);
    let mut rgba = Vec::with_capacity(out_w as usize * out_h as usize * 4);
    for ty in 0..out_h {
        let cy = (ty as f32 + 0.5) * scale;
        let y = at(cy, h);
        let (y0, y1) = (at(cy - spread, h), at(cy + spread, h));
        for tx in 0..out_w {
            let cx = (tx as f32 + 0.5) * scale;
            let x = at(cx, w);
            let luma = if spread > 0.0 {
                let (x0, x1) = (at(cx - spread, w), at(cx + spread, w));
                let sum = u32::from(nv12[y0 * w + x0]) + u32::from(nv12[y0 * w + x1]) + u32::from(nv12[y1 * w + x0]) + u32::from(nv12[y1 * w + x1]);
                sum as f32 / 4.0
            } else {
                f32::from(nv12[y * w + x])
            };
            let luma = 1.164 * (luma - 16.0);
            let at = (y / 2) * w + (x / 2) * 2;
            let (u, v) = (f32::from(chroma[at]) - 128.0, f32::from(chroma[at + 1]) - 128.0);
            let channel = |value: f32| value.round().clamp(0.0, 255.0) as u8;
            rgba.extend_from_slice(&[
                channel(luma + 1.596 * v),
                channel(luma - 0.392 * u - 0.813 * v),
                channel(luma + 2.017 * u),
                255,
            ]);
        }
    }
    (out_w, out_h, rgba)
}

#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// Discord was asked for a stream; its server is on the way.
    Starting,
    Live { encoder: String, hardware: bool, width: u32, height: u32, fps: u32 },
    /// The stream is over; `Some` says why when it was not the person's choice.
    Ended(Option<String>),
}

/// Stream details from the main gateway (the account's own stream and the one it watches), and
/// the stream tasks' own reports.
#[derive(Clone, Debug)]
pub enum Update {
    Created { key: String, server_id: String },
    Server { key: String, endpoint: String, token: String },
    Deleted { key: String, reason: Option<String> },
    /// The stream task stopped by itself (`generation` tells which run).
    Failed { generation: u64, reason: Option<String> },
    /// The watching task stopped by itself.
    WatchFailed { generation: u64, reason: Option<String> },
}

/// Discord's name for a stream: where it is and whose.
pub fn key(guild: Option<Id>, channel: Id, me: Id) -> String {
    match guild {
        Some(guild) => format!("guild:{guild}:{channel}:{me}"),
        None => format!("call:{channel}:{me}"),
    }
}

fn reason_text(reason: &str) -> String {
    match reason {
        "user_requested" => t!("The stream ended.").into(),
        "stream_full" => t!("The stream is full.").into(),
        "unauthorized" => t!("You are not allowed to stream here.").into(),
        "" => t!("Discord ended the stream.").into(),
        other => t!("Discord ended the stream ({other}).", other = other),
    }
}

struct Running {
    stop: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

impl Running {
    fn halt(self) {
        self.stop.store(true, Ordering::Relaxed);
        self.notify.notify_one();
    }
}

struct Active {
    key: String,
    me: Id,
    session_id: String,
    request: Request,
    server_id: Option<String>,
    server: Option<(String, String)>,
    running: Option<Running>,
}

/// Joins the main gateway's side of a stream with the stream connection. Lives in the session task.
pub struct Link {
    active: Option<Active>,
    /// Bumped on every run, so reports from an ended one are dropped.
    generation: Arc<AtomicU64>,
    events: UnboundedSender<StreamEvent>,
    report: Arc<dyn Fn(Update) + Send + Sync>,
}

impl Link {
    pub fn new(events: UnboundedSender<StreamEvent>, report: impl Fn(Update) + Send + Sync + 'static) -> Self {
        Self { active: None, generation: Arc::default(), events, report: Arc::new(report) }
    }

    pub fn active(&self) -> bool {
        self.active.is_some()
    }

    /// Asks Discord for a stream in the call the account is in.
    pub fn start(&mut self, guild: Option<Id>, channel: Id, me: Id, session_id: String, request: Request) -> Vec<GatewayCommand> {
        let mut commands: Vec<GatewayCommand> = self.end(None, false).into_iter().collect();
        let key = key(guild, channel, me);
        self.active = Some(Active { key: key.clone(), me, session_id, request, server_id: None, server: None, running: None });
        let _ = self.events.send(StreamEvent::Starting);
        commands.push(GatewayCommand::StreamCreate { guild, channel });
        commands.push(GatewayCommand::StreamSetPaused { key, paused: false });
        commands
    }

    pub fn stop(&mut self) -> Option<GatewayCommand> {
        self.end(None, true)
    }

    /// Ends the stream; `tell` sends Discord the delete (not needed when Discord ended it).
    fn end(&mut self, reason: Option<String>, tell: bool) -> Option<GatewayCommand> {
        let active = self.active.take()?;
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(running) = active.running {
            running.halt();
        }
        let _ = self.events.send(StreamEvent::Ended(reason));
        tell.then_some(GatewayCommand::StreamDelete { key: active.key })
    }

    pub fn update(&mut self, update: Update) -> Option<GatewayCommand> {
        let active = self.active.as_mut()?;
        match update {
            Update::Created { key, server_id } if key == active.key => {
                active.server_id = Some(server_id);
                self.launch();
            }
            Update::Server { key, endpoint, token } if key == active.key => {
                // Discord repeats the server after STREAM_SET_PAUSED; the same one changes nothing.
                let same = active.server.as_ref() == Some(&(endpoint.clone(), token.clone()));
                if !(same && active.running.is_some()) {
                    active.server = Some((endpoint, token));
                    self.launch();
                }
            }
            Update::Deleted { key, reason } if key == active.key => {
                return self.end(Some(reason_text(reason.as_deref().unwrap_or_default())), false);
            }
            Update::Failed { generation, reason } if generation == self.generation.load(Ordering::SeqCst) => {
                return self.end(reason, true);
            }
            _ => {}
        }
        None
    }

    /// Starts (or restarts, when Discord moved the stream) the capture and the connection once
    /// both the stream's server id and its address are known.
    fn launch(&mut self) {
        let Some(active) = self.active.as_mut() else { return };
        let (Some(server_id), Some((endpoint, token))) = (active.server_id.clone(), active.server.clone()) else { return };
        if let Some(running) = active.running.take() {
            running.halt();
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let target = Target { endpoint, token, server_id, session_id: active.session_id.clone(), me: active.me };
        let stop = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(tokio::sync::Notify::new());
        active.running = Some(Running { stop: stop.clone(), notify: notify.clone() });

        let keyframe = Arc::new(AtomicBool::new(true));
        // The server's loss reports, from the connection to the encoder (see `connection::Loss`).
        let loss = Arc::new(AtomicU32::new(0));
        let failure = Arc::new(Mutex::new(None::<String>));
        let (frames_tx, frames_rx) = tokio::sync::mpsc::channel(3);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        {
            let (request, keyframe, loss, stop, failure) = (active.request.clone(), keyframe.clone(), loss.clone(), stop.clone(), failure.clone());
            std::thread::Builder::new()
                .name("stream-encoder".into())
                .spawn(move || produce(request, frames_tx, keyframe, loss, stop, failure, started_tx))
                .ok();
        }

        let (events, report, current) = (self.events.clone(), self.report.clone(), self.generation.clone());
        tokio::spawn(async move {
            let started = match started_rx.await {
                Ok(Ok(started)) => started,
                Ok(Err(error)) => {
                    report(Update::Failed { generation, reason: Some(error) });
                    return;
                }
                Err(_) => return,
            };
            let video = Video { width: started.width, height: started.height, fps: started.fps, bitrate: started.bitrate };
            let live = {
                let (events, current) = (events.clone(), current.clone());
                move || {
                    if current.load(Ordering::SeqCst) == generation {
                        let _ = events.send(StreamEvent::Live {
                            encoder: started.name,
                            hardware: started.hardware,
                            width: started.width,
                            height: started.height,
                            fps: started.fps,
                        });
                    }
                }
            };
            let result = connection::run(target, video, frames_rx, keyframe, loss, notify, live).await;
            stop.store(true, Ordering::Relaxed);
            let reason = match result {
                Err(error) => {
                    crate::cache::debug_log(&format!("stream: {error:#}"));
                    Some(error.to_string())
                }
                Ok(()) => failure.lock().ok().and_then(|f| f.clone()),
            };
            // Asked to stop: nothing to report.
            if current.load(Ordering::SeqCst) == generation {
                report(Update::Failed { generation, reason: Some(reason.unwrap_or_else(|| t!("The stream stopped.").into())) });
            }
        });
    }
}

struct Watching {
    key: String,
    /// The call the stream is in: leaving it ends watching.
    channel: Id,
    streamer: Id,
    me: Id,
    session_id: String,
    preview: Arc<Preview>,
    server_id: Option<String>,
    server: Option<(String, String)>,
    stop: Option<Arc<tokio::sync::Notify>>,
}

/// Joins the main gateway's side of watching someone's stream with the viewer connection. One
/// stream is watched at a time. Lives in the session task.
pub struct Watcher {
    watching: Option<Watching>,
    generation: Arc<AtomicU64>,
    events: UnboundedSender<WatchEvent>,
    report: Arc<dyn Fn(Update) + Send + Sync>,
    /// Where the stream's sound goes: the streamer and a piece of stereo at 48 kHz.
    sound: Arc<dyn Fn(Id, Vec<f32>) + Send + Sync>,
}

impl Watcher {
    pub fn new(
        events: UnboundedSender<WatchEvent>,
        report: impl Fn(Update) + Send + Sync + 'static,
        sound: impl Fn(Id, Vec<f32>) + Send + Sync + 'static,
    ) -> Self {
        Self { watching: None, generation: Arc::default(), events, report: Arc::new(report), sound: Arc::new(sound) }
    }

    /// Asks Discord to watch `streamer`'s stream in the call in `channel`; pictures go to
    /// `preview`.
    pub fn start(&mut self, guild: Option<Id>, channel: Id, streamer: Id, me: Id, session_id: String, preview: Arc<Preview>) -> Vec<GatewayCommand> {
        let mut commands: Vec<GatewayCommand> = self.end(None, true).into_iter().collect();
        let key = key(guild, channel, streamer);
        self.watching = Some(Watching { key: key.clone(), channel, streamer, me, session_id, preview, server_id: None, server: None, stop: None });
        commands.push(GatewayCommand::StreamWatch { key });
        commands
    }

    pub fn stop(&mut self) -> Option<GatewayCommand> {
        self.end(None, true)
    }

    /// The call of the stream being watched.
    pub fn channel(&self) -> Option<Id> {
        self.watching.as_ref().map(|w| w.channel)
    }

    fn end(&mut self, reason: Option<String>, tell: bool) -> Option<GatewayCommand> {
        let watching = self.watching.take()?;
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(stop) = watching.stop {
            stop.notify_one();
        }
        let _ = self.events.send(WatchEvent::Ended(reason));
        tell.then_some(GatewayCommand::StreamDelete { key: watching.key })
    }

    pub fn update(&mut self, update: Update) -> Option<GatewayCommand> {
        let watching = self.watching.as_mut()?;
        match update {
            Update::Created { key, server_id } if key == watching.key && watching.server_id.as_ref() != Some(&server_id) => {
                watching.server_id = Some(server_id);
                self.launch();
            }
            Update::Server { key, endpoint, token } if key == watching.key => {
                let same = watching.server.as_ref() == Some(&(endpoint.clone(), token.clone()));
                if !(same && watching.stop.is_some()) {
                    watching.server = Some((endpoint, token));
                    self.launch();
                }
            }
            Update::Deleted { key, reason } if key == watching.key => {
                let reason = match reason.as_deref() {
                    None | Some("user_requested") => t!("The stream ended.").to_owned(),
                    Some(other) => reason_text(other),
                };
                return self.end(Some(reason), false);
            }
            Update::WatchFailed { generation, reason } if generation == self.generation.load(Ordering::SeqCst) => {
                return self.end(reason, true);
            }
            _ => {}
        }
        None
    }

    /// Connects (again, when Discord moved the stream) once the server id and address are known.
    fn launch(&mut self) {
        let Some(watching) = self.watching.as_mut() else { return };
        let (Some(server_id), Some((endpoint, token))) = (watching.server_id.clone(), watching.server.clone()) else { return };
        if let Some(stop) = watching.stop.take() {
            stop.notify_one();
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let target = Target { endpoint, token, server_id, session_id: watching.session_id.clone(), me: watching.me };
        let stop = Arc::new(tokio::sync::Notify::new());
        watching.stop = Some(stop.clone());
        let (streamer, preview) = (watching.streamer, watching.preview.clone());
        let (events, report, current, sound) = (self.events.clone(), self.report.clone(), self.generation.clone(), self.sound.clone());
        tokio::spawn(async move {
            let forward = {
                let current = current.clone();
                move |event| {
                    if current.load(Ordering::SeqCst) == generation {
                        let _ = events.send(event);
                    }
                }
            };
            let sound = move |stereo| sound(streamer, stereo);
            let result = watch::run(target, streamer, preview, stop, forward, sound).await;
            // Asked to stop: nothing to report.
            if current.load(Ordering::SeqCst) == generation {
                let reason = match result {
                    Err(error) => {
                        crate::cache::debug_log(&format!("watch: {error:#}"));
                        error.to_string()
                    }
                    Ok(()) => t!("The stream stopped.").into(),
                };
                report(Update::WatchFailed { generation, reason: Some(reason) });
            }
        });
    }
}

struct Started {
    name: String,
    hardware: bool,
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
}

/// The parameter sets (SPS and PPS) last seen, put in front of keyframes that come without them,
/// so someone who starts watching at any keyframe can decode.
#[derive(Default)]
struct ParameterSets {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl ParameterSets {
    fn learn(&mut self, stream: &[u8]) {
        for unit in nal_units(stream) {
            match nal_type(unit) {
                NAL_SPS => self.sps = Some(unit.to_vec()),
                NAL_PPS => self.pps = Some(unit.to_vec()),
                _ => {}
            }
        }
    }

    fn complete(&mut self, access_unit: Vec<u8>) -> Vec<u8> {
        self.learn(&access_unit);
        let units = nal_units(&access_unit);
        let keyframe = units.iter().any(|u| nal_type(u) == NAL_IDR);
        let has_sets = units.iter().any(|u| nal_type(u) == NAL_SPS);
        match (&self.sps, &self.pps) {
            (Some(sps), Some(pps)) if keyframe && !has_sets => annex_b([sps.as_slice(), pps.as_slice()].into_iter().chain(units)),
            _ => access_unit,
        }
    }
}

/// The capture and encoder thread: a picture every frame interval, encoded and handed to the
/// connection. When the network falls behind, pictures are skipped before encoding, so every
/// frame that is sent still decodes, and the bitrate goes down until frames fit again
/// (`rate::RateControl`).
fn produce(
    request: Request,
    frames: tokio::sync::mpsc::Sender<Frame>,
    keyframe: Arc<AtomicBool>,
    loss: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<String>>>,
    started: tokio::sync::oneshot::Sender<Result<Started, String>>,
) {
    let fps = request.quality.fps();
    let bitrate = request.quality.bitrate();
    // Encoders that stopped working in this stream.
    let mut failed: Vec<String> = Vec::new();
    let setup = || -> anyhow::Result<(Capturer, Encoder)> {
        let capturer = Capturer::new(&request.monitors, request.quality.size())?;
        let (width, height) = capturer.size();
        let encoder = Encoder::new(request.encoder, encoder::Settings { width, height, fps, bitrate }, &[])?;
        Ok((capturer, encoder))
    };
    let (mut capturer, mut encoder) = match setup() {
        Ok(pair) => pair,
        Err(error) => {
            crate::cache::debug_log(&format!("stream setup: {error:#}"));
            let _ = started.send(Err(t!("Could not start the stream: {error}", error = error)));
            return;
        }
    };
    let (width, height) = capturer.size();
    let _ = started.send(Ok(Started { name: encoder.name.clone(), hardware: encoder.hardware, width, height, fps, bitrate }));
    // Previews are made on a thread of their own, so a big one never slows the stream: this
    // loop hands over a copy of the picture and goes on; while one is being made, new ones are
    // skipped. The thread ends with this function.
    let (preview_tx, preview_rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, u32)>(1);
    let preview_busy = Arc::new(AtomicBool::new(false));
    {
        let preview = request.preview.clone();
        let busy = preview_busy.clone();
        let spawned = std::thread::Builder::new().name("stream-preview".into()).spawn(move || {
            while let Ok((nv12, most)) = preview_rx.recv() {
                let (w, h, rgba) = thumbnail(&nv12, width, height, most);
                preview.put(w, h, rgba);
                busy.store(false, Ordering::Release);
            }
        });
        if let Err(error) = spawned {
            crate::cache::debug_log(&format!("stream preview thread: {error}"));
        }
    }

    let mut sets = ParameterSets::default();
    sets.learn(&encoder.sequence_header());
    let base: u32 = rand::random();
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let begin = Instant::now();
    let mut next = begin;
    let mut previewed: Option<Instant> = None;
    let mut rate = rate::RateControl::new(bitrate);
    let mut adaptive = true;
    let mut reports_seen = 0;
    let mut skipped = 0;
    let mut window = Instant::now();
    let mut last_report = Instant::now();
    let fail = |error: anyhow::Error| {
        crate::cache::debug_log(&format!("stream: {error:#}"));
        if let Ok(mut slot) = failure.lock() {
            *slot = Some(t!("The stream stopped: {error}", error = error));
        }
    };
    while !stop.load(Ordering::Relaxed) && !frames.is_closed() {
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > interval * 4 {
            // Far behind (the computer was busy): start counting again instead of bursting.
            next = now;
        }
        next += interval;
        if adaptive {
            let now = Instant::now();
            let report = loss.load(Ordering::Relaxed);
            let mut change = None;
            if report >> 8 != reports_seen {
                reports_seen = report >> 8;
                last_report = now;
                change = rate.report((report & 0xff) as u8, now);
            }
            if now.duration_since(window) >= Duration::from_secs(1) {
                // A fifth of the frames held back in a second: the uplink can't keep up.
                if skipped * 5 >= fps {
                    change = change.or(rate.congested(now));
                } else if skipped == 0 && last_report.elapsed() > Duration::from_secs(10) {
                    // No reports from the server: a second with every frame sent counts as clean.
                    change = change.or(rate.report(0, now));
                }
                skipped = 0;
                window = now;
            }
            if let Some(bits) = change {
                if encoder.set_bitrate(bits) {
                    crate::cache::debug_log(&format!("stream: bitrate {} kbps (last report {:.1}% lost)", bits / 1000, f64::from(report & 0xff) / 2.56));
                } else {
                    crate::cache::debug_log("stream: this encoder can't change its bitrate while streaming; keeping it");
                    adaptive = false;
                }
            }
        }
        if frames.capacity() == 0 {
            skipped += 1;
            continue;
        }
        let elapsed = begin.elapsed();
        let picture = match capturer.frame() {
            Ok(picture) => picture,
            Err(error) => return fail(error),
        };
        match request.preview.wanted() {
            // The picture is copied only when the preview thread is free to take it.
            Some(wanted)
                if previewed.is_none_or(|at| at.elapsed() >= request.preview.interval())
                    && !preview_busy.swap(true, Ordering::AcqRel) =>
            {
                previewed = Some(Instant::now());
                if preview_tx.try_send((picture.to_vec(), wanted.clamp(PREVIEW_NARROWEST, PREVIEW_WIDEST))).is_err() {
                    preview_busy.store(false, Ordering::Release);
                }
            }
            Some(_) => {}
            // Nothing shows the preview: none is made, and the last one leaves memory.
            None if previewed.is_some() => {
                previewed = None;
                request.preview.clear();
            }
            None => {}
        }
        let force = keyframe.swap(false, Ordering::Relaxed);
        let units = match encoder.encode(picture, force, (elapsed.as_nanos() / 100) as i64) {
            Ok(units) => units,
            Err(error) => {
                // The stream goes on with the next encoder, from a new keyframe.
                crate::cache::debug_log(&format!("stream: encoder {} failed: {error:#}; trying another", encoder.name));
                failed.push(encoder.name.clone());
                let settings = encoder::Settings { width, height, fps, bitrate: encoder.bitrate() };
                drop(encoder);
                encoder = match Encoder::new(request.encoder, settings, &failed) {
                    Ok(encoder) => encoder,
                    Err(error) => return fail(error),
                };
                sets = ParameterSets::default();
                sets.learn(&encoder.sequence_header());
                adaptive = true;
                keyframe.store(true, Ordering::Relaxed);
                continue;
            }
        };
        for unit in units {
            // 100-nanosecond units to the 90 kHz RTP clock.
            let ticks = (unit.time.max(0) as u64).saturating_mul(rtp::VIDEO_CLOCK) / 10_000_000;
            let (data, spans) = rtp::prepare(&sets.complete(unit.data));
            let frame = Frame { data, spans, timestamp: base.wrapping_add(ticks as u32) };
            if frames.blocking_send(frame).is_err() {
                return;
            }
        }
    }
}

/// `--probe-screen <png> [left top width height]`: the main screen as the stream capture sees it
/// (desktop duplication, so OpenGL and Direct3D windows show too), saved as a picture; for
/// checking windows such as the incoming-call one, which other screenshot tools see blank.
pub fn probe_screen(path: &std::path::Path, area: Option<[u32; 4]>) -> anyhow::Result<String> {
    let monitor = capture::monitors().into_iter().next().ok_or_else(|| anyhow::anyhow!("no screen"))?;
    let mut capturer = capture::Capturer::new(std::slice::from_ref(&monitor), (monitor.width, monitor.height))?;
    let (width, height) = capturer.size();
    // The first picture comes with the first change on screen; give it a moment.
    let mut nv12 = Vec::new();
    for _ in 0..10 {
        nv12 = capturer.frame()?.to_vec();
        std::thread::sleep(Duration::from_millis(100));
    }
    let (_, _, rgba) = thumbnail(&nv12, width, height, width);
    let mut picture = image::RgbaImage::from_raw(width, height, rgba).ok_or_else(|| anyhow::anyhow!("bad picture size"))?;
    if let Some([left, top, w, h]) = area {
        picture = image::imageops::crop_imm(&picture, left, top, w.min(width.saturating_sub(left)), h.min(height.saturating_sub(top))).to_image();
    }
    picture.save(path)?;
    Ok(format!("{}x{} from {}", picture.width(), picture.height(), monitor.name))
}

/// `--probe-stream`: captures and encodes for a while exactly as a stream does (the same thread,
/// the same RTP packets), writes the H.264 to a file and reports what was used. Nothing is sent.
/// `--probe-watch`: the whole way a stream travels, without Discord. The main screen is captured
/// and encoded as for a stream, packetized and encrypted as it goes out, the packets shuffled a
/// little as a network does, then opened, put back into frames and decoded as a viewer does.
/// Saves the last decoded picture to `png`.
pub fn probe_watch(png: &std::path::Path, seconds: u64, choice: Choice) -> anyhow::Result<String> {
    let monitors: Vec<Monitor> = capture::monitors().into_iter().take(1).collect();
    let request = Request { monitors, quality: Quality::P720, encoder: choice, preview: Arc::default() };
    let (frames_tx, mut frames) = tokio::sync::mpsc::channel(3);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (stop, failure, keyframe, loss) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)), Arc::new(AtomicBool::new(true)), Arc::new(AtomicU32::new(0)));
    let thread = {
        let (keyframe, loss, stop, failure) = (keyframe.clone(), loss.clone(), stop.clone(), failure.clone());
        std::thread::spawn(move || produce(request, frames_tx, keyframe, loss, stop, failure, started_tx))
    };
    let started = started_rx.blocking_recv()?.map_err(anyhow::Error::msg)?;
    let key: [u8; 32] = rand::random();
    let mut packetizer = rtp::Packetizer::new(1, rtp::Cipher::new(rtp::Cipher::MODES[0], &key)?);
    let cipher = rtp::Cipher::new(rtp::Cipher::MODES[0], &key)?;
    let mut depacketizer = receive::Depacketizer::default();
    let mut decoder = decoder::Decoder::new()?;
    let (mut sent, mut rebuilt, mut identical, mut pictures, mut decode_time) = (0usize, 0usize, 0usize, 0usize, Duration::ZERO);
    let mut originals = std::collections::VecDeque::new();
    let mut last = None;
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_secs(seconds) {
        let Some(frame) = frames.blocking_recv() else { break };
        sent += 1;
        originals.push_back((frame.timestamp, frame.data.clone()));
        let mut packets = packetizer.packets(&frame.data, &frame.spans, frame.timestamp)?;
        // Every third frame, two packets swap places.
        if sent % 3 == 0 && packets.len() >= 2 {
            packets.swap(0, 1);
        }
        for packet in packets {
            let plain = receive::clear_len(&packet).and_then(|clear| cipher.open(&packet, clear)).ok_or_else(|| anyhow::anyhow!("a packet did not open"))?;
            let parsed = receive::parse(&plain).ok_or_else(|| anyhow::anyhow!("a packet did not parse"))?;
            for assembled in depacketizer.push(&parsed) {
                rebuilt += 1;
                while let Some((timestamp, data)) = originals.pop_front() {
                    if timestamp == assembled.timestamp {
                        identical += usize::from(data == assembled.data);
                        break;
                    }
                }
                let at = Instant::now();
                let decoded = decoder.decode(&assembled.data, i64::from(assembled.timestamp) * 1_000 / 9)?;
                decode_time += at.elapsed();
                pictures += decoded.len();
                if let Some(picture) = decoded.into_iter().last() {
                    last = Some(picture);
                }
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    drop(frames);
    let _ = thread.join();
    if let Some(error) = failure.lock().ok().and_then(|f| f.clone()) {
        anyhow::bail!(error);
    }
    let picture = last.ok_or_else(|| anyhow::anyhow!("no picture was decoded"))?;
    let (w, h, rgba) = thumbnail(&picture.nv12, picture.width, picture.height, picture.width);
    image::save_buffer(png, &rgba, w, h, image::ColorType::Rgba8)?;
    Ok(format!(
        "encoder=\"{}\" sent {}x{}: frames={sent} rebuilt={rebuilt} identical={identical} lost={} decoded pictures={pictures} at {}x{} decode {:.1} ms/frame",
        started.name,
        started.width,
        started.height,
        depacketizer.lost_frames,
        picture.width,
        picture.height,
        decode_time.as_secs_f64() * 1000.0 / rebuilt.max(1) as f64,
    ))
}

pub fn probe(path: &std::path::Path, seconds: u64, all_screens: bool, quality: Quality, choice: Choice) -> anyhow::Result<String> {
    use std::io::Write;
    let monitors = capture::monitors();
    let monitors: Vec<Monitor> = if all_screens { monitors } else { monitors.into_iter().take(1).collect() };
    let screens = monitors.len();
    let preview = Arc::new(Preview::default());
    let request = Request { monitors, quality, encoder: choice, preview: preview.clone() };
    let (frames_tx, mut frames) = tokio::sync::mpsc::channel(3);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let failure = Arc::new(Mutex::new(None));
    let keyframe = Arc::new(AtomicBool::new(true));
    // In the second half the probe plays a lossy network: receiver reports with 20% lost.
    let loss = Arc::new(AtomicU32::new(0));
    let thread = {
        let (keyframe, loss, stop, failure) = (keyframe.clone(), loss.clone(), stop.clone(), failure.clone());
        std::thread::spawn(move || produce(request, frames_tx, keyframe, loss, stop, failure, started_tx))
    };
    let started = started_rx.blocking_recv()?.map_err(anyhow::Error::msg)?;
    let mut packetizer = rtp::Packetizer::new(1, rtp::Cipher::new(rtp::Cipher::MODES[0], &[0; 32])?);
    let mut file = std::fs::File::create(path)?;
    let begin = Instant::now();
    let (mut count, mut bytes, mut packets, mut keyframes, mut forced) = (0usize, 0usize, 0usize, 0usize, false);
    let (mut first_half, mut reported) = (0usize, begin);
    while begin.elapsed() < Duration::from_secs(seconds) {
        // Shown big, as in a popped-out window.
        preview.want(1280);
        // Halfway, ask for a keyframe as a new viewer would.
        if !forced && begin.elapsed() > Duration::from_secs(seconds) / 2 {
            keyframe.store(true, Ordering::Relaxed);
            forced = true;
            first_half = bytes;
        }
        if forced && reported.elapsed() >= Duration::from_millis(500) {
            reported = Instant::now();
            let count = (loss.load(Ordering::Relaxed) >> 8) + 1;
            loss.store((count << 8) | 51, Ordering::Relaxed);
        }
        let Some(frame) = frames.blocking_recv() else { break };
        if nal_units(&frame.data).iter().any(|u| nal_type(u) == NAL_IDR) {
            keyframes += 1;
        }
        packets += packetizer.packets(&frame.data, &frame.spans, frame.timestamp)?.len();
        file.write_all(&frame.data)?;
        count += 1;
        bytes += frame.data.len();
    }
    let elapsed = begin.elapsed().as_secs_f64();
    stop.store(true, Ordering::Relaxed);
    drop(frames);
    let _ = thread.join();
    if let Some(error) = failure.lock().ok().and_then(|f| f.clone()) {
        anyhow::bail!(error);
    }
    let preview = match preview.newer_than(0).filter(|frame| frame.width > 0) {
        Some(frame) => format!("{}x{}", frame.width, frame.height),
        None => "none".into(),
    };
    Ok(format!(
        "encoder=\"{}\" hardware={} screens={screens} size={}x{} fps={} frames={count} ({:.1}/s) keyframes={keyframes} kbit/s={:.0} (first half {:.0}, lossy second half {:.0}) packets={packets} preview={preview}",
        started.name,
        started.hardware,
        started.width,
        started.height,
        started.fps,
        count as f64 / elapsed,
        bytes as f64 * 8.0 / elapsed / 1000.0,
        first_half as f64 * 16.0 / elapsed / 1000.0,
        (bytes - first_half) as f64 * 16.0 / elapsed / 1000.0,
    ))
}

#[cfg(test)]
mod tests {
    use crate::discord::model::Id;
    use crate::stream::*;

    /// `cargo test watched_pictures -- --ignored` (needs Media Foundation's H.264 encoder and
    /// decoder, so not in CI): a picture with sharp detail survives the way a watched stream
    /// travels (encode, packetize, encrypt, shuffle, open, rebuild, decode) close to the original.
    #[test]
    #[ignore]
    fn watched_pictures_match_what_was_sent() {
        let (width, height) = (640u32, 360u32);
        // Bars, a gradient and one-pixel lines: what small text on a screen looks like.
        let mut nv12 = vec![0u8; capture::nv12_len(width, height)];
        for y in 0..height {
            for x in 0..width {
                let luma = if y < 120 { (x * 255 / width) as u8 } else if y < 240 { if (x / 80) % 2 == 0 { 235 } else { 16 } } else if x % 4 == 0 { 235 } else { 60 };
                nv12[(y * width + x) as usize] = luma;
            }
        }
        nv12[(width * height) as usize..].fill(128);
        let mut encoder = encoder::Encoder::new(Choice::Automatic, encoder::Settings { width, height, fps: 30, bitrate: 4_000_000 }, &[]).unwrap();
        let mut sets = ParameterSets::default();
        sets.learn(&encoder.sequence_header());
        let key = [7u8; 32];
        let mut packetizer = rtp::Packetizer::new(1, rtp::Cipher::new(rtp::Cipher::MODES[1], &key).unwrap());
        let cipher = rtp::Cipher::new(rtp::Cipher::MODES[1], &key).unwrap();
        let mut depacketizer = receive::Depacketizer::default();
        let mut decoder = decoder::Decoder::new().unwrap();
        let mut last = None;
        for n in 0..20i64 {
            for encoded in encoder.encode(&nv12, n == 0, n * 333_333).unwrap() {
                let (frame, spans) = rtp::prepare(&sets.complete(encoded.data));
                let mut packets = packetizer.packets(&frame, &spans, (n * 3000) as u32).unwrap();
                packets.reverse();
                for packet in packets {
                    let plain = cipher.open(&packet, receive::clear_len(&packet).unwrap()).unwrap();
                    for assembled in depacketizer.push(&receive::parse(&plain).unwrap()) {
                        assert_eq!(assembled.data, frame);
                        last = decoder.decode(&assembled.data, n * 333_333).unwrap().pop().or(last);
                    }
                }
            }
        }
        let picture = last.expect("a decoded picture");
        assert_eq!((picture.width, picture.height), (width, height));
        let error: f64 = picture.nv12[..(width * height) as usize].iter().zip(&nv12).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / f64::from(width * height);
        assert!(error < 6.0, "mean luma error {error}");
    }

    #[test]
    fn stream_keys_name_the_place_and_the_person() {
        assert_eq!(key(Some(Id(1)), Id(2), Id(3)), "guild:1:2:3");
        assert_eq!(key(None, Id(2), Id(3)), "call:2:3");
    }

    #[test]
    fn keyframes_without_parameter_sets_get_the_last_ones() {
        let mut sets = ParameterSets::default();
        let first = annex_b([&[0x67, 1][..], &[0x68, 2][..], &[0x65, 3][..]]);
        assert_eq!(sets.complete(first.clone()), first);
        let bare = annex_b([&[0x65u8, 4][..]]);
        let fixed = sets.complete(bare);
        assert_eq!(nal_units(&fixed), vec![&[0x67, 1][..], &[0x68, 2][..], &[0x65, 4][..]]);
        let delta = annex_b([&[0x41u8, 5][..]]);
        assert_eq!(sets.complete(delta.clone()), delta);
    }

    #[test]
    fn previews_follow_the_widest_view_and_shrink_when_it_goes() {
        let preview = Preview::default();
        assert_eq!(preview.wanted_width(), None);
        preview.want(1);
        preview.want(1280);
        assert_eq!(preview.wanted_width(), Some(1280));
        // The big view is gone; only the small asks remain, for two windows.
        std::thread::sleep(ASK_WINDOW + Duration::from_millis(10));
        preview.want(1);
        assert_eq!(preview.wanted_width(), Some(1280));
        std::thread::sleep(ASK_WINDOW + Duration::from_millis(10));
        preview.want(1);
        assert_eq!(preview.wanted_width(), Some(PREVIEW_NARROWEST));
        assert_eq!(preview.interval(), Duration::from_millis(100));
    }

    #[test]
    fn shrunk_previews_average_fine_detail() {
        // One-pixel black and white stripes, halved: grey, not black or white stripes.
        let (w, h) = (8u32, 4u32);
        let mut nv12: Vec<u8> = (0..w * h).map(|i| if i % 2 == 0 { 16 } else { 235 }).collect();
        nv12.extend(std::iter::repeat_n(128, (w * h / 2) as usize));
        let (tw, th, rgba) = thumbnail(&nv12, w, h, 4);
        assert_eq!((tw, th), (4, 2));
        for pixel in rgba.chunks(4) {
            assert!((100..=155).contains(&pixel[0]), "{pixel:?}");
        }
    }

    #[test]
    fn previews_keep_the_colors() {
        // 4×2 NV12: white on the left half, red on the right (BT.601 limited range).
        let (w, h) = (4u32, 2u32);
        let mut nv12 = vec![235, 235, 81, 81, 235, 235, 81, 81];
        nv12.extend_from_slice(&[128, 128, 90, 240]);
        let (tw, th, rgba) = thumbnail(&nv12, w, h, 2);
        assert_eq!((tw, th), (2, 1));
        let close = |a: &[u8], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| (i16::from(*x) - i16::from(y)).abs() <= 3);
        assert!(close(&rgba[0..3], [255, 255, 255]), "{:?}", &rgba[0..3]);
        assert!(close(&rgba[4..7], [255, 0, 0]), "{:?}", &rgba[4..7]);
    }

    #[test]
    fn a_repeated_stream_server_does_not_restart_the_stream() {
        let (events, _received) = tokio::sync::mpsc::unbounded_channel();
        let mut link = Link::new(events, |_| {});
        let request = Request { monitors: Vec::new(), quality: Quality::P720, encoder: encoder::Choice::Automatic, preview: Arc::default() };
        link.start(Some(Id(1)), Id(2), Id(3), "s".into(), request);
        link.active.as_mut().unwrap().running = Some(Running { stop: Arc::default(), notify: Arc::default() });
        let before = link.generation.load(Ordering::SeqCst);
        // With both known, a restart would spawn the capture (and panic here, outside a runtime).
        link.active.as_mut().unwrap().server_id = Some("5".into());
        link.active.as_mut().unwrap().server = Some(("e".into(), "t".into()));
        link.update(Update::Server { key: "guild:1:2:3".into(), endpoint: "e".into(), token: "t".into() });
        assert_eq!(link.generation.load(Ordering::SeqCst), before, "no new run for the same server");
    }

    #[test]
    fn a_stream_ended_by_discord_is_not_deleted_again() {
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let mut link = Link::new(events, |_| {});
        let request = Request { monitors: Vec::new(), quality: Quality::P720, encoder: encoder::Choice::Automatic, preview: Arc::default() };
        let commands = link.start(Some(Id(1)), Id(2), Id(3), "s".into(), request);
        assert_eq!(commands.len(), 2);
        assert_eq!(received.try_recv().unwrap(), StreamEvent::Starting);
        let other = link.update(Update::Deleted { key: "guild:1:2:9".into(), reason: None });
        assert!(other.is_none() && link.active());
        let ours = link.update(Update::Deleted { key: "guild:1:2:3".into(), reason: Some("stream_full".into()) });
        assert!(ours.is_none() && !link.active());
        assert_eq!(received.try_recv().unwrap(), StreamEvent::Ended(Some("The stream is full.".into())));
        assert!(link.stop().is_none());
    }
}
