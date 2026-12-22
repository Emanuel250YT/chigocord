//! The short sounds of a call: someone comes in, someone leaves, this account hangs up. They are
//! Discord's own, fetched once from its public site and kept in the app's data folder (they are
//! not part of this project); until they are there, two notes made here stand in for them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};

use crate::audio::RATE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chime {
    /// Someone, or this account, came into the call.
    Joined,
    /// Someone left it.
    Left,
    /// This account left it.
    Disconnected,
}

/// More at once would only be noise (a whole channel moved to another).
const MOST_AT_ONCE: usize = 3;
/// The real files are under 20 KB.
const LARGEST_FILE: usize = 512 << 10;

static PLAYING: AtomicUsize = AtomicUsize::new(0);

impl Chime {
    pub const ALL: [Chime; 3] = [Chime::Joined, Chime::Left, Chime::Disconnected];

    /// The file's name on discord.com/assets.
    fn asset(self) -> &'static str {
        match self {
            Chime::Joined => "5dd43c946894005258d85770f0d10cff",
            Chime::Left => "4fcfeb2cba26459c4750e60f626cebdc",
            Chime::Disconnected => "7e125dc075ec6e5ae796e4c3ab83abb3",
        }
    }

    fn file(self) -> PathBuf {
        crate::cache::data_dir().join("sounds").join(format!("{}.mp3", self.asset()))
    }

    /// The notes that stand in for it: coming in rises, leaving falls.
    fn notes(self) -> [f32; 2] {
        match self {
            Chime::Joined => [440.0, 659.26],
            Chime::Left => [587.33, 440.0],
            Chime::Disconnected => [440.0, 293.66],
        }
    }

    /// The stand-in, as stereo samples at `RATE`.
    fn synthesized(self) -> Vec<f32> {
        let rate = RATE as f32;
        let [first, second] = self.notes();
        let mut samples = Vec::with_capacity((rate * 0.9) as usize);
        for frame in 0..(rate * 0.45) as usize {
            let time = frame as f32 / rate;
            let note = |pitch: f32, at: f32| {
                let since = time - at;
                if since < 0.0 {
                    return 0.0;
                }
                (since / 0.005).min(1.0) * (-since / 0.07).exp() * (std::f32::consts::TAU * pitch * since).sin()
            };
            let value = (note(first, 0.0) + note(second, 0.11)) * 0.35;
            samples.extend([value, value]);
        }
        samples
    }

    /// Discord's sound once it is on disk, else the stand-in.
    fn samples(self) -> Arc<Vec<f32>> {
        static KEPT: OnceLock<Mutex<HashMap<Chime, Arc<Vec<f32>>>>> = OnceLock::new();
        let mut kept = KEPT.get_or_init(Default::default).lock().expect("chimes lock");
        if let Some(samples) = kept.get(&self) {
            return samples.clone();
        }
        match std::fs::read(self.file()).map_err(|e| e.to_string()).and_then(|bytes| crate::soundboard::decode(bytes, 1.0)) {
            Ok(samples) => {
                let samples = Arc::new(samples);
                kept.insert(self, samples.clone());
                samples
            }
            // Not kept, so the real one is used as soon as it arrives.
            Err(_) => Arc::new(self.synthesized()),
        }
    }
}

/// Fetches the sounds that are missing, on a thread of its own; called when a call starts.
pub fn fetch() {
    static ASKED: std::sync::Once = std::sync::Once::new();
    if Chime::ALL.iter().all(|chime| chime.file().exists()) {
        return;
    }
    ASKED.call_once(|| {
        let work = || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            runtime.block_on(async {
                for chime in Chime::ALL {
                    if !chime.file().exists()
                        && let Err(error) = download(chime).await
                    {
                        crate::cache::debug_log(&format!("chimes: {chime:?}: {error}"));
                    }
                }
            });
        };
        let _ = std::thread::Builder::new().name("chimes-fetch".into()).spawn(work);
    });
}

async fn download(chime: Chime) -> Result<(), String> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    let url = format!("https://discord.com/assets/{}.mp3", chime.asset());
    let mut response = http.get(url).send().await.and_then(reqwest::Response::error_for_status).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len() + chunk.len() > LARGEST_FILE {
            return Err("the file is too big".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    // Only a sound that plays is kept.
    crate::soundboard::decode(bytes.clone(), 1.0)?;
    let file = chime.file();
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    // Whole or not at all: a half-written file would never play.
    let part = file.with_extension("part");
    std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &file)).map_err(|e| e.to_string())
}

/// Plays `chime` once on the speakers chosen in the settings (`None`: Windows' default) at
/// `volume` (0..1), without holding anything up.
pub fn play(chime: Chime, output: Option<String>, volume: f32) {
    if PLAYING.fetch_add(1, Ordering::Relaxed) >= MOST_AT_ONCE {
        PLAYING.fetch_sub(1, Ordering::Relaxed);
        return;
    }
    let work = move || {
        if let Err(error) = sound(&chime.samples(), output.as_deref(), volume.clamp(0.0, 1.0)) {
            crate::cache::debug_log(&format!("chimes: {error}"));
        }
        PLAYING.fetch_sub(1, Ordering::Relaxed);
    };
    if std::thread::Builder::new().name("chime".into()).spawn(work).is_err() {
        PLAYING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The stereo frame `position` frames into `samples`, between the two nearest; `None` past the end.
fn frame_at(samples: &[f32], position: f64) -> Option<[f32; 2]> {
    let index = position as usize;
    let part = (position - index as f64) as f32;
    let frame = |i: usize| samples.get(i * 2..i * 2 + 2).map(|f| [f[0], f[1]]);
    let here = frame(index)?;
    let next = frame(index + 1).unwrap_or([0.0, 0.0]);
    Some([here[0] + (next[0] - here[0]) * part, here[1] + (next[1] - here[1]) * part])
}

fn sound(samples: &Arc<Vec<f32>>, output: Option<&str>, volume: f32) -> Result<(), String> {
    let device = crate::audio::output_device(output).ok_or("no speakers")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    let step = RATE as f64 / config.sample_rate as f64;
    let length = Duration::from_secs_f64(samples.len() as f64 / 2.0 / RATE as f64);
    let samples = samples.clone();
    let (finished, ended) = channel();
    let mut position = 0.0;
    let mut next = move || match frame_at(&samples, position) {
        Some([left, right]) => {
            position += step;
            [left * volume, right * volume]
        }
        None => {
            let _ = finished.send(());
            [0.0, 0.0]
        }
    };
    // Mono speakers get both sides; anything past the first two stays quiet.
    let spread = move |[left, right]: [f32; 2], channel: usize| match (channels, channel) {
        (1, _) => (left + right) / 2.0,
        (_, 0) => left,
        (_, 1) => right,
        _ => 0.0,
    };
    let error = |e: cpal::Error| crate::cache::debug_log(&format!("chimes: {e}"));
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for out in data.chunks_mut(channels) {
                    let frame = next();
                    out.iter_mut().enumerate().for_each(|(i, value)| *value = spread(frame, i));
                }
            },
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            config,
            move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                for out in data.chunks_mut(channels) {
                    let frame = next();
                    out.iter_mut().enumerate().for_each(|(i, value)| *value = (spread(frame, i) * 32_767.0) as i16);
                }
            },
            error,
            None,
        ),
        other => return Err(format!("speaker format {other:?} is not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    // The end, or a device that stopped asking for samples; then what it still holds plays out.
    let _ = ended.recv_timeout(length + Duration::from_secs(2));
    std::thread::sleep(Duration::from_millis(120));
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::chimes::*;

    #[test]
    fn stand_ins_sound_and_end_quietly() {
        for chime in Chime::ALL {
            let samples = chime.synthesized();
            let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((0.1..=1.0).contains(&peak), "{chime:?} peak {peak}");
            assert!(samples[samples.len() - 200..].iter().all(|s| s.abs() < 0.01), "{chime:?} ends in a click");
        }
        assert!(Chime::Joined.notes()[1] > Chime::Joined.notes()[0]);
        assert!(Chime::Left.notes()[1] < Chime::Left.notes()[0]);
    }

    #[test]
    fn frames_are_read_between_samples_and_end() {
        let samples = [0.0, 1.0, 1.0, 0.0];
        assert_eq!(frame_at(&samples, 0.5), Some([0.5, 0.5]));
        assert_eq!(frame_at(&samples, 1.0), Some([1.0, 0.0]));
        assert_eq!(frame_at(&samples, 2.0), None);
    }
}
