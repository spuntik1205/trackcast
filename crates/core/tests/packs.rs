//! End-to-end pack tests on a generated clip. They need ffmpeg.

use std::{path::Path, process::Command};
use trackcast_core::{Progress, Project, legacy, media, media::Quality, pack, pack::PackKind};

fn sample(dir: &Path) -> Project {
    let video = dir.join("in: put ěš.mkv");
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=322x180:r=24:d=6",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=6"])
        .args(["-c:v", "mpeg4", "-c:a", "flac"])
        .arg(format!("file:{}", video.display()))
        .status()
        .unwrap();
    assert!(status.success());
    let info = media::probe(&video).unwrap();
    assert_eq!((info.width, info.height, info.audio.len()), (322, 180, 1));
    let mut project = Project::new("Malá \"náhoda\"".into(), video, info.duration_ms);
    project.authors = vec!["MK".into()];
    let hori = project.add_character("Kyouko Hori");
    let man = project.add_character("Pytlík man");
    project.add_clip(hori, 1000, 2500, "Ahoj".into());
    project.add_clip(man, 5000, 7000, "Přesahuje konec".into());
    let cover = dir.join("cover.jpg");
    media::thumbnail(&project.video, 1000, &cover, &Progress::default()).unwrap();
    project.cover = Some(cover);
    project
}

fn assert_same_content(a: &Project, b: &Project) {
    assert_eq!(a.title, b.title);
    assert_eq!(a.authors, b.authors);
    assert_eq!(a.clips, b.clips);
    let names = |p: &Project| {
        p.characters
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(a), names(b));
    assert!(b.cover.as_ref().unwrap().is_file());
}

fn no_leftovers(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(!name.starts_with(".trackcast"), "{name}");
    }
}

#[test]
fn both_formats_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let project = sample(dir.path());

    let tcast = dir.path().join("out.tcast");
    pack::export(&project, &tcast, Quality::High, &Progress::default()).unwrap();
    let (back, kind) = pack::import(&tcast, &dir.path().join("a"), &Progress::default()).unwrap();
    assert_eq!(kind, PackKind::Trackcast);
    assert_same_content(&project, &back);
    assert_eq!(media::probe(&back.video).unwrap().video_codec, "h264");

    let zip = dir.path().join("out.zip");
    legacy::export(&project, &zip, &Progress::default()).unwrap();
    let (back, kind) = pack::import(&zip, &dir.path().join("b"), &Progress::default()).unwrap();
    assert_eq!(kind, PackKind::ChoicerVoicer);
    assert_same_content(&project, &back);
    assert_eq!(media::probe(&back.video).unwrap().video_codec, "theora");
    no_leftovers(dir.path());
}

#[test]
fn cancelling_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let project = sample(dir.path());
    let progress = Progress::default();
    progress.cancel();
    let target = dir.path().join("out.tcast");
    assert!(pack::export(&project, &target, Quality::Balanced, &progress).is_err());
    assert!(!target.exists());
    no_leftovers(dir.path());
}

/// Reads a real pack of either kind: `TRACKCAST_SAMPLE=/path/to/pack cargo test -p trackcast-core -- --ignored`
#[test]
#[ignore = "needs a pack in TRACKCAST_SAMPLE"]
fn reads_real_pack() {
    let path = std::env::var("TRACKCAST_SAMPLE").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (project, _) = pack::import(Path::new(&path), dir.path(), &Progress::default()).unwrap();
    println!(
        "{} lines, {} characters",
        project.clips.len(),
        project.characters.len()
    );
    for clip in project.clips.iter().take(3) {
        println!("{clip:?}");
    }
}
