//! The moving previews of the list of recordings: made in the background, a few at a time.

use super::{Playback, PlaybackError};
use crate::services::state::lock;
use deck_core::flume::{self, Receiver, Sender};
use deck_recorder::Manifest;
use deck_recorder::RecorderError;
use deck_recorder::takes::{Halt, Preview, Take, cached_preview, forget_preview, preview};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// How many are made at the same time, so that a long list neither starts hundreds of processes nor takes the
/// processor from a game. Each has one ffmpeg at a time, or up to four for a moment if it is an old recording
/// whose files have to be measured.
const AT_ONCE: usize = 2;

type Answer = Result<Preview, PlaybackError>;

/// A preview that was asked for. When this is dropped, it is given up.
pub struct PreviewTask {
    result: Receiver<Answer>,
    halt: Halt,
}

impl PreviewTask {
    /// Gets the preview, or why there is none, once.
    pub fn result(&self) -> Receiver<Answer> {
        self.result.clone()
    }
}

impl Drop for PreviewTask {
    fn drop(&mut self) {
        self.halt.set();
    }
}

struct Order {
    folder: PathBuf,
    manifest: Manifest,
    halt: Halt,
    answer: Sender<Answer>,
}

#[derive(Default)]
struct Queue {
    /// Nobody has looked yet whether these were made before.
    new: Vec<Order>,
    /// These have to be made.
    missing: Vec<(Order, Take)>,
    workers: usize,
    /// The recordings that are worked on.
    running: Vec<(PathBuf, Halt)>,
}

enum Work {
    Look(Order),
    Make(Order, Take),
}

impl Queue {
    /// What is looked up quickly goes first, and what was asked for last: that is what the user looks at.
    fn next(&mut self) -> Option<Work> {
        let is_wanted = |order: &Order| !order.halt.is_set();
        self.new.retain(is_wanted);
        self.missing.retain(|(order, _)| is_wanted(order));
        let new = self.new.pop().map(Work::Look);
        let work = new.or_else(|| {
            self.missing
                .pop()
                .map(|(order, take)| Work::Make(order, take))
        })?;
        let (Work::Look(order) | Work::Make(order, _)) = &work;
        self.running
            .push((order.folder.clone(), order.halt.clone()));
        Some(work)
    }
}

#[derive(Clone)]
pub(super) struct Previews {
    cache: PathBuf,
    /// And whether something of it has ended.
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Previews {
    /// They are kept in this folder.
    pub fn new(cache: PathBuf) -> Self {
        Self {
            cache,
            queue: Arc::default(),
        }
    }

    pub fn ask(&self, playback: &Playback, folder: &Path, manifest: &Manifest) -> PreviewTask {
        let (answer, result) = flume::bounded(1);
        let halt = Halt::default();
        let mut queue = lock(&self.queue.0);
        queue.new.push(Order {
            folder: folder.to_owned(),
            manifest: manifest.clone(),
            halt: halt.clone(),
            answer,
        });
        // They end when there is nothing more to do.
        if queue.workers < AT_ONCE {
            let (this, playback) = (self.clone(), playback.clone());
            let thread = std::thread::Builder::new().name("deck-previews".into());
            match thread.spawn(move || this.work(&playback)) {
                Ok(_) => queue.workers += 1,
                Err(error) => log::warn!("no thread for previews: {error}"),
            }
        }
        PreviewTask { result, halt }
    }

    /// Gives up what is made of this recording, and returns when none of its files is open.
    pub fn stop(&self, folder: &Path) {
        let mut queue = lock(&self.queue.0);
        queue.new.retain(|order| order.folder != folder);
        queue.missing.retain(|(order, _)| order.folder != folder);
        loop {
            let mut running = queue.running.iter().filter(|(of, _)| of == folder);
            let Some((_, halt)) = running.next() else {
                return;
            };
            halt.set();
            let woken = self.queue.1.wait(queue);
            queue = woken.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Deletes the pictures of a recording that is gone.
    pub fn forget(&self, folder: &Path) -> Result<(), RecorderError> {
        // It would write them again.
        self.stop(folder);
        forget_preview(folder, &self.cache)
    }

    fn work(&self, playback: &Playback) {
        loop {
            let work = {
                let mut queue = lock(&self.queue.0);
                let work = queue.next();
                if work.is_none() {
                    // Under the lock, so that whoever asks now starts another one.
                    queue.workers -= 1;
                }
                work
            };
            let (folder, reads) = match &work {
                None => return,
                Some(Work::Look(order) | Work::Make(order, _)) => {
                    let reads = playback.0.reading.begin(&order.folder, &order.halt);
                    (order.folder.clone(), reads)
                }
            };
            // Whoever does not want the answer any more is not there to get it.
            match work {
                None => return,
                // The application quits.
                Some(_) if reads.is_none() => {}
                Some(Work::Look(order)) => match self.look(playback, &order) {
                    Ok((take, None)) => {
                        lock(&self.queue.0).missing.push((order, take));
                    }
                    Ok((_, Some(found))) => drop(order.answer.send(Ok(found))),
                    Err(error) => drop(order.answer.send(Err(error))),
                },
                Some(Work::Make(order, take)) => {
                    let made = playback
                        .media()
                        .and_then(|media| Ok(preview(&*media, &take, &self.cache, &order.halt)?));
                    drop(order.answer.send(made));
                }
            }
            let mut queue = lock(&self.queue.0);
            if let Some(at) = queue.running.iter().position(|(of, _)| *of == folder) {
                queue.running.swap_remove(at);
            }
            drop(queue);
            self.queue.1.notify_all();
        }
    }

    fn look(
        &self,
        playback: &Playback,
        order: &Order,
    ) -> Result<(Take, Option<Preview>), PlaybackError> {
        if playback.is_written(&order.folder) {
            // Its files are others a moment later.
            return Err(PlaybackError::StillWritten);
        }
        let take = Take::load(&order.folder, &order.manifest)?;
        let known = cached_preview(&take, &self.cache);
        Ok((take, known))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;
    use crate::services::playback::tests::write_recording;
    use deck_recorder::takes::fake::{Asked, FakeFile, picture_number};
    use std::time::{Duration, Instant};

    fn made(app: &Headless) -> usize {
        let asked = app.media.asked();
        let made = asked
            .iter()
            .filter(|asked| matches!(asked, Asked::KeyPictures(_)));
        made.count()
    }

    fn get(task: &PreviewTask) -> Answer {
        let result = task.result();
        result.recv_timeout(Duration::from_secs(30)).unwrap()
    }

    #[test]
    fn a_long_list_is_made_a_few_at_a_time() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let slow = FakeFile {
            delay: Duration::from_millis(2),
            end: Duration::from_secs(65),
            ..FakeFile::video(1920, 1080)
        };
        app.media.set_others(slow);
        let playback = &app.services.playback;
        let ask = |n: usize| {
            let take = folder.path().join(format!("takes/{n}"));
            if !take.exists() {
                write_recording(&take);
            }
            playback.preview(&take, &Manifest::load(&take).unwrap())
        };
        let mut tasks: Vec<_> = (0..12).map(ask).collect();
        // Those that are scrolled away are not made.
        tasks.truncate(8);
        let start = Instant::now();
        let mut most = 0;
        while tasks.iter().any(|task| task.result().is_empty()) {
            most = most.max(app.media.open_streams());
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::yield_now();
        }
        assert!((1..=AT_ONCE).contains(&most), "{most} at once");
        assert!((8..=10).contains(&made(&app)), "{} were made", made(&app));
        let first = get(&tasks[0]).unwrap();
        assert_eq!(first.tiles[0].pictures.len(), 10);
        let last = first.tiles[0].pictures.last().and_then(picture_number);
        // At 90 % of 65 seconds, with 60 pictures a second.
        assert_eq!(last, Some(3510));

        // The next time they are there.
        let before = made(&app);
        assert!(get(&ask(0)).is_ok());
        assert_eq!(made(&app), before);
    }

    #[test]
    fn a_deleted_recording_leaves_no_pictures() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.media.set_others(FakeFile::video(1920, 1080));
        let playback = &app.services.playback;
        let take = folder.path().join("take");
        write_recording(&take);
        let manifest = Manifest::load(&take).unwrap();
        let cache = app.services.paths.cache_dir.join("recording-previews");
        let kept = || std::fs::read_dir(&cache).map_or(0, |files| files.count());
        get(&playback.preview(&take, &manifest)).unwrap();
        assert_eq!(kept(), 1);
        playback.forget_preview(&take).unwrap();
        assert_eq!(kept(), 0);

        // It is made just now, by somebody who still wants it.
        app.media.set_others(FakeFile {
            delay: Duration::from_secs(600),
            ..FakeFile::video(1920, 1080)
        });
        let task = playback.preview(&take, &manifest);
        while app.media.open_streams() == 0 {
            std::thread::yield_now();
        }
        playback.stop_preview(&take);
        assert_eq!(app.media.open_streams(), 0);
        assert!(get(&task).is_err());
        playback.forget_preview(&take).unwrap();
        assert_eq!(kept(), 0);
    }

    #[test]
    fn it_says_why_there_is_none() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let take = folder.path().join("take");
        write_recording(&take);
        let manifest = Manifest::load(&take).unwrap();
        // The fake media has no such file.
        let playback = &app.services.playback;
        let failed = get(&playback.preview(&take, &manifest));
        assert!(matches!(failed, Err(PlaybackError::Recorder(_))));
        std::fs::remove_file(take.join("program.mkv")).unwrap();
        let gone = get(&playback.preview(&take, &manifest));
        let nothing = PlaybackError::Recorder(RecorderError::NothingToPlay);
        assert_eq!(gone.unwrap_err().to_string(), nothing.to_string());
    }
}
