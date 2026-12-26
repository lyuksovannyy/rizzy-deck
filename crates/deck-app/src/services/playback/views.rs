//! Writes how recordings are watched beside them, on a thread of its own: their folder may be on a slow disk, to
//! which the recorder writes at the same time, and every write waits until it is really there.

use crate::services::Notifier;
use crate::services::state::lock;
use deck_core::flume::Sender;
use deck_recorder::RecorderError;
use deck_recorder::takes::{TakeStore, TakeView};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

struct Order {
    store: TakeStore,
    view: TakeView,
    refused: Sender<RecorderError>,
}

#[derive(Default)]
struct Queue {
    /// One per recording at most: of several changes the last one counts.
    waiting: Vec<Order>,
    /// The folder that is written to now.
    writing: Option<PathBuf>,
    has_worker: bool,
}

impl Queue {
    fn has(&self, folder: &Path) -> bool {
        self.writing.as_deref() == Some(folder)
            || (self.waiting.iter()).any(|order| order.store.folder() == folder)
    }
}

#[derive(Clone)]
pub(super) struct Views {
    shared: Arc<(Mutex<Queue>, Condvar)>,
    notify: Notifier,
}

impl Views {
    pub fn new(notify: &Notifier) -> Self {
        Self {
            shared: Arc::default(),
            notify: notify.clone(),
        }
    }

    /// Writes it soon, after what was given before. A failure goes to `refused`, or to the user if nobody
    /// listens there any more.
    pub fn keep(&self, store: TakeStore, view: TakeView, refused: Sender<RecorderError>) {
        let mut queue = lock(&self.shared.0);
        let folder = store.folder();
        (queue.waiting).retain(|order| order.store.folder() != folder);
        queue.waiting.push(Order {
            store,
            view,
            refused,
        });
        if queue.has_worker {
            return;
        }
        queue.has_worker = true;
        drop(queue);
        let this = self.clone();
        let thread = std::thread::Builder::new().name("deck-views".into());
        if let Err(error) = thread.spawn(move || this.work()) {
            log::warn!("no thread for writing: {error}");
            self.work();
        }
    }

    fn work(&self) {
        let (queue, ended) = &*self.shared;
        loop {
            let order = {
                let mut queue = lock(queue);
                queue.writing = None;
                let order = match queue.waiting.is_empty() {
                    true => None,
                    false => Some(queue.waiting.remove(0)),
                };
                queue.writing = (order.as_ref()).map(|order| order.store.folder().to_owned());
                // Under the lock, so that whoever comes now starts another one.
                queue.has_worker = order.is_some();
                ended.notify_all();
                order
            };
            let Some(order) = order else {
                return;
            };
            // A folder that was deleted meanwhile must not come back.
            if order.store.folder().is_dir()
                && let Err(error) = order.store.save_view(&order.view)
                && let Err(error) = order.refused.send(error)
            {
                let title = "The layout and volumes were not saved";
                self.notify.error(title, error.into_inner());
            }
        }
    }

    /// Forgets what was not written yet for this recording, and waits for what is being written.
    pub fn drop_for(&self, folder: &Path) {
        let mut queue = lock(&self.shared.0);
        (queue.waiting).retain(|order| order.store.folder() != folder);
        while queue.has(folder) {
            let woken = self.shared.1.wait(queue);
            queue = woken.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Waits until everything is written for this recording, or for all. False if that takes too long.
    pub fn finish(&self, folder: Option<&Path>, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        let mut queue = lock(&self.shared.0);
        loop {
            let has_more = match folder {
                Some(folder) => queue.has(folder),
                None => queue.has_worker,
            };
            let left = end.saturating_duration_since(Instant::now());
            if !has_more || left.is_zero() {
                return !has_more;
            }
            let woken = self.shared.1.wait_timeout(queue, left);
            queue = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;
    use deck_core::flume;
    use deck_recorder::takes::{LayoutMode, VIEW_FILE};

    const LIMIT: Duration = Duration::from_secs(30);

    #[test]
    fn the_last_change_is_written_unless_the_recording_goes() {
        let dir = tempfile::tempdir().unwrap();
        let app = Headless::prepare(dir.path()).unwrap();
        let views = Views::new(&app.services.notify);
        let folder = dir.path().join("take");
        std::fs::create_dir(&folder).unwrap();
        let store = TakeStore::open(&folder, false).store;
        let (refused, problems) = flume::unbounded();
        for mode in LayoutMode::ALL {
            let view = TakeView {
                layout: Some(mode),
                ..TakeView::default()
            };
            views.keep(store.clone(), view, refused.clone());
        }
        assert!(views.finish(Some(&folder), LIMIT) && views.finish(None, LIMIT));
        let view = TakeStore::open(&folder, false).view;
        assert_eq!(view.layout, LayoutMode::ALL.last().copied());

        for _ in 0..20 {
            views.keep(store.clone(), TakeView::default(), refused.clone());
        }
        views.drop_for(&folder);
        std::fs::remove_dir_all(&folder).unwrap();
        views.keep(store.clone(), TakeView::default(), refused.clone());
        assert!(views.finish(None, LIMIT));
        assert!(!folder.exists() && problems.is_empty());

        // Something is in the way of the file.
        std::fs::create_dir_all(folder.join(VIEW_FILE).join("x")).unwrap();
        views.keep(store, TakeView::default(), refused);
        assert!(problems.recv_timeout(LIMIT).is_ok());
    }
}
