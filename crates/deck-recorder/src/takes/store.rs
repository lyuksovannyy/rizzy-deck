//! The files beside a recording: how it is watched, what is changed about it, and its versions.
//!
//! To be written (package 4): versions, and finishing a [`Replacing`] that was interrupted. The signatures
//! are final.

use super::edit::Edit;
use super::view::TakeView;
use crate::error::RecorderError;
use crate::manifest::Manifest;
use deck_core::fs::{self, FsError, SetAside};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The name of the file with the [`TakeView`], in the folder of the recording.
pub const VIEW_FILE: &str = "view.json";
/// The name of the file with the [`EditsFile`], in the folder of the recording.
pub const EDITS_FILE: &str = "edits.json";
/// The folder with the versions, in that of the recording.
pub const VERSIONS_FOLDER: &str = "versions";
/// The [`Manifest`] of a version, in its folder. It has a name of its own so that neither this program nor
/// the Discord call recorder takes a version for another recording.
pub const VERSION_FILE: &str = "version.json";

/// Changes to the file with the edits come from the page and from the thread that saves.
static EDITS: Mutex<()> = Mutex::new(());

/// A version of a recording: a folder with a file for every video and sound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Version {
    /// Its number. The recording itself counts as 1.
    pub number: u32,
    /// A name the user gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its folder, relative to that of the recording, with `/` between folders: `versions/v2`.
    pub folder: String,
    /// When it was saved, in milliseconds since 1970.
    pub created_unix_ms: u64,
    /// The size of its files.
    pub bytes: u64,
    /// Its length.
    pub duration_ms: u64,
    /// The changes it was made with, to go on from them. `None` once the recording was replaced, which they
    /// do not fit any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<Edit>,
}

impl Version {
    /// What it is called: its name, or `v2`.
    pub fn title(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("v{}", self.number))
    }
}

/// Files that are taking the places of others. It is written before the first one is moved, so that opening
/// the recording can finish it if the program ended in between: some files trimmed and others not would be
/// a recording out of sync.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Replacing {
    /// The finished new files and where each goes. All are relative to the folder of the recording.
    pub files: BTreeMap<String, String>,
    /// Files to delete, of videos and sounds that were left out.
    pub remove: Vec<String>,
    /// The version whose files are replaced; `None` for the recording itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// What the manifest says afterwards.
    pub manifest: Manifest,
}

/// The contents of [`EDITS_FILE`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditsFile {
    /// The version of this format.
    pub schema: u32,
    /// The number of the next version. None is used twice.
    pub next_version: u32,
    /// The changes the user is making.
    pub draft: Edit,
    /// The version that `draft` was loaded from, and that Save in place replaces; `None` for the recording.
    /// `draft` always counts from the files of the recording.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<u32>,
    /// The versions, the oldest first.
    pub versions: Vec<Version>,
    /// Set only while files are replaced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacing: Option<Replacing>,
}

impl EditsFile {
    /// The version of the format that is written now.
    pub const SCHEMA: u32 = 1;

    /// The version with this number.
    pub fn version(&self, number: u32) -> Option<&Version> {
        self.versions
            .iter()
            .find(|version| version.number == number)
    }
}

impl Default for EditsFile {
    fn default() -> Self {
        Self {
            schema: Self::SCHEMA,
            next_version: 2,
            draft: Edit::default(),
            base: None,
            versions: Vec::new(),
            replacing: None,
        }
    }
}

/// The files beside one recording, whichever of its versions is watched. Everything blocks for a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeStore {
    folder: PathBuf,
    keeps_view: bool,
    keeps_edits: bool,
}

/// What [`TakeStore::open`] found.
#[derive(Debug)]
pub struct OpenedTake {
    /// For changes.
    pub store: TakeStore,
    /// How it is watched.
    pub view: TakeView,
    /// What is changed about it.
    pub edits: EditsFile,
    /// Damaged files, now under other names. To be told to the user.
    pub set_aside: Vec<SetAside>,
    /// Why other files are not used, for the user. These are never written.
    pub problems: Vec<String>,
}

struct Read<T> {
    value: T,
    may_write: bool,
}

impl TakeStore {
    /// Reads what is beside a recording. `is_foreign` is for those of the Discord call recorder: nothing is
    /// written into their folders.
    ///
    /// A damaged file is set aside. One of a newer version of this program, or one that cannot be read now,
    /// stays where it is; then changes are not kept.
    pub fn open(folder: &Path, is_foreign: bool) -> OpenedTake {
        let mut set_aside = Vec::new();
        let mut problems = Vec::new();
        let view = read(
            &folder.join(VIEW_FILE),
            TakeView::SCHEMA,
            is_foreign,
            &mut set_aside,
            &mut problems,
        );
        let edits = read(
            &folder.join(EDITS_FILE),
            EditsFile::SCHEMA,
            is_foreign,
            &mut set_aside,
            &mut problems,
        );
        OpenedTake {
            store: Self {
                folder: folder.to_owned(),
                keeps_view: view.may_write,
                keeps_edits: edits.may_write,
            },
            view: view.value,
            edits: edits.value,
            set_aside,
            problems,
        }
    }

    /// The folder of the recording.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Whether changes to the edits are kept, and versions can be saved.
    pub fn keeps_edits(&self) -> bool {
        self.keeps_edits
    }

    /// Writes how the recording is watched. False if that is not kept for this one.
    pub fn save_view(&self, view: &TakeView) -> Result<bool, RecorderError> {
        if self.keeps_view {
            fs::save_json(self.folder.join(VIEW_FILE), view)?;
        }
        Ok(self.keeps_view)
    }

    /// Changes the file with the edits as it is on the disk now, and returns what it holds then. This is the
    /// only way to write it, so that a version that was just saved is not lost when the page writes its
    /// draft. `None` if edits are not kept for this recording.
    pub fn update_edits(
        &self,
        change: impl FnOnce(&mut EditsFile),
    ) -> Result<Option<EditsFile>, RecorderError> {
        if !self.keeps_edits {
            return Ok(None);
        }
        let path = self.folder.join(EDITS_FILE);
        let _turn = EDITS.lock();
        let mut edits = match fs::load_json(&path) {
            Ok(edits) => edits,
            Err(error) if error.is_not_found() => EditsFile::default(),
            Err(error) => return Err(error.into()),
        };
        change(&mut edits);
        fs::save_json(&path, &edits)?;
        Ok(Some(edits))
    }

    /// The folder of a version and its manifest, for [`Take::load`](super::Take::load).
    pub fn version(&self, version: &Version) -> Result<(PathBuf, Manifest), RecorderError> {
        let folder = self.folder.join(&version.folder);
        let manifest = fs::load_json(folder.join(VERSION_FILE))?;
        Ok((folder, manifest))
    }

    /// Gives a version a name, or takes it away.
    pub fn rename_version(
        &self,
        number: u32,
        name: Option<String>,
    ) -> Result<Option<EditsFile>, RecorderError> {
        let name = name.map(|name| name.trim().to_owned());
        let name = name.filter(|name| !name.is_empty());
        self.update_edits(|edits| {
            let version = edits.versions.iter_mut().find(|v| v.number == number);
            if let Some(version) = version {
                version.name = name;
            }
        })
    }

    /// Deletes the files of a version for good. If it was being edited, the draft stays and counts for the
    /// recording.
    ///
    /// To be written by package 4.
    pub fn delete_version(&self, number: u32) -> Result<Option<EditsFile>, RecorderError> {
        let _ = number;
        Err(RecorderError::NotYet("deleting a version"))
    }
}

fn read<T: DeserializeOwned + Default>(
    path: &Path,
    schema: u32,
    is_foreign: bool,
    set_aside: &mut Vec<SetAside>,
    problems: &mut Vec<String>,
) -> Read<T> {
    let mut result = Read {
        value: T::default(),
        may_write: !is_foreign,
    };
    if is_foreign {
        return result;
    }
    // One of a newer version may not be readable as this one, and is not damaged for that.
    let found: Result<Value, FsError> = match fs::load_json_or_set_aside(path) {
        Ok(fs::Loaded::Read(value)) => Ok(value),
        Ok(fs::Loaded::Missing) => return result,
        Ok(fs::Loaded::SetAside(aside)) => {
            set_aside.push(aside);
            return result;
        }
        Err(error) => Err(error),
    };
    let problem = match found {
        Err(error) => error.to_string(),
        Ok(value) => {
            let theirs = value.get("schema").and_then(Value::as_u64).unwrap_or(1);
            if theirs > u64::from(schema) {
                format!(
                    "{} was written by a newer version of {}",
                    path.display(),
                    deck_core::APP_NAME
                )
            } else {
                match serde_json::from_value(value) {
                    Ok(value) => {
                        result.value = value;
                        return result;
                    }
                    Err(error) => {
                        let reason = format!("{} is not valid: {error}", path.display());
                        match fs::set_aside(path, &reason) {
                            Ok(aside) => {
                                set_aside.push(aside);
                                return result;
                            }
                            Err(error) => format!("{reason}. It cannot be set aside: {error}"),
                        }
                    }
                }
            }
        }
    };
    problems.push(problem);
    result.may_write = false;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::LayoutMode;

    fn version(number: u32) -> Version {
        Version {
            number,
            name: None,
            folder: format!("{VERSIONS_FOLDER}/v{number}"),
            created_unix_ms: 1,
            bytes: 2,
            duration_ms: 3,
            edit: Some(Edit::default()),
        }
    }

    #[test]
    fn view_and_edits_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let OpenedTake {
            store,
            mut view,
            edits,
            ..
        } = TakeStore::open(dir.path(), false);
        assert_eq!(
            (&view, &edits),
            (&TakeView::default(), &EditsFile::default())
        );
        view.layout = Some(LayoutMode::Rows);
        assert!(store.save_view(&view).unwrap());

        // The page and the thread that saves both write, each what it knows of.
        let other = store.clone();
        store
            .update_edits(|edits| edits.draft.start_ms = 5)
            .unwrap();
        other
            .update_edits(|edits| edits.versions.push(version(2)))
            .unwrap();
        let name = Some(" Short ".to_owned());
        let edits = store.rename_version(2, name).unwrap().unwrap();
        assert_eq!(edits.draft.start_ms, 5);
        assert_eq!(edits.version(2).unwrap().title(), "Short");
        let edits = store.rename_version(2, None).unwrap().unwrap();
        assert_eq!(edits.version(2).unwrap().title(), "v2");

        let again = TakeStore::open(dir.path(), false);
        assert_eq!((again.view, again.edits), (view, edits));
        assert!(again.set_aside.is_empty() && again.problems.is_empty());
    }

    #[test]
    fn a_damaged_file_is_set_aside_and_a_newer_one_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let newer = r#"{"schema": 2, "draft": "in a new way"}"#;
        std::fs::write(dir.path().join(EDITS_FILE), newer).unwrap();
        std::fs::write(dir.path().join(VIEW_FILE), r#"{"schema": 1, "tracks": 5}"#).unwrap();
        let opened = TakeStore::open(dir.path(), false);
        assert_eq!(opened.set_aside.len(), 1);
        assert!(opened.set_aside[0].kept.exists());
        assert_eq!(opened.problems.len(), 1);
        assert!(!opened.store.keeps_edits());
        let written = opened.store.update_edits(|edits| edits.next_version = 9);
        assert_eq!(written.unwrap(), None);
        let kept = std::fs::read_to_string(dir.path().join(EDITS_FILE)).unwrap();
        assert_eq!(kept, newer);
        assert!(opened.store.save_view(&opened.view).unwrap());
    }

    #[test]
    fn nothing_is_written_beside_a_call() {
        let dir = tempfile::tempdir().unwrap();
        let store = TakeStore::open(dir.path(), true).store;
        assert!(!store.save_view(&TakeView::default()).unwrap());
        assert_eq!(store.update_edits(|_| {}).unwrap(), None);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
