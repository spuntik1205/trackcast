//! The `.tcast` pack: one modern video and one JSON manifest. See `docs/FORMAT.md`.

use crate::{
    Character, Clip, Progress, Project,
    i18n::{t, tf},
    legacy,
    media::{self, Quality},
    project::{MAX_CLIPS, MAX_PACK_CAPTION_CHARS, MIN_CLIP_MS, PALETTE, shorten},
    source::{Source, is_plain_name},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub const FORMAT: &str = "trackcast-pack";
pub const VERSION: u32 = 1;
const MANIFEST: &str = "manifest.json";

#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub title: String,
    pub authors: Vec<String>,
    pub duration_ms: u64,
    pub video: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    pub characters: Vec<Character>,
    pub clips: Vec<Clip>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackKind {
    #[default]
    Trackcast,
    ChoicerVoicer,
}

/// Opens either pack format, from a file or a folder, as an editable project.
/// Archives are unpacked into `dir`; folders are referenced where they are.
pub fn import(path: &Path, dir: &Path, progress: &Progress) -> Result<(Project, PackKind)> {
    let mut source = Source::open(path)?;
    let (kind, (mut project, video)) = if source.names()?.iter().any(|n| n == MANIFEST) {
        let read = read_tcast(&mut source, dir, progress)?;
        (PackKind::Trackcast, read)
    } else {
        let read = legacy::read(&mut source, dir, progress)?;
        (PackKind::ChoicerVoicer, read)
    };
    project.video = source.materialize(&video, dir, progress)?;
    project.duration_ms = media::probe_for(&project.video, progress)?.duration_ms;
    project.fit_clips();
    Ok((project, kind))
}

/// Reads a pack's details without unpacking its video. Only the cover goes to `dir`.
pub fn inspect(path: &Path, dir: &Path) -> Result<(Project, PackKind)> {
    let mut source = Source::open(path)?;
    let progress = Progress::default();
    if source.names()?.iter().any(|n| n == MANIFEST) {
        let (project, _) = read_tcast(&mut source, dir, &progress)?;
        Ok((project, PackKind::Trackcast))
    } else {
        let (project, _) = legacy::read(&mut source, dir, &progress)?;
        Ok((project, PackKind::ChoicerVoicer))
    }
}

fn read_manifest(source: &mut Source) -> Result<Manifest> {
    let manifest: Manifest = serde_json::from_str(&source.read_text(MANIFEST)?)
        .context(t("The pack's manifest could not be read"))?;
    ensure!(manifest.format == FORMAT, t("This is not a Trackcast pack"));
    ensure!(
        manifest.version <= VERSION,
        t("This pack was made with a newer version of Trackcast")
    );
    ensure!(
        is_plain_name(&manifest.video),
        t("The pack's video name is not valid")
    );
    Ok(manifest)
}

fn read_tcast(source: &mut Source, dir: &Path, progress: &Progress) -> Result<(Project, String)> {
    let mut manifest = read_manifest(source)?;
    let entries = manifest.clips.len().max(manifest.characters.len());
    ensure!(entries <= MAX_CLIPS, tf("{} is too large", &[&MANIFEST]));
    shorten(&mut manifest.title, 200);
    let mut characters = manifest.characters;
    let mut ids = HashSet::new();
    for (index, character) in characters.iter_mut().enumerate() {
        ensure!(
            ids.insert(character.id),
            t("The pack lists a character twice")
        );
        if parse_color(&character.color).is_none() {
            character.color = PALETTE[index % PALETTE.len()].into();
        }
        shorten(&mut character.name, 60);
    }
    let mut clip_ids = HashSet::new();
    for clip in &mut manifest.clips {
        let valid = clip.start_ms < clip.end_ms
            && ids.contains(&clip.character)
            && clip_ids.insert(clip.id);
        if !valid {
            bail!(tf("Line {} in the pack is not valid", &[&clip.id]));
        }
        shorten(&mut clip.text, MAX_PACK_CAPTION_CHARS);
    }

    let cover = manifest
        .cover
        .and_then(|name| source.cover(&name, dir, progress));
    let mut project = Project::new(manifest.title, Default::default(), manifest.duration_ms);
    project.authors = manifest.authors;
    project.shorten_authors();
    project.cover = cover;
    project.characters = characters;
    project.clips = manifest.clips;
    project.sort_clips();
    Ok((project, manifest.video))
}

/// Parses `#RRGGBB`.
pub fn parse_color(color: &str) -> Option<u32> {
    let digits = color.strip_prefix('#')?;
    (digits.len() == 6)
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

pub fn export(
    project: &Project,
    target: &Path,
    quality: Quality,
    progress: &Progress,
) -> Result<()> {
    export_to(target, progress, |zip, scratch| {
        let video = scratch.join("video.mp4");
        media::encode_mp4(
            &project.video,
            project.audio_track,
            &video,
            quality,
            progress,
        )?;
        let jpeg = scratch.join("cover.jpg");
        let has_cover = has_cover(project, &jpeg);
        let manifest = Manifest {
            format: FORMAT.into(),
            version: VERSION,
            title: project.title.clone(),
            authors: project.authors.clone(),
            duration_ms: project.duration_ms,
            video: "video.mp4".into(),
            cover: has_cover.then(|| "cover.jpg".into()),
            characters: project.characters.clone(),
            clips: project
                .clips
                .iter()
                .map(|clip| Clip {
                    end_ms: clip.end_ms.max(clip.start_ms + MIN_CLIP_MS),
                    ..clip.clone()
                })
                .collect(),
        };
        add_bytes(zip, MANIFEST, &serde_json::to_vec(&manifest)?)?;
        if has_cover {
            add_stored(zip, "cover.jpg", &jpeg, progress)?;
        }
        add_stored(zip, "video.mp4", &video, progress)
    })
}

/// Puts the cover at `jpeg`. A damaged one is left out instead of blocking the export.
pub(crate) fn has_cover(project: &Project, jpeg: &Path) -> bool {
    let cover = project.cover.as_ref();
    cover.is_some_and(|cover| media::to_jpeg(cover, jpeg).is_ok())
}

pub(crate) type Zip = ZipWriter<BufWriter<File>>;

/// Builds an archive beside `target` and moves it into place only when complete.
pub(crate) fn export_to(
    target: &Path,
    progress: &Progress,
    build: impl FnOnce(&mut Zip, &Path) -> Result<()>,
) -> Result<()> {
    let parent = target.parent().context(t("Choose a folder to export to"))?;
    let work = parent.join(format!(".trackcast-export-{}", crate::project::new_id()));
    fs::create_dir_all(&work).with_context(|| tf("Could not write to {}", &[&parent.display()]))?;
    let result = (|| {
        let partial = work.join("pack.part");
        let mut zip = ZipWriter::new(BufWriter::new(File::create(&partial)?));
        build(&mut zip, &work)?;
        zip.finish()?.flush()?;
        progress.check()?;
        fs::rename(&partial, target)?;
        progress.set(1.0);
        Ok(())
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

pub(crate) fn add_bytes(zip: &mut Zip, name: &str, bytes: &[u8]) -> Result<()> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file(name, options)?;
    zip.write_all(bytes)?;
    Ok(())
}

/// Media is already compressed, so it is stored. Players can then read it in place.
pub(crate) fn add_stored(
    zip: &mut Zip,
    name: &str,
    path: &Path,
    progress: &Progress,
) -> Result<()> {
    let mut file = File::open(path)?;
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(file.metadata()?.len() >= u32::MAX as u64);
    zip.start_file(name, options)?;
    let mut buffer = vec![0; 1 << 20];
    loop {
        progress.check()?;
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        zip.write_all(&buffer[..read])?;
    }
}
