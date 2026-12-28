//! What the viewer does with files: into the trash and back, other names, and what is kept about edited ones.
//!
//! Everything here blocks. The names of files are never logged.

use super::Lifecycle;
use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceId, lock};
use deck_core::paths::Paths;
use deck_core::serde_json::Value;
use deck_media::store::real_path;
use deck_media::trash::{NoTrash, Trash, TrashError, Trashed};
use deck_media::{EditDoc, EditStore, StoreError, names};
use deck_recorder::MANIFEST_FILE;
use deck_recorder::takes::{VERSION_FILE, VERSIONS_FOLDER, inside};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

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
                known.doc = Some(doc);
                known.version = Some(number);
                return known;
            }
            Ok(None) => {}
            Err(error) => known.is_newer = matches!(error, StoreError::Newer),
        }
        match self.0.store.get(&file) {
            Ok(doc) => known.doc = doc,
            Err(StoreError::Newer) => known.is_newer = true,
            Err(error) => log::warn!("what is known about a file cannot be read: {error}"),
        }
        known
    }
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
