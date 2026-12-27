//! Reads pack files out of either a folder or a ZIP archive.
//!
//! Files are addressed by plain name. Archive paths are never used as output
//! paths, so a hostile archive cannot write outside the project folder.

use crate::{
    Progress,
    i18n::{t, tf},
    media::is_picture,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

pub enum Source {
    Folder(PathBuf),
    Zip {
        archive: ZipArchive<BufReader<File>>,
        /// The size of the whole archive.
        length: u64,
        /// Plain file name to archive index.
        names: BTreeMap<String, usize>,
    },
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        if path.is_dir() {
            return Ok(Self::Folder(path.to_path_buf()));
        }
        let file = File::open(path).with_context(|| tf("Could not open {}", &[&path.display()]))?;
        let length = file.metadata()?.len();
        let archive = ZipArchive::new(BufReader::new(file))
            .context(t("This file is not a dub pack or a ZIP archive"))?;
        // Packs are often zipped together with their parent folder. Use the
        // folder that holds the pack's marker file and ignore everything else.
        // Some Windows tools write `\` between folders.
        let entries: Vec<(String, String)> = archive
            .file_names()
            .map(|name| (name.replace('\\', "/"), name.to_owned()))
            .collect();
        let marker = entries.iter().map(|(name, _)| name).find(|n| {
            let base = n.rsplit('/').next().unwrap_or(n);
            !n.starts_with("__MACOSX")
                && (base == "manifest.json" || base.starts_with("dub_video."))
        });
        let Some(marker) = marker else {
            bail!(t("No dub was found in this archive"));
        };
        let prefix = &marker[..marker.rfind('/').map_or(0, |i| i + 1)];
        let mut names = BTreeMap::new();
        for (entry, original) in &entries {
            if let Some(name) = entry.strip_prefix(prefix)
                && is_plain_name(name)
                && let Some(index) = archive.index_for_name(original)
            {
                names.insert(name.to_string(), index);
            }
        }
        Ok(Self::Zip {
            archive,
            length,
            names,
        })
    }

    pub fn names(&self) -> Result<Vec<String>> {
        match self {
            Self::Folder(dir) => {
                let mut names = Vec::new();
                for entry in fs::read_dir(dir)? {
                    let entry = entry?;
                    if entry.path().is_file()
                        && let Ok(name) = entry.file_name().into_string()
                        && is_plain_name(&name)
                    {
                        names.push(name);
                    }
                }
                names.sort();
                Ok(names)
            }
            Self::Zip { names, .. } => Ok(names.keys().cloned().collect()),
        }
    }

    /// Reads at most `limit` bytes from the start of a file.
    pub fn read_prefix(&mut self, name: &str, limit: u64) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.with_reader(name, |reader, _, _| {
            reader.take(limit).read_to_end(&mut bytes)?;
            Ok(())
        })?;
        Ok(bytes)
    }

    pub fn read_text(&mut self, name: &str) -> Result<String> {
        const LIMIT: u64 = 32 << 20;
        let bytes = self.read_prefix(name, LIMIT)?;
        ensure!(
            (bytes.len() as u64) < LIMIT,
            tf("{} is too large", &[&name])
        );
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Like [`Self::materialize`], but only for real pictures.
    pub fn cover(&mut self, name: &str, dir: &Path, progress: &Progress) -> Option<PathBuf> {
        let head = self.read_prefix(name, 12).ok()?;
        is_picture(&head)
            .then(|| self.materialize(name, dir, progress).ok())
            .flatten()
    }

    /// Returns a path to the file, unpacking it into `dir` if it is in an archive.
    pub fn materialize(&mut self, name: &str, dir: &Path, progress: &Progress) -> Result<PathBuf> {
        ensure!(
            is_plain_name(name),
            tf("Unsafe file name in the pack: {}", &[&name])
        );
        if let Self::Folder(folder) = self {
            let path = folder.join(name);
            ensure!(path.is_file(), tf("{} is missing from the pack", &[&name]));
            return Ok(path);
        }
        fs::create_dir_all(dir)?;
        // The prefix keeps it from replacing Trackcast's own files, such as `project.json`.
        let target = dir.join(format!("pack-{name}"));
        self.with_reader(name, |reader, size, packed| {
            let too_large = || tf("{} is too large", &[&name]);
            // Video and pictures hardly shrink. What does is made to fill the disk.
            ensure!(size <= packed.max(1 << 20).saturating_mul(20), too_large());
            let mut out = File::create(&target)?;
            let mut buffer = vec![0; 1 << 20];
            let mut done = 0u64;
            loop {
                progress.check()?;
                let read = reader.read(&mut buffer)?;
                if read == 0 {
                    return Ok(());
                }
                done += read as u64;
                ensure!(done <= size, too_large());
                out.write_all(&buffer[..read])?;
                progress.set(done as f64 / size.max(1) as f64);
            }
        })?;
        Ok(target)
    }

    /// Calls `f` with the file, its size, and its size inside the archive.
    fn with_reader(
        &mut self,
        name: &str,
        f: impl FnOnce(&mut dyn Read, u64, u64) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            is_plain_name(name),
            tf("Unsafe file name in the pack: {}", &[&name])
        );
        match self {
            Self::Folder(dir) => {
                let mut file = File::open(dir.join(name))
                    .with_context(|| tf("{} is missing from the pack", &[&name]))?;
                let size = file.metadata()?.len();
                f(&mut file, size, size)
            }
            Self::Zip {
                archive,
                length,
                names,
            } => {
                let index = *names
                    .get(name)
                    .with_context(|| tf("{} is missing from the pack", &[&name]))?;
                let mut file = archive.by_index(index)?;
                // The archive may claim any size, but holds no more than it is long.
                let (size, packed) = (file.size(), file.compressed_size().min(*length));
                f(&mut file, size, packed)
            }
        }
    }
}

/// True for a bare file name: no folders, no drive letters, nothing hidden.
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':', '\0'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths() {
        for bad in ["", "..", "../x", "a/b", "a\\b", "C:x", ".hidden"] {
            assert!(!is_plain_name(bad), "{bad}");
        }
        assert!(is_plain_name("001_Konun.wav"));
    }
}
