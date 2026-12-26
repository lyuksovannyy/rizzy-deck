//! How often and how recently each row was used ("frecency").
//!
//! Every use adds 1 to a row's weight, and weights halve every [`HALF_LIFE`]. So ten uses last month
//! count about as much as one today. The file holds row ids only, never what was typed.

use deck_core::fs;
use deck_core::renamed;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The time in which a use loses half its weight.
pub const HALF_LIFE: Duration = Duration::from_secs(10 * 24 * 60 * 60);
/// The most points usage can add to a score.
pub const MAX_BOOST: f64 = 30.0;

const MAX_ENTRIES: usize = 1000;
const FORGET_BELOW: f64 = 0.01;

/// The usage of a row.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// How many times it was used in total.
    pub count: u64,
    /// The decayed weight at the time of [`last`](Self::last).
    pub weight: f64,
    /// When it was last used, in seconds since 1970.
    pub last: u64,
}

impl Usage {
    /// The weight at `now` (seconds since 1970).
    pub fn weight_at(&self, now: u64) -> f64 {
        let age = now.saturating_sub(self.last) as f64;
        self.weight * 0.5_f64.powf(age / HALF_LIFE.as_secs_f64())
    }

    /// The points added to a score at `now`: it rises quickly at first and levels off at
    /// [`MAX_BOOST`].
    pub fn boost_at(&self, now: u64) -> f64 {
        MAX_BOOST * (1.0 - 0.7_f64.powf(self.weight_at(now)))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    items: HashMap<String, Usage>,
}

impl File {
    /// Files the rows that were [renamed](renamed) since under the ids they have now. Returns
    /// whether there were any.
    fn rename(&mut self) -> bool {
        let old: Vec<String> = (self.items.keys())
            .filter(|id| *renamed::current(id) != **id)
            .cloned()
            .collect();
        for id in &old {
            if let Some(usage) = self.items.remove(id) {
                let id = renamed::current(id).into_owned();
                self.items.entry(id).or_insert(usage);
            }
        }
        !old.is_empty()
    }
}

/// The usage of all rows. Every method can be called from any thread.
#[derive(Debug)]
pub struct UsageStore {
    inner: Arc<Inner>,
    /// Wakes the thread that writes the file, so that recording never waits for the disk.
    writer: Option<(deck_core::flume::Sender<()>, std::thread::JoinHandle<()>)>,
}

#[derive(Debug)]
struct Inner {
    path: Option<PathBuf>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    file: File,
    dirty: bool,
}

impl UsageStore {
    /// Loads `path`. A file that is missing or damaged starts empty, and the damaged one is kept
    /// under another name. `None` keeps everything in memory, as does a file that cannot be read.
    pub fn open(path: Option<PathBuf>) -> Self {
        let (path, mut file) = match path {
            None => (None, File::default()),
            Some(path) => match fs::load_json_or_set_aside::<File>(&path) {
                Ok(loaded) => (Some(path), loaded.or_default().0),
                Err(error) => {
                    // The next save would replace a file that may be fine.
                    log::warn!("{error}; the palette does not remember what is used this time");
                    (None, File::default())
                }
            },
        };
        let dirty = file.rename();
        let inner = Arc::new(Inner {
            path,
            state: Mutex::new(State { file, dirty }),
        });
        let writer = inner.path.is_some().then(|| {
            let (tx, rx) = deck_core::flume::bounded::<()>(1);
            let inner = Arc::clone(&inner);
            let thread = std::thread::Builder::new()
                .name("palette-usage".into())
                .spawn(move || {
                    while rx.recv().is_ok() {
                        inner.save();
                    }
                });
            thread.map(|thread| (tx, thread))
        });
        let writer = writer.and_then(|spawned| {
            spawned
                .inspect_err(|error| log::warn!("cannot start the usage writer: {error}"))
                .ok()
        });
        Self { inner, writer }
    }

    /// Counts a use of a row now.
    pub fn record(&self, id: &str) {
        self.record_at(id, now());
    }

    fn record_at(&self, id: &str, now: u64) {
        {
            let mut state = self.inner.state.lock();
            let items = &mut state.file.items;
            let usage = items.entry(id.to_owned()).or_insert(Usage {
                count: 0,
                weight: 0.0,
                last: now,
            });
            usage.weight = usage.weight_at(now) + 1.0;
            usage.count += 1;
            usage.last = now;
            items.retain(|_, usage| usage.weight_at(now) >= FORGET_BELOW);
            if items.len() > MAX_ENTRIES {
                let weakest = items
                    .iter()
                    .filter(|(key, _)| *key != id)
                    .min_by(|a, b| a.1.weight_at(now).total_cmp(&b.1.weight_at(now)))
                    .map(|(key, _)| key.clone());
                if let Some(key) = weakest {
                    items.remove(&key);
                }
            }
            state.dirty = true;
        }
        match &self.writer {
            // A full queue means that a save is due anyway.
            Some((wake, _)) => {
                let _ = wake.try_send(());
            }
            None => self.inner.save(),
        }
    }

    /// The usage of a row.
    pub fn get(&self, id: &str) -> Option<Usage> {
        self.inner.state.lock().file.items.get(id).copied()
    }

    /// Forgets a row; returns whether it was known.
    pub fn forget(&self, id: &str) -> bool {
        let mut state = self.inner.state.lock();
        let known = state.file.items.remove(id).is_some();
        state.dirty |= known;
        drop(state);
        if known && let Some((wake, _)) = &self.writer {
            let _ = wake.try_send(());
        }
        known
    }

    /// The boosts of all rows now.
    pub(crate) fn boosts(&self) -> HashMap<String, f64> {
        let now = now();
        let state = self.inner.state.lock();
        let items = state.file.items.iter();
        items
            .map(|(id, usage)| (id.clone(), usage.boost_at(now)))
            .collect()
    }
}

impl Drop for UsageStore {
    fn drop(&mut self) {
        if let Some((wake, thread)) = self.writer.take() {
            drop(wake);
            drop(thread.join());
        }
        self.inner.save();
    }
}

impl Inner {
    fn save(&self) {
        let Some(path) = &self.path else { return };
        let json = {
            let mut state = self.state.lock();
            if !std::mem::take(&mut state.dirty) {
                return;
            }
            deck_core::serde_json::to_vec(&state.file)
        };
        let saved = json
            .map_err(|error| error.to_string())
            .and_then(|json| fs::write_atomic(path, json).map_err(|error| error.to_string()));
        if let Err(error) = saved {
            log::warn!("cannot save which rows were used: {error}");
            self.state.lock().dirty = true;
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    #[test]
    fn weights_decay() {
        let store = UsageStore::open(None);
        for _ in 0..4 {
            store.record_at("a", 100 * DAY);
        }
        let usage = store.get("a").unwrap();
        assert_eq!(usage.count, 4);
        assert!((usage.weight_at(100 * DAY) - 4.0).abs() < 1e-9);
        assert!((usage.weight_at(110 * DAY) - 2.0).abs() < 1e-9);
        // A clock that was set back does not make it heavier.
        assert!((usage.weight_at(90 * DAY) - 4.0).abs() < 1e-9);
        store.record_at("a", 110 * DAY);
        assert!((store.get("a").unwrap().weight - 3.0).abs() < 1e-9);
    }

    #[test]
    fn recent_beats_old_and_the_boost_is_bounded() {
        let at = |weight, last| Usage {
            count: 1,
            weight,
            last,
        };
        assert!(at(1.0, 100 * DAY).boost_at(100 * DAY) > at(3.0, 70 * DAY).boost_at(100 * DAY));
        assert!(at(1e6, 0).boost_at(0) <= MAX_BOOST);
    }

    #[test]
    fn old_rows_are_forgotten() {
        let store = UsageStore::open(None);
        store.record_at("old", 0);
        store.record_at("new", 90 * DAY);
        assert_eq!(store.get("old"), None);
        for i in 0..MAX_ENTRIES + 10 {
            store.record_at(&format!("row {i}"), 90 * DAY);
        }
        assert_eq!(store.inner.state.lock().file.items.len(), MAX_ENTRIES);
    }

    #[test]
    fn renamed_rows_keep_their_usage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        let usage = r#"{ "count": 3, "weight": 2.5, "last": 4000000000 }"#;
        let text = format!(
            r#"{{ "items": {{ "command:soundpad.stop_all": {usage}, "setting:soundpad.volume": {usage},
                 "command:recorder.start": {usage} }} }}"#
        );
        std::fs::write(&path, text).unwrap();
        // The second time from what the first one wrote.
        for _ in 0..2 {
            let store = UsageStore::open(Some(path.clone()));
            for id in [
                "command:soundboard.stop_all",
                "setting:soundboard.volume",
                "command:recorder.start",
            ] {
                assert_eq!(store.get(id).unwrap().count, 3, "{id}");
            }
            assert_eq!(store.inner.state.lock().file.items.len(), 3);
        }
        assert!(!std::fs::read_to_string(&path).unwrap().contains("soundpad"));
    }

    #[test]
    fn it_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("palette/usage.json");
        let store = UsageStore::open(Some(path.clone()));
        store.record("command:a");
        store.record("command:a");
        store.record("command:b");
        assert!(store.forget("command:b"));
        drop(store);
        let store = UsageStore::open(Some(path.clone()));
        assert_eq!(store.get("command:a").unwrap().count, 2);
        assert_eq!(store.get("command:b"), None);
        drop(store);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(UsageStore::open(Some(path)).get("command:a"), None);
    }
}
