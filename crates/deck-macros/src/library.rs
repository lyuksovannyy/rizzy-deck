//! Macros on disk: one JSON file per macro, named after its id.

use crate::model::{Macro, MacroId};
use crate::pushie::{self, PushieError};
use deck_core::fs::{FsError, load_json, save_json};
use deck_core::paths::{Paths, PathsError};
use deck_core::renamed;
use serde::Deserialize as _;
use std::io;
use std::path::{Path, PathBuf};

/// The directory of macro files.
///
/// It keeps nothing in memory: the app holds the macros, gives them to the
/// [engine](crate::MacroEngine) and saves the ones that change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroLibrary {
    dir: PathBuf,
}

/// Why the library could not do something.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    /// There is no directory to keep macros in.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// A macro file could not be read, understood or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// The directory could not be listed or a file not deleted.
    #[error("could not access {}: {source}", path.display())]
    Access {
        /// The file or directory.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// The id is not fit for a file name, see [`MacroId::is_valid`].
    #[error("{0:?} cannot be used as the id of a macro")]
    InvalidId(MacroId),
}

/// What [`MacroLibrary::load`] found.
#[derive(Debug, Default)]
pub struct Loaded {
    /// The macros, ordered by name.
    pub macros: Vec<Macro>,
    /// The files that are not usable. They are left as they are.
    pub errors: Vec<LibraryError>,
}

/// What [`MacroLibrary::import_pushie`] did.
#[derive(Debug, Default)]
pub struct ImportReport {
    /// The macros that were added, with what the user should know about each.
    pub imported: Vec<(Macro, Vec<String>)>,
    /// Macros that were in the library already, probably from an earlier import. They are not
    /// changed.
    pub existing: Vec<MacroId>,
    /// Files that could not be imported.
    pub failed: Vec<(PathBuf, ImportError)>,
}

/// Why one file was not imported.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// It could not be read or understood.
    #[error(transparent)]
    Source(#[from] PushieError),
    /// The macro could not be stored.
    #[error(transparent)]
    Library(#[from] LibraryError),
}

impl MacroLibrary {
    /// The library in the app's data directory.
    pub fn open(paths: &Paths) -> Result<Self, LibraryError> {
        Ok(Self::at(paths.data_subdir("macros")?))
    }

    /// A library in a directory of your choice, which is created with the first save.
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where a macro is stored.
    pub fn file(&self, id: &MacroId) -> Result<PathBuf, LibraryError> {
        if id.is_valid() {
            Ok(self.dir.join(format!("{id}.json")))
        } else {
            Err(LibraryError::InvalidId(id.clone()))
        }
    }

    /// Reads every macro. One bad file does not keep the others from loading.
    pub fn load(&self) -> Result<Loaded, LibraryError> {
        let access = |source| LibraryError::Access {
            path: self.dir.clone(),
            source,
        };
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Loaded::default()),
            Err(error) => return Err(access(error)),
        };
        let mut loaded = Loaded::default();
        for entry in entries {
            let path = entry.map_err(access)?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            match self.load_file(&path) {
                Ok(makro) => loaded.macros.push(makro),
                Err(error) => loaded.errors.push(error),
            }
        }
        loaded
            .macros
            .sort_by_cached_key(|makro| (makro.name.to_lowercase(), makro.id.clone()));
        Ok(loaded)
    }

    fn load_file(&self, path: &Path) -> Result<Macro, LibraryError> {
        let mut content: serde_json::Value = load_json(path)?;
        let mut makro = Macro::deserialize(&content).map_err(|source| FsError::ParseJson {
            path: path.to_owned(),
            source,
        })?;
        if let Err(error) = renamed::update_commands(path, &mut content) {
            log::warn!("a macro keeps the former ids of its commands: {error}");
        }
        // The file name decides, so that a file someone copied is a macro of its own.
        let id = MacroId::new(path.file_stem().unwrap_or_default().to_string_lossy());
        if !id.is_valid() {
            return Err(LibraryError::InvalidId(id));
        }
        makro.id = id;
        Ok(makro)
    }

    /// Writes a macro, replacing the one with its id.
    pub fn save(&self, makro: &Macro) -> Result<(), LibraryError> {
        Ok(save_json(self.file(&makro.id)?, makro)?)
    }

    /// Deletes a macro. Returns whether there was one.
    pub fn delete(&self, id: &MacroId) -> Result<bool, LibraryError> {
        let path = self.file(id)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(LibraryError::Access { path, source }),
        }
    }

    /// Adds the macros of a pushie directory, such as [`pushie::default_dir`]. pushie's files are
    /// only read, and macros that are in the library already are skipped, so it is safe to repeat.
    /// Only a macro that was deleted from the library since the last import comes back.
    pub fn import_pushie(&self, dir: impl AsRef<Path>) -> Result<ImportReport, PushieError> {
        let mut report = ImportReport::default();
        for pushie::ImportedFile { path, result } in pushie::import_dir(dir)? {
            let imported = match result {
                Ok(imported) => imported,
                Err(error) => {
                    report.failed.push((path, error.into()));
                    continue;
                }
            };
            let makro = imported.makro;
            match self.file(&makro.id) {
                Ok(file) if file.exists() => report.existing.push(makro.id),
                _ => match self.save(&makro) {
                    Ok(()) => report.imported.push((makro, imported.notes)),
                    Err(error) => report.failed.push((path, error.into())),
                },
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> (tempfile::TempDir, MacroLibrary) {
        let dir = tempfile::tempdir().unwrap();
        let library = MacroLibrary::open(&Paths::with_root(dir.path())).unwrap();
        (dir, library)
    }

    #[test]
    fn macros_are_saved_loaded_and_deleted() {
        let (_dir, library) = library();
        let (b, a) = (Macro::new("b"), Macro::new("A"));
        library.save(&b).unwrap();
        library.save(&a).unwrap();
        let loaded = library.load().unwrap();
        assert_eq!(loaded.macros, [a.clone(), b]);
        assert!(library.delete(&a.id).unwrap());
        assert!(!library.delete(&a.id).unwrap());
        assert_eq!(library.load().unwrap().macros.len(), 1);
    }

    #[test]
    fn a_library_that_was_never_written_is_empty() {
        let library = MacroLibrary::at("/no/such/directory");
        assert!(library.load().unwrap().macros.is_empty());
    }

    #[test]
    fn bad_files_do_not_hide_good_ones() {
        let (_dir, library) = library();
        let good = Macro::new("good");
        library.save(&good).unwrap();
        std::fs::write(library.dir().join("broken.json"), "{").unwrap();
        std::fs::write(library.dir().join("readme.txt"), "").unwrap();
        // A copy made in a file manager.
        std::fs::copy(
            library.file(&good.id).unwrap(),
            library.dir().join("copy.json"),
        )
        .unwrap();
        let loaded = library.load().unwrap();
        assert_eq!(loaded.errors.len(), 1);
        let mut ids: Vec<_> = loaded.macros.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["copy", good.id.as_str()]);
    }

    #[test]
    fn former_ids_of_commands_leave_the_file() {
        let (_dir, library) = library();
        let mut makro = Macro::new("Quiet");
        makro.press = vec![crate::Action::InvokeCommand(
            deck_core::command::Invocation::new("soundboard.stop_all"),
        )];
        library.save(&makro).unwrap();
        let file = library.file(&makro.id).unwrap();
        let new = std::fs::read_to_string(&file).unwrap();
        let old = new.replace("soundboard.", "soundpad.");
        assert_ne!(old, new);
        std::fs::write(&file, old).unwrap();
        assert_eq!(library.load().unwrap().macros, [makro.clone()]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("soundpad"), "{text}");
        assert_eq!(library.load().unwrap().macros, [makro]);

        // What is not a macro is left alone.
        let odd = r#"{"command":"soundpad.stop_all"}"#;
        std::fs::write(&file, odd).unwrap();
        assert_eq!(library.load().unwrap().errors.len(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), odd);
    }

    #[test]
    fn ids_cannot_leave_the_directory() {
        let (_dir, library) = library();
        let mut makro = Macro::new("evil");
        makro.id = "../evil".into();
        assert!(matches!(
            library.save(&makro),
            Err(LibraryError::InvalidId(_))
        ));
        assert!(library.delete(&makro.id).is_err());
    }

    #[test]
    fn importing_the_real_pushie_files_twice_adds_them_once() {
        let (_dir, library) = library();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pushie");
        let report = library.import_pushie(&source).unwrap();
        assert_eq!(report.imported.len(), 4);
        assert!(report.failed.is_empty() && report.existing.is_empty());
        let mut imported: Vec<_> = report
            .imported
            .into_iter()
            .map(|(makro, _)| makro)
            .collect();
        imported.sort_by_key(|makro| makro.name.to_lowercase());
        assert_eq!(library.load().unwrap().macros, imported);

        let again = library.import_pushie(&source).unwrap();
        assert!(again.imported.is_empty());
        assert_eq!(again.existing.len(), 4);
    }

    #[test]
    fn pushie_files_without_a_usable_id_are_added_once_too() {
        let (_dir, library) = library();
        let source = tempfile::tempdir().unwrap();
        for (file, text) in [
            ("a.yaml", "id: My Macro\nname: A\n"),
            ("b.yaml", "id: My Macro\nname: B\n"),
            ("c.yaml", "name: C\n"),
            ("d.yaml", "name: C\n"),
        ] {
            std::fs::write(source.path().join(file), text).unwrap();
        }
        assert_eq!(
            library.import_pushie(source.path()).unwrap().imported.len(),
            4
        );
        for _ in 0..2 {
            let again = library.import_pushie(source.path()).unwrap();
            assert_eq!((again.imported.len(), again.existing.len()), (0, 4));
        }
        assert_eq!(library.load().unwrap().macros.len(), 4);
    }
}
