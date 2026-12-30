//! Sharing a board as a folder.
//!
//! ```text
//! Memes.soundboard/
//!   board.json         the board, its files named relative to sounds/
//!   sounds/<file>      every sound, linked ones included
//! ```

use crate::library::{ImportMode, Importer, Library, LibraryError, io_error, is_file_name};
use crate::model::{Board, BoardId, SoundFile, SoundId};
use deck_core::fs::{load_json, save_json};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const FORMAT: &str = "rizzy-deck-soundboard";
const VERSION: u32 = 1;
const MANIFEST: &str = "board.json";
const SOUNDS: &str = "sounds";

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    board: Board,
}

/// A sound that was left out, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// The name of the sound.
    pub name: String,
    /// What was wrong with it.
    pub reason: String,
}

/// The result of [`Library::export_board`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedBoard {
    /// The new folder.
    pub path: PathBuf,
    /// Sounds whose file is missing.
    pub skipped: Vec<Skipped>,
}

/// The result of [`Library::import_board`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedBoard {
    /// The new board.
    pub board: BoardId,
    /// Sounds that are missing or do not play.
    pub skipped: Vec<Skipped>,
}

/// Turns a board's name into a folder name that every system accepts.
fn folder_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(60)
        .collect();
    let clean = clean.trim_matches([' ', '.']);
    let base = clean.split('.').next().unwrap_or_default().trim_end();
    // Windows keeps these for devices, whatever the extension.
    let numbered = |prefix: &str| {
        base.get(..3)
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit()
    };
    let is_device = ["con", "prn", "aux", "nul"]
        .iter()
        .any(|device| base.eq_ignore_ascii_case(device))
        || numbered("com")
        || numbered("lpt");
    match clean {
        "" => "Board".into(),
        _ if is_device => format!("_{clean}"),
        _ => clean.into(),
    }
}

/// Copies a board into a new folder under `parent`, which must exist, and returns that folder.
///
/// Reads and writes every sound, so call it from a worker thread. An existing folder is never touched:
/// the new one gets a number.
pub fn export_board(
    importer: &Importer,
    board: &Board,
    parent: impl AsRef<Path>,
) -> Result<ExportedBoard, LibraryError> {
    let parent = parent.as_ref();
    // Built under another name, so that a folder with the final name is always complete.
    let partial = parent.join(format!(".export-{}", BoardId::random()));
    let result = fill(importer, board, &partial).and_then(|skipped| {
        let name = folder_name(&board.name);
        let path = (1..)
            .map(|n| match n {
                1 => parent.join(format!("{name}.soundboard")),
                n => parent.join(format!("{name} ({n}).soundboard")),
            })
            .find(|path| fs::symlink_metadata(path).is_err())
            // The range has no end, so something is found.
            .unwrap_or_else(|| parent.join(format!("{}.soundboard", BoardId::random())));
        fs::rename(&partial, &path).map_err(io_error(&path))?;
        Ok(ExportedBoard { path, skipped })
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&partial);
    }
    result
}

fn fill(importer: &Importer, board: &Board, dir: &Path) -> Result<Vec<Skipped>, LibraryError> {
    let sounds = dir.join(SOUNDS);
    fs::create_dir(dir).map_err(io_error(dir))?;
    fs::create_dir(&sounds).map_err(io_error(&sounds))?;
    let mut skipped = Vec::new();
    let mut board = board.clone();
    board.sounds.retain_mut(|sound| {
        let source = importer.file_path(&sound.file);
        let name = match &sound.file {
            SoundFile::Stored { name } => name.clone(),
            SoundFile::Linked { path } => {
                let extension = Importer::extension(path);
                format!("{}.{extension}", sound.id)
            }
        };
        let target = sounds.join(&name);
        if !target.exists()
            && let Err(error) = fs::copy(&source, &target)
        {
            let _ = fs::remove_file(&target);
            skipped.push(Skipped {
                name: sound.name.clone(),
                reason: format!("{}: {error}", source.display()),
            });
            return false;
        }
        sound.file = SoundFile::Stored { name };
        true
    });
    let manifest = Manifest {
        format: FORMAT.into(),
        version: VERSION,
        board,
    };
    save_json(dir.join(MANIFEST), &manifest)?;
    Ok(skipped)
}

/// Copies the sounds of an exported board into the library directory.
///
/// Reads every sound, so call it from a worker thread. The board gets new ids and is not in the library
/// until [`Library::add_imported_board`]. The folder may come from anyone: names that lead out of it and
/// symbolic links are refused, and every file has to decode.
pub fn prepare_board(
    importer: &Importer,
    folder: impl AsRef<Path>,
) -> Result<(Board, Vec<Skipped>), LibraryError> {
    let folder = folder.as_ref();
    let not_a_bundle = |reason: String| LibraryError::NotABundle {
        path: folder.to_owned(),
        reason,
    };
    // Not following links: either could point anywhere.
    let kind = |name: &str| fs::symlink_metadata(folder.join(name)).map(|meta| meta.file_type());
    if !kind(MANIFEST).is_ok_and(|kind| kind.is_file()) {
        return Err(not_a_bundle(format!("it has no {MANIFEST}")));
    }
    if !kind(SOUNDS).is_ok_and(|kind| kind.is_dir()) {
        return Err(not_a_bundle(format!("it has no {SOUNDS} folder")));
    }
    let manifest: Manifest =
        load_json(folder.join(MANIFEST)).map_err(|error| not_a_bundle(error.to_string()))?;
    if manifest.format != FORMAT {
        return Err(not_a_bundle(format!("its format is {:?}", manifest.format)));
    }
    if manifest.version > VERSION {
        return Err(not_a_bundle("it was made by a newer version".into()));
    }
    let mut board = manifest.board;
    board.id = BoardId::random();
    let mut skipped = Vec::new();
    board.sounds.retain_mut(|sound| {
        let prepared = match &sound.file {
            SoundFile::Stored { name } if is_file_name(name) => {
                let path = folder.join(SOUNDS).join(name);
                match fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_file() => importer
                        .prepare(&path, ImportMode::Copy)
                        .map_err(|error| error.to_string()),
                    Ok(_) => Err(format!("{name} is not a regular file")),
                    Err(error) => Err(format!("{name}: {error}")),
                }
            }
            _ => Err("its file is not in the folder".into()),
        };
        match prepared {
            Ok(prepared) => {
                sound.id = SoundId::random();
                sound.file = prepared.file;
                sound.info = prepared.info;
                true
            }
            Err(reason) => {
                skipped.push(Skipped {
                    name: sound.name.clone(),
                    reason,
                });
                false
            }
        }
    });
    Ok((board, skipped))
}

impl Library {
    /// Exports a board as a folder under `parent`; see [`export_board`], which does not need the
    /// library.
    pub fn export_board(
        &self,
        board: &BoardId,
        parent: impl AsRef<Path>,
    ) -> Result<ExportedBoard, LibraryError> {
        let board = self
            .board(board)
            .ok_or_else(|| LibraryError::NoBoard(board.clone()))?;
        export_board(&self.importer(), board, parent)
    }

    /// Imports an exported board as a new one; [`prepare_board`] does the slow part without the
    /// library.
    pub fn import_board(
        &mut self,
        folder: impl AsRef<Path>,
    ) -> Result<ImportedBoard, LibraryError> {
        let (board, skipped) = prepare_board(&self.importer(), folder)?;
        let board = self.add_imported_board(board)?;
        Ok(ImportedBoard { board, skipped })
    }

    /// Adds a board from [`prepare_board`]. Shortcuts that are already taken are dropped. If this
    /// fails, the copies made for it are deleted.
    pub fn add_imported_board(&mut self, board: Board) -> Result<BoardId, LibraryError> {
        let files: Vec<_> = board
            .sounds
            .iter()
            .map(|sound| sound.file.clone())
            .collect();
        let result = self.insert_board(board);
        if result.is_err() {
            self.discard(files);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::constant_wav;
    use deck_core::prelude::{Key, Modifiers, Paths, Shortcut};

    fn library(root: &Path) -> Library {
        Library::open(&Paths::with_root(root)).unwrap()
    }

    #[test]
    fn a_board_travels_to_another_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut from = library(&root.join("from"));
        let board = from.current_board().id.clone();
        from.update_board(&board, |b| b.name = "Memes: best/of".into())
            .unwrap();
        let shortcut = Shortcut::new(Modifiers::CTRL, Key::F1);
        let a = constant_wav(root, "a.wav", 0.5, 480);
        let b = constant_wav(root, "b.wav", 0.25, 480);
        let gone = constant_wav(root, "gone.wav", 0.1, 480);
        let id = from.import(&board, &a, ImportMode::Copy).unwrap();
        from.update_sound(&id, |s| {
            s.shortcut = Some(shortcut);
            s.volume = 0.5;
        })
        .unwrap();
        from.import(&board, &b, ImportMode::Link).unwrap();
        from.import(&board, &gone, ImportMode::Link).unwrap();
        fs::remove_file(gone).unwrap();

        let exported = from.export_board(&board, root).unwrap();
        assert_eq!(exported.path, root.join("Memes_ best_of.soundboard"));
        assert_eq!(exported.skipped.len(), 1);
        assert_eq!(exported.skipped[0].name, "gone");
        let again = from.export_board(&board, root).unwrap();
        assert_eq!(again.path, root.join("Memes_ best_of (2).soundboard"));

        let mut to = library(&root.join("to"));
        let imported = to.import_board(&exported.path).unwrap();
        assert!(imported.skipped.is_empty());
        let copy = to.board(&imported.board).unwrap();
        assert_ne!(copy.id, board);
        assert_eq!(copy.sounds.len(), 2);
        assert_eq!(copy.sounds[0].volume, 0.5);
        assert_eq!(copy.sounds[0].shortcut, Some(shortcut));
        assert_ne!(copy.sounds[0].id, id);
        assert!(copy.sounds.iter().all(|s| to.file_path(s).is_file()));

        // Back home, the shortcut is taken.
        let home = from.import_board(&exported.path).unwrap();
        assert_eq!(from.board(&home.board).unwrap().sounds[0].shortcut, None);
        assert_eq!(from.sound(&id).unwrap().shortcut, Some(shortcut));
    }

    #[test]
    fn a_hostile_folder_cannot_reach_outside() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        constant_wav(root, "secret.wav", 0.5, 480);
        let bundle = root.join("evil.soundboard");
        fs::create_dir_all(bundle.join(SOUNDS)).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("secret.wav"), bundle.join("sounds/link.wav"))
            .unwrap();
        let stored = |name: &str| serde_json::json!({"type": "stored", "name": name});
        let files = [
            stored("../../secret.wav"),
            stored("link.wav"),
            stored(".."),
            stored(""),
            serde_json::json!({"type": "linked", "path": root.join("secret.wav")}),
        ];
        let sounds: Vec<_> = files
            .iter()
            .map(|file| serde_json::json!({"id": "x", "name": "n", "file": file}))
            .collect();
        let manifest = serde_json::json!({"format": FORMAT, "version": 1,
            "board": {"id": "b", "name": "Evil", "sounds": sounds}});
        fs::write(bundle.join(MANIFEST), manifest.to_string()).unwrap();
        let mut library = library(&root.join("library"));
        let imported = library.import_board(&bundle).unwrap();
        assert_eq!(imported.skipped.len(), files.len());
        assert!(library.board(&imported.board).unwrap().sounds.is_empty());
        assert!(matches!(
            library.import_board(root),
            Err(LibraryError::NotABundle { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn the_parts_of_a_bundle_cannot_be_links() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut library = library(&root.join("library"));
        let board = library.current_board().id.clone();
        let sound = constant_wav(root, "secret.wav", 0.5, 480);
        library.import(&board, sound, ImportMode::Copy).unwrap();
        let real = library.export_board(&board, root).unwrap().path;
        for linked in [SOUNDS, MANIFEST] {
            // Not the name of the real one in capitals, which is the same file on macOS.
            let evil = root.join(format!("evil {linked}.soundboard"));
            fs::create_dir(&evil).unwrap();
            for part in [SOUNDS, MANIFEST] {
                if part == linked {
                    symlink(real.join(part), evil.join(part)).unwrap();
                } else if part == SOUNDS {
                    fs::create_dir(evil.join(part)).unwrap();
                } else {
                    fs::copy(real.join(part), evil.join(part)).unwrap();
                }
            }
            let error = library.import_board(&evil).unwrap_err();
            assert!(
                matches!(error, LibraryError::NotABundle { .. }),
                "{linked}: {error}"
            );
        }
        assert_eq!(library.boards().len(), 1);
        assert!(library.import_board(&real).unwrap().skipped.is_empty());
    }

    #[test]
    fn a_board_that_cannot_be_added_leaves_no_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut from = library(&root.join("from"));
        let board = from.current_board().id.clone();
        let sound = constant_wav(root, "a.wav", 0.5, 480);
        from.import(&board, sound, ImportMode::Copy).unwrap();
        let bundle = from.export_board(&board, root).unwrap().path;
        let mut to = library(&root.join("to"));
        // A directory in the place of the file cannot be replaced.
        fs::create_dir_all(to.path().join("x")).unwrap();
        assert!(to.import_board(&bundle).is_err());
        let copies = to.path().with_file_name("files");
        assert_eq!(fs::read_dir(copies).unwrap().count(), 0);
    }

    #[test]
    fn folder_names_work_everywhere() {
        for (name, expected) in [
            ("Memes", "Memes"),
            ("a/b\\c:d", "a_b_c_d"),
            ("  ..  ", "Board"),
            ("con", "_con"),
            ("COM1.x", "_COM1.x"),
            ("Console", "Console"),
            ("Звуки", "Звуки"),
        ] {
            assert_eq!(folder_name(name), expected);
        }
    }
}
