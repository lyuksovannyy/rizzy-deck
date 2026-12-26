//! What waits for the library, off the main thread.
//!
//! Every change writes the library file, and whoever reads the library meanwhile waits for that. So
//! the page never uses it from the main thread: changes, copies of it, and presses go through the
//! queues here, each in the order it was asked for. What is in them is still done when the page goes
//! away.

use crate::services::Notifier;
use deck_core::flume::{self, Receiver, Sender};
use deck_soundboard::library::{Library, LibraryError};
use deck_soundboard::{Board, BoardId, Sound, SoundId, Soundboard};
use gpui_kit::App;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

type Work = Box<dyn FnOnce(&Soundboard) + Send>;

enum Job {
    Change(Work),
    Read(Sender<Snapshot>),
}

/// The library as it was after a number of changes.
pub(super) struct Snapshot {
    pub boards: Vec<Board>,
    /// The open board.
    pub open: BoardId,
    changes: u64,
}

impl Snapshot {
    pub fn take(pad: &Soundboard) -> Self {
        Self::after(pad, 0)
    }

    fn after(pad: &Soundboard, changes: u64) -> Self {
        pad.library(|library| Self {
            boards: library.boards().to_vec(),
            open: library.current_board().id.clone(),
            changes,
        })
    }
}

/// Changes the library in the order it is asked to.
///
/// A change is given as what to do to the library as it then is, so that two quick ones do not undo
/// each other.
#[derive(Clone)]
pub(super) struct Edits {
    jobs: Sender<Job>,
    /// How many changes were asked for.
    asked: Arc<AtomicU64>,
    notify: Notifier,
}

impl Edits {
    pub fn new(pad: Soundboard, notify: Notifier, cx: &App) -> Self {
        let (jobs, queue) = flume::unbounded();
        cx.background_executor()
            .spawn(async move {
                let mut changes = 0;
                while let Ok(job) = queue.recv_async().await {
                    match job {
                        Job::Change(change) => {
                            change(&pad);
                            changes += 1;
                        }
                        // Nobody has to wait for it.
                        Job::Read(reply) => drop(reply.send(Snapshot::after(&pad, changes))),
                    }
                }
            })
            .detach();
        Self {
            jobs,
            asked: Arc::default(),
            notify,
        }
    }

    /// Changes the library. The receiver gets what `change` returned, or nothing if it failed, which
    /// the user is told.
    pub fn run<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Library) -> Result<T, LibraryError> + Send + 'static,
    ) -> Receiver<T> {
        let (done, result) = flume::bounded(1);
        let notify = self.notify.clone();
        self.asked.fetch_add(1, Ordering::Relaxed);
        // The queue ends only with its last sender.
        let _ = self.jobs.send(Job::Change(Box::new(move |pad| {
            match pad.edit_library(change) {
                // Nobody has to wait for it.
                Ok(value) => drop(done.send(value)),
                // Deleted meanwhile, so there is nothing left to change.
                Err(LibraryError::NoSound(_) | LibraryError::NoBoard(_)) => {}
                Err(error) => notify.error("The soundboard was not saved", error),
            }
        })));
        result
    }

    /// Changes one sound.
    pub fn sound(&self, id: &SoundId, change: impl FnOnce(&mut Sound) + Send + 'static) {
        let id = id.clone();
        self.run(move |library| library.update_sound(&id, change));
    }

    /// Copies the library, after everything that was asked for so far.
    pub fn read(&self) -> Receiver<Snapshot> {
        let (reply, snapshot) = flume::bounded(1);
        let _ = self.jobs.send(Job::Read(reply));
        snapshot
    }

    /// Whether the copy has every change that was asked for. The page shows its own changes at once,
    /// so an older copy would take them back for a moment. Another one follows such a copy, because
    /// the library announces every change, even one that failed.
    pub fn has_all(&self, snapshot: &Snapshot) -> bool {
        snapshot.changes == self.asked.load(Ordering::Relaxed)
    }
}

/// Plays and stops sounds in the order it is asked to: starting one reads the library.
#[derive(Clone)]
pub(super) struct Plays(Sender<Work>);

impl Plays {
    pub fn new(pad: Soundboard, cx: &App) -> Self {
        let (jobs, queue) = flume::unbounded::<Work>();
        cx.background_executor()
            .spawn(async move {
                while let Ok(job) = queue.recv_async().await {
                    job(&pad);
                }
            })
            .detach();
        Self(jobs)
    }

    /// The receiver gets why it failed, or nothing.
    pub fn run<E: ToString>(
        &self,
        act: impl FnOnce(&Soundboard) -> Result<(), E> + Send + 'static,
    ) -> Receiver<String> {
        let (failed, reason) = flume::bounded(1);
        let _ = self.0.send(Box::new(move |pad| {
            if let Err(error) = act(pad) {
                // Nobody has to wait for it.
                let _ = failed.send(error.to_string());
            }
        }));
        reason
    }

    /// Something that cannot fail.
    pub fn tell(&self, act: impl FnOnce(&Soundboard) + Send + 'static) {
        let _ = self.0.send(Box::new(act));
    }
}
