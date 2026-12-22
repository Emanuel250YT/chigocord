//! Microphone and speakers for calls. The voice driver speaks 48 kHz; devices use whatever
//! Windows gives them, so audio is converted on the way in and out.
//!
//! On the way out the microphone becomes one clean channel (`Downmix`), is converted to 48 kHz
//! (`Resampler`), loses steady background noise (`Denoiser`), is evened out in loudness
//! (`Leveler`) and goes through a voice-activity gate, so silence is not transmitted and others
//! see the speaking ring only while the person talks, as in Discord. It then waits in a short
//! queue for the voice driver (`MicQueue`), which keeps a margin so a late device or a busy PC
//! (a game running) does not leave gaps in the voice.
//!
//! The person picks the microphone and speakers in the settings (Windows' defaults otherwise),
//! and the gate's level, which the settings show next to a live meter.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rubato::Resampler as _;
use songbird::input::core::io::MediaSource;
use tokio::sync::mpsc::UnboundedSender;

pub const RATE: u32 = 48_000;
/// 10 ms at `RATE`: the block the microphone is handled in.
const BLOCK: usize = RATE as usize / 100;
/// The most audio kept waiting for the speakers; older samples are dropped beyond it.
const MAX_BUFFERED: Duration = Duration::from_millis(200);
/// How long the gate stays open after the voice drops below the threshold.
const HANGOVER: Duration = Duration::from_millis(600);
/// The microphone queue's margin at the start of a call, and the most it grows to after gaps.
const MARGIN_START: Duration = Duration::from_millis(60);
const MARGIN_MOST: Duration = Duration::from_millis(120);
/// How far past its margin the microphone queue may grow while the person talks before the
/// delay is cut.
const QUEUE_SLACK: Duration = Duration::from_millis(200);
/// What the speakers keep waiting before they start, and the most it grows to when voices arrive
/// unevenly.
const PRIME_START: Duration = Duration::from_millis(60);
const PRIME_MOST: Duration = Duration::from_millis(140);
/// A microphone that delivers nothing for this long is opened again.
const SILENT_DEVICE: Duration = Duration::from_secs(3);

/// The voice gate's default level, in dBFS.
pub const DEFAULT_SENSITIVITY: f32 = -45.0;
/// The quietest level the sensitivity bar shows.
pub const FLOOR_DB: f32 = -80.0;
/// The loudest a person in the call can be turned up to, as in Discord (200%).
pub const MOST_VOLUME: f32 = 2.0;

/// Frames at `RATE` in `duration`.
fn frames(duration: Duration) -> usize {
    RATE as usize * duration.as_millis() as usize / 1000
}

/// What the person picked in the settings for calls.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// The microphone and speakers (cpal device ids); `None` follows the Windows default.
    pub input: Option<String>,
    pub output: Option<String>,
    /// The voice gate opens above this level, in dBFS.
    pub sensitivity: f32,
    /// Background noise is taken out of the microphone (`Denoiser`).
    pub noise_suppression: bool,
    /// The microphone's loudness is evened out (`Leveler`).
    pub auto_gain: bool,
    /// How loud each person plays in calls (user id to gain, 1.0 when missing).
    pub volumes: BTreeMap<u64, f32>,
}

/// Shared state the UI changes during a call.
#[derive(Debug, Default)]
pub struct Controls {
    pub muted: AtomicBool,
    pub deafened: AtomicBool,
    /// The gate's RMS threshold (linear, as `f32` bits).
    pub threshold: AtomicU32,
    /// Whether the microphone goes through the `Denoiser`.
    suppress: AtomicBool,
    /// Whether the microphone goes through the `Leveler`.
    auto_gain: AtomicBool,
    /// The microphone and speakers to open, as in `Prefs`.
    devices: Mutex<(Option<String>, Option<String>)>,
    volumes: Mutex<HashMap<u64, f32>>,
}

impl Controls {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            threshold: AtomicU32::new(linear(DEFAULT_SENSITIVITY).to_bits()),
            suppress: AtomicBool::new(true),
            auto_gain: AtomicBool::new(true),
            ..Default::default()
        })
    }

    fn suppressing(&self) -> bool {
        self.suppress.load(Ordering::Relaxed)
    }

    fn leveling(&self) -> bool {
        self.auto_gain.load(Ordering::Relaxed)
    }

    /// Nothing is transmitted while muted or deafened (deafening mutes too, as in Discord).
    pub fn silenced(&self) -> bool {
        self.muted.load(Ordering::Relaxed) || self.deafened.load(Ordering::Relaxed)
    }

    fn threshold(&self) -> f32 {
        f32::from_bits(self.threshold.load(Ordering::Relaxed))
    }

    fn devices(&self) -> (Option<String>, Option<String>) {
        self.devices.lock().expect("devices lock").clone()
    }

    /// How loud `user` plays (1.0 is as they send it).
    pub fn volume(&self, user: u64) -> f32 {
        self.volumes.lock().expect("volumes lock").get(&user).copied().unwrap_or(1.0)
    }

    /// Takes the person's choices; `true` when the devices changed and must be reopened.
    pub fn apply(&self, prefs: &Prefs) -> bool {
        self.threshold.store(linear(prefs.sensitivity).to_bits(), Ordering::Relaxed);
        self.suppress.store(prefs.noise_suppression, Ordering::Relaxed);
        self.auto_gain.store(prefs.auto_gain, Ordering::Relaxed);
        *self.volumes.lock().expect("volumes lock") =
            prefs.volumes.iter().map(|(user, volume)| (*user, volume.clamp(0.0, MOST_VOLUME))).collect();
        let next = (prefs.input.clone(), prefs.output.clone());
        let mut devices = self.devices.lock().expect("devices lock");
        let changed = *devices != next;
        *devices = next;
        changed
    }
}

/// dBFS to a linear RMS level.
pub fn linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A linear RMS level to dBFS, floored at `FLOOR_DB`.
pub fn decibels(level: f32) -> f32 {
    if level <= 0.0 { FLOOR_DB } else { (20.0 * level.log10()).max(FLOOR_DB) }
}

/// Leaves audio up to 0.9 as it is and bends anything louder smoothly toward full scale, instead
/// of cutting it flat, which crackles.
pub fn soft_clip(sample: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let magnitude = sample.abs();
    if magnitude <= KNEE {
        sample
    } else {
        sample.signum() * (KNEE + (1.0 - KNEE) * ((magnitude - KNEE) / (1.0 - KNEE)).tanh())
    }
}

/// A microphone or speaker Windows offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// cpal's id, stable across restarts.
    pub id: String,
    pub name: String,
}

/// Every microphone and speaker, with the names of Windows' defaults.
#[derive(Clone, Debug, Default)]
pub struct DeviceList {
    pub inputs: Vec<Device>,
    pub outputs: Vec<Device>,
    pub default_input: Option<String>,
    pub default_output: Option<String>,
}

fn name_of(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_owned()).unwrap_or_else(|_| device.to_string())
}

/// Lists the devices. It asks every device for its formats, so it can take a moment: call it
/// off the UI thread.
pub fn list_devices() -> DeviceList {
    fn describe(devices: impl Iterator<Item = cpal::Device>) -> Vec<Device> {
        devices.filter_map(|device| Some(Device { id: device.id().ok()?.to_string(), name: name_of(&device) })).collect()
    }
    let host = cpal::default_host();
    DeviceList {
        inputs: host.input_devices().map(describe).unwrap_or_default(),
        outputs: host.output_devices().map(describe).unwrap_or_default(),
        default_input: host.default_input_device().map(|d| name_of(&d)),
        default_output: host.default_output_device().map(|d| name_of(&d)),
    }
}

/// The speakers chosen in the settings, else Windows' default.
pub fn output_device(id: Option<&str>) -> Option<cpal::Device> {
    pick(false, id).0
}

/// The chosen device, or Windows' default when none was chosen. A chosen device that is gone
/// falls back to the default, with a note saying so.
fn pick(input: bool, id: Option<&str>) -> (Option<cpal::Device>, Option<String>) {
    let host = cpal::default_host();
    let fallback = || if input { host.default_input_device() } else { host.default_output_device() };
    let Some(id) = id else { return (fallback(), None) };
    let found = if input {
        host.input_devices().ok().and_then(|mut d| d.find(|d| d.id().is_ok_and(|i| i.to_string() == id)))
    } else {
        host.output_devices().ok().and_then(|mut d| d.find(|d| d.id().is_ok_and(|i| i.to_string() == id)))
    };
    match found {
        Some(device) => (Some(device), None),
        None => {
            let note = if input {
                t!("The microphone chosen in Settings is not connected; using Windows' default.")
            } else {
                t!("The speakers chosen in Settings are not connected; using Windows' default.")
            };
            (fallback(), Some(note.to_owned()))
        }
    }
}

/// Interleaved f32 samples between the voice driver and the speakers.
pub struct Buffer {
    samples: Mutex<VecDeque<f32>>,
    /// Soundboard sounds, played over the voices (summed where they overlap).
    effects: Mutex<VecDeque<f32>>,
    /// The sound of a watched stream, played over the voices as it arrives.
    stream: Mutex<VecDeque<f32>>,
    channels: usize,
    rate: AtomicU32,
}

impl Buffer {
    pub fn new(channels: usize, rate: u32) -> Arc<Self> {
        Arc::new(Self { samples: Mutex::default(), effects: Mutex::default(), stream: Mutex::default(), channels, rate: AtomicU32::new(rate) })
    }

    /// Queues a watched stream's sound (interleaved, at `rate()`) after what of it waits. At
    /// most a fifth of a second waits: older sound goes, so it stays in step with the picture.
    pub fn queue_stream(&self, data: &[f32]) {
        let mut stream = self.stream.lock().expect("audio buffer lock");
        stream.extend(data);
        let limit = self.rate() as usize * self.channels / 5;
        if stream.len() > limit {
            let extra = stream.len() - limit;
            stream.drain(..extra - extra % self.channels);
        }
    }

    /// Plays `data` (interleaved, at `rate()`) over whatever plays now, sounds already waiting
    /// included.
    pub fn mix(&self, data: &[f32]) {
        let mut effects = self.effects.lock().expect("audio buffer lock");
        let limit = self.rate() as usize * self.channels * 10;
        for (i, sample) in data.iter().enumerate().take(limit) {
            match effects.get_mut(i) {
                Some(pending) => *pending += sample,
                None => effects.push_back(*sample),
            }
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate.load(Ordering::Relaxed)
    }

    fn limit(&self) -> usize {
        (self.rate() as usize * MAX_BUFFERED.as_millis() as usize / 1000) * self.channels
    }

    pub fn push(&self, data: &[f32]) {
        let mut samples = self.samples.lock().expect("audio buffer lock");
        samples.extend(data);
        let limit = self.limit();
        if samples.len() > limit {
            let extra = samples.len() - limit;
            // Whole frames only, so channels never swap.
            samples.drain(..extra - extra % self.channels);
        }
    }

    fn clear(&self) {
        self.samples.lock().expect("audio buffer lock").clear();
        self.effects.lock().expect("audio buffer lock").clear();
        self.stream.lock().expect("audio buffer lock").clear();
    }
}

/// Writes a count to the debug log the first few times and then now and again, so a problem
/// shows without filling the log.
fn log_count(count: u32, what: &str) {
    if count <= 5 || count.is_multiple_of(100) {
        crate::cache::debug_log(&format!("{what} ({count} so far)"));
    }
}

/// The microphone at 48 kHz mono, waiting for the voice driver.
///
/// The driver takes 20 ms every 20 ms by its own clock, the microphone delivers by the device's
/// in blocks of its own size, and either may run late on a busy PC. So sending starts only once
/// `margin` of audio is waiting, and when the queue runs dry anyway it waits to refill and the
/// margin grows. While the gate is closed the queue holds only silence, so it is brought back to
/// the margin then, which takes out any delay built up while talking.
pub struct MicQueue {
    samples: Mutex<VecDeque<f32>>,
    /// Frames to have waiting before sending (again).
    margin: AtomicUsize,
    gaps: AtomicU32,
    cuts: AtomicU32,
}

impl MicQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            samples: Mutex::default(),
            margin: AtomicUsize::new(frames(MARGIN_START)),
            gaps: AtomicU32::new(0),
            cuts: AtomicU32::new(0),
        })
    }

    fn margin(&self) -> usize {
        self.margin.load(Ordering::Relaxed)
    }

    /// Raises the margin to `to` (never past `MARGIN_MOST`); the margin now.
    fn grow_margin(&self, to: usize) -> usize {
        let to = to.min(frames(MARGIN_MOST));
        self.margin.fetch_max(to, Ordering::Relaxed).max(to)
    }

    /// A device delivering in big blocks needs room for two of them.
    fn note_block(&self, len: usize) {
        if len * 2 > self.margin() {
            self.grow_margin(len * 2);
        }
    }

    /// Voice from the open gate.
    pub fn push(&self, voice: &[f32]) {
        let mut samples = self.samples.lock().expect("mic queue lock");
        samples.extend(voice);
        let margin = self.margin();
        if samples.len() > margin + frames(QUEUE_SLACK) {
            // The device ran ahead of the driver for a long while: back to the margin.
            let extra = samples.len() - margin;
            samples.drain(..extra);
            log_count(self.cuts.fetch_add(1, Ordering::Relaxed) + 1, "microphone queue cut back");
        }
    }

    /// Silence from the closed gate, only as much as keeps the margin (and a block) waiting.
    fn push_silence(&self, len: usize) {
        let mut samples = self.samples.lock().expect("mic queue lock");
        let room = (self.margin() + BLOCK).saturating_sub(samples.len());
        samples.extend(std::iter::repeat_n(0.0, len.min(room)));
    }

    /// The gate just opened. The silence still waiting stands for the moment before, so it is
    /// replaced by what the microphone heard then: the first sound of a word is sent too.
    fn reveal(&self, before: &VecDeque<f32>) {
        let mut samples = self.samples.lock().expect("mic queue lock");
        let n = samples.len().min(before.len());
        let start = samples.len() - n;
        for (slot, sample) in samples.range_mut(start..).zip(before.range(before.len() - n..)) {
            *slot = *sample;
        }
    }
}

/// Bytes in one frame of what `MicSource` gives songbird: stereo f32.
const FRAME_BYTES: usize = 8;
/// Reads after which `MicSource` is surely read by the voice driver's own thread (songbird
/// probes the stream's header on a pool thread first).
const BOOST_AFTER: u32 = 50;

/// The microphone as a byte stream for songbird's raw f32 input (stereo, the same voice on both
/// channels). Reads never wait: before the margin is reached, and when the queue runs dry, they
/// give silence.
pub struct MicSource {
    queue: Arc<MicQueue>,
    /// The margin was reached and the queue has not run dry since.
    flowing: bool,
    reads: u32,
}

impl MicSource {
    pub fn new(queue: Arc<MicQueue>) -> Self {
        Self { queue, flowing: false, reads: 0 }
    }
}

impl Drop for MicSource {
    fn drop(&mut self) {
        let gaps = self.queue.gaps.load(Ordering::Relaxed);
        let cuts = self.queue.cuts.load(Ordering::Relaxed);
        if gaps + cuts > 0 {
            let margin = self.queue.margin() * 1000 / RATE as usize;
            crate::cache::debug_log(&format!("microphone queue: {gaps} gaps, {cuts} cuts, margin {margin} ms"));
        }
    }
}

impl Read for MicSource {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.reads == BOOST_AFTER {
            boost_thread();
        }
        self.reads = self.reads.saturating_add(1);
        if out.len() < FRAME_BYTES {
            // Never asked for by songbird; zero bytes would end the track.
            out.fill(0);
            return Ok(out.len());
        }
        // One block at most, so the audio waits here, where the margin is kept, and not in
        // songbird's read-ahead.
        let wanted = (out.len() / FRAME_BYTES).min(BLOCK);
        let mut samples = self.queue.samples.lock().expect("mic queue lock");
        if !self.flowing && samples.len() >= self.queue.margin() {
            self.flowing = true;
        }
        if self.flowing && samples.is_empty() {
            self.flowing = false;
            let margin = self.queue.grow_margin(self.queue.margin() + 2 * BLOCK);
            let gaps = self.queue.gaps.fetch_add(1, Ordering::Relaxed) + 1;
            log_count(gaps, &format!("microphone queue ran dry, margin now {} ms", margin * 1000 / RATE as usize));
        }
        if !self.flowing {
            out[..wanted * FRAME_BYTES].fill(0);
            return Ok(wanted * FRAME_BYTES);
        }
        let n = wanted.min(samples.len());
        for (frame, sample) in out.chunks_exact_mut(FRAME_BYTES).zip(samples.drain(..n)) {
            let bytes = sample.to_le_bytes();
            frame[..4].copy_from_slice(&bytes);
            frame[4..].copy_from_slice(&bytes);
        }
        Ok(n * FRAME_BYTES)
    }
}

impl Seek for MicSource {
    fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "live input"))
    }
}

impl MediaSource for MicSource {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

/// Raises the thread above normal priority, as cpal does for its own audio threads, so a game
/// keeping the processor busy does not hold back the voice. Used on songbird's thread, which
/// reads the microphone and sends the voice every 20 ms.
#[cfg(windows)]
fn boost_thread() {
    use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    // Windows' own class for audio threads, which full-screen games do not starve. It lasts as
    // long as the thread, which ends with the voice driver.
    let mut task = 0;
    // SAFETY: a constant name and a local index.
    if unsafe { AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task) }.is_ok() {
        return;
    }
    // SAFETY: the calling thread's own pseudo-handle, which needs no closing.
    if let Err(error) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) } {
        crate::cache::debug_log(&format!("voice thread priority: {error}"));
    }
}

#[cfg(not(windows))]
fn boost_thread() {}

/// Sample-rate conversion of interleaved audio with rubato's FFT resampler. A straight line
/// between samples (the simple way) adds harsh, metallic tones, worst from the 16 kHz of headset
/// microphones. It works on 10 ms chunks; what is left waits for the next call.
pub struct Resampler {
    /// `None` when the rates match.
    inner: Option<rubato::FftFixedIn<f32>>,
    channels: usize,
    chunk: usize,
    /// One buffer per channel.
    pending: Vec<Vec<f32>>,
    out: Vec<Vec<f32>>,
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        let chunk = (from as usize / 100).max(1);
        let inner = if from == to || from == 0 || to == 0 {
            None
        } else {
            rubato::FftFixedIn::new(from as usize, to as usize, chunk, 1, channels).ok()
        };
        let out = inner.as_ref().map(|r| r.output_buffer_allocate(true)).unwrap_or_default();
        Self { inner, channels, chunk, pending: vec![Vec::new(); channels], out }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let ch = self.channels;
        let input = &input[..input.len() / ch * ch];
        let Some(inner) = self.inner.as_mut() else {
            out.extend_from_slice(input);
            return;
        };
        for (c, plane) in self.pending.iter_mut().enumerate() {
            plane.extend(input.iter().skip(c).step_by(ch));
        }
        while self.pending[0].len() >= self.chunk {
            let Ok((_, written)) = inner.process_into_buffer(&self.pending, &mut self.out, None) else {
                // Cannot happen with these buffers; drop the audio rather than stall.
                self.pending.iter_mut().for_each(|plane| plane.clear());
                return;
            };
            for i in 0..written {
                out.extend(self.out.iter().map(|plane| plane[i]));
            }
            for plane in &mut self.pending {
                plane.drain(..self.chunk);
            }
        }
    }
}

/// Turns a device's channels into one. Most microphones carry the same voice on every channel
/// and are averaged; some leave a channel silent or out of phase, which averaging would halve or
/// cancel into a thin, hollow voice, so only the channels that agree with the loudest one are
/// used. Decided again every half second.
struct Downmix {
    channels: usize,
    window: usize,
    seen: usize,
    loudest: usize,
    used: Vec<bool>,
    /// Over the window, per channel: its energy, and its product with the loudest channel.
    energy: Vec<f64>,
    shared: Vec<f64>,
}

impl Downmix {
    fn new(channels: usize, rate: u32) -> Self {
        let channels = channels.max(1);
        Self {
            channels,
            window: (rate as usize / 2).max(1),
            seen: 0,
            loudest: 0,
            used: vec![true; channels],
            energy: vec![0.0; channels],
            shared: vec![0.0; channels],
        }
    }

    fn process(&mut self, interleaved: &[f32], out: &mut Vec<f32>) {
        let ch = self.channels;
        if ch == 1 {
            out.extend_from_slice(interleaved);
            return;
        }
        let count = self.used.iter().filter(|u| **u).count().max(1) as f32;
        for frame in interleaved.chunks_exact(ch) {
            let reference = frame[self.loudest] as f64;
            let mut sum = 0.0;
            for (c, sample) in frame.iter().enumerate() {
                let value = *sample as f64;
                self.energy[c] += value * value;
                self.shared[c] += value * reference;
                if self.used[c] {
                    sum += sample;
                }
            }
            out.push(sum / count);
        }
        self.seen += interleaved.len() / ch;
        if self.seen >= self.window {
            self.decide();
        }
    }

    fn decide(&mut self) {
        let loudest = (0..self.channels).max_by(|a, b| self.energy[*a].total_cmp(&self.energy[*b])).unwrap_or(0);
        let top = self.energy[loudest];
        // Only a window with sound in it says anything (above about -60 dBFS).
        if top / self.seen as f64 > 1e-6 {
            if loudest == self.loudest {
                let used: Vec<bool> = (0..self.channels)
                    .map(|c| {
                        let agreement = self.shared[c] / (self.energy[c] * top).sqrt().max(f64::MIN_POSITIVE);
                        c == loudest || (self.energy[c] > top * 0.1 && agreement > 0.5)
                    })
                    .collect();
                if used != self.used {
                    let names: Vec<String> = (0..self.channels).filter(|c| used[*c]).map(|c| (c + 1).to_string()).collect();
                    crate::cache::debug_log(&format!("microphone channels: using {} of {}", names.join(", "), self.channels));
                    self.used = used;
                }
            } else {
                // Agreement is measured against the loudest channel: measure again against it.
                self.loudest = loudest;
            }
        }
        self.seen = 0;
        self.energy.iter_mut().for_each(|e| *e = 0.0);
        self.shared.iter_mut().for_each(|s| *s = 0.0);
    }
}

/// Opens a microphone and hands each block it captures to `on_mono` as one channel (`Downmix`),
/// with the device's sample rate. `lost` runs when the device stops for good.
fn input_stream(
    device: &cpal::Device,
    mut on_mono: impl FnMut(&[f32], u32) + Send + 'static,
    lost: impl Fn() + Send + 'static,
) -> Result<cpal::Stream, String> {
    let supported = device.default_input_config().map_err(|e| t!("Microphone: {error}", error = e))?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    let rate = config.sample_rate;
    let mut downmix = Downmix::new(channels, rate);
    let mut interleaved = Vec::new();
    let mut mono = Vec::new();
    let mut on_samples = move |samples: &mut dyn Iterator<Item = f32>| {
        interleaved.clear();
        interleaved.extend(samples);
        mono.clear();
        downmix.process(&interleaved, &mut mono);
        on_mono(&mono, rate);
    };
    let error = device_error("microphone", lost);
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
            config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| on_samples(&mut data.iter().copied()),
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
            config,
            move |data: &[i16], _: &cpal::InputCallbackInfo| on_samples(&mut data.iter().map(|s| *s as f32 / 32_768.0)),
            error,
            None,
        ),
        cpal::SampleFormat::I32 => device.build_input_stream::<i32, _, _>(
            config,
            move |data: &[i32], _: &cpal::InputCallbackInfo| on_samples(&mut data.iter().map(|s| *s as f32 / 2_147_483_648.0)),
            error,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_input_stream::<u16, _, _>(
            config,
            move |data: &[u16], _: &cpal::InputCallbackInfo| on_samples(&mut data.iter().map(|s| (*s as f32 - 32_768.0) / 32_768.0)),
            error,
            None,
        ),
        other => return Err(t!("Microphone format {format} is not supported.", format = format!("{other:?}"))),
    }
    .map_err(|e| t!("Microphone: {error}", error = e))?;
    stream.play().map_err(|e| t!("Microphone: {error}", error = e))?;
    Ok(stream)
}

/// Noise suppression: RNNoise, a small neural network that tells a voice from steady noise
/// (fans, air conditioning, hum) and takes the noise out, on 10 ms frames of 48 kHz audio.
pub struct Denoiser {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    /// Samples waiting for a whole frame, at 16-bit scale as RNNoise wants them.
    pending: Vec<f32>,
    frame: Vec<f32>,
    warmed: bool,
    /// How sure RNNoise is that the last frames held a voice (0 to 1).
    pub speech: f32,
}

/// From this speech probability on, the gate takes a frame as the start of a voice.
const SPEECH: f32 = 0.75;
/// Once open, much less keeps it open: the ends of words, consonants and soft speech score low,
/// and closing on them cuts the voice to pieces.
const STILL_SPEECH: f32 = 0.3;
/// How much quieter than the threshold (as a factor, 9 dB) the voice may get once open.
const STILL_LOUD: f32 = 0.355;

const DENOISE_FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;

impl Default for Denoiser {
    fn default() -> Self {
        Self {
            state: nnnoiseless::DenoiseState::new(),
            pending: Vec::with_capacity(DENOISE_FRAME * 2),
            frame: vec![0.0; DENOISE_FRAME],
            warmed: false,
            speech: 0.0,
        }
    }
}

impl Denoiser {
    /// Cleans 48 kHz mono `input` (−1 to 1) into `out`, whole frames at a time; what is left
    /// (under 10 ms) waits for the next call. `speech` becomes the highest voice probability of
    /// the frames done (unchanged when none was).
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.pending.extend(input.iter().map(|s| s * 32_768.0));
        let mut start = 0;
        let mut speech: Option<f32> = None;
        while self.pending.len() - start >= DENOISE_FRAME {
            let probability = self.state.process_frame(&mut self.frame, &self.pending[start..start + DENOISE_FRAME]);
            speech = Some(speech.map_or(probability, |s| s.max(probability)));
            start += DENOISE_FRAME;
            if self.warmed {
                out.extend(self.frame.iter().map(|s| (s / 32_768.0).clamp(-1.0, 1.0)));
            } else {
                // The first frame carries fade-in artifacts.
                self.warmed = true;
                out.extend(std::iter::repeat_n(0.0, DENOISE_FRAME));
            }
        }
        self.pending.drain(..start);
        if let Some(speech) = speech {
            self.speech = speech;
        }
    }
}

/// Automatic gain control, as Discord has: brings a quiet microphone up and a loud one down to
/// an even speaking level. It listens only while the person talks and moves slowly, so it
/// follows the microphone and the distance to it, not each word; peaks are rounded off.
#[derive(Default)]
struct Leveler {
    gain_db: f32,
}

/// The level the loud parts of speech are brought to (RMS of 10 ms, dBFS).
const SPEAKING_LEVEL: f32 = -20.0;
const MOST_BOOST: f32 = 15.0;
const MOST_CUT: f32 = -12.0;

impl Leveler {
    /// Follows a block of voice.
    fn listen(&mut self, voice: &[f32]) {
        let level = decibels(rms(voice));
        if voice.is_empty() || level <= FLOOR_DB {
            return;
        }
        let wanted = (SPEAKING_LEVEL - level).clamp(MOST_CUT, MOST_BOOST);
        // Down quickly, so a shout does not stay loud; up slowly, so a soft word does not pump.
        let speed = if wanted < self.gain_db { 30.0 } else { 5.0 };
        let step = speed * voice.len() as f32 / RATE as f32;
        self.gain_db += (wanted - self.gain_db).clamp(-step, step);
    }

    fn apply(&self, samples: &mut [f32]) {
        let gain = linear(self.gain_db);
        for sample in samples {
            *sample = soft_clip(*sample * gain);
        }
    }
}

/// The microphone as it would be sent: at 48 kHz, through the `Denoiser` when it is on.
#[derive(Default)]
struct Voice {
    resampler: Option<Resampler>,
    resampled: Vec<f32>,
    denoiser: Option<Denoiser>,
    clean: Vec<f32>,
}

impl Voice {
    /// The block as it would be sent, and whether it is loud enough to send: above `threshold`,
    /// and with noise suppression on, also a voice (a fan never is, however loud). Both ask for
    /// less while the gate is `open`.
    fn process(&mut self, mono: &[f32], rate: u32, suppress: bool, threshold: f32, open: bool) -> (&[f32], bool) {
        let (threshold, speech) = if open { (threshold * STILL_LOUD, STILL_SPEECH) } else { (threshold, SPEECH) };
        self.resampled.clear();
        self.resampler.get_or_insert_with(|| Resampler::new(rate, RATE, 1)).process(mono, &mut self.resampled);
        let loud = |samples: &[f32]| !samples.is_empty() && rms(samples) >= threshold;
        if !suppress {
            // Starts afresh when turned back on.
            self.denoiser = None;
            return (&self.resampled, loud(&self.resampled));
        }
        self.clean.clear();
        let denoiser = self.denoiser.get_or_insert_with(Denoiser::default);
        denoiser.process(&self.resampled, &mut self.clean);
        let speaking = denoiser.speech >= speech;
        (&self.clean, speaking && loud(&self.clean))
    }
}

/// What the audio thread tells the call.
#[derive(Debug)]
pub enum Signal {
    /// The voice gate opened or closed.
    Speaking(bool),
    Failed(String),
    /// The microphone or speakers stopped (unplugged, or Windows moved to others): they have to
    /// be opened again.
    Lost,
}

/// What a device's stream does with an error: a hiccup is logged, a device that is gone is
/// reported once through `lost`.
fn device_error(what: &'static str, lost: impl Fn() + Send + 'static) -> impl FnMut(cpal::Error) + Send + 'static {
    let mut count = 0;
    let mut reported = false;
    move |error| {
        count += 1;
        log_count(count, &format!("{what} error: {error}"));
        let gone = matches!(error.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::DeviceChanged);
        if gone && !std::mem::replace(&mut reported, true) {
            lost();
        }
    }
}

/// Open devices; dropping this closes them.
pub struct Devices {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Devices {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Opens the microphone and speakers on their own thread (cpal streams must stay on the thread
/// that made them). The microphone feeds `mic`; `speaker` is drained at the output device's own
/// rate, which is written into it.
pub fn open(mic: Arc<MicQueue>, speaker: Arc<Buffer>, controls: Arc<Controls>, signals: UnboundedSender<Signal>) -> Devices {
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let (input_id, output_id) = controls.devices();
            let (input_device, input_note) = pick(true, input_id.as_deref());
            let (output_device, output_note) = pick(false, output_id.as_deref());
            let heard = Arc::new(AtomicU32::new(0));
            let input = input_device.ok_or_else(|| t!("No microphone found.").to_owned()).and_then(|device| {
                capture(&device, mic, controls.clone(), signals.clone(), heard.clone())
            });
            let output = output_device.ok_or_else(|| t!("No speakers found.").to_owned()).and_then(|device| {
                let signals = signals.clone();
                playback(&device, speaker, controls, move || {
                    let _ = signals.send(Signal::Lost);
                })
            });
            for note in [input_note, output_note].into_iter().flatten() {
                let _ = signals.send(Signal::Failed(note));
            }
            for error in [input.as_ref().err(), output.as_ref().err()].into_iter().flatten() {
                crate::cache::debug_log(error);
                let _ = signals.send(Signal::Failed(error.clone()));
            }
            // Keep the streams alive until the call ends, watching that the microphone delivers:
            // some drivers stop without an error (a headset changing its Bluetooth mode).
            let mut blocks = 0;
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(SILENT_DEVICE) {
                let now = heard.load(Ordering::Relaxed);
                if input.is_ok() && now == blocks {
                    // It worked and stopped, or never started; the latter is asked for once.
                    crate::cache::debug_log("microphone: nothing arrives from it; opening it again");
                    let _ = signals.send(Signal::Lost);
                    let _ = stopped.recv();
                    break;
                }
                blocks = now;
            }
            drop(input);
            drop(output);
        })
        .ok();
    Devices { stop: Some(stop), thread }
}

/// RMS of a block of samples.
fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// How much of what the microphone heard is kept for when the gate opens (`MicQueue::reveal`).
const PRE_ROLL: Duration = Duration::from_millis(80);

/// `heard` counts the blocks the device delivered.
fn capture(
    device: &cpal::Device,
    mic: Arc<MicQueue>,
    controls: Arc<Controls>,
    signals: UnboundedSender<Signal>,
    heard: Arc<AtomicU32>,
) -> Result<cpal::Stream, String> {
    if let Ok(config) = device.default_input_config() {
        // What the device delivers, for when someone sounds wrong in a call.
        crate::cache::debug_log(&format!(
            "microphone: {}, {} Hz, {} channels, {:?}",
            name_of(device),
            config.sample_rate(),
            config.channels(),
            config.sample_format()
        ));
    }
    let mut voice = Voice::default();
    let mut leveler = Leveler::default();
    let mut block = Vec::new();
    let mut before: VecDeque<f32> = VecDeque::with_capacity(frames(PRE_ROLL) + BLOCK);
    let mut gate_open = false;
    // Audio since the last loud block. Counted in samples and not by the clock: when the PC
    // stalls and the microphone's blocks come late, the voice in them still counts.
    let mut quiet = frames(HANGOVER);
    let lost = signals.clone();
    let on_block = move |mono: &[f32], rate: u32| {
        heard.fetch_add(1, Ordering::Relaxed);
        // The gate listens to what would be sent, so suppressed noise does not open it.
        let (samples, loud) = voice.process(mono, rate, controls.suppressing(), controls.threshold(), gate_open);
        if samples.is_empty() {
            return;
        }
        mic.note_block(samples.len());
        block.clear();
        block.extend_from_slice(samples);
        quiet = if loud { 0 } else { (quiet + block.len()).min(frames(HANGOVER)) };
        if controls.leveling() {
            if loud {
                leveler.listen(&block);
            }
            leveler.apply(&mut block);
        }
        let open = quiet < frames(HANGOVER) && !controls.silenced();
        if open != gate_open {
            gate_open = open;
            if open {
                mic.reveal(&before);
            }
            let _ = signals.send(Signal::Speaking(open));
        }
        if open {
            mic.push(&block);
        } else {
            mic.push_silence(block.len());
        }
        before.extend(&block);
        let extra = before.len().saturating_sub(frames(PRE_ROLL));
        before.drain(..extra);
    };
    input_stream(device, on_block, move || {
        let _ = lost.send(Signal::Lost);
    })
}

/// The microphone's level for the settings' sensitivity bar, measured while the settings are
/// open. Dropping it closes the microphone.
pub struct Meter {
    /// The loudest block since the last read (linear RMS as `f32` bits; positive floats order
    /// like their bits, so `fetch_max` works).
    peak: Arc<AtomicU32>,
    /// Whether the level is measured after noise suppression, as the voice would be sent.
    suppress: Arc<AtomicBool>,
    shown: f32,
    failed: Arc<Mutex<Option<String>>>,
    _devices: Devices,
}

impl Meter {
    /// Opens the microphone `input` (Windows' default for `None`); `repaint` runs when there is
    /// a new level to draw.
    pub fn open(input: Option<String>, suppress: bool, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let peak = Arc::new(AtomicU32::new(0));
        let suppress = Arc::new(AtomicBool::new(suppress));
        let failed = Arc::new(Mutex::new(None));
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let thread = {
            let (peak, failed, suppressing) = (peak.clone(), failed.clone(), suppress.clone());
            std::thread::Builder::new()
                .name("mic-meter".into())
                .spawn(move || {
                    let (device, note) = pick(true, input.as_deref());
                    let stream = device.ok_or_else(|| t!("No microphone found.").to_owned()).and_then(|device| {
                        let mut voice = Voice::default();
                        let measure = move |mono: &[f32], rate: u32| {
                            let (samples, _) = voice.process(mono, rate, suppressing.load(Ordering::Relaxed), 0.0, false);
                            if !samples.is_empty() {
                                peak.fetch_max(rms(samples).to_bits(), Ordering::Relaxed);
                                repaint();
                            }
                        };
                        input_stream(&device, measure, || {})
                    });
                    if let Some(problem) = stream.as_ref().err().cloned().or(note) {
                        *failed.lock().expect("meter lock") = Some(problem);
                    }
                    let _ = stopped.recv();
                    drop(stream);
                })
                .ok()
        };
        Self { peak, suppress, shown: FLOOR_DB, failed, _devices: Devices { stop: Some(stop), thread } }
    }

    /// Follows the noise suppression switch while the settings are open.
    pub fn set_suppression(&self, on: bool) {
        self.suppress.store(on, Ordering::Relaxed);
    }

    /// The level to draw now, in dBFS: it jumps up with the voice and falls back smoothly.
    pub fn level(&mut self) -> f32 {
        let peak = decibels(f32::from_bits(self.peak.swap(0, Ordering::Relaxed)));
        self.shown = peak.max(self.shown - 1.5);
        self.shown
    }

    /// Why the microphone could not be opened, if it could not.
    pub fn problem(&self) -> Option<String> {
        self.failed.lock().expect("meter lock").clone()
    }
}

fn playback(device: &cpal::Device, speaker: Arc<Buffer>, controls: Arc<Controls>, lost: impl Fn() + Send + 'static) -> Result<cpal::Stream, String> {
    let supported = device.default_output_config().map_err(|e| t!("Speakers: {error}", error = e))?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    speaker.rate.store(config.sample_rate, Ordering::Relaxed);
    // Wait for some audio after running dry, so playback does not crackle; more of it each time
    // the voices run dry in the middle of speech.
    let samples_in = move |time: Duration| config.sample_rate as usize * time.as_millis() as usize / 1000 * 2;
    let mut prime = samples_in(PRIME_START);
    let mut primed = false;
    // Samples played since the voices ran dry.
    let mut dry = usize::MAX;
    let mut stream_primed = false;
    let mut next_frame = move |out: &mut dyn FnMut(usize, f32)| {
        let mut samples = speaker.samples.lock().expect("audio buffer lock");
        if controls.deafened.load(Ordering::Relaxed) {
            samples.clear();
        }
        if !primed && samples.len() >= prime {
            primed = true;
            // Back within a moment: it was a gap in the speech, not its end.
            if dry < prime + samples_in(Duration::from_millis(60)) {
                prime = (prime + samples_in(Duration::from_millis(20))).min(samples_in(PRIME_MOST));
            }
        }
        let (mut left, mut right) = if primed && samples.len() >= 2 {
            (samples.pop_front().unwrap_or(0.0), samples.pop_front().unwrap_or(0.0))
        } else {
            if std::mem::take(&mut primed) {
                dry = 0;
            }
            dry = dry.saturating_add(2);
            (0.0, 0.0)
        };
        drop(samples);
        // Sounds and a watched stream's sound over the voices, clipped softly once.
        let (mut over_left, mut over_right) = (0.0, 0.0);
        let mut effects = speaker.effects.lock().expect("audio buffer lock");
        if controls.deafened.load(Ordering::Relaxed) {
            effects.clear();
        }
        if effects.len() >= 2 {
            over_left += effects.pop_front().unwrap_or(0.0);
            over_right += effects.pop_front().unwrap_or(0.0);
        }
        drop(effects);
        let mut stream = speaker.stream.lock().expect("audio buffer lock");
        if controls.deafened.load(Ordering::Relaxed) {
            stream.clear();
        }
        // Like the voices: a little waits before playing, so network jitter does not crackle.
        if !stream_primed && stream.len() >= samples_in(PRIME_START) {
            stream_primed = true;
        }
        if stream_primed && stream.len() >= 2 {
            over_left += stream.pop_front().unwrap_or(0.0);
            over_right += stream.pop_front().unwrap_or(0.0);
        } else {
            stream_primed = false;
        }
        drop(stream);
        if over_left != 0.0 || over_right != 0.0 {
            left = soft_clip(left + over_left);
            right = soft_clip(right + over_right);
        }
        for c in 0..channels {
            let value = match (channels, c) {
                (1, _) => (left + right) / 2.0,
                (_, 0) => left,
                (_, 1) => right,
                _ => 0.0,
            };
            out(c, value);
        }
    };
    let error = device_error("speaker", lost);
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    next_frame(&mut |c, v| frame[c] = v);
                }
            },
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            config,
            move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    next_frame(&mut |c, v| frame[c] = (v.clamp(-1.0, 1.0) * 32_767.0) as i16);
                }
            },
            error,
            None,
        ),
        other => return Err(t!("Speaker format {format} is not supported.", format = format!("{other:?}"))),
    }
    .map_err(|e| t!("Speakers: {error}", error = e))?;
    stream.play().map_err(|e| t!("Speakers: {error}", error = e))?;
    Ok(stream)
}

/// Empties a buffer, e.g. when deafening so stale audio does not play on undeafen.
pub fn flush(buffer: &Buffer) {
    buffer.clear();
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::Read;

    use crate::audio::*;

    #[test]
    fn a_watched_stream_never_falls_far_behind() {
        let buffer = Buffer::new(2, 48_000);
        // A second of sound arrives at once (the network held it back): only the newest fifth
        // of a second stays, whole stereo frames.
        let second: Vec<f32> = (0..96_000).map(|i| i as f32).collect();
        buffer.queue_stream(&second);
        let stream = buffer.stream.lock().unwrap();
        assert_eq!(stream.len(), 48_000 * 2 / 5);
        assert_eq!(stream.back(), Some(&95_999.0));
        assert_eq!(*stream.front().unwrap() as usize % 2, 0);
    }

    #[test]
    fn sounds_mix_over_each_other() {
        let buffer = Buffer::new(2, 48_000);
        buffer.mix(&[0.25; 4]);
        // A second sound starting at the same time adds to the first, and runs past it.
        buffer.mix(&[0.25; 6]);
        let effects: Vec<f32> = buffer.effects.lock().unwrap().iter().copied().collect();
        assert_eq!(effects, vec![0.5, 0.5, 0.5, 0.5, 0.25, 0.25]);
        buffer.clear();
        assert!(buffer.effects.lock().unwrap().is_empty());
    }

    /// Steady hiss like a fan's, at about -30 dBFS (a fixed sequence, so the test is repeatable).
    fn fan_noise(samples: usize) -> Vec<f32> {
        let mut seed = 0x2545_f491_u32;
        (0..samples)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 * 0.11 - 0.055
            })
            .collect()
    }

    fn tone(hz: f32, rate: u32, frames: usize, amplitude: f32) -> Vec<f32> {
        (0..frames).map(|i| amplitude * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).collect()
    }

    /// The strength of one frequency in `samples` (Goertzel), as an amplitude.
    fn strength(samples: &[f32], hz: f32, rate: u32) -> f32 {
        let w = std::f32::consts::TAU * hz / rate as f32;
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for sample in samples {
            let s = sample + 2.0 * w.cos() * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        (s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2).sqrt() * 2.0 / samples.len() as f32
    }

    #[test]
    fn the_denoiser_keeps_the_audio_length_in_whole_frames() {
        let mut denoiser = Denoiser::default();
        let mut out = Vec::new();
        denoiser.process(&vec![0.0; 1000], &mut out);
        assert_eq!(out.len(), 960, "two frames, 40 samples wait");
        denoiser.process(&vec![0.0; 440], &mut out);
        assert_eq!(out.len(), 1440, "the 40 waiting complete a frame");
    }

    #[test]
    fn the_denoiser_takes_out_steady_noise() {
        let noise = fan_noise(RATE as usize * 3);
        let mut denoiser = Denoiser::default();
        let mut out = Vec::new();
        denoiser.process(&noise, &mut out);
        // After it has learned the noise: the last second.
        let tail = RATE as usize;
        let before = decibels(rms(&noise[noise.len() - tail..]));
        let after = decibels(rms(&out[out.len() - tail..]));
        assert!(after < before - 10.0, "noise {before:.1} dBFS, after suppression {after:.1} dBFS");
    }

    #[test]
    fn a_fan_never_opens_the_voice_gate() {
        let noise = fan_noise(RATE as usize * 3);
        let mut voice = Voice::default();
        let mut opened = 0;
        let mut open = false;
        // In 10 ms blocks, as a microphone delivers them, with the gate at its most sensitive.
        for (i, block) in noise.chunks(480).enumerate() {
            let (_, loud) = voice.process(block, RATE, true, linear(FLOOR_DB), open);
            open = loud;
            if i >= 50 && loud {
                opened += 1;
            }
        }
        assert!(opened <= 5, "the gate opened {opened} times in 2.5 s of fan noise");
        // Without suppression the same noise is loud enough.
        let mut plain = Voice::default();
        assert!(plain.process(&noise[..480], RATE, false, linear(DEFAULT_SENSITIVITY), false).1);
    }

    #[test]
    fn an_open_gate_keeps_quiet_ends_of_words() {
        // 6 dB under what opens the gate: a trailing syllable, not a new one.
        let threshold = linear(DEFAULT_SENSITIVITY);
        let quiet = tone(200.0, RATE, 480, threshold * 2f32.sqrt() * 0.5);
        let mut voice = Voice::default();
        assert!(!voice.process(&quiet, RATE, false, threshold, false).1);
        assert!(voice.process(&quiet, RATE, false, threshold, true).1);
    }

    #[test]
    fn resampler_keeps_the_rate_ratio_and_the_level() {
        let mut resampler = Resampler::new(44_100, 48_000, 1);
        let mut out = Vec::new();
        let input = tone(1_000.0, 44_100, 44_100, 0.5);
        // In uneven blocks, as devices deliver them.
        for block in input.chunks(437) {
            resampler.process(block, &mut out);
        }
        // One second in, one second out, but for the last chunk still waiting.
        assert!((48_000 - out.len() as i64).abs() <= 480, "{}", out.len());
        let settled = &out[4_800..];
        assert!((rms(settled) - 0.5 / 2f32.sqrt()).abs() < 0.01, "level {}", rms(settled));
    }

    #[test]
    fn a_headset_microphone_is_converted_without_metallic_tones() {
        // A 1 kHz voice from a 16 kHz headset: a straight line between samples would add copies
        // of it at 15 and 17 kHz.
        let mut resampler = Resampler::new(16_000, 48_000, 1);
        let mut out = Vec::new();
        resampler.process(&tone(1_000.0, 16_000, 16_000, 0.5), &mut out);
        let settled = &out[4_800..];
        let voice = strength(settled, 1_000.0, RATE);
        let image = strength(settled, 15_000.0, RATE).max(strength(settled, 17_000.0, RATE));
        assert!(voice > 0.45, "voice {voice}");
        assert!(decibels(image / voice) < -60.0, "copies at {:.1} dB", decibels(image / voice));
    }

    #[test]
    fn stereo_resampling_keeps_the_channels_apart() {
        let mut resampler = Resampler::new(48_000, 44_100, 2);
        let mut out = Vec::new();
        let input: Vec<f32> = (0..9_600).flat_map(|_| [0.25, -0.25]).collect();
        resampler.process(&input, &mut out);
        let settled = &out[out.len() / 2..];
        assert!(settled.chunks_exact(2).all(|f| (f[0] - 0.25).abs() < 1e-3 && (f[1] + 0.25).abs() < 1e-3));
    }

    #[test]
    fn a_channel_out_of_phase_is_left_out() {
        let voice = tone(300.0, RATE, RATE as usize * 2, 0.3);
        let interleaved: Vec<f32> = voice.iter().flat_map(|s| [*s, -*s * 0.9]).collect();
        let mut downmix = Downmix::new(2, RATE);
        let mut out = Vec::new();
        for block in interleaved.chunks(2 * BLOCK) {
            downmix.process(block, &mut out);
        }
        // Averaged, the two would nearly cancel; after the first windows, only the loud one is used.
        let settled = &out[out.len() - RATE as usize / 2..];
        assert!((rms(settled) - rms(&voice)).abs() < 0.01, "{} vs {}", rms(settled), rms(&voice));
    }

    #[test]
    fn matching_channels_are_averaged_and_a_silent_one_dropped() {
        let voice = tone(300.0, RATE, RATE as usize * 2, 0.3);
        let mut downmix = Downmix::new(3, RATE);
        let interleaved: Vec<f32> = voice.iter().flat_map(|s| [*s, *s * 0.8, 0.0]).collect();
        let mut out = Vec::new();
        for block in interleaved.chunks(3 * BLOCK) {
            downmix.process(block, &mut out);
        }
        assert_eq!(downmix.used, [true, true, false]);
        let settled = &out[out.len() - RATE as usize / 2..];
        assert!((rms(settled) - rms(&voice) * 0.9).abs() < 0.01);
    }

    #[test]
    fn the_leveler_brings_a_quiet_voice_up_and_stops_at_its_limit() {
        let mut leveler = Leveler::default();
        let quiet = tone(300.0, RATE, BLOCK, linear(-40.0) * 2f32.sqrt());
        for _ in 0..1_000 {
            leveler.listen(&quiet);
        }
        assert!((leveler.gain_db - MOST_BOOST).abs() < 0.01, "{}", leveler.gain_db);
        let mut loud = tone(300.0, RATE, BLOCK, 0.99);
        for _ in 0..100 {
            leveler.listen(&loud);
        }
        assert!(leveler.gain_db < 0.0, "a loud voice is brought down: {}", leveler.gain_db);
        leveler.apply(&mut loud);
        assert!(loud.iter().all(|s| s.abs() <= 1.0));
    }

    #[test]
    fn soft_clip_keeps_quiet_audio_and_rounds_peaks() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.9), -0.9);
        assert!(soft_clip(3.0) <= 1.0 && soft_clip(3.0) > 0.95);
        assert!(soft_clip(-3.0) >= -1.0);
        assert!(soft_clip(0.95) < 0.95, "bent past the knee");
    }

    fn read_frames(source: &mut MicSource, frames: usize) -> Vec<f32> {
        let mut bytes = vec![0u8; frames * FRAME_BYTES];
        let n = source.read(&mut bytes).unwrap();
        bytes[..n].chunks_exact(FRAME_BYTES).map(|f| f32::from_le_bytes(f[..4].try_into().unwrap())).collect()
    }

    #[test]
    fn mic_source_never_ends_or_waits() {
        let queue = MicQueue::new();
        let mut source = MicSource::new(queue.clone());
        let started = std::time::Instant::now();
        let silence = read_frames(&mut source, 960);
        assert!(!silence.is_empty() && silence.iter().all(|s| *s == 0.0), "silence when nothing was captured");
        assert!(started.elapsed() < Duration::from_millis(5), "a read never waits for the microphone");
        // Below the margin it keeps giving silence.
        queue.push(&[0.25; BLOCK]);
        assert!(read_frames(&mut source, BLOCK).iter().all(|s| *s == 0.0));
        // With the margin waiting, the voice flows, one block per read at most.
        queue.push(&vec![0.25; frames(MARGIN_START)]);
        let voice = read_frames(&mut source, 960);
        assert_eq!(voice.len(), BLOCK);
        assert!(voice.iter().all(|s| *s == 0.25));
    }

    #[test]
    fn a_dry_queue_waits_to_refill_and_grows_its_margin() {
        let queue = MicQueue::new();
        let mut source = MicSource::new(queue.clone());
        queue.push(&vec![0.5; frames(MARGIN_START)]);
        while read_frames(&mut source, BLOCK).first() == Some(&0.5) {}
        assert_eq!(queue.gaps.load(Ordering::Relaxed), 1);
        assert!(queue.margin() > frames(MARGIN_START));
        // Not flowing again until the bigger margin is waiting.
        queue.push(&vec![0.5; frames(MARGIN_START)]);
        assert!(read_frames(&mut source, BLOCK).iter().all(|s| *s == 0.0));
    }

    #[test]
    fn silence_brings_the_queue_back_to_its_margin() {
        let queue = MicQueue::new();
        let talked = frames(Duration::from_millis(150));
        queue.push(&vec![0.5; talked]);
        queue.push_silence(BLOCK);
        assert_eq!(queue.samples.lock().unwrap().len(), talked, "no silence is added past the margin");
        let quiet = MicQueue::new();
        quiet.push_silence(10 * BLOCK);
        assert_eq!(quiet.samples.lock().unwrap().len(), quiet.margin() + BLOCK);
    }

    #[test]
    fn the_word_before_the_gate_opened_is_sent() {
        let queue = MicQueue::new();
        queue.push_silence(frames(MARGIN_START));
        let before: VecDeque<f32> = (0..frames(Duration::from_millis(80))).map(|i| i as f32).collect();
        queue.reveal(&before);
        let samples = queue.samples.lock().unwrap();
        // The waiting silence became the latest of what was heard, in order.
        assert_eq!(samples.back(), before.back());
        assert_eq!(samples.front(), before.get(before.len() - samples.len()));
    }
}
