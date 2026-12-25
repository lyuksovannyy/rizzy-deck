//! Changes of the library, off the main thread.

use crate::services::Notifier;
use deck_core::flume::{self, Receiver, Sender};
use deck_soundpad::library::{Library, LibraryError};
use deck_soundpad::{Sound, SoundId, Soundpad};
use gpui_kit::App;

type Job = Box<dyn FnOnce(&Soundpad) + Send>;

/// Changes the library in the order it is asked to.
///
/// Every change writes the library file, which may take longer than a frame. A change is given as
/// what to do to the library as it then is, so that two quick ones do not undo each other. What was
/// asked for is still done when the page goes away.
#[derive(Clone)]
pub(super) struct Edits {
    jobs: Sender<Job>,
    notify: Notifier,
}

impl Edits {
    pub fn new(pad: Soundpad, notify: Notifier, cx: &App) -> Self {
        let (jobs, queue) = flume::unbounded::<Job>();
        cx.background_executor()
            .spawn(async move {
                while let Ok(job) = queue.recv_async().await {
                    job(&pad);
                }
            })
            .detach();
        Self { jobs, notify }
    }

    /// Changes the library. The receiver gets what `change` returned, or nothing if it failed, which
    /// the user is told.
    pub fn run<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Library) -> Result<T, LibraryError> + Send + 'static,
    ) -> Receiver<T> {
        let (done, result) = flume::bounded(1);
        let notify = self.notify.clone();
        // The queue ends only with its last sender.
        let _ = self.jobs.send(Box::new(move |pad| {
            match pad.edit_library(change) {
                // Nobody has to wait for it.
                Ok(value) => drop(done.send(value)),
                // Deleted meanwhile, so there is nothing left to change.
                Err(LibraryError::NoSound(_) | LibraryError::NoBoard(_)) => {}
                Err(error) => notify.error("The soundboard was not saved", error),
            }
        }));
        result
    }

    /// Changes one sound.
    pub fn sound(&self, id: &SoundId, change: impl FnOnce(&mut Sound) + Send + 'static) {
        let id = id.clone();
        self.run(move |library| library.update_sound(&id, change));
    }
}
