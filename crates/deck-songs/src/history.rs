//! The songs that were recognized, the newest first.
//!
//! The file is `history.json` in a folder of its own. It holds each song, when it was heard and what
//! kind of source it came from: no sound and no fingerprint.

use crate::song::Song;
use deck_core::fs::{FsError, Loaded, SetAside, load_json_or_set_aside, save_json, set_aside};
use deck_core::media::SourceKind;
use deck_core::serde_json::{self, Value};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// The format of the file. Raise it when an older version would lose something by saving.
///
/// Pictures, genre and the like came to [`Song`] without a new number, as the app did not write a
/// history before.
const VERSION: u64 = 1;

const FILE: &str = "history.json";

/// A song that is heard again within this many seconds is the same entry.
const SAME_SONG: u64 = 10 * 60;

/// Identifies an entry. It is random, so it says nothing about the song.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntryId(Uuid);

/// A recognized song.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Identifies it.
    pub id: EntryId,
    /// The song.
    pub song: Song,
    /// When it was recognized last, in seconds since 1970.
    pub heard: u64,
    /// The kind of source it was heard from.
    pub source: SourceKind,
}

impl HistoryEntry {
    /// When it was recognized last.
    pub fn time(&self) -> SystemTime {
        let time = UNIX_EPOCH.checked_add(Duration::from_secs(self.heard));
        time.unwrap_or(UNIX_EPOCH)
    }

    /// Whether every word of `query` is in the title, the artist or the album. Always for an empty query.
    pub fn matches(&self, query: &str) -> bool {
        let song = &self.song;
        let album = song.album.as_deref().unwrap_or_default();
        let text = format!("{}\n{}\n{album}", song.title, song.artist).to_lowercase();
        let query = query.to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    }
}

/// Why the history is not on the disk as it should be.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// The file cannot be read, written or deleted.
    #[error(transparent)]
    File(#[from] FsError),
    /// A newer version of the program wrote the file. It stays as it is.
    #[error("{} is from a newer version of {}", path.display(), deck_core::APP_NAME)]
    Newer {
        /// The file.
        path: PathBuf,
    },
}

/// A history and what went wrong while it was read. Tell the user about either.
#[derive(Debug)]
pub struct Opened {
    /// The history. With an [`error`](Self::error) it is empty and only in memory.
    pub history: History,
    /// The file, if it was damaged and is now kept under another name.
    pub set_aside: Option<SetAside>,
    /// Why the file cannot be used. It is where it was, and is never written.
    pub error: Option<HistoryError>,
}

/// An entry that was deleted, for [`History::restore`].
#[derive(Debug, Clone)]
pub struct RemovedEntry {
    entry: HistoryEntry,
    /// How many entries were older.
    older: usize,
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u64,
    entries: &'a [HistoryEntry],
}

#[derive(Deserialize)]
struct FileIn {
    entries: Vec<HistoryEntry>,
}

/// The recognized songs.
///
/// Every change is saved at once, which waits for the disk: change it on a worker thread. After an
/// error the change is there in memory, and the next one saves it as well.
#[derive(Debug)]
pub struct History {
    /// The file; `None` if there is none or it must not be touched.
    file: Option<PathBuf>,
    is_kept: bool,
    limit: usize,
    entries: Vec<HistoryEntry>,
}

impl RemovedEntry {
    /// The entry.
    pub fn entry(&self) -> &HistoryEntry {
        &self.entry
    }
}

impl History {
    /// Opens the history in the folder `dir`, which is made when there is something to save.
    ///
    /// `is_kept` and `limit` are as for [`Self::configure`].
    pub fn open(dir: impl AsRef<Path>, is_kept: bool, limit: usize) -> Opened {
        let path = dir.as_ref().join(FILE);
        let (entries, set_aside, error) = match load(&path) {
            Ok(Loaded::Read(entries)) => (entries, None, None),
            Ok(Loaded::Missing) => (Vec::new(), None, None),
            Ok(Loaded::SetAside(aside)) => (Vec::new(), Some(aside), None),
            Err(error) => (Vec::new(), None, Some(error)),
        };
        let mut history = Self {
            file: error.is_none().then_some(path),
            is_kept,
            limit,
            entries,
        };
        history.trim();
        // Only somebody who edited the settings can leave a file there with the history off.
        let error = error.or_else(|| match is_kept {
            true => None,
            false => history.delete_files().err(),
        });
        Opened {
            history,
            set_aside,
            error,
        }
    }

    /// A history that is never written.
    pub fn in_memory(limit: usize) -> Self {
        Self {
            file: None,
            is_kept: true,
            limit,
            entries: Vec::new(),
        }
    }

    /// The entries, the newest first.
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// An entry by its id.
    pub fn get(&self, id: EntryId) -> Option<&HistoryEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// The entries that [match](HistoryEntry::matches) `query`, the newest first.
    pub fn search(&self, query: &str) -> Vec<&HistoryEntry> {
        let entries = self.entries.iter();
        entries.filter(|entry| entry.matches(query)).collect()
    }

    /// Puts a song on top, and returns its entry's id.
    ///
    /// The same song within the last 10 minutes is the same entry, which moves up. It keeps what only the
    /// earlier answer said. The id is valid also when saving failed.
    pub fn add(
        &mut self,
        song: Song,
        source: SourceKind,
        now: SystemTime,
    ) -> (EntryId, Result<(), HistoryError>) {
        let heard = now.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
        // The clock may have been set back meanwhile.
        let again = self.entries.iter().position(|entry| {
            entry.heard.abs_diff(heard) <= SAME_SONG && entry.song.is_same(&song)
        });
        let (id, song) = match again {
            Some(index) => {
                let before = self.entries.remove(index);
                (before.id, song.completed_with(before.song))
            }
            None => (EntryId(Uuid::new_v4()), song),
        };
        let entry = HistoryEntry {
            id,
            song,
            heard,
            source,
        };
        self.entries.insert(0, entry);
        self.trim();
        (id, self.save())
    }

    /// Deletes an entry. `None` if it is gone already.
    pub fn remove(&mut self, id: EntryId) -> (Option<RemovedEntry>, Result<(), HistoryError>) {
        let Some(index) = self.entries.iter().position(|entry| entry.id == id) else {
            return (None, Ok(()));
        };
        let entry = self.entries.remove(index);
        let older = self.entries.len() - index;
        (Some(RemovedEntry { entry, older }), self.save())
    }

    /// Puts a deleted entry back where it was.
    pub fn restore(&mut self, removed: RemovedEntry) -> Result<(), HistoryError> {
        if self.get(removed.entry.id).is_some() {
            return Ok(());
        }
        // New entries came on top, so its place is counted from the end.
        let index = self.entries.len().saturating_sub(removed.older);
        self.entries.insert(index, removed.entry);
        self.trim();
        self.save()
    }

    /// Forgets every song, and deletes the file and the damaged ones that were set aside.
    ///
    /// It cannot be undone, so ask first.
    pub fn clear(&mut self) -> Result<(), HistoryError> {
        self.entries.clear();
        self.delete_files()
    }

    /// Follows the settings: whether songs are kept, and how many, at least one.
    ///
    /// Switched off, only the last song stays, in memory, and the files are deleted.
    pub fn configure(&mut self, is_kept: bool, limit: usize) -> Result<(), HistoryError> {
        let was_kept = std::mem::replace(&mut self.is_kept, is_kept);
        self.limit = limit;
        let had = self.entries.len();
        self.trim();
        match (was_kept, is_kept) {
            (_, false) => self.delete_files(),
            (false, true) => self.save(),
            (true, true) if had != self.entries.len() => self.save(),
            (true, true) => Ok(()),
        }
    }

    fn trim(&mut self) {
        let most = if self.is_kept { self.limit.max(1) } else { 1 };
        self.entries.truncate(most);
    }

    fn save(&self) -> Result<(), HistoryError> {
        let Some(path) = self.file.as_ref().filter(|_| self.is_kept) else {
            return Ok(());
        };
        let entries = &self.entries;
        let version = VERSION;
        Ok(save_json(path, &FileOut { version, entries })?)
    }

    /// Deletes the file and the damaged ones next to it, which have titles in them, too.
    fn delete_files(&self) -> Result<(), HistoryError> {
        let Some(path) = &self.file else {
            return Ok(());
        };
        let files = path.parent().and_then(|dir| dir.read_dir().ok());
        let set_aside = files.into_iter().flatten().flatten().filter(|file| {
            let name = file.file_name();
            name.to_string_lossy().starts_with("history.broken-")
        });
        let mut result = Ok(());
        for path in set_aside
            .map(|file| file.path())
            .chain([path.to_path_buf()])
        {
            match std::fs::remove_file(&path) {
                Err(source) if source.kind() != ErrorKind::NotFound => {
                    result = Err(FsError::Write { path, source }.into());
                }
                _ => {}
            }
        }
        result
    }
}

/// Reads the file. A damaged one is set aside, for a reason that never quotes it: that goes into the
/// log, and the parser's own words may have a title in them.
fn load(path: &Path) -> Result<Loaded<Vec<HistoryEntry>>, HistoryError> {
    // As any JSON first, whose errors are about the syntax only.
    let value = match load_json_or_set_aside::<Value>(path)? {
        Loaded::Read(value) => value,
        Loaded::Missing => return Ok(Loaded::Missing),
        Loaded::SetAside(aside) => return Ok(Loaded::SetAside(aside)),
    };
    let version = value.get("version").and_then(Value::as_u64);
    if version.is_some_and(|version| version > VERSION) {
        let path = path.to_owned();
        return Err(HistoryError::Newer { path });
    }
    if version.is_some()
        && let Ok(file) = serde_json::from_value::<FileIn>(value)
    {
        return Ok(Loaded::Read(file.entries));
    }
    let reason = format!("{} is not a history of songs", path.display());
    let aside = set_aside(path, reason).map_err(|source| FsError::Write {
        path: path.to_owned(),
        source,
    })?;
    Ok(Loaded::SetAside(aside))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEARD: SourceKind = SourceKind::SystemAudio;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_000_000 + seconds)
    }

    /// Adds a song that has only a title.
    fn add(history: &mut History, title: &str, seconds: u64) -> EntryId {
        let (id, saved) = history.add(Song::new(title, "Artist"), HEARD, at(seconds));
        saved.unwrap();
        id
    }

    fn titles(history: &History) -> Vec<&str> {
        let entries = history.entries().iter();
        entries.map(|entry| entry.song.title.as_str()).collect()
    }

    fn open(dir: &Path) -> History {
        let opened = History::open(dir, true, 500);
        assert!(opened.error.is_none() && opened.set_aside.is_none());
        opened.history
    }

    #[test]
    fn songs_survive_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("songs");
        let mut history = open(&dir);
        assert!(!dir.exists());
        let song = crate::fake::song();
        let title = song.title.clone();
        history.add(song, SourceKind::Microphone, at(0)).1.unwrap();
        add(&mut history, "Two", 1);
        let again = open(&dir);
        assert!(again.entries() == history.entries());
        assert_eq!(titles(&again), ["Two", &title]);
        assert_eq!(again.entries()[1].time(), at(0));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = dir.join(FILE).metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_file_from_before_the_pictures_is_read() {
        let root = tempfile::tempdir().unwrap();
        let content = r#"{"version": 1, "entries": [{
            "id": "5f0c3f4e-5b0a-4f6e-9a53-0d0f6f3a7f11",
            "song": {
                "title": "One", "artist": "Artist", "album": "Two", "year": "1990",
                "ids": {"apple-music": "1"}, "page": "https://example.com/1"
            },
            "heard": 1000000, "source": "SOURCE"
        }]}"#;
        let source = serde_json::to_value(HEARD).unwrap();
        let content = content.replace("\"SOURCE\"", &source.to_string());
        std::fs::write(root.path().join(FILE), content).unwrap();
        let mut song = Song::new("One", "Artist");
        song.album = Some("Two".into());
        song.year = Some("1990".into());
        song.ids.insert("apple-music".into(), "1".into());
        song.page = Some("https://example.com/1".into());
        let history = open(root.path());
        assert!(history.entries()[0].song == song);
    }

    #[test]
    fn a_song_heard_again_soon_is_one_entry() {
        let mut history = History::in_memory(500);
        let first = add(&mut history, "One", 0);
        add(&mut history, "Two", 10);
        assert_eq!(add(&mut history, "ONE", 600), first);
        assert_eq!(titles(&history), ["ONE", "Two"]);
        assert_eq!(history.get(first).unwrap().time(), at(600));
        assert_ne!(add(&mut history, "One", 1201), first);
        assert_eq!(history.entries().len(), 3);
    }

    #[test]
    fn a_poorer_second_answer_takes_nothing_away() {
        let mut history = History::in_memory(500);
        let song = crate::fake::song();
        let (id, _) = history.add(song.clone(), HEARD, at(0));
        let mut poor = Song::new(&song.title, &song.artist);
        poor.album = Some("Another album".into());
        poor.place_ms = Some(5);
        history.add(poor, HEARD, at(5)).1.unwrap();
        let kept = &history.get(id).unwrap().song;
        assert_eq!(kept.album.as_deref(), Some("Another album"));
        assert_eq!(kept.place_ms, Some(5), "of this recognition");
        assert!(kept.pictures == song.pictures && kept.ids == song.ids && kept.year == song.year);
    }

    #[test]
    fn the_limit_drops_the_oldest() {
        let root = tempfile::tempdir().unwrap();
        let mut history = History::open(root.path(), true, 2).history;
        for (index, title) in ["a", "b", "c"].into_iter().enumerate() {
            add(&mut history, title, index as u64);
        }
        assert_eq!(titles(&history), ["c", "b"]);
        history.configure(true, 0).unwrap();
        assert_eq!(titles(&open(root.path())), ["c"]);
    }

    #[test]
    fn a_deleted_entry_comes_back_to_its_place() {
        let mut history = History::in_memory(500);
        add(&mut history, "a", 0);
        let b = add(&mut history, "b", 1);
        add(&mut history, "c", 2);
        let removed = history.remove(b).0.unwrap();
        assert!(history.remove(b).0.is_none());
        add(&mut history, "d", 3);
        history.restore(removed.clone()).unwrap();
        history.restore(removed).unwrap();
        assert_eq!(titles(&history), ["d", "c", "b", "a"]);
    }

    #[test]
    fn a_search_finds_every_word() {
        let mut history = History::in_memory(500);
        let mut song = Song::new("Été", "Someone");
        song.album = Some("Seasons".into());
        history.add(song, HEARD, at(0)).1.unwrap();
        add(&mut history, "Other", 1);
        let count = |query: &str| history.search(query).len();
        assert_eq!(count(" "), 2);
        assert_eq!(count("seas été"), 1);
        assert_eq!(count("été other"), 0);
    }

    #[test]
    fn switched_off_it_keeps_one_song_in_memory() {
        let root = tempfile::tempdir().unwrap();
        let mut history = open(root.path());
        std::fs::write(root.path().join("history.broken-1.json"), "x").unwrap();
        std::fs::write(root.path().join("other.json"), "x").unwrap();
        add(&mut history, "a", 0);
        add(&mut history, "b", 1);
        history.configure(false, 500).unwrap();
        add(&mut history, "c", 2);
        assert_eq!(titles(&history), ["c"]);
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
        history.configure(true, 500).unwrap();
        assert_eq!(titles(&open(root.path())), ["c"]);

        // The settings were edited while the program did not run.
        let opened = History::open(root.path(), false, 500);
        assert!(opened.error.is_none());
        assert!(!root.path().join(FILE).exists());
    }

    #[test]
    fn clearing_deletes_the_files() {
        let root = tempfile::tempdir().unwrap();
        let mut history = open(root.path());
        history.clear().unwrap();
        add(&mut history, "a", 0);
        std::fs::write(root.path().join("history.broken-1.json"), "x").unwrap();
        history.clear().unwrap();
        assert!(history.entries().is_empty());
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn a_damaged_file_is_set_aside_and_not_quoted() {
        for content in [
            r#"{"version": 1, "entries": [{"song": "SECRET"}]}"#,
            r#"{"version": 1, "entries": "SECRET"}"#,
            r#"{"entries": [], "x": "SECRET"}"#,
            r#"{"version": 1, "entries": [SECRET"#,
            r#""SECRET""#,
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join(FILE), content).unwrap();
            let mut opened = History::open(root.path(), true, 500);
            let aside = opened.set_aside.unwrap();
            assert!(opened.error.is_none());
            assert!(!aside.reason.contains("SECRET"), "{}", aside.reason);
            assert_eq!(std::fs::read_to_string(&aside.kept).unwrap(), content);
            add(&mut opened.history, "a", 0);
            assert_eq!(titles(&open(root.path())), ["a"]);
            assert!(aside.kept.exists());
        }
    }

    #[test]
    fn a_file_that_is_not_ours_to_write_stays() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(FILE);
        let newer = r#"{"version": 2, "songs": {}}"#;
        std::fs::write(&path, newer).unwrap();
        for is_kept in [true, false] {
            let mut opened = History::open(root.path(), is_kept, 500);
            assert!(matches!(opened.error, Some(HistoryError::Newer { .. })));
            let history = &mut opened.history;
            add(history, "a", 0);
            assert_eq!(titles(history), ["a"]);
            history.configure(!is_kept, 500).unwrap();
            history.configure(is_kept, 500).unwrap();
            history.clear().unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        }
        // It cannot be read at all.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let mut opened = History::open(root.path(), true, 500);
        assert!(matches!(opened.error, Some(HistoryError::File(_))));
        add(&mut opened.history, "a", 0);
        assert!(path.is_dir());
    }

    #[test]
    fn a_failed_save_loses_nothing_in_memory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("songs");
        let mut history = open(&dir);
        std::fs::write(&dir, "a file where the folder should be").unwrap();
        let (id, saved) = history.add(Song::new("a", "b"), HEARD, at(0));
        assert!(saved.is_err() && history.get(id).is_some());
        std::fs::remove_file(&dir).unwrap();
        add(&mut history, "c", 1);
        assert_eq!(titles(&open(&dir)), ["c", "a"]);
    }
}
