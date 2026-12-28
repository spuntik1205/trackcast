//! Awkward but real videos, generated with ffmpeg.

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};
use trackcast_core::{Progress, Project, legacy, media, media::Quality, pack};

const PICTURE: &str = "testsrc2=s=320x180:r=25";
/// Silence with one second of sound from `at` on.
fn beep(at: u32) -> String {
    format!("aevalsrc='between(t,{at},{at}+1)*sin(2764*t)':s=48000")
}

fn make(target: &Path, args: &[&str]) -> PathBuf {
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args)
        .arg(target)
        .status()
        .unwrap();
    assert!(status.success());
    target.to_path_buf()
}

/// Joins a picture and a sound that start at different times.
fn shifted(dir: &Path, picture_at: &str, sound_at: &str, beep_at: u32) -> PathBuf {
    make(
        &dir.join("shifted.mkv"),
        &[
            "-itsoffset",
            picture_at,
            "-f",
            "lavfi",
            "-t",
            "5",
            "-i",
            PICTURE,
            "-itsoffset",
            sound_at,
            "-f",
            "lavfi",
            "-t",
            "6",
            "-i",
            &beep(beep_at),
            "-map",
            "0",
            "-map",
            "1",
            "-c:v",
            "mpeg4",
            "-c:a",
            "flac",
        ],
    )
}

fn heard_at(video: &Path, start_ms: u64) -> u64 {
    let (_decoder, mut stream) = media::audio_stream(video, 0, start_ms, 48_000).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let samples = bytes.as_chunks::<4>().0;
    let first = samples
        .iter()
        .position(|b| f32::from_le_bytes(*b).abs() > 0.1);
    start_ms + first.unwrap() as u64 / 2 * 1000 / 48_000
}

fn seen_at(video: &Path) -> u64 {
    let peaks = media::waveform(video, 0).unwrap();
    peaks.iter().position(|p| *p > 25).unwrap() as u64 * 1000 / media::PEAK_RATE
}

fn is_near(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= 40
}

#[test]
fn sound_keeps_its_place_when_it_starts_late() {
    let dir = tempfile::tempdir().unwrap();
    let video = shifted(dir.path(), "0", "1", 0);
    assert!(is_near(seen_at(&video), 1000), "{}", seen_at(&video));
    for start in [0, 500] {
        let heard = heard_at(&video, start);
        assert!(is_near(heard, 1000), "from {start}: {heard}");
    }
}

#[test]
fn sound_and_picture_agree_when_the_picture_starts_late() {
    let dir = tempfile::tempdir().unwrap();
    let video = shifted(dir.path(), "1", "0", 3);
    assert!(is_near(seen_at(&video), 3000), "{}", seen_at(&video));
    for start in [0, 500, 2000] {
        let heard = heard_at(&video, start);
        assert!(is_near(heard, 3000), "from {start}: {heard}");
    }
    let frames = frames(&video, 0, 0);
    assert!((149..=151).contains(&frames), "{frames} frames, not 6 s");
}

/// How many frames are played from `start_ms` on.
fn frames(video: &Path, track: usize, start_ms: u64) -> usize {
    let info = media::probe(video).unwrap();
    let (_decoder, mut stream) =
        media::video_stream(video, &info, track, start_ms, (32, 18), 25.0).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    bytes.len() / (32 * 18 * 4)
}

/// When a white picture is first shown.
fn white_at(video: &Path) -> u64 {
    let info = media::probe(video).unwrap();
    let (_decoder, mut stream) = media::video_stream(video, &info, 0, 0, (2, 2), 25.0).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let white = bytes.as_chunks::<16>().0.iter().position(|f| f[0] > 128);
    white.unwrap() as u64 * 40
}

#[test]
fn broadcast_files_keep_picture_and_sound_together() {
    let dir = tempfile::tempdir().unwrap();
    let flash = "color=black:s=64x36:r=25,drawbox=c=white:t=fill:enable='between(t,3,4)'";
    for name in ["a.ts", "a.mpg"] {
        for (picture_at, sound_at, white, beeps) in [("0", "1", 3000, 4000), ("1", "0", 4000, 3000)]
        {
            let video = make(
                &dir.path().join(name),
                &[
                    "-itsoffset",
                    picture_at,
                    "-f",
                    "lavfi",
                    "-t",
                    "6",
                    "-i",
                    flash,
                    "-itsoffset",
                    sound_at,
                    "-f",
                    "lavfi",
                    "-t",
                    "6",
                    "-i",
                    &beep(3),
                    "-map",
                    "0",
                    "-map",
                    "1",
                    "-c:v",
                    "mpeg2video",
                    "-c:a",
                    "mp2",
                ],
            );
            assert!(is_near(white_at(&video), white), "{name}: {white}");
            assert!(is_near(seen_at(&video), beeps), "{name}: {beeps}");
            for start in [0, 500] {
                assert!(is_near(heard_at(&video, start), beeps), "{name}: {beeps}");
            }
            let speech = media::decode_speech(&video, 0, &Progress::default()).unwrap();
            let first = speech.iter().position(|s| s.unsigned_abs() > 3000).unwrap();
            assert!(is_near(first as u64 / 48, beeps), "{name}: {beeps}");
        }
    }
}

#[test]
fn a_picture_plays_next_to_sound_that_ffmpeg_has_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let inputs = |sound_at: &'static str| {
        let picture = ["-f", "lavfi", "-t", "14", "-i", PICTURE];
        let sound = [
            "-itsoffset",
            sound_at,
            "-f",
            "lavfi",
            "-t",
            "2",
            "-i",
            "sine",
        ];
        [picture.as_slice(), &sound].concat()
    };
    let codecs = [
        "-c:v",
        "mpeg2video",
        "-b:v",
        "6M",
        "-minrate",
        "6M",
        "-maxrate",
        "6M",
        "-bufsize",
        "2M",
        "-c:a",
        "mp2",
    ];
    let late = [inputs("12"), codecs.to_vec()].concat();
    let late = make(&dir.path().join("late.ts"), &late);
    // The second track is declared, but the filter lets none of its sound through.
    let maps = [
        "-map",
        "0:v",
        "-map",
        "1:a",
        "-map",
        "1:a",
        "-filter:a:1",
        "aselect=0",
    ];
    let empty = [inputs("0"), maps.to_vec(), codecs.to_vec()].concat();
    let empty = make(&dir.path().join("empty.ts"), &empty);
    for (video, tracks, audible) in [(late, 1, vec![]), (empty, 2, vec![0])] {
        let info = media::probe(&video).unwrap();
        assert_eq!((info.audio.len(), &info.audible), (tracks, &audible));
        for start in [0, 5000] {
            for track in 0..tracks {
                let frames = frames(&video, track, start);
                let expected = (14_000 - start as usize) / 40;
                assert!(frames.abs_diff(expected) < 15, "{frames} from {start}");
            }
        }
    }
}

#[test]
fn an_impossible_pixel_shape_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let picture = "testsrc2=s=320x180:r=25,setsar=1000";
    let video = make(
        &dir.path().join("wide.mp4"),
        &["-f", "lavfi", "-t", "1", "-i", picture, "-c:v", "mpeg4"],
    );
    let info = media::probe(&video).unwrap();
    assert_eq!((info.width, info.height), (320, 180));
    let mp4 = dir.path().join("out.mp4");
    media::encode_mp4(&video, 0, &mp4, Quality::Small, &Progress::default()).unwrap();
    let info = media::probe(&mp4).unwrap();
    assert_eq!((info.width, info.height), (320, 180));
    let picture = dir.path().join("picture.jpg");
    media::thumbnail(&video, 0, &picture, &Progress::default()).unwrap();
}

#[test]
fn late_sound_stays_late_in_both_formats() {
    let dir = tempfile::tempdir().unwrap();
    let video = shifted(dir.path(), "0", "1", 0);
    let progress = Progress::default();
    let ogv = dir.path().join("out.ogv");
    media::encode_ogv(&video, 0, &ogv, &progress, &|_| ()).unwrap();
    let mp4 = dir.path().join("out.mp4");
    media::encode_mp4(&video, 0, &mp4, Quality::Small, &progress).unwrap();
    for made in [ogv, mp4] {
        assert!(is_near(seen_at(&made), 1000), "{}", seen_at(&made));
    }
}

#[test]
fn lines_after_the_last_picture_can_be_exported() {
    let dir = tempfile::tempdir().unwrap();
    let video = shifted(dir.path(), "0", "4", 0);
    let mut project = Project::new("t".into(), video, 10_000);
    let who = project.add_character("A");
    project.add_clip(who, 9400, 10_000, "a".into());
    // `%d` in the path also used to break the stills.
    let folder = dir.path().join("100%dabing");
    std::fs::create_dir(&folder).unwrap();
    let target = folder.join("out.zip");
    legacy::export(&project, &target, &Progress::default()).unwrap();
    let back = pack::import(&target, &dir.path().join("a"), &Progress::default()).unwrap();
    assert_eq!(back.0.clips, project.clips);
}

#[test]
fn size_is_what_the_viewer_sees() {
    let dir = tempfile::tempdir().unwrap();
    let flat = make(
        &dir.path().join("flat.mp4"),
        &[
            "-f", "lavfi", "-t", "1", "-i", PICTURE, "-c:v", "libx264", "-pix_fmt", "yuv420p",
        ],
    );
    let turned = dir.path().join("turned.mp4");
    let turn = |before: &[&str], after: &[&str]| {
        let mut command = Command::new("ffmpeg");
        command.args(["-v", "error", "-y"]).args(before);
        command
            .arg("-i")
            .arg(&flat)
            .args(["-c", "copy"])
            .args(after);
        command.arg(&turned).status().unwrap().success()
    };
    // FFmpeg before version 6 only knows the second way, and newer ones only the first.
    assert!(
        turn(&["-display_rotation", "90"], &[]) || turn(&[], &["-metadata:s:v:0", "rotate=90"])
    );
    let wide = make(
        &dir.path().join("wide.mkv"),
        &[
            "-f",
            "lavfi",
            "-t",
            "1",
            "-i",
            "testsrc2=s=720x576:r=25,setsar=64/45",
            "-c:v",
            "mpeg4",
        ],
    );
    for (video, size) in [(turned, (180, 320)), (wide, (1024, 576))] {
        let info = media::probe(&video).unwrap();
        assert_eq!((info.width, info.height), size);
        let project = Project::new("t".into(), video, info.duration_ms);
        let target = dir.path().join("out.tcast");
        pack::export(&project, &target, Quality::Small, &Progress::default()).unwrap();
        let (back, _) = pack::import(&target, dir.path(), &Progress::default()).unwrap();
        let info = media::probe(&back.video).unwrap();
        assert_eq!((info.width, info.height), size);

        let ogv = dir.path().join("out.ogv");
        media::encode_ogv(&project.video, 0, &ogv, &Progress::default(), &|_| ()).unwrap();
        let info = media::probe(&ogv).unwrap();
        assert_eq!((info.width, info.height), size);

        let picture = dir.path().join("picture.jpg");
        media::thumbnail(&project.video, 0, &picture, &Progress::default()).unwrap();
        let shape = |(w, h): (u32, u32)| (w as f64 / h as f64 * 100.0).round();
        let output = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=width,height",
                "-of",
                "csv=p=0",
            ])
            .arg(&picture)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let (w, h) = text.trim().split_once(',').unwrap();
        assert_eq!(shape((w.parse().unwrap(), h.parse().unwrap())), shape(size));
    }
}

#[test]
fn browser_recordings_have_a_duration() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-t", "2", "-i", PICTURE])
        .args(["-c:v", "libvpx", "-deadline", "realtime", "-f", "webm", "-"])
        .output()
        .unwrap();
    let video = dir.path().join("recording.webm");
    std::fs::write(&video, output.stdout).unwrap();
    assert_eq!(media::probe(&video).unwrap().duration_ms, 2000);
    media::frame_at(&video, 1500, (32, 18)).unwrap();
}

#[test]
fn playlists_are_not_videos() {
    let dir = tempfile::tempdir().unwrap();
    let private = make(
        &dir.path().join("private.ts"),
        &[
            "-f",
            "lavfi",
            "-t",
            "1",
            "-i",
            PICTURE,
            "-c:v",
            "mpeg2video",
        ],
    );
    media::probe(&private).unwrap();
    let list = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n{}\n#EXT-X-ENDLIST\n",
        private.display()
    );
    for name in ["dub_video.m3u8", "video.mp4"] {
        let playlist = dir.path().join(name);
        std::fs::write(&playlist, &list).unwrap();
        assert!(media::probe(&playlist).is_err());
        let target = dir.path().join("still.jpg");
        assert!(media::thumbnail(&playlist, 0, &target, &Progress::default()).is_err());
        assert!(media::frame_at(&playlist, 0, (32, 18)).is_err());
        assert!(media::waveform(&playlist, 0).unwrap().is_empty());
    }
}

#[test]
fn hdr_becomes_normal_colours() {
    let dir = tempfile::tempdir().unwrap();
    let tags = "format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:\
                colorspace=bt2020nc:range=tv";
    let video = make(
        &dir.path().join("hdr.mkv"),
        &[
            "-f", "lavfi", "-t", "1", "-i", PICTURE, "-vf", tags, "-c:v", "ffv1",
        ],
    );
    let info = media::probe(&video).unwrap();
    assert!(info.hdr);
    let project = Project::new("t".into(), video, info.duration_ms);
    let target = dir.path().join("out.tcast");
    pack::export(&project, &target, Quality::Small, &Progress::default()).unwrap();
    let ogv = dir.path().join("out.ogv");
    media::encode_ogv(&project.video, 0, &ogv, &Progress::default(), &|_| ()).unwrap();

    let filters = Command::new("ffmpeg").arg("-filters").output().unwrap();
    if String::from_utf8_lossy(&filters.stdout).contains(" zscale ") {
        let (back, _) = pack::import(&target, dir.path(), &Progress::default()).unwrap();
        assert!(!media::probe(&back.video).unwrap().hdr);
    }
}
