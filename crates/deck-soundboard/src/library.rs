//! The sound library: a JSON file and a directory of copied sounds.
//!
//! ```text
//! <data>/soundboard/library.json          boards and sounds
//! <data>/soundboard/files/<hash>.<ext>    copied sounds, named after their content
//! <cache>/soundboard/waveforms/*.json     overviews, recomputed when missing
//! ```
//!
//! Before the soundboard had its name the folders were called `soundpad`. [`Library::open`] moves
//! them.
//!
//! Every edit is applied to a copy, written atomically, and only then becomes current, so memory and
//! disk agree even when the disk is full. A copied file is deleted once no sound uses it any more.

use crate::decode::DecodeError;
use crate::model::{Board, BoardId, Sound, SoundFile, SoundId};
use crate::waveform::Waveform;
use deck_core::fs::{FsError, load_json, save_json};
use deck_core::fuzzy::{FuzzyMatch, FuzzyMatcher};
use deck_core::paths::PathsError;
use deck_core::prelude::Paths;
use deck_core::renamed::{SOUNDBOARD, SOUNDPAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

/// Why a library operation failed. The library is unchanged in that case.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    /// The library directory cannot be used.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// The library file cannot be read or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// The library was written by a newer version of the app.
    #[error("{} was written by a newer version (format {found})", path.display())]
    Newer {
        /// The library file.
        path: PathBuf,
        /// Its format.
        found: u32,
    },
    /// A sound file is not usable.
    #[error(transparent)]
    Decode(#[from] DecodeError),
    /// Copying or deleting a file failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// There is no such board.
    #[error("there is no board {0}")]
    NoBoard(BoardId),
    /// There is no such sound.
    #[error("there is no sound {0}")]
    NoSound(SoundId),
    /// A folder is not an exported board.
    #[error("{} is not an exported soundboard: {reason}", path.display())]
    NotABundle {
        /// The folder.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(io::Error) -> LibraryError {
    let path = path.to_owned();
    move |source| LibraryError::Io { path, source }
}

/// How a file enters the library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportMode {
    /// Copy it, so that the original can go away.
    #[default]
    Copy,
    /// Remember where it is.
    Link,
}

const VERSION: u32 = 1;
const LIST: &str = "library.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Data {
    version: u32,
    #[serde(default)]
    current: Option<BoardId>,
    #[serde(default)]
    boards: Vec<Board>,
}

impl Data {
    fn new() -> Self {
        let mut data = Self {
            version: VERSION,
            current: None,
            boards: Vec::new(),
        };
        data.repair();
        data
    }

    /// Makes the data consistent: there is a current board, ids are unique, values are in range.
    fn repair(&mut self) {
        if self.boards.is_empty() {
            self.boards.push(Board::new("Sounds"));
        }
        let mut boards = HashSet::new();
        let mut sounds = HashSet::new();
        let mut shortcuts = HashSet::new();
        for board in &mut self.boards {
            if !boards.insert(board.id.clone()) {
                board.id = BoardId::random();
            }
            for sound in &mut board.sounds {
                if !sounds.insert(sound.id.clone()) {
                    sound.id = SoundId::random();
                }
                if sound.shortcut.is_some_and(|s| !shortcuts.insert(s)) {
                    sound.shortcut = None;
                }
                sound.sanitize();
            }
            // A hand-edited name must not lead out of the library.
            board.sounds.retain(|sound| match &sound.file {
                SoundFile::Stored { name } if !is_file_name(name) => {
                    log::warn!("dropping sound {:?}: bad file name {name:?}", sound.name);
                    false
                }
                _ => true,
            });
        }
        if !self
            .boards
            .iter()
            .any(|b| Some(&b.id) == self.current.as_ref())
        {
            self.current = self.boards.first().map(|b| b.id.clone());
        }
    }

    fn board_mut(&mut self, id: &BoardId) -> Result<&mut Board, LibraryError> {
        self.boards
            .iter_mut()
            .find(|b| b.id == *id)
            .ok_or_else(|| LibraryError::NoBoard(id.clone()))
    }

    fn locate(&self, id: &SoundId) -> Result<(usize, usize), LibraryError> {
        self.boards
            .iter()
            .enumerate()
            .find_map(|(b, board)| Some((b, board.sounds.iter().position(|s| s.id == *id)?)))
            .ok_or_else(|| LibraryError::NoSound(id.clone()))
    }

    fn stored_files(&self) -> BTreeSet<String> {
        let sounds = self.boards.iter().flat_map(|b| &b.sounds);
        sounds
            .filter_map(|s| match &s.file {
                SoundFile::Stored { name } => Some(name.clone()),
                SoundFile::Linked { .. } => None,
            })
            .collect()
    }
}

/// Whether there is anything at this path. When that cannot be told, there is.
fn is_there(path: &Path) -> bool {
    use io::ErrorKind::{NotADirectory, NotFound};
    let result = path.symlink_metadata();
    !matches!(result, Err(error) if matches!(error.kind(), NotFound | NotADirectory))
}

/// Gives the folders of an older version their new name, in one step each, and returns the name
/// below the data directory that the library has.
///
/// If that fails, the library stays where it is and is used there; the next start tries again. An
/// old folder besides a new library is left alone.
fn move_in(paths: &Paths) -> &'static str {
    let old = paths.data_dir.join(SOUNDPAD);
    let new = paths.data_dir.join(SOUNDBOARD);
    if !is_there(&old) {
        return SOUNDBOARD;
    }
    if is_there(&new.join(LIST)) {
        log::warn!(
            "the sounds in {} are not used, as there are some in {}",
            old.display(),
            new.display()
        );
        return SOUNDBOARD;
    }
    // Folders without anything in them would be in the way. Others are not removed by this.
    let _ = fs::remove_dir(new.join("files"));
    let _ = fs::remove_dir(&new);
    if let Err(error) = rename_new(&old, &new) {
        log::warn!(
            "the sounds stay in {}, which could not be renamed: {error}",
            old.display()
        );
        return SOUNDPAD;
    }
    log::info!(
        "the sounds moved from {} to {}",
        old.display(),
        new.display()
    );
    // The overviews are only a cache: without them they are made again.
    let cache = paths.cache_dir.join(SOUNDPAD);
    if rename_new(&cache, &paths.cache_dir.join(SOUNDBOARD)).is_err() {
        let _ = fs::remove_dir_all(&cache);
    }
    SOUNDBOARD
}

/// Renames a folder unless something has the new name.
fn rename_new(old: &Path, new: &Path) -> io::Result<()> {
    if is_there(new) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(old, new)
}

/// Whether `name` is a plain file name, which cannot lead to another directory.
pub(crate) fn is_file_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(part)), None) if part == name)
}

/// A sound that matched a search.
#[derive(Debug, Clone)]
pub struct SearchHit<'a> {
    /// The board it is on.
    pub board: &'a Board,
    /// The sound.
    pub sound: &'a Sound,
    /// Where the query matched in its name; no indices when a tag matched instead.
    pub matched: FuzzyMatch,
}

/// Brings files into the library directory. Clones are cheap, and work without the library, so that
/// slow copies do not hold it up.
#[derive(Debug, Clone)]
pub struct Importer {
    files: PathBuf,
    waveforms: PathBuf,
}

impl Importer {
    /// The extension used for copies, which only helps to recognize the format.
    pub(crate) fn extension(path: &Path) -> String {
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|e| e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or_else(|| "audio".into())
    }

    /// Checks that a file plays, copies it if asked to, measures it and draws its waveform.
    ///
    /// Reads the whole file, so call it from a worker thread. The result is not in the library until
    /// [`Library::add_sound`].
    pub fn prepare(&self, path: impl AsRef<Path>, mode: ImportMode) -> Result<Sound, LibraryError> {
        let path = path.as_ref();
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Sound".into());
        let (file, (info, waveform)) = match mode {
            ImportMode::Link => {
                let path = std::path::absolute(path).map_err(io_error(path))?;
                let scanned = Waveform::scan(&path)?;
                (SoundFile::Linked { path }, scanned)
            }
            ImportMode::Copy => self.copy(path)?,
        };
        let mut sound = Sound::new(name, file);
        sound.info = info;
        if let Ok(cache) = self.waveform_path(&sound.file) {
            waveform.store(&cache);
        }
        Ok(sound)
    }

    fn copy(
        &self,
        source: &Path,
    ) -> Result<(SoundFile, (crate::SoundInfo, Waveform)), LibraryError> {
        let extension = Self::extension(source);
        let mut input = File::open(source).map_err(io_error(source))?;
        // Not the target's name until it is complete and known to play.
        let mut copy = tempfile::Builder::new()
            .prefix(".import-")
            .suffix(&format!(".{extension}"))
            .tempfile_in(&self.files)
            .map_err(io_error(&self.files))?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 16];
        loop {
            let count = match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(io_error(source)(error)),
            };
            hasher.update(&buffer[..count]);
            copy.write_all(&buffer[..count])
                .map_err(io_error(copy.path()))?;
        }
        copy.as_file().sync_all().map_err(io_error(copy.path()))?;
        let scanned = Waveform::scan(copy.path()).map_err(|error| rename_error(error, source))?;
        let name = format!("{}.{extension}", hex(&hasher.finalize()[..16]));
        let target = self.files.join(&name);
        // The name is the content: an existing file is the same sound.
        if !target.is_file() {
            copy.persist(&target)
                .map_err(|error| io_error(&target)(error.error))?;
        }
        Ok((SoundFile::Stored { name }, scanned))
    }

    /// Where a sound's audio is.
    pub fn file_path(&self, file: &SoundFile) -> PathBuf {
        match file {
            SoundFile::Stored { name } => self.files.join(name),
            SoundFile::Linked { path } => path.clone(),
        }
    }

    /// Where the overview of a file is cached. A linked file gets another one when it changes.
    fn waveform_path(&self, file: &SoundFile) -> io::Result<PathBuf> {
        let key = match file {
            SoundFile::Stored { name } => name.clone(),
            SoundFile::Linked { path } => {
                let meta = fs::metadata(path)?;
                let mut hasher = Sha256::new();
                hasher.update(path.as_os_str().as_encoded_bytes());
                hasher.update(meta.len().to_le_bytes());
                if let Ok(time) = meta.modified()
                    && let Ok(time) = time.duration_since(std::time::UNIX_EPOCH)
                {
                    hasher.update(time.as_nanos().to_le_bytes());
                }
                format!("link-{}", hex(&hasher.finalize()[..16]))
            }
        };
        Ok(self.waveforms.join(format!("{key}.json")))
    }

    /// The overview of a file, from the cache if possible. Otherwise reads the whole file, so call it
    /// from a worker thread.
    pub fn waveform(&self, file: &SoundFile) -> Result<Waveform, DecodeError> {
        let path = self.file_path(file);
        let cache = self.waveform_path(file).map_err(|source| DecodeError::Io {
            path: path.clone(),
            source,
        })?;
        Waveform::load_or_compute(path, cache)
    }
}

/// Decoding happens on the copy, but the user knows the original.
fn rename_error(mut error: DecodeError, original: &Path) -> DecodeError {
    match &mut error {
        DecodeError::Io { path, .. }
        | DecodeError::Unsupported { path, .. }
        | DecodeError::Damaged { path, .. }
        | DecodeError::Empty(path) => *path = original.to_owned(),
        DecodeError::Resample(_) => {}
    }
    error
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a string cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Boards of sounds, saved on every change.
#[derive(Debug)]
pub struct Library {
    path: PathBuf,
    importer: Importer,
    data: Data,
    /// Unused files that could not be deleted yet; Windows refuses while they play.
    leftovers: BTreeSet<String>,
}

impl Library {
    /// Opens the library, or starts one with an empty board.
    ///
    /// A damaged library file is an error and is left alone, so that it can be repaired.
    pub fn open(paths: &Paths) -> Result<Self, LibraryError> {
        let folder = move_in(paths);
        let path = paths.data_subdir(folder)?.join(LIST);
        let importer = Importer {
            files: paths.data_subdir(Path::new(folder).join("files"))?,
            waveforms: paths.cache_subdir(Path::new(SOUNDBOARD).join("waveforms"))?,
        };
        let data = match load_json::<serde_json::Value>(&path) {
            Ok(value) => {
                // Looked at first, because a newer format may not parse as this one.
                let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
                if version > u64::from(VERSION) {
                    return Err(LibraryError::Newer {
                        path,
                        found: u32::try_from(version).unwrap_or(u32::MAX),
                    });
                }
                let mut data: Data = load_json(&path)?;
                data.repair();
                data
            }
            Err(error) if error.is_not_found() => Data::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            path,
            importer,
            data,
            leftovers: BTreeSet::new(),
        })
    }

    /// Where the JSON file is, also when it cannot be opened.
    pub fn find(paths: &Paths) -> PathBuf {
        let old = paths.data_dir.join(SOUNDPAD).join(LIST);
        let new = paths.data_dir.join(SOUNDBOARD).join(LIST);
        if !is_there(&new) && is_there(&old) {
            return old;
        }
        new
    }

    /// The JSON file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Applies an edit to a copy, saves it, makes it current, and deletes files it left unused.
    fn edit<T>(
        &mut self,
        change: impl FnOnce(&mut Data) -> Result<T, LibraryError>,
    ) -> Result<T, LibraryError> {
        let mut data = self.data.clone();
        let result = change(&mut data)?;
        data.repair();
        save_json(&self.path, &data)?;
        let before = std::mem::replace(&mut self.data, data).stored_files();
        self.leftovers.extend(before);
        self.delete_leftovers();
        Ok(result)
    }

    /// Deletes copies made for sounds that could not be added, unless another sound uses them.
    pub(crate) fn discard(&mut self, copies: impl IntoIterator<Item = SoundFile>) {
        self.leftovers
            .extend(copies.into_iter().filter_map(|file| match file {
                SoundFile::Stored { name } => Some(name),
                SoundFile::Linked { .. } => None,
            }));
        self.delete_leftovers();
    }

    fn delete_leftovers(&mut self) {
        let used = self.data.stored_files();
        let files = self.importer.files.clone();
        let waveforms = self.importer.waveforms.clone();
        self.leftovers.retain(|name| {
            if used.contains(name) {
                return false;
            }
            let _ = fs::remove_file(waveforms.join(format!("{name}.json")));
            match fs::remove_file(files.join(name)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    log::warn!("cannot delete the unused sound {name} yet: {error}");
                    true
                }
                _ => false,
            }
        });
    }

    /// Prepares files for [`Self::add_sound`] without borrowing the library.
    pub fn importer(&self) -> Importer {
        self.importer.clone()
    }

    /// Where a sound's audio is.
    pub fn file_path(&self, sound: &Sound) -> PathBuf {
        self.importer.file_path(&sound.file)
    }

    /// Every board, in order. There is always at least one.
    pub fn boards(&self) -> &[Board] {
        &self.data.boards
    }

    /// One board.
    pub fn board(&self, id: &BoardId) -> Option<&Board> {
        self.data.boards.iter().find(|b| b.id == *id)
    }

    /// The board that is open.
    pub fn current_board(&self) -> &Board {
        &self.data.boards[self.current_index()]
    }

    fn current_index(&self) -> usize {
        // `repair` runs after every change, so there is a board, and `current` names one.
        let current = self.data.current.as_ref();
        self.data
            .boards
            .iter()
            .position(|b| Some(&b.id) == current)
            .unwrap_or(0)
    }

    /// Opens a board.
    pub fn set_current_board(&mut self, id: &BoardId) -> Result<(), LibraryError> {
        if self.data.current.as_ref() == Some(id) {
            return Ok(());
        }
        self.edit(|data| {
            data.board_mut(id)?;
            data.current = Some(id.clone());
            Ok(())
        })
    }

    /// Opens the board `steps` after the current one, wrapping around, and returns its id.
    pub fn step_board(&mut self, steps: isize) -> Result<BoardId, LibraryError> {
        let count = self.data.boards.len() as isize;
        let index = (self.current_index() as isize + steps % count).rem_euclid(count);
        let id = self.data.boards[index as usize].id.clone();
        self.set_current_board(&id)?;
        Ok(id)
    }

    /// Adds an empty board at the end.
    pub fn add_board(&mut self, name: impl Into<String>) -> Result<BoardId, LibraryError> {
        self.insert_board(Board::new(name))
    }

    /// Adds a board with its sounds at the end. Shortcuts that are taken are dropped from it.
    pub(crate) fn insert_board(&mut self, board: Board) -> Result<BoardId, LibraryError> {
        let id = board.id.clone();
        self.edit(|data| {
            data.boards.push(board);
            Ok(id)
        })
    }

    /// Changes a board's name, look or columns. Its id and sounds stay as they are.
    pub fn update_board(
        &mut self,
        id: &BoardId,
        change: impl FnOnce(&mut Board),
    ) -> Result<(), LibraryError> {
        self.edit(|data| {
            let board = data.board_mut(id)?;
            let sounds = std::mem::take(&mut board.sounds);
            change(board);
            board.id = id.clone();
            board.sounds = sounds;
            Ok(())
        })
    }

    /// Deletes a board with its sounds and returns it. The last board is replaced by an empty one.
    pub fn remove_board(&mut self, id: &BoardId) -> Result<Board, LibraryError> {
        self.edit(|data| {
            let index = data
                .boards
                .iter()
                .position(|b| b.id == *id)
                .ok_or_else(|| LibraryError::NoBoard(id.clone()))?;
            let board = data.boards.remove(index);
            if data.current.as_ref() == Some(id) {
                // The neighbour that takes its place.
                let next = index.min(data.boards.len().saturating_sub(1));
                data.current = data.boards.get(next).map(|b| b.id.clone());
            }
            Ok(board)
        })
    }

    /// Moves a board to position `index`, counted without it.
    pub fn move_board(&mut self, id: &BoardId, index: usize) -> Result<(), LibraryError> {
        self.edit(|data| {
            let from = data
                .boards
                .iter()
                .position(|b| b.id == *id)
                .ok_or_else(|| LibraryError::NoBoard(id.clone()))?;
            let board = data.boards.remove(from);
            data.boards.insert(index.min(data.boards.len()), board);
            Ok(())
        })
    }

    /// Every sound with its board.
    pub fn sounds(&self) -> impl Iterator<Item = (&Board, &Sound)> + Clone {
        self.data
            .boards
            .iter()
            .flat_map(|board| board.sounds.iter().map(move |sound| (board, sound)))
    }

    /// One sound.
    pub fn sound(&self, id: &SoundId) -> Option<&Sound> {
        self.sounds().map(|(_, sound)| sound).find(|s| s.id == *id)
    }

    /// The board a sound is on.
    pub fn board_of(&self, id: &SoundId) -> Option<&Board> {
        self.sounds()
            .find(|(_, sound)| sound.id == *id)
            .map(|(board, _)| board)
    }

    /// Adds a sound from [`Importer::prepare`] to a board, at the end or before position `index`.
    ///
    /// If this fails, the copy made for the sound is deleted, so prepare it again before another try.
    pub fn add_sound(
        &mut self,
        board: &BoardId,
        index: Option<usize>,
        sound: Sound,
    ) -> Result<SoundId, LibraryError> {
        let file = sound.file.clone();
        let result = self.try_add_sound(board, index, sound);
        if result.is_err() {
            self.discard([file]);
        }
        result
    }

    fn try_add_sound(
        &mut self,
        board: &BoardId,
        index: Option<usize>,
        sound: Sound,
    ) -> Result<SoundId, LibraryError> {
        let path = self.file_path(&sound);
        // The copy is gone if the only other sound using it was deleted in the meantime.
        fs::metadata(&path).map_err(io_error(&path))?;
        let id = sound.id.clone();
        self.edit(|data| {
            let sounds = &mut data.board_mut(board)?.sounds;
            sounds.insert(index.unwrap_or(usize::MAX).min(sounds.len()), sound);
            Ok(id)
        })
    }

    /// Imports one file at the end of a board. [`Self::importer`] does the slow part without the
    /// library.
    pub fn import(
        &mut self,
        board: &BoardId,
        path: impl AsRef<Path>,
        mode: ImportMode,
    ) -> Result<SoundId, LibraryError> {
        if self.board(board).is_none() {
            return Err(LibraryError::NoBoard(board.clone()));
        }
        let sound = self.importer.prepare(path, mode)?;
        self.add_sound(board, None, sound)
    }

    /// Changes a sound. Its id stays; values out of range are corrected; a shortcut that another
    /// sound has moves to this one.
    pub fn update_sound(
        &mut self,
        id: &SoundId,
        change: impl FnOnce(&mut Sound),
    ) -> Result<(), LibraryError> {
        self.edit(|data| {
            let (board, index) = data.locate(id)?;
            let sound = &mut data.boards[board].sounds[index];
            change(sound);
            sound.id = id.clone();
            sound.sanitize();
            if let Some(shortcut) = sound.shortcut {
                for other in data.boards.iter_mut().flat_map(|b| &mut b.sounds) {
                    if other.shortcut == Some(shortcut) && other.id != *id {
                        other.shortcut = None;
                    }
                }
            }
            Ok(())
        })
    }

    /// Renames a sound.
    pub fn rename_sound(
        &mut self,
        id: &SoundId,
        name: impl Into<String>,
    ) -> Result<(), LibraryError> {
        self.update_sound(id, |sound| sound.name = name.into())
    }

    /// Moves a sound to position `index` of a board, counted without the sound. Also reorders within
    /// one board.
    pub fn move_sound(
        &mut self,
        id: &SoundId,
        board: &BoardId,
        index: usize,
    ) -> Result<(), LibraryError> {
        self.edit(|data| {
            let (from, at) = data.locate(id)?;
            data.board_mut(board)?;
            let sound = data.boards[from].sounds.remove(at);
            let sounds = &mut data.board_mut(board)?.sounds;
            sounds.insert(index.min(sounds.len()), sound);
            Ok(())
        })
    }

    /// Copies a sound, without its shortcut, to the place after it. Both share the file.
    pub fn duplicate_sound(&mut self, id: &SoundId) -> Result<SoundId, LibraryError> {
        self.edit(|data| {
            let (board, index) = data.locate(id)?;
            let sounds = &mut data.boards[board].sounds;
            let mut copy = sounds[index].clone();
            copy.id = SoundId::random();
            copy.shortcut = None;
            copy.name.push_str(" copy");
            let new = copy.id.clone();
            sounds.insert(index + 1, copy);
            Ok(new)
        })
    }

    /// Deletes a sound, and its copied file if no other sound uses it. Linked files are never touched.
    pub fn remove_sound(&mut self, id: &SoundId) -> Result<Sound, LibraryError> {
        self.edit(|data| {
            let (board, index) = data.locate(id)?;
            Ok(data.boards[board].sounds.remove(index))
        })
    }

    /// Sounds whose name or tags match, best first; all of them, in order, for an empty query.
    pub fn search(&self, query: &str) -> Vec<SearchHit<'_>> {
        let matcher = FuzzyMatcher::new(query);
        let mut hits: Vec<_> = self
            .sounds()
            .filter_map(|(board, sound)| {
                let by_name = matcher.matches(&sound.name);
                let by_tag = sound
                    .tags
                    .iter()
                    .filter_map(|tag| matcher.matches(tag))
                    .map(|m| m.score / 2)
                    .max();
                let matched = match (by_name, by_tag) {
                    (Some(name), tag) if tag.is_none_or(|tag| tag <= name.score) => name,
                    (_, Some(score)) => FuzzyMatch {
                        score,
                        indices: Vec::new(),
                    },
                    (name, None) => name?,
                };
                Some(SearchHit {
                    board,
                    sound,
                    matched,
                })
            })
            .collect();
        if !matcher.is_empty() {
            // Stable, so that equal matches stay in board order.
            hits.sort_by_key(|hit| std::cmp::Reverse(hit.matched.score));
        }
        hits
    }

    /// Deletes copies that no sound uses, such as those left by a crash during an import, and returns
    /// how many there were. Do not call it while an import is being prepared.
    pub fn remove_orphans(&mut self) -> Result<usize, LibraryError> {
        let used = self.data.stored_files();
        let files = &self.importer.files;
        let mut removed = 0;
        for entry in fs::read_dir(files).map_err(io_error(files))? {
            let entry = entry.map_err(io_error(files))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            // Only what an import creates; anything else was put there by someone.
            let stem = name.split('.').next().unwrap_or_default();
            let is_copy = stem.len() == 32 && stem.bytes().all(|b| b.is_ascii_hexdigit());
            if used.contains(name) || !(is_copy || name.starts_with(".import-")) {
                continue;
            }
            fs::remove_file(entry.path()).map_err(io_error(&entry.path()))?;
            let _ = fs::remove_file(self.importer.waveforms.join(format!("{name}.json")));
            removed += 1;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::constant_wav;
    use deck_core::prelude::{Key, Modifiers, Shortcut};
    use std::time::Duration;

    struct Fixture {
        root: tempfile::TempDir,
        library: Library,
        board: BoardId,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let library = Library::open(&Paths::with_root(root.path())).unwrap();
            let board = library.current_board().id.clone();
            Self {
                root,
                library,
                board,
            }
        }

        fn wav(&self, name: &str, value: f32) -> PathBuf {
            constant_wav(self.root.path(), name, value, 480)
        }

        fn import(&mut self, name: &str, value: f32) -> SoundId {
            let path = self.wav(name, value);
            self.library
                .import(&self.board, path, ImportMode::Copy)
                .unwrap()
        }

        fn reopen(&self) -> Library {
            Library::open(&Paths::with_root(self.root.path())).unwrap()
        }

        fn files(&self) -> usize {
            fs::read_dir(&self.library.importer.files).unwrap().count()
        }

        fn names(&self) -> Vec<&str> {
            let sounds = &self.library.board(&self.board).unwrap().sounds;
            sounds.iter().map(|s| s.name.as_str()).collect()
        }
    }

    #[test]
    fn importing_copies_measures_and_dedupes() {
        let mut f = Fixture::new();
        let a = f.import("Air horn.wav", 0.5);
        let b = f.import("same.wav", 0.5);
        f.import("other.wav", 0.25);
        assert_eq!(f.files(), 2);
        let sound = f.library.sound(&a).unwrap();
        assert_eq!(sound.name, "Air horn");
        assert_eq!(sound.info.duration, Some(Duration::from_millis(10)));
        assert_eq!(sound.info.sample_rate, 48_000);
        assert!(f.library.file_path(sound).is_file());
        // The copy is what counts now.
        fs::remove_file(f.root.path().join("Air horn.wav")).unwrap();
        let waveform = f.library.importer().waveform(&sound.file).unwrap();
        assert!((waveform.max_level() - 0.5).abs() < 1e-3);

        // The shared file goes with its last user.
        f.library.remove_sound(&a).unwrap();
        assert_eq!(f.files(), 2);
        f.library.remove_sound(&b).unwrap();
        assert_eq!(f.files(), 1);
        assert_eq!(
            fs::read_dir(&f.library.importer.waveforms).unwrap().count(),
            1
        );
    }

    /// A library as an older version left it, with one copied sound.
    fn old_library() -> (Fixture, SoundId, Paths) {
        let mut f = Fixture::new();
        let sound = f.import("Air horn.wav", 0.5);
        let paths = Paths::with_root(f.root.path());
        for dir in [&paths.data_dir, &paths.cache_dir] {
            fs::rename(dir.join("soundboard"), dir.join("soundpad")).unwrap();
        }
        (f, sound, paths)
    }

    fn plays(library: &Library, sound: &SoundId) -> bool {
        let sound = library.sound(sound).unwrap();
        library.file_path(sound).is_file()
    }

    #[test]
    fn the_library_of_an_older_version_moves_once() {
        let (f, sound, paths) = old_library();
        let (old, new) = (
            paths.data_dir.join("soundpad"),
            paths.data_dir.join("soundboard"),
        );
        assert_eq!(Library::find(&paths), old.join(LIST));
        // What a start that stopped early may have left.
        fs::create_dir_all(new.join("files")).unwrap();
        let library = f.reopen();
        assert_eq!(library.path(), new.join(LIST));
        assert_eq!(Library::find(&paths), new.join(LIST));
        assert!(plays(&library, &sound));
        assert_eq!(fs::read_dir(new.join("files")).unwrap().count(), 1);
        assert!(!old.exists());
        assert!(!paths.cache_dir.join("soundpad").exists());
        let overviews = fs::read_dir(&library.importer.waveforms).unwrap();
        assert_eq!(overviews.count(), 1);

        // An older version that runs again makes an empty one, which changes nothing.
        fs::create_dir_all(old.join("files")).unwrap();
        fs::write(old.join(LIST), "{}").unwrap();
        assert!(plays(&f.reopen(), &sound));
        assert_eq!(fs::read_to_string(old.join(LIST)).unwrap(), "{}");
    }

    #[test]
    fn a_library_that_cannot_move_is_used_where_it_is() {
        let (f, sound, paths) = old_library();
        let old = paths.data_dir.join("soundpad");
        // A file with the new name is in the way, and is not ours to delete.
        let blocked = paths.data_dir.join("soundboard");
        fs::write(&blocked, "mine").unwrap();
        let mut library = f.reopen();
        assert_eq!(library.path(), old.join(LIST));
        assert_eq!(Library::find(&paths), old.join(LIST));
        assert!(plays(&library, &sound));
        library
            .update_sound(&sound, |sound| sound.name = "Horn".into())
            .unwrap();
        assert_eq!(fs::read_to_string(&blocked).unwrap(), "mine");

        // The next start moves it with everything since.
        fs::remove_file(&blocked).unwrap();
        let library = f.reopen();
        assert_eq!(library.path(), blocked.join(LIST));
        assert_eq!(library.sound(&sound).unwrap().name, "Horn");
        assert!(plays(&library, &sound) && !old.exists());
    }

    #[test]
    fn a_damaged_library_moves_unchanged() {
        let (f, _, paths) = old_library();
        fs::write(paths.data_dir.join("soundpad").join(LIST), "{ nonsense").unwrap();
        for _ in 0..2 {
            assert!(Library::open(&Paths::with_root(f.root.path())).is_err());
        }
        assert_eq!(
            fs::read_to_string(Library::find(&paths)).unwrap(),
            "{ nonsense"
        );
    }

    #[test]
    fn linked_files_are_never_deleted() {
        let mut f = Fixture::new();
        let path = f.wav("mine.wav", 0.5);
        let id = f.library.import(&f.board, &path, ImportMode::Link).unwrap();
        assert_eq!(f.files(), 0);
        assert_eq!(f.library.file_path(f.library.sound(&id).unwrap()), path);
        f.library.remove_sound(&id).unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn a_bad_import_leaves_nothing_behind() {
        let mut f = Fixture::new();
        let path = f.root.path().join("page.mp3");
        fs::write(&path, "<html>").unwrap();
        let error = f
            .library
            .import(&f.board, &path, ImportMode::Copy)
            .unwrap_err();
        // It names the user's file, not the temporary copy.
        assert!(error.to_string().contains("page.mp3"), "{error}");
        assert_eq!(f.files(), 0);
        let missing = f.root.path().join("missing.wav");
        assert!(
            f.library
                .import(&f.board, missing, ImportMode::Copy)
                .is_err()
        );
        let nowhere = BoardId::random();
        let good = f.wav("good.wav", 0.5);
        assert!(matches!(
            f.library.import(&nowhere, good, ImportMode::Copy),
            Err(LibraryError::NoBoard(_))
        ));
        assert_eq!(f.files(), 0);
    }

    #[test]
    fn everything_survives_reopening() {
        let mut f = Fixture::new();
        let id = f.import("a.wav", 0.5);
        let second = f.library.add_board("Memes").unwrap();
        f.library.set_current_board(&second).unwrap();
        f.library
            .update_sound(&id, |sound| {
                sound.volume = 0.5;
                sound.looped = true;
                sound.tags = vec!["loud".into()];
            })
            .unwrap();
        let reopened = f.reopen();
        assert_eq!(reopened.boards(), f.library.boards());
        assert_eq!(reopened.current_board().id, second);
        assert_eq!(reopened.sound(&id), f.library.sound(&id));
    }

    #[test]
    fn a_failed_save_changes_nothing() {
        let mut f = Fixture::new();
        let id = f.import("a.wav", 0.5);
        // A directory in the place of the file cannot be replaced.
        fs::remove_file(&f.library.path).unwrap();
        fs::create_dir_all(f.library.path.join("x")).unwrap();
        assert!(f.library.remove_sound(&id).is_err());
        assert!(f.library.sound(&id).is_some());
        assert_eq!(f.files(), 1);
        // A new copy goes away again, one that is in use stays.
        for (name, value) in [("b.wav", 0.25), ("same.wav", 0.5)] {
            let path = f.wav(name, value);
            let board = f.board.clone();
            assert!(f.library.import(&board, path, ImportMode::Copy).is_err());
            assert_eq!(f.files(), 1);
        }
    }

    #[test]
    fn sounds_move_within_and_between_boards() {
        let mut f = Fixture::new();
        let [a, _, c] =
            [("a.wav", 0.1), ("b.wav", 0.2), ("c.wav", 0.3)].map(|(name, v)| f.import(name, v));
        f.library.move_sound(&a, &f.board.clone(), 1).unwrap();
        assert_eq!(f.names(), ["b", "a", "c"]);
        f.library.move_sound(&c, &f.board.clone(), 0).unwrap();
        assert_eq!(f.names(), ["c", "b", "a"]);
        let other = f.library.add_board("Other").unwrap();
        f.library.move_sound(&a, &other, 99).unwrap();
        assert_eq!(f.names(), ["c", "b"]);
        assert_eq!(f.library.board_of(&a).unwrap().id, other);
        assert!(f.library.move_sound(&a, &BoardId::random(), 0).is_err());
        let copy = f.library.duplicate_sound(&c).unwrap();
        assert_eq!(f.names(), ["c", "c copy", "b"]);
        assert_ne!(copy, c);
    }

    #[test]
    fn boards_are_ordered_and_never_run_out() {
        let mut f = Fixture::new();
        let first = f.board.clone();
        let second = f.library.add_board("2").unwrap();
        let third = f.library.add_board("3").unwrap();
        assert_eq!(f.library.step_board(-1).unwrap(), third);
        assert_eq!(f.library.step_board(1).unwrap(), first);
        assert_eq!(f.library.step_board(5).unwrap(), third);
        f.library.move_board(&third, 0).unwrap();
        assert_eq!(f.library.boards()[0].id, third);
        f.library
            .update_board(&second, |board| {
                board.name = "Two".into();
                board.id = BoardId::new("hacked");
            })
            .unwrap();
        assert_eq!(f.library.board(&second).unwrap().name, "Two");
        // Removing the open board opens its neighbour.
        f.library.remove_board(&third).unwrap();
        assert_eq!(f.library.current_board().id, first);
        f.library.remove_board(&first).unwrap();
        f.library.remove_board(&second).unwrap();
        assert_eq!(f.library.boards().len(), 1);
        assert_eq!(f.library.current_board().name, "Sounds");
    }

    #[test]
    fn a_shortcut_belongs_to_one_sound() {
        let mut f = Fixture::new();
        let (a, b) = (f.import("a.wav", 0.1), f.import("b.wav", 0.2));
        let shortcut = Shortcut::new(Modifiers::CTRL, Key::F1);
        for id in [&a, &b] {
            f.library
                .update_sound(id, |s| s.shortcut = Some(shortcut))
                .unwrap();
        }
        assert_eq!(f.library.sound(&a).unwrap().shortcut, None);
        assert_eq!(f.library.sound(&b).unwrap().shortcut, Some(shortcut));
    }

    #[test]
    fn search_finds_names_before_tags() {
        let mut f = Fixture::new();
        let horn = f.import("Air Horn.wav", 0.1);
        let bruh = f.import("Bruh.wav", 0.2);
        f.library
            .update_sound(&bruh, |s| s.tags = vec!["horn".into()])
            .unwrap();
        let hits = f.library.search("horn");
        let ids: Vec<_> = hits.iter().map(|h| h.sound.id.clone()).collect();
        assert_eq!(ids, [horn, bruh]);
        assert!(!hits[0].matched.indices.is_empty() && hits[1].matched.indices.is_empty());
        assert_eq!(f.library.search("").len(), 2);
        assert!(f.library.search("zzz").is_empty());
    }

    #[test]
    fn damaged_and_newer_files_are_refused_and_kept() {
        let f = Fixture::new();
        let paths = Paths::with_root(f.root.path());
        fs::write(&f.library.path, "{ nope").unwrap();
        assert!(matches!(Library::open(&paths), Err(LibraryError::File(_))));
        assert_eq!(fs::read_to_string(&f.library.path).unwrap(), "{ nope");
        fs::write(&f.library.path, r#"{"version": 99, "boards": 7}"#).unwrap();
        assert!(matches!(
            Library::open(&paths),
            Err(LibraryError::Newer { found: 99, .. })
        ));
    }

    #[test]
    fn hand_edited_files_are_repaired() {
        let f = Fixture::new();
        let sound = |id: &str, name: &str| {
            serde_json::json!({"id": id, "name": "n", "volume": 99.0, "shortcut": "Ctrl+F1",
                "file": {"type": "stored", "name": name}})
        };
        let json = serde_json::json!({"version": 1, "current": "gone", "boards": [
            {"id": "b", "name": "B",
                "sounds": [sound("s", "a.wav"), sound("s", "b.wav"), sound("t", "../../x.wav")]},
        ]});
        fs::write(&f.library.path, json.to_string()).unwrap();
        let library = f.reopen();
        let sounds = &library.current_board().sounds;
        assert_eq!(sounds.len(), 2);
        assert_ne!(sounds[0].id, sounds[1].id);
        assert_eq!(sounds[0].volume, crate::MAX_VOLUME);
        assert!(sounds[0].shortcut.is_some() && sounds[1].shortcut.is_none());
    }

    #[test]
    fn orphans_are_found_and_foreign_files_kept() {
        let mut f = Fixture::new();
        f.import("a.wav", 0.5);
        let prepared = f.wav("b.wav", 0.7);
        let importer = f.library.importer();
        importer.prepare(prepared, ImportMode::Copy).unwrap();
        fs::write(importer.files.join("notes.txt"), "mine").unwrap();
        assert_eq!(f.files(), 3);
        assert_eq!(f.library.remove_orphans().unwrap(), 1);
        assert_eq!(f.files(), 2);
    }
}
