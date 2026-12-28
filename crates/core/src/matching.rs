//! Compares when, and how loudly, somebody speaks with the original. What is said and what
//! the voice is like do not matter.

use crate::{media::PEAK_RATE, sound::Voice};

/// How long one value stands for.
pub const STEP_MS: u64 = 1000 / PEAK_RATE;
/// So much earlier or later nobody notices, in steps.
const TOLERANCE: usize = 4;
/// Fewer steps than this say nothing.
const LEAST: usize = 25;

/// The loudest sample in every step of the film from `from_ms` on. `start_ms` is where the
/// voice begins, and silence fills what comes before.
pub fn peaks(voice: &Voice, start_ms: u64, from_ms: u64) -> Vec<f32> {
    let rate = voice.rate as u64;
    let sample = |ms: u64| (ms.saturating_sub(start_ms) * rate / 1000) as usize;
    let end_ms = start_ms + voice.duration_ms();
    let steps = end_ms.saturating_sub(from_ms).div_ceil(STEP_MS);
    let peak = |step| {
        let at = from_ms + step * STEP_MS;
        let last = sample(at + STEP_MS).min(voice.samples.len());
        let part = &voice.samples[sample(at).min(last)..last];
        part.iter().fold(0f32, |peak, s| peak.max(s.abs()))
    };
    (0..steps).map(peak).collect()
}

/// How well a voice follows the original of a line, from 0 to 1. The voice may still be
/// going on. `None` as long as there is too little to compare.
pub fn score(original: &[f32], voice: &[f32]) -> Option<f32> {
    let length = original.len().min(voice.len());
    if length < LEAST.min(original.len()) {
        return None;
    }
    // The whole line is known, so its loudness is measured by all of it.
    let original = &activity(original)?[..length];
    let Some(voice) = activity(&voice[..length]) else {
        let spoken = original.iter().sum::<f32>();
        return (spoken > 1.).then_some(0.); // Nothing was said where something should be.
    };
    let nearest = |value: f32, others: &[f32], at: usize| {
        let near = at.saturating_sub(TOLERANCE)..(at + TOLERANCE + 1).min(length);
        let distances = others[near].iter().map(|other| (other - value).abs());
        distances.fold(1f32, f32::min)
    };
    let (mut wrong, mut all) = (0., 0.);
    for at in 0..length {
        let there = nearest(original[at], &voice, at);
        let back = nearest(voice[at], original, at);
        wrong += there.max(back);
        all += original[at].max(voice[at]);
    }
    (all > 1.).then(|| (1. - wrong / all).clamp(0., 1.))
}

/// How much is spoken at every step, from 0 to 1, whatever the volume and the noise.
fn activity(peaks: &[f32]) -> Option<Vec<f32>> {
    // Closes the short gaps within words.
    let smooth: Vec<f32> = (0..peaks.len())
        .map(|at| {
            let near = &peaks[at.saturating_sub(2)..(at + 3).min(peaks.len())];
            near.iter().sum::<f32>() / near.len() as f32
        })
        .collect();
    let mut sorted = smooth.clone();
    sorted.sort_by(f32::total_cmp);
    let place = |part: f32| sorted.get((sorted.len() as f32 * part) as usize).copied();
    let (quiet, loud) = (place(0.1)?, place(0.9)?);
    if loud < 0.004 {
        return None;
    }
    // Where somebody speaks all the time, there is no noise to be measured.
    let noise = if quiet < loud * 0.5 { quiet } else { 0. };
    let level = |peak: f32| ((peak - noise) / (loud - noise)).clamp(0., 1.).sqrt();
    Some(smooth.into_iter().map(level).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words with pauses, `late` steps after the original.
    fn speech(late: usize, loud: f32, noise: f32) -> Vec<f32> {
        let is_word = |at: usize| matches!(at, 5..20 | 28..50 | 65..80 | 95..120);
        let level = |at: usize| match at.checked_sub(late) {
            // Never quite even, as real speech.
            Some(at) if is_word(at) => loud * (0.7 + 0.3 * (at as f32 * 1.3).sin()),
            _ => noise,
        };
        (0..130).map(level).collect()
    }

    #[test]
    fn good_timing_scores_high_and_bad_timing_low() {
        let original = speech(0, 0.6, 0.05);
        let score_of = |voice: &[f32]| score(&original, voice).unwrap();
        assert!(score_of(&original) > 0.99);
        let close = score_of(&speech(2, 0.1, 0.002));
        assert!(close > 0.85, "a quieter voice, hardly late: {close}");
        let late = score_of(&speech(20, 0.3, 0.));
        assert!(late < 0.6, "almost half a second late: {late}");
        let steady = score_of(&[0.3; 130]);
        assert!(steady < 0.75, "talking through the pauses: {steady}");
        assert_eq!(score_of(&[0.; 130]), 0.);
        assert!(close > late && close > steady);
    }

    #[test]
    fn it_can_be_told_while_still_speaking() {
        let (original, voice) = (speech(0, 0.6, 0.05), speech(1, 0.2, 0.));
        assert_eq!(score(&original, &voice[..10]), None);
        for so_far in [40, 70, 130] {
            assert!(
                score(&original, &voice[..so_far]).unwrap() > 0.8,
                "{so_far}"
            );
        }
        assert_eq!(score(&[0.; 130], &voice), None, "nothing to compare with");
        assert_eq!(score(&[], &[]), None);
    }

    #[test]
    fn peaks_are_where_they_are_heard() {
        let mut samples = vec![0.; 1000];
        samples[500] = -0.5;
        let voice = Voice {
            rate: 1000,
            samples,
        };
        // The voice begins at 2 s, so its loud sample is at 2.5 s.
        let found = peaks(&voice, 2000, 1000);
        assert_eq!(found.len(), 100);
        let loud: Vec<_> = (0..100).filter(|i| found[*i] > 0.).collect();
        assert_eq!(loud, [75]);
        assert_eq!(
            peaks(&voice, 2000, 2400).iter().position(|p| *p > 0.),
            Some(5)
        );
        assert!(peaks(&voice, 0, 5000).is_empty());
    }
}
