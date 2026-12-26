//! Where the data of entries is: files named by their hash, or memory.
//!
//! An entry holds an [`Arc`] of each of its blobs. A blob that nothing holds any more is deleted by
//! [`Blobs::sweep`], which runs after the index was saved without it: a crash in between leaves a
//! file too many, never an entry without its data.

use crate::error::{ClipboardError, Result};
use deck_core::fs::write_atomic;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Data that an entry refers to.
#[derive(Serialize, Deserialize)]
pub struct Blob {
    /// The SHA-256 of the data, which is also the name of its file.
    hash: String,
    /// How long it is.
    size: u64,
    /// The data, if it is in memory.
    #[serde(skip)]
    data: Mutex<Option<Arc<[u8]>>>,
}

impl Blob {
    /// The SHA-256 of the data in hexadecimal.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// How long the data is, in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }
}

impl std::fmt::Debug for Blob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Blob({} bytes)", self.size)
    }
}

impl PartialEq for Blob {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
    }
}

/// The SHA-256 of the data in hexadecimal.
pub(crate) fn hash_of(data: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hash = String::with_capacity(64);
    for byte in Sha256::digest(data) {
        // Writing to a string does not fail.
        let _ = write!(hash, "{byte:02x}");
    }
    hash
}

/// All blobs of a history.
pub(crate) struct Blobs {
    inner: Mutex<Inner>,
}

struct Inner {
    /// The directory of the files; without one everything stays in memory.
    dir: Option<PathBuf>,
    known: HashMap<String, Arc<Blob>>,
}

impl Blobs {
    pub fn new(dir: Option<PathBuf>) -> Self {
        let known = HashMap::new();
        Self {
            inner: Mutex::new(Inner { dir, known }),
        }
    }

    /// Keeps the data, once however often it is put.
    pub fn put(&self, data: &Arc<[u8]>) -> Result<Arc<Blob>> {
        let hash = hash_of(data);
        let dir = {
            let inner = self.inner.lock();
            if let Some(blob) = inner.known.get(&hash) {
                return Ok(blob.clone());
            }
            inner.dir.clone()
        };
        // The lock is not held while the disk is busy: the UI reads through it.
        let written = match &dir {
            Some(dir) => write_atomic(dir.join(&hash), data),
            None => Ok(()),
        };
        let mut inner = self.inner.lock();
        // The place may have changed meanwhile; then the data is kept in memory until the next
        // change of the place writes it. Nobody else knows of the file that was just written.
        let in_memory = dir.is_none() || inner.dir != dir;
        if let Some(dir) = dir.filter(|_| in_memory) {
            delete(&dir.join(&hash));
        } else {
            written?;
        }
        let blob = Arc::new(Blob {
            hash: hash.clone(),
            size: data.len() as u64,
            data: Mutex::new(in_memory.then(|| data.clone())),
        });
        Ok(inner.known.entry(hash).or_insert(blob).clone())
    }

    /// Takes over a blob of a loaded index. `None` if its file is gone.
    pub fn adopt(&self, blob: &Arc<Blob>) -> Option<Arc<Blob>> {
        let mut inner = self.inner.lock();
        if let Some(known) = inner.known.get(&blob.hash) {
            return Some(known.clone());
        }
        // A damaged index must not lead out of the directory.
        let is_name = blob.hash.len() == 64 && blob.hash.bytes().all(|b| b.is_ascii_hexdigit());
        let file = inner.dir.as_ref()?.join(&blob.hash);
        let size = std::fs::metadata(file).ok().filter(|_| is_name)?.len();
        if size != blob.size {
            return None;
        }
        inner.known.insert(blob.hash.clone(), blob.clone());
        Some(blob.clone())
    }

    /// Reads the data.
    pub fn read(&self, blob: &Blob) -> Result<Arc<[u8]>> {
        if let Some(data) = &*blob.data.lock() {
            return Ok(data.clone());
        }
        let dir = self.inner.lock().dir.clone();
        let missing = || std::io::Error::from(std::io::ErrorKind::NotFound);
        let file = dir.ok_or_else(|| ClipboardError::Content(missing()))?;
        let read = std::fs::read(file.join(&blob.hash)).map_err(ClipboardError::Content)?;
        Ok(read.into())
    }

    /// The file of the data, if it is on disk.
    pub fn file(&self, blob: &Blob) -> Option<PathBuf> {
        if blob.data.lock().is_some() {
            return None;
        }
        let dir = self.inner.lock().dir.clone()?;
        Some(dir.join(&blob.hash))
    }

    /// Deletes what no entry holds any more.
    pub fn sweep(&self) {
        let mut inner = self.inner.lock();
        let Inner { dir, known } = &mut *inner;
        known.retain(|hash, blob| {
            if Arc::strong_count(blob) > 1 {
                return true;
            }
            if let Some(dir) = dir {
                delete(&dir.join(hash));
            }
            false
        });
    }

    /// Forgets everything but these, whoever still holds it, and deletes every other file: what was
    /// left behind by a crash or belongs to a damaged index, too.
    pub fn keep_only(&self, live: &HashSet<String>) {
        let mut inner = self.inner.lock();
        inner.known.retain(|hash, blob| {
            let is_live = live.contains(hash);
            if !is_live {
                blob.data.lock().take();
            }
            is_live
        });
        if let Some(dir) = &inner.dir {
            delete_all_but(dir, |name| live.contains(name));
        }
    }

    /// Deletes every file that belongs to no known blob, left behind by a crash.
    pub fn delete_strays(&self) {
        let inner = self.inner.lock();
        if let Some(dir) = &inner.dir {
            delete_all_but(dir, |name| inner.known.contains_key(name));
        }
    }

    /// Brings everything into memory and deletes the files, also the ones that belong to nothing.
    pub fn to_memory(&self) {
        let mut inner = self.inner.lock();
        let Some(dir) = inner.dir.take() else {
            return;
        };
        for (hash, blob) in &inner.known {
            let file = dir.join(hash);
            match std::fs::read(&file) {
                Ok(data) => {
                    blob.data.lock().get_or_insert_with(|| data.into());
                }
                Err(error) => log::warn!("content of the clipboard history is gone: {error}"),
            }
        }
        delete_all_but(&dir, |_| false);
    }

    /// Writes everything to files in `dir`. After an error everything is in memory as before.
    pub fn to_disk(&self, dir: &Path) -> Result<()> {
        let mut inner = self.inner.lock();
        if inner.dir.is_some() {
            return Ok(());
        }
        for (hash, blob) in &inner.known {
            if let Some(data) = &*blob.data.lock() {
                write_atomic(dir.join(hash), data)?;
            }
        }
        for blob in inner.known.values() {
            blob.data.lock().take();
        }
        inner.dir = Some(dir.to_owned());
        Ok(())
    }
}

/// Deletes the files in a directory whose names are not wanted.
fn delete_all_but(dir: &Path, is_wanted: impl Fn(&str) -> bool) {
    for file in dir.read_dir().into_iter().flatten().flatten() {
        if !file.file_name().to_str().is_some_and(&is_wanted) {
            delete(&file.path());
        }
    }
}

fn delete(file: &Path) {
    if let Err(error) = std::fs::remove_file(file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("cannot delete a file of the clipboard history: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(text: &str) -> Arc<[u8]> {
        text.as_bytes().into()
    }

    #[test]
    fn data_is_written_once_and_deleted_when_nobody_holds_it() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::new(Some(dir.path().into()));
        let one = blobs.put(&data("hello")).unwrap();
        let same = blobs.put(&data("hello")).unwrap();
        assert!(Arc::ptr_eq(&one, &same));
        let file = blobs.file(&one).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"hello");
        assert_eq!(blobs.read(&one).unwrap()[..], *b"hello");

        drop(one);
        blobs.sweep();
        assert!(file.exists());
        drop(same);
        blobs.sweep();
        assert!(!file.exists());
    }

    #[test]
    fn everything_moves_between_memory_and_disk() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::new(None);
        let blob = blobs.put(&data("hello")).unwrap();
        assert_eq!(blobs.file(&blob), None);
        blobs.to_disk(dir.path()).unwrap();
        let file = blobs.file(&blob).unwrap();
        assert!(file.exists());
        blobs.to_memory();
        assert!(!file.exists());
        assert_eq!(blobs.read(&blob).unwrap()[..], *b"hello");
    }

    #[test]
    fn a_loaded_index_cannot_name_files_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("blobs")).unwrap();
        std::fs::write(dir.path().join("secret"), "12345").unwrap();
        let blobs = Blobs::new(Some(dir.path().join("blobs")));
        let blob = |hash: &str| {
            Arc::new(Blob {
                hash: hash.into(),
                size: 5,
                data: Mutex::default(),
            })
        };
        assert!(blobs.adopt(&blob("../secret")).is_none());
        assert!(blobs.adopt(&blob(&hash_of(b"gone!"))).is_none());
    }

    #[test]
    fn nothing_stays_on_disk_when_the_place_changes_during_a_write() {
        let dir = tempfile::tempdir().unwrap();
        for round in 0..40 {
            let blobs = Blobs::new(Some(dir.path().into()));
            let content = data(&format!("{round}").repeat(1_000_000));
            std::thread::scope(|scope| {
                let put = scope.spawn(|| blobs.put(&content).unwrap());
                std::thread::sleep(std::time::Duration::from_micros(200 * round));
                blobs.to_memory();
                let blob = put.join().unwrap();
                assert_eq!(blobs.read(&blob).unwrap(), content);
            });
            assert_eq!(dir.path().read_dir().unwrap().count(), 0, "round {round}");
        }
    }

    #[test]
    fn strays_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("stray"), "x").unwrap();
        let blobs = Blobs::new(Some(dir.path().into()));
        let kept = blobs.put(&data("kept")).unwrap();
        blobs.delete_strays();
        assert!(!dir.path().join("stray").exists());
        assert!(blobs.file(&kept).unwrap().exists());

        std::fs::write(dir.path().join("stray"), "x").unwrap();
        let gone = blobs.put(&data("gone")).unwrap();
        blobs.keep_only(&HashSet::from([kept.hash().to_owned()]));
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        assert!(blobs.read(&gone).is_err());
    }
}
