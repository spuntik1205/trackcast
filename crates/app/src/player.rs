//! Plays a video with ffmpeg doing the decoding. Sound sets the pace; frames follow it.

use crate::store::store;
use anyhow::{Context as _, Result};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use gpui_kit::{App, Context, RenderImage, Task, Window};
use std::{
    io::Read,
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    time::{Duration, Instant},
};
use trackcast_core::{
    media::{self, MediaInfo},
    sound::Mix,
};

/// What the times of the sound threads are counted from.
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

pub struct Player {
    path: PathBuf,
    pub track: usize,
    pub info: MediaInfo,
    size: (u32, u32),
    fps: f64,
    pub frame: Option<Arc<RenderImage>>,
    position_ms: u64,
    run: Option<Run>,
    stop_at: Option<u64>,
    /// Playback that goes on once a series of seeks is over.
    resume: Option<Task<()>>,
    seek: Option<Task<()>>,
    next_seek: Option<u64>,
    /// Makes what is heard on top of the video, for the sample rate of the device.
    pub voices: Option<Voices>,
}

pub type Voices = Arc<dyn Fn(u32) -> Mix + Send + Sync>;

struct Run {
    start_ms: u64,
    frames: Receiver<(u64, Vec<u8>)>,
    waiting: Option<(u64, Vec<u8>)>,
    clock: Clock,
    /// The time at the last tick.
    ticked: u64,
}

enum Clock {
    Sound {
        // Playback stops when the stream is dropped.
        _stream: Output,
        shared: Arc<Shared>,
        rate: u64,
    },
    /// For videos without sound, or computers without speakers.
    Time(Option<Instant>),
}

#[derive(Default)]
struct Shared {
    running: AtomicBool,
    /// Frames that have reached the ear, not just the device.
    heard: AtomicU64,
    /// When that was, in microseconds since `EPOCH`.
    heard_at: AtomicU64,
    /// Set when the device is gone.
    failed: AtomicBool,
    /// The bits of an `f32`.
    volume: AtomicU32,
}

/// The decoded sound on its way to the device.
struct Feed {
    chunks: Receiver<Vec<f32>>,
    chunk: Vec<f32>,
    next: usize,
    finished: bool,
    /// Frames given to the device. They are heard after its delay.
    played: u64,
    /// The largest buffer asked for, which is all that the device can hold.
    room: u64,
    /// The first frame that must stay silent.
    stop: u64,
    /// Errors since the device last took any sound.
    errors: u32,
}

struct Output {
    stream: Option<cpal::Stream>,
    shared: Arc<Shared>,
}

impl Drop for Output {
    fn drop(&mut self) {
        let stream = self.stream.take();
        // cpal retries writing to a lost ALSA device forever, and dropping the stream would wait
        // for that.
        if cfg!(target_os = "linux") && self.shared.failed.load(Ordering::Relaxed) {
            std::mem::forget(stream);
        }
    }
}

impl Shared {
    fn set_volume(&self, volume: f32) {
        // Loudness is heard roughly logarithmically; squaring makes the slider feel even.
        let gain = volume.clamp(0., 1.).powi(2);
        self.volume.store(gain.to_bits(), Ordering::Relaxed);
    }
}

impl Clock {
    fn start(&mut self) {
        match self {
            Self::Sound { shared, .. } => shared.running.store(true, Ordering::Relaxed),
            Self::Time(started) => {
                started.get_or_insert_with(Instant::now);
            }
        }
    }

    /// When the first frame was heard.
    fn began(&self) -> Option<Instant> {
        match self {
            Self::Sound { shared, rate, .. } => {
                let heard = shared.heard.load(Ordering::Relaxed);
                let at = Duration::from_micros(shared.heard_at.load(Ordering::Relaxed));
                let before = Duration::from_micros(heard * 1_000_000 / rate);
                (heard > 0).then(|| *EPOCH + at.saturating_sub(before))
            }
            Self::Time(started) => *started,
        }
    }

    fn failed(&self) -> bool {
        matches!(self, Self::Sound { shared, .. } if shared.failed.load(Ordering::Relaxed))
    }

    fn elapsed_ms(&self) -> u64 {
        match self {
            Self::Sound { shared, rate, .. } => shared.heard.load(Ordering::Relaxed) * 1000 / rate,
            Self::Time(started) => started.map_or(0, |s| s.elapsed().as_millis() as u64),
        }
    }
}

impl Player {
    /// The preview has at most `max_height` lines.
    pub fn new(path: PathBuf, track: usize, info: MediaInfo, max_height: u32) -> Self {
        let max_height = max_height as f64;
        let scale = (max_height * 16.0 / 9.0 / info.width as f64)
            .min(max_height / info.height as f64)
            .min(1.0);
        let even = |n: u32| ((n as f64 * scale / 2.0).round() as u32 * 2).max(2);
        Self {
            size: (even(info.width), even(info.height)),
            fps: info.fps.clamp(1.0, 30.0),
            path,
            track,
            info,
            frame: None,
            position_ms: 0,
            run: None,
            stop_at: None,
            resume: None,
            seek: None,
            next_seek: None,
            voices: None,
        }
    }

    pub fn position(&self) -> u64 {
        self.position_ms
    }

    /// When this playback was at which moment of the video.
    pub fn began(&self) -> Option<(Instant, u64)> {
        let run = self.run.as_ref()?;
        Some((run.clock.began()?, run.start_ms))
    }

    pub fn is_playing(&self) -> bool {
        self.run.is_some() || self.resume.is_some()
    }

    /// Plays from the current position, optionally only up to `stop_at`.
    pub fn play(&mut self, stop_at: Option<u64>, cx: &mut Context<Self>) -> Result<()> {
        let stop_at = stop_at.map(|at| at.min(self.info.duration_ms));
        self.start(stop_at, true, cx)
    }

    fn start(&mut self, stop_at: Option<u64>, sound: bool, cx: &mut Context<Self>) -> Result<()> {
        self.resume = None;
        self.next_seek = None;
        let start_ms = self.position_ms;
        let frames = self.frames(start_ms)?;
        let clock = if self.info.audio.is_empty() && self.voices.is_none() || !sound {
            Clock::Time(None)
        } else {
            // Without a usable sound device the video still plays.
            self.sound(start_ms, stop_at, cx)
                .unwrap_or(Clock::Time(None))
        };
        self.stop_at = stop_at;
        self.run = Some(Run {
            start_ms,
            frames,
            waiting: None,
            clock,
            ticked: start_ms,
        });
        cx.notify();
        Ok(())
    }

    /// Decodes the video from `start_ms` on, a few frames ahead.
    fn frames(&self, start_ms: u64) -> Result<Receiver<(u64, Vec<u8>)>> {
        let (decoder, mut stream) = media::video_stream(
            &self.path, &self.info, self.track, start_ms, self.size, self.fps,
        )?;
        let (sender, frames) = sync_channel(6);
        let bytes = self.size.0 as usize * self.size.1 as usize * 4;
        let fps = self.fps;
        std::thread::spawn(move || {
            let _decoder = decoder;
            for index in 0u64.. {
                let mut frame = vec![0; bytes];
                if !matches!(media::read_full(&mut stream, &mut frame), Ok(true)) {
                    return;
                }
                let at = start_ms + (index as f64 * 1000.0 / fps) as u64;
                if sender.send((at, frame)).is_err() {
                    return;
                }
            }
        });
        Ok(frames)
    }

    fn sound(&self, start_ms: u64, stop_at: Option<u64>, cx: &App) -> Result<Clock> {
        let settings = &store(cx).settings;
        let host = cpal::default_host();
        // A device that was unplugged gives way to the default one.
        let device = settings
            .output_device
            .as_ref()
            .and_then(|wanted| {
                let mut devices = host.output_devices().ok()?;
                devices.find(|d| d.name().is_ok_and(|name| name == *wanted))
            })
            .or_else(|| host.default_output_device())
            .context("No sound output")?;
        let config = device.default_output_config()?;
        let rate = config.sample_rate().0;
        let mut film = match self.info.audio.is_empty() {
            true => None,
            false => Some(media::audio_stream(&self.path, self.track, start_ms, rate)?),
        };
        let voices = self.voices.clone();
        let frames_at = move |ms: u64| ms * rate as u64 / 1000;
        let (mut first, end) = (frames_at(start_ms), frames_at(self.info.duration_ms));
        let (sender, chunks) = sync_channel::<Vec<f32>>(24);
        std::thread::spawn(move || {
            let mix = voices
                .map(|voices| voices(rate))
                .filter(|mix| !mix.is_empty());
            let mut bytes = vec![0; 2048 * 8];
            loop {
                // Fill the chunk, but keep the shorter one at the end of the file.
                let mut filled = 0;
                while let (Some((_, stream)), true) = (&mut film, filled < bytes.len()) {
                    match stream.read(&mut bytes[filled..]) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => filled += read,
                    }
                }
                filled -= filled % 8;
                if mix.is_some() && filled < bytes.len() {
                    // A voice may be heard after the video's own sound has ended.
                    let left = end.saturating_sub(first).min(bytes.len() as u64 / 8) as usize * 8;
                    bytes[filled..].fill(0);
                    filled = filled.max(left);
                }
                let mut samples: Vec<f32> = bytes[..filled]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect();
                if let Some(mix) = &mix {
                    mix.apply(first, &mut samples);
                }
                first += filled as u64 / 8;
                if filled == 0 || sender.send(samples).is_err() {
                    return;
                }
            }
        });
        let shared = Arc::new(Shared::default());
        shared.set_volume(settings.volume);
        LazyLock::force(&EPOCH);
        let feed = Feed {
            chunks,
            chunk: Vec::new(),
            next: 0,
            finished: false,
            played: 0,
            room: 0,
            stop: stop_at.map_or(u64::MAX, |at| {
                at.saturating_sub(start_ms) * rate as u64 / 1000
            }),
            errors: 0,
        };
        let format = config.sample_format();
        let config = config.into();
        let output = match format {
            SampleFormat::F32 => output::<f32>(&device, &config, feed, shared.clone()),
            SampleFormat::I16 => output::<i16>(&device, &config, feed, shared.clone()),
            SampleFormat::I32 => output::<i32>(&device, &config, feed, shared.clone()),
            SampleFormat::U16 => output::<u16>(&device, &config, feed, shared.clone()),
            SampleFormat::U8 => output::<u8>(&device, &config, feed, shared.clone()),
            other => anyhow::bail!("Unsupported sound format {other}"),
        }?;
        output.play()?;
        Ok(Clock::Sound {
            _stream: Output {
                stream: Some(output),
                shared: shared.clone(),
            },
            shared,
            rate: rate as u64,
        })
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            self.run = None;
            self.resume = None;
            self.stop_at = None;
            cx.notify();
        }
    }

    /// Moves the playhead, and keeps playing if it was.
    pub fn seek(&mut self, ms: u64, cx: &mut Context<Self>) -> Result<()> {
        self.position_ms = ms.min(self.info.duration_ms);
        cx.notify();
        if self.is_playing() {
            self.run = None;
            self.stop_at = None;
            // Starting is slow, so while a key is held only the last seek does it.
            let ended = self.position_ms + 100 >= self.info.duration_ms;
            self.resume = (!ended).then(|| {
                cx.spawn(async move |this, cx| {
                    let pause = Duration::from_millis(120);
                    cx.background_executor().timer(pause).await;
                    let _ = this.update(cx, |this, cx| {
                        this.resume = None;
                        if let Err(error) = this.play(None, cx) {
                            eprintln!("Could not play on: {error:#}");
                        }
                        cx.notify();
                    });
                })
            });
        }
        self.show_still(cx);
        Ok(())
    }

    fn show_still(&mut self, cx: &mut Context<Self>) {
        self.next_seek = Some(self.position_ms);
        if self.seek.is_none() {
            self.load_frame(cx);
        }
    }

    /// Shows the newest requested frame; positions passed while decoding are skipped.
    fn load_frame(&mut self, cx: &mut Context<Self>) {
        let Some(ms) = self.next_seek.take() else {
            self.seek = None;
            return;
        };
        let (path, size) = (self.path.clone(), self.size);
        let ms = ms.min(self.info.duration_ms.saturating_sub(100));
        self.seek = Some(cx.spawn(async move |this, cx| {
            let frame = cx
                .background_executor()
                .spawn(async move {
                    // The sound may go on after the last picture.
                    [0, 1_000, 10_000].iter().find_map(|back| {
                        media::frame_at(&path, ms.saturating_sub(*back), size).ok()
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let (Some(frame), None) = (frame, &this.run) {
                    this.show(frame, None, cx);
                }
                this.load_frame(cx);
                cx.notify();
            });
        }));
    }

    fn show(&mut self, bgra: Vec<u8>, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(buffer) = image::RgbaImage::from_raw(self.size.0, self.size.1, bgra) else {
            return;
        };
        let frame = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        if let Some(old) = self.frame.replace(frame) {
            cx.drop_image(old, window);
        }
    }

    /// Advances to the frame due now. Call once per drawn frame while playing.
    pub fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut run) = self.run.take() else {
            return;
        };
        let elapsed = run.clock.elapsed_ms();
        let now = run.start_ms + elapsed;
        let end = self.stop_at.unwrap_or(self.info.duration_ms);
        if run.clock.failed() {
            // Goes on with the default device, or silently if this one never worked.
            drop(run);
            if self.start(self.stop_at, elapsed > 0, cx).is_err() {
                self.stop_at = None;
            }
            return;
        }
        // A hidden window is not drawn. Its picture is far behind by now.
        let hidden = now > run.ticked + 1000;
        run.ticked = now;
        if hidden
            && now < end
            && let Ok(frames) = self.frames(now)
        {
            (run.frames, run.waiting) = (frames, None);
        }
        let mut due = None;
        let mut ended = now >= end && (hidden || self.stop_at.is_some());
        loop {
            if run.waiting.is_none() {
                match run.frames.try_recv() {
                    Ok(frame) => run.waiting = Some(frame),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // The sound may be longer than the video.
                        run.clock.start();
                        ended |= now >= self.info.duration_ms;
                        break;
                    }
                }
                run.clock.start();
            }
            if run.waiting.as_ref().is_some_and(|(at, _)| *at > now) {
                break;
            }
            due = run.waiting.take();
        }
        self.position_ms = now.min(end);
        if let Some((_, frame)) = due {
            self.show(frame, Some(window), cx);
        }
        if !ended {
            self.run = Some(run);
            return;
        }
        self.stop_at = None;
        if hidden {
            self.show_still(cx);
        }
    }
}

/// Names of the devices worth choosing from. May take a moment.
pub fn output_devices() -> Vec<String> {
    let devices = cpal::default_host().output_devices().into_iter().flatten();
    tidy_names(devices.filter_map(|d| d.name().ok()).collect())
}

pub fn tidy_names(mut names: Vec<String>) -> Vec<String> {
    if cfg!(target_os = "linux") {
        // The default is offered separately; JACK and OSS are only bridges to the same cards.
        names.retain(|name| !matches!(name.as_str(), "default" | "jack" | "oss"));
    }
    names.sort();
    names.dedup();
    names
}

impl Feed {
    /// Fills one buffer, of which the first frame is heard after `delay` frames.
    fn fill<T: SizedSample + FromSample<f32>>(
        &mut self,
        out: &mut [T],
        channels: usize,
        delay: u64,
        shared: &Shared,
    ) {
        out.fill(T::from_sample(0.0));
        self.errors = 0;
        // Some systems do not report the whole delay, but what was not asked for is still queued.
        let frames = (out.len() / channels) as u64;
        self.room = self.room.max(frames);
        let heard = self.played.saturating_sub(delay.max(self.room - frames));
        if shared.heard.fetch_max(heard, Ordering::Relaxed) < heard {
            let now = EPOCH.elapsed().as_micros() as u64;
            shared.heard_at.store(now, Ordering::Relaxed);
        }
        if !shared.running.load(Ordering::Relaxed) {
            return;
        }
        let gain = f32::from_bits(shared.volume.load(Ordering::Relaxed));
        for frame in out.chunks_mut(channels) {
            // The clock has to go on after the end, or it would never be heard to pass.
            if self.played < self.stop {
                if self.next + 1 >= self.chunk.len() && !self.finished {
                    match self.chunks.try_recv() {
                        Ok(fresh) => (self.chunk, self.next) = (fresh, 0),
                        // Hold the clock while the decoder catches up.
                        Err(TryRecvError::Empty) => break,
                        // Sound may end before the video does; time goes on.
                        Err(TryRecvError::Disconnected) => self.finished = true,
                    }
                }
                if let Some(&[left, right]) = self.chunk.get(self.next..self.next + 2) {
                    let (left, right) = (left * gain, right * gain);
                    if channels == 1 {
                        frame[0] = T::from_sample((left + right) / 2.0);
                    } else {
                        frame[0] = T::from_sample(left);
                        frame[1] = T::from_sample(right);
                    }
                    self.next += 2;
                }
            }
            self.played += 1;
        }
    }

    fn error(&mut self, error: cpal::StreamError, shared: &Shared) {
        if self.errors == 0 {
            eprintln!("Sound output: {error}");
        }
        self.errors += 1;
        // ALSA does not say that the device is gone; it repeats some error without end.
        if matches!(error, cpal::StreamError::DeviceNotAvailable) || self.errors >= 100 {
            // Lets the decoder go even if cpal never does.
            self.chunks = sync_channel(0).1;
            shared.failed.store(true, Ordering::Relaxed);
        }
    }
}

fn output<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    feed: Feed,
    shared: Arc<Shared>,
) -> Result<cpal::Stream> {
    let channels = config.channels as usize;
    let rate = config.sample_rate.0 as f64;
    // The callbacks hardly ever run at the same time, so the sound does not wait for the lock.
    let feed = Arc::new(Mutex::new(feed));
    let (failing_feed, failing_shared) = (feed.clone(), shared.clone());
    let stream = device.build_output_stream(
        config,
        move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
            let time = info.timestamp();
            let delay = time.playback.duration_since(&time.callback);
            let delay = (delay.unwrap_or_default().as_secs_f64() * rate) as u64;
            if let Ok(mut feed) = feed.lock() {
                feed.fill(out, channels, delay, &shared);
            }
        },
        move |error| {
            if let Ok(mut feed) = failing_feed.lock() {
                feed.error(error, &failing_shared);
            }
            if failing_shared.failed.load(Ordering::Relaxed) {
                // Keeps the endless retries from using a whole core.
                std::thread::sleep(Duration::from_millis(100));
            }
        },
        None,
    )?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Frames in each buffer, and in the queue between the device and the ear.
    const BUFFER: usize = 100;
    const DELAY: usize = 330;

    fn feed(chunks: Receiver<Vec<f32>>, stop: u64) -> (Feed, Shared) {
        let feed = Feed {
            chunks,
            chunk: Vec::new(),
            next: 0,
            finished: false,
            played: 0,
            room: 0,
            stop,
            errors: 0,
        };
        let shared = Shared::default();
        shared.set_volume(1.);
        (feed, shared)
    }

    /// A stereo chunk whose samples say which frame they belong to, counted from 1.
    fn numbered(frames: std::ops::Range<usize>) -> Vec<f32> {
        frames.flat_map(|i| [i as f32 + 1., 0.]).collect()
    }

    /// Plays one buffer and returns the last sound that was heard before it was given.
    fn step(feed: &mut Feed, shared: &Shared, queue: &mut VecDeque<f32>) -> Vec<f32> {
        let mut out = [9.; BUFFER * 2];
        feed.fill(&mut out, 2, queue.len() as u64, shared);
        queue.extend(out.chunks(2).map(|frame| frame[0]));
        queue.drain(..BUFFER).collect()
    }

    #[test]
    fn the_clock_follows_what_is_heard_and_stops_after_the_last_sample() {
        let (sender, chunks) = sync_channel(8);
        for i in 0..4 {
            sender.send(numbered(i * 250..(i + 1) * 250)).unwrap();
        }
        let (mut feed, shared) = feed(chunks, 720);
        let mut queue = VecDeque::from(vec![0.; DELAY]);
        let mut heard = Vec::new();
        heard.extend(step(&mut feed, &shared, &mut queue));
        assert_eq!(feed.played, 0, "nothing plays before the first picture");
        shared.running.store(true, Ordering::Relaxed);
        for _ in 0..40 {
            // Everything heard up to this callback.
            let truth = heard.iter().fold(0f32, |a, b| a.max(*b)) as u64;
            heard.extend(step(&mut feed, &shared, &mut queue));
            let clock = shared.heard.load(Ordering::Relaxed);
            if clock < 720 {
                assert_eq!(clock, truth);
            } else {
                assert_eq!(truth, 720, "the last sample was cut off");
                assert!(heard.iter().all(|s| *s <= 720.), "plays past the stop");
                return;
            }
        }
        panic!("the clock never got to the stop");
    }

    #[test]
    fn the_clock_waits_for_the_decoder_and_goes_on_after_the_sound() {
        let (sender, chunks) = sync_channel(8);
        let (mut feed, shared) = feed(chunks, u64::MAX);
        shared.running.store(true, Ordering::Relaxed);
        let mut queue = VecDeque::from(vec![0.; DELAY]);
        sender.send(numbered(0..150)).unwrap();
        for _ in 0..10 {
            step(&mut feed, &shared, &mut queue);
        }
        assert_eq!(feed.played, 150);
        assert!(shared.heard.load(Ordering::Relaxed) <= 150);
        drop(sender);
        for _ in 0..10 {
            step(&mut feed, &shared, &mut queue);
        }
        assert!(shared.heard.load(Ordering::Relaxed) > 150);
    }

    #[test]
    fn a_delay_the_system_keeps_quiet_is_made_up_for() {
        let (sender, chunks) = sync_channel(8);
        sender.send(numbered(0..1000)).unwrap();
        let (mut feed, shared) = feed(chunks, 720);
        shared.running.store(true, Ordering::Relaxed);
        // First the whole room is asked for, then the part that was heard since.
        feed.fill(&mut [0f32; 2 * (DELAY + BUFFER)], 2, 0, &shared);
        for heard in 1..5 {
            feed.fill(&mut [0f32; 2 * BUFFER], 2, 0, &shared);
            let clock = shared.heard.load(Ordering::Relaxed);
            assert_eq!(clock, heard * BUFFER as u64);
        }
    }

    #[test]
    fn a_lost_device_is_noticed_and_lets_the_decoder_go() {
        let vague = || {
            let description = "No such device".to_string();
            cpal::BackendSpecificError { description }.into()
        };
        let (sender, chunks) = sync_channel(8);
        let (mut feed, shared) = feed(chunks, u64::MAX);
        for _ in 0..3 {
            // A hiccup now and then is not a loss.
            for _ in 0..60 {
                feed.error(vague(), &shared);
            }
            feed.fill(&mut [0f32; 8], 2, 0, &shared);
        }
        assert!(!shared.failed.load(Ordering::Relaxed));
        for _ in 0..100 {
            feed.error(vague(), &shared);
        }
        assert!(shared.failed.load(Ordering::Relaxed));
        assert!(sender.send(Vec::new()).is_err());

        let (_sender, chunks) = sync_channel(8);
        let (mut feed, shared) = super::tests::feed(chunks, u64::MAX);
        feed.error(cpal::StreamError::DeviceNotAvailable, &shared);
        assert!(shared.failed.load(Ordering::Relaxed));
    }
}
