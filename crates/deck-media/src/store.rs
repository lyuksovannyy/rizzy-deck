//! Where the [documents](EditDoc) about edited files are: in the data folder of the application, one for each file. So
//! nothing lies beside the files of the user, and nobody who gets a copy of a folder learns what was changed there.

use crate::doc::{ContentId, EditDoc, FileVersion};
use deck_core::fs::{self, FsError, Loaded, SetAside};
use deck_core::serde_json;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Why something about a file was not read or written.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A newer version of the application wrote it. It is left alone.
    #[error("a newer version of the application made these changes")]
    Newer,
    /// The file that it is about cannot be read.
    #[error("the file cannot be read: {0}")]
    File(io::Error),
    /// What is kept about it cannot be read or written.
    #[error("the changes are not kept: {0}")]
    Kept(io::Error),
}

impl From<FsError> for StoreError {
    fn from(error: FsError) -> Self {
        // Without the path, which is of no use to anybody.
        Self::Kept(match error {
            FsError::Read { source, .. }
            | FsError::Write { source, .. }
            | FsError::SetAside { source, .. } => source,
            _ => io::Error::other("the file about it is damaged"),
        })
    }
}

/// What to call when a damaged document was set aside.
type OnAside = Box<dyn Fn(SetAside) + Send + Sync>;

struct Inner {
    folder: PathBuf,
    /// Held while a document is read, changed and written. It has the originals of all versions, once somebody asked.
    turn: Mutex<Option<HashMap<PathBuf, PathBuf>>>,
    on_aside: OnAside,
}

/// All documents. Clones share them; any thread may use it. Everything blocks.
#[derive(Clone)]
pub struct EditStore(Arc<Inner>);

/// Only the form of a document, whatever else there is.
#[derive(Deserialize)]
struct Form {
    schema: u32,
}

/// The one name of a file that has several, over links. The file itself may be gone.
pub fn real_path(file: &Path) -> io::Result<PathBuf> {
    match std::fs::canonicalize(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let name = file.file_name().ok_or(error)?;
            let folder = match file.parent() {
                Some(folder) if !folder.as_os_str().is_empty() => folder,
                _ => Path::new("."),
            };
            Ok(std::fs::canonicalize(folder)?.join(name))
        }
        found => found,
    }
}

impl EditStore {
    /// The documents in this folder, which need not be there yet. `on_aside` is told of a damaged one, which was kept
    /// under another name.
    pub fn new(folder: PathBuf, on_aside: impl Fn(SetAside) + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            folder,
            turn: Mutex::default(),
            on_aside: Box::new(on_aside),
        }))
    }

    fn turn(&self) -> MutexGuard<'_, Option<HashMap<PathBuf, PathBuf>>> {
        // What it guards is on the disk, where each change is whole.
        self.0.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn place(&self, file: &Path) -> PathBuf {
        let hash = Sha256::digest(file.as_os_str().as_encoded_bytes());
        let name: String = hash[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.0.folder.join(format!("{name}.json"))
    }

    fn read(&self, file: &Path) -> Result<Option<EditDoc>, StoreError> {
        let place = self.place(file);
        // The form first: a newer document is not damaged, only because this program cannot read it.
        let form = fs::load_json::<serde_json::Value>(&place);
        let form = form
            .ok()
            .and_then(|it| serde_json::from_value::<Form>(it).ok());
        if form.is_some_and(|form| form.schema > EditDoc::SCHEMA) {
            return Err(StoreError::Newer);
        }
        Ok(match fs::load_json_or_set_aside::<EditDoc>(&place)? {
            // Two paths with the same hash are not to be expected, but would be a mess.
            Loaded::Read(doc) => Some(doc).filter(|doc| doc.path.0 == file),
            Loaded::Missing => None,
            Loaded::SetAside(aside) => {
                (self.0.on_aside)(aside);
                None
            }
        })
    }

    fn write(
        &self,
        owners: &mut Option<HashMap<PathBuf, PathBuf>>,
        doc: &EditDoc,
    ) -> Result<(), StoreError> {
        let place = self.place(&doc.path.0);
        if doc.is_empty() {
            match std::fs::remove_file(&place) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(StoreError::Kept(error));
                }
                _ => {}
            }
        } else {
            let doc = EditDoc {
                schema: doc.form(),
                ..doc.clone()
            };
            fs::save_json(&place, &doc)?;
        }
        if let Some(owners) = owners {
            owners.retain(|_, original| *original != doc.path.0);
            owners.extend(versions_of(doc));
        }
        Ok(())
    }

    /// What is known about a file, whose path is a [real](real_path) one.
    pub fn get(&self, file: &Path) -> Result<Option<EditDoc>, StoreError> {
        let _turn = self.turn();
        self.read(file)
    }

    /// Changes what is known about a file, as it is on the disk now, and returns what that is then. This and
    /// [`put`](Self::put) are the only ways to write it, so that nothing is lost when two windows do it at once.
    ///
    /// The hash of the file is made here if there was none, which takes a moment for a long one.
    pub fn update(
        &self,
        file: &Path,
        change: impl FnOnce(&mut EditDoc),
    ) -> Result<EditDoc, StoreError> {
        let mut owners = self.turn();
        let mut doc = match self.read(file)? {
            Some(doc) => doc,
            None => EditDoc::new(file, ContentId::whole(file).map_err(StoreError::File)?),
        };
        change(&mut doc);
        self.write(&mut owners, &doc)?;
        Ok(doc)
    }

    /// Writes what is known about a file, whatever there was.
    pub fn put(&self, doc: &EditDoc) -> Result<(), StoreError> {
        let mut owners = self.turn();
        // Not over a newer one.
        self.read(&doc.path.0)?;
        self.write(&mut owners, doc)
    }

    /// The document of the original that this file is a version of. `None` if it is none, or if another program has
    /// changed it since: then it is a file of its own.
    pub fn owner_of(&self, version: &Path) -> Result<Option<(EditDoc, u32)>, StoreError> {
        let original = {
            let mut owners = self.turn();
            let owners = owners.get_or_insert_with(|| self.owners());
            owners.get(version).cloned()
        };
        let Some(original) = original else {
            return Ok(None);
        };
        let doc = self.get(&original)?;
        let found = doc.and_then(|doc| {
            let found = doc.version_at(version)?;
            let is_it = found.content.is_still(version).unwrap_or(false);
            let number = found.number;
            is_it.then_some((doc, number))
        });
        Ok(found)
    }

    /// The original of every version there is.
    fn owners(&self) -> HashMap<PathBuf, PathBuf> {
        let Ok(files) = self.0.folder.read_dir() else {
            return HashMap::new();
        };
        let docs = files.flatten().filter_map(|file| {
            let doc: EditDoc = fs::load_json(file.path()).ok()?;
            // Not one that was set aside, or copied there.
            (self.place(&doc.path.0) == file.path()).then_some(doc)
        });
        docs.flat_map(|doc| versions_of(&doc)).collect()
    }

    /// A file has another name now. Both paths are [real](real_path) ones.
    pub fn renamed(&self, from: &Path, to: &Path) -> Result<(), StoreError> {
        let mut owners = self.turn();
        let original = owners
            .get_or_insert_with(|| self.owners())
            .get(from)
            .cloned();
        if let Some(original) = original
            && let Some(mut doc) = self.read(&original)?
        {
            for version in &mut doc.versions {
                if version.path.0 == from {
                    version.path.0 = to.to_owned();
                }
            }
            self.write(&mut owners, &doc)?;
        }
        if let Some(mut doc) = self.read(from)? {
            // About a file that had the name before, and is gone. A newer one stays, and then this one does as well.
            self.read(to)?;
            doc.path.0 = to.to_owned();
            self.write(&mut owners, &doc)?;
            std::fs::remove_file(self.place(from)).map_err(StoreError::Kept)?;
        }
        Ok(())
    }
}

fn versions_of(doc: &EditDoc) -> Vec<(PathBuf, PathBuf)> {
    let pair = |version: &FileVersion| (version.path.0.clone(), doc.path.0.clone());
    doc.versions.iter().map(pair).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::any_path::AnyPath;
    use crate::doc::FileEdit;
    use crate::edit::{Look, PictureEdit};

    struct Desk {
        root: tempfile::TempDir,
        store: EditStore,
        asides: Arc<Mutex<Vec<SetAside>>>,
    }

    fn desk() -> Desk {
        let root = tempfile::tempdir().unwrap();
        let asides: Arc<Mutex<Vec<SetAside>>> = Arc::default();
        let told = asides.clone();
        let store = EditStore::new(root.path().join("edits"), move |aside| {
            told.lock().unwrap().push(aside);
        });
        Desk {
            root,
            store,
            asides,
        }
    }

    impl Desk {
        fn file(&self, name: &str) -> PathBuf {
            let file = real_path(&self.root.path().join(name)).unwrap();
            std::fs::write(&file, name).unwrap();
            file
        }

        fn kept(&self) -> usize {
            let folder = self.root.path().join("edits");
            folder.read_dir().map_or(0, Iterator::count)
        }
    }

    fn bright(brightness: f32) -> Option<FileEdit> {
        Some(FileEdit::Picture(PictureEdit {
            look: Look {
                brightness,
                ..Look::default()
            },
            ..PictureEdit::default()
        }))
    }

    fn version(number: u32, file: &Path) -> FileVersion {
        FileVersion {
            number,
            path: AnyPath(file.to_owned()),
            content: ContentId::whole(file).unwrap(),
            created_unix_ms: 1,
            edit: bright(0.5),
        }
    }

    #[test]
    fn a_draft_is_there_the_next_time_and_leaves_nothing_behind() {
        let desk = desk();
        let file = desk.file("a.png");
        assert_eq!(desk.store.get(&file).unwrap(), None);
        let doc = desk
            .store
            .update(&file, |doc| doc.draft = bright(0.25))
            .unwrap();
        assert!(doc.content.sha256.is_some());
        let again = EditStore::new(desk.root.path().join("edits"), |_| panic!());
        assert_eq!(again.get(&file).unwrap(), Some(doc));
        again.update(&file, |doc| doc.draft = None).unwrap();
        assert_eq!(desk.kept(), 0);
        // One that was deleted leaves its number.
        again.update(&file, |doc| doc.next_version = 3).unwrap();
        assert_eq!(desk.store.get(&file).unwrap().unwrap().next_version, 3);
    }

    #[test]
    fn a_newer_document_is_never_written_and_a_damaged_one_is_kept() {
        let desk = desk();
        let file = desk.file("a.png");
        desk.store
            .update(&file, |doc| doc.draft = bright(0.25))
            .unwrap();
        let place = desk.store.place(&file);
        let newer = r#"{ "schema": 4, "draft": { "hologram": 1 } }"#;
        std::fs::write(&place, newer).unwrap();
        let doc = EditDoc::new(&file, ContentId::quick(&file).unwrap());
        assert!(matches!(desk.store.get(&file), Err(StoreError::Newer)));
        let update = desk.store.update(&file, |_| panic!("not changed"));
        assert!(matches!(update, Err(StoreError::Newer)));
        assert!(matches!(desk.store.put(&doc), Err(StoreError::Newer)));
        assert_eq!(std::fs::read_to_string(&place).unwrap(), newer);

        std::fs::write(&place, "{ no").unwrap();
        desk.store
            .update(&file, |doc| doc.draft = bright(0.5))
            .unwrap();
        let asides = desk.asides.lock().unwrap();
        assert_eq!(std::fs::read_to_string(&asides[0].kept).unwrap(), "{ no");
        assert_eq!(desk.store.get(&file).unwrap().unwrap().draft, bright(0.5));
    }

    #[test]
    fn two_windows_do_not_lose_what_the_other_did() {
        let desk = desk();
        let file = desk.file("a.png");
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..5 {
                        let more = |doc: &mut EditDoc| doc.next_version += 1;
                        desk.store.update(&file, more).unwrap();
                    }
                });
            }
        });
        assert_eq!(desk.store.get(&file).unwrap().unwrap().next_version, 22);
    }

    #[test]
    fn a_version_leads_to_its_original_until_somebody_changes_it() {
        let desk = desk();
        let (file, second) = (desk.file("a.png"), desk.file("a v2.png"));
        assert_eq!(desk.store.owner_of(&second).unwrap(), None);
        let own = version(2, &second);
        let doc = (desk.store.update(&file, |doc| doc.versions.push(own))).unwrap();
        assert_eq!(desk.store.owner_of(&second).unwrap(), Some((doc, 2)));
        assert_eq!(desk.store.owner_of(&file).unwrap(), None);
        // Also in the next run, and whatever both are called.
        let again = EditStore::new(desk.root.path().join("edits"), |_| panic!());
        let (new_file, new_second) = (
            desk.root.path().join("b.png"),
            desk.root.path().join("c.png"),
        );
        let (new_file, new_second) = (
            real_path(&new_file).unwrap(),
            real_path(&new_second).unwrap(),
        );
        std::fs::rename(&file, &new_file).unwrap();
        again.renamed(&file, &new_file).unwrap();
        std::fs::rename(&second, &new_second).unwrap();
        again.renamed(&second, &new_second).unwrap();
        assert_eq!(again.get(&file).unwrap(), None);
        let (doc, number) = again.owner_of(&new_second).unwrap().unwrap();
        assert_eq!((&doc.path.0, number), (&new_file, 2));
        assert_eq!(again.owner_of(&second).unwrap(), None);
        assert_eq!(desk.kept(), 1);
        std::fs::write(&new_second, "something else").unwrap();
        assert_eq!(again.owner_of(&new_second).unwrap(), None);
    }
}
