//! Short sounds, decoded once and kept in memory.

use crate::decode::{DecodeError, SoundReader, guard};
use crate::resample::STEREO;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

/// A whole file as interleaved stereo at the engine rate.
pub(crate) struct Clip {
    pub(crate) samples: Box<[f32]>,
}

impl Clip {
    pub(crate) fn frames(&self) -> u64 {
        (self.samples.len() / STEREO) as u64
    }

    fn bytes(&self) -> usize {
        self.samples.len() * size_of::<f32>()
    }
}

/// Tells a replaced file from the one that was decoded.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    pub(crate) fn of(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a file",
            ));
        }
        Ok(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }
}

enum Entry {
    /// Being decoded. Removing this entry tells the decoding thread that nobody wants the result.
    Loading(Load),
    Ready {
        clip: Arc<Clip>,
        last_used: u64,
    },
    /// Too long to keep, or not decodable: play it as a stream, which also reports the error.
    Stream,
}

#[derive(Default)]
struct Entries {
    map: HashMap<PathBuf, (Stamp, Entry)>,
    /// Files waiting for the loader thread.
    queued: HashMap<PathBuf, Load>,
    bytes: usize,
    clock: u64,
}

impl Entries {
    fn remove(&mut self, path: &Path) {
        if let Some((_, Entry::Ready { clip, .. })) = self.map.remove(path) {
            self.bytes -= clip.bytes();
        }
    }

    fn is_loading(&self, path: &Path, stamp: Stamp) -> Option<Load> {
        match self.map.get(path) {
            Some((known, Entry::Loading(why))) if *known == stamp => Some(*why),
            _ => None,
        }
    }
}

/// Decoded clips by path, bounded by a memory budget. The least recently played go first.
pub(crate) struct ClipCache {
    entries: Mutex<Entries>,
    sample_rate: u32,
    max_frames: u64,
    budget: usize,
    /// Set when the player goes away, to abandon a decode in progress.
    pub(crate) cancelled: AtomicBool,
}

/// Why a clip is being loaded.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Load {
    /// It might be played: only while there is room.
    Ahead,
    /// It was played: make room for it.
    Wanted,
}

impl ClipCache {
    pub(crate) fn new(sample_rate: u32, max_frames: u64, budget: usize) -> Self {
        Self {
            entries: Mutex::default(),
            sample_rate,
            max_frames,
            budget,
            cancelled: AtomicBool::new(false),
        }
    }

    /// The decoded clip, if it is here and the file has not changed since.
    pub(crate) fn get(&self, path: &Path, stamp: Stamp) -> Option<Arc<Clip>> {
        let mut entries = self.entries.lock();
        entries.clock += 1;
        let now = entries.clock;
        match entries.map.get_mut(path) {
            Some((known, Entry::Ready { clip, last_used })) if *known == stamp => {
                *last_used = now;
                Some(clip.clone())
            }
            _ => None,
        }
    }

    /// Notes that the loader thread should load a file. Returns whether it has to be told; `false`
    /// means that it knows already.
    pub(crate) fn queue(&self, path: &Path, why: Load) -> bool {
        let mut entries = self.entries.lock();
        if let Some(queued) = entries.queued.get_mut(path) {
            *queued = why.max(*queued);
            return false;
        }
        entries.queued.insert(path.to_owned(), why);
        true
    }

    /// Takes a file off the queue to load it; `false` if there is nothing to do for it.
    pub(crate) fn begin_queued(&self, path: &Path, stamp: Option<Stamp>) -> bool {
        let mut entries = self.entries.lock();
        // Not there any more when it was forgotten in the meantime.
        let (Some(why), Some(stamp)) = (entries.queued.remove(path), stamp) else {
            return false;
        };
        match entries.map.get_mut(path) {
            Some((known, entry)) if *known == stamp => {
                if let Entry::Loading(known) = entry {
                    *known = why.max(*known);
                }
                return false;
            }
            _ => {}
        }
        if why == Load::Ahead && entries.bytes >= self.budget {
            return false;
        }
        entries.remove(path);
        entries
            .map
            .insert(path.to_owned(), (stamp, Entry::Loading(why)));
        true
    }

    /// Announces a file to load right now, even if another thread is at it or it failed before.
    pub(crate) fn begin(&self, path: &Path, stamp: Stamp) {
        let mut entries = self.entries.lock();
        entries.remove(path);
        entries
            .map
            .insert(path.to_owned(), (stamp, Entry::Loading(Load::Wanted)));
    }

    /// Decodes an announced file. Returns whether it is in memory now.
    ///
    /// If the file was forgotten or replaced in the meantime, the result is thrown away.
    pub(crate) fn load(&self, path: &Path, stamp: Stamp) -> Result<bool, DecodeError> {
        let decoded = guard(path, || self.decode(path));
        let mut entries = self.entries.lock();
        let Some(why) = entries.is_loading(path, stamp) else {
            // Two threads may have loaded it at once.
            let ready = matches!(entries.map.get(path),
                Some((known, Entry::Ready { .. })) if *known == stamp);
            return decoded.map(|_| ready);
        };
        entries.remove(path);
        let clip = match decoded {
            Ok(Some(samples)) => Clip {
                samples: samples.into_boxed_slice(),
            },
            Ok(None) => {
                entries.map.insert(path.to_owned(), (stamp, Entry::Stream));
                return Ok(false);
            }
            Err(error) => {
                entries.map.insert(path.to_owned(), (stamp, Entry::Stream));
                return Err(error);
            }
        };
        let bytes = clip.bytes();
        if why == Load::Ahead && entries.bytes + bytes > self.budget {
            return Ok(false);
        }
        while entries.bytes + bytes > self.budget {
            let oldest = entries
                .map
                .iter()
                .filter_map(|(path, (_, entry))| match entry {
                    Entry::Ready { last_used, .. } => Some((*last_used, path)),
                    _ => None,
                })
                .min();
            let Some(oldest) = oldest.map(|(_, path)| path.clone()) else {
                break;
            };
            entries.remove(&oldest);
        }
        entries.clock += 1;
        let entry = Entry::Ready {
            clip: Arc::new(clip),
            last_used: entries.clock,
        };
        entries.bytes += bytes;
        entries.map.insert(path.to_owned(), (stamp, entry));
        Ok(true)
    }

    fn decode(&self, path: &Path) -> Result<Option<Vec<f32>>, DecodeError> {
        let mut reader = SoundReader::open(path, self.sample_rate)?;
        let mut samples = Vec::new();
        while let Some(block) = reader.next_block()? {
            samples.extend_from_slice(block);
            let too_long = (samples.len() / STEREO) as u64 > self.max_frames;
            if too_long || self.cancelled.load(Ordering::Relaxed) {
                return Ok(None);
            }
        }
        Ok(Some(samples))
    }

    /// Forgets a file, for example because it was deleted, also while it is queued or decoded.
    pub(crate) fn forget(&self, path: &Path) {
        let mut entries = self.entries.lock();
        entries.queued.remove(path);
        entries.remove(path);
    }

    pub(crate) fn bytes(&self) -> usize {
        self.entries.lock().bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::constant_wav;

    fn begin(cache: &ClipCache, path: &Path, why: Load) -> bool {
        cache.queue(path, why) && cache.begin_queued(path, Stamp::of(path).ok())
    }

    fn load(cache: &ClipCache, path: &Path, why: Load) -> bool {
        begin(cache, path, why) && cache.load(path, Stamp::of(path).unwrap()).unwrap()
    }

    fn cached(cache: &ClipCache, path: &Path) -> bool {
        cache.get(path, Stamp::of(path).unwrap()).is_some()
    }

    #[test]
    fn the_least_recently_used_clip_is_evicted() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<_> = ["a", "b", "c"]
            .iter()
            .map(|name| constant_wav(dir.path(), name, 0.1, 100))
            .collect();
        // Room for two clips of 800 bytes.
        let cache = ClipCache::new(48_000, 1_000, 1_700);
        assert!(load(&cache, &files[0], Load::Ahead) && load(&cache, &files[1], Load::Ahead));
        // Loading ahead never evicts.
        assert!(!load(&cache, &files[2], Load::Ahead));
        assert!(cached(&cache, &files[0]));
        assert!(load(&cache, &files[2], Load::Wanted));
        assert!(cached(&cache, &files[0]) && !cached(&cache, &files[1]));
        assert_eq!(cache.bytes(), 1_600);
        cache.forget(&files[0]);
        assert_eq!(cache.bytes(), 800);
    }

    #[test]
    fn long_and_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = constant_wav(dir.path(), "a.wav", 0.1, 2_000);
        let cache = ClipCache::new(48_000, 1_000, usize::MAX);
        assert!(!load(&cache, &path, Load::Wanted));
        // Known to be too long, so it is not decoded again.
        assert!(!begin(&cache, &path, Load::Wanted));
        constant_wav(dir.path(), "a.wav", 0.1, 500);
        assert!(!cached(&cache, &path));
        assert!(load(&cache, &path, Load::Wanted) && cached(&cache, &path));
    }

    #[test]
    fn a_file_forgotten_before_it_is_loaded_stays_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = constant_wav(dir.path(), "a.wav", 0.1, 100);
        let stamp = Stamp::of(&path).unwrap();
        let cache = ClipCache::new(48_000, 1_000, usize::MAX);
        // While it is decoded.
        assert!(begin(&cache, &path, Load::Ahead));
        cache.forget(&path);
        assert!(!cache.load(&path, stamp).unwrap());
        cache.begin(&path, stamp);
        cache.forget(&path);
        assert!(!cache.load(&path, stamp).unwrap());
        // While it waits.
        assert!(cache.queue(&path, Load::Ahead));
        cache.forget(&path);
        assert!(!cache.begin_queued(&path, Some(stamp)));
        assert_eq!(cache.bytes(), 0);
        assert!(!cached(&cache, &path));
        // And it can come back.
        assert!(load(&cache, &path, Load::Ahead) && cached(&cache, &path));
    }

    #[test]
    fn two_threads_loading_one_file_agree() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a", "b"].map(|name| constant_wav(dir.path(), name, 0.1, 100));
        let stamp = Stamp::of(&files[1]).unwrap();
        // Room for one clip.
        let cache = ClipCache::new(48_000, 1_000, 900);
        assert!(load(&cache, &files[0], Load::Ahead));
        cache.forget(&files[0]);
        assert!(begin(&cache, &files[1], Load::Ahead));
        assert!(load(&cache, &files[0], Load::Ahead));
        // Now it is wanted, so whoever finishes first makes room.
        cache.begin(&files[1], stamp);
        assert!(cache.load(&files[1], stamp).unwrap());
        assert!(cache.load(&files[1], stamp).unwrap());
        assert_eq!(cache.bytes(), 800);
        assert!(cached(&cache, &files[1]) && !cached(&cache, &files[0]));
    }
}
