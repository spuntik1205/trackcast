//! A pack while it is being dubbed: who speaks for whom, and what is recorded.

use crate::{
    Progress, Project,
    hash::hex,
    i18n::t,
    media, pack,
    project::{now, write_atomic},
    sound::{Mix, Voice},
};
use anyhow::{Context as _, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_PEOPLE: usize = 200;
/// Of a picture, in the letters of base64.
const MAX_PICTURE: usize = 120_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    /// A small PNG in base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

impl Person {
    pub fn set_picture(&mut self, png: &[u8]) {
        let text = STANDARD.encode(png);
        self.picture = Some(text).filter(|p| p.len() <= MAX_PICTURE);
    }

    /// The bytes of the PNG, which may be anything if it is from somebody else.
    pub fn picture_bytes(&self) -> Option<Vec<u8>> {
        STANDARD.decode(self.picture.as_ref()?).ok()
    }

    /// Whatever comes from others has to be of a sensible size.
    pub fn cleaned(mut self) -> Option<Self> {
        let is_id =
            (8..=64).contains(&self.id.len()) && self.id.bytes().all(|b| b.is_ascii_hexdigit());
        let name = self.name.trim().chars().filter(|c| !c.is_control());
        self.name = name.take(32).collect();
        self.picture = self.picture.filter(|p| p.len() <= MAX_PICTURE);
        (is_id && !self.name.is_empty()).then_some(self)
    }
}

/// One recording of one line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Take {
    /// The SHA-256 of its WAV file.
    pub id: String,
    pub clip: u32,
    /// Where the recording begins in the film. A little before the line.
    pub start_ms: u64,
    pub gain: f32,
    /// The person who speaks.
    pub by: String,
    /// Unix seconds.
    pub at: u64,
}

impl Take {
    pub fn is_sensible(&self, project: &Project) -> bool {
        let has_id = self.id.len() == 64 && self.id.bytes().all(|b| b.is_ascii_hexdigit());
        let near = |clip: &crate::Clip| {
            self.start_ms <= clip.end_ms && self.start_ms + 60_000 >= clip.start_ms
        };
        has_id
            && self.gain.is_finite()
            && (0. ..=20.).contains(&self.gain)
            && project.clip(self.clip).is_some_and(near)
    }
}

/// Everything about a dub apart from the sounds. All in a session have the same.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Board {
    /// Everyone who has taken part so far.
    pub people: Vec<Person>,
    /// Who speaks for each character.
    #[serde(deserialize_with = "by_number")]
    pub cast: BTreeMap<u32, String>,
    /// The chosen recording of each line.
    #[serde(deserialize_with = "by_number")]
    pub takes: BTreeMap<u32, Take>,
}

/// JSON has only texts as keys, and inside of a message serde does not turn them back.
fn by_number<'de, D, T>(from: D) -> Result<BTreeMap<u32, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    let texts = BTreeMap::<String, T>::deserialize(from)?.into_iter();
    texts
        .map(|(key, value)| Ok((key.parse().map_err(serde::de::Error::custom)?, value)))
        .collect()
}

impl Board {
    pub fn person(&self, id: &str) -> Option<&Person> {
        self.people.iter().find(|person| person.id == id)
    }

    /// Adds somebody, or takes over their new name and picture.
    pub fn meet(&mut self, person: Person) {
        if let Some(known) = self.people.iter_mut().find(|known| known.id == person.id) {
            *known = person;
        } else if self.people.len() < MAX_PEOPLE {
            self.people.push(person);
        }
    }

    pub fn claim(&mut self, project: &Project, character: u32, person: &str) -> bool {
        let is_free = !self.cast.contains_key(&character);
        if is_free && project.character(character).is_some() {
            self.cast.insert(character, person.to_string());
            return true;
        }
        false
    }

    /// Lines of characters that nobody has taken are for everyone.
    pub fn may_record(&self, project: &Project, clip: u32, person: &str) -> bool {
        let Some(clip) = project.clip(clip) else {
            return false;
        };
        let speaker = self.cast.get(&clip.character);
        speaker.is_none_or(|speaker| speaker == person)
    }

    /// Whether this recording should replace the one there is, if any.
    pub fn wants(&self, take: &Take) -> bool {
        let there = self.takes.get(&take.clip);
        there.is_none_or(|there| there.at < take.at)
    }

    /// Drops what does not belong to this project.
    pub fn fit(&mut self, project: &Project) {
        self.cast.retain(|id, _| project.character(*id).is_some());
        self.takes
            .retain(|clip, take| *clip == take.clip && take.is_sensible(project));
        self.people.truncate(MAX_PEOPLE);
        let people = std::mem::take(&mut self.people);
        self.people = people.into_iter().filter_map(Person::cleaned).collect();
    }
}

/// Recordings that were read already, so that playing starts at once.
#[derive(Default)]
pub struct Sounds(Mutex<HashMap<(String, u32), Samples>>);

type Samples = Arc<Vec<f32>>;

impl Sounds {
    fn get(&self, dir: &Path, id: &str, rate: u32) -> Result<Samples> {
        let key = (id.to_string(), rate);
        if let Some(known) = self.0.lock().unwrap().get(&key) {
            return Ok(known.clone());
        }
        let samples = Arc::new(read_take(dir, id)?.resampled(rate));
        self.0.lock().unwrap().insert(key, samples.clone());
        Ok(samples)
    }
}

#[derive(Clone)]
pub struct Dub {
    pub dir: PathBuf,
    pub sha256: String,
    pub project: Project,
    pub board: Board,
}

impl Dub {
    /// Unpacks the pack into `dir` the first time, and goes on from there later.
    pub fn open(pack: &Path, sha256: &str, dir: &Path, progress: &Progress) -> Result<Self> {
        let project = match Project::load(dir) {
            Ok(project) if project.video.is_file() => project,
            _ => {
                fs::create_dir_all(dir)?;
                let (mut project, _) = pack::import(pack, dir, progress)?;
                progress.check()?;
                project.save(dir)?;
                project
            }
        };
        fs::create_dir_all(dir.join("takes"))?;
        let board = fs::read(dir.join("board.json")).ok();
        let mut board: Board = board
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        board.fit(&project);
        board
            .takes
            .retain(|_, take| take_path(dir, &take.id).is_file());
        let dub = Self {
            dir: dir.to_path_buf(),
            sha256: sha256.to_string(),
            project,
            board,
        };
        dub.tidy();
        Ok(dub)
    }

    /// Deletes recordings that were replaced.
    fn tidy(&self) {
        let used = |name: &str| {
            self.board
                .takes
                .values()
                .any(|take| name == format!("{}.wav", take.id))
        };
        for file in fs::read_dir(self.dir.join("takes"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if !file.file_name().to_str().is_some_and(used) {
                let _ = fs::remove_file(file.path());
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        save_board(&self.dir, &self.board)
    }

    /// Stores a recording of a line and makes it the chosen one.
    pub fn record(&mut self, clip: u32, start_ms: u64, voice: &Voice, by: &str) -> Result<Take> {
        let wav = voice.to_wav();
        let before = self.board.takes.get(&clip).map_or(0, |take| take.at);
        let take = Take {
            id: hex(&Sha256::digest(&wav)),
            clip,
            start_ms,
            gain: voice.leveling_gain(),
            by: by.to_string(),
            // A second try within the same second is still the newer one.
            at: now().max(before + 1),
        };
        write_atomic(&take_path(&self.dir, &take.id), &wav)?;
        self.board.takes.insert(clip, take.clone());
        self.save()?;
        Ok(take)
    }

    /// The film with the voices, at a sample rate. The original goes down to `rest` under
    /// recorded lines. `without` is a line that is about to be recorded again.
    pub fn mix(&self, sounds: &Sounds, rate: u32, rest: f32, without: Option<u32>) -> Mix {
        let mut mix = Mix::new(rate);
        let chosen = self.board.takes.iter();
        for (clip, take) in chosen.filter(|(clip, _)| without != Some(**clip)) {
            // One that has not arrived yet is heard in the original.
            let samples = sounds.get(&self.dir, &take.id, rate);
            if let (Ok(samples), Some(clip)) = (samples, self.project.clip(*clip)) {
                mix.add_voice(take.start_ms, samples, take.gain);
                mix.quieten(clip.start_ms, clip.end_ms, rest);
            }
        }
        if let Some(clip) = without.and_then(|clip| self.project.clip(clip)) {
            mix.quieten(clip.start_ms, clip.end_ms, 0.);
        }
        mix
    }

    /// Makes a video with the voices in it.
    pub fn export(&self, target: &Path, rest: f32, progress: &Progress) -> Result<()> {
        const RATE: u32 = 48_000;
        ensure!(
            !self.board.takes.is_empty(),
            t("Record at least one line first.")
        );
        let mix = self.mix(&Sounds::default(), RATE, rest, None);
        let folder = target.parent().context(t("The folder does not exist"))?;
        let sound = folder.join(format!(".trackcast-{}.f32", crate::project::new_id()));
        let result = media::mix_sound(
            &self.project.video,
            self.project.audio_track,
            self.project.duration_ms,
            &mix,
            &sound,
            progress,
        )
        .and_then(|()| media::encode_dub(&self.project.video, &sound, RATE, target, progress));
        let _ = fs::remove_file(&sound);
        if result.is_err() {
            let _ = fs::remove_file(target);
        }
        result
    }
}

pub fn save_board(dir: &Path, board: &Board) -> Result<()> {
    write_atomic(&dir.join("board.json"), &serde_json::to_vec_pretty(board)?)
}

/// `id` has to be one of a sensible take.
pub fn take_path(dir: &Path, id: &str) -> PathBuf {
    dir.join("takes").join(format!("{id}.wav"))
}

pub fn read_take(dir: &Path, id: &str) -> Result<Voice> {
    Voice::from_wav(&fs::read(take_path(dir, id))?)
}

/// Stores a recording that came from somebody else, if it is what it claims to be.
pub fn receive_take(dir: &Path, id: &str, wav: &[u8]) -> Result<()> {
    ensure!(
        hex(&Sha256::digest(wav)) == id,
        t("The recording could not be read")
    );
    Voice::from_wav(wav)?;
    write_atomic(&take_path(dir, id), wav)
}
