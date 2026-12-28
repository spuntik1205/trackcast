//! The editable document behind the editor.

use crate::i18n::tf;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// More lines than any real dub. Packs beyond it are refused.
pub(crate) const MAX_CLIPS: usize = 20_000;
/// Longest line text taken from a pack. Longer than the editor allows, so that
/// text from other tools is kept.
pub(crate) const MAX_PACK_CAPTION_CHARS: usize = 2000;

/// Track colours handed out to new characters, in order.
pub const PALETTE: [&str; 10] = [
    "#7D9FE0", "#A987DD", "#E08BAA", "#DDB45C", "#82C785", "#6FC3BB", "#E59A6F", "#74B9E3",
    "#B7B25E", "#C48BC8",
];

pub const MAX_CAPTION_CHARS: usize = 500;
pub const MIN_CLIP_MS: u64 = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Character {
    pub id: u32,
    pub name: String,
    /// `#RRGGBB`
    pub color: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u32,
    pub character: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub video: PathBuf,
    /// Which of the video's audio tracks to use, counted from 0.
    #[serde(default)]
    pub audio_track: usize,
    pub cover: Option<PathBuf>,
    pub duration_ms: u64,
    pub characters: Vec<Character>,
    /// Sorted by start time.
    pub clips: Vec<Clip>,
    /// Unix seconds.
    #[serde(default)]
    pub modified: u64,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A short unique name for a directory or record. Not a secret.
pub fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let digest = Sha256::digest(format!("{nanos}-{}-{count}", std::process::id()));
    crate::hash::hex(&digest[..8])
}

impl Project {
    pub fn new(title: String, video: PathBuf, duration_ms: u64) -> Self {
        Self {
            id: new_id(),
            title,
            authors: Vec::new(),
            video,
            audio_track: 0,
            cover: None,
            duration_ms,
            characters: Vec::new(),
            clips: Vec::new(),
            modified: now(),
        }
    }

    pub fn character(&self, id: u32) -> Option<&Character> {
        self.characters.iter().find(|c| c.id == id)
    }

    pub fn clip(&self, id: u32) -> Option<&Clip> {
        self.clips.iter().find(|c| c.id == id)
    }

    pub fn clip_mut(&mut self, id: u32) -> Option<&mut Clip> {
        self.clips.iter_mut().find(|c| c.id == id)
    }

    /// The clip being spoken at `ms`; the latest one wins when several overlap.
    pub fn clip_at(&self, ms: u64) -> Option<&Clip> {
        self.clips
            .iter()
            .rev()
            .find(|c| c.start_ms <= ms && ms < c.end_ms)
    }

    /// The first colour nobody has. Once all are taken, they repeat.
    pub fn next_color(&self) -> &'static str {
        let taken = |color: &str| {
            let mut characters = self.characters.iter();
            characters.any(|c| c.color.eq_ignore_ascii_case(color))
        };
        PALETTE
            .into_iter()
            .find(|color| !taken(color))
            .unwrap_or(PALETTE[self.characters.len() % PALETTE.len()])
    }

    pub fn add_character(&mut self, name: &str) -> u32 {
        let id = free_id(self.characters.iter().map(|c| c.id));
        let color = self.next_color().to_string();
        self.characters.push(Character {
            id,
            name: name.to_string(),
            color,
        });
        id
    }

    pub fn character_named(&mut self, name: &str) -> u32 {
        match self.characters.iter().find(|c| c.name == name) {
            Some(character) => character.id,
            None => self.add_character(name),
        }
    }

    /// Removes a character together with its clips.
    pub fn remove_character(&mut self, id: u32) {
        self.characters.retain(|c| c.id != id);
        self.clips.retain(|c| c.character != id);
    }

    pub fn add_clip(&mut self, character: u32, start_ms: u64, end_ms: u64, text: String) -> u32 {
        let id = free_id(self.clips.iter().map(|c| c.id));
        self.clips.push(Clip {
            id,
            character,
            start_ms,
            end_ms: end_ms.max(start_ms.saturating_add(MIN_CLIP_MS)),
            text,
        });
        self.sort_clips();
        id
    }

    /// Limits what a pack may claim, because players and exports make room for it.
    /// Lines may end up to a minute after the video and last up to an hour.
    pub(crate) fn fit_clips(&mut self) {
        let end = self.duration_ms.saturating_add(60_000);
        for clip in &mut self.clips {
            clip.start_ms = clip.start_ms.min(end - MIN_CLIP_MS);
            let longest = end.min(clip.start_ms.saturating_add(3_600_000));
            clip.end_ms = clip.end_ms.clamp(clip.start_ms + MIN_CLIP_MS, longest);
        }
        self.sort_clips();
    }

    pub(crate) fn shorten_authors(&mut self) {
        self.authors.truncate(50);
        self.authors.iter_mut().for_each(|a| shorten(a, 200));
    }

    pub fn sort_clips(&mut self) {
        self.clips.sort_by_key(|c| (c.start_ms, c.id));
    }

    pub fn save(&mut self, dir: &Path) -> Result<()> {
        self.modified = now();
        fs::create_dir_all(dir)?;
        write_atomic(&dir.join("project.json"), &serde_json::to_vec_pretty(self)?)
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("project.json");
        let bytes = fs::read(&path).with_context(|| tf("Could not read {}", &[&path.display()]))?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

/// One above the highest, so ids of deleted entries do not come back.
fn free_id(ids: impl Iterator<Item = u32> + Clone) -> u32 {
    match ids.clone().max() {
        None => 0,
        Some(max) => max.checked_add(1).unwrap_or_else(|| {
            let free = |id: &u32| ids.clone().all(|taken| taken != *id);
            (0..max).find(free).unwrap_or(max)
        }),
    }
}

pub(crate) fn shorten(text: &mut String, max_chars: usize) {
    if let Some((end, _)) = text.char_indices().nth(max_chars) {
        text.truncate(end);
    }
}

/// Windows refuses this for a moment while a virus scanner looks at one of the files.
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(_) if cfg!(windows) && tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

/// Writes next to the target and renames, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    // A name of its own, because two threads may be writing the same file.
    let temporary = path.with_extension(format!("{}.tmp", new_id()));
    let written = fs::write(&temporary, bytes).and_then(|()| replace(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    Ok(written?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_stay_sorted_and_ids_unique() {
        let mut project = Project::new("t".into(), "v.mp4".into(), 10_000);
        let who = project.character_named("A");
        assert_eq!(who, project.character_named("A"));
        let late = project.add_clip(who, 5000, 6000, "late".into());
        let early = project.add_clip(who, 1000, 1000, "early".into());
        assert_ne!(late, early);
        assert_eq!(project.clips[0].id, early);
        assert_eq!(project.clips[0].end_ms, 1000 + MIN_CLIP_MS);
        assert_eq!(project.clip_at(5500).unwrap().id, late);
        assert!(project.clip_at(6000).is_none());
        project.remove_character(who);
        assert!(project.clips.is_empty());
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut project = Project::new("Malá náhoda".into(), "v.mp4".into(), 1);
        project.save(dir.path()).unwrap();
        assert_eq!(Project::load(dir.path()).unwrap(), project);
    }

    #[test]
    fn new_characters_take_a_free_colour() {
        let mut project = Project::new("t".into(), "v.mp4".into(), 1);
        let first = project.add_character("A");
        project.add_character("B");
        project.add_character("C");
        project.remove_character(first);
        project.add_character("D");
        let colors: Vec<_> = project.characters.iter().map(|c| &c.color).collect();
        assert_eq!(colors, [PALETTE[1], PALETTE[2], PALETTE[0]]);
        for _ in 0..PALETTE.len() {
            project.add_character("more");
        }
    }
}
