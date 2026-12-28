//! From a pack and a voice to a finished video.

use std::{path::Path, process::Command};
use trackcast_core::{
    Progress, Project,
    dub::{Dub, Lock, Output, Person, put_aside, read_aside, read_take, take_path},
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

fn decode(sound: &Path) -> Vec<i16> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(sound)
        .args(["-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"])
        .output()
        .unwrap();
    let bytes = output.stdout.as_chunks::<2>().0.iter();
    bytes.map(|bytes| i16::from_le_bytes(*bytes)).collect()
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
            dub.export(Output::Video, &at("x.mp4"), 0., &progress)
                .is_err(),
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

        dub.export(Output::Video, &at("dub.mp4"), 0., &progress)
            .unwrap();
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
        // Only the sound is the same without the picture.
        dub.export(Output::Sound, &at("dub.m4a"), 0., &progress)
            .unwrap();
        assert!(media::probe(&at("dub.m4a")).is_err(), "there is a picture");
        let alone = decode(&at("dub.m4a"));
        assert!(alone.len().abs_diff(4 * RATE as usize) < RATE as usize / 5);
        assert!(amount(&alone, 900., 1.1, 1.9) > 0.05);
        assert_eq!(amount(&alone, 300., 2.2, 3.8) > 0.05, sound);
        // A line whose sound is missing is not passed over in silence.
        let mut dub = dub;
        std::fs::remove_file(take_path(&dub.dir, &take.id)).unwrap();
        assert!(
            dub.export(Output::Video, &at("x.mp4"), 0., &progress)
                .is_err()
        );
        dub.drop_missing().unwrap();
        assert!(dub.board.takes.is_empty());
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 4, "temporary files are left: {left:?}");
    }
}

/// A pack with a line for each of these times and characters, next to the ids of the lines.
fn pack_of(path: &Path, film: &Path, lines: &[(&str, u64)]) -> Vec<u32> {
    let mut project = Project::new("Film".into(), film.into(), 4000);
    let mut ids = Vec::new();
    for (name, start) in lines {
        let who = project.character_named(name);
        ids.push(project.add_clip(who, *start, start + 500, format!("{name} {start}")));
    }
    pack::export(&project, path, Quality::High, &Progress::default()).unwrap();
    ids
}

#[test]
fn recordings_are_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let progress = Progress::default();
    film(&at("film.mkv"), false);
    let lines = pack_of(
        &at("old.tcast"),
        &at("film.mkv"),
        &[("A", 0), ("B", 1000), ("A", 2000)],
    );
    let open = |pack: &str, to: &str| Dub::open(&at(pack), to, &at(to), &progress).unwrap();
    let mut dub = open("old.tcast", "old");
    let me = Person {
        id: "12".repeat(16),
        name: "Ann".into(),
        picture: None,
    };
    dub.board.meet(me.clone());
    for (index, line) in lines.iter().enumerate() {
        let voice = tone(300. + index as f32 * 100., 0.5);
        dub.record(*line, index as u64 * 1000, &voice, &me.id)
            .unwrap();
    }

    // Only one running copy may have it open.
    let lock = Lock::new(&at("old")).unwrap();
    assert!(Lock::new(&at("old")).is_err());
    drop(lock);
    Lock::new(&at("old")).unwrap();

    // The pack was changed: one line moved, and the others stayed.
    pack_of(
        &at("new.tcast"),
        &at("film.mkv"),
        &[("A", 0), ("B", 1100), ("A", 2000)],
    );
    let mut newer = open("new.tcast", "new");
    assert_eq!(newer.carry_over(&at("old")).unwrap(), (2, 1));
    let newer = open("new.tcast", "new");
    assert_eq!(newer.board.takes.len(), 2);
    for take in newer.board.takes.values() {
        read_take(&newer.dir, &take.id).unwrap();
    }

    // What was put aside survives, and can take turns with the present one.
    let first = dub.board.takes[&lines[0]].clone();
    put_aside(&dub.dir, vec![first.clone()]).unwrap();
    let second = dub.record(lines[0], 0, &tone(900., 0.5), &me.id).unwrap();
    let mut dub = open("old.tcast", "old");
    assert_eq!(dub.board.takes[&lines[0]], second);
    assert_eq!(dub.bring_back(lines[0], false).unwrap().id, first.id);
    assert_eq!(read_aside(&dub.dir), std::slice::from_ref(&second));
    assert_eq!(dub.bring_back(lines[0], false).unwrap().id, second.id);

    // Neither is one by somebody else, for whoever has the only copy.
    let theirs = dub.record(lines[0], 0, &tone(700., 0.5), "ab").unwrap();
    assert_eq!(dub.bring_back(lines[0], true).unwrap().id, first.id);
    assert_eq!(read_aside(&dub.dir), [theirs]);
    let count = || std::fs::read_dir(at("old/takes")).unwrap().count();
    std::fs::write(at("old/aside.json"), "[").unwrap();
    let before = count();
    open("old.tcast", "old");
    assert_eq!(count(), before);
    // A list that is a folder cannot be read, whoever runs this.
    std::fs::rename(at("old/board.json"), at("kept.json")).unwrap();
    std::fs::create_dir(at("old/board.json")).unwrap();
    assert!(Dub::open(&at("old.tcast"), "old", &at("old"), &progress).is_err());
    assert_eq!(count(), before);
    std::fs::remove_dir(at("old/board.json")).unwrap();

    // A list that cannot be read does not cost the recordings.
    std::fs::write(at("old/board.json"), "{").unwrap();
    for _ in 0..2 {
        assert!(open("old.tcast", "old").board.takes.is_empty());
    }
    assert_eq!(count(), before);
}
