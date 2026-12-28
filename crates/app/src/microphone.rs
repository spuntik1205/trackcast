//! Records from a microphone, and knows when each sample was heard.

use anyhow::{Context as _, Result};
use cpal::{
    FromSample, Sample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use trackcast_core::{
    i18n::t,
    sound::{MAX_TAKE_SECONDS, Voice},
};

#[derive(Default)]
struct Heard {
    rate: u32,
    samples: Vec<f32>,
    /// When the first sample was heard, as each buffer tells it.
    began: Vec<Instant>,
    failed: bool,
}

pub struct Microphone {
    /// Listens until it is dropped.
    _stream: Option<cpal::Stream>,
    heard: Arc<Mutex<Heard>>,
}

impl Microphone {
    pub fn open(wanted: Option<&str>) -> Result<Self> {
        let host = cpal::default_host();
        // One that was unplugged gives way to the default one.
        let device = wanted
            .and_then(|wanted| {
                let mut devices = host.input_devices().ok()?;
                devices.find(|d| d.name().is_ok_and(|name| name == wanted))
            })
            .or_else(|| host.default_input_device())
            .context(t("No microphone was found"))?;
        let config = device
            .default_input_config()
            .context(t("The microphone could not be used"))?;
        let heard = Arc::new(Mutex::new(Heard {
            rate: config.sample_rate().0,
            ..Default::default()
        }));
        let format = config.sample_format();
        let config = config.into();
        let stream = match format {
            SampleFormat::F32 => listen::<f32>(&device, &config, heard.clone()),
            SampleFormat::I16 => listen::<i16>(&device, &config, heard.clone()),
            SampleFormat::I32 => listen::<i32>(&device, &config, heard.clone()),
            SampleFormat::U16 => listen::<u16>(&device, &config, heard.clone()),
            SampleFormat::U8 => listen::<u8>(&device, &config, heard.clone()),
            other => anyhow::bail!("Unsupported sound format {other}"),
        }
        .context(t("The microphone could not be used"))?;
        stream
            .play()
            .context(t("The microphone could not be used"))?;
        Ok(Self {
            _stream: Some(stream),
            heard,
        })
    }

    /// Pretends that all of this was heard already.
    #[cfg(test)]
    pub fn pretend(voice: Voice, began: Instant) -> Self {
        let heard = Heard {
            rate: voice.rate,
            samples: voice.samples,
            began: vec![began],
            failed: false,
        };
        Self {
            _stream: None,
            heard: Arc::new(Mutex::new(heard)),
        }
    }

    pub fn failed(&self) -> bool {
        self.heard.lock().unwrap().failed
    }

    /// What was heard between two moments, and when it really begins.
    pub fn between(&self, from: Instant, to: Instant) -> Option<(Voice, Instant)> {
        let heard = self.heard.lock().unwrap();
        // Buffers may come late, but hardly ever by the same amount.
        let mut began = heard.began.clone();
        began.sort();
        let began = *began.get(began.len() / 2)?;
        let index = |at: Instant| {
            let passed = at.saturating_duration_since(began).as_secs_f64();
            ((passed * heard.rate as f64) as usize).min(heard.samples.len())
        };
        let (first, last) = (index(from), index(to));
        let samples = heard.samples.get(first..last).filter(|s| !s.is_empty())?;
        let voice = Voice {
            rate: heard.rate,
            samples: samples.to_vec(),
        };
        let starts = began + Duration::from_secs_f64(first as f64 / heard.rate as f64);
        Some((voice, starts))
    }
}

impl Heard {
    fn take<T: Sample>(&mut self, buffer: &[T], channels: usize, delay: Duration)
    where
        f32: FromSample<T>,
    {
        let rate = self.rate as f64;
        if self.samples.len() > (MAX_TAKE_SECONDS as usize) * self.rate as usize {
            return;
        }
        let before = Duration::from_secs_f64(self.samples.len() as f64 / rate) + delay;
        if let Some(began) = Instant::now().checked_sub(before) {
            self.began.push(began);
        }
        for frame in buffer.chunks_exact(channels) {
            let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
            let sample = sum / channels as f32;
            self.samples.push(sample);
        }
    }
}

fn listen<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    heard: Arc<Mutex<Heard>>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let failing = heard.clone();
    let stream = device.build_input_stream(
        config,
        move |buffer: &[T], info: &cpal::InputCallbackInfo| {
            let time = info.timestamp();
            let delay = time.callback.duration_since(&time.capture);
            if let Ok(mut heard) = heard.lock() {
                heard.take(buffer, channels, delay.unwrap_or_default());
            }
        },
        move |error| {
            if let Ok(mut heard) = failing.lock() {
                if !heard.failed {
                    eprintln!("Microphone: {error}");
                }
                heard.failed = true;
            }
            // Some systems repeat the error without end.
            std::thread::sleep(Duration::from_millis(50));
        },
        None,
    )?;
    Ok(stream)
}

/// Names of the devices worth choosing from. May take a moment.
pub fn input_devices() -> Vec<String> {
    let devices = cpal::default_host().input_devices().into_iter().flatten();
    crate::player::tidy_names(devices.filter_map(|d| d.name().ok()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_moment_is_found_again() {
        // Ten milliseconds in each buffer, of which the last sample was heard 5 ms ago.
        let mut heard = Heard {
            rate: 1000,
            ..Default::default()
        };
        let start = Instant::now();
        for buffer in 0..10 {
            let samples: Vec<f32> = (0..20)
                .map(|i| (buffer * 10 + i / 2) as f32 / 100.)
                .collect();
            heard.take(&samples, 2, Duration::from_millis(15));
        }
        assert_eq!(heard.samples.len(), 100);
        assert!((heard.samples[42] - 0.42).abs() < 1e-6);
        // All buffers came at once here, so the later ones seem to be earlier.
        assert!(heard.began[0] <= start - Duration::from_millis(14));
    }
}
