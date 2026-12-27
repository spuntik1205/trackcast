//! The Choicer Voicer dub pack: `dub_video.ogv`, `_pack_info.ini`, and for every
//! line a `.txt`, a `.wav` cut from the video's audio and a `.jpg` still.

use crate::{
    Progress, Project,
    i18n::{t, tf},
    media,
    pack::{add_bytes, add_stored, export_to, has_cover},
    project::{MAX_CLIPS, MAX_PACK_CAPTION_CHARS, MIN_CLIP_MS, shorten},
    source::{Source, is_plain_name},
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::Path};

const FALLBACK_CLIP_MS: u64 = 3000;

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Text(String),
    Number(f64),
    List(Vec<Value>),
}

/// Reads everything but the video, and returns that video's name. Until the video
/// is probed, the duration is the end of the last line.
pub(crate) fn read(
    source: &mut Source,
    dir: &Path,
    progress: &Progress,
) -> Result<(Project, String)> {
    let names = source.names()?;
    let video_name = names
        .iter()
        .find(|n| n.starts_with("dub_video."))
        .context(t(
            "This pack has no dub video, so there is nothing to dub against",
        ))?
        .clone();
    let info = match source.read_text("_pack_info.ini") {
        Ok(text) => parse_config(&text),
        Err(_) => BTreeMap::new(),
    };
    let mut title = match info.get("title") {
        Some(Value::Text(title)) => title.clone(),
        _ => t("Untitled dub").into(),
    };
    shorten(&mut title, 200);
    let mut project = Project::new(title, Default::default(), 0);
    if let Some(Value::List(authors)) = info.get("authors") {
        project.authors = authors.iter().filter_map(text_of).collect();
        project.shorten_authors();
    }
    if let Some(Value::Text(icon)) = info.get("icon")
        && is_plain_name(icon)
    {
        project.cover = source.cover(icon, dir, progress);
    }

    for name in names.iter().filter(|n| n.ends_with(".txt")) {
        progress.check()?;
        let data = parse_config(&source.read_text(name)?);
        let Some(Value::List(times)) = data.get("dub_timestamps") else {
            continue;
        };
        let mut speakers: Vec<String> = match data.get("dub_characters") {
            Some(Value::List(list)) => list.iter().filter_map(text_of).collect(),
            _ => Vec::new(),
        };
        speakers.iter_mut().for_each(|name| shorten(name, 60));
        let mut caption = data.get("caption").and_then(text_of).unwrap_or_default();
        shorten(&mut caption, MAX_PACK_CAPTION_CHARS);
        // The pack stores only the start; the length is that of the recording.
        let stem = name.trim_end_matches(".txt");
        let length_ms = source
            .read_prefix(&format!("{stem}.wav"), 1 << 16)
            .ok()
            .and_then(|header| wav_duration_ms(&header))
            .unwrap_or(FALLBACK_CLIP_MS);
        for (index, time) in times.iter().enumerate() {
            progress.check()?;
            ensure!(
                project.clips.len() < MAX_CLIPS,
                tf("{} is too large", &[&name])
            );
            let Value::Number(seconds) = time else {
                continue;
            };
            let start_ms = (seconds.max(0.0) * 1000.0).round() as u64;
            let speaker = speakers
                .get(index)
                .or(speakers.last())
                .map_or(t("Unknown"), String::as_str);
            let character = project.character_named(speaker);
            let end_ms = start_ms.saturating_add(length_ms);
            project.add_clip(character, start_ms, end_ms, caption.clone());
        }
    }
    ensure!(
        !project.clips.is_empty(),
        t("This pack has no lines with dub timestamps")
    );
    project.duration_ms = project.clips.iter().map(|c| c.end_ms).max().unwrap_or(0);
    Ok((project, video_name))
}

pub fn export(project: &Project, target: &Path, progress: &Progress) -> Result<()> {
    export_to(target, progress, |zip, scratch| {
        let video = scratch.join("dub_video.ogv");
        let video_progress = |f: f64| progress.set(f * 0.85);
        media::encode_ogv(
            &project.video,
            project.audio_track,
            &video,
            progress,
            &video_progress,
        )?;

        let audio = media::decode_speech(&project.video, project.audio_track, progress)?;
        let jpeg = scratch.join("_cover.jpg");
        let has_cover = has_cover(project, &jpeg);
        if has_cover {
            add_stored(zip, "_cover.jpg", &jpeg, progress)?;
        }
        add_bytes(
            zip,
            "_pack_info.ini",
            pack_info(project, has_cover).as_bytes(),
        )?;

        let names: Vec<String> = project
            .clips
            .iter()
            .enumerate()
            .map(|(index, clip)| {
                let who = project.character(clip.character).map_or("", |c| &c.name);
                format!("{:03}_{}", index + 1, ascii_name(who))
            })
            .collect();
        // The still shows the middle of the line.
        let stills: Vec<_> = project
            .clips
            .iter()
            .zip(&names)
            .map(|(clip, name)| {
                let middle = clip.start_ms + clip.end_ms.saturating_sub(clip.start_ms) / 2;
                (middle, scratch.join(format!("{name}.jpg")))
            })
            .collect();
        media::stills(&project.video, &stills, progress, &|f| {
            progress.set(0.85 + f * 0.13)
        })?;

        for ((clip, name), (_, still)) in project.clips.iter().zip(&names).zip(&stills) {
            let who = project
                .character(clip.character)
                .map_or("Unknown", |c| &c.name);
            let text = format!(
                "[data]\n\ncaption={}\nimage={}\ndub_timestamps=[{:.3}]\ndub_characters=[{}]\n",
                quote(&clip.text),
                quote(&format!("{name}.jpg")),
                clip.start_ms as f64 / 1000.0,
                quote(who),
            );
            add_bytes(zip, &format!("{name}.txt"), text.as_bytes())?;
            let end = clip.end_ms.max(clip.start_ms + MIN_CLIP_MS);
            add_bytes(
                zip,
                &format!("{name}.wav"),
                &wav_slice(&audio, clip.start_ms, end),
            )?;
            add_stored(zip, &format!("{name}.jpg"), still, progress)?;
        }
        add_stored(zip, "dub_video.ogv", &video, progress)
    })
}

fn pack_info(project: &Project, has_cover: bool) -> String {
    let authors: Vec<String> = project.authors.iter().map(|a| quote(a)).collect();
    let icon = if has_cover {
        "icon=\"_cover.jpg\"\n"
    } else {
        ""
    };
    format!(
        "[data]\n\ntitle={}\n{icon}authors=[{}]\n",
        quote(&project.title),
        authors.join(", ")
    )
}

/// `Random muž i1` becomes `Random_mu_i1`: safe on every file system.
fn ascii_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_');
    if out.is_empty() {
        "line".into()
    } else {
        out.chars().take(40).collect()
    }
}

fn wav_slice(samples: &[i16], start_ms: u64, end_ms: u64) -> Vec<u8> {
    let rate = media::SPEECH_RATE as u64;
    let at = |ms: u64| (ms * rate / 1000) as usize;
    let mut slice = samples
        .get(at(start_ms).min(samples.len())..at(end_ms).min(samples.len()))
        .unwrap_or(&[])
        .to_vec();
    // Players derive a line's length from its WAV, so pad past the end of the video.
    slice.resize(at(end_ms) - at(start_ms), 0);
    let bytes = slice.len() as u32 * 2;
    let mut wav = Vec::with_capacity(44 + bytes as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(media::SPEECH_RATE.to_le_bytes());
    wav.extend((media::SPEECH_RATE * 2).to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    wav.extend(slice.iter().flat_map(|s| s.to_le_bytes()));
    wav
}

fn wav_duration_ms(bytes: &[u8]) -> Option<u64> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut position = 12;
    let mut byte_rate = 0;
    loop {
        let id = bytes.get(position..position + 4)?;
        let size = u32_at(position + 4)?;
        match id {
            b"fmt " => byte_rate = u32_at(position + 16)?,
            b"data" => return (size as u64 * 1000).checked_div(byte_rate as u64),
            _ => {}
        }
        position = position.checked_add(8 + size as usize + (size as usize & 1))?;
    }
}

fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::Text(text) => Some(text.clone()),
        _ => None,
    }
}

/// Reads the `key=value` lines of a Godot `ConfigFile`. Section names are ignored
/// because packs only ever use `[data]`. Values that cannot be read are skipped.
fn parse_config(text: &str) -> BTreeMap<String, Value> {
    let mut values = BTreeMap::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    while !rest.is_empty() {
        let line_end = rest.find('\n').map_or(rest.len(), |i| i + 1);
        let line = &rest[..line_end];
        let is_entry = !line.trim_start().starts_with(['[', ';', '#']);
        if let Some(equals) = line.find('=').filter(|_| is_entry) {
            // Quoted strings may span lines, so parse from here rather than per line.
            let mut parser = Parser(&rest[equals + 1..]);
            if let Some(value) = parser.value() {
                values.insert(line[..equals].trim().to_string(), value);
                rest = parser.0;
                rest = &rest[rest.find('\n').map_or(rest.len(), |i| i + 1)..];
                continue;
            }
        }
        rest = &rest[line_end..];
    }
    values
}

struct Parser<'a>(&'a str);

impl Parser<'_> {
    fn eat(&mut self, c: char) -> bool {
        self.0 = self.0.trim_start();
        match self.0.strip_prefix(c) {
            Some(rest) => {
                self.0 = rest;
                true
            }
            None => false,
        }
    }

    fn value(&mut self) -> Option<Value> {
        if self.eat('"') {
            return self.string().map(Value::Text);
        }
        if self.eat('[') {
            let mut list = Vec::new();
            while !self.eat(']') {
                if self.0.trim_start().starts_with('[') {
                    return None; // Packs have no nested lists; do not recurse on hostile input.
                }
                list.push(self.value()?);
                if !self.eat(',') && !self.0.trim_start().starts_with(']') {
                    return None;
                }
            }
            return Some(Value::List(list));
        }
        let end = self
            .0
            .find(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c)))
            .unwrap_or(self.0.len());
        let number: f64 = self.0[..end].parse().ok()?;
        self.0 = &self.0[end..];
        number.is_finite().then_some(Value::Number(number))
    }

    fn string(&mut self) -> Option<String> {
        let mut out = String::new();
        let mut chars = self.0.char_indices();
        while let Some((index, c)) = chars.next() {
            match c {
                '"' => {
                    self.0 = &self.0[index + 1..];
                    return Some(out);
                }
                '\\' => match chars.next()?.1 {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    other => out.push(other),
                },
                _ => out.push(c),
            }
        }
        None
    }
}

fn quote(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_awkward_text() {
        let caption = "Řekl: \"ne\" \\ [x]=1\ndruhý=řádek";
        let text = format!(
            "[data]\n\ncaption={}\ndub_timestamps=[12.963, 4]\ndub_characters=[{}]\n",
            quote(caption),
            quote("Pytlík, man")
        );
        let data = parse_config(&text);
        assert_eq!(data["caption"], Value::Text(caption.into()));
        assert_eq!(
            data["dub_timestamps"],
            Value::List(vec![Value::Number(12.963), Value::Number(4.0)])
        );
        assert_eq!(
            data["dub_characters"],
            Value::List(vec![Value::Text("Pytlík, man".into())])
        );
    }

    #[test]
    fn broken_config_does_not_hang_or_panic() {
        for text in [
            "a=",
            "a=[",
            "a=[1",
            "a=\"x",
            "=\n=",
            "a=[\"x\" 1]\nb=2",
            "a=[[[[",
        ] {
            parse_config(text);
        }
        assert_eq!(parse_config("a=[1 2]\nb=2")["b"], Value::Number(2.0));
    }

    #[test]
    fn wav_length_survives_and_pads() {
        let wav = wav_slice(&vec![1; 48_000], 500, 2500);
        assert_eq!(wav_duration_ms(&wav), Some(2000));
        assert_eq!(wav_duration_ms(b"RIFF"), None);
        assert_eq!(wav_duration_ms(&wav_slice(&[], 0, 100)), Some(100));
    }

    #[test]
    fn file_names_are_ascii() {
        assert_eq!(ascii_name("Random muž i1"), "Random_mu_i1");
        assert_eq!(ascii_name("老强"), "line");
    }
}
