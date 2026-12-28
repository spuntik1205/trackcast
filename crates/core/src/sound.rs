//! Recorded voices: storing them, making them equally loud, and mixing them with the film.

use crate::i18n::t;
use anyhow::{Result, ensure};
use std::sync::Arc;

/// Longer recordings are refused, from a pack of friends as much as from a microphone.
pub const MAX_TAKE_SECONDS: u32 = 180;
const RATES: std::ops::RangeInclusive<u32> = 8_000..=192_000;
/// How long the original sound takes to fade away under a line, and to come back.
const FADE_MS: u64 = 40;

/// One voice, in mono.
#[derive(Clone, Debug, PartialEq)]
pub struct Voice {
    pub rate: u32,
    pub samples: Vec<f32>,
}

impl Voice {
    pub fn duration_ms(&self) -> u64 {
        self.samples.len() as u64 * 1000 / self.rate.max(1) as u64
    }

    /// 16-bit PCM, which every platform can read without a codec.
    pub fn to_wav(&self) -> Vec<u8> {
        let bytes = self.samples.len() as u32 * 2;
        let mut wav = Vec::with_capacity(44 + bytes as usize);
        wav.extend(b"RIFF");
        wav.extend((36 + bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(self.rate.to_le_bytes());
        wav.extend((self.rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(bytes.to_le_bytes());
        for sample in &self.samples {
            wav.extend(((sample.clamp(-1., 1.) * 32767.) as i16).to_le_bytes());
        }
        wav
    }

    /// Reads exactly what `to_wav` writes. Files from others go through here too.
    pub fn from_wav(wav: &[u8]) -> Result<Self> {
        let number = |at: usize| {
            let bytes = wav.get(at..at + 4)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?))
        };
        let is_plain = wav.get(..4) == Some(b"RIFF")
            && wav.get(8..24) == Some(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")
            && wav.get(32..40) == Some(b"\x02\0\x10\0data");
        let rate = number(24).filter(|rate| is_plain && RATES.contains(rate));
        let data = number(40).and_then(|length| wav.get(44..44 + length as usize));
        let (Some(rate), Some(data)) = (rate, data) else {
            anyhow::bail!(t("The recording could not be read"));
        };
        ensure!(
            data.len() as u64 <= rate as u64 * 2 * MAX_TAKE_SECONDS as u64,
            t("The recording is too long")
        );
        let pairs = data.as_chunks::<2>().0;
        let samples = pairs.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.);
        Ok(Self {
            rate,
            samples: samples.collect(),
        })
    }

    /// How much to amplify the voice so that all voices are about equally loud.
    pub fn leveling_gain(&self) -> f32 {
        const WANTED: f32 = 0.12;
        let window = (self.rate / 20).max(1) as usize;
        let power = |part: &[f32]| part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32;
        let mut powers: Vec<f32> = self.samples.chunks(window).map(power).collect();
        powers.sort_by(f32::total_cmp);
        // Only the parts where somebody speaks count, not the pauses.
        let spoken = &powers[powers.len() * 7 / 10..];
        let loudness = (spoken.iter().sum::<f32>() / spoken.len().max(1) as f32).sqrt();
        let peak = self.samples.iter().fold(0f32, |peak, s| peak.max(s.abs()));
        if loudness < 0.0005 {
            return 1.; // Silence would only become noise.
        }
        (WANTED / loudness).min(0.95 / peak).clamp(0.25, 12.)
    }

    /// The voice at another sample rate.
    pub fn resampled(&self, rate: u32) -> Vec<f32> {
        const HALF: f64 = 12.;
        /// Positions between two samples that the weights are worked out for.
        const STEPS: usize = 256;
        if rate == self.rate {
            return self.samples.clone();
        }
        let step = self.rate as f64 / rate as f64;
        // Going down, what the new rate cannot hold has to be filtered out.
        let cutoff = (1. / step).min(1.);
        let half = (HALF / cutoff).ceil() as usize;
        let weight = |x: f64| {
            let window = 0.5 + 0.5 * (std::f64::consts::PI * x / half as f64).cos();
            let angle = std::f64::consts::PI * x * cutoff;
            let wave = if angle.abs() < 1e-9 {
                1.
            } else {
                angle.sin() / angle
            };
            (wave * window * cutoff) as f32
        };
        let taps = half * 2;
        let weights: Vec<f32> = (0..=STEPS)
            .flat_map(|part| {
                let between = part as f64 / STEPS as f64;
                (0..taps).map(move |tap| (tap as f64 + 1. - half as f64) - between)
            })
            .map(weight)
            .collect();
        let mut padded = vec![0.; half];
        padded.extend(&self.samples);
        padded.extend(vec![0.; half + 1]);
        let length = (self.samples.len() as f64 / step) as usize;
        (0..length)
            .map(|index| {
                let at = index as f64 * step;
                let (whole, part) = (at as usize, at.fract() * STEPS as f64);
                let (row, rest) = (part as usize, part.fract() as f32);
                let near = &weights[row * taps..(row + 1) * taps];
                let next = &weights[(row + 1) * taps..(row + 2) * taps];
                let heard = &padded[whole + 1..whole + 1 + taps];
                let parts = heard.iter().zip(near.iter().zip(next));
                parts.map(|(s, (a, b))| s * (a + (b - a) * rest)).sum()
            })
            .collect()
    }
}

/// What is laid over the film.
#[derive(Clone)]
struct Laid {
    /// The frame it starts at, counted from the start of the film.
    start: u64,
    samples: Arc<Vec<f32>>,
    gain: f32,
}

/// What is heard on top of the film, and where the film itself gets quieter.
#[derive(Clone, Default)]
pub struct Mix {
    pub rate: u32,
    voices: Vec<Laid>,
    /// From, to, and how much is left of the original.
    quiet: Vec<(u64, u64, f32)>,
}

impl Mix {
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.voices.is_empty() && self.quiet.is_empty()
    }

    fn frame(&self, ms: u64) -> u64 {
        ms * self.rate as u64 / 1000
    }

    /// The samples have to be at the rate of the mix.
    pub fn add_voice(&mut self, start_ms: u64, samples: Arc<Vec<f32>>, gain: f32) {
        self.voices.push(Laid {
            start: self.frame(start_ms),
            samples,
            gain,
        });
    }

    /// Leaves `rest` of the original between the two moments, from 0 to 1.
    pub fn quieten(&mut self, start_ms: u64, end_ms: u64, rest: f32) {
        let range = (self.frame(start_ms), self.frame(end_ms), rest);
        self.quiet.push(range);
    }

    /// Changes stereo samples of the film, of which the first belongs to `first`.
    pub fn apply(&self, first: u64, stereo: &mut [f32]) {
        let last = first + stereo.len() as u64 / 2;
        let fade = self.frame(FADE_MS).max(1);
        let quiet = self.quiet.iter();
        let quiet: Vec<_> = quiet
            .filter(|(from, to, _)| *from < last + fade && to + fade > first)
            .collect();
        if !quiet.is_empty() {
            for (index, frame) in stereo.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let at = first + index as u64;
                let gain = quiet.iter().fold(1f32, |gain, (from, to, rest)| {
                    let outside = from.saturating_sub(at).max((at + 1).saturating_sub(*to));
                    let share = (outside as f32 / fade as f32).min(1.);
                    gain.min(rest + (1. - rest) * share)
                });
                frame[0] *= gain;
                frame[1] *= gain;
            }
        }
        // Cutting in the middle of a wave clicks.
        let edge = (self.rate as usize / 100).max(1);
        for voice in &self.voices {
            let length = voice.samples.len();
            let (from, to) = (
                first.max(voice.start),
                last.min(voice.start + length as u64),
            );
            for at in from..to {
                let here = (at - voice.start) as usize;
                let inside = here.min(length - 1 - here).min(edge) as f32 / edge as f32;
                let sample = voice.samples[here] * voice.gain * inside;
                let index = (at - first) as usize * 2;
                stereo[index] += sample;
                stereo[index + 1] += sample;
            }
        }
        for sample in stereo {
            *sample = limited(*sample);
        }
    }
}

/// Bends what is too loud instead of cutting it off.
fn limited(sample: f32) -> f32 {
    const FREE: f32 = 0.9;
    let over = sample.abs() - FREE;
    if over <= 0. {
        return sample;
    }
    let room = 1. - FREE;
    (FREE + room * (1. - (-over / room).exp())).copysign(sample)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f32, seconds: f32, loud: f32) -> Voice {
        let samples = (0..(rate as f32 * seconds) as usize)
            .map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * loud)
            .collect();
        Voice { rate, samples }
    }

    #[test]
    fn wav_files_round_trip_and_odd_ones_are_refused() {
        let voice = tone(44_100, 300., 0.5, 0.5);
        let wav = voice.to_wav();
        let back = Voice::from_wav(&wav).unwrap();
        assert_eq!((back.rate, back.samples.len()), (44_100, 22_050));
        let far = |(a, b): (&f32, &f32)| (a - b).abs() > 0.001;
        assert!(!voice.samples.iter().zip(&back.samples).any(far));
        for length in [0, 3, 30, 43, 100] {
            assert!(Voice::from_wav(&wav[..length]).is_err());
        }
        for at in [0, 8, 20, 22, 34, 36] {
            let mut wrong = wav.clone();
            wrong[at] ^= 0xff;
            wrong[at + 1] ^= 0xff;
            assert!(Voice::from_wav(&wrong).is_err(), "byte {at}");
        }
    }

    #[test]
    fn resampling_keeps_the_tone() {
        for (from, to) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (16_000, 48_000),
            (96_000, 48_000),
        ] {
            let there = tone(from, 440., 0.5, 0.5).resampled(to);
            let wanted = tone(to, 440., 0.5, 0.5).samples;
            assert!(there.len().abs_diff(wanted.len()) < 2);
            let middle = 1000..there.len() - 1000;
            let worst = middle
                .map(|i| (there[i] - wanted[i]).abs())
                .fold(0., f32::max);
            assert!(worst < 0.01, "{from} to {to}: {worst}");
        }
    }

    #[test]
    fn quiet_and_loud_voices_become_equally_loud() {
        let level = |loud| {
            let mut voice = tone(48_000, 200., 1., loud);
            voice.samples.extend(vec![0.; 40_000]);
            loud * voice.leveling_gain()
        };
        assert!((level(0.05) - level(0.5)).abs() < 0.01);
        assert_eq!(tone(48_000, 200., 1., 0.0001).leveling_gain(), 1.);
        assert!(
            Voice {
                rate: 48_000,
                samples: vec![]
            }
            .leveling_gain()
                == 1.
        );
    }

    #[test]
    fn the_mix_is_the_same_in_any_pieces() {
        let mut mix = Mix::new(1000);
        mix.add_voice(500, Arc::new(vec![0.25; 200]), 2.);
        mix.quieten(500, 700, 0.1);
        let film = vec![0.4f32; 4000];
        let mut whole = film.clone();
        mix.apply(0, &mut whole);
        let mut pieces = film;
        let mut first = 0;
        for piece in pieces.chunks_mut(74) {
            mix.apply(first, piece);
            first += piece.len() as u64 / 2;
        }
        assert_eq!(whole, pieces);
        assert_eq!((whole[0], whole[1998]), (0.4, 0.4));
        assert!((whole[1200] - (0.04 + 0.5)).abs() < 1e-6);
        assert!(whole.iter().all(|s| s.abs() <= 1.));
    }
}
