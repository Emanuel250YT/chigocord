//! The soundboard: Discord's sounds and each server's, played in voice channels and calls. A
//! sound someone plays arrives as an event; every client downloads it (MP3 or Ogg Vorbis, a few
//! seconds) and plays it itself, so it is decoded here and mixed over the call's audio.

use serde::Deserialize;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::discord::model::{Emoji, Id, nd};

/// The longest a sound plays; Discord keeps them to about five seconds.
const LONGEST_SECONDS: usize = 8;

/// Sample rates a sound may have: anything else is a broken or hostile file, refused before
/// its size could follow from it.
const RATES: std::ops::RangeInclusive<u32> = 8_000..=192_000;

/// The biggest sound file fetched; Discord takes uploads up to 512 KB.
pub const LARGEST_FILE: usize = 1024 * 1024;

/// A sound of the soundboard.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Sound {
    pub sound_id: Id,
    #[serde(default)]
    pub name: String,
    /// How loud it was uploaded to play, 0..1.
    #[serde(default = "full")]
    pub volume: f32,
    #[serde(default)]
    pub emoji_id: Option<Id>,
    #[serde(default)]
    pub emoji_name: Option<String>,
    /// The server it belongs to; Discord's own sounds have none.
    #[serde(default)]
    pub guild_id: Option<Id>,
    /// A server sound stops being available when the server loses its boosts.
    #[serde(default = "yes", deserialize_with = "nd")]
    pub available: bool,
}

fn full() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

impl Sound {
    pub fn emoji(&self) -> Option<Emoji> {
        (self.emoji_id.is_some() || self.emoji_name.is_some()).then(|| Emoji { id: self.emoji_id, name: self.emoji_name.clone(), animated: false })
    }
}

/// Where a sound's file is.
pub fn url(sound: Id) -> String {
    format!("https://cdn.discordapp.com/soundboard-sounds/{sound}")
}

/// A sound's file as stereo samples at the call's rate (`crate::audio::RATE`), at `volume`.
pub fn decode(bytes: Vec<u8>, volume: f32) -> Result<Vec<f32>, String> {
    let source = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let probed = symphonia::default::get_probe()
        .format(&Hint::new(), source, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("not a sound: {e}"))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("no audio in the file")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
    let volume = volume.clamp(0.0, 1.0);
    let mut rate: Option<u32> = None;
    let mut stereo = Vec::new();
    let mut buffer: Option<SampleBuffer<f32>> = None;
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged frame is skipped, as players do.
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(error) => return Err(error.to_string()),
        };
        let spec = *decoded.spec();
        // One rate for the whole sound, and a sane one.
        if !RATES.contains(&spec.rate) || rate.is_some_and(|rate| rate != spec.rate) {
            return Err(format!("unusable sample rate {}", spec.rate));
        }
        rate = Some(spec.rate);
        let channels = spec.channels.count().max(1);
        let samples = buffer.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
        if samples.capacity() < decoded.capacity() * channels {
            *samples = SampleBuffer::new(decoded.capacity() as u64, spec);
        }
        samples.copy_interleaved_ref(decoded);
        for frame in samples.samples().chunks(channels) {
            let (left, right) = if channels == 1 { (frame[0], frame[0]) } else { (frame[0], frame[1]) };
            stereo.extend([left * volume, right * volume]);
        }
        let longest = spec.rate as usize * 2 * LONGEST_SECONDS;
        if stereo.len() >= longest {
            stereo.truncate(longest);
            break;
        }
    }
    match rate {
        Some(rate) if !stereo.is_empty() => Ok(to_rate(&stereo, rate, crate::audio::RATE)),
        _ => Err("the sound is empty".into()),
    }
}

/// Stereo samples from one rate to another, the tail included.
pub fn to_rate(stereo: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to {
        return stereo.to_vec();
    }
    let mut resampler = crate::audio::Resampler::new(from, to, 2);
    let mut out = Vec::with_capacity(stereo.len() * to as usize / from.max(1) as usize + 64);
    resampler.process(stereo, &mut out);
    // The resampler works in 10 ms pieces; silence pushes the last one through.
    resampler.process(&vec![0.0; (from as usize / 100 + 1) * 2 * 2], &mut out);
    out
}

#[cfg(test)]
mod tests {
    use crate::soundboard::{Sound, decode, to_rate};

    /// A WAV file of `seconds` of a 440 Hz tone, mono, 16-bit.
    fn wav(rate: u32, seconds: f32) -> Vec<u8> {
        let frames = (rate as f32 * seconds) as u32;
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + frames * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * 2).to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((frames * 2).to_le_bytes());
        for i in 0..frames {
            let value = (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin() * 16_000.0;
            bytes.extend((value as i16).to_le_bytes());
        }
        bytes
    }

    #[test]
    fn sounds_are_parsed_with_their_defaults() {
        let sound: Sound = serde_json::from_str(r#"{"name":"quack","sound_id":"1","volume":1.0,"emoji_id":null,"emoji_name":"🦆","available":true}"#).unwrap();
        assert_eq!(sound.sound_id.0, 1);
        assert_eq!(sound.emoji().and_then(|e| e.name).as_deref(), Some("🦆"));
        let bare: Sound = serde_json::from_str(r#"{"sound_id":"2"}"#).unwrap();
        assert!(bare.available && bare.volume == 1.0 && bare.emoji().is_none());
    }

    #[test]
    fn rates_change_without_losing_the_end() {
        let stereo = vec![0.5; 44_100 * 2];
        let out = to_rate(&stereo, 44_100, 48_000);
        // One second stays one second (plus the flushed tail), still stereo.
        assert_eq!(out.len() % 2, 0);
        assert!(out.len() >= 48_000 * 2 && out.len() < 48_000 * 2 + 4_000, "{}", out.len());
    }

    /// `CHIGOCORD_SOUND=<file> cargo test real_sound -- --ignored`: a sound downloaded from
    /// Discord's CDN (MP3 or Ogg) decodes.
    #[test]
    #[ignore]
    fn real_sound() {
        let path = std::env::var("CHIGOCORD_SOUND").expect("CHIGOCORD_SOUND");
        let samples = decode(std::fs::read(path).unwrap(), 1.0).unwrap();
        let seconds = samples.len() as f32 / 2.0 / crate::audio::RATE as f32;
        let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        println!("decoded {seconds:.2} s, peak {peak:.2}");
        assert!(seconds > 0.2 && peak > 0.05);
    }

    #[test]
    fn files_decode_to_stereo_at_the_call_rate() {
        // The PCM reader is always built in; MP3 and Vorbis go through the same path.
        let samples = decode(wav(24_000, 0.5), 0.5).unwrap();
        assert!(samples.len() >= 48_000 && samples.len() < 48_000 + 4_000, "{}", samples.len());
        let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.2 && peak < 0.3, "{peak}");
        assert!(decode(b"not a sound".to_vec(), 1.0).is_err());
    }

    #[test]
    fn hostile_files_are_refused_or_cut() {
        // A sample rate no sound has is refused before anything is sized from it.
        let mut fake = wav(24_000, 0.1);
        fake[24..28].copy_from_slice(&4_000_000_000u32.to_le_bytes());
        assert!(decode(fake, 1.0).is_err());
        // A long sound stops at the longest a sound plays, and the volume stays at most full.
        let samples = decode(wav(8_000, 12.0), 50.0).unwrap();
        let seconds = samples.len() as f32 / 2.0 / crate::audio::RATE as f32;
        assert!((7.9..8.2).contains(&seconds), "{seconds}");
        assert!(samples.iter().all(|s| s.abs() <= 1.0));
    }
}
