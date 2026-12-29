//! Saving edited media in the background: one file or set of files after the other, as each takes what the
//! computer has.
//!
//! It knows nothing about recordings. [`Exports::add`] takes any work; [`Playback::save`](super::Playback::save)
//! makes one of an edited recording.
//!
//! - A save waits for the ones before it, and while something is being recorded, which needs the encoders
//!   more. The user can start it all the same ([`Exports::start_now`]).
//! - Every change is told to [`Exports::events`]. How a save ended stays in [`Exports::list`] until it is
//!   dismissed. The user is also told by a notice, as the window may be closed.
//! - Quitting ends what is being saved. Ask [`Exports::is_busy`] before.

use super::state::lock;
use super::{Level, Notice, Notifier, PlaybackError};
use deck_core::bus::Bus;
use deck_core::flume::Receiver;
use deck_recorder::RecorderError;
use deck_recorder::takes::{Halt, SaveEnd, SaveProgress, Saved};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How often it looks whether what a save waits for is over.
const LOOK: Duration = Duration::from_millis(250);
/// How many that ended are kept.
const KEPT: usize = 20;

/// Which save it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExportId(u64);

impl ExportId {
    /// Its number, to tell apart what is drawn for each.
    pub fn number(self) -> u64 {
        self.0
    }
}

/// Saves something. It is called again if the user tries again. It blocks, calls the second argument a few times
/// a second, and ends early when the first is set, with nothing changed.
pub type ExportWork = Arc<
    dyn Fn(&Halt, &mut dyn FnMut(SaveProgress)) -> Result<SaveEnd, PlaybackError> + Send + Sync,
>;

/// How a save is doing.
#[derive(Debug, Clone)]
pub enum ExportState {
    /// Others are before it.
    Waiting,
    /// It starts when the recording that is running stops, or with [`Exports::start_now`].
    Held,
    /// It is being written.
    Running(SaveProgress),
    /// It was cancelled, and will have ended in a moment.
    Stopping,
    /// Everything is there.
    Saved(Saved),
    /// The user did not want it any more. Nothing has changed.
    Cancelled,
    /// It did not work. Nothing has changed.
    Failed(Arc<PlaybackError>),
}

impl ExportState {
    /// Whether nothing more will happen to it.
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Saved(_) | Self::Cancelled | Self::Failed(_))
    }
}

/// A save, as it is now.
#[derive(Debug, Clone)]
pub struct Export {
    /// Which one.
    pub id: ExportId,
    /// What it is, for the user, such as "Version 3 of Recording, today 13:52".
    pub title: String,
    /// The folder of what is saved, which is not to be deleted meanwhile.
    pub folder: PathBuf,
    /// Whether it overwrites the very files that changes count from, so that nothing more may be changed until it
    /// is over.
    pub is_in_place: bool,
    /// How it is doing.
    pub state: ExportState,
}

struct Entry {
    export: Export,
    work: ExportWork,
    halt: Halt,
    /// The user does not want to wait for the recording.
    is_urgent: bool,
    /// Whoever asked for it tells the user how it ended.
    is_quiet: bool,
}

#[derive(Default)]
struct Queue {
    entries: Vec<Entry>,
    last_id: u64,
    has_worker: bool,
    /// The application quits.
    is_ended: bool,
}

impl Queue {
    fn find(&mut self, id: ExportId) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| entry.export.id == id)
    }

    fn has(&self, folder: &Path) -> bool {
        let open = self.entries.iter().map(|entry| &entry.export);
        { open }.any(|export| export.folder == folder && !export.state.is_over())
    }
}

struct Inner {
    /// And whether something of it changed.
    queue: Mutex<Queue>,
    changed: Condvar,
    events: Bus<Export>,
    notify: Notifier,
    /// Whether something is being recorded.
    is_recording: Box<dyn Fn() -> bool + Send + Sync>,
}

/// The queue. Clones share it; any thread may use it, and only what says so blocks.
#[derive(Clone)]
pub struct Exports(Arc<Inner>);

impl Exports {
    pub(super) fn new(
        notify: &Notifier,
        is_recording: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Inner {
            queue: Mutex::default(),
            changed: Condvar::new(),
            events: Bus::with_capacity(256),
            notify: notify.clone(),
            is_recording: Box::new(is_recording),
        }))
    }

    /// Adds something to be saved, as the last one.
    pub fn add(
        &self,
        title: impl Into<String>,
        folder: impl Into<PathBuf>,
        work: ExportWork,
    ) -> ExportId {
        self.push(title.into(), folder.into(), (false, false), work)
    }

    /// The same for something whose end the user hears of from whoever asked for it. It is forgotten when it is over.
    /// `what` is the file, or the folder.
    pub fn add_quietly(
        &self,
        title: impl Into<String>,
        what: impl Into<PathBuf>,
        work: ExportWork,
    ) -> ExportId {
        self.push(title.into(), what.into(), (false, true), work)
    }

    /// The same for something that [overwrites](Export::is_in_place) what it is made of.
    pub fn add_in_place(
        &self,
        title: impl Into<String>,
        folder: impl Into<PathBuf>,
        work: ExportWork,
    ) -> ExportId {
        self.push(title.into(), folder.into(), (true, false), work)
    }

    fn push(
        &self,
        title: String,
        folder: PathBuf,
        (is_in_place, is_quiet): (bool, bool),
        work: ExportWork,
    ) -> ExportId {
        let mut queue = lock(&self.0.queue);
        queue.last_id += 1;
        let id = ExportId(queue.last_id);
        let state = match queue.is_ended {
            true => ExportState::Cancelled,
            false => ExportState::Waiting,
        };
        queue.entries.push(Entry {
            export: Export {
                id,
                title,
                folder,
                is_in_place,
                state: state.clone(),
            },
            work,
            halt: Halt::default(),
            is_urgent: false,
            is_quiet,
        });
        self.set(&mut queue, id, state);
        self.work_on(&mut queue);
        id
    }

    /// Everything that is saved or waits, in this order, and what ended and was not dismissed.
    pub fn list(&self) -> Vec<Export> {
        let queue = lock(&self.0.queue);
        queue
            .entries
            .iter()
            .map(|entry| entry.export.clone())
            .collect()
    }

    /// One of them.
    pub fn get(&self, id: ExportId) -> Option<Export> {
        lock(&self.0.queue)
            .find(id)
            .map(|entry| entry.export.clone())
    }

    /// Every change from now on, each with all there is to know about that save.
    pub fn events(&self) -> Receiver<Export> {
        self.0.events.subscribe()
    }

    /// Whether something is being saved or waits for it.
    pub fn is_busy(&self) -> bool {
        let queue = lock(&self.0.queue);
        queue
            .entries
            .iter()
            .any(|entry| !entry.export.state.is_over())
    }

    /// Whether something in this folder is being saved or waits for it.
    pub fn is_saving(&self, folder: &Path) -> bool {
        lock(&self.0.queue).has(folder)
    }

    /// Whether the files in this folder are being overwritten, or will be.
    pub fn is_overwriting(&self, folder: &Path) -> bool {
        let queue = lock(&self.0.queue);
        let mut open = queue.entries.iter().map(|entry| &entry.export);
        open.any(|export| export.is_in_place && export.folder == folder && !export.state.is_over())
    }

    /// Forgets those of this folder that failed or were cancelled: what they were to be made of is not there any
    /// more.
    pub(super) fn forget_failed(&self, folder: &Path) {
        let is_failed = |export: &Export| {
            let state = &export.state;
            export.folder == folder
                && matches!(state, ExportState::Failed(_) | ExportState::Cancelled)
        };
        (lock(&self.0.queue).entries).retain(|entry| !is_failed(&entry.export));
    }

    /// Gives one up. One that is running ends in a moment, unless its files are getting their places already.
    pub fn cancel(&self, id: ExportId) {
        self.cancel_if(|export| export.id == id);
    }

    fn cancel_if(&self, is_it: impl Fn(&Export) -> bool) {
        let mut queue = lock(&self.0.queue);
        let found = queue.entries.iter().map(|entry| &entry.export);
        let found = found.filter(|export| is_it(export) && !export.state.is_over());
        let found: Vec<ExportId> = found.map(|export| export.id).collect();
        for id in found {
            let Some(entry) = queue.find(id) else {
                continue;
            };
            entry.halt.set();
            let state = match entry.export.state {
                ExportState::Waiting | ExportState::Held => ExportState::Cancelled,
                _ => ExportState::Stopping,
            };
            self.set(&mut queue, id, state);
            // Nobody else dismisses one that never began.
            (queue.entries).retain(|entry| {
                entry.export.id != id || !entry.is_quiet || !entry.export.state.is_over()
            });
        }
    }

    /// Does not wait for the recording to stop.
    pub fn start_now(&self, id: ExportId) {
        if let Some(entry) = lock(&self.0.queue).find(id) {
            entry.is_urgent = true;
        }
        self.0.changed.notify_all();
    }

    /// Tries one again that failed or was cancelled, as the last one.
    pub fn try_again(&self, id: ExportId) {
        let mut queue = lock(&self.0.queue);
        let mut all = queue.entries.iter();
        let at = all.position(|entry| {
            let state = &entry.export.state;
            entry.export.id == id
                && matches!(state, ExportState::Failed(_) | ExportState::Cancelled)
        });
        let Some(at) = at.filter(|_| !queue.is_ended) else {
            return;
        };
        let mut entry = queue.entries.remove(at);
        entry.halt = Halt::default();
        queue.entries.push(entry);
        self.set(&mut queue, id, ExportState::Waiting);
        self.work_on(&mut queue);
    }

    /// Forgets one that is over.
    pub fn dismiss(&self, id: ExportId) {
        let mut queue = lock(&self.0.queue);
        (queue.entries).retain(|entry| entry.export.id != id || !entry.export.state.is_over());
    }

    /// Gives up everything that is saved of this folder, and returns when nothing of it is written any more:
    /// before the folder is deleted. Not for the main thread.
    pub fn give_up(&self, folder: &Path) {
        self.cancel_if(|export| export.folder == folder);
        let mut queue = lock(&self.0.queue);
        while queue.has(folder) {
            let woken = self.0.changed.wait(queue);
            queue = woken.unwrap_or_else(PoisonError::into_inner);
        }
        queue.entries.retain(|entry| entry.export.folder != folder);
    }

    /// The application quits: nothing is saved any more. It does not wait.
    pub(super) fn end(&self) {
        lock(&self.0.queue).is_ended = true;
        self.cancel_if(|_| true);
    }

    /// Waits, after [`Self::end`], until nothing is written any more. False if that takes too long.
    pub(super) fn finish(&self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        let mut queue = lock(&self.0.queue);
        while queue.has_worker {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let woken = self.0.changed.wait_timeout(queue, left);
            queue = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }

    fn set(&self, queue: &mut Queue, id: ExportId, state: ExportState) {
        let Some(entry) = queue.find(id) else { return };
        entry.export.state = state;
        self.0.events.publish(entry.export.clone());
        self.0.changed.notify_all();
    }

    /// Starts the thread that saves, if there is none. It ends when there is nothing to do.
    fn work_on(&self, queue: &mut Queue) {
        if queue.has_worker || queue.is_ended {
            return;
        }
        let this = self.clone();
        let thread = std::thread::Builder::new().name("deck-exports".into());
        match thread.spawn(move || this.work()) {
            Ok(_) => queue.has_worker = true,
            Err(error) => {
                let Some(id) = queue.entries.last().map(|entry| entry.export.id) else {
                    return;
                };
                let what = "starting to save".to_owned();
                let error = RecorderError::Io {
                    what,
                    source: error,
                };
                let failed = ExportState::Failed(Arc::new(error.into()));
                self.set(queue, id, failed);
            }
        }
    }

    fn work(&self) {
        while let Some((id, work, halt)) = self.next() {
            let mut progress = |progress| {
                let mut queue = lock(&self.0.queue);
                // Not after it was cancelled.
                if matches!(queue.find(id), Some(entry) if matches!(entry.export.state, ExportState::Running(_)))
                {
                    self.set(&mut queue, id, ExportState::Running(progress));
                }
            };
            // Whatever happens in it, the others still get their turn.
            let run = std::panic::AssertUnwindSafe(|| work(&halt, &mut progress));
            let result = std::panic::catch_unwind(run).unwrap_or_else(|_| {
                let source = std::io::Error::other("it crashed, the log says where");
                let what = "saving".to_owned();
                Err(RecorderError::Io { what, source }.into())
            });
            let state = match result {
                Ok(SaveEnd::Saved(saved)) => ExportState::Saved(saved),
                Ok(SaveEnd::Cancelled) => ExportState::Cancelled,
                Err(_) if halt.is_set() => ExportState::Cancelled,
                Err(error) => ExportState::Failed(Arc::new(error)),
            };
            let mut queue = lock(&self.0.queue);
            self.tell(&mut queue, id, &state);
            self.set(&mut queue, id, state);
            (queue.entries).retain(|entry| entry.export.id != id || !entry.is_quiet);
            let over = |entry: &Entry| entry.export.state.is_over();
            if queue.entries.iter().filter(|entry| over(entry)).count() > KEPT
                && let Some(oldest) = queue.entries.iter().position(over)
            {
                queue.entries.remove(oldest);
            }
        }
    }

    fn tell(&self, queue: &mut Queue, id: ExportId, state: &ExportState) {
        let Some(entry) = queue.find(id).filter(|entry| !entry.is_quiet) else {
            return;
        };
        let title = &entry.export.title;
        let notice = match state {
            ExportState::Saved(Saved {
                damage: Some((file, problem)),
                ..
            }) => {
                let file = file.file_name().unwrap_or(file.as_os_str());
                let body = format!(
                    "{title}. {} is damaged or was cut off, so a part of it is missing in what was saved. Keep the \
                     old files. ({problem})",
                    file.display()
                );
                Notice::new(Level::Warning, "Saved, but not all of it", body)
            }
            ExportState::Saved(_) => Notice::new(Level::Success, "Saved", title.as_str()),
            ExportState::Failed(error) => {
                let what = format!("Not saved: {title}");
                Notice::new(Level::Error, what, super::sentence(&error.to_string()))
            }
            _ => return,
        };
        self.0
            .notify
            .show(notice.with_tag(format!("export {}", id.0)));
    }

    /// Waits for the next one that can begin. `None` if there is none, and then the thread is not counted any
    /// more.
    fn next(&self) -> Option<(ExportId, ExportWork, Halt)> {
        let mut queue = lock(&self.0.queue);
        loop {
            let is_waiting = |entry: &&Entry| {
                matches!(entry.export.state, ExportState::Waiting | ExportState::Held)
            };
            if !queue.entries.iter().any(|entry| is_waiting(&entry)) {
                queue.has_worker = false;
                self.0.changed.notify_all();
                return None;
            }
            // The recorder is asked without the lock: it has locks of its own.
            drop(queue);
            let is_recording = (self.0.is_recording)();
            queue = lock(&self.0.queue);
            let mut waiting = queue.entries.iter().filter(is_waiting);
            let next = waiting.find(|entry| entry.is_urgent || !is_recording);
            if let Some(entry) = next {
                let next = (entry.export.id, entry.work.clone(), entry.halt.clone());
                let progress = SaveProgress::default();
                self.set(&mut queue, next.0, ExportState::Running(progress));
                return Some(next);
            }
            let free = queue.entries.iter().filter(is_waiting);
            let free = free.filter(|entry| matches!(entry.export.state, ExportState::Waiting));
            let ids: Vec<ExportId> = free.map(|entry| entry.export.id).collect();
            for id in ids {
                self.set(&mut queue, id, ExportState::Held);
            }
            let woken = self.0.changed.wait_timeout(queue, LOOK);
            queue = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::Request;
    use deck_core::flume;
    use std::sync::atomic::{AtomicBool, Ordering};

    const LIMIT: Duration = Duration::from_secs(30);

    struct Rig {
        exports: Exports,
        events: Receiver<Export>,
        requests: Receiver<Request>,
        is_recording: Arc<AtomicBool>,
    }

    fn rig() -> Rig {
        let (sender, requests) = flume::unbounded();
        let is_recording = Arc::<AtomicBool>::default();
        let asked = is_recording.clone();
        let is_it = move || asked.load(Ordering::SeqCst);
        let exports = Exports::new(&Notifier::new(sender), is_it);
        Rig {
            events: exports.events(),
            exports,
            requests,
            is_recording,
        }
    }

    impl Rig {
        fn until(&self, id: ExportId, what: &str, is_it: impl Fn(&ExportState) -> bool) {
            let end = Instant::now() + LIMIT;
            while !self
                .exports
                .get(id)
                .is_some_and(|export| is_it(&export.state))
            {
                assert!(Instant::now() < end, "waited too long until it {what}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn notices(&self) -> Vec<Notice> {
            let notices = self
                .requests
                .try_iter()
                .filter_map(|request| match request {
                    Request::Notify(notice) => Some(notice),
                    _ => None,
                });
            notices.collect()
        }
    }

    fn saved() -> SaveEnd {
        SaveEnd::Saved(Saved {
            version: Some(2),
            files: Vec::new(),
            damage: None,
        })
    }

    /// Goes on until it gets something, or is stopped.
    fn slow() -> (ExportWork, flume::Sender<()>) {
        let (go, goes) = flume::unbounded();
        let work: ExportWork = Arc::new(move |halt: &Halt, progress: &mut dyn FnMut(_)| {
            progress(SaveProgress {
                done: 0.5,
                left: None,
            });
            while goes.recv_timeout(Duration::from_millis(1)).is_err() {
                if halt.is_set() {
                    return Ok(SaveEnd::Cancelled);
                }
            }
            Ok(saved())
        });
        (work, go)
    }

    #[test]
    fn one_after_the_other_and_any_can_be_cancelled() {
        let rig = rig();
        let ((first, go), (second, _), (third, go_third)) = (slow(), slow(), slow());
        let first = rig.exports.add("First", "/a", first);
        let second = rig.exports.add("Second", "/a", second);
        let third = rig.exports.add("Third", "/b", third);
        let half = |state: &ExportState| matches!(state, ExportState::Running(p) if p.done == 0.5);
        rig.until(first, "runs", half);
        assert!(matches!(
            rig.exports.get(second).unwrap().state,
            ExportState::Waiting
        ));
        assert!(rig.exports.is_saving(Path::new("/a")) && !rig.exports.is_saving(Path::new("/c")));
        // One that waits is over at once.
        rig.exports.cancel(second);
        assert!(matches!(
            rig.exports.get(second).unwrap().state,
            ExportState::Cancelled
        ));
        go.send(()).unwrap();
        rig.until(first, "is saved", |state| {
            matches!(state, ExportState::Saved(_))
        });
        rig.until(third, "runs", half);
        rig.exports.cancel(third);
        rig.until(third, "ends", |state| {
            matches!(state, ExportState::Cancelled)
        });
        assert!(!rig.exports.is_busy());

        rig.exports.try_again(third);
        rig.until(third, "runs again", half);
        go_third.send(()).unwrap();
        rig.until(third, "is saved", ExportState::is_over);
        let titles: Vec<_> = rig
            .notices()
            .into_iter()
            .map(|notice| notice.body)
            .collect();
        assert_eq!(titles, ["First", "Third"]);

        assert_eq!(rig.exports.list().len(), 3);
        rig.exports.dismiss(first);
        assert_eq!(rig.exports.list().len(), 2);
        let last = rig.events.try_iter().last().unwrap();
        assert!(last.id == third && matches!(last.state, ExportState::Saved(_)));
    }

    #[test]
    fn a_failure_is_told_and_the_next_one_goes_on() {
        let rig = rig();
        let is_repaired = Arc::<AtomicBool>::default();
        let repaired = is_repaired.clone();
        let work: ExportWork =
            Arc::new(
                move |_: &Halt, _: &mut dyn FnMut(_)| match repaired.load(Ordering::SeqCst) {
                    true => Ok(saved()),
                    false => Err(RecorderError::NothingToSave.into()),
                },
            );
        let crash: ExportWork = Arc::new(|_: &Halt, _: &mut dyn FnMut(_)| panic!("on purpose"));
        let failing = rig.exports.add("Broken", "/a", work.clone());
        let crash = rig.exports.add("Crash", "/a", crash);
        for id in [failing, crash] {
            rig.until(id, "fails", |state| matches!(state, ExportState::Failed(_)));
        }
        let notices = rig.notices();
        assert_eq!(notices[0].title, "Not saved: Broken");
        assert_eq!(notices[0].body, "Nothing is left to be saved.");
        is_repaired.store(true, Ordering::SeqCst);
        rig.exports.try_again(failing);
        rig.until(failing, "is saved", |state| {
            matches!(state, ExportState::Saved(_))
        });
        // What is saved is not saved once more.
        rig.exports.try_again(failing);
        assert!(!rig.exports.is_busy());
    }

    #[test]
    fn a_gap_in_what_was_saved_is_told() {
        let rig = rig();
        let work: ExportWork = Arc::new(|_: &Halt, _: &mut dyn FnMut(_)| {
            Ok(SaveEnd::Saved(Saved {
                version: Some(2),
                files: Vec::new(),
                damage: Some(("/a/Screen.mkv".into(), "File ended prematurely".into())),
            }))
        });
        let id = rig.exports.add("Version 2", "/a", work);
        rig.until(id, "is saved", ExportState::is_over);
        let notice = rig.notices().remove(0);
        assert_eq!(notice.level, Level::Warning);
        assert!(
            notice.body.contains("Screen.mkv is damaged"),
            "{}",
            notice.body
        );
    }

    #[test]
    fn it_is_known_what_is_overwritten() {
        let rig = rig();
        let (work, go) = slow();
        let id = rig.exports.add_in_place("Original", "/a", work);
        let is_overwriting = |folder: &str| rig.exports.is_overwriting(Path::new(folder));
        assert!(is_overwriting("/a") && !is_overwriting("/b"));
        go.send(()).unwrap();
        rig.until(id, "is saved", ExportState::is_over);
        assert!(!is_overwriting("/a"));
        rig.exports.add("Version 2", "/a", slow().0);
        assert!(!is_overwriting("/a"));
    }

    #[test]
    fn it_waits_for_a_recording_unless_the_user_does_not() {
        let rig = rig();
        rig.is_recording.store(true, Ordering::SeqCst);
        let work: ExportWork = Arc::new(|_: &Halt, _: &mut dyn FnMut(_)| Ok(saved()));
        let first = rig.exports.add("First", "/a", work.clone());
        let second = rig.exports.add("Second", "/a", work);
        for id in [first, second] {
            rig.until(id, "is held", |state| matches!(state, ExportState::Held));
        }
        rig.exports.start_now(second);
        rig.until(second, "is saved", ExportState::is_over);
        assert!(matches!(
            rig.exports.get(first).unwrap().state,
            ExportState::Held
        ));
        rig.is_recording.store(false, Ordering::SeqCst);
        rig.until(first, "is saved", ExportState::is_over);
    }

    #[test]
    fn nothing_is_saved_of_what_is_deleted_or_after_the_end() {
        let rig = rig();
        let ((first, _go), (second, _go_second)) = (slow(), slow());
        let first = rig.exports.add("First", "/a", first);
        let second = rig.exports.add("Second", "/b", second);
        rig.exports.give_up(Path::new("/a"));
        assert!(rig.exports.get(first).is_none());
        rig.until(second, "runs", |state| {
            matches!(state, ExportState::Running(_))
        });
        rig.exports.end();
        assert!(rig.exports.finish(LIMIT));
        assert!(matches!(
            rig.exports.get(second).unwrap().state,
            ExportState::Cancelled
        ));
        let late = rig.exports.add("Late", "/c", slow().0);
        assert!(!rig.exports.is_busy());
        rig.exports.try_again(late);
        assert!(!rig.exports.is_busy());
    }
}
