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
use deck_core::fs::{FsError, Loaded, SetAside, load_json_or_set_aside, save_json, write_atomic};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The format of the index. Raise it when an older version would lose something by saving.
const VERSION: u32 = 1;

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
    history: History,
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
        // Read once to look at the version: the rest of a newer one may not parse at all.
        if let Ok(Version { version }) = deck_core::fs::load_json(&path)
            && version > VERSION
        {
            return Err(ClipboardError::Newer(version));
        }
        Ok(match load_json_or_set_aside::<IndexIn>(&path)? {
            Loaded::Read(index) => (Some(index.history), None),
            Loaded::Missing => (None, None),
            Loaded::SetAside(aside) => (None, Some(aside)),
        })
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
        let path = self.index();
        match std::fs::remove_file(&path) {
            Err(source) if source.kind() != std::io::ErrorKind::NotFound => {
                Err(FsError::Write { path, source }.into())
            }
            _ => Ok(()),
        }
    }

    /// Whether a damaged index is kept here. Then its blobs are kept as well.
    pub fn has_set_aside(&self) -> bool {
        let files = self.dir.read_dir().into_iter().flatten().flatten();
        files
            .filter_map(|file| file.file_name().into_string().ok())
            .any(|name| name.starts_with("index.") && name != "index.json")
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
