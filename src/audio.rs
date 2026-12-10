//! Microphone and speakers for calls. The voice driver speaks 48 kHz stereo f32; devices use
//! whatever Windows gives them, so audio is converted on the way in and out.
//!
//! The microphone also runs a simple voice-activity gate, so silence is not transmitted and
//! others see the speaking ring only while the person talks, as in Discord.
//!
//! The person picks the microphone and speakers in the settings (Windows' defaults otherwise),
//! and the gate's level, which the settings show next to a live meter.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use songbird::input::core::io::MediaSource;
use tokio::sync::mpsc::UnboundedSender;

pub const RATE: u32 = 48_000;
/// The most audio kept waiting in either direction; older samples are dropped beyond it.
const MAX_BUFFERED: Duration = Duration::from_millis(200);
/// How long the gate stays open after the voice drops below the threshold.
const HANGOVER: Duration = Duration::from_millis(400);

/// The voice gate's default level, in dBFS.
pub const DEFAULT_SENSITIVITY: f32 = -45.0;
/// The quietest level the sensitivity bar shows.
pub const FLOOR_DB: f32 = -80.0;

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
    /// The microphone and speakers to open, as in `Prefs`.
    devices: Mutex<(Option<String>, Option<String>)>,
}

impl Controls {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            threshold: AtomicU32::new(linear(DEFAULT_SENSITIVITY).to_bits()),
            suppress: AtomicBool::new(true),
            ..Default::default()
        })
    }

    fn suppressing(&self) -> bool {
        self.suppress.load(Ordering::Relaxed)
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

    /// Takes the person's choices; `true` when the devices changed and must be reopened.
    pub fn apply(&self, prefs: &Prefs) -> bool {
        self.threshold.store(linear(prefs.sensitivity).to_bits(), Ordering::Relaxed);
        self.suppress.store(prefs.noise_suppression, Ordering::Relaxed);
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
            let what = if input { "microphone" } else { "speakers" };
            (fallback(), Some(format!("The {what} chosen in Settings is not connected; using Windows' default.")))
        }
    }
}

/// Interleaved f32 samples between a device callback and the voice driver.
pub struct Buffer {
    samples: Mutex<VecDeque<f32>>,
    ready: Condvar,
    channels: usize,
    rate: AtomicU32,
}

impl Buffer {
    pub fn new(channels: usize, rate: u32) -> Arc<Self> {
        Arc::new(Self { samples: Mutex::new(VecDeque::new()), ready: Condvar::new(), channels, rate: AtomicU32::new(rate) })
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
        self.ready.notify_one();
    }

    fn clear(&self) {
        self.samples.lock().expect("audio buffer lock").clear();
    }
}

/// The microphone as a byte stream for songbird's raw f32 input. Reads wait briefly for audio
/// and fall back to silence, so a stalled device never ends the track.
pub struct MicSource {
    buffer: Arc<Buffer>,
}

impl MicSource {
    pub fn new(buffer: Arc<Buffer>) -> Self {
        Self { buffer }
    }
}

impl Read for MicSource {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let wanted = (out.len() / 4).max(1);
        let samples = self.buffer.samples.lock().expect("audio buffer lock");
        let (mut samples, _) = self
            .buffer
            .ready
            .wait_timeout_while(samples, Duration::from_millis(30), |s| s.is_empty())
            .expect("audio buffer lock");
        if samples.is_empty() {
            // 10 ms of silence.
            let silence = (RATE as usize / 100 * self.buffer.channels).min(wanted);
            out[..silence * 4].fill(0);
            return Ok(silence * 4);
        }
        let n = wanted.min(samples.len());
        for (chunk, sample) in out.chunks_exact_mut(4).zip(samples.drain(..n)) {
            chunk.copy_from_slice(&sample.to_le_bytes());
        }
        Ok(n * 4)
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

/// Linear resampling of interleaved frames, keeping its position across calls.
pub struct Resampler {
    /// Input frames per output frame.
    step: f64,
    position: f64,
    channels: usize,
    last: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        Self { step: from as f64 / to as f64, position: 0.0, channels, last: vec![0.0; channels] }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let ch = self.channels;
        let frames = input.len() / ch;
        if frames == 0 {
            return;
        }
        if (self.step - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(&input[..frames * ch]);
            return;
        }
        // Frame 0 is the last one of the previous call, frames 1..=n are this input.
        let frame = |i: usize, c: usize| if i == 0 { self.last[c] } else { input[(i - 1) * ch + c] };
        while self.position + 1.0 <= frames as f64 {
            let i = self.position as usize;
            let t = (self.position - i as f64) as f32;
            for c in 0..ch {
                out.push(frame(i, c) * (1.0 - t) + frame(i + 1, c) * t);
            }
            self.position += self.step;
        }
        self.position -= frames as f64;
        self.last.copy_from_slice(&input[(frames - 1) * ch..frames * ch]);
    }
}

/// What the audio thread tells the call.
#[derive(Debug)]
pub enum Signal {
    /// The voice gate opened or closed.
    Speaking(bool),
    Failed(String),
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

/// Opens the default microphone and speakers on their own thread (cpal streams must stay on
/// the thread that made them). The mic feeds `mic` at 48 kHz stereo; `speaker` is drained at
/// the output device's own rate, which is written into it.
pub fn open(mic: Arc<Buffer>, speaker: Arc<Buffer>, controls: Arc<Controls>, signals: UnboundedSender<Signal>) -> Devices {
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let (input_id, output_id) = controls.devices();
            let (input_device, input_note) = pick(true, input_id.as_deref());
            let (output_device, output_note) = pick(false, output_id.as_deref());
            if let Some(device) = &input_device {
                crate::cache::debug_log(&format!("microphone: {}", name_of(device)));
            }
            let input = input_device.ok_or_else(|| "No microphone found.".to_owned()).and_then(|device| {
                capture(&device, mic, controls.clone(), signals.clone())
            });
            let output = output_device.ok_or_else(|| "No speakers found.".to_owned()).and_then(|device| {
                playback(&device, speaker, controls)
            });
            for note in [input_note, output_note].into_iter().flatten() {
                let _ = signals.send(Signal::Failed(note));
            }
            for error in [input.as_ref().err(), output.as_ref().err()].into_iter().flatten() {
                crate::cache::debug_log(error);
                let _ = signals.send(Signal::Failed(error.clone()));
            }
            // Keep the streams alive until the call ends.
            let _ = stopped.recv();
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

/// Opens a microphone and hands each block it captures to `on_mono` as mono f32, with the
/// device's sample rate.
fn input_stream(device: &cpal::Device, mut on_mono: impl FnMut(&[f32], u32) + Send + 'static) -> Result<cpal::Stream, String> {
    let supported = device.default_input_config().map_err(|e| format!("Microphone: {e}"))?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    let rate = config.sample_rate;
    let mut mono = Vec::new();
    let mut on_samples = move |samples: &mut dyn Iterator<Item = f32>| {
        mono.clear();
        let mut frame_sum = 0.0;
        for (i, sample) in samples.enumerate() {
            frame_sum += sample;
            if i % channels == channels - 1 {
                mono.push(frame_sum / channels as f32);
                frame_sum = 0.0;
            }
        }
        on_mono(&mono, rate);
    };
    let error = |e: cpal::Error| crate::cache::debug_log(&format!("microphone error: {e}"));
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
        other => return Err(format!("Microphone format {other:?} is not supported.")),
    }
    .map_err(|e| format!("Microphone: {e}"))?;
    stream.play().map_err(|e| format!("Microphone: {e}"))?;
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

/// From this speech probability on, the gate treats a frame as voice.
const SPEECH: f32 = 0.75;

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
    /// and with noise suppression on, also a voice (a fan never is, however loud).
    fn process(&mut self, mono: &[f32], rate: u32, suppress: bool, threshold: f32) -> (&[f32], bool) {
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
        let speaking = denoiser.speech >= SPEECH;
        (&self.clean, speaking && loud(&self.clean))
    }
}

fn capture(device: &cpal::Device, mic: Arc<Buffer>, controls: Arc<Controls>, signals: UnboundedSender<Signal>) -> Result<cpal::Stream, String> {
    let mut voice = Voice::default();
    let mut stereo = Vec::new();
    let mut gate_open = false;
    let mut last_loud = Instant::now() - HANGOVER;
    input_stream(device, move |mono, rate| {
        // The gate listens to what would be sent, so suppressed noise does not open it.
        let (samples, loud) = voice.process(mono, rate, controls.suppressing(), controls.threshold());
        if loud {
            last_loud = Instant::now();
        }
        let open = last_loud.elapsed() < HANGOVER && !controls.silenced();
        if open != gate_open {
            gate_open = open;
            let _ = signals.send(Signal::Speaking(open));
        }
        stereo.clear();
        for sample in samples {
            let value = if open { *sample } else { 0.0 };
            stereo.push(value);
            stereo.push(value);
        }
        mic.push(&stereo);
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
                    let stream = device.ok_or_else(|| "No microphone found.".to_owned()).and_then(|device| {
                        let mut voice = Voice::default();
                        input_stream(&device, move |mono, rate| {
                            let (samples, _) = voice.process(mono, rate, suppressing.load(Ordering::Relaxed), 0.0);
                            if !samples.is_empty() {
                                peak.fetch_max(rms(samples).to_bits(), Ordering::Relaxed);
                                repaint();
                            }
                        })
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

fn playback(device: &cpal::Device, speaker: Arc<Buffer>, controls: Arc<Controls>) -> Result<cpal::Stream, String> {
    let supported = device.default_output_config().map_err(|e| format!("Speakers: {e}"))?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    speaker.rate.store(config.sample_rate, Ordering::Relaxed);
    // Wait for ~60 ms of audio after running dry, so playback does not crackle.
    let prime = (config.sample_rate as usize * 60 / 1000) * 2;
    let mut primed = false;
    let mut next_frame = move |out: &mut dyn FnMut(usize, f32)| {
        let mut samples = speaker.samples.lock().expect("audio buffer lock");
        if controls.deafened.load(Ordering::Relaxed) {
            samples.clear();
        }
        if !primed && samples.len() >= prime {
            primed = true;
        }
        let (left, right) = if primed && samples.len() >= 2 {
            (samples.pop_front().unwrap_or(0.0), samples.pop_front().unwrap_or(0.0))
        } else {
            primed = false;
            (0.0, 0.0)
        };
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
    let error = |e: cpal::Error| crate::cache::debug_log(&format!("speaker error: {e}"));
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
        other => return Err(format!("Speaker format {other:?} is not supported.")),
    }
    .map_err(|e| format!("Speakers: {e}"))?;
    stream.play().map_err(|e| format!("Speakers: {e}"))?;
    Ok(stream)
}

/// Empties a buffer, e.g. when deafening so stale audio does not play on undeafen.
pub fn flush(buffer: &Buffer) {
    buffer.clear();
}

#[cfg(test)]
mod tests {
    use crate::audio::*;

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
        // In 10 ms blocks, as a microphone delivers them, with the gate at its most sensitive.
        for (i, block) in noise.chunks(480).enumerate() {
            let (_, loud) = voice.process(block, RATE, true, linear(FLOOR_DB));
            if i >= 50 && loud {
                opened += 1;
            }
        }
        assert!(opened <= 5, "the gate opened {opened} times in 2.5 s of fan noise");
        // Without suppression the same noise is loud enough.
        let mut plain = Voice::default();
        assert!(plain.process(&noise[..480], RATE, false, linear(DEFAULT_SENSITIVITY)).1);
    }

    #[test]
    fn resampler_keeps_the_rate_ratio() {
        let mut resampler = Resampler::new(44_100, 48_000, 1);
        let mut out = Vec::new();
        let input = vec![0.5; 441];
        for _ in 0..100 {
            resampler.process(&input, &mut out);
        }
        // One second in, one second out (within a frame).
        assert!((out.len() as i64 - 48_000).abs() <= 1, "{}", out.len());
        // The first frames ease in from the silence before the stream started.
        assert!(out.iter().skip(2).all(|s| (*s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn mic_source_never_ends() {
        let buffer = Buffer::new(2, RATE);
        let mut source = MicSource::new(buffer.clone());
        let mut bytes = [1u8; 64];
        let n = source.read(&mut bytes).unwrap();
        assert!(n > 0 && bytes[..n].iter().all(|b| *b == 0), "silence when nothing was captured");
        buffer.push(&[0.25, -0.25]);
        let n = source.read(&mut bytes).unwrap();
        assert_eq!(n, 8);
        assert_eq!(f32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0.25);
    }
}
