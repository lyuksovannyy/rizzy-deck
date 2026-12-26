//! The files of a history: the index, the blobs next to it, and whether recording is paused.
//!
//! ```text
//! clipboard/            readable by its owner only
//!   index.json          every entry, with its text if that is short
//!   blobs/<sha-256>     images, thumbnails, formatted and long texts
//!   state.json          whether recording is paused
//! ```

use crate::engine::Pause;
use crate::error::{ClipboardError, Result};
use crate::history::History;
use deck_core::fs::{
    FsError, Loaded, SetAside, load_json, load_json_or_set_aside, save_json, set_aside,
    write_atomic,
};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The format of the index. Raise it when an older version would lose something by saving.
///
/// 1 had tabs, and no secrets. 2 is one history; see [`History`] for how the former is read.
const VERSION: u32 = 2;

/// Where the files are.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    dir: PathBuf,
}

#[derive(Serialize)]
struct IndexOut<'a> {
    version: u32,
    history: &'a History,
}

#[derive(Deserialize)]
struct Version {
    version: u32,
}

#[derive(Deserialize)]
struct IndexIn {
    #[serde(rename = "version")]
    _version: Known,
    history: History,
}

/// A version that this program reads.
struct Known;

impl<'de> Deserialize<'de> for Known {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match u32::deserialize(deserializer)? {
            version if version > VERSION => Err(serde::de::Error::custom("a newer version")),
            _ => Ok(Self),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct SavedState {
    #[serde(default)]
    paused: Option<Pause>,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn blobs(&self) -> PathBuf {
        self.dir.join("blobs")
    }

    fn index(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    /// Makes the directories, for their owner only.
    pub fn create(&self) -> Result<()> {
        for dir in [self.dir.clone(), self.blobs()] {
            private_dir(&dir).map_err(|source| FsError::Write { path: dir, source })?;
        }
        Ok(())
    }

    /// Reads the index. A damaged one is kept under another name.
    pub fn load(&self) -> Result<(Option<History>, Option<SetAside>)> {
        let path = self.index();
        let damage = match load_json::<IndexIn>(&path) {
            Ok(index) => return Ok((Some(index.history), None)),
            Err(error) if error.is_not_found() => return Ok((None, None)),
            // Only the version matters then: the rest of a newer one may not parse at all.
            Err(FsError::ParseJson { source, .. }) => {
                if let Ok(Version { version }) = load_json(&path)
                    && version > VERSION
                {
                    return Err(ClipboardError::Newer(version));
                }
                damage_of(&source)
            }
            Err(FsError::Read { source, .. }) if source.kind() == ErrorKind::InvalidData => {
                "it is not text".to_owned()
            }
            Err(error) => return Err(error.into()),
        };
        let reason = format!("{} is not valid: {damage}", path.display());
        match set_aside(&path, reason) {
            Ok(aside) => Ok((None, Some(aside))),
            Err(source) => Err(FsError::Write { path, source }.into()),
        }
    }

    pub fn save(&self, history: &History) -> Result<()> {
        let path = self.index();
        let version = VERSION;
        // Without indentation: it may have tens of thousands of entries.
        let text = serde_json::to_vec(&IndexOut { version, history }).map_err(|source| {
            let path = path.clone();
            FsError::EncodeJson { path, source }
        })?;
        Ok(write_atomic(&path, text)?)
    }

    /// Deletes the index, for a history that is to be in memory only.
    pub fn delete_index(&self) -> Result<()> {
        delete(self.index())
    }

    /// The files here whose name is so.
    fn files(&self, is_it: impl Fn(&str) -> bool) -> impl Iterator<Item = PathBuf> {
        let files = self.dir.read_dir().into_iter().flatten().flatten();
        files.map(|file| file.path()).filter(move |file| {
            let name = file.file_name().unwrap_or_default();
            is_it(&name.to_string_lossy())
        })
    }

    /// The damaged indexes that were kept here.
    fn set_aside(&self) -> impl Iterator<Item = PathBuf> {
        self.files(|name| name.starts_with("index.") && name != "index.json")
    }

    /// Whether a damaged index is kept here. Then its blobs are kept as well.
    pub fn has_set_aside(&self) -> bool {
        self.set_aside().next().is_some()
    }

    /// Deletes the damaged indexes, which hold the texts of all their entries, and what
    /// [`Self::delete_unfinished`] does. Nothing may be saved meanwhile.
    pub fn delete_set_aside(&self) -> Result<()> {
        let deleted = self.delete_unfinished();
        self.set_aside().try_for_each(delete).and(deleted)
    }

    /// Deletes what a crash left of an index that was being saved. The one before is still there, so
    /// nothing is lost. Nothing may be saved meanwhile.
    pub fn delete_unfinished(&self) -> Result<()> {
        let mut files =
            self.files(|name| name.starts_with(".rizzy-deck-") && name.ends_with(".tmp"));
        files.try_for_each(delete)
    }

    /// Whether recording is paused. A file that is no use means that it is: rather a gap in the
    /// history than something in it that should not be there.
    pub fn load_pause(&self) -> Option<Pause> {
        match load_json_or_set_aside::<SavedState>(self.state()) {
            Ok(Loaded::Read(state)) => state.paused,
            Ok(Loaded::Missing) => None,
            Ok(Loaded::SetAside(_)) => Some(Pause { until: None }),
            Err(error) => {
                log::warn!("cannot tell whether the clipboard history was paused: {error}");
                Some(Pause { until: None })
            }
        }
    }

    pub fn save_pause(&self, paused: Option<Pause>) -> Result<()> {
        Ok(save_json(self.state(), &SavedState { paused })?)
    }
}

/// What is wrong with an index, in words of our own: those of the parser may quote what was copied.
fn damage_of(error: &serde_json::Error) -> String {
    use serde_json::error::Category;
    let what = match error.classify() {
        Category::Eof => "it ends too early",
        Category::Syntax => "it is no JSON",
        Category::Data => "it has something else than expected",
        Category::Io => "it cannot be read",
    };
    format!("{what} at line {}, column {}", error.line(), error.column())
}

fn delete(path: PathBuf) -> Result<()> {
    match std::fs::remove_file(&path) {
        Err(source) if source.kind() != ErrorKind::NotFound => {
            Err(FsError::Write { path, source }.into())
        }
        _ => Ok(()),
    }
}

/// Makes a directory that only its owner can look into.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
