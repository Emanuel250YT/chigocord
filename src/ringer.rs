//! Call sounds: a ringtone while a call rings this account and a softer ring back while this
//! account calls someone. They are made here from a few sine notes (no sound files) and play
//! on a speaker stream of their own that exists only while they ring.

use std::sync::mpsc::{Receiver, Sender, channel};

use cpal::traits::{DeviceTrait, StreamTrait};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Someone is calling this account.
    Incoming,
    /// This account is calling someone who has not answered yet.
    Outgoing,
}

/// One note of a tone: when it starts in the loop (seconds), its pitch (Hz) and how long it
/// rings out (the decay time, seconds).
struct Note {
    at: f32,
    pitch: f32,
    decay: f32,
}

impl Tone {
    /// How long one round of the tone lasts, silence included.
    fn period(self) -> f32 {
        match self {
            Tone::Incoming => 2.2,
            Tone::Outgoing => 3.2,
        }
    }

    fn loudness(self) -> f32 {
        match self {
            Tone::Incoming => 0.24,
            Tone::Outgoing => 0.12,
        }
    }

    fn notes(self) -> &'static [Note] {
        match self {
            // A rising E major arpeggio, twice: bright enough to hear over a game.
            Tone::Incoming => &[
                Note { at: 0.00, pitch: 659.26, decay: 0.16 },
                Note { at: 0.14, pitch: 830.61, decay: 0.16 },
                Note { at: 0.28, pitch: 987.77, decay: 0.30 },
                Note { at: 0.70, pitch: 659.26, decay: 0.16 },
                Note { at: 0.84, pitch: 830.61, decay: 0.16 },
                Note { at: 0.98, pitch: 987.77, decay: 0.30 },
            ],
            // Two low, soft notes.
            Tone::Outgoing => &[Note { at: 0.00, pitch: 440.00, decay: 0.35 }, Note { at: 0.30, pitch: 554.37, decay: 0.45 }],
        }
    }

    /// The tone's sample at `time` seconds from its start, in -1..1.
    pub fn sample(self, time: f32) -> f32 {
        let t = time % self.period();
        let mut value = 0.0;
        for note in self.notes() {
            let since = t - note.at;
            if !(0.0..note.decay * 6.0).contains(&since) {
                continue;
            }
            // A soft 5 ms start, then a bell-like fade; the octave above fades faster.
            let envelope = (since / 0.005).min(1.0) * (-since / note.decay).exp();
            let phase = std::f32::consts::TAU * note.pitch * since;
            value += envelope * (phase.sin() + 0.25 * (2.0 * phase).sin() * (-since / (note.decay * 0.4)).exp());
        }
        (value * self.loudness()).clamp(-1.0, 1.0)
    }
}

/// A tone playing; dropping it stops the sound and closes its speaker stream.
pub struct Ringer {
    pub tone: Tone,
    _stop: Sender<()>,
}

impl Ringer {
    /// Starts `tone` on the speakers chosen in the settings (`None`: Windows' default) at
    /// `volume` (0..1). Opening the speakers happens on its own thread.
    pub fn start(tone: Tone, output: Option<String>, volume: f32) -> Ringer {
        let (stop, stopped) = channel();
        std::thread::Builder::new()
            .name("ringer".into())
            .spawn(move || {
                if let Err(error) = play(tone, output.as_deref(), volume, stopped) {
                    crate::cache::debug_log(&format!("ringer: {error}"));
                }
            })
            .ok();
        Ringer { tone, _stop: stop }
    }
}

fn play(tone: Tone, output: Option<&str>, volume: f32, stopped: Receiver<()>) -> Result<(), String> {
    let device = crate::audio::output_device(output).ok_or("no speakers")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    let rate = config.sample_rate as f32;
    let volume = volume.clamp(0.0, 1.0);
    let mut frame = 0u64;
    let mut next = move || {
        let value = tone.sample(frame as f32 / rate) * volume;
        frame += 1;
        value
    };
    let error = |e: cpal::Error| crate::cache::debug_log(&format!("ringer: {e}"));
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for out in data.chunks_mut(channels) {
                    out.fill(next());
                }
            },
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            config,
            move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                for out in data.chunks_mut(channels) {
                    out.fill((next() * 32_767.0) as i16);
                }
            },
            error,
            None,
        ),
        other => return Err(format!("speaker format {other:?} is not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    // Rings until the `Ringer` is dropped.
    let _ = stopped.recv();
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::ringer::Tone;

    #[test]
    fn tones_ring_and_rest() {
        for tone in [Tone::Incoming, Tone::Outgoing] {
            let rate = 48_000.0;
            let samples: Vec<f32> = (0..(tone.period() * rate) as usize).map(|i| tone.sample(i as f32 / rate)).collect();
            assert!(samples.iter().all(|s| s.abs() <= 1.0));
            // It sounds at the start of each round and is quiet at its end.
            let peak = samples[..(0.3 * rate) as usize].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak > 0.1, "{tone:?} peak {peak}");
            let tail = samples[samples.len() - 2_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(tail < 0.01, "{tone:?} tail {tail}");
            // No click where it starts again.
            assert!(tone.sample(0.0).abs() < 0.01);
        }
    }
}
