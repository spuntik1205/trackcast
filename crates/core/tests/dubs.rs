//! From a pack and a voice to a finished video.

use std::{path::Path, process::Command};
use trackcast_core::{
    Progress, Project,
    dub::{Dub, Person},
    media::{self, Quality},
    pack,
    sound::Voice,
};

const RATE: u32 = 48_000;

fn film(path: &Path, sound: bool) {
    let mut command = Command::new("ffmpeg");
    command
        .args(["-v", "error", "-f", "lavfi", "-t", "4", "-i"])
        .arg("testsrc2=s=64x36:r=25");
    if sound {
        command
            .args(["-f", "lavfi", "-t", "4", "-i"])
            .arg("sine=f=300:r=48000");
    }
    let status = command.args(["-c:v", "mpeg4"]).arg(path).status().unwrap();
    assert!(status.success());
}

fn tone(hz: f32, seconds: f32) -> Voice {
    let samples = (0..(RATE as f32 * seconds) as usize)
        .map(|i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.3);
    Voice {
        rate: RATE,
        samples: samples.collect(),
    }
}

/// How much of a tone there is in a part of the sound.
fn amount(samples: &[i16], hz: f32, from: f32, to: f32) -> f32 {
    let part = &samples[(from * RATE as f32) as usize..(to * RATE as f32) as usize];
    let (mut a, mut b) = (0., 0.);
    for (i, sample) in part.iter().enumerate() {
        let angle = i as f32 * hz * std::f32::consts::TAU / RATE as f32;
        a += *sample as f32 / 32768. * angle.sin();
        b += *sample as f32 / 32768. * angle.cos();
    }
    (a * a + b * b).sqrt() * 2. / part.len() as f32
}

#[test]
fn a_dub_is_kept_and_becomes_a_video() {
    for sound in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let progress = Progress::default();
        film(&at("film.mkv"), sound);
        let mut project = Project::new("Film".into(), at("film.mkv"), 4000);
        let who = project.add_character("A");
        let line = project.add_clip(who, 1000, 2000, "La".into());
        pack::export(&project, &at("film.tcast"), Quality::High, &progress).unwrap();

        let open = || Dub::open(&at("film.tcast"), "ab", &at("dub"), &progress).unwrap();
        let mut dub = open();
        assert!(
            dub.export(&at("x.mp4"), 0., &progress).is_err(),
            "nothing recorded"
        );
        let me = Person {
            id: "12".repeat(16),
            name: "Ann".into(),
            picture: None,
        };
        dub.board.meet(me.clone());
        dub.board.claim(&dub.project, who, &me.id);
        dub.record(line, 1000, &tone(500., 1.), &me.id).unwrap();
        let take = dub.record(line, 1000, &tone(900., 1.), &me.id).unwrap();

        // Everything is still there the next time, apart from the first try.
        std::fs::remove_file(at("film.mkv")).unwrap();
        let dub = open();
        assert_eq!(dub.board.takes[&line], take);
        assert_eq!(dub.board.cast[&who], me.id);
        assert_eq!(std::fs::read_dir(at("dub/takes")).unwrap().count(), 1);

        dub.export(&at("dub.mp4"), 0., &progress).unwrap();
        let info = media::probe(&at("dub.mp4")).unwrap();
        assert_eq!((info.video_codec.as_str(), info.audio.len()), ("h264", 1));
        assert!(
            info.duration_ms.abs_diff(4000) < 100,
            "{}",
            info.duration_ms
        );
        let heard = media::decode_speech(&at("dub.mp4"), 0, &progress).unwrap();
        let original = |from, to| amount(&heard, 300., from, to);
        let voice = |hz, from, to| amount(&heard, hz, from, to);
        assert!(voice(900., 1.1, 1.9) > 0.05);
        assert!(voice(500., 1.1, 1.9) < 0.005);
        assert!(voice(900., 0.2, 0.9) < 0.005 && voice(900., 2.1, 3.) < 0.005);
        assert!(original(1.1, 1.9) < 0.005, "the original is still there");
        assert_eq!(original(0.2, 0.9) > 0.05, sound);
        assert_eq!(original(2.2, 3.8) > 0.05, sound);
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 3, "temporary files are left: {left:?}");
    }
}
