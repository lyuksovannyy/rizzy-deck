//! Writing macros without holding up the interface, and the order of the list.
//!
//! One thread writes everything, in the order in which it was changed. What is still being typed is
//! written after a pause, because every write also gives the shortcuts to the desktop anew. When
//! the application quits, what is left is written before the services stop.

use crate::services::{Macros, Services};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, RecvTimeoutError, Sender};
use deck_core::settings::{Section, SettingDescriptor, SettingsStore};
use deck_macros::{Macro, MacroId};
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long typing must rest before it is saved.
const TYPING_PAUSE: Duration = Duration::from_millis(600);
/// How long to wait before trying again what could not be written. It doubles each time, up to
/// [`RETRY_MOST`].
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MOST: Duration = Duration::from_secs(60);
/// How long quitting waits for the last changes.
const QUIT_LIMIT: Duration = Duration::from_secs(3);

/// The order in which the page lists the macros. It has nothing to set on the settings page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacroOrder {
    /// The ids, first to last. Macros that are not here come after them, by name.
    pub order: Vec<String>,
}

impl Section for MacroOrder {
    const NAME: &'static str = "macro_order";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

impl MacroOrder {
    /// Puts macros, which are in the order of their names, into this order.
    pub fn sort(&self, macros: &mut [Macro]) {
        let place = |found: &Macro| {
            let mut ids = self.order.iter();
            ids.position(|id| id == found.id.as_str())
                .unwrap_or(usize::MAX)
        };
        macros.sort_by_cached_key(place);
    }

    /// Remembers the order of this list.
    pub fn store(macros: &[Macro], settings: &SettingsStore) {
        let order = macros.iter().map(|found| found.id.to_string()).collect();
        if let Err(error) = settings.set(&Self { order }) {
            log::error!("the order of the macros could not be stored: {error}");
        }
    }
}

enum Job {
    /// Write what [`Pending`] has for this macro.
    Write {
        id: MacroId,
        due: Instant,
    },
    Flush(Sender<()>),
}

/// The changes that are not on the disk yet: the macro, or `None` to delete it. The number tells a
/// change from a later one.
type Pending = Arc<Mutex<HashMap<MacroId, (u64, Option<Macro>)>>>;

/// A macro was written, or deleted, or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// Which one.
    pub id: MacroId,
    /// Why it is not on the disk.
    pub error: Option<String>,
}

/// Where the page puts its changes. A GPUI global, because the last ones must outlive the page.
#[derive(Clone)]
pub struct Writer {
    jobs: Sender<Job>,
    pending: Pending,
    written: Bus<Written>,
}

impl Global for Writer {}

impl Writer {
    /// Starts the thread and makes it the application's.
    pub fn install(cx: &mut App) {
        let writer = Self::start(Services::global(cx).macros.clone());
        let quitting = writer.clone();
        cx.on_app_quit(move |_| {
            // Not in the future: the services stop right after this.
            quitting.flush(QUIT_LIMIT);
            async {}
        })
        .detach();
        cx.set_global(writer);
    }

    fn start(macros: Macros) -> Self {
        let (jobs, receiver) = flume::unbounded();
        let writer = Self {
            jobs,
            pending: Pending::default(),
            written: Bus::new(),
        };
        let (pending, written) = (writer.pending.clone(), writer.written.clone());
        let spawned = std::thread::Builder::new()
            .name("macro writer".into())
            .spawn(move || run(&receiver, &pending, &macros, &written));
        if let Err(error) = spawned {
            log::error!("macros cannot be saved: {error}");
        }
        writer
    }

    /// Saves a macro: now, or once the user has stopped typing.
    pub fn save(&self, makro: Macro, typing: bool) {
        let id = makro.id.clone();
        self.change(id, Some(makro), typing);
    }

    /// Deletes a macro, together with what was not saved yet.
    pub fn delete(&self, id: MacroId) {
        self.change(id, None, false);
    }

    fn change(&self, id: MacroId, new: Option<Macro>, typing: bool) {
        {
            let mut pending = lock(&self.pending);
            let entry = pending.entry(id.clone()).or_default();
            *entry = (entry.0 + 1, new);
        }
        let mut due = Instant::now();
        if typing {
            due += TYPING_PAUSE;
        }
        self.send(Job::Write { id, due });
    }

    /// Tries again to write what could not be written.
    pub fn retry(&self) {
        let ids: Vec<MacroId> = lock(&self.pending).keys().cloned().collect();
        for id in ids {
            let due = Instant::now();
            self.send(Job::Write { id, due });
        }
    }

    /// The macros as they are with the changes that are not written yet.
    pub fn overlay(&self, macros: &mut Vec<Macro>) {
        for (id, (_, change)) in lock(&self.pending).iter() {
            let place = macros.iter().position(|found| found.id == *id);
            match (place, change) {
                (Some(place), Some(changed)) => macros[place] = changed.clone(),
                (Some(place), None) => {
                    macros.remove(place);
                }
                (None, Some(new)) => macros.push(new.clone()),
                (None, None) => {}
            }
        }
    }

    /// Saves everything now and waits for it. False if that takes longer than `limit`.
    pub fn flush(&self, limit: Duration) -> bool {
        let (done, is_done) = flume::bounded(1);
        self.send(Job::Flush(done));
        is_done.recv_timeout(limit).is_ok()
    }

    /// What became of the changes.
    pub fn subscribe(&self) -> Receiver<Written> {
        self.written.subscribe()
    }

    fn send(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            log::error!("a macro was not saved: the thread for it is gone");
        }
    }
}

/// Locks even after another thread panicked: the map is whole at any time.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run(jobs: &Receiver<Job>, pending: &Pending, macros: &Macros, written: &Bus<Written>) {
    // Whether it is on the disk.
    let write = |id: &MacroId| {
        let Some((number, change)) = lock(pending).get(id).cloned() else {
            return true;
        };
        let result = match change {
            Some(makro) => macros.save(makro),
            None => macros.delete(id).map(drop),
        };
        let is_written = result.is_ok();
        if is_written {
            let mut pending = lock(pending);
            if pending.get(id).is_some_and(|(latest, _)| *latest == number) {
                pending.remove(id);
            }
        }
        let error = result.err().map(|error| error.to_string());
        written.publish(Written {
            id: id.clone(),
            error,
        });
        is_written
    };
    // When to write what, and how often that has failed.
    let mut waiting: HashMap<MacroId, (Instant, u32)> = HashMap::new();
    loop {
        let next = match waiting.values().map(|(due, _)| *due).min() {
            Some(due) => jobs.recv_deadline(due),
            None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let mut flush = None;
        let mut end = false;
        match next {
            Ok(Job::Write { id, due }) => {
                waiting.insert(id, (due, 0));
            }
            Ok(Job::Flush(done)) => flush = Some(done),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => end = true,
        }
        let now = Instant::now();
        let due: Vec<MacroId> = if end || flush.is_some() {
            // Everything, whether or not its time has come.
            lock(pending).keys().cloned().collect()
        } else {
            let due = waiting.iter().filter(|(_, (due, _))| *due <= now);
            due.map(|(id, _)| id.clone()).collect()
        };
        for id in due {
            let failures = waiting.remove(&id).map_or(0, |(_, failures)| failures);
            if !write(&id) {
                waiting.insert(id, (Instant::now() + pause(failures), failures + 1));
            }
        }
        if let Some(done) = flush {
            // Fails when the one who asked has given up.
            let _ = done.send(());
        }
        if end {
            break;
        }
    }
}

/// How long to wait after a macro could not be written, when that has failed this often before.
fn pause(failures: u32) -> Duration {
    RETRY_FIRST
        .saturating_mul(2_u32.saturating_pow(failures))
        .min(RETRY_MOST)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;

    #[test]
    fn new_macros_come_after_the_ordered_ones() {
        let named = |name: &str| Macro {
            id: MacroId::new(name),
            ..Macro::new(name)
        };
        let mut macros = ["a", "b", "c", "d"].map(named);
        let order = MacroOrder {
            order: vec!["d".into(), "gone".into(), "b".into()],
        };
        order.sort(&mut macros);
        let ids: Vec<_> = macros.iter().map(|found| found.id.as_str()).collect();
        assert_eq!(ids, ["d", "b", "a", "c"]);
    }

    #[test]
    fn changes_are_seen_before_and_written_after_a_pause_or_at_the_end() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let macros = app.services.macros.clone();
        let names = || -> Vec<String> {
            let list = macros.list();
            list.iter().map(|found| found.name.clone()).collect()
        };
        let writer = Writer::start(macros.clone());
        let written = writer.subscribe();
        let mut makro = Macro::new("A");
        writer.save(makro.clone(), true);
        makro.name = "Ab".into();
        writer.save(makro.clone(), true);
        let mut seen = Vec::new();
        writer.overlay(&mut seen);
        assert_eq!(seen, [makro.clone()]);
        assert!(names().is_empty());
        assert!(writer.flush(Duration::from_secs(20)));
        assert_eq!(names(), ["Ab"]);
        // Both changes were one write.
        assert_eq!(written.try_iter().count(), 1);

        // Like `delete`, but not before it was looked at.
        writer.change(makro.id.clone(), None, true);
        writer.overlay(&mut seen);
        assert!(seen.is_empty());
        assert!(writer.flush(Duration::from_secs(20)));
        assert!(names().is_empty());

        // What cannot be written stays, and is written later.
        let place = folder.path().join("blocked");
        let files = app.services.paths.data_subdir("macros").unwrap();
        std::fs::rename(&files, &place).unwrap();
        std::fs::write(&files, "in the way").unwrap();
        writer.save(makro.clone(), false);
        assert!(writer.flush(Duration::from_secs(20)));
        assert!(written.try_iter().any(|written| written.error.is_some()));
        writer.overlay(&mut seen);
        assert_eq!(seen, [makro.clone()]);
        // A flush tries all of it again, which is the last chance when the application quits.
        let other = Macro::new("B");
        writer.save(other.clone(), false);
        assert!(writer.flush(Duration::from_secs(20)));
        let failed: Vec<_> = written.try_iter().map(|written| written.id).collect();
        assert!(failed.contains(&makro.id) && failed.contains(&other.id));
        std::fs::remove_file(&files).unwrap();
        std::fs::rename(&place, &files).unwrap();
        assert!(writer.flush(Duration::from_secs(20)));
        assert_eq!(names(), ["Ab", "B"]);
        let mut rest = Vec::new();
        writer.overlay(&mut rest);
        assert!(rest.is_empty());
    }

    #[test]
    fn what_failed_is_tried_again_by_itself() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let macros = app.services.macros.clone();
        let writer = Writer::start(macros.clone());
        let written = writer.subscribe();
        let files = app.services.paths.data_subdir("macros").unwrap();
        std::fs::remove_dir(&files).unwrap();
        std::fs::write(&files, "in the way").unwrap();
        writer.save(Macro::new("A"), false);
        let patience = Duration::from_secs(20);
        assert!(written.recv_timeout(patience).unwrap().error.is_some());
        std::fs::remove_file(&files).unwrap();
        // Nobody asks.
        assert_eq!(written.recv_timeout(patience).unwrap().error, None);
        assert_eq!(macros.list().len(), 1);

        assert_eq!(pause(0), RETRY_FIRST);
        assert_eq!(pause(1), RETRY_FIRST * 2);
        assert_eq!(pause(1000), RETRY_MOST);
    }
}
