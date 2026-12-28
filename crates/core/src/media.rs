//! Drives the `ffmpeg` and `ffprobe` programs.
//!
//! They run as separate processes so a damaged file cannot take the app down,
//! and so builds need no native libraries on any platform.

mod pieces;

use crate::{
    Progress,
    i18n::{t, tf},
    sound::Mix,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

/// Mono 48 kHz, as in existing Choicer Voicer packs.
pub const SPEECH_RATE: u32 = 48_000;
/// Waveform peaks per second.
pub const PEAK_RATE: u64 = 50;
/// Real containers only. FFmpeg would also open playlists and scripts, and those
/// can pull in other files from the disk.
const VIDEO_FORMATS: &str =
    "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,ogg,mpegts,mpeg,flv,asf,mxf,rm";
/// Silence where the track starts late or has gaps, so sound stays with the picture.
const KEEP_TIMES: &str = "aresample=async=1:first_pts=0";
/// Ogg would move sound that starts late to the beginning.
const VORBIS: [&str; 6] = ["-c:a", "libvorbis", "-q:a", "5", "-af", KEEP_TIMES];
/// The most frames between two keyframes of Theora.
const THEORA_GOP: u64 = 48;
/// A longer duration is not believed without looking at the frames.
const LONG_MS: u64 = 24 * 3_600_000;
/// Pixels are not believed to be further from square than this.
const MAX_STRETCH: f64 = 10.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub duration_ms: u64,
    /// The picture as shown: turned upright and with square pixels.
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_codec: String,
    pub pixel_format: String,
    /// Whether the colours need converting for normal screens.
    pub hdr: bool,
    /// One label per audio track, such as `jpn · Commentary`.
    pub audio: Vec<String>,
    /// The audio tracks that FFmpeg can copy: it has found sound in them.
    pub audible: Vec<usize>,
    /// The times may jump in the middle, as in recordings of television. FFmpeg closes such
    /// gaps, but only alike for picture and sound if one program reads both.
    pub has_jumps: bool,
}

/// How much detail `.tcast` videos keep. Videos that can be copied are never reduced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Small,
    #[default]
    Balanced,
    High,
}

impl Quality {
    /// For the preset `veryfast`, which needs 2 less than `medium` to look the same.
    fn crf(self) -> &'static str {
        match self {
            Self::Small => "26",
            Self::Balanced => "22",
            Self::High => "18",
        }
    }
}

/// Looks beside the app first, because the Windows setup brings its own FFmpeg.
///
/// Apps started from the macOS Finder do not get Homebrew's folders on their `PATH`.
/// `ffmpeg-full` goes first there: the plain `ffmpeg` formula has no Theora.
fn program(name: &str) -> PathBuf {
    static FOLDERS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let folders = FOLDERS.get_or_init(|| {
        let exe = std::env::current_exe().ok();
        let mut folders: Vec<PathBuf> = exe
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .into_iter()
            .collect();
        if cfg!(target_os = "macos") {
            for prefix in ["/opt/homebrew", "/usr/local"] {
                folders.push(format!("{prefix}/opt/ffmpeg-full/bin").into());
                folders.push(format!("{prefix}/bin").into());
            }
        }
        folders
    });
    folders
        .iter()
        .map(|folder| folder.join(&file))
        .find(|path| path.is_file())
        .unwrap_or_else(|| file.into())
}

fn command(name: &str) -> Command {
    let mut command = Command::new(program(name));
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn ffmpeg() -> Command {
    let mut command = command("ffmpeg");
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    command
}

/// What the installed FFmpeg can do.
#[derive(Clone, Debug, PartialEq)]
pub struct Ffmpeg {
    pub version: String,
    /// Whether it can make Choicer Voicer packs.
    pub theora: bool,
}

/// `None` when FFmpeg is not installed.
pub fn ffmpeg_info() -> Option<Ffmpeg> {
    run(command("ffprobe").arg("-version")).ok()?;
    let text = run(command("ffmpeg").arg("-version")).ok()?;
    let text = String::from_utf8_lossy(&text);
    let version = text
        .split_whitespace()
        .nth(2)?
        .trim_start_matches('n')
        .to_string();
    let encoders = run(command("ffmpeg").args(["-hide_banner", "-encoders"])).ok()?;
    let encoders = String::from_utf8_lossy(&encoders);
    let has = |name: &str| encoders.split_whitespace().any(|word| word == name);
    Some(Ffmpeg {
        version,
        theora: has("libtheora") && has("libvorbis"),
    })
}

/// Paths are passed as `file:` URLs so names such as `a:b.mkv` are not taken for protocols.
fn input(path: &Path) -> std::ffi::OsString {
    let mut arg = std::ffi::OsString::from("file:");
    arg.push(path);
    arg
}

fn video_input(command: &mut Command, path: &Path) {
    command
        .args(["-format_whitelist", VIDEO_FORMATS, "-i"])
        .arg(input(path));
}

/// Like [`video_input`], but starts at `ms`. Even `-ss 0` would skip sound that
/// comes before the first picture.
fn video_input_at(command: &mut Command, path: &Path, ms: u64) {
    if ms > 0 {
        command.args(["-ss", &seconds(ms)]);
    }
    video_input(command, path);
}

/// Makes FFmpeg take the start time from these streams too. For MPEG-TS and MPEG-PS it only
/// asks the streams in use, and the picture and the sound would each start at zero.
/// Belongs after the real output.
fn also_use(command: &mut Command, streams: &str) {
    command.args(["-map", streams, "-c", "copy", "-t", "0", "-f", "null", "-"]);
}

fn run(command: &mut Command) -> Result<Vec<u8>> {
    run_for(command, &Progress::default(), read_all)
}

fn read_all(mut stream: ChildStdout) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Runs a program to its end while `read` takes its output. Cancelling stops it.
fn run_for<T>(
    command: &mut Command,
    progress: &Progress,
    read: impl FnOnce(ChildStdout) -> Result<T>,
) -> Result<T> {
    let (program, stdout) = Program::start(command, progress)?;
    program.finish(read(stdout), progress)
}

/// Like [`run_for`], while `feed` writes the program's input on a thread of its own.
fn run_fed<T>(
    command: &mut Command,
    progress: &Progress,
    feed: impl FnOnce(ChildStdin) -> Result<()> + Send,
    read: impl FnOnce(ChildStdout) -> Result<T>,
) -> Result<T> {
    let (program, stdout) = Program::start(command.stdin(Stdio::piped()), progress)?;
    let stdin = program.decoder.child.lock().unwrap().stdin.take();
    let stdin = stdin.context("ffmpeg takes no input")?;
    std::thread::scope(|scope| {
        let feeder = scope.spawn(|| feed(stdin));
        // Once the program is gone, so is the reader of the pipe, and `feed` ends too.
        let value = program.finish(read(stdout), progress)?;
        feeder.join().expect("the input's thread panicked")?;
        Ok(value)
    })
}

struct Program {
    decoder: Decoder,
    errors: JoinHandle<Vec<u8>>,
}

impl Program {
    fn start(command: &mut Command, progress: &Progress) -> Result<(Self, ChildStdout)> {
        progress.check()?;
        let (decoder, stdout) = spawn(command.stderr(Stdio::piped()))?;
        progress.watch(&decoder.child);
        let stderr = decoder.child.lock().unwrap().stderr.take();
        let mut stderr = stderr.context("ffmpeg gave no output")?;
        let errors = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text);
            text
        });
        Ok((Self { decoder, errors }, stdout))
    }

    /// Waits for the end, or stops the program if its output could not be read.
    fn finish<T>(self, value: Result<T>, progress: &Progress) -> Result<T> {
        progress.check()?;
        let value = value?;
        let status = self.decoder.wait()?;
        let errors = self.errors.join().unwrap_or_default();
        progress.check()?;
        if status.success() {
            Ok(value)
        } else {
            Err(ffmpeg_error(&errors))
        }
    }
}

fn start_error(error: std::io::Error) -> anyhow::Error {
    if error.kind() == std::io::ErrorKind::NotFound {
        anyhow!(t("FFmpeg was not found. Install it and restart Trackcast."))
    } else {
        error.into()
    }
}

fn ffmpeg_error(stderr: &[u8]) -> anyhow::Error {
    let text = String::from_utf8_lossy(stderr);
    let last = text.lines().rev().find(|l| !l.trim().is_empty());
    anyhow!(tf("FFmpeg failed: {}", &[&last.unwrap_or("?")]))
}

pub fn probe(path: &Path) -> Result<MediaInfo> {
    probe_for(path, &Progress::default())
}

/// Like [`probe`], which may have to read the whole file, but can be cancelled.
pub fn probe_for(path: &Path, progress: &Progress) -> Result<MediaInfo> {
    #[derive(Deserialize)]
    struct Output {
        #[serde(default)]
        streams: Vec<Stream>,
        format: Format,
    }
    #[derive(Deserialize)]
    struct Format {
        duration: Option<String>,
        start_time: Option<String>,
        #[serde(default)]
        format_name: String,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Stream {
        codec_type: String,
        codec_name: String,
        width: u32,
        height: u32,
        pix_fmt: String,
        sample_aspect_ratio: String,
        color_transfer: String,
        color_primaries: String,
        color_space: String,
        side_data_list: Vec<SideData>,
        avg_frame_rate: String,
        r_frame_rate: String,
        sample_rate: String,
        disposition: Disposition,
        tags: std::collections::HashMap<String, String>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Disposition {
        attached_pic: u8,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct SideData {
        rotation: f64,
    }

    let mut command = command("ffprobe");
    command.args([
        "-v",
        "error",
        "-of",
        "json",
        "-show_format",
        "-show_streams",
    ]);
    video_input(&mut command, path);
    let json = run_for(&mut command, progress, read_all)
        .with_context(|| tf("Could not read {}", &[&path.display()]))?;
    let output: Output = serde_json::from_slice(&json)?;
    let time = |text: Option<String>| text.and_then(|t| t.parse::<f64>().ok());
    let start = time(output.format.start_time).unwrap_or(0.0);
    let mut info = MediaInfo {
        has_jumps: matches!(output.format.format_name.as_str(), "mpegts" | "mpeg"),
        duration_ms: time(output.format.duration).map_or(0, |d| (d * 1000.0) as u64),
        ..Default::default()
    };
    for stream in output.streams {
        if stream.codec_type == "audio" {
            let label: Vec<&str> = ["language", "title"]
                .iter()
                .filter_map(|k| stream.tags.get(*k).map(String::as_str))
                // MP4 files say "und" when nobody has set a language.
                .filter(|label| !label.is_empty() && *label != "und")
                .collect();
            if stream.sample_rate.parse::<u32>().is_ok_and(|rate| rate > 0) {
                info.audible.push(info.audio.len());
            }
            info.audio.push(if label.is_empty() {
                tf("Track {}", &[&(info.audio.len() + 1)])
            } else {
                label.join(" · ")
            });
        } else if stream.codec_type == "video"
            && info.width == 0
            && stream.disposition.attached_pic == 0
        {
            info.width = stream.width;
            info.height = stream.height;
            info.fps = parse_ratio(&stream.avg_frame_rate)
                .or_else(|| parse_ratio(&stream.r_frame_rate))
                .unwrap_or(25.0);
            info.video_codec = stream.codec_name;
            info.pixel_format = stream.pix_fmt;
            info.hdr = ["smpte2084", "arib-std-b67"].contains(&stream.color_transfer.as_str())
                && stream.color_primaries == "bt2020"
                && stream.color_space == "bt2020nc";
            // FFmpeg turns the picture before it stretches it, so stretch the stored width.
            if let Some(ratio) = parse_ratio(&stream.sample_aspect_ratio.replace(':', "/"))
                .filter(|ratio| (1.0 / MAX_STRETCH..=MAX_STRETCH).contains(ratio))
            {
                info.width = (info.width as f64 * ratio).round() as u32;
            }
            let sideways = |s: &SideData| (s.rotation.abs() % 180.0 - 90.0).abs() < 1.0;
            if stream.side_data_list.iter().any(sideways) {
                std::mem::swap(&mut info.width, &mut info.height);
            }
        }
    }
    if info.width > 0 && (info.duration_ms == 0 || info.duration_ms > LONG_MS) {
        info.duration_ms = last_frame_end(path, start, info.fps, progress)?;
    }
    if info.width == 0 || info.height == 0 || info.duration_ms == 0 {
        bail!(t("This file has no video that can be used"));
    }
    Ok(info)
}

/// Reads the whole file, for those whose header gives no usable duration, such as
/// browser recordings.
fn last_frame_end(path: &Path, start: f64, fps: f64, progress: &Progress) -> Result<u64> {
    let mut command = command("ffprobe");
    command
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", "packet=pts_time", "-of", "csv=p=0"]);
    video_input(&mut command, path);
    let last = run_for(&mut command, progress, |stdout| {
        let mut last = None;
        for line in BufReader::new(stdout).lines() {
            if let Ok(time) = line?.trim_end_matches(',').parse::<f64>() {
                last = Some(last.map_or(time, |last: f64| last.max(time)));
            }
        }
        Ok(last)
    })?;
    Ok(last.map_or(0, |last| ((last - start + 1.0 / fps) * 1000.0) as u64))
}

fn parse_ratio(text: &str) -> Option<f64> {
    let (a, b) = text.split_once('/')?;
    let value = a.parse::<f64>().ok()? / b.parse::<f64>().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}

/// Kills ffmpeg when dropped, so an abandoned stream never lingers.
pub struct Decoder {
    child: Arc<Mutex<Child>>,
}

impl Decoder {
    /// Gives the lock back between looks, because `Progress::cancel` needs it.
    fn wait(&self) -> std::io::Result<ExitStatus> {
        loop {
            if let Some(status) = self.child.lock().unwrap().try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn spawn(command: &mut Command) -> Result<(Decoder, ChildStdout)> {
    // On macOS a program that starts at the same moment could inherit the pipes of this one,
    // and keep them open.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let turn = ONE_AT_A_TIME.lock().unwrap();
    let child = command.stdout(Stdio::piped()).spawn();
    drop(turn);
    let mut child = child.map_err(start_error)?;
    let stdout = child.stdout.take().context("ffmpeg gave no output")?;
    let child = Arc::new(Mutex::new(child));
    Ok((Decoder { child }, stdout))
}

fn seconds(ms: u64) -> String {
    format!("{:.3}", ms as f64 / 1000.0)
}

/// Streams BGRA frames of exactly `size`, at a constant `fps`, from `start_ms`.
/// `track` is the audio track that will be heard with them.
pub fn video_stream(
    path: &Path,
    info: &MediaInfo,
    track: usize,
    start_ms: u64,
    size: (u32, u32),
    fps: f64,
) -> Result<(Decoder, ChildStdout)> {
    // `start_time` repeats the first frame if the video starts late, as sound does with silence.
    let filter = format!(
        "fps={fps}:start_time=0,scale={}:{}:flags=bilinear",
        size.0, size.1
    );
    let mut command = ffmpeg();
    video_input_at(&mut command, path, start_ms);
    command
        .args(["-map", "0:v:0", "-vf", &filter])
        .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-"]);
    // FFmpeg would refuse to start because of a track that is empty or begins too late.
    if info.audible.contains(&track) {
        also_use(&mut command, &format!("0:a:{track}"));
    }
    spawn(command.stderr(Stdio::null()))
}

/// Streams interleaved stereo `f32` samples from `start_ms`.
pub fn audio_stream(
    path: &Path,
    track: usize,
    start_ms: u64,
    rate: u32,
) -> Result<(Decoder, ChildStdout)> {
    let mut command = ffmpeg();
    video_input_at(&mut command, path, start_ms);
    command
        .args(["-map", &format!("0:a:{track}"), "-af", KEEP_TIMES])
        .args(["-ac", "2", "-ar", &rate.to_string(), "-f", "f32le", "-"]);
    also_use(&mut command, "0:v:0");
    spawn(command.stderr(Stdio::null()))
}

/// Decodes the single frame shown at `ms`.
pub fn frame_at(path: &Path, ms: u64, size: (u32, u32)) -> Result<Vec<u8>> {
    let filter = format!("scale={}:{}:flags=bilinear", size.0, size.1);
    let mut command = ffmpeg();
    video_input_at(&mut command, path, ms);
    let frame = run(command
        .args(["-map", "0:v:0", "-frames:v", "1", "-vf", &filter])
        .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-"]))?;
    if frame.len() != size.0 as usize * size.1 as usize * 4 {
        bail!(t("There is no frame at this position"));
    }
    Ok(frame)
}

/// Loudness overview: one byte per 1/`PEAK_RATE` s.
pub fn waveform(path: &Path, track: usize) -> Result<Vec<u8>> {
    const RATE: u64 = 8000;
    let mut command = ffmpeg();
    video_input(&mut command, path);
    command
        .args(["-map", &format!("0:a:{track}"), "-af", KEEP_TIMES])
        .args(["-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"]);
    also_use(&mut command, "0:v:0");
    let (_decoder, mut stream) = spawn(command.stderr(Stdio::null()))?;
    let mut peaks = Vec::new();
    let mut chunk = vec![0u8; (RATE / PEAK_RATE) as usize * 2];
    while read_full(&mut stream, &mut chunk)? {
        let peak = chunk
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b).unsigned_abs())
            .max()
            .unwrap_or(0);
        peaks.push((peak >> 7).min(255) as u8);
    }
    Ok(peaks)
}

/// Fills `buffer`, or returns false at the end of the stream.
pub fn read_full(stream: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<bool> {
    match stream.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

/// The whole audio track as mono speech samples. Silent when there is no audio.
pub fn decode_speech(path: &Path, track: usize, progress: &Progress) -> Result<Vec<i16>> {
    if probe_for(path, progress)?.audio.is_empty() {
        return Ok(Vec::new());
    }
    let mut command = ffmpeg();
    video_input(&mut command, path);
    command
        .args(["-map", &format!("0:a:{track}"), "-af", KEEP_TIMES])
        .args(["-ac", "1", "-ar", &SPEECH_RATE.to_string()])
        .args(["-f", "s16le", "-"]);
    also_use(&mut command, "0:v:0");
    run_for(&mut command, progress, |mut stream| {
        let mut samples = Vec::new();
        let mut chunk = Vec::new();
        while (&mut stream).take(1 << 20).read_to_end(&mut chunk)? > 0 {
            let pairs = chunk.as_chunks::<2>().0;
            samples.extend(pairs.iter().map(|b| i16::from_le_bytes(*b)));
            chunk.clear();
        }
        Ok(samples)
    })
}

/// The width of a pixel for its height, in a filter.
fn stretch() -> String {
    let (least, most) = (1.0 / MAX_STRETCH, MAX_STRETCH);
    format!("if(between(sar,{least},{most}),sar,1)")
}

/// One JPEG, `width` pixels wide, in the proportions the video is shown in.
fn still(
    video: &Path,
    ms: u64,
    width: u32,
    colors: &str,
    quality: &str,
    target: &Path,
    progress: &Progress,
) -> Result<()> {
    let stretch = stretch();
    let filter = format!(
        "{colors}scale={width}:'round({}*ih/iw/{stretch})*2',setsar=1",
        width / 2
    );
    let mut command = ffmpeg();
    // For so few frames, starting more threads takes longer than they save.
    command.args(["-threads", "1"]);
    video_input_at(&mut command, video, ms);
    // Without `-update`, a `%d` in the path would be replaced by a number.
    command
        .args(["-map", "0:v:0", "-frames:v", "1", "-update", "1"])
        .args(["-vf", &filter, "-q:v", quality])
        .arg(input(target));
    run_for(&mut command, progress, read_all)?;
    if !target.is_file() {
        bail!(t("No frame could be read for the thumbnail"));
    }
    Ok(())
}

pub fn thumbnail(video: &Path, ms: u64, target: &Path, progress: &Progress) -> Result<()> {
    still(video, ms, 640, "", "3", target, progress)
}

fn is_jpeg(head: &[u8]) -> bool {
    head.starts_with(&[0xff, 0xd8, 0xff])
}

/// Tells pictures by their first 12 bytes. SVG is not among them: it can name other files.
pub(crate) fn is_picture(head: &[u8]) -> bool {
    is_jpeg(head)
        || head.starts_with(b"\x89PNG\r\n\x1a\n")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
}

pub fn to_jpeg(image: &Path, target: &Path) -> Result<()> {
    let mut head = Vec::new();
    File::open(image)?.take(12).read_to_end(&mut head)?;
    if is_jpeg(&head) {
        std::fs::copy(image, target)?;
        return Ok(());
    }
    ensure!(
        is_picture(&head),
        tf("Could not read {}", &[&image.display()])
    );
    // Through stdin, because FFmpeg reads a `%d` in an image's path as a number.
    run(ffmpeg()
        .stdin(File::open(image)?)
        .args([
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-update",
            "1",
            "-q:v",
            "3",
        ])
        .arg(input(target)))?;
    Ok(())
}

/// Stills 1280 pixels wide at each position, a few at a time.
pub fn stills(
    video: &Path,
    wanted: &[(u64, PathBuf)],
    progress: &Progress,
    report: &(dyn Fn(f64) + Sync),
) -> Result<()> {
    let info = probe_for(video, progress)?;
    let colors = normal_colors(&info);
    let next = AtomicUsize::new(0);
    let failure = Mutex::new(None);
    let last_frame = info.duration_ms.saturating_sub(500);
    let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 6));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some((ms, target)) = wanted.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let (mut at, mut back) = ((*ms).min(last_frame), 500);
                    let result = loop {
                        let result = still(video, at, 1280, colors, "4", target, progress);
                        if result.is_ok() || at == 0 || progress.check().is_err() {
                            break result;
                        }
                        // The sound may go on after the last picture, so look further back.
                        at = at.saturating_sub(back);
                        back *= 2;
                    };
                    if let Err(error) = result {
                        *failure.lock().unwrap() = Some(error);
                        next.store(wanted.len(), Ordering::Relaxed);
                        return;
                    }
                    let done = next.load(Ordering::Relaxed).min(wanted.len());
                    report(done as f64 / wanted.len() as f64);
                }
            });
        }
    });
    failure.into_inner().unwrap().map_or(Ok(()), Err)
}

/// The start of a filter that brings HDR down to normal colours. Empty for other
/// videos, and when this FFmpeg cannot do it.
fn normal_colors(info: &MediaInfo) -> &'static str {
    static POSSIBLE: OnceLock<bool> = OnceLock::new();
    let possible = || {
        let filters = run(command("ffmpeg").args(["-hide_banner", "-filters"]));
        filters.is_ok_and(|text| String::from_utf8_lossy(&text).contains(" zscale "))
    };
    if info.hdr && *POSSIBLE.get_or_init(possible) {
        "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable,\
         zscale=t=bt709:m=bt709:r=tv,format=yuv420p,"
    } else {
        ""
    }
}

/// Square pixels, even sides and normal colours.
fn picture_filter(info: &MediaInfo) -> String {
    let colors = normal_colors(info);
    let stretch = stretch();
    format!("{colors}scale='round(iw*{stretch}/2)*2':trunc(ih/2)*2,setsar=1")
}

/// H.264 and AAC in MP4: hardware-decodable on every desktop and Android phone.
/// H.264 video that already fits is copied without quality loss.
pub fn encode_mp4(
    video: &Path,
    track: usize,
    target: &Path,
    quality: Quality,
    progress: &Progress,
) -> Result<()> {
    let info = probe_for(video, progress)?;
    let mut command = ffmpeg();
    video_input(&mut command, video);
    command.args(["-map", "0:v:0"]);
    h264(&mut command, &info, quality);
    map_audio(&mut command, &info, track, &["-c:a", "aac", "-b:a", "160k"]);
    command.args(["-movflags", "+faststart", "-f", "mp4"]);
    transcode(&mut command, target, info.duration_ms, progress, &|f| {
        progress.set(f * 0.98)
    })
}

/// Writes the film's sound with the voices in it: stereo `f32` samples at the rate of `mix`.
pub fn mix_sound(
    video: &Path,
    track: usize,
    duration_ms: u64,
    mix: &Mix,
    target: &Path,
    progress: &Progress,
) -> Result<()> {
    let has_sound = track < probe_for(video, progress)?.audio.len();
    let mut film = match has_sound {
        true => Some(audio_stream(video, track, 0, mix.rate)?),
        false => None,
    };
    if let Some((decoder, _)) = &film {
        progress.watch(&decoder.child);
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create(target)?);
    let frames = duration_ms * mix.rate as u64 / 1000;
    let mut bytes = vec![0u8; 8 * 8192];
    let mut first = 0;
    while first < frames {
        progress.check()?;
        let count = (frames - first).min(8192) as usize;
        let mut filled = 0;
        if let Some((_, stream)) = &mut film {
            while filled < count * 8 {
                match stream.read(&mut bytes[filled..count * 8])? {
                    0 => break,
                    read => filled += read,
                }
            }
        }
        // The sound may end before the picture.
        bytes[filled..].fill(0);
        let samples = bytes[..count * 8].as_chunks::<4>().0;
        let mut samples: Vec<f32> = samples.iter().map(|b| f32::from_le_bytes(*b)).collect();
        mix.apply(first, &mut samples);
        for sample in samples {
            out.write_all(&sample.to_le_bytes())?;
        }
        first += count as u64;
        progress.set(first as f64 / frames as f64 * 0.3);
    }
    out.flush()?;
    Ok(())
}

/// The film's picture with other sound, as H.264 and AAC in MP4.
pub fn encode_dub(
    video: &Path,
    sound: &Path,
    rate: u32,
    target: &Path,
    progress: &Progress,
) -> Result<()> {
    let info = probe_for(video, progress)?;
    let mut command = ffmpeg();
    video_input(&mut command, video);
    command
        .args(["-f", "f32le", "-ar", &rate.to_string(), "-ac", "2", "-i"])
        .arg(input(sound))
        .args(["-map", "0:v:0", "-map", "1:a:0"]);
    h264(&mut command, &info, Quality::High);
    command
        .args(["-c:a", "aac", "-b:a", "192k"])
        .args(["-map_metadata", "-1", "-map_chapters", "-1"])
        .args(["-movflags", "+faststart", "-f", "mp4"]);
    transcode(&mut command, target, info.duration_ms, progress, &|f| {
        progress.set(0.3 + f * 0.7)
    })
}

/// Only the sound of a dub, as AAC in M4A.
pub fn encode_sound(
    sound: &Path,
    rate: u32,
    target: &Path,
    duration_ms: u64,
    progress: &Progress,
) -> Result<()> {
    let mut command = ffmpeg();
    command
        .args(["-f", "f32le", "-ar", &rate.to_string(), "-ac", "2", "-i"])
        .arg(input(sound))
        .args(["-c:a", "aac", "-b:a", "192k", "-f", "ipod"]);
    transcode(&mut command, target, duration_ms, progress, &|f| {
        progress.set(0.5 + f * 0.5)
    })
}

/// Copies H.264 that every device can play, and encodes everything else.
fn h264(command: &mut Command, info: &MediaInfo, quality: Quality) {
    if info.video_codec == "h264" && matches!(info.pixel_format.as_str(), "yuv420p" | "yuvj420p") {
        command.args(["-c:v", "copy"]);
        return;
    }
    command
        .args(["-vf", &picture_filter(info), "-pix_fmt", "yuv420p"])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            quality.crf(),
        ]);
}

/// Theora and Vorbis in Ogg, the only video the Choicer Voicer engine plays.
pub fn encode_ogv(
    video: &Path,
    track: usize,
    target: &Path,
    progress: &Progress,
    report: &dyn Fn(f64),
) -> Result<()> {
    if ffmpeg_info().is_some_and(|ffmpeg| !ffmpeg.theora) {
        bail!(t(
            "This FFmpeg cannot make Choicer Voicer packs. Install one with Theora and Vorbis."
        ));
    }
    let info = probe_for(video, progress)?;
    let highest = Cell::new(0.0);
    let report = |fraction: f64| {
        highest.set(fraction.max(highest.get()));
        report(highest.get());
    };
    if info.video_codec != "theora" {
        match pieces::encode_ogv(video, &info, track, target, progress, &report) {
            Ok(()) => return Ok(()),
            Err(error) => {
                progress.check()?;
                // One program for everything is slow, but copes with more.
                eprintln!("Exporting without pieces: {error:#}");
            }
        }
    }
    let mut command = ffmpeg();
    video_input(&mut command, video);
    command.args(["-map", "0:v:0"]);
    if info.video_codec == "theora" {
        command.args(["-c:v", "copy"]);
    } else {
        command.args(["-vf", &picture_filter(&info), "-pix_fmt", "yuv420p"]);
        theora(&mut command);
    }
    map_audio(&mut command, &info, track, &VORBIS);
    command.args(["-f", "ogg"]);
    transcode(&mut command, target, info.duration_ms, progress, &report)
}

fn theora(command: &mut Command) {
    static HAS_SPEED: OnceLock<bool> = OnceLock::new();
    let has_speed = || {
        let help = run(self::command("ffmpeg").args(["-hide_banner", "-h", "encoder=libtheora"]));
        help.is_ok_and(|text| String::from_utf8_lossy(&text).contains("-speed_level"))
    };
    command.args([
        "-c:v",
        "libtheora",
        "-q:v",
        "7",
        "-g",
        &THEORA_GOP.to_string(),
    ]);
    // Looks the same as the slowest level.
    if *HAS_SPEED.get_or_init(has_speed) {
        command.args(["-speed_level", "2"]);
    }
}

fn map_audio(command: &mut Command, info: &MediaInfo, track: usize, codec: &[&str]) {
    if track < info.audio.len() {
        command
            .args(["-map", &format!("0:a:{track}"), "-ac", "2", "-ar", "48000"])
            .args(codec);
    }
    command.args(["-map_metadata", "-1", "-map_chapters", "-1"]);
}

fn transcode(
    command: &mut Command,
    target: &Path,
    duration_ms: u64,
    progress: &Progress,
    report: &dyn Fn(f64),
) -> Result<()> {
    command.args(["-progress", "pipe:1"]).arg(input(target));
    run_for(command, progress, |stdout| {
        for line in BufReader::new(stdout).lines() {
            if let Some(micros) = line?.strip_prefix("out_time_us=")
                && let Ok(micros) = micros.trim().parse::<f64>()
            {
                report((micros / 1000.0 / duration_ms.max(1) as f64).clamp(0.0, 1.0));
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn cancelling_stops_a_silent_program() {
        let progress = &Progress::default();
        std::thread::scope(|scope| {
            // Never ends and never writes, so only killing it helps.
            let endless = ["-re", "-f", "lavfi", "-i", "anullsrc", "-f", "null", "-"];
            let job = scope.spawn(move || run_for(ffmpeg().args(endless), progress, read_all));
            std::thread::sleep(Duration::from_millis(500));
            assert!(!job.is_finished());
            let started = Instant::now();
            progress.cancel();
            assert!(job.join().unwrap().is_err());
            assert!(started.elapsed() < Duration::from_secs(5));
        });
        assert!(run_for(&mut ffmpeg(), progress, read_all).is_err());
    }
}
