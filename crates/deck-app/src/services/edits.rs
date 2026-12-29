//! What the viewer does with files: into the trash and back, other names, and what is kept about edited ones.
//!
//! Everything here blocks. The names of files are never logged.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceId, lock};
use super::{Lifecycle, PlaybackError};
use deck_core::paths::Paths;
use deck_core::serde_json::Value;
use deck_media::edit::{Part, PictureEdit, render};
use deck_media::save::{
    NewFile, Replaced, Replacing, SaveError, note_replaced, save_elsewhere, save_elsewhere_or_keep,
    save_version, unnote_replaced, write_beside,
};
use deck_media::store::real_path;
use deck_media::trash::{NoTrash, Trash, TrashError, Trashed};
use deck_media::write::{Format, Keep, Original, Output, QUALITY, check, encode};
use deck_media::{ContentId, EditDoc, EditStore, FileEdit, FileVersion, StoreError, names};
use deck_recorder::MANIFEST_FILE;
use deck_recorder::takes::{VERSION_FILE, VERSIONS_FOLDER, inside};
use std::collections::HashMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// How long quitting waits for a file that is being written. A large picture takes a few seconds.
const STOP_LIMIT: Duration = Duration::from_secs(60);
/// How far above a file its recording can be: "versions/v2/Screen/stream.mkv".
const DEEPEST: usize = 6;
/// How long a program may still have a file open that it was told to close. Only Windows minds that.
const CLOSES: Duration = Duration::from_secs(2);

struct Inner {
    store: EditStore,
    trash: Mutex<Arc<dyn Trash>>,
    /// How many files are being written, moved or renamed.
    busy: Mutex<usize>,
    done: Condvar,
    /// The last turn in which something was written about what is changed and not saved.
    drafts: Mutex<HashMap<PathBuf, u64>>,
    turns: AtomicU64,
}

/// Changes to the files of the user. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Edits(Arc<Inner>);

/// Something is done to a file for as long as this is there. The application does not end meanwhile.
pub struct Busy(Arc<Inner>);

impl Drop for Busy {
    fn drop(&mut self) {
        *lock(&self.0.busy) -= 1;
        self.0.done.notify_all();
    }
}

/// What is known about a file that is shown.
#[derive(Debug, Clone, Default)]
pub struct Known {
    /// The folder of the recording that it belongs to.
    pub recording: Option<PathBuf>,
    /// What is kept about it, or about the original that it is a version of.
    pub doc: Option<EditDoc>,
    /// Its number, if it is a version.
    pub version: Option<u32>,
    /// A newer version of the application has edited it. This one keeps its hands off.
    pub is_newer: bool,
    /// Something about it is changed and not saved.
    pub has_draft: bool,
    /// The versions that are there, the newest one first and the original last. None if there is only that.
    pub versions: Vec<KnownVersion>,
}

/// One of the versions of a file, or the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownVersion {
    /// Its number. `None` for the original.
    pub number: Option<u32>,
    /// Where it is.
    pub file: PathBuf,
    /// When it was saved, in milliseconds since 1970.
    pub saved_unix_ms: u64,
    /// How long it is.
    pub bytes: u64,
}

/// What an edit of a file is about.
#[derive(Debug, Clone)]
pub struct EditTarget {
    /// The file with the pixels that the edits count from.
    pub original: PathBuf,
    /// The version whose edits it begins with.
    pub version: Option<u32>,
    /// What is kept about the original.
    pub doc: Option<EditDoc>,
}

/// Where a changed picture goes.
#[derive(Debug, Clone)]
pub enum SaveTo {
    /// Beside the original, with the next number.
    Version,
    /// Over the original, or over the version that the edit began with.
    InPlace,
    /// Where the user wants it.
    Elsewhere {
        /// The file, which may be there.
        file: PathBuf,
        /// What it is to be like.
        output: Output,
    },
}

/// A changed picture to be saved.
#[derive(Clone)]
pub struct SaveJob {
    /// The file with the original pixels. `None` for a picture that is in no file, which can only go
    /// [elsewhere](SaveTo::Elsewhere). Nothing is kept about that one.
    pub original: Option<PathBuf>,
    /// What was read from it.
    pub source: Arc<Original>,
    /// What is changed.
    pub edit: PictureEdit,
    /// The version that the edit began with.
    pub base: Option<u32>,
    /// Where it goes.
    pub to: SaveTo,
    /// From [`Edits::take_turn`], when it was asked for.
    pub turn: u64,
    /// The user has agreed that a file that another program has changed is replaced.
    pub may_replace_changed: bool,
    /// The user has agreed that the old file is gone for good.
    pub may_lose: bool,
}

/// A file that was saved.
#[derive(Debug, Clone)]
pub struct Saved {
    /// Where it is.
    pub file: PathBuf,
    /// The name of its format.
    pub format: &'static str,
    /// Its number, if it is a new version.
    pub number: Option<u32>,
    /// What it replaced.
    pub replaced: Option<Undo>,
    /// Whether that was the file that is edited, so that the edits are in its pixels now.
    pub is_in_place: bool,
    /// Why the application does not know about it next time.
    pub problem: Option<String>,
    /// What could not be read of the original, and so is missing.
    pub damage: Option<String>,
    /// It has no cover, although the original has one and the format could.
    pub has_lost_cover: bool,
}

impl Saved {
    fn new(file: PathBuf, format: &'static str) -> Self {
        Self {
            file,
            format,
            number: None,
            replaced: None,
            is_in_place: false,
            problem: None,
            damage: None,
            has_lost_cover: false,
        }
    }
}

/// The way back after a file was replaced.
#[derive(Debug, Clone)]
pub struct Undo {
    /// The files.
    pub replaced: Replaced,
    /// What was known about it.
    pub before: Option<EditDoc>,
}

/// Why a file was not saved.
#[derive(Debug, thiserror::Error)]
pub enum NotSaved {
    /// The file could not be written or put in its place.
    #[error("{0}")]
    Save(#[from] SaveError),
    /// The format cannot have it.
    #[error("{0}")]
    Encode(#[from] image::ImageError),
    /// The file that is to be replaced is one of a recording.
    #[error("this file belongs to a recording")]
    OfRecording,
    /// The file has more pictures than the one that is edited.
    #[error("the file has {0} pages, and only the first one would be left")]
    Pages(u32),
    /// The version that is to be replaced is not known any more.
    #[error("the version is not there any more")]
    Gone,
    /// Something of the file cannot be read. To replace it would lose more than is lost already.
    #[error("the file is damaged, and only a copy of what is left can be saved")]
    Damaged,
    /// The film or the song could not be written.
    #[error("{0}")]
    Clip(#[from] PlaybackError),
}

impl Edits {
    pub(super) fn new(paths: &Paths, diagnostics: &Diagnostics) -> Self {
        let diagnostics = diagnostics.clone();
        let store = EditStore::new(paths.data_dir.join("media/edits"), move |aside| {
            let lost = "The changes to a picture that were not saved are gone";
            diagnostics.report(Diagnostic::set_aside(ServiceId::Files, &aside, lost));
        });
        Self(Arc::new(Inner {
            store,
            trash: Mutex::new(Arc::new(NoTrash)),
            busy: Mutex::default(),
            done: Condvar::new(),
            drafts: Mutex::default(),
            turns: AtomicU64::new(0),
        }))
    }

    pub(super) fn start(&self, trash: Option<Arc<dyn Trash>>, lifecycle: &Lifecycle) {
        if let Some(trash) = trash {
            *lock(&self.0.trash) = trash;
        }
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Files, STOP_LIMIT, move || {
            if !this.finish(STOP_LIMIT) {
                log::warn!("a file was still being written when the application quit");
            }
        });
    }

    /// The trash of the system.
    pub fn trash(&self) -> Arc<dyn Trash> {
        lock(&self.0.trash).clone()
    }

    /// What is kept about edited files.
    pub fn store(&self) -> &EditStore {
        &self.0.store
    }

    /// Keeps the application from ending until the result is dropped.
    pub fn begin(&self) -> Busy {
        *lock(&self.0.busy) += 1;
        Busy(self.0.clone())
    }

    /// Waits until nothing is done to any file. False if that takes longer.
    pub fn finish(&self, limit: Duration) -> bool {
        let busy = lock(&self.0.busy);
        let waited = (self.0.done).wait_timeout_while(busy, limit, |busy| *busy > 0);
        *waited.unwrap_or_else(PoisonError::into_inner).0 == 0
    }

    /// Moves a file into the trash.
    pub fn trash_file(&self, file: &Path) -> Result<Trashed, TrashError> {
        let trash = self.trash();
        let since = Instant::now();
        loop {
            match trash.put(file) {
                Err(TrashError::Io(_)) if cfg!(windows) && since.elapsed() < CLOSES => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                done => return done,
            }
        }
    }

    /// Gives a file another name in its folder, and returns where it is then.
    pub fn rename(&self, file: &Path, name: &str) -> Result<PathBuf, RenameError> {
        let to = names::renamed(file, name)?;
        if to == file {
            return Ok(to);
        }
        // A link is renamed itself, and nothing is known about it.
        let is_link = file.symlink_metadata()?.is_symlink();
        let from = real_path(file)?;
        deck_core::fs::place_new(file, &to).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => RenameError::Taken,
            _ => RenameError::Io(error),
        })?;
        let noted = real_path(&to).map_err(StoreError::File);
        let noted = noted.and_then(|now| match is_link {
            true => Ok(()),
            false => self.0.store.renamed(&from, &now),
        });
        if let Err(error) = noted {
            log::warn!("what was changed about a renamed file is not kept: {error}");
        }
        Ok(to)
    }

    /// What there is to know about a file besides what is in it.
    pub fn look_up(&self, file: &Path) -> Known {
        let recording = recording_of(file);
        let mut known = Known {
            recording,
            ..Known::default()
        };
        let Ok(file) = real_path(file) else {
            return known;
        };
        let owner = self.0.store.owner_of(&file);
        match owner {
            Ok(Some((doc, number))) => {
                known.versions = versions_of(&doc);
                known.has_draft = match doc.version(number).map(|it| &it.edit) {
                    Some(Some(_)) => doc.base == Some(number) && doc.draft.is_some(),
                    // It is edited as a file of its own then.
                    _ => (self.0.store.get(&file).ok().flatten())
                        .is_some_and(|doc| doc.draft.is_some()),
                };
                known.doc = Some(doc);
                known.version = Some(number);
                return known;
            }
            Ok(None) => {}
            Err(error) => known.is_newer = matches!(error, StoreError::Newer),
        }
        match self.0.store.get(&file) {
            Ok(Some(doc)) => {
                known.versions = versions_of(&doc);
                known.has_draft = doc.draft.is_some();
                known.doc = Some(doc);
            }
            Ok(None) => {}
            Err(StoreError::Newer) => known.is_newer = true,
            Err(error) => log::warn!("what is known about a file cannot be read: {error}"),
        }
        known
    }

    // Editing

    /// What an edit of this file is about: the original, if the file is a version whose edits still count from it.
    /// Otherwise the file is an original itself.
    pub fn target_of(&self, file: &Path) -> Result<EditTarget, StoreError> {
        let file = real_path(file).map_err(StoreError::File)?;
        if let Some((doc, number)) = self.0.store.owner_of(&file)? {
            let has_edit = doc.version(number).is_some_and(|it| it.edit.is_some());
            if has_edit && doc.content.is_still(&doc.path.0).unwrap_or(false) {
                return Ok(EditTarget {
                    original: doc.path.0.clone(),
                    version: Some(number),
                    doc: Some(doc),
                });
            }
        }
        Ok(EditTarget {
            doc: self.0.store.get(&file)?,
            original: file,
            version: None,
        })
    }

    /// The place of something that is about to be written among everything else about the same file. What is asked for
    /// later counts, whichever thread is faster.
    pub fn take_turn(&self) -> u64 {
        self.0.turns.fetch_add(1, Ordering::Relaxed)
    }

    /// Keeps what is changed and not saved.
    pub fn keep_draft(
        &self,
        turn: u64,
        original: &Path,
        content: &ContentId,
        base: Option<u32>,
        edit: impl Into<FileEdit>,
    ) -> Result<(), StoreError> {
        let mut last = lock(&self.0.drafts);
        if last.get(original).is_some_and(|last| *last > turn) {
            return Ok(());
        }
        last.insert(original.to_owned(), turn);
        let edit = edit.into();
        (self.0.store).update(original, |doc| doc.set_draft(content, base, &edit))?;
        Ok(())
    }

    /// Makes the changed picture and saves it. Whatever goes wrong, no file is lost.
    pub fn save(&self, job: &SaveJob) -> Result<Saved, NotSaved> {
        let source = &job.source;
        let Some(original) = &job.original else {
            return self.save_from_memory(job);
        };
        let usual = |format| Output {
            format,
            quality: QUALITY,
            keep: Keep::All,
        };
        let edit = FileEdit::Picture(job.edit.clone());
        // If it is not kept, saving says so later.
        let _ = self.keep_draft(job.turn, original, &source.content, job.base, edit.clone());
        let (output, place) = match &job.to {
            SaveTo::Version => {
                let output = usual(source.format());
                let new = self.make(job, original, output)?;
                let ending = ending(original, output.format);
                return self.put_version(
                    new,
                    (original, &source.content),
                    (&ending, output.format.name()),
                    &edit,
                );
            }
            SaveTo::InPlace => {
                let place = self.place_over(original, job.base)?;
                let format = match place.over.as_ref().map(|over| &over.0) {
                    Some(Some(_)) => Format::by_name(&place.file),
                    _ => source.notes.format,
                };
                (usual(format.unwrap_or(source.format())), place)
            }
            SaveTo::Elsewhere { file, output } => (*output, self.place_at(original, file)?),
        };
        if place.is_original() && source.notes.pages > 1 {
            return Err(NotSaved::Pages(source.notes.pages));
        }
        let new = self.make(job, &place.file, output)?;
        let about = (original.as_path(), &source.content);
        let may = (job.may_replace_changed, job.may_lose);
        self.put(new, place, about, &edit, may, output.format.name())
            .map_err(|(error, _)| error)
    }

    /// Gives a finished file the next number beside the original, which has this content. `format` is the ending and the
    /// name of what it is.
    pub(super) fn put_version(
        &self,
        new: NewFile,
        (original, content): (&Path, &ContentId),
        (ending, format): (&str, &'static str),
        edit: &FileEdit,
    ) -> Result<Saved, NotSaved> {
        let saved = save_version(&self.0.store, original, content, new, ending, edit)?;
        Ok(Saved {
            number: Some(saved.number),
            problem: saved.doc.err().map(|error| error.to_string()),
            ..Saved::new(saved.file, format)
        })
    }

    /// The place of the original, or of this version of it.
    pub(super) fn place_over(
        &self,
        original: &Path,
        version: Option<u32>,
    ) -> Result<Place, NotSaved> {
        let over = Over::of(&self.0.store, original, version)?;
        Place {
            file: over.file(original),
            over: Some(over),
        }
        .checked()
    }

    /// The place that the user has chosen, which may be that of the original or of one of its versions.
    pub(super) fn place_at(&self, original: &Path, file: &Path) -> Result<Place, NotSaved> {
        let store = &self.0.store;
        // The file itself, or one of its versions, however it was chosen.
        let real = real_path(file).map_err(SaveError::Io)?;
        // One that is gone cannot be replaced, only written anew.
        let is_there = real.exists();
        let version = match real == *original {
            true => Some(None),
            false => (store.owner_of(&real).ok().flatten())
                .filter(|(doc, _)| doc.path.0 == *original)
                .map(|(_, number)| Some(number)),
        };
        let version = version.filter(|_| is_there);
        let over = version.map(|version| Over::of(store, original, version));
        Place {
            file: file.to_owned(),
            over: over.transpose()?,
        }
        .checked()
    }

    /// Puts a finished file there. If that is refused before anything has changed, it comes back. `may` says whether the
    /// user has agreed that a file that another program has changed is replaced, and that the old one is gone for good.
    pub(super) fn put(
        &self,
        new: NewFile,
        place: Place,
        (original, content): (&Path, &ContentId),
        edit: &FileEdit,
        (may_replace_changed, may_lose): (bool, bool),
        format: &'static str,
    ) -> Result<Saved, (NotSaved, Option<NewFile>)> {
        let Place { file, over } = place;
        let trash = self.trash();
        let mut saved = Saved {
            is_in_place: over.is_some(),
            ..Saved::new(file.clone(), format)
        };
        let refused = |(error, new): (SaveError, _)| (NotSaved::from(error), new);
        let Some(over) = over else {
            let replaced = save_elsewhere_or_keep(new, &file, Some(original), &*trash, may_lose);
            saved.replaced = replaced.map_err(refused)?.map(|replaced| Undo {
                replaced,
                before: None,
            });
            return Ok(saved);
        };
        let expected = match &over.0 {
            Some(version) => &version.content,
            None => content,
        };
        let replacing = Replacing {
            target: &file,
            expected: (!may_replace_changed).then_some(expected),
            trash: &*trash,
            may_lose,
        };
        let replaced = replacing.with_or_keep(new).map_err(refused)?;
        let number = over.0.map(|version| version.number);
        let noted = note_replaced(&self.0.store, original, number, &replaced.content, edit);
        let before = match noted {
            Ok(before) => Some(before),
            Err(error) => {
                saved.problem = Some(error.to_string());
                None
            }
        };
        saved.replaced = Some(Undo { replaced, before });
        Ok(saved)
    }

    fn save_from_memory(&self, job: &SaveJob) -> Result<Saved, NotSaved> {
        let SaveTo::Elsewhere { file, output } = &job.to else {
            return Err(NotSaved::Gone);
        };
        if recording_of(file).is_some() {
            return Err(NotSaved::OfRecording);
        }
        let new = self.make(job, file, *output)?;
        let replaced = save_elsewhere(new, file, None, &*self.trash(), job.may_lose)?;
        Ok(Saved {
            replaced: replaced.map(|replaced| Undo {
                replaced,
                before: None,
            }),
            ..Saved::new(file.clone(), output.format.name())
        })
    }

    /// Writes the changed picture beside where it goes.
    fn make(&self, job: &SaveJob, target: &Path, output: Output) -> Result<NewFile, NotSaved> {
        let source = &job.source;
        let whole = source.pixels.dimensions();
        let pixels = render(&source.pixels, whole, &job.edit, Part::Result);
        let size = pixels.dimensions();
        let data = encode(pixels, &source.notes, output)?;
        let write = |file: &mut std::fs::File| file.write_all(&data);
        Ok(write_beside(target, write, |file| check(file, size))?)
    }

    /// Brings back a file that was replaced, and what was known about it. If another program has
    /// [changed](SaveError::Changed) the new one, that needs `anyway`.
    pub fn undo_replaced(&self, undo: &Undo, anyway: bool) -> Result<(), SaveError> {
        undo.replaced.undo(&*self.trash(), anyway)?;
        if let Some(before) = &undo.before
            && let Err(error) = unnote_replaced(&self.0.store, before)
        {
            log::warn!("what was changed about a file did not come back with it: {error}");
        }
        Ok(())
    }
}

/// Where a changed file goes.
pub(super) struct Place {
    pub file: PathBuf,
    /// What is replaced there of what is edited.
    over: Option<Over>,
}

impl Place {
    fn checked(self) -> Result<Self, NotSaved> {
        match recording_of(&self.file) {
            Some(_) => Err(NotSaved::OfRecording),
            None => Ok(self),
        }
    }

    pub fn is_original(&self) -> bool {
        self.over.as_ref().is_some_and(|over| over.0.is_none())
    }
}

/// The version that is replaced, or `None` for the original.
struct Over(Option<FileVersion>);

impl Over {
    fn of(store: &EditStore, original: &Path, number: Option<u32>) -> Result<Self, NotSaved> {
        let Some(number) = number else {
            return Ok(Self(None));
        };
        let doc = store.get(original).ok().flatten();
        let version = doc.and_then(|doc| doc.version(number).cloned());
        Ok(Self(Some(version.ok_or(NotSaved::Gone)?)))
    }

    fn file(&self, original: &Path) -> PathBuf {
        let version = self.0.as_ref();
        version.map_or_else(|| original.to_owned(), |version| version.path.0.clone())
    }
}

/// The ending of a version: that of the original, if it is one of the format.
fn ending(original: &Path, format: Format) -> String {
    let own = original.extension().and_then(|ending| ending.to_str());
    match own {
        Some(own) if Format::by_name(original) == Some(format) => own.to_owned(),
        _ => format.ending().to_owned(),
    }
}

/// Those that are there and that nobody else has changed.
fn versions_of(doc: &EditDoc) -> Vec<KnownVersion> {
    let of_version = |version: &FileVersion| {
        let file = &version.path.0;
        let is_it = version.content.is_still(file).unwrap_or(false);
        is_it.then(|| KnownVersion {
            number: Some(version.number),
            file: file.clone(),
            saved_unix_ms: version.created_unix_ms,
            bytes: version.content.bytes,
        })
    };
    let mut versions: Vec<_> = doc.versions.iter().rev().filter_map(of_version).collect();
    if versions.is_empty() {
        return versions;
    }
    if let Ok(about) = doc.path.0.metadata() {
        let since = about.modified().ok();
        let since = since.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        versions.push(KnownVersion {
            number: None,
            file: doc.path.0.clone(),
            saved_unix_ms: since.unwrap_or_default().as_millis() as u64,
            bytes: about.len(),
        });
    }
    versions
}

/// Why a file was not renamed. It has its old name.
#[derive(Debug, thiserror::Error)]
pub enum RenameError {
    /// The name is none.
    #[error("{0}")]
    Name(#[from] names::NameError),
    /// Another file has it.
    #[error("there is a file with this name already")]
    Taken,
    /// Something else.
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// The folder of the recording whose manifest names this file, or one of whose versions has it. To change such a file
/// would be behind the back of what is written down about it.
fn recording_of(file: &Path) -> Option<PathBuf> {
    let file = real_path(file).ok()?;
    let folders = file.ancestors().skip(1).take(DEEPEST);
    for folder in folders {
        // Whatever form the list has: an older or a newer one counts as well.
        let names_it = |list: &str| {
            let list = deck_core::fs::load_json::<Value>(folder.join(list));
            list.is_ok_and(|list| {
                names(&list, &|name| inside(folder, name).as_ref() == Some(&file))
            })
        };
        if names_it(MANIFEST_FILE) {
            return Some(folder.to_owned());
        }
        // The folder of a version is two below that of the recording.
        if names_it(VERSION_FILE)
            && folder
                .parent()
                .is_some_and(|it| it.ends_with(VERSIONS_FOLDER))
        {
            return folder.ancestors().nth(2).map(Path::to_owned);
        }
    }
    None
}

/// Whether one of the texts in it is the name.
fn names(list: &Value, is_it: &impl Fn(&str) -> bool) -> bool {
    match list {
        Value::String(text) => is_it(text),
        Value::Array(all) => all.iter().any(|value| names(value, is_it)),
        Value::Object(all) => all.values().any(|value| names(value, is_it)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;
    use deck_media::ContentId;

    #[test]
    fn a_renamed_file_takes_along_what_is_known_about_it() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let edits = &app.services.edits;
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("a.png"), "one").unwrap();
        std::fs::write(at("b.png"), "two").unwrap();
        let real = real_path(&at("a.png")).unwrap();
        let mut doc = EditDoc::new(&real, ContentId::quick(&real).unwrap());
        doc.next_version = 5;
        edits.store().put(&doc).unwrap();
        assert!(matches!(
            edits.rename(&at("a.png"), "b"),
            Err(RenameError::Taken)
        ));
        assert!(matches!(
            edits.rename(&at("a.png"), "x/y"),
            Err(RenameError::Name(_))
        ));
        assert_eq!(edits.rename(&at("a.png"), "a.png").unwrap(), at("a.png"));
        assert_eq!(edits.rename(&at("a.png"), "lake").unwrap(), at("lake.png"));
        assert_eq!(std::fs::read_to_string(at("lake.png")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(at("b.png")).unwrap(), "two");
        let known = edits.look_up(&at("lake.png"));
        assert_eq!(known.doc.unwrap().next_version, 5);
        assert!(edits.look_up(&at("a.png")).doc.is_none());
    }

    #[test]
    fn the_files_of_a_recording_are_known() {
        let root = tempfile::tempdir().unwrap();
        let folder = real_path(root.path()).unwrap().join("2026-12-26 13-52-51");
        let manifest = |file: &str| {
            format!(r#"{{ "kind": "recording", "tracks": [{{ "file": "{file}" }}] }}"#)
        };
        let version = folder.join("versions/v2");
        for folder in [folder.join("Screen"), version.join("Screen")] {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("stream.mkv"), "").unwrap();
        }
        let own = folder.join("photo.png");
        std::fs::write(&own, "").unwrap();
        std::fs::write(folder.join(MANIFEST_FILE), manifest("Screen/stream.mkv")).unwrap();
        std::fs::write(version.join(VERSION_FILE), manifest("Screen/stream.mkv")).unwrap();
        for file in [&folder, &version].map(|it| it.join("Screen/stream.mkv")) {
            assert_eq!(recording_of(&file).as_ref(), Some(&folder));
        }
        // Only what is named belongs to it.
        assert_eq!(recording_of(&own), None);
        assert_eq!(recording_of(&root.path().join("gone.png")), None);
    }

    #[test]
    fn the_end_waits_for_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let edits = app.services.edits.clone();
        assert!(edits.finish(Duration::ZERO));
        let busy = edits.begin();
        assert!(!edits.finish(Duration::from_millis(1)));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                drop(busy);
            });
            assert!(edits.finish(Duration::from_secs(20)));
        });
    }
}
