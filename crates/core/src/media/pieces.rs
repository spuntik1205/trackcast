//! Makes Ogg files with all processor cores, though libtheora itself only uses one.
//!
//! One FFmpeg decodes the film and passes it on as H.264 that looks just like it.
//! This is cut at keyframes into pieces, which several FFmpegs turn into Theora, while
//! another one encodes the sound. The last one joins everything without encoding again.

use super::*;
use crate::project::new_id;
use std::{
    fs,
    sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel},
    thread::{available_parallelism, scope},
};

/// A piece ends at the first keyframe after this much, and there is one wherever Theora
/// would have one anyway. Small pieces keep the last core from working alone at the end, and
/// memory low.
const PIECE_BYTES: usize = 8 << 20;
const PIECE_FRAMES: u64 = 4 * THEORA_GOP;
/// Pixels that may be encoded at once, because every encoder takes memory for its pictures.
const MAX_PIXELS: u64 = 20 * 1920 * 1088;
/// Faster films are left to a single FFmpeg.
const MAX_RATE: u64 = 240;

/// Frames for a number of seconds, such as 24000 for 1001.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rate(u64, u64);

impl Rate {
    fn text(self) -> String {
        format!("{}/{}", self.0, self.1)
    }

    /// When a frame is shown.
    fn micros(self, frame: u64) -> u128 {
        let Self(frames, seconds) = self;
        let half = frames as u128 / 2;
        (frame as u128 * seconds as u128 * 1_000_000 + half) / frames as u128
    }
}

struct Piece {
    number: usize,
    h264: Vec<u8>,
    frames: u64,
}

struct Film<'a> {
    path: &'a Path,
    info: &'a MediaInfo,
    track: usize,
    rate: Rate,
    /// Where the pieces are.
    folder: &'a Path,
}

pub(super) fn encode_ogv(
    path: &Path,
    info: &MediaInfo,
    track: usize,
    target: &Path,
    progress: &Progress,
    report: &dyn Fn(f64),
) -> Result<()> {
    let rate = frame_rate(path, info, progress)?;
    let folder = std::path::absolute(target)?;
    let folder = folder.with_file_name(format!(".trackcast-pieces-{}", new_id()));
    fs::create_dir(&folder)?;
    let film = Film {
        path,
        info,
        track,
        rate,
        folder: &folder,
    };
    let result = film
        .encode_all(progress, &|f| report(f * 0.97))
        .and_then(|lengths| film.join(&lengths, progress, &|f| report(0.97 + f * 0.03)))
        .and_then(|joined| Ok(fs::rename(joined, target)?));
    let _ = fs::remove_dir_all(&folder);
    result
}

/// The rate that FFmpeg itself chooses for a film, which can differ from both that `ffprobe`
/// shows. The header of a YUV4MPEG file has it as a fraction.
fn frame_rate(path: &Path, info: &MediaInfo, progress: &Progress) -> Result<Rate> {
    let mut command = ffmpeg();
    video_input(&mut command, path);
    command
        .args(["-map", "0:v:0", "-vf", &picture_filter(info)])
        .args(["-pix_fmt", "yuv420p", "-frames:v", "1"])
        .args(["-f", "yuv4mpegpipe", "-"]);
    let picture = run_for(&mut command, progress, read_all)?;
    parse_rate(&picture).context("the frame rate is not usable")
}

fn parse_rate(yuv4mpeg: &[u8]) -> Option<Rate> {
    let header = yuv4mpeg.split(|byte| *byte == b'\n').next()?;
    let header = std::str::from_utf8(header).ok()?;
    let rate = header.split(' ').find_map(|word| word.strip_prefix('F'))?;
    let (frames, seconds) = rate.split_once(':')?;
    let rate = Rate(frames.parse().ok()?, seconds.parse().ok()?);
    let is_sensible = rate.0 > 0 && rate.1 > 0 && rate.0 / rate.1 < MAX_RATE;
    is_sensible.then_some(rate)
}

impl Film<'_> {
    /// Leaves the sound and all pieces in the folder, and returns the frames of each piece.
    fn encode_all(&self, progress: &Progress, report: &dyn Fn(f64)) -> Result<Vec<u64>> {
        // The first failure stops all the others.
        let part = progress.part();
        let failure = Mutex::new(None);
        let check = |result: Result<()>| {
            if let Err(error) = result {
                failure.lock().unwrap().get_or_insert(error);
                part.cancel();
            }
        };
        // Without a buffer, the film is only decoded as fast as it can be encoded.
        let (pieces, queue) = sync_channel(0);
        let queue = Arc::new(Mutex::new(queue));
        let (done, frames) = channel();
        let mut lengths = Vec::new();
        scope(|scope| {
            let (check, part) = (&check, &*part);
            scope.spawn(|| check(self.split(pieces, &mut lengths, part)));
            scope.spawn(|| check(self.encode_sound(part)));
            for _ in 0..self.encoders() {
                // The splitter stops waiting when the last encoder drops the queue.
                let (queue, done) = (queue.clone(), done.clone());
                scope.spawn(move || check(self.encode_pieces(&queue, &done, part)));
            }
            drop((queue, done));
            let Rate(per, seconds) = self.rate;
            let expected = self.info.duration_ms as f64 / 1000.0 * per as f64 / seconds as f64;
            let mut total = 0;
            for count in frames {
                total += count;
                report((total as f64 / expected.max(1.0)).min(1.0));
            }
        });
        progress.check()?;
        match failure.into_inner().unwrap() {
            Some(error) => Err(error),
            None => Ok(lengths),
        }
    }

    fn encoders(&self) -> u64 {
        let cores = available_parallelism().map_or(2, |n| n.get() as u64);
        let pixels = self.info.width as u64 * self.info.height as u64;
        // One is left for decoding, and for whatever else the computer is used for.
        (cores - 1).min(MAX_PIXELS / pixels.max(1)).max(2)
    }

    fn split(
        &self,
        pieces: SyncSender<Piece>,
        lengths: &mut Vec<u64>,
        progress: &Progress,
    ) -> Result<()> {
        let gop = THEORA_GOP.to_string();
        let mut command = ffmpeg();
        video_input(&mut command, self.path);
        command
            .args(["-map", "0:v:0", "-vf", &picture_filter(self.info)])
            .args(["-pix_fmt", "yuv420p", "-r", &self.rate.text()])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-crf", "8"])
            .args(["-g", &gop, "-keyint_min", &gop, "-sc_threshold", "0"])
            .args(["-bf", "0", "-f", "h264", "-"]);
        if self.info.has_jumps && self.track < self.info.audio.len() {
            self.sound_to(&mut command);
        } else if self.info.audible.contains(&self.track) {
            also_use(&mut command, &format!("0:a:{}", self.track));
        }
        run_for(&mut command, progress, |stdout| {
            cut(stdout, |h264, frames| {
                let number = lengths.len();
                lengths.push(frames);
                let piece = Piece {
                    number,
                    h264,
                    frames,
                };
                pieces.send(piece).context("nobody encodes the pieces")
            })
        })?;
        ensure!(!lengths.is_empty(), "the film has no frames");
        Ok(())
    }

    fn encode_sound(&self, progress: &Progress) -> Result<()> {
        // `split` does it for films with jumps, see there.
        if self.track >= self.info.audio.len() || self.info.has_jumps {
            return Ok(());
        }
        let mut command = ffmpeg();
        video_input(&mut command, self.path);
        self.sound_to(&mut command);
        also_use(&mut command, "0:v:0");
        run_for(&mut command, progress, read_all)?;
        Ok(())
    }

    fn sound_to(&self, command: &mut Command) {
        map_audio(command, self.info, self.track, &VORBIS);
        command
            .args(["-f", "ogg"])
            .arg(input(&self.folder.join("sound.ogg")));
    }

    fn encode_pieces(
        &self,
        queue: &Mutex<Receiver<Piece>>,
        done: &Sender<u64>,
        progress: &Progress,
    ) -> Result<()> {
        loop {
            // The lock is given back before encoding.
            let piece = queue.lock().unwrap().recv();
            match piece {
                Ok(piece) => self.encode_piece(piece, done, progress)?,
                Err(_) => return Ok(()),
            }
        }
    }

    fn encode_piece(&self, piece: Piece, done: &Sender<u64>, progress: &Progress) -> Result<()> {
        let mut command = ffmpeg();
        command
            .args(["-threads", "1", "-f", "h264", "-r", &self.rate.text()])
            .args(["-i", "pipe:0", "-map", "0:v:0"]);
        theora(&mut command);
        command
            // Not Ogg, because FFmpeg before 9 would lose pictures that repeat the last one.
            .args(["-f", "nut", "-progress", "pipe:1"])
            .arg(input(&self.folder.join(name(piece.number))));
        let h264 = piece.h264;
        let mut so_far = 0;
        let mut advance = |frame: u64| {
            let frame = frame.clamp(so_far, piece.frames);
            let _ = done.send(frame - so_far);
            so_far = frame;
        };
        run_fed(
            &mut command,
            progress,
            move |mut stdin| Ok(stdin.write_all(&h264)?),
            |stdout| {
                for line in BufReader::new(stdout).lines() {
                    if let Some(frame) = line?.strip_prefix("frame=")
                        && let Ok(frame) = frame.trim().parse()
                    {
                        advance(frame);
                    }
                }
                Ok(())
            },
        )?;
        advance(piece.frames);
        Ok(())
    }

    fn join(&self, lengths: &[u64], progress: &Progress, report: &dyn Fn(f64)) -> Result<PathBuf> {
        fs::write(self.folder.join("list.txt"), list(lengths, self.rate))?;
        let mut command = ffmpeg();
        // The names in the list are looked up beside it, but not if there is a `?` in the
        // folder's name. So FFmpeg gets to see no folder.
        command
            .current_dir(self.folder)
            .args(["-f", "concat", "-i", "list.txt"]);
        let has_sound = self.track < self.info.audio.len();
        if has_sound {
            command.args(["-i", "sound.ogg"]);
        }
        command.args(["-map", "0:v:0"]);
        if has_sound {
            command.args(["-map", "1:a:0"]);
        }
        command.args(["-c", "copy", "-map_metadata", "-1", "-f", "ogg"]);
        let target = self.folder.join("joined.ogv");
        transcode(
            &mut command,
            &target,
            self.info.duration_ms,
            progress,
            report,
        )?;
        Ok(target)
    }
}

fn name(piece: usize) -> String {
    format!("{piece}.nut")
}

/// The pieces for FFmpeg's `concat`. It needs their durations, since Theora has no packets
/// for frames that repeat the last one. Rounding must not add up over a long film.
fn list(lengths: &[u64], rate: Rate) -> String {
    let mut text = String::from("ffconcat version 1.0\n");
    let mut start = 0;
    for (piece, frames) in lengths.iter().enumerate() {
        let micros = rate.micros(start + frames) - rate.micros(start);
        let (seconds, rest) = (micros / 1_000_000, micros % 1_000_000);
        text += &format!("file {}\nduration {seconds}.{rest:06}\n", name(piece));
        start += frames;
    }
    text
}

/// Reads H.264 and gives it to `send` in pieces, each with its number of frames.
fn cut(mut stream: impl Read, mut send: impl FnMut(Vec<u8>, u64) -> Result<()>) -> Result<()> {
    let mut piece = Vec::new();
    // Everything before `seen` was looked at.
    let (mut seen, mut frames) = (0, 0);
    loop {
        let read = (&mut stream).take(1 << 18).read_to_end(&mut piece)?;
        while let Some(unit) = next_unit(&piece, &mut seen) {
            match (piece[unit] & 0x1f, piece[unit + 1]) {
                // The parameters before a keyframe. The three bytes ahead mark their beginning.
                (7, _) if frames > 0 => {
                    ensure!(
                        frames % THEORA_GOP == 0,
                        "a keyframe is not where it should be"
                    );
                    if frames >= PIECE_FRAMES || unit >= PIECE_BYTES {
                        let rest = piece.split_off(unit - 3);
                        send(std::mem::replace(&mut piece, rest), frames)?;
                        (seen, frames) = (4, 0);
                    }
                }
                // Part of a picture, and its first one if the next number is 0, written as a 1.
                (1 | 5, 0x80..) => frames += 1,
                _ => {}
            }
        }
        if read == 0 {
            break;
        }
    }
    if frames > 0 {
        send(piece, frames)?;
    }
    Ok(())
}

/// Finds the next `00 00 01` with at least two bytes after it, and returns where those are.
fn next_unit(bytes: &[u8], seen: &mut usize) -> Option<usize> {
    while *seen + 4 < bytes.len() {
        match bytes[*seen + 2] {
            0 => *seen += 1,
            1 if bytes[*seen] == 0 && bytes[*seen + 1] == 0 => {
                *seen += 3;
                return Some(*seen);
            }
            _ => *seen += 3,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces_of(h264: &[u8]) -> Vec<(Vec<u8>, u64)> {
        let mut pieces = Vec::new();
        cut(h264, |piece, frames| {
            pieces.push((piece, frames));
            Ok(())
        })
        .unwrap();
        pieces
    }

    #[test]
    fn h264_is_cut_at_keyframes_only() {
        let mut film = Vec::new();
        for frame in 0..PIECE_FRAMES * 2 + 5 {
            if frame % THEORA_GOP == 0 {
                film.extend(b"\0\0\x01\x67pars\0\0\x01\x68more\0\0\x01\x65\x88key");
            } else {
                // A picture in two parts is one frame.
                film.extend(b"\0\0\x01\x41\x9afirst\0\0\x01\x41\x1asecond");
            }
        }
        let pieces = pieces_of(&film);
        let lengths: Vec<u64> = pieces.iter().map(|piece| piece.1).collect();
        assert_eq!(lengths, [PIECE_FRAMES, PIECE_FRAMES, 5]);
        assert!(pieces.iter().all(|p| p.0.starts_with(b"\0\0\x01\x67")));
        assert_eq!(
            pieces.into_iter().flat_map(|p| p.0).collect::<Vec<_>>(),
            film
        );
        assert!(pieces_of(b"").is_empty());
    }

    #[test]
    fn durations_do_not_drift() {
        let rate = Rate(24000, 1001);
        let lengths = [48; 4000];
        let text = list(&lengths, rate);
        let durations = text.lines().filter_map(|l| l.strip_prefix("duration "));
        let micros = durations.map(|d| d.replace('.', "").parse::<u128>().unwrap());
        assert_eq!(micros.sum::<u128>(), rate.micros(48 * 4000));
        assert_eq!(rate.micros(24000), 1_001_000_000);
    }

    #[test]
    fn rates_are_read_exactly() {
        let rate = |text: &str| parse_rate(text.as_bytes());
        let header = "YUV4MPEG2 W320 H180 F30000:1001 Ip A1:1 C420mpeg2\nFRAME\nF";
        assert_eq!(rate(header), Some(Rate(30000, 1001)));
        assert_eq!(rate("YUV4MPEG2 F90000:1\n"), None);
        assert_eq!(rate("YUV4MPEG2 F0:0\n"), None);
        assert_eq!(rate(""), None);
    }
}
