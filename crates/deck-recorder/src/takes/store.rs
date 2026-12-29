//! The files beside a recording: how it is watched, what is changed about it, and its versions.
//!
//! # Nothing is lost
//!
//! New files are made in a folder of their own, a stage, that nobody looks into. Only when all of them are
//! complete it gets its place, by renaming:
//!
//! - **A new version** is one rename of its folder.
//! - **A version that is replaced** steps aside, the new one takes its place, and then the old one is deleted. If
//!   the program ends in between, [`TakeStore::open`] brings the old one back or deletes it.
//! - **The recording** has its files in many places. A list of them is written before the first one is moved. An
//!   error on the way puts all of them back. If the program ends on the way, [`TakeStore::open`] goes on to
//!   the end: the new files are complete.
//!
//! On Windows an open file cannot be renamed. Then nothing is changed, and the error names the file. That is not
//! run on Windows yet.
//!
//! Every version has a [`Version`] in its folder as well ([`RECORD_FILE`]), from which the list is made again if
//! [`EDITS_FILE`] is damaged.

use super::edit::Edit;
use super::take::inside;
use super::view::TakeView;
use crate::error::RecorderError;
use crate::manifest::Manifest;
use deck_core::fs::{self, FsError, SetAside};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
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

/// The name of the file with the [`Version`], in the folder of the version.
pub const RECORD_FILE: &str = "saved.json";
/// Where the files of a recording are changed for others, in its folder.
const EXCHANGE: &str = ".saving";
/// The [`Replacing`], in that folder. As long as it is there, it is not decided which files are the right ones.
const REPLACING_FILE: &str = "replacing.json";
/// In the folder of a version that is made: the one that is new.
const NEW_VERSION: &str = ".new";

/// The recordings that are saved now, whose stages are not to be cleared away.
static SAVING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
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

/// The files of the recording that are taking the places of those before. It is written beside them before the
/// first one is moved, so that opening the recording can finish it if the program ended in between: some files
/// trimmed and others not would be a recording out of sync.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Replacing {
    /// The names of the finished new files, relative to the folder of the recording.
    pub files: Vec<String>,
    /// Files to delete, of videos and sounds of which nothing is left.
    pub remove: Vec<String>,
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
    /// How often the recording itself was replaced. What was opened before does not fit it any more.
    #[serde(skip_serializing_if = "is_zero")]
    pub replaced: u32,
}

impl EditsFile {
    /// The newest version of the format that can be read.
    pub const SCHEMA: u32 = 2;

    /// The version of the format that is needed for what is in it. One without marks can be read by older versions of
    /// the program; they would lose the marks of another one without a word.
    fn needed(&self) -> u32 {
        let saved = self
            .versions
            .iter()
            .filter_map(|version| version.edit.as_ref());
        let mut edits = saved.chain([&self.draft]);
        match edits.any(|edit| !edit.marks.is_empty()) {
            true => Self::SCHEMA,
            false => 1,
        }
    }

    /// The version with this number.
    pub fn version(&self, number: u32) -> Option<&Version> {
        self.versions
            .iter()
            .find(|version| version.number == number)
    }

    /// Takes a version out of the list. Its changes go with it: only a draft that differs from them is something
    /// that nobody has saved. False if there is none.
    fn forget(&mut self, number: u32) -> bool {
        let at = self.versions.iter().position(|v| v.number == number);
        let version = at.map(|at| self.versions.remove(at));
        if self.base == Some(number) {
            self.base = None;
            let edit = version.as_ref().and_then(|version| version.edit.as_ref());
            if edit == Some(&self.draft) {
                self.draft = Edit::default();
            }
        }
        version.is_some()
    }
}

#[expect(clippy::trivially_copy_pass_by_ref)] // As serde calls it.
const fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Default for EditsFile {
    fn default() -> Self {
        Self {
            schema: 1,
            next_version: 2,
            draft: Edit::default(),
            base: None,
            versions: Vec::new(),
            replaced: 0,
        }
    }
}

/// The files beside one recording, whichever of its versions is watched. Everything blocks for a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeStore {
    folder: PathBuf,
    keeps_view: bool,
    keeps_edits: bool,
    /// [`EditsFile::replaced`] when it was opened.
    replaced: u32,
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
    /// Whether the files of the recording were just changed for others, which was interrupted before. The
    /// manifest has to be read again.
    pub was_completed: bool,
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
    ///
    /// What was interrupted, by a crash for example, is finished or cleared away, unless the recording is being
    /// saved right now.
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
        let edits: Read<EditsFile> = read(
            &folder.join(EDITS_FILE),
            EditsFile::SCHEMA,
            is_foreign,
            &mut set_aside,
            &mut problems,
        );
        let mut store = Self {
            folder: folder.to_owned(),
            keeps_view: view.may_write,
            keeps_edits: edits.may_write,
            replaced: edits.value.replaced,
        };
        let mut edits = edits.value;
        let mut was_completed = false;
        if store.keeps_edits {
            match store.recover() {
                Ok(Some(found)) => {
                    was_completed = found.replaced != edits.replaced;
                    store.replaced = found.replaced;
                    edits = found;
                }
                Ok(None) => {}
                Err(error) => {
                    problems.push(format!(
                        "What was saved last could not be completed: {error}"
                    ));
                    // What is there may be others than those that the edits are for.
                    store.keeps_edits = false;
                }
            }
        }
        OpenedTake {
            store,
            view: view.value,
            edits,
            set_aside,
            problems,
            was_completed,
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
    /// draft. `None` if edits are not kept for this recording, or if it was replaced since this was opened: the
    /// draft would be that of other files.
    pub fn update_edits(
        &self,
        change: impl FnOnce(&mut EditsFile),
    ) -> Result<Option<EditsFile>, RecorderError> {
        if !self.keeps_edits {
            return Ok(None);
        }
        let _turn = EDITS.lock();
        let mut edits = self.edits_now()?;
        if edits.replaced != self.replaced {
            return Ok(None);
        }
        change(&mut edits);
        self.write_edits(&edits)?;
        Ok(Some(edits))
    }

    fn edits_now(&self) -> Result<EditsFile, RecorderError> {
        match fs::load_json(self.folder.join(EDITS_FILE)) {
            Ok(edits) => Ok(edits),
            Err(error) if error.is_not_found() => Ok(EditsFile::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn write_edits(&self, edits: &EditsFile) -> Result<(), RecorderError> {
        let edits = EditsFile {
            schema: edits.needed(),
            ..edits.clone()
        };
        Ok(fs::save_json(self.folder.join(EDITS_FILE), &edits)?)
    }

    /// Whether the files are still those that were there when this was opened.
    pub(super) fn is_current(&self) -> Result<bool, RecorderError> {
        let _turn = EDITS.lock();
        Ok(self.edits_now()?.replaced == self.replaced)
    }

    /// Whether the files of this version are still those that were there when `version` was read.
    pub(super) fn has_version(&self, version: &Version) -> Result<bool, RecorderError> {
        let _turn = EDITS.lock();
        let edits = self.edits_now()?;
        let now = edits.version(version.number);
        Ok(now.is_some_and(|now| now.created_unix_ms == version.created_unix_ms))
    }

    /// Goes on with a version, or with the recording for `None`: its changes become the draft, and Save in place
    /// replaces it. `None` if there is no such version, or if its changes do not fit the recording any more.
    pub fn edit_version(&self, number: Option<u32>) -> Result<Option<EditsFile>, RecorderError> {
        let mut is_there = true;
        let edits = self.update_edits(|edits| {
            let edit = match number {
                None => Some(Edit::default()),
                Some(number) => edits
                    .version(number)
                    .and_then(|version| version.edit.clone()),
            };
            is_there = edit.is_some();
            if let Some(edit) = edit {
                (edits.draft, edits.base) = (edit, number);
            }
        })?;
        Ok(edits.filter(|_| is_there))
    }

    /// The folder of a version and its manifest, for [`Take::load`](super::Take::load).
    pub fn version(&self, version: &Version) -> Result<(PathBuf, Manifest), RecorderError> {
        let folder = self.folder_of(version)?;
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

    /// Deletes the files of a version for good. If it was being edited, what is changed since it was saved stays as
    /// the draft and counts for the recording. If the files cannot be deleted, nothing has changed.
    pub fn delete_version(&self, number: u32) -> Result<Option<EditsFile>, RecorderError> {
        if !self.keeps_edits {
            return Err(RecorderError::NotKept);
        }
        let _turn = EDITS.lock();
        let mut edits = self.edits_now()?;
        let version = edits.version(number);
        let folder = self.folder_of(version.ok_or(RecorderError::UnknownVersion(number))?)?;
        // All of it is gone at once, or nothing if a file is open on Windows.
        let aside = self.aside(number, "deleted");
        let is_there = folder.exists();
        if is_there {
            remove_folder(&aside)?;
            rename(&folder, &aside)?;
        }
        edits.forget(number);
        if let Err(error) = self.write_edits(&edits) {
            if is_there {
                rename(&aside, &folder)?;
            }
            return Err(error);
        }
        // What is left is deleted when the recording is opened again.
        if let Err(error) = remove_folder(&aside) {
            log::warn!("{error}");
        }
        let _ = std::fs::remove_dir(self.folder.join(VERSIONS_FOLDER));
        Ok(Some(edits))
    }

    fn folder_of(&self, version: &Version) -> Result<PathBuf, RecorderError> {
        let folder = inside(&self.folder, &version.folder);
        let versions = self.folder.join(VERSIONS_FOLDER);
        let folder = folder.filter(|folder| folder.parent() == Some(&versions));
        folder.ok_or(RecorderError::UnknownVersion(version.number))
    }

    /// Where a version is while it is replaced or deleted.
    fn aside(&self, number: u32, why: &str) -> PathBuf {
        self.folder
            .join(VERSIONS_FOLDER)
            .join(format!(".v{number}.{why}"))
    }

    /// Everything that is made now is left alone until the result is dropped.
    pub(super) fn begin_saving(&self) -> Saving {
        SAVING.lock().push(self.folder.clone());
        Saving(self.folder.clone())
    }

    /// An empty folder for the files of a new version, or for others of the version with this number.
    pub(super) fn stage_version(&self, number: Option<u32>) -> Result<Stage, RecorderError> {
        let folder = match number {
            None => self.folder.join(VERSIONS_FOLDER).join(NEW_VERSION),
            Some(number) => self.aside(number, "new"),
        };
        Stage::new(folder.clone(), folder)
    }

    /// The same for other files of the recording itself.
    pub(super) fn stage_recording(&self) -> Result<Stage, RecorderError> {
        let all = self.folder.join(EXCHANGE);
        Stage::new(all.join("new"), all)
    }

    /// Makes a version of the files in `stage`, with the next number.
    pub(super) fn add_version(
        &self,
        stage: &Stage,
        mut version: Version,
    ) -> Result<u32, RecorderError> {
        let _turn = EDITS.lock();
        let mut edits = self.edits_now()?;
        let known = self
            .found_versions()
            .into_iter()
            .map(|(number, _)| number + 1);
        let number = known.fold(edits.next_version.max(2), u32::max);
        version.number = number;
        version.folder = format!("{VERSIONS_FOLDER}/v{number}");
        let folder = self.folder_of(&version)?;
        fs::save_json(stage.folder.join(RECORD_FILE), &version)?;
        rename(&stage.folder, &folder)?;
        // From now on this is what the user goes on with, unless something was changed meanwhile.
        if version.edit.as_ref() == Some(&edits.draft) {
            edits.base = Some(number);
        }
        edits.next_version = number + 1;
        edits.versions.push(version);
        if let Err(error) = self.write_edits(&edits) {
            // Back to where it is cleared away.
            rename(&folder, &stage.folder)?;
            return Err(error);
        }
        Ok(number)
    }

    /// Puts the files in `stage` in the place of those of a version. `version` is what is known about them; the
    /// name stays.
    pub(super) fn replace_version(
        &self,
        stage: &Stage,
        mut version: Version,
    ) -> Result<(), RecorderError> {
        let _turn = EDITS.lock();
        let number = version.number;
        let mut edits = self.edits_now()?;
        let mut known = edits.versions.iter_mut();
        let known = known.find(|known| known.number == number);
        let known = known.ok_or(RecorderError::UnknownVersion(number))?;
        version.name = known.name.take();
        version.folder.clone_from(&known.folder);
        let folder = self.folder_of(&version)?;
        fs::save_json(stage.folder.join(RECORD_FILE), &version)?;
        *known = version;

        let old = self.aside(number, "old");
        remove_folder(&old)?;
        let had_files = folder.exists();
        if had_files {
            rename(&folder, &old)?;
        }
        let placed = rename(&stage.folder, &folder);
        let written = placed.and_then(|()| {
            self.write_edits(&edits)
                .inspect_err(|_| undo(rename(&folder, &stage.folder)))
        });
        if let Err(error) = written {
            if had_files {
                undo(rename(&old, &folder));
            }
            return Err(error);
        }
        if let Err(error) = remove_folder(&old) {
            log::warn!("{error}");
        }
        Ok(())
    }

    /// Puts the files in `stage` in the place of those of the recording. After an error all of the old ones are
    /// where they were. The versions stay, but nobody can go on editing them.
    pub(super) fn replace_recording(
        &self,
        stage: &Stage,
        replacing: Replacing,
    ) -> Result<(), RecorderError> {
        let _turn = EDITS.lock();
        let mut edits = self.edits_now()?;
        for name in &replacing.files {
            // Later, one that is not there counts as moved.
            let (new, ..) = self.exchanged(name)?;
            new.metadata().map_err(cannot("read", &new))?;
        }
        // For the way back.
        let old_manifest = Manifest::load(&self.folder)?;
        let before = edits.clone();
        let journal = stage.root.join(REPLACING_FILE);
        fs::save_json(&journal, &replacing)?;
        let Err(error) = self.exchange(&mut edits, &replacing) else {
            return Ok(());
        };
        log::warn!("the old files are put back: {error}");
        // If this fails, opening the recording goes on to the end instead, and the stage stays for that.
        self.put_back(&replacing, &old_manifest)?;
        if edits.replaced != before.replaced {
            undo(self.write_edits(&before));
        }
        std::fs::remove_file(&journal).map_err(cannot("delete", &journal))?;
        Err(error)
    }

    /// Moves the files, or those that were not moved yet, and writes down that it is done.
    fn exchange(&self, edits: &mut EditsFile, replacing: &Replacing) -> Result<(), RecorderError> {
        for name in &replacing.files {
            let (new, old, place) = self.exchanged(name)?;
            if !new.exists() {
                // It was moved before.
                continue;
            }
            if place.exists() && !old.exists() {
                rename(&place, &old)?;
            }
            rename(&new, &place)?;
        }
        for name in &replacing.remove {
            let (_, old, place) = self.exchanged(name)?;
            if place.exists() {
                rename(&place, &old)?;
            }
        }
        replacing.manifest.save(&self.folder)?;

        for version in &mut edits.versions {
            version.edit = None;
        }
        (edits.draft, edits.base) = (Edit::default(), None);
        edits.replaced += 1;
        self.write_edits(edits)?;

        // The rest is only to be tidy.
        for name in &replacing.remove {
            // Fails while there is something else in it.
            if let Some(folder) = inside(&self.folder, name).as_deref().and_then(Path::parent)
                && folder != self.folder
            {
                let _ = std::fs::remove_dir(folder);
            }
        }
        for version in &edits.versions {
            let record = self
                .folder_of(version)
                .map(|folder| folder.join(RECORD_FILE));
            let written = record.and_then(|record| Ok(fs::save_json(record, version)?));
            if let Err(error) = written {
                log::warn!("{error}");
            }
        }
        let exchange = self.folder.join(EXCHANGE);
        let journal = exchange.join(REPLACING_FILE);
        // Without it the old files are only something to delete. If it stays, all of this is done once more.
        let done = std::fs::remove_file(&journal).map_err(cannot("delete", &journal));
        if let Err(error) = done.and_then(|()| remove_folder(&exchange)) {
            log::warn!("{error}");
        }
        Ok(())
    }

    /// Where a file of [`Replacing`] is before, where the one that it replaces goes, and its place.
    fn exchanged(&self, name: &str) -> Result<(PathBuf, PathBuf, PathBuf), RecorderError> {
        let all = self.folder.join(EXCHANGE);
        let find = |folder: &Path| {
            inside(folder, name).ok_or_else(|| RecorderError::BadFile {
                file: all.join(REPLACING_FILE),
                problem: format!("it names {name:?}"),
            })
        };
        Ok((
            find(&all.join("new"))?,
            find(&all.join("old"))?,
            find(&self.folder)?,
        ))
    }

    /// Undoes [`Self::exchange`], however far it came.
    fn put_back(&self, replacing: &Replacing, manifest: &Manifest) -> Result<(), RecorderError> {
        for name in &replacing.files {
            let (new, _, place) = self.exchanged(name)?;
            if !new.exists() && place.exists() {
                rename(&place, &new)?;
            }
        }
        for name in replacing.files.iter().chain(&replacing.remove) {
            let (_, old, place) = self.exchanged(name)?;
            if old.exists() {
                rename(&old, &place)?;
            }
        }
        manifest.save(&self.folder)
    }

    /// The versions that are on the disk, with what their folders say about them.
    fn found_versions(&self) -> Vec<(u32, PathBuf)> {
        let entries = std::fs::read_dir(self.folder.join(VERSIONS_FOLDER));
        let entries = entries.into_iter().flatten().flatten();
        let found = entries.filter_map(|entry| {
            let name = entry.file_name();
            let number = name.to_str()?.strip_prefix('v')?.parse().ok()?;
            Some((number, entry.path()))
        });
        found.collect()
    }

    /// Finishes or clears away what was interrupted, and finds versions that are not in the list. Returns what
    /// the file holds then, or `None` if the recording is being saved.
    fn recover(&self) -> Result<Option<EditsFile>, RecorderError> {
        // Held to the end, so that nobody begins to save meanwhile.
        let saving = SAVING.lock();
        if saving.contains(&self.folder) {
            return Ok(None);
        }
        let _turn = EDITS.lock();
        // It may have been changed since it was read.
        let mut edits = self.edits_now()?;
        let mut has_changed = false;
        let exchange = self.folder.join(EXCHANGE);
        match fs::load_json(exchange.join(REPLACING_FILE)) {
            Ok(replacing) => {
                self.exchange(&mut edits, &replacing)?;
                has_changed = true;
            }
            Err(error) if error.is_not_found() => remove_folder(&exchange)?,
            Err(error) => return Err(error.into()),
        }

        let entries = std::fs::read_dir(self.folder.join(VERSIONS_FOLDER));
        for entry in entries.into_iter().flatten().flatten() {
            let (name, path) = (entry.file_name(), entry.path());
            let Some(name) = name.to_str().and_then(|name| name.strip_prefix('.')) else {
                continue;
            };
            let of = name.strip_prefix('v').and_then(|name| name.split_once('.'));
            let of = of.and_then(|(number, why)| Some((number.parse::<u32>().ok()?, why)));
            match of {
                Some((number, "old")) => {
                    let place = self.folder.join(VERSIONS_FOLDER).join(format!("v{number}"));
                    if !place.exists() {
                        rename(&path, &place)?;
                    }
                }
                Some((number, "deleted")) => {
                    has_changed |= edits.forget(number);
                }
                Some((_, "new")) => {}
                _ if format!(".{name}") == NEW_VERSION => {}
                // Not ours.
                _ => continue,
            }
            remove_folder(&path)?;
        }
        for (number, folder) in self.found_versions() {
            has_changed |= Self::relist(&mut edits, number, &folder);
        }
        edits.versions.sort_by_key(|version| version.number);
        if has_changed {
            self.write_edits(&edits)?;
        }
        Ok(Some(edits))
    }

    /// Corrects what the list says about a version that is there. True if something changed.
    fn relist(edits: &mut EditsFile, number: u32, folder: &Path) -> bool {
        let record: Option<Version> = fs::load_json(folder.join(RECORD_FILE)).ok();
        let known = edits
            .versions
            .iter_mut()
            .find(|version| version.number == number);
        let new = match (known, record) {
            // Its files were replaced, and the program ended before that was written down.
            (Some(known), Some(record)) if record.created_unix_ms > known.created_unix_ms => {
                let name = known.name.take();
                *known = Version {
                    number,
                    name,
                    folder: known.folder.clone(),
                    ..record
                };
                return true;
            }
            (Some(_), _) => return false,
            (None, Some(record)) => record,
            (None, None) => {
                let Ok(manifest) = fs::load_json::<Manifest>(folder.join(VERSION_FILE)) else {
                    return false;
                };
                Version {
                    number,
                    name: None,
                    folder: String::new(),
                    created_unix_ms: manifest.created_unix_ms,
                    bytes: manifest.tracks.iter().map(|track| track.bytes).sum(),
                    duration_ms: manifest.duration_ms,
                    edit: None,
                }
            }
        };
        edits.versions.push(Version {
            number,
            folder: format!("{VERSIONS_FOLDER}/v{number}"),
            ..new
        });
        edits.next_version = edits.next_version.max(number + 1);
        true
    }
}

/// While this is there, the recording in this folder is saved.
#[derive(Debug)]
pub(super) struct Saving(PathBuf);

impl Drop for Saving {
    fn drop(&mut self) {
        let mut saving = SAVING.lock();
        if let Some(at) = saving.iter().position(|folder| *folder == self.0) {
            saving.swap_remove(at);
        }
    }
}

/// A folder for files that are made. What is still in it when this is dropped is deleted, unless files of the
/// recording may be among it.
#[derive(Debug)]
pub(super) struct Stage {
    pub folder: PathBuf,
    /// What is deleted: it, or the folder around it.
    root: PathBuf,
}

impl Stage {
    fn new(folder: PathBuf, root: PathBuf) -> Result<Self, RecorderError> {
        let journal = root.join(REPLACING_FILE);
        if journal.exists() {
            return Err(RecorderError::BadFile {
                file: journal,
                problem: "an earlier change was not completed".to_owned(),
            });
        }
        remove_folder(&root)?;
        let stage = Self { folder, root };
        std::fs::create_dir_all(&stage.folder).map_err(cannot("make", &stage.folder))?;
        Ok(stage)
    }

    /// One in a folder of the user. What has this name there already is not touched, and then this fails.
    pub fn at(folder: PathBuf) -> Result<Self, RecorderError> {
        std::fs::create_dir(&folder).map_err(cannot("make", &folder))?;
        Ok(Self {
            root: folder.clone(),
            folder,
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.root.join(REPLACING_FILE).exists() {
            return;
        }
        if let Err(error) = remove_folder(&self.root) {
            log::warn!("{error}");
        }
        // The folder for versions, if there is none. It fails while there is something in it.
        if let Some(parent) = self.root.parent()
            && parent
                .file_name()
                .is_some_and(|name| name == VERSIONS_FOLDER)
        {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

fn cannot(what: &str, path: &Path) -> impl FnOnce(std::io::Error) -> RecorderError {
    RecorderError::io(format!("cannot {what} {}", path.display()))
}

/// Something that goes back after an error, which is the one to be told.
fn undo(result: Result<(), RecorderError>) {
    if let Err(error) = result {
        log::error!("{error}");
    }
}

/// Moves a file or folder, over a file if there is one, and makes the folders above its new place.
pub(super) fn rename(from: &Path, to: &Path) -> Result<(), RecorderError> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder).map_err(cannot("make", folder))?;
    }
    std::fs::rename(from, to).map_err(cannot("replace", to))
}

/// Deletes a folder with everything in it, if it is there.
fn remove_folder(folder: &Path) -> Result<(), RecorderError> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(cannot("delete", folder)(error))
        }
        _ => Ok(()),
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
        let newer = r#"{"schema": 3, "draft": "in a new way"}"#;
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
        let error = store.delete_version(2).unwrap_err();
        assert!(matches!(error, RecorderError::NotKept), "{error}");
    }

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn text(path: PathBuf) -> String {
        std::fs::read_to_string(&path).unwrap_or_else(|_| "nothing".to_owned())
    }

    fn manifest(length: u64) -> Manifest {
        let text = format!(
            r#"{{"kind": "recording", "call_type": "server", "date": "", "created_unix_ms": 0,
            "duration_ms": {length}, "full_audio": null, "tracks": []}}"#
        );
        serde_json::from_str(&text).unwrap()
    }

    /// A version as it is saved, with a file whose contents are `what`.
    fn save(store: &TakeStore, what: &str) -> u32 {
        let stage = store.stage_version(None).unwrap();
        write(stage.folder.join("a.mkv"), what);
        fs::save_json(stage.folder.join(VERSION_FILE), &manifest(5)).unwrap();
        store.add_version(&stage, version(0)).unwrap()
    }

    fn numbers(edits: &EditsFile) -> Vec<u32> {
        edits
            .versions
            .iter()
            .map(|version| version.number)
            .collect()
    }

    fn entries(folder: PathBuf) -> usize {
        std::fs::read_dir(folder).map_or(0, Iterator::count)
    }

    #[test]
    fn numbers_count_up_and_are_not_used_twice() {
        let dir = tempfile::tempdir().unwrap();
        let versions = dir.path().join(VERSIONS_FOLDER);
        let store = TakeStore::open(dir.path(), false).store;
        assert_eq!([save(&store, "two"), save(&store, "three")], [2, 3]);
        let edits = store.delete_version(3).unwrap().unwrap();
        // It was being edited, as what was saved last.
        assert_eq!((numbers(&edits), edits.base), (vec![2], None));
        assert_eq!(save(&store, "four"), 4);
        assert_eq!(entries(versions.clone()), 2);
        assert_eq!(text(versions.join("v4/a.mkv")), "four");
        let error = store.delete_version(3).unwrap_err();
        assert!(matches!(error, RecorderError::UnknownVersion(3)), "{error}");

        // Going on with one of them.
        let begin = |edits: &mut EditsFile| edits.draft.start_ms = 77;
        store.update_edits(begin).unwrap();
        let edits = store.edit_version(Some(2)).unwrap().unwrap();
        assert_eq!((edits.base, edits.draft.start_ms), (Some(2), 0));
        assert_eq!(store.edit_version(Some(9)).unwrap(), None);
        store.update_edits(begin).unwrap();
        // The draft is not that of the version any more.
        save(&store, "five");
        let edits = store.edit_version(None).unwrap().unwrap();
        assert_eq!((edits.base, edits.draft), (None, Edit::default()));

        // What a version was made with goes with it, and does not become a change to the recording. What was changed
        // since then stays.
        store
            .update_edits(|edits| edits.draft.start_ms = 0)
            .unwrap();
        let mut made = version(0);
        made.edit = Some(Edit {
            start_ms: 3,
            ..Edit::default()
        });
        for later in [3, 8] {
            store
                .update_edits(|edits| edits.draft.start_ms = 3)
                .unwrap();
            let stage = store.stage_version(None).unwrap();
            let number = store.add_version(&stage, made.clone()).unwrap();
            let change = |edits: &mut EditsFile| {
                assert_eq!(edits.base, Some(number));
                edits.draft.start_ms = later;
            };
            store.update_edits(change).unwrap();
            let edits = store.delete_version(number).unwrap().unwrap();
            let left = if later == 3 { 0 } else { later };
            assert_eq!((edits.base, edits.draft.start_ms), (None, left));
        }

        for number in [2, 4, 5] {
            store.delete_version(number).unwrap();
        }
        assert!(!versions.exists());
        assert_eq!(save(&store, "eight"), 8);
    }

    #[test]
    fn versions_are_found_again_without_their_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = TakeStore::open(dir.path(), false).store;
        save(&store, "two");
        save(&store, "three");
        let v3 = dir.path().join("versions/v3");
        std::fs::remove_file(v3.join(RECORD_FILE)).unwrap();
        std::fs::write(dir.path().join(EDITS_FILE), "{ not at all").unwrap();
        let opened = TakeStore::open(dir.path(), false);
        assert_eq!(opened.set_aside.len(), 1);
        assert_eq!(text(opened.set_aside[0].kept.clone()), "{ not at all");
        assert_eq!(
            (numbers(&opened.edits), opened.edits.next_version),
            (vec![2, 3], 4)
        );
        // Its record had the changes, and that of the other is gone.
        let edits: Vec<_> = opened
            .edits
            .versions
            .iter()
            .map(|v| v.edit.is_some())
            .collect();
        assert_eq!(edits, [true, false]);
        let (folder, manifest) = opened.store.version(&opened.edits.versions[1]).unwrap();
        assert_eq!((folder, manifest.duration_ms), (v3, 5));
        // They are in the list again, and that is all.
        let again = TakeStore::open(dir.path(), false);
        assert_eq!(again.edits, opened.edits);
        assert_eq!(save(&again.store, "four"), 4);

        // Nobody can lead out of the folder.
        let mut outside = opened.edits.versions[0].clone();
        for folder in ["..", "../x", "versions/../..", "/tmp", "versions", "a/b"] {
            folder.clone_into(&mut outside.folder);
            assert!(opened.store.version(&outside).is_err(), "{folder}");
        }
    }

    #[test]
    fn a_version_that_was_being_changed_is_the_old_or_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let versions = dir.path().join(VERSIONS_FOLDER);
        let store = TakeStore::open(dir.path(), false).store;
        save(&store, "old");
        store.rename_version(2, Some("Mine".into())).unwrap();
        let mut newer = Version {
            created_unix_ms: 2,
            bytes: 50,
            ..version(2)
        };

        // It ended before the new one was in its place: once before the old one moved, and once after.
        for has_moved in [false, true] {
            write(versions.join(".v2.new/a.mkv"), "new");
            write(versions.join(".new/a.mkv"), "a third");
            if has_moved {
                rename(&versions.join("v2"), &versions.join(".v2.old")).unwrap();
            }
            let opened = TakeStore::open(dir.path(), false);
            assert_eq!(opened.edits.versions[0].bytes, 2);
            assert_eq!(text(versions.join("v2/a.mkv")), "old");
            assert_eq!(entries(versions.clone()), 1);
        }
        // And after that, before it was written down.
        rename(&versions.join("v2"), &versions.join(".v2.old")).unwrap();
        write(versions.join("v2/a.mkv"), "new");
        fs::save_json(versions.join("v2").join(RECORD_FILE), &newer).unwrap();
        let opened = TakeStore::open(dir.path(), false);
        let found = &opened.edits.versions[0];
        assert_eq!((found.bytes, found.title().as_str()), (50, "Mine"));
        assert_eq!(text(versions.join("v2/a.mkv")), "new");
        assert_eq!(entries(versions.clone()), 1);

        // The same without an interruption.
        let stage = store.stage_version(Some(2)).unwrap();
        write(stage.folder.join("a.mkv"), "newest");
        newer.created_unix_ms = 3;
        store.replace_version(&stage, newer).unwrap();
        drop(stage);
        assert_eq!(text(versions.join("v2/a.mkv")), "newest");
        assert_eq!(entries(versions.clone()), 1);
        let opened = TakeStore::open(dir.path(), false);
        assert_eq!(opened.edits.versions[0].title(), "Mine");

        // While it was deleted.
        rename(&versions.join("v2"), &versions.join(".v2.deleted")).unwrap();
        let opened = TakeStore::open(dir.path(), false);
        assert_eq!(numbers(&opened.edits), [0; 0]);
        assert_eq!(entries(versions), 0);
    }

    #[test]
    fn a_stage_is_left_alone_while_it_is_filled() {
        let dir = tempfile::tempdir().unwrap();
        let store = TakeStore::open(dir.path(), false).store;
        let saving = store.begin_saving();
        let stage = store.stage_version(None).unwrap();
        TakeStore::open(dir.path(), false);
        assert!(stage.folder.exists());
        drop(saving);
        TakeStore::open(dir.path(), false);
        assert!(!stage.folder.exists());
    }

    /// However far the exchange of the files came when the program ended, opening the recording finishes it.
    #[test]
    fn a_recording_that_was_being_replaced_is_finished() {
        let names = ["Screen/a.mkv", "Screen 2/b.mkv", "new name.mkv"];
        for steps in 0..=8 {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path();
            for name in [
                "Screen/a.mkv",
                "Screen 2/b.mkv",
                "Music/c.flac",
                "Mic/d.flac",
            ] {
                write(folder.join(name), "old");
            }
            manifest(10).save(folder).unwrap();
            let store = TakeStore::open(folder, false).store;
            save(&store, "a version");
            store
                .update_edits(|edits| edits.draft.start_ms = 9)
                .unwrap();
            let stage = store.stage_recording().unwrap();
            for name in names {
                write(stage.folder.join(name), "new");
            }
            let replacing = Replacing {
                files: names.map(String::from).into(),
                remove: vec!["Music/c.flac".into()],
                manifest: manifest(5),
            };
            fs::save_json(stage.root.join(REPLACING_FILE), &replacing).unwrap();
            let old = |name: &str| (folder.join(name), stage.root.join("old").join(name));
            let new = |name: &str| (stage.folder.join(name), folder.join(name));
            let moves = [
                old(names[0]),
                new(names[0]),
                old(names[1]),
                new(names[1]),
                new(names[2]),
                old("Music/c.flac"),
            ];
            for (from, to) in moves.iter().take(steps) {
                rename(from, to).unwrap();
            }
            if steps >= 7 {
                manifest(5).save(folder).unwrap();
            }
            if steps >= 8 {
                // Everything was done but for clearing up.
                let done = |edits: &mut EditsFile| {
                    edits.draft = Edit::default();
                    edits.replaced = 1;
                };
                store.update_edits(done).unwrap();
            }
            // The files of the recording are safe there, however this ends.
            let root = stage.root.clone();
            drop(stage);
            assert!(root.exists());
            assert!(store.stage_recording().is_err());

            let opened = TakeStore::open(folder, false);
            assert!(
                opened.was_completed && opened.problems.is_empty(),
                "{steps}"
            );
            for name in names {
                assert_eq!(text(folder.join(name)), "new", "{name} after {steps}");
            }
            assert_eq!(text(folder.join("Mic/d.flac")), "old");
            assert!(!folder.join("Music").exists() && !root.exists());
            assert_eq!(Manifest::load(folder).unwrap().duration_ms, 5);
            assert_eq!(opened.edits.draft, Edit::default());
            assert_eq!(opened.edits.versions[0].edit, None);
            assert_eq!(text(folder.join("versions/v2/a.mkv")), "a version");
            // Whoever opened it before cannot write changes to files that are gone.
            assert_eq!(
                store
                    .update_edits(|edits| edits.draft.start_ms = 9)
                    .unwrap(),
                None
            );
            assert!(!store.is_current().unwrap() && opened.store.is_current().unwrap());
            let again = TakeStore::open(folder, false);
            assert!(!again.was_completed);
            assert_eq!(again.edits, opened.edits);
        }
    }
}
