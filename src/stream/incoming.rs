//! A video coming in (a watched stream or someone's camera), from its packets to the pictures the
//! app shows: packets are put back into frames (`receive`), opened by whoever holds the DAVE keys,
//! decoded on a thread of their own (`decoder`) and shown through a `Preview`, made only as big as
//! it is drawn. After a loss nothing decodes cleanly until the next keyframe, which is asked for.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::stream::decoder::Decoder;
use crate::stream::receive::{self, Assembled, Depacketizer, Packet};
use crate::stream::{Preview, thumbnail};

/// Frames waiting for the decoder; more means it cannot keep up, and frames are skipped up to
/// the next keyframe.
const DECODE_QUEUE: usize = 6;
/// Keyframe requests at most this often: one is enough while it travels.
const KEYFRAME_EVERY: Duration = Duration::from_millis(600);

/// What came, for the log.
#[derive(Default)]
struct Counts {
    packets: u64,
    frames: u64,
    undecryptable: u64,
    skipped: u64,
    keyframe_requests: u64,
}

/// The video's thread ends when this is dropped.
pub struct IncomingVideo {
    depacketizer: Depacketizer,
    waiting_for_key: bool,
    /// A keyframe is needed; the decoder thread takes it back when one comes.
    keyframe: Arc<AtomicBool>,
    asked: Option<Instant>,
    frames: SyncSender<Assembled>,
    failure: Arc<Mutex<Option<String>>>,
    /// Packets expected and received at the last receiver report.
    reported: (u64, u64),
    counts: Counts,
}

impl IncomingVideo {
    /// Pictures go to `preview`; `showing` gets the size of the first one.
    pub fn start(preview: Arc<Preview>, showing: impl Fn(u32, u32) + Send + 'static) -> anyhow::Result<Self> {
        let keyframe = Arc::new(AtomicBool::new(true));
        let failure = Arc::new(Mutex::new(None::<String>));
        let (frames, waiting) = std::sync::mpsc::sync_channel(DECODE_QUEUE);
        {
            let (keyframe, failure) = (keyframe.clone(), failure.clone());
            std::thread::Builder::new()
                .name("video-decoder".into())
                .spawn(move || decode(waiting, &preview, &keyframe, &failure, showing))
                .context("decoder thread")?;
        }
        Ok(Self {
            depacketizer: Depacketizer::default(),
            waiting_for_key: true,
            keyframe,
            asked: None,
            frames,
            failure,
            reported: (0, 0),
            counts: Counts::default(),
        })
    }

    /// Takes a packet; `open` opens a whole frame's end-to-end encryption.
    pub fn push(&mut self, packet: &Packet, mut open: impl FnMut(&[u8]) -> Option<Vec<u8>>) -> anyhow::Result<()> {
        self.counts.packets += 1;
        for frame in self.depacketizer.push(packet) {
            self.counts.frames += 1;
            if frame.after_loss {
                self.start_over();
            }
            let Some(data) = open(&frame.data) else {
                self.counts.undecryptable += 1;
                self.start_over();
                continue;
            };
            let frame = Assembled { data, ..frame };
            // After a loss, only a keyframe decodes cleanly again.
            if self.waiting_for_key && !frame.keyframe() {
                self.counts.skipped += 1;
                continue;
            }
            self.waiting_for_key = false;
            match self.frames.try_send(frame) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    self.counts.skipped += 1;
                    self.start_over();
                }
                Err(TrySendError::Disconnected(_)) => anyhow::bail!("The video decoder stopped."),
            }
        }
        Ok(())
    }

    fn start_over(&mut self) {
        self.waiting_for_key = true;
        self.need_keyframe();
    }

    /// The sender should start over from a keyframe (the encryption's keys changed).
    pub fn need_keyframe(&self) {
        self.keyframe.store(true, Ordering::Relaxed);
    }

    /// Whether to ask the sender for a keyframe now; it counts as asked.
    pub fn keyframe_due(&mut self) -> bool {
        let due = self.keyframe.load(Ordering::Relaxed) && self.asked.is_none_or(|at| at.elapsed() >= KEYFRAME_EVERY);
        if due {
            self.asked = Some(Instant::now());
            self.counts.keyframe_requests += 1;
        }
        due
    }

    /// The RTCP receiver report from `own` about this video, `media`; `None` before its first
    /// packet.
    pub fn report(&mut self, own: u32, media: u32) -> Option<Vec<u8>> {
        let (expected, received) = self.depacketizer.counts();
        if expected == 0 {
            return None;
        }
        // Share of the packets lost since the last report, out of 256.
        let (expected_now, received_now) = (expected - self.reported.0, received.saturating_sub(self.reported.1));
        let fraction = (expected_now.saturating_sub(received_now) * 256 / expected_now.max(1)).min(255) as u8;
        self.reported = (expected, received);
        let lost = expected.saturating_sub(received) as u32;
        Some(receive::receiver_report(own, media, fraction, lost, self.depacketizer.highest_sequence()))
    }

    /// Why the decoder could not start, if it could not.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|failure| failure.clone())
    }

    /// What came so far, for the log.
    pub fn summary(&self) -> String {
        let counts = &self.counts;
        format!(
            "packets={} frames={} lost frames={} undecryptable={} skipped={} keyframe requests={}",
            counts.packets, counts.frames, self.depacketizer.lost_frames, counts.undecryptable, counts.skipped, counts.keyframe_requests,
        )
    }
}

/// The decoder thread's work: every frame decoded (later ones need the earlier ones), and a
/// picture for the app only as often and as big as the app shows it.
fn decode(frames: Receiver<Assembled>, preview: &Preview, keyframe: &AtomicBool, failure: &Mutex<Option<String>>, showing: impl Fn(u32, u32)) {
    let mut decoder = match Decoder::new() {
        Ok(decoder) => decoder,
        Err(error) => {
            crate::cache::debug_log(&format!("video: decoder: {error:#}"));
            if let Ok(mut failure) = failure.lock() {
                *failure = Some(t!("Could not start the video decoder: {error}", error = error));
            }
            return;
        }
    };
    let mut shown: Option<Instant> = None;
    let mut first = true;
    while let Ok(frame) = frames.recv() {
        if frame.keyframe() {
            keyframe.store(false, Ordering::Relaxed);
        }
        // 90 kHz to Media Foundation's 100 ns.
        let time = i64::from(frame.timestamp) * 1_000 / 9;
        let pictures = match decoder.decode(&frame.data, time) {
            Ok(pictures) => pictures,
            Err(error) => {
                crate::cache::debug_log(&format!("video: decode: {error:#}"));
                keyframe.store(true, Ordering::Relaxed);
                continue;
            }
        };
        let Some(picture) = pictures.into_iter().last() else { continue };
        if first {
            first = false;
            showing(picture.width, picture.height);
        }
        let Some(wanted) = preview.wanted_width() else {
            // Nothing shows it now: the last picture leaves memory (decoding goes on, as later
            // frames need the earlier ones).
            if shown.take().is_some() {
                preview.clear();
            }
            continue;
        };
        if shown.is_none_or(|at| at.elapsed() >= preview.interval()) {
            shown = Some(Instant::now());
            let (w, h, rgba) = thumbnail(&picture.nv12, picture.width, picture.height, wanted);
            preview.put(w, h, rgba);
        }
    }
}
