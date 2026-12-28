//! What Trackcast keeps on this computer: the profile, projects and dubbings.

use crate::{
    colors::typed_color,
    shell::{Page, notify},
    shortcuts::Chosen,
    theme,
};
use anyhow::{Context as _, Result};
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    path::{Path, PathBuf},
};
use trackcast_core::{
    Project,
    dub::Person,
    i18n::{self, Language, describe, t, tf},
    media::Quality,
    pack::PackKind,
    project::{new_id, write_atomic},
    session,
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub picture: Option<PathBuf>,
    pub onboarded: bool,
    /// Shows friends in a session that it is the same person again.
    pub key: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum LanguageChoice {
    #[default]
    System,
    English,
    Czech,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ThemeChoice {
    #[default]
    Black,
    White,
    System,
    Custom,
}

/// The user's own colours, as `#RRGGBB`. All others are made from these.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeColors {
    pub background: String,
    pub accent: String,
    pub text: String,
}

impl Default for ThemeColors {
    fn default() -> Self {
        Self {
            background: "#10151F".into(),
            accent: "#7FB4FF".into(),
            text: "#FFFFFF".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: LanguageChoice,
    pub start_page: Page,
    pub theme: ThemeChoice,
    /// Used by `ThemeChoice::Custom`, and kept while another theme is chosen.
    pub theme_colors: ThemeColors,
    pub animations: bool,
    pub colored_characters: bool,
    pub sidebar_collapsed: bool,
    /// `None` is the system's default device.
    pub output_device: Option<String>,
    pub input_device: Option<String>,
    /// How much later than wanted the sound is heard, such as with wireless headphones.
    pub recording_delay_ms: u32,
    /// How much of the original is left under recorded lines.
    pub original_percent: u32,
    /// From 0 to 1.
    pub volume: f32,
    /// Lines of the video preview, at most.
    pub preview_height: u32,
    pub subtitles: bool,
    pub follow_playback: bool,
    pub play_on_select: bool,
    pub new_line_seconds: u32,
    pub shortcuts: Chosen,
    pub export_format: PackKind,
    pub export_quality: Quality,
    pub export_folder: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Default::default(),
            start_page: Page::Home,
            theme: Default::default(),
            theme_colors: Default::default(),
            animations: true,
            colored_characters: true,
            sidebar_collapsed: false,
            output_device: None,
            input_device: None,
            recording_delay_ms: 0,
            original_percent: 10,
            volume: 1.,
            preview_height: 720,
            subtitles: true,
            follow_playback: true,
            play_on_select: false,
            new_line_seconds: 3,
            shortcuts: Default::default(),
            export_format: Default::default(),
            export_quality: Default::default(),
            export_folder: None,
        }
    }
}

impl Settings {
    /// Applies the language to every text from now on.
    pub fn apply_language(&self) {
        i18n::set_language(match self.language {
            LanguageChoice::English => Language::English,
            LanguageChoice::Czech => Language::Czech,
            LanguageChoice::System => {
                i18n::from_locale(&sys_locale::get_locale().unwrap_or_default())
            }
        });
    }
}

/// A pack that was brought into the studio to be dubbed.
#[derive(Clone, Serialize, Deserialize)]
pub struct Dubbing {
    pub path: PathBuf,
    /// Identifies the pack. Everyone in a session must have the same file.
    pub sha256: String,
    pub title: String,
    pub authors: Vec<String>,
    pub cover: Option<PathBuf>,
    pub lines: usize,
    pub characters: Vec<String>,
    pub modified: u64,
}

pub struct Store {
    root: PathBuf,
    pub profile: Profile,
    pub settings: Settings,
    /// Off while the file is older than what is used here.
    settings_saved: bool,
    pub dubbings: Vec<Dubbing>,
}

impl Global for Store {}

impl Store {
    pub fn open() -> Result<Self> {
        let root = match std::env::var_os("TRACKCAST_DATA") {
            Some(dir) => dir.into(),
            None => dirs::data_dir()
                .context("This system has no folder for app data")?
                .join("trackcast"),
        };
        Self::at(root)
    }

    pub fn at(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(root.join("projects"))
            .with_context(|| format!("Could not create {}", root.display()))?;
        Ok(Self {
            profile: read_fields(&root.join("profile.json")).unwrap_or_default(),
            settings: read_settings(&root).unwrap_or_default(),
            settings_saved: true,
            dubbings: read_dubbings(&root).unwrap_or_default(),
            root,
        })
    }

    pub fn save_profile(&self) -> Result<()> {
        write(&self.root.join("profile.json"), &self.profile)
    }

    /// The user as friends see them, and the key that proves it.
    pub fn me(&mut self) -> Result<(Person, String)> {
        if self.profile.key.is_empty() {
            self.profile.key = session::new_key()?;
            self.save_profile()?;
        }
        let key = self.profile.key.clone();
        let mut me = Person {
            id: session::id_for(&key),
            name: self.profile.name.clone(),
            picture: None,
        };
        let picture = self.profile.picture.as_deref();
        if let Some(picture) = picture.and_then(|path| read_picture(path).ok()) {
            let mut png = std::io::Cursor::new(Vec::new());
            let small = picture.thumbnail_exact(96, 96).to_rgb8();
            small.write_to(&mut png, image::ImageFormat::Png)?;
            me.set_picture(png.get_ref());
        }
        Ok((me, key))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Stores a small square copy, so the original may be moved or deleted.
    pub fn import_picture(&self, source: &Path) -> Result<PathBuf> {
        let picture = read_picture(source).context(t(
            "This picture could not be read. Use a JPEG, PNG or WebP file.",
        ))?;
        let square = picture.resize_to_fill(256, 256, image::imageops::FilterType::Lanczos3);
        // A new name each time, because images are cached by path.
        let target = self.root.join(format!("picture-{}.png", new_id()));
        square.to_rgba8().save(&target)?;
        Ok(target)
    }

    pub fn set_picture(&mut self, picture: Option<PathBuf>) {
        if let Some(old) = std::mem::replace(&mut self.profile.picture, picture) {
            let _ = fs::remove_file(old);
        }
    }

    pub fn project_dir(&self, id: &str) -> PathBuf {
        self.root.join("projects").join(id)
    }

    /// Most recently edited first. Folders that cannot be read are skipped.
    pub fn projects(&self) -> Vec<Project> {
        let mut projects: Vec<Project> = fs::read_dir(self.root.join("projects"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Project::load(&entry.path()).ok())
            .collect();
        projects.sort_by_key(|p| std::cmp::Reverse(p.modified));
        projects
    }

    pub fn delete_project(&self, id: &str) -> Result<()> {
        Ok(fs::remove_dir_all(self.project_dir(id))?)
    }

    /// Where exports are offered to go.
    pub fn export_folder(&self) -> PathBuf {
        let chosen = self.settings.export_folder.clone();
        chosen
            .filter(|folder| folder.is_dir())
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_default()
    }

    pub fn cover_dir(&self, sha256: &str) -> PathBuf {
        self.root.join("covers").join(sha256)
    }

    /// Holds the unpacked pack and everything recorded for it.
    pub fn dub_dir(&self, sha256: &str) -> PathBuf {
        self.root.join("dubs").join(sha256)
    }

    /// Another running copy of the app may have changed the list since.
    fn reload_dubbings(&mut self) {
        if let Some(dubbings) = read_dubbings(&self.root) {
            self.dubbings = dubbings;
        }
    }

    pub fn put_dubbing(&mut self, dubbing: Dubbing) -> Result<()> {
        self.reload_dubbings();
        // A changed file at the same place replaces what was there.
        self.dubbings
            .retain(|d| d.sha256 != dubbing.sha256 && d.path != dubbing.path);
        self.dubbings.insert(0, dubbing);
        write(&self.root.join("dubbings.json"), &self.dubbings)
    }

    /// Deletes a dubbing with its recordings. The pack file itself is left alone.
    pub fn remove_dubbing(&mut self, sha256: &str) -> Result<()> {
        self.reload_dubbings();
        self.dubbings.retain(|d| d.sha256 != sha256);
        let _ = fs::remove_dir_all(self.cover_dir(sha256));
        let _ = fs::remove_dir_all(self.dub_dir(sha256));
        write(&self.root.join("dubbings.json"), &self.dubbings)
    }
}

/// A name that every system accepts for a file.
pub fn file_name(title: &str, extension: &str) -> String {
    let safe = title.chars().map(|c| {
        if "/\\:*?\"<>|".contains(c) || c.is_control() {
            '_'
        } else {
            c
        }
    });
    let safe: String = safe.take(80).collect();
    format!("{}.{extension}", safe.trim_matches(['.', ' ']))
}

pub fn store(cx: &App) -> &Store {
    cx.global::<Store>()
}

/// Changes the settings, saves them and redraws.
pub fn change_settings(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let store = cx.global_mut::<Store>();
    let look = |settings: &Settings| (settings.theme, settings.theme_colors.clone());
    let before = look(&store.settings);
    // Keeps what another running copy of the app has changed.
    if store.settings_saved
        && let Some(settings) = read_settings(&store.root)
    {
        store.settings = settings;
    }
    change(&mut store.settings);
    let saved = write(&store.root.join("settings.json"), &store.settings);
    store.settings_saved = saved.is_ok();
    let theme_changed = look(&store.settings) != before;
    store.settings.apply_language();
    if let Err(error) = saved {
        notify(
            tf("Could not save the settings: {}", &[&describe(&error)]),
            cx,
        );
    }
    if theme_changed {
        theme::apply(cx.window_appearance(), cx);
    }
    cx.refresh_windows();
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Takes every field that makes sense, and the default for the others.
fn read_fields<T: DeserializeOwned + Serialize + Default>(path: &Path) -> Option<T> {
    let fields: serde_json::Map<String, serde_json::Value> = read(path)?;
    let mut good = serde_json::to_value(T::default()).ok()?;
    for (key, value) in fields {
        let mut attempt = good.clone();
        attempt[&key] = value.clone();
        if T::deserialize(&attempt).is_ok() {
            good = attempt;
        } else if let (Some(parts), true) = (value.as_object(), good[&key].is_object()) {
            for (part, value) in parts {
                let mut attempt = good.clone();
                attempt[&key][part] = value.clone();
                if T::deserialize(&attempt).is_ok() {
                    good = attempt;
                }
            }
        }
    }
    serde_json::from_value(good).ok()
}

fn read_settings(root: &Path) -> Option<Settings> {
    let mut settings: Settings = read_fields(&root.join("settings.json"))?;
    settings.volume = settings.volume.clamp(0., 1.);
    settings.preview_height = settings.preview_height.clamp(144, 2160);
    settings.recording_delay_ms = settings.recording_delay_ms.min(1000);
    settings.original_percent = settings.original_percent.min(100);
    settings.new_line_seconds = settings.new_line_seconds.clamp(1, 60);
    let (colors, usual) = (&mut settings.theme_colors, ThemeColors::default());
    for (color, usual) in [
        (&mut colors.background, usual.background),
        (&mut colors.accent, usual.accent),
        (&mut colors.text, usual.text),
    ] {
        *color = typed_color(color).unwrap_or(usual);
    }
    Some(settings)
}

fn read_dubbings(root: &Path) -> Option<Vec<Dubbing>> {
    let entries: Vec<serde_json::Value> = read(&root.join("dubbings.json"))?;
    let entries = entries.into_iter();
    Some(
        entries
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .collect(),
    )
}

/// Reads a picture the right way up: phones store how it was held.
fn read_picture(source: &Path) -> image::ImageResult<image::DynamicImage> {
    use image::{DynamicImage, ImageDecoder, ImageReader, metadata::Orientation};
    let mut decoder = ImageReader::open(source)?
        .with_guessed_format()?
        .into_decoder()?;
    let turn = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(turn);
    Ok(picture)
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("trackcast-{name}-{}", new_id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn one_bad_value_does_not_reset_the_others() {
        let root = folder("store");
        let settings = r##"{"language":"Czech","theme":"Sepia","animations":false,"volume":50.0,"new":1,
            "shortcuts":{"Play":["p"],"Fly":["x"],"Save":"s"},
            "theme_colors":{"background":7,"accent":"#ff0000","text":"red"}}"##;
        fs::write(root.join("settings.json"), settings).unwrap();
        let profile = r#"{"name":"Ann","picture":7,"onboarded":true}"#;
        fs::write(root.join("profile.json"), profile).unwrap();
        let dubbings = r#"[{"path":"/a","sha256":"a"},{"path":"/b","sha256":"b","title":"B",
            "authors":[],"cover":null,"lines":1,"characters":[],"modified":1}]"#;
        fs::write(root.join("dubbings.json"), dubbings).unwrap();

        let settings = read_settings(&root).unwrap();
        assert_eq!(settings.language, LanguageChoice::Czech);
        assert_eq!(settings.theme, ThemeChoice::Black);
        assert_eq!((settings.animations, settings.volume), (false, 1.));
        assert_eq!(settings.shortcuts.len(), 1);
        assert_eq!(settings.shortcuts[&crate::shortcuts::Shortcut::Play], ["p"]);
        let usual = ThemeColors::default();
        assert_eq!(settings.theme_colors.accent, "#FF0000");
        assert_eq!(settings.theme_colors.background, usual.background);
        assert_eq!(settings.theme_colors.text, usual.text);
        let profile: Profile = read_fields(&root.join("profile.json")).unwrap();
        assert_eq!((profile.name.as_str(), profile.onboarded), ("Ann", true));
        let dubbings = read_dubbings(&root).unwrap();
        assert_eq!((dubbings.len(), dubbings[0].title.as_str()), (1, "B"));

        fs::write(root.join("settings.json"), "not json").unwrap();
        assert!(read_settings(&root).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_copies_keep_each_others_dubbings() {
        let root = folder("copies");
        let copy = || Store {
            root: root.clone(),
            profile: Profile::default(),
            settings: Settings::default(),
            settings_saved: true,
            dubbings: Vec::new(),
        };
        let dubbing = |name: &str| Dubbing {
            path: name.into(),
            sha256: name.into(),
            title: name.into(),
            authors: vec![],
            cover: None,
            lines: 1,
            characters: vec![],
            modified: 1,
        };
        let (mut a, mut b) = (copy(), copy());
        a.put_dubbing(dubbing("x")).unwrap();
        b.put_dubbing(dubbing("y")).unwrap();
        assert_eq!(read_dubbings(&root).unwrap().len(), 2);
        a.remove_dubbing("x").unwrap();
        assert_eq!(read_dubbings(&root).unwrap()[0].title, "y");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_picture_from_a_phone_is_turned_upright() {
        let root = folder("picture");
        // Red on the left and blue on the right, to be turned a quarter to the right.
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(64, 32, |x, _| {
            image::Rgb(if x < 32 { [255, 0, 0] } else { [0, 0, 255] })
        })
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
        let mut jpeg = jpeg.into_inner();
        let exif = b"\xFF\xE1\x00\x22Exif\0\0MM\x00\x2A\x00\x00\x00\x08\x00\x01\
            \x01\x12\x00\x03\x00\x00\x00\x01\x00\x06\x00\x00\x00\x00\x00\x00";
        jpeg.splice(2..2, exif.iter().copied());
        fs::write(root.join("phone.jpg"), jpeg).unwrap();

        let picture = read_picture(&root.join("phone.jpg")).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (32, 64));
        assert!(picture.get_pixel(16, 8)[0] > 200 && picture.get_pixel(16, 56)[2] > 200);
        fs::remove_dir_all(root).unwrap();
    }
}
