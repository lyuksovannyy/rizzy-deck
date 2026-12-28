//! Recognizing songs without a sound, a network or a wait.

use crate::services::state::lock;
use crate::services::{FetchPicture, SongBackend};
use deck_core::flume::Sender;
use deck_songs::fake::{FakeClock, FakeService, FakeSound, music};
use deck_songs::{Answer, Clock, ServiceError, SoundError};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// What stands in for Shazam, for what plays, and for the server with the covers. There is no song in it
/// until a test says so. Clones share everything.
#[derive(Clone, Default)]
pub struct FakeSongs {
    answers: Arc<Mutex<Option<Arc<FakeService>>>>,
    state: Arc<Mutex<State>>,
    clock: Arc<SongClock>,
    /// Locked, it lets the covers wait.
    pictures: Arc<Mutex<()>>,
}

#[derive(Default)]
struct State {
    /// The sources that were opened.
    opened: Vec<String>,
    /// Whether each of them is closed.
    closed: Vec<Arc<AtomicBool>>,
    problem: Option<SoundError>,
    is_silent: bool,
    picture: Option<Vec<u8>>,
    /// Those with a picture of their own, by the address.
    pictures: HashMap<String, Vec<u8>>,
    /// The addresses of the covers that were asked for.
    fetched: Vec<String>,
}

impl FakeSongs {
    /// Lets the service give these answers in turn, and after them that there is no match.
    pub fn answer(&self, answers: impl IntoIterator<Item = Result<Answer, ServiceError>>) {
        *lock(&self.answers) = Some(FakeService::new(answers));
    }

    /// Lets the service know one song, which is all it knows.
    pub fn know(&self, song: deck_songs::Song) {
        self.answer([Ok(Answer::Song(Box::new(song)))]);
    }

    fn service(&self) -> Arc<FakeService> {
        lock(&self.answers).get_or_insert_default().clone()
    }

    /// Makes the service wait with its answers, until the sender is dropped or sends.
    pub fn hold(&self) -> Sender<()> {
        self.service().hold()
    }

    /// How many requests the service got since the last [`Self::answer`].
    pub fn asked(&self) -> usize {
        self.service().asked().len()
    }

    /// Lets the time of a recognition pass as it really does, or no longer.
    pub fn take_time(&self, is_slow: bool) {
        self.clock.is_slow.store(is_slow, Ordering::Release);
    }

    /// Lets time pass, such as that between two recognitions.
    pub fn advance(&self, time: Duration) {
        self.clock.fast.advance(time);
    }

    /// Lets nothing play, or something again.
    pub fn silence(&self, is_silent: bool) {
        lock(&self.state).is_silent = is_silent;
    }

    /// Lets no source open, for this reason.
    pub fn refuse(&self, problem: Option<SoundError>) {
        lock(&self.state).problem = problem;
    }

    /// The ids of the sources that were opened.
    pub fn opened(&self) -> Vec<String> {
        lock(&self.state).opened.clone()
    }

    /// Whether something is listened to now.
    pub fn is_listening(&self) -> bool {
        let state = lock(&self.state);
        state.closed.iter().any(|it| !it.load(Ordering::Acquire))
    }

    /// Lets every cover be this file. Without one, none can be loaded.
    pub fn put_picture(&self, file: Vec<u8>) {
        lock(&self.state).picture = Some(file);
    }

    /// Lets the cover with this address be another one.
    pub fn put_picture_at(&self, address: &str, file: Vec<u8>) {
        let pictures = &mut lock(&self.state).pictures;
        pictures.insert(address.to_owned(), file);
    }

    /// Makes the server with the covers wait with its answers, until the guard is dropped.
    pub fn hold_pictures(&self) -> MutexGuard<'_, ()> {
        lock(&self.pictures)
    }

    /// The addresses of the covers that were asked for.
    pub fn fetched(&self) -> Vec<String> {
        lock(&self.state).fetched.clone()
    }

    pub(super) fn backend(&self) -> SongBackend {
        let this = self.clone();
        SongBackend {
            service: Arc::new(self.clone()),
            pictures: Arc::new(self.clone()),
            listen: Some(Arc::new(move |id| {
                let mut state = lock(&this.state);
                state.opened.push(id.to_owned());
                if let Some(problem) = &state.problem {
                    return Err(problem.clone());
                }
                let sound = match state.is_silent {
                    true => Vec::new(),
                    false => music(Duration::from_secs(20)),
                };
                let sound = FakeSound::new(this.clock.clone(), vec![sound]);
                state.closed.push(sound.is_closed());
                Ok(Box::new(sound))
            })),
            clock: Some(self.clock.clone()),
        }
    }
}

impl deck_songs::RecognitionService for FakeSongs {
    fn recognize(
        &self,
        ids: &deck_songs::Ids,
        signature: &deck_songs::Signature,
        cancel: &deck_songs::CancelToken,
    ) -> Result<Answer, ServiceError> {
        self.service().recognize(ids, signature, cancel)
    }
}

impl FetchPicture for FakeSongs {
    fn fetch(&self, address: &str) -> Result<Vec<u8>, String> {
        lock(&self.state).fetched.push(address.to_owned());
        drop(lock(&self.pictures));
        let state = lock(&self.state);
        let picture = state.pictures.get(address).or(state.picture.as_ref());
        picture.cloned().ok_or_else(|| "there is none".into())
    }
}

/// Runs far ahead of the real time, unless it is told to take its time.
#[derive(Default)]
struct SongClock {
    fast: FakeClock,
    is_slow: AtomicBool,
}

impl Clock for SongClock {
    fn steady(&self) -> Duration {
        self.fast.steady()
    }

    fn now(&self) -> SystemTime {
        self.fast.now()
    }

    fn wait(&self, time: Duration, is_answered: Option<&dyn Fn() -> bool>) {
        if self.is_slow.load(Ordering::Acquire) {
            std::thread::sleep(time);
            self.fast.advance(time);
        } else {
            self.fast.wait(time, is_answered);
        }
    }
}
