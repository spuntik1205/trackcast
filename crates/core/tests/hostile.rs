//! Packs that are broken or made to do harm.

use serde_json::{Value, json};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};
use trackcast_core::{Progress, Project, legacy, media::Quality, pack, project::PALETTE};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

static VIDEO: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v.mp4");
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-t", "3", "-i"])
        .args(["testsrc2=s=64x36:r=25", "-c:v", "mpeg4"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(path).unwrap()
});

fn archive(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
    let path = dir.join("pack.zip");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    path
}

/// A valid manifest with some fields replaced.
fn manifest(changes: Value) -> Vec<u8> {
    let mut manifest = json!({
        "format": "trackcast-pack", "version": 1, "title": "T", "authors": ["A"],
        "duration_ms": 3000, "video": "video.mp4",
        "characters": [{ "id": 0, "name": "A", "color": "#7D9FE0" }],
        "clips": [{ "id": 0, "character": 0, "start_ms": 0, "end_ms": 1000, "text": "a" }]
    });
    for (key, value) in changes.as_object().unwrap() {
        manifest[key] = value.clone();
    }
    manifest.to_string().into_bytes()
}

fn import(dir: &Path, files: &[(&str, &[u8])]) -> anyhow::Result<Project> {
    let pack = archive(dir, files);
    let (project, _) = pack::import(&pack, &dir.join("project"), &Progress::default())?;
    Ok(project)
}

fn import_tcast(dir: &Path, changes: Value) -> anyhow::Result<Project> {
    import(
        dir,
        &[("manifest.json", &manifest(changes)), ("video.mp4", &VIDEO)],
    )
}

#[test]
fn covers_must_be_pictures() {
    let dir = tempfile::tempdir().unwrap();
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><image href="/etc/hostname"/></svg>"#;
    let jpeg = b"\xff\xd8\xff\xe0 more of a picture";
    let with = |name: &str, cover: &[u8]| {
        let manifest = manifest(json!({ "cover": name }));
        let files = [
            ("manifest.json", &*manifest),
            ("video.mp4", &VIDEO),
            (name, cover),
        ];
        import(dir.path(), &files).unwrap().cover
    };
    assert_eq!(with("cover.svg", svg), None);
    assert_eq!(with("cover.jpg", svg), None);
    assert_eq!(with("empty.jpg", b""), None);
    assert!(with("fine.jpg", jpeg).is_some());

    let info = b"[data]\nicon=\"_cover.jpg\"\n";
    let line = b"[data]\ndub_timestamps=[1]\n";
    let project = import(
        dir.path(),
        &[
            ("dub_video.mp4", &VIDEO),
            ("_pack_info.ini", info),
            ("001_A.txt", line),
            ("_cover.jpg", svg),
        ],
    );
    assert_eq!(project.unwrap().cover, None);
}

#[test]
fn damaged_cover_does_not_block_export() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = import_tcast(dir.path(), json!({})).unwrap();
    let cover = dir.path().join("cover.png");
    std::fs::write(&cover, b"\x89PNG\r\n\x1a\n and then nothing").unwrap();
    project.cover = Some(cover);
    let progress = Progress::default();
    let targets = [dir.path().join("out.tcast"), dir.path().join("out.zip")];
    pack::export(&project, &targets[0], Quality::Small, &progress).unwrap();
    legacy::export(&project, &targets[1], &progress).unwrap();
    for target in targets {
        let (back, _) = pack::import(&target, &dir.path().join("back"), &progress).unwrap();
        assert_eq!(back.cover, None);
    }
}

#[test]
fn covers_other_than_jpeg_are_converted_from_any_folder() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = import_tcast(dir.path(), json!({})).unwrap();
    let folder = dir.path().join("100%dabing");
    std::fs::create_dir(&folder).unwrap();
    let cover = folder.join("cover%d.png");
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "color=s=16x16"])
        .args(["-frames:v", "1", "-update", "1"])
        .arg(&cover)
        .status()
        .unwrap();
    assert!(status.success());
    project.cover = Some(cover);
    let target = folder.join("out.tcast");
    pack::export(&project, &target, Quality::Small, &Progress::default()).unwrap();
    let (back, _) = pack::inspect(&target, &dir.path().join("back")).unwrap();
    let bytes = std::fs::read(back.cover.unwrap()).unwrap();
    assert!(bytes.starts_with(&[0xff, 0xd8, 0xff]));
}

#[test]
fn times_are_limited_by_the_real_video() {
    let dir = tempfile::tempdir().unwrap();
    let project = import_tcast(
        dir.path(),
        json!({
            "duration_ms": u64::MAX,
            "clips": [
                { "id": 1, "character": 0, "start_ms": 0, "end_ms": 1_000_000_000_000u64, "text": "" },
                { "id": 2, "character": 0, "start_ms": u64::MAX - 1, "end_ms": u64::MAX, "text": "" },
                { "id": 3, "character": 0, "start_ms": 2000, "end_ms": 9000, "text": "" },
            ]
        }),
    )
    .unwrap();
    assert_eq!(project.duration_ms, 3000);
    let times: Vec<_> = project
        .clips
        .iter()
        .map(|c| (c.start_ms, c.end_ms))
        .collect();
    assert_eq!(times, [(0, 63_000), (2000, 9000), (62_900, 63_000)]);
    let target = dir.path().join("out.zip");
    legacy::export(&project, &target, &Progress::default()).unwrap();

    let line = b"[data]\ndub_timestamps=[1e300, 1]\n";
    let files: [(&str, &[u8]); 2] = [("dub_video.mp4", &VIDEO), ("001_A.txt", line)];
    let project = import(dir.path(), &files).unwrap();
    let times: Vec<_> = project
        .clips
        .iter()
        .map(|c| (c.start_ms, c.end_ms))
        .collect();
    assert_eq!(times, [(1000, 4000), (62_900, 63_000)]);
}

#[test]
fn too_many_lines_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let line = format!("[data]\ndub_timestamps=[{}1]\n", "1,".repeat(100_000));
    let files: [(&str, &[u8]); 2] = [("dub_video.mp4", &VIDEO), ("001_A.txt", line.as_bytes())];
    let error = import(dir.path(), &files).unwrap_err().to_string();
    assert!(error.contains("001_A.txt"), "{error}");
}

#[test]
fn long_texts_are_cut() {
    let dir = tempfile::tempdir().unwrap();
    let long = "ř".repeat(5000);
    let caption = "ř".repeat(800);
    let project = import_tcast(
        dir.path(),
        json!({
            "title": long, "authors": vec![&long; 99],
            "characters": [{ "id": 0, "name": long, "color": "" }],
            "clips": [
                { "id": 0, "character": 0, "start_ms": 0, "end_ms": 1000, "text": long },
                { "id": 1, "character": 0, "start_ms": 1, "end_ms": 1000, "text": caption },
            ]
        }),
    )
    .unwrap();
    let chars = |text: &str| text.chars().count();
    assert_eq!((chars(&project.title), project.authors.len()), (200, 50));
    assert_eq!(chars(&project.authors[0]), 200);
    assert_eq!(chars(&project.characters[0].name), 60);
    assert_eq!(chars(&project.clips[0].text), 2000);
    assert_eq!(project.clips[1].text, caption);
}

#[test]
fn zip_bombs_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let zeros = vec![0; 64 << 20];
    let files = [
        ("manifest.json", &*manifest(json!({}))),
        ("video.mp4", &zeros),
    ];
    let error = import(dir.path(), &files).unwrap_err().to_string();
    assert!(error.contains("too large"), "{error}");
    assert!(
        !dir.path()
            .join("project/pack-video.mp4")
            .metadata()
            .is_ok_and(|m| m.len() > 0)
    );
}

#[test]
fn a_false_packed_size_does_not_let_a_zip_bomb_in() {
    let dir = tempfile::tempdir().unwrap();
    let mut cover = b"\x89PNG\r\n\x1a\n".to_vec();
    cover.resize(64 << 20, 0);
    let manifest = manifest(json!({ "cover": "c.png" }));
    let files = [
        ("manifest.json", &*manifest),
        ("video.mp4", &VIDEO),
        ("c.png", &cover),
    ];
    let pack = archive(dir.path(), &files);
    let mut bytes = std::fs::read(&pack).unwrap();
    // The last entry of the archive's directory: its packed size is 20 bytes in.
    let entry = bytes.windows(4).rposition(|b| b == b"PK\x01\x02").unwrap();
    bytes[entry + 20..entry + 24].copy_from_slice(&(100u32 << 20).to_le_bytes());
    std::fs::write(&pack, bytes).unwrap();
    let target = dir.path().join("project");
    let (project, _) = pack::import(&pack, &target, &Progress::default()).unwrap();
    assert_eq!(project.cover, None);
    let (seen, _) = pack::inspect(&pack, &target).unwrap();
    assert_eq!(seen.cover, None);
    assert!(!target.join("pack-c.png").exists());
}

#[test]
fn pack_files_do_not_replace_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = manifest(json!({ "video": "project.json" }));
    let files = [("manifest.json", &*manifest), ("project.json", &VIDEO)];
    let mut project = import(dir.path(), &files).unwrap();
    project.save(&dir.path().join("project")).unwrap();
    assert!(std::fs::read(&project.video).unwrap() == *VIDEO);
}

#[test]
fn highest_ids_do_not_wrap() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = import_tcast(
        dir.path(),
        json!({
            "characters": [{ "id": u32::MAX, "name": "A", "color": PALETTE[0] }],
            "clips": [{ "id": u32::MAX, "character": u32::MAX, "start_ms": 0, "end_ms": 1000, "text": "" }]
        }),
    )
    .unwrap();
    for id in [0, 1] {
        assert_eq!(project.add_character("B"), id);
        assert_eq!(project.add_clip(0, 0, 1000, String::new()), id);
    }
}

#[test]
fn backslashes_separate_folders() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = manifest(json!({}));
    let files = [("My\\manifest.json", &*manifest), ("My\\video.mp4", &VIDEO)];
    assert_eq!(import(dir.path(), &files).unwrap().clips.len(), 1);
}

#[test]
fn hidden_files_in_a_folder_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let line = "[data]\ndub_timestamps=[1]\n";
    std::fs::write(dir.path().join("dub_video.mp4"), &*VIDEO).unwrap();
    std::fs::write(dir.path().join("001_A.txt"), line).unwrap();
    std::fs::write(dir.path().join("._001_A.txt"), line).unwrap();
    let (project, _) = pack::import(dir.path(), dir.path(), &Progress::default()).unwrap();
    assert_eq!(project.clips.len(), 1);
}
