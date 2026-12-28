//! What must stay true for every exported film, however the export is made.
//!
//! The pictures of the generated films show their own number, so that a picture that is
//! missing, doubled or in the wrong place is found, wherever an export cuts and joins.

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};
use trackcast_core::{
    Progress, Project, legacy,
    media::{self, Quality},
    pack,
};

/// A number is shown as black and white fields, one for each bit.
const COLUMNS: u32 = 6;
const ROWS: u32 = 2;
/// Seconds between the beeps of a film.
const BEEPS: u32 = 5;
const NTSC: &str = "24000/1001";

fn ffmpeg(args: &[&str], target: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y"])
        .args(args)
        .arg(target)
        .status()
        .unwrap();
    assert!(status.success());
}

fn rate_of(text: &str) -> f64 {
    let (a, b) = text.split_once('/').unwrap_or((text, "1"));
    a.parse::<f64>().unwrap() / b.parse::<f64>().unwrap()
}

/// Pictures that show `number`, which is an expression that may use their index `N`.
fn picture(rate: &str, size: &str, number: &str) -> String {
    let bit = format!("X+{COLUMNS}*Y");
    format!(
        "color=black:s={COLUMNS}x{ROWS}:r={rate},format=gray,\
         geq=lum='255*mod(floor(({number})/pow(2,{bit})),2)',\
         scale={size}:flags=neighbor,setsar=1,format=yuv420p"
    )
}

/// A short beep at every fifth second.
fn beeps() -> String {
    format!("aevalsrc='0.8*lt(mod(t,{BEEPS}),0.2)*sin(2764*t)':s=48000")
}

/// Long groups of pictures that refer to later ones, as in most films people have.
const H264: [&str; 10] = [
    "-c:v", "libx264", "-preset", "veryfast", "-g", "250", "-bf", "3", "-pix_fmt", "yuv420p",
];
const MPEG4: [&str; 6] = ["-c:v", "mpeg4", "-q:v", "2", "-g", "100"];

/// A film of `frames` pictures with beeps that last as long.
fn film(target: &Path, picture: &str, rate: &str, frames: u32, codec: &[&str]) -> PathBuf {
    // Old FFmpeg versions end the sound too early with `-frames:v`.
    let picture = format!("{picture},trim=end_frame={frames}");
    let length = format!("{:.6}", frames as f64 / rate_of(rate));
    let beeps = beeps();
    let picture = ["-f", "lavfi", "-i", &picture];
    let sound = ["-f", "lavfi", "-t", &length, "-i", &beeps, "-c:a", "flac"];
    ffmpeg(&[&picture[..], &sound, codec].concat(), target);
    target.to_path_buf()
}

/// The numbers on the pictures shown from `start_ms` on, looking `fps` times a second.
fn numbers(video: &Path, fps: f64, start_ms: u64) -> Vec<u32> {
    // Three pixels for each field: the middle one has nothing of its neighbours.
    let (width, height) = (COLUMNS * 3, ROWS * 3);
    let info = media::probe(video).unwrap();
    let (_decoder, mut stream) =
        media::video_stream(video, &info, 0, start_ms, (width, height), fps).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let read = |(index, frame): (usize, &[u8])| {
        let bits = (0..COLUMNS * ROWS).map(|bit| {
            let (x, y) = (bit % COLUMNS * 3 + 1, bit / COLUMNS * 3 + 1);
            let light = frame[((y * width + x) * 4) as usize];
            assert!(!(80..=175).contains(&light), "picture {index} is unclear");
            u32::from(light > 127) << bit
        });
        bits.sum()
    };
    let frames = bytes.chunks_exact((width * height * 4) as usize);
    frames.enumerate().map(read).collect()
}

#[track_caller]
fn assert_numbers(seen: &[u32], expected: &[u32], what: &str) {
    let wrong = seen.iter().zip(expected).position(|(a, b)| a != b);
    if let Some(at) = wrong {
        let to = (at + 5).min(seen.len()).min(expected.len());
        let (seen, expected) = (&seen[at..to], &expected[at..to]);
        panic!("{what}: from picture {at} on {seen:?}, not {expected:?}");
    }
    assert_eq!(seen.len(), expected.len(), "{what}: number of pictures");
}

/// When the beeps start, in milliseconds.
fn heard(video: &Path) -> Vec<u64> {
    let samples = media::decode_speech(video, 0, &Progress::default()).unwrap();
    let mut starts = Vec::new();
    let mut last_loud = None;
    for (index, sample) in samples.iter().enumerate() {
        if sample.unsigned_abs() > 6000 {
            // The sound of a beep is never this long below the limit.
            if last_loud.is_none_or(|last| index - last > 24_000) {
                starts.push(index as u64 / 48);
            }
            last_loud = Some(index);
        }
    }
    starts
}

#[track_caller]
fn assert_beeps(video: &Path, length_s: f64, what: &str) {
    let expected: Vec<u64> = (0..)
        .map(|i| i * BEEPS as u64 * 1000)
        .take_while(|ms| *ms as f64 + 200.0 < length_s * 1000.0)
        .collect();
    let heard = heard(video);
    let near = heard
        .iter()
        .zip(&expected)
        .all(|(a, b)| a.abs_diff(*b) <= 20);
    assert!(
        near && heard.len() == expected.len(),
        "{what}: beeps at {heard:?}, not {expected:?}"
    );
}

fn ogv(video: &Path) -> PathBuf {
    let target = video.with_extension("out.ogv");
    media::encode_ogv(video, 0, &target, &Progress::default(), &|_| ()).unwrap();
    target
}

fn mp4(video: &Path) -> PathBuf {
    let target = video.with_extension("out.mp4");
    media::encode_mp4(video, 0, &target, Quality::Small, &Progress::default()).unwrap();
    target
}

fn names(dir: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(dir).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn every_picture_and_sound_is_in_its_place() {
    // Long enough to be cut into pieces. One is H.264, which cannot be cut anywhere.
    let films: [(&str, u32, &str, &[&str]); 5] = [
        (NTSC, 1501, "a.mkv", &H264),
        ("25", 2222, "b.mp4", &H264),
        ("25", 1013, "c.ts", &H264),
        ("30", 1999, "d.mkv", &MPEG4),
        ("60", 2557, "e.mkv", &MPEG4),
    ];
    std::thread::scope(|scope| {
        for (rate, frames, name, codec) in films {
            scope.spawn(move || {
                let dir = tempfile::tempdir().unwrap();
                let mut codec = codec.to_vec();
                match name.rsplit_once('.').unwrap().1 {
                    "mp4" => codec.extend(["-c:a", "aac"]),
                    "ts" => codec.extend(["-c:a", "mp2"]),
                    _ => {}
                }
                let picture = picture(rate, "128x72", "N");
                let film = film(&dir.path().join(name), &picture, rate, frames, &codec);
                let fps = rate_of(rate);
                let expected: Vec<u32> = (0..frames).collect();
                assert_numbers(&numbers(&film, fps, 0), &expected, name);
                for made in [ogv(&film), mp4(&film)] {
                    let what = format!("{rate} fps, {}", made.display());
                    assert_numbers(&numbers(&made, fps, 0), &expected, &what);
                    assert_beeps(&made, frames as f64 / fps, &what);
                }
            });
        }
    });
}

#[test]
fn an_exported_film_can_be_played_from_anywhere() {
    let dir = tempfile::tempdir().unwrap();
    let picture = picture("25", "128x72", "N");
    let film = film(&dir.path().join("a.mkv"), &picture, "25", 1507, &MPEG4);
    for made in [ogv(&film), mp4(&film)] {
        for first in [1, 249, 250, 251, 740, 1003, 1249, 1499] {
            let expected: Vec<u32> = (first..1507).collect();
            let what = format!("{} from {first}", made.display());
            assert_numbers(&numbers(&made, 25.0, first as u64 * 40), &expected, &what);
        }
    }
}

#[test]
fn short_films_keep_every_picture() {
    let dir = tempfile::tempdir().unwrap();
    for (rate, frames) in [
        ("25", 1),
        ("25", 2),
        (NTSC, 23),
        ("25", 49),
        ("60", 61),
        (NTSC, 241),
        ("30", 307),
    ] {
        let picture = picture(rate, "128x72", "N");
        let film = film(&dir.path().join("a.mkv"), &picture, rate, frames, &MPEG4);
        let expected: Vec<u32> = (0..frames).collect();
        for made in [ogv(&film), mp4(&film)] {
            let what = format!("{frames} at {rate}, {}", made.display());
            assert_numbers(&numbers(&made, rate_of(rate), 0), &expected, &what);
        }
    }
}

#[test]
fn pictures_of_uneven_length_keep_their_times() {
    let dir = tempfile::tempdir().unwrap();
    // 30 a second for 3 s, then 10 a second for 3 s, and so on.
    let kept = |n: u32| n % 180 < 90 || n.is_multiple_of(3);
    let picture = picture("30", "128x72", "N");
    let even = film(&dir.path().join("even.mkv"), &picture, "30", 1240, &MPEG4);
    let film = dir.path().join("a.mkv");
    let select = "select='lt(mod(n,180),90)+not(mod(n,3))'";
    let input = ["-i", even.to_str().unwrap(), "-vf", select, "-c:a", "copy"];
    ffmpeg(&[&input[..], &H264].concat(), &film);
    let shown = numbers(&film, 30.0, 0);
    let expected: Vec<u32> = (0..shown.len() as u32)
        .map(|n| (0..=n).rev().find(|n| kept(*n)).unwrap())
        .collect();
    assert_numbers(&shown, &expected, "the film");
    for made in [ogv(&film), mp4(&film)] {
        let what = made.display().to_string();
        let seen = numbers(&made, 30.0, 0);
        assert!(seen.len().abs_diff(expected.len()) <= 1, "{what}");
        // Ogg has a fixed rate, so FFmpeg may show a picture one step early or late.
        for (at, number) in seen.iter().enumerate() {
            let near = &expected[at.saturating_sub(1)..(at + 2).min(expected.len())];
            assert!(near.contains(number), "{what}: {number} at {at}: {near:?}");
        }
        assert_beeps(&made, shown.len() as f64 / 30.0, &what);
    }
}

#[test]
fn still_pictures_stay_as_long_as_they_were() {
    let dir = tempfile::tempdir().unwrap();
    // Still from 5 s to 30 s, and from 35 s to the end at 60 s.
    let number = "min(N,125)+max(min(N,875)-750,0)";
    let picture = picture("25", "128x72", number);
    let film = film(&dir.path().join("a.mkv"), &picture, "25", 1500, &MPEG4);
    let expected: Vec<u32> = (0..1500u32)
        .map(|n| n.min(125) + n.min(875).saturating_sub(750))
        .collect();
    for made in [ogv(&film), mp4(&film)] {
        let what = made.display().to_string();
        // FFmpeg does not decode Theora's repeated pictures, and guesses how long the last
        // one is shown. The length of the film is checked below instead.
        let seen = numbers(&made, 25.0, 0);
        assert!(seen.len() > 1400, "{what}: {} pictures", seen.len());
        let both = seen.len().min(expected.len());
        assert_numbers(&seen[..both], &expected[..both], &what);
        assert_beeps(&made, 60.0, &what);
        let length = media::probe(&made).unwrap().duration_ms;
        assert!(length.abs_diff(60_000) <= 60, "{what}: {length} ms");
    }
}

#[test]
fn a_picture_that_starts_late_stays_late() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let picture = picture("25", "128x72", "N");
    let film = film(&at("a.mkv"), &picture, "25", 1000, &MPEG4);
    let film = film.to_str().unwrap();
    let late = ["-itsoffset", "2", "-i", film, "-i", film];
    let copy = ["-map", "0:v", "-map", "1:a", "-c", "copy"];
    ffmpeg(&[&late[..], &copy].concat(), &at("late.mkv"));
    // The first picture is shown until the second one comes.
    let expected: Vec<u32> = (0..1050u32).map(|n| n.saturating_sub(50)).collect();
    for made in [ogv(&at("late.mkv")), mp4(&at("late.mkv"))] {
        let what = made.display().to_string();
        assert_numbers(&numbers(&made, 25.0, 0), &expected, &what);
        assert_beeps(&made, 40.0, &what);
    }
}

#[test]
fn sound_may_end_before_or_long_after_the_picture() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let picture = picture("25", "128x72", "N");
    let beeps = beeps();
    for (pictures, sound) in [(1000, "12"), (500, "71")] {
        let seconds = (pictures / 25).to_string();
        let shown = ["-f", "lavfi", "-t", &seconds, "-i", &picture];
        let heard = ["-f", "lavfi", "-t", sound, "-i", &beeps, "-c:a", "flac"];
        ffmpeg(&[&shown[..], &heard, &MPEG4].concat(), &at("a.mkv"));
        let expected: Vec<u32> = (0..pictures).collect();
        for made in [ogv(&at("a.mkv")), mp4(&at("a.mkv"))] {
            let what = format!("{sound} s of sound, {}", made.display());
            assert_numbers(&numbers(&made, 25.0, 0), &expected, &what);
            assert_beeps(&made, sound.parse().unwrap(), &what);
        }
    }
}

#[test]
fn silent_films_and_odd_sizes_work() {
    let dir = tempfile::tempdir().unwrap();
    for (size, even) in [("129x73", (130, 72)), ("99x57", (100, 56))] {
        let picture = picture("25", size, "N").replace("yuv420p", "yuv444p");
        let film = dir.path().join("a.mkv");
        let input = ["-f", "lavfi", "-i", &picture, "-frames:v", "777"];
        ffmpeg(&[&input[..], &["-c:v", "ffv1"]].concat(), &film);
        let expected: Vec<u32> = (0..777).collect();
        for made in [ogv(&film), mp4(&film)] {
            let what = format!("{size}, {}", made.display());
            let info = media::probe(&made).unwrap();
            assert_eq!((info.width, info.height), even, "{what}");
            assert!(info.audio.is_empty(), "{what}");
            assert_numbers(&numbers(&made, 25.0, 0), &expected, &what);
        }
    }
}

/// The compressed picture, without the file around it.
fn picture_data(video: &Path) -> Vec<u8> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(video)
        .args(["-map", "0:v", "-c", "copy", "-f", "data", "-"])
        .output()
        .unwrap();
    assert!(output.status.success() && !output.stdout.is_empty());
    output.stdout
}

#[test]
fn pictures_that_already_fit_are_not_encoded_again() {
    let dir = tempfile::tempdir().unwrap();
    let picture = picture("25", "128x72", "N");
    let theora = ["-c:v", "libtheora", "-q:v", "9", "-c:a", "libvorbis"];
    let film = film(&dir.path().join("a.ogv"), &picture, "25", 1000, &theora);
    let made = ogv(&film);
    assert!(picture_data(&film) == picture_data(&made));
    assert_beeps(&made, 40.0, "copied");
}

/// A film of two minutes that takes a while to encode, but not to make.
fn heavy(dir: &Path) -> PathBuf {
    let part = dir.join("part.mkv");
    let picture = "testsrc2=s=1280x720:r=25";
    film(&part, picture, "25", 50, &["-c:v", "mpeg4", "-q:v", "4"]);
    let target = dir.join("film.mkv");
    let input = ["-stream_loop", "59", "-i", part.to_str().unwrap()];
    ffmpeg(&[&input[..], &["-c", "copy"]].concat(), &target);
    std::fs::remove_file(part).unwrap();
    target
}

fn light(dir: &Path) -> PathBuf {
    let picture = picture("25", "128x72", "N");
    film(&dir.join("film.mkv"), &picture, "25", 2000, &MPEG4)
}

/// The running programs that were given a file in `dir`.
#[cfg(target_os = "linux")]
fn programs(dir: &Path) -> Vec<String> {
    let processes = std::fs::read_dir("/proc").unwrap().flatten();
    processes
        .filter_map(|process| std::fs::read(process.path().join("cmdline")).ok())
        .map(|line| String::from_utf8_lossy(&line).replace('\0', " "))
        .filter(|line| line.contains(dir.to_str().unwrap()))
        .collect()
}

/// Elsewhere the tests only see whether the files are gone.
#[cfg(not(target_os = "linux"))]
fn programs(_: &Path) -> Vec<String> {
    Vec::new()
}

type Export = fn(&Project, &Path, &Progress) -> anyhow::Result<()>;

const OGV: Export = |project, target, progress| {
    let report = |f| progress.set(f);
    let result = media::encode_ogv(&project.video, 0, target, progress, &report);
    if result.is_err() {
        // This may stay for the caller to remove, but nothing else that it does not know of.
        let _ = std::fs::remove_file(target);
    }
    result
};
const TCAST: Export =
    |project, target, progress| pack::export(project, target, Quality::Balanced, progress);

/// A project with a line at every `step` seconds.
fn project(video: PathBuf, step: usize) -> Project {
    let duration_ms = media::probe(&video).unwrap().duration_ms;
    let mut project = Project::new("t".into(), video, duration_ms);
    let who = project.add_character("A");
    for start in (0..duration_ms - 1000).step_by(step * 1000) {
        project.add_clip(who, start, start + 900, "a".into());
    }
    project
}

/// Runs an export beside the film and cancels it as soon as `is_time` says so.
fn cancel_when(project: &Project, export: Export, what: &str, is_time: impl Fn(f32) -> bool) {
    let dir = project.video.parent().unwrap();
    let target = dir.join("out");
    let progress = &Progress::default();
    std::thread::scope(|scope| {
        let job = scope.spawn(|| export(project, &target, progress));
        while !is_time(progress.fraction()) && !job.is_finished() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let cancelled = Instant::now();
        progress.cancel();
        assert!(job.join().unwrap().is_err(), "{what}: ended too early");
        let took = cancelled.elapsed();
        assert!(took < Duration::from_secs(5), "{what}: took {took:?}");
    });
    assert_eq!(programs(dir), [""; 0], "{what}");
    assert_eq!(names(dir), ["film.mkv"], "{what}");
}

#[test]
fn cancelling_in_the_middle_stops_everything() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(heavy(dir.path()), 1);
    for (export, name) in [(OGV, "ogv"), (legacy::export, "zip"), (TCAST, "tcast")] {
        for wait_ms in [50, 400] {
            let started = Instant::now();
            let is_time = |_| started.elapsed() >= Duration::from_millis(wait_ms);
            cancel_when(
                &project,
                export,
                &format!("{name} at {wait_ms} ms"),
                is_time,
            );
        }
        cancel_when(&project, export, name, |fraction| fraction > 0.02);
    }
}

#[test]
fn cancelling_stops_the_stills_too() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(light(dir.path()), 1);
    cancel_when(&project, legacy::export, "stills", |f| f > 0.855);
}

#[test]
fn progress_only_goes_forward_and_reaches_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(light(dir.path()), 10);
    let reports = Mutex::new(Vec::new());
    let report = |f| reports.lock().unwrap().push(f);
    let target = dir.path().join("out.ogv");
    media::encode_ogv(&project.video, 0, &target, &Progress::default(), &report).unwrap();
    let reports = reports.into_inner().unwrap();
    assert!(reports.is_sorted(), "{reports:?}");
    assert!(
        (0.95..=1.0).contains(reports.last().unwrap()),
        "{reports:?}"
    );

    for (export, name) in [(legacy::export as Export, "out.zip"), (TCAST, "out.tcast")] {
        let progress = &Progress::default();
        let target = dir.path().join(name);
        let seen = std::thread::scope(|scope| {
            let job = scope.spawn(|| export(&project, &target, progress));
            let mut seen = vec![0.0];
            while !job.is_finished() {
                seen.push(progress.fraction());
                std::thread::sleep(Duration::from_millis(1));
            }
            job.join().unwrap().unwrap();
            seen
        });
        let back = seen.windows(2).find(|pair| pair[1] < pair[0]);
        assert_eq!(back, None, "{name}");
        assert_eq!(progress.fraction(), 1.0, "{name}");
    }
    let made = ["film.mkv", "out.ogv", "out.tcast", "out.zip"];
    assert_eq!(names(dir.path()), made);
}
