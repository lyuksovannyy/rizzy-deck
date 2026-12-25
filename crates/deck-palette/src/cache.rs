//! A value that is slow to find, such as the installed programs: read from the last run's cache file
//! at once, and found again in the background.

use deck_core::fs;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Goes up when a cached type changes, so that old files are not misread.
const VERSION: u32 = 1;

/// What a [`Catalog`] can hold.
pub trait Cached:
    Serialize + DeserializeOwned + PartialEq + Default + Send + Sync + 'static
{
}
impl<T: Serialize + DeserializeOwned + PartialEq + Default + Send + Sync + 'static> Cached for T {}

/// The cached value. Clones share it.
pub struct Catalog<T> {
    inner: Arc<Inner<T>>,
}

type Scan<T> = Box<dyn Fn() -> T + Send + Sync>;
type Listener = Arc<dyn Fn() + Send + Sync>;

struct Inner<T> {
    scan: Scan<T>,
    file: Option<PathBuf>,
    value: RwLock<Arc<T>>,
    scans: Mutex<Scans>,
    /// Held while scanning, so that an old scan cannot overwrite a newer one.
    scanning: Mutex<()>,
    listeners: Mutex<Vec<Listener>>,
}

#[derive(Default)]
struct Scans {
    in_background: bool,
    last: Option<Instant>,
}

#[derive(Serialize, Deserialize)]
struct Stored<T> {
    version: u32,
    value: T,
}

impl<T: Cached> Catalog<T> {
    /// A catalog filled by `scan`, which has not run yet. Until it has, the value is what `file`
    /// remembers.
    pub fn new(file: Option<PathBuf>, scan: impl Fn() -> T + Send + Sync + 'static) -> Self {
        let value = file.as_ref().and_then(|file| {
            fs::load_json::<Stored<T>>(file)
                .inspect_err(|error| {
                    if !error.is_not_found() {
                        log::info!("{error}; it is made anew");
                    }
                })
                .ok()
                .filter(|stored| stored.version == VERSION)
        });
        Self {
            inner: Arc::new(Inner {
                scan: Box::new(scan),
                file,
                value: RwLock::new(Arc::new(value.map(|s| s.value).unwrap_or_default())),
                scans: Mutex::default(),
                scanning: Mutex::new(()),
                listeners: Mutex::default(),
            }),
        }
    }

    /// A catalog that never changes.
    pub fn fixed(value: T) -> Self
    where
        T: Clone,
    {
        let catalog = Self::new(None, move || value.clone());
        catalog.refresh();
        catalog
    }

    /// The value now. Never waits for a scan.
    pub fn get(&self) -> Arc<T> {
        self.inner.value.read().clone()
    }

    /// Scans on this thread; returns whether anything changed.
    pub fn refresh(&self) -> bool {
        let scanning = self.inner.scanning.lock();
        self.inner.scans.lock().last = Some(Instant::now());
        let value = (self.inner.scan)();
        if *self.get() == value {
            return false;
        }
        if let Some(file) = &self.inner.file {
            let stored = Stored {
                version: VERSION,
                value: &value,
            };
            if let Err(error) = fs::save_json(file, &stored) {
                log::warn!("{error}");
            }
        }
        *self.inner.value.write() = Arc::new(value);
        drop(scanning);
        let listeners = self.inner.listeners.lock().clone();
        for listener in listeners {
            listener();
        }
        true
    }

    /// Scans on a thread of its own, unless the last scan is younger than `age` or one is running.
    /// Cheap enough to call on every keystroke.
    pub fn refresh_if_older(&self, age: Duration) {
        {
            let mut scans = self.inner.scans.lock();
            let fresh = scans.last.is_some_and(|last| last.elapsed() < age);
            if fresh || scans.in_background {
                return;
            }
            scans.in_background = true;
        }
        /// Resets the flag even if the scan panics.
        struct Running<T: Cached>(Catalog<T>);
        impl<T: Cached> Drop for Running<T> {
            fn drop(&mut self) {
                self.0.inner.scans.lock().in_background = false;
            }
        }
        let running = Running(self.clone());
        let spawned = std::thread::Builder::new()
            .name("palette-scan".into())
            .spawn(move || {
                running.0.refresh();
            });
        if let Err(error) = spawned {
            log::warn!("cannot start a scan: {error}");
        }
    }

    /// Calls `listener` after every change, on the thread that found it.
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) {
        self.inner.listeners.lock().push(Arc::new(listener));
    }
}

impl<T> Clone for Catalog<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for Catalog<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Catalog")
            .field("file", &self.inner.file)
            .field("value", &*self.inner.value.read())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn it_is_filled_from_the_file_and_then_scanned() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cache/apps.json");
        let count = Arc::new(AtomicU32::new(1));
        let open = || {
            let count = count.clone();
            Catalog::new(Some(file.clone()), move || count.load(Ordering::SeqCst))
        };
        let first = open();
        assert_eq!(*first.get(), 0);
        assert!(first.refresh());
        assert!(!first.refresh());
        assert_eq!(*first.get(), 1);

        count.store(2, Ordering::SeqCst);
        let second = open();
        assert_eq!(*second.get(), 1, "from the file");
        let (tx, rx) = deck_core::flume::unbounded();
        second.on_change(move || {
            let _ = tx.send(());
        });
        second.refresh_if_older(Duration::from_secs(60));
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(*second.get(), 2);
        count.store(3, Ordering::SeqCst);
        second.refresh_if_older(Duration::from_secs(60));
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    }
}
