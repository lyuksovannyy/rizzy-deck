//! One recognition: listen, ask, perhaps listen a little longer and ask once more.
//!
//! | Rule | |
//! |---|---|
//! | Before the user has said yes | Nothing is opened, nothing is sent |
//! | Requests | At most two: with 5 s of sound, and if that was not enough, with up to 12 s |
//! | At a time | One recognition |
//! | Between two | 10 s from the last request to the next. It listens meanwhile |
//! | In an hour | 30 requests, also after a restart |
//! | After "too many requests" | As long a pause as Shazam says, also after a restart |
//! | After any other error | Nothing is sent again without the user, but for one case: if the connection broke at the first request, the second is still made |
//!
//! They hold for whoever starts it, as nothing else in this crate asks the service.

use crate::fingerprint::Signature;
use crate::limits::Limits;
use crate::sample::{LONGEST, Sample};
use crate::service::{
    Answer, CancelToken, Ids, QUESTION_VERSION, RecognitionService, ServiceError,
};
use crate::settings::SongSettings;
use crate::song::Song;
use deck_core::flume::{self, Receiver, Sender, TryRecvError};
use deck_core::media::AudioRx;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// The name of the thread of a recognition. What a panic says on it may be private.
pub const THREAD: &str = "songs";
/// The same of the thread that asks the service.
pub const ASK_THREAD: &str = "songs-ask";

/// The sound of the first request.
pub const FIRST: Duration = Duration::from_secs(5);
/// The most sound that a recognition takes.
pub const MOST: Duration = LONGEST;
/// How much more sound the second one has at least.
const MORE: Duration = Duration::from_secs(3);
/// How long a source may take to open, be silent, or send nothing.
const PATIENCE: Duration = Duration::from_secs(5);
/// How often there is a look at the sound. A channel holds over half a second.
const TICK: Duration = Duration::from_millis(20);

/// Where the sound comes from. It is closed by dropping it, which happens on the thread that listens,
/// as soon as no more sound is needed.
pub trait Sound: Send {
    /// The channels with the sound. Of several, the loudest is recognized; they are never mixed. Their
    /// number does not change.
    fn taps(&self) -> &[AudioRx];
    /// Whether the device is open. It is asked many times a second.
    fn status(&mut self) -> SoundStatus;
}

/// Whether there is sound to expect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundStatus {
    /// Not yet, for this reason. After 5 s that is a [`SoundError::Device`].
    Opening(String),
    /// Yes.
    Open,
    /// Never again.
    Failed(SoundError),
}

/// What a system can forbid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// To record a microphone or another input.
    Input,
    /// To record what other applications play.
    OtherApps,
}

/// Why there is no sound to recognize. The texts of the variants are whole messages.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SoundError {
    /// The device did not open, or broke.
    #[error("{0}")]
    Device(String),
    /// The chosen source is not there now.
    #[error("{0}")]
    Gone(String),
    /// The system does not allow this to the program.
    #[error("{1}")]
    NoPermission(Access, String),
    /// This system cannot record this source, whoever asks. Another source may work.
    #[error("{0}")]
    Unsupported(String),
}

/// Why a recognition did not come to an answer. The texts are written to be shown through
/// [`deck_core::text::sentence`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecognizeError {
    /// The user has not said yes to [the question](crate::service::QUESTION).
    #[error("recognizing songs with Shazam is not allowed yet")]
    NotAllowed,
    /// Another recognition is running.
    #[error("a song is being recognized already")]
    Busy,
    /// It was cancelled.
    #[error("the recognition was cancelled")]
    Cancelled,
    /// There was only silence.
    #[error("nothing is playing. No request was sent")]
    Silent,
    /// There was sound, but nothing in it stands out.
    #[error("there was no music to recognize. No request was sent")]
    NoMusic,
    /// The source.
    #[error(transparent)]
    Sound(#[from] SoundError),
    /// Shazam asked for a pause. Add "Try again after 14:32." to the text.
    #[error("Shazam takes no more requests from your network for now")]
    RateLimited {
        /// When it is over.
        until: SystemTime,
    },
    /// This app has asked often enough. Add "Try again after 14:32." to the text.
    #[error("that was {} requests in an hour", crate::limits::MOST_PER_HOUR)]
    OwnLimit {
        /// When there may be another.
        until: SystemTime,
    },
    /// Shazam. It is never [`ServiceError::TooMany`], which is [`Self::RateLimited`].
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// Something in this app went wrong.
    #[error("the recognition stopped unexpectedly: {0}")]
    Stopped(String),
}

/// What a recognition is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The source is being opened.
    Opening,
    /// It listens.
    Listening,
    /// It asks. After the first request it listens as well.
    Asking,
    /// The first request was not enough.
    ListeningOn,
    /// There was a request only a moment ago, so it waits before it asks. It has what it needs for that and does
    /// not listen.
    Waiting,
}

/// News of a recognition.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// It does something else now.
    Stage(Stage),
    /// How loud it is, in dBFS, many times a second while it listens. -200 is silence.
    Level(f32),
    /// How much sound there is to recognize the song by, with every [`Self::Level`]. It does not grow while
    /// there is only silence, and [`MOST`] is all that is ever needed.
    Heard(Duration),
    /// It is over, and the source is closed. This is the last event, and another recognition can
    /// start.
    Done(Outcome),
}

/// How a recognition ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The song.
    Found(Box<Song>),
    /// Shazam does not know it.
    NotFound,
    /// There is no answer.
    Failed {
        /// Why.
        error: RecognizeError,
        /// What was sent, if [`Recognizer::try_again`] with it may well work: the song may be over by
        /// now. Keep it in memory only, and only as long as "Try again" is offered.
        again: Option<Signature>,
    },
}

/// The time, which tests replace.
pub trait Clock: Send + Sync {
    /// The time that never jumps, since some moment.
    fn steady(&self) -> Duration;
    /// The time of day.
    fn now(&self) -> SystemTime;
    /// Waits. If there is `is_answered`, a request is running, and it tells whether that is over.
    fn wait(&self, time: Duration, is_answered: Option<&dyn Fn() -> bool>);
}

struct RealClock(Instant);

impl Clock for RealClock {
    fn steady(&self) -> Duration {
        self.0.elapsed()
    }

    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn wait(&self, time: Duration, _: Option<&dyn Fn() -> bool>) {
        std::thread::sleep(time);
    }
}

/// Recognizes songs. There is one in the app, and its clones are the same one: the limits are in it.
#[derive(Clone)]
pub struct Recognizer(Arc<Inner>);

struct Inner {
    service: Arc<dyn RecognitionService>,
    limits: Mutex<Limits>,
    clock: Arc<dyn Clock>,
    is_running: AtomicBool,
}

/// A running recognition. Dropping it cancels it, so that nothing listens that nobody knows of.
#[derive(Debug)]
pub struct Recognition {
    events: Receiver<Event>,
    cancel: CancelToken,
}

impl Recognition {
    /// Its news. The channel closes after [`Event::Done`].
    pub fn events(&self) -> &Receiver<Event> {
        &self.events
    }

    /// Ends it soon, with [`RecognizeError::Cancelled`]. A song that was found just before may still
    /// come.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

impl Drop for Recognition {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Recognizer {
    /// Asks `service`, as often as `limits` allow.
    pub fn new(service: Arc<dyn RecognitionService>, limits: Limits) -> Self {
        Self::with_clock(service, limits, Arc::new(RealClock(Instant::now())))
    }

    /// The same with another time, for tests.
    pub fn with_clock(
        service: Arc<dyn RecognitionService>,
        limits: Limits,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self(Arc::new(Inner {
            service,
            limits: Mutex::new(limits),
            clock,
            is_running: AtomicBool::new(false),
        }))
    }

    /// Starts to listen to what `open` opens. That runs on a thread of its own and may take a moment.
    ///
    /// An error means that nothing was opened: the user has not said yes, one is running, or there may
    /// be no request now.
    pub fn start(
        &self,
        settings: &SongSettings,
        open: impl FnOnce() -> Result<Box<dyn Sound>, SoundError> + Send + 'static,
    ) -> Result<Recognition, RecognizeError> {
        self.run(settings, move |job| job.listen(open))
    }

    /// Sends the signature of a recognition that failed once more. It does not listen.
    ///
    /// Only when the user asks for it.
    pub fn try_again(
        &self,
        settings: &SongSettings,
        signature: Signature,
    ) -> Result<Recognition, RecognizeError> {
        self.run(settings, move |job| job.ask_again(signature))
    }

    /// Whether a recognition is running.
    pub fn is_running(&self) -> bool {
        self.0.is_running.load(Ordering::Acquire)
    }

    fn run(
        &self,
        settings: &SongSettings,
        work: impl FnOnce(&Job) -> Outcome + Send + 'static,
    ) -> Result<Recognition, RecognizeError> {
        if !settings.is_accepted(QUESTION_VERSION) {
            return Err(RecognizeError::NotAllowed);
        }
        let inner = self.0.clone();
        if inner.is_running.swap(true, Ordering::AcqRel) {
            return Err(RecognizeError::Busy);
        }
        let running = Running(inner.clone());
        inner.limits().check(inner.clock.now())?;
        // Not bounded, so that nobody who forgets to read holds the source open.
        let (events, received) = flume::unbounded();
        let cancel = CancelToken::default();
        let job = Job {
            inner,
            ids: Ids::random(),
            cancel: cancel.clone(),
            events,
        };
        let listen = move || {
            let work = AssertUnwindSafe(|| work(&job));
            let outcome =
                catch_unwind(work).unwrap_or_else(|_| failed(stopped("a bug in this app"), None));
            // First, so that whoever hears that it is over can start the next one.
            drop(running);
            job.send(Event::Done(outcome));
        };
        spawn(THREAD, listen)?;
        Ok(Recognition {
            events: received,
            cancel,
        })
    }
}

/// Holds the place of the one recognition there may be.
struct Running(Arc<Inner>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.is_running.store(false, Ordering::Release);
    }
}

impl Inner {
    fn limits(&self) -> MutexGuard<'_, Limits> {
        // They are as good as before if a thread panicked.
        self.limits.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a request came to, and what was sent.
struct Asked {
    signature: Option<Signature>,
    result: Result<Answer, RecognizeError>,
}

#[derive(Clone)]
struct Job {
    inner: Arc<Inner>,
    ids: Ids,
    cancel: CancelToken,
    events: Sender<Event>,
}

impl Job {
    fn send(&self, event: Event) {
        // Nobody may be interested any more.
        let _ = self.events.send(event);
    }

    /// Sends one request, if there may be one.
    fn ask(&self, signature: &Signature) -> Result<Answer, RecognizeError> {
        if self.cancel.is_cancelled() {
            return Err(RecognizeError::Cancelled);
        }
        let inner = &self.inner;
        inner.limits().count(inner.clock.now())?;
        let result = (inner.service).recognize(&self.ids, signature, &self.cancel);
        let result = match result {
            Ok(answer) => {
                inner.limits().answered();
                Ok(answer)
            }
            Err(ServiceError::TooMany { retry_after }) => {
                let until = inner.limits().refused(retry_after, inner.clock.now());
                Err(RecognizeError::RateLimited { until })
            }
            Err(error) => Err(error.into()),
        };
        // It fails in all sorts of ways when it is cancelled.
        if self.cancel.is_cancelled() {
            return Err(RecognizeError::Cancelled);
        }
        result
    }

    /// Asks on another thread, so that this one can go on listening.
    fn start_asking(&self, sample: Sample) -> Result<Receiver<Asked>, RecognizeError> {
        self.send(Event::Stage(Stage::Asking));
        let (sender, asked) = flume::bounded(1);
        let job = self.clone();
        spawn(ASK_THREAD, move || {
            let signature = sample.signature();
            // It is all that is needed from here on.
            drop(sample);
            let result = match &signature {
                Some(signature) => job.ask(signature),
                None => Err(RecognizeError::NoMusic),
            };
            let _ = sender.send(Asked { signature, result });
        })?;
        Ok(asked)
    }

    fn may_ask(&self) -> bool {
        let now = self.inner.clock.now();
        self.inner.limits().wait(now).is_zero()
    }

    fn ask_again(&self, signature: Signature) -> Outcome {
        if !self.may_ask() {
            self.send(Event::Stage(Stage::Waiting));
        }
        while !self.may_ask() && !self.cancel.is_cancelled() {
            self.inner.clock.wait(TICK, None);
        }
        self.send(Event::Stage(Stage::Asking));
        let result = self.ask(&signature);
        outcome(result, Some(signature))
    }

    fn listen(&self, open: impl FnOnce() -> Result<Box<dyn Sound>, SoundError>) -> Outcome {
        self.send(Event::Stage(Stage::Opening));
        let sound = match open() {
            Ok(sound) => sound,
            Err(error) => return failed(error.into(), None),
        };
        let mut ear = Ear::new(sound, self.inner.clock.steady());
        let mut tries = 0;
        // How much sound the next request is made with, and the last one was.
        let mut point = FIRST;
        let mut sent = Duration::ZERO;
        let mut asking: Option<Receiver<Asked>> = None;
        let mut first: Option<Asked> = None;
        loop {
            if self.cancel.is_cancelled() {
                return failed(RecognizeError::Cancelled, None);
            }
            if let Err(error) = ear.listen(self) {
                // The answer to a request on the way still counts.
                ear.sound = None;
                if asking.is_none() {
                    return failed(error, None);
                }
            }

            match asking.as_ref().map(Receiver::try_recv) {
                None | Some(Err(TryRecvError::Empty)) => {}
                Some(Err(TryRecvError::Disconnected)) => {
                    return failed(stopped("a bug in this app"), None);
                }
                Some(Ok(asked)) => {
                    asking = None;
                    let Asked { signature, result } = match first.take() {
                        // Nothing was sent this time, so what the first request came to stands.
                        Some(first) if asked.result == Err(RecognizeError::NoMusic) => first,
                        _ => asked,
                    };
                    let hint = match &result {
                        Ok(Answer::NoMatch { listen_more }) => *listen_more,
                        Err(
                            RecognizeError::NoMusic | RecognizeError::Service(ServiceError::Lost),
                        ) => None,
                        _ => return outcome(result, signature),
                    };
                    let heard = ear.best().duration();
                    let has_more = ear.sound.is_some() || heard >= sent + MORE;
                    if tries == 2 || sent >= LONGEST || !has_more {
                        return outcome(result, signature);
                    }
                    point = second_point(sent, heard, hint);
                    first = Some(Asked { signature, result });
                    self.send(Event::Stage(Stage::ListeningOn));
                }
            }

            if asking.is_none() {
                let best = ear.best();
                let heard = best.duration();
                let is_enough = heard >= point || (ear.sound.is_none() && !heard.is_zero());
                if is_enough && (tries > 0 || self.may_ask()) {
                    sent = heard;
                    tries += 1;
                    let sample = best.clone();
                    if tries == 2 {
                        ear.sound = None;
                    }
                    match self.start_asking(sample) {
                        Ok(asked) => asking = Some(asked),
                        Err(error) => return failed(error, None),
                    }
                }
            }
            let is_answered = asking
                .as_ref()
                .map(|asked| || !asked.is_empty() || asked.is_disconnected());
            let is_answered = is_answered.as_ref().map(|f| f as &dyn Fn() -> bool);
            self.inner.clock.wait(TICK, is_answered);
        }
    }
}

/// How much sound the second request is made with. A hint of the service counts from now.
fn second_point(sent: Duration, heard: Duration, hint: Option<Duration>) -> Duration {
    let point = hint.map_or(LONGEST, |more| heard.saturating_add(more));
    point.max(sent + MORE).min(LONGEST)
}

/// Collects the sound.
struct Ear {
    /// `None` once it is closed.
    sound: Option<Box<dyn Sound>>,
    samples: Vec<Sample>,
    /// When the source was asked for, and whether it has opened since.
    since: Duration,
    is_open: bool,
    /// When the last sound came.
    last: Duration,
}

impl Ear {
    fn new(sound: Box<dyn Sound>, now: Duration) -> Self {
        Self {
            // At least one, so that there is always a best one.
            samples: vec![Sample::new(); sound.taps().len().max(1)],
            sound: Some(sound),
            since: now,
            is_open: false,
            last: now,
        }
    }

    /// Takes what has come, and closes the source when there is enough.
    fn listen(&mut self, job: &Job) -> Result<(), RecognizeError> {
        let Some(sound) = &mut self.sound else {
            return Ok(());
        };
        let now = job.inner.clock.steady();
        let status = sound.status();
        let mut has_new = false;
        for (tap, sample) in sound.taps().iter().zip(&mut self.samples) {
            for chunk in tap.try_iter() {
                sample.push(&chunk);
                has_new = true;
            }
        }
        if has_new {
            self.last = now;
            let levels = self.samples.iter().map(Sample::level);
            job.send(Event::Level(levels.fold(f32::NEG_INFINITY, f32::max)));
            job.send(Event::Heard(self.best().duration()));
        }
        // Before the status: enough is enough, whatever became of the source.
        if self.samples.iter().any(Sample::is_full) {
            self.sound = None;
            return Ok(());
        }
        match status {
            SoundStatus::Failed(error) => return Err(error.into()),
            SoundStatus::Opening(reason) if !self.is_open => {
                if now.saturating_sub(self.since) > PATIENCE {
                    return Err(SoundError::Device(reason).into());
                }
                return Ok(());
            }
            SoundStatus::Open if !self.is_open => {
                self.is_open = true;
                self.since = now;
                self.last = now;
                job.send(Event::Stage(Stage::Listening));
            }
            SoundStatus::Open | SoundStatus::Opening(_) => {}
        }
        let is_silent = self.samples.iter().all(|s| s.duration().is_zero());
        if is_silent && now.saturating_sub(self.since) > PATIENCE {
            return Err(RecognizeError::Silent);
        }
        if !is_silent && now.saturating_sub(self.last) > PATIENCE {
            let reason = "the source stopped sending sound".to_owned();
            return Err(SoundError::Device(reason).into());
        }
        Ok(())
    }

    /// The loudest.
    fn best(&self) -> &Sample {
        let mut best = &self.samples[0];
        for sample in &self.samples[1..] {
            if sample.loudness() > best.loudness() {
                best = sample;
            }
        }
        best
    }
}

fn outcome(result: Result<Answer, RecognizeError>, signature: Option<Signature>) -> Outcome {
    match result {
        Ok(Answer::Song(song)) => Outcome::Found(song),
        Ok(Answer::NoMatch { .. }) => Outcome::NotFound,
        Err(error) => failed(error, signature),
    }
}

fn failed(error: RecognizeError, signature: Option<Signature>) -> Outcome {
    let is_passing = matches!(&error, RecognizeError::Service(error) if error.is_passing());
    let again = signature.filter(|_| is_passing);
    Outcome::Failed { error, again }
}

fn stopped(reason: &str) -> RecognizeError {
    RecognizeError::Stopped(reason.to_owned())
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), RecognizeError> {
    let thread = std::thread::Builder::new().name(name.to_owned());
    match thread.spawn(work) {
        Ok(_) => Ok(()),
        Err(error) => Err(stopped(&format!("cannot start a thread: {error}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeClock, FakeService, FakeSound, music, signature};

    const SECOND: Duration = Duration::from_secs(1);

    struct Setup {
        clock: Arc<FakeClock>,
        service: Arc<FakeService>,
        recognizer: Recognizer,
        settings: SongSettings,
    }

    fn setup(answers: Vec<Result<Answer, ServiceError>>) -> Setup {
        let clock = FakeClock::new();
        let service = FakeService::new(answers);
        let limits = Limits::in_memory();
        Setup {
            recognizer: Recognizer::with_clock(service.clone(), limits, clock.clone()),
            clock,
            service,
            settings: SongSettings {
                accepted: Some(QUESTION_VERSION),
                ..SongSettings::default()
            },
        }
    }

    impl Setup {
        fn sound(&self, sounds: Vec<Vec<f32>>) -> FakeSound {
            FakeSound::new(self.clock.clone(), sounds)
        }

        fn start(&self, sound: FakeSound) -> Result<Recognition, RecognizeError> {
            self.recognizer
                .start(&self.settings, move || Ok(Box::new(sound)))
        }

        /// Listens to 20 s of music and returns the stages and the outcome.
        fn recognize(&self) -> (Vec<Stage>, Outcome) {
            finish(self.start(self.sound(vec![music(20 * SECOND)])).unwrap())
        }

        /// The length of the sound of each request, in seconds.
        fn asked(&self) -> Vec<f64> {
            let asked = self.service.asked();
            asked.iter().map(|(_, sound)| sound.as_secs_f64()).collect()
        }
    }

    fn finish(recognition: Recognition) -> (Vec<Stage>, Outcome) {
        let mut stages = Vec::new();
        loop {
            match recognition.events().recv_timeout(60 * SECOND).unwrap() {
                Event::Stage(stage) => stages.push(stage),
                Event::Level(level) => assert!((-200.0..=0.0).contains(&level)),
                Event::Heard(sound) => assert!(sound <= MOST),
                Event::Done(outcome) => {
                    // Nothing comes after it.
                    assert!(recognition.events().recv_timeout(60 * SECOND).is_err());
                    return (stages, outcome);
                }
            }
        }
    }

    fn song() -> Result<Answer, ServiceError> {
        Ok(Answer::Song(Box::new(Song::new("Title", "Artist"))))
    }

    fn no_match(listen_more: Option<Duration>) -> Result<Answer, ServiceError> {
        Ok(Answer::NoMatch { listen_more })
    }

    fn found() -> Outcome {
        Outcome::Found(Box::new(Song::new("Title", "Artist")))
    }

    fn error(outcome: Outcome) -> RecognizeError {
        match outcome {
            Outcome::Failed { error, .. } => error,
            other => panic!("{other:?}"),
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (0.0..0.1).contains(&(a - b))
    }

    #[test]
    fn a_song_is_found_with_five_seconds() {
        let setup = setup(vec![song()]);
        let sound = setup.sound(vec![music(20 * SECOND)]);
        let is_closed = sound.is_closed();
        let recognition = setup.start(sound).unwrap();
        let (stages, outcome) = finish(recognition);
        assert_eq!(outcome, found());
        assert_eq!(stages, [Stage::Opening, Stage::Listening, Stage::Asking]);
        assert!(is_closed.load(Ordering::Acquire));
        assert!(!setup.recognizer.is_running());
        let asked = setup.asked();
        assert!(asked.len() == 1 && near(asked[0], 5.0), "{asked:?}");
    }

    #[test]
    fn the_second_and_last_request_has_twelve_seconds() {
        let setup = setup(vec![]);
        let (stages, outcome) = setup.recognize();
        assert_eq!(outcome, Outcome::NotFound);
        assert_eq!(
            stages[2..],
            [Stage::Asking, Stage::ListeningOn, Stage::Asking]
        );
        let asked = setup.service.asked();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[1].1, 12 * SECOND);
        assert_eq!(asked[0].0, asked[1].0, "the same ids");
        setup.recognize();
        assert_ne!(setup.service.asked()[2].0, asked[0].0, "new ids");
    }

    #[test]
    fn it_tells_how_much_it_has_heard() {
        let heard = |sound: Vec<f32>| {
            let setup = setup(vec![]);
            let recognition = setup.start(setup.sound(vec![sound])).unwrap();
            let events = recognition.events().iter();
            let heard = events.filter_map(|event| match event {
                Event::Heard(sound) => Some(sound),
                _ => None,
            });
            heard.collect::<Vec<_>>()
        };
        let music = heard(music(20 * SECOND));
        assert!(music.is_sorted() && music[0] < SECOND);
        assert_eq!(music.last(), Some(&MOST));
        assert!(heard(vec![0.0; 320_000]).iter().all(Duration::is_zero));
    }

    #[test]
    fn a_hint_moves_the_second_request() {
        let second = |hint| second_point(5 * SECOND, 6 * SECOND, hint);
        assert_eq!(second(None), 12 * SECOND);
        assert_eq!(second(Some(Duration::ZERO)), 8 * SECOND);
        assert_eq!(second(Some(4 * SECOND)), 10 * SECOND);
        assert_eq!(second(Some(Duration::MAX)), 12 * SECOND);
        assert_eq!(second_point(11 * SECOND, 11 * SECOND, None), 12 * SECOND);

        let setup = setup(vec![no_match(Some(4 * SECOND)), song()]);
        assert_eq!(setup.recognize().1, found());
        assert!(near(setup.asked()[1], 9.0), "{:?}", setup.asked());
    }

    #[test]
    fn it_listens_on_while_it_asks() {
        let setup = setup(vec![no_match(None), song()]);
        let gate = setup.service.hold();
        setup.clock.run_on(true);
        let sound = setup.sound(vec![music(20 * SECOND)]);
        let is_closed = sound.is_closed();
        let recognition = setup.start(sound).unwrap();
        // It has heard 12 s before the first answer is there, and closes the source by itself.
        let started = Instant::now();
        while !is_closed.load(Ordering::Acquire) {
            assert!(started.elapsed() < 60 * SECOND);
            std::thread::sleep(Duration::from_millis(1));
        }
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        assert_eq!(finish(recognition).1, found());
        assert_eq!(setup.asked()[1], 12.0);
    }

    #[test]
    fn nothing_is_opened_without_a_yes() {
        let mut setup = setup(vec![]);
        for accepted in [None, Some(QUESTION_VERSION + 1)] {
            setup.settings.accepted = accepted;
            let open = || panic!("opened");
            let result = setup.recognizer.start(&setup.settings, open);
            assert_eq!(result.unwrap_err(), RecognizeError::NotAllowed);
            let result = setup.recognizer.try_again(&setup.settings, signature());
            assert_eq!(result.unwrap_err(), RecognizeError::NotAllowed);
        }
        assert!(!setup.recognizer.is_running());
        assert!(setup.service.asked().is_empty());
    }

    #[test]
    fn silence_is_not_sent() {
        let setup = setup(vec![]);
        let quiet = vec![0.0005; 320_000];
        let (_, outcome) = finish(setup.start(setup.sound(vec![quiet])).unwrap());
        assert_eq!(error(outcome), RecognizeError::Silent);
        // A constant is loud, but has nothing that stands out once it is there.
        let flat = vec![1e-3; 320_000];
        let (_, outcome) = finish(setup.start(setup.sound(vec![flat])).unwrap());
        assert_eq!(error(outcome), RecognizeError::NoMusic);
        assert!(setup.service.asked().is_empty());
    }

    #[test]
    fn a_source_has_five_seconds_to_open() {
        let setup = setup(vec![song()]);
        let opening = || SoundStatus::Opening("no such device".into());
        let after = |time: Duration| {
            move |now| match now {
                now if now < time => opening(),
                _ => SoundStatus::Open,
            }
        };
        let sound = setup.sound(vec![music(20 * SECOND)]);
        let (stages, outcome) = finish(setup.start(sound.with_status(after(4 * SECOND))).unwrap());
        assert_eq!(outcome, found());
        assert_eq!(stages[..2], [Stage::Opening, Stage::Listening]);

        let sound = setup.sound(vec![music(20 * SECOND)]);
        let (stages, outcome) = finish(setup.start(sound.with_status(after(6 * SECOND))).unwrap());
        assert_eq!(stages, [Stage::Opening]);
        let device = SoundError::Device("no such device".into());
        assert_eq!(error(outcome), device.into());
    }

    #[test]
    fn a_source_that_fails_ends_it() {
        let setup = setup(vec![]);
        let gone = SoundError::Gone("Firefox is not playing now".into());
        let refused = gone.clone();
        let result = setup
            .recognizer
            .start(&setup.settings, move || Err(refused));
        assert_eq!(error(finish(result.unwrap()).1), gone.clone().into());

        let status = gone.clone();
        let sound = setup.sound(vec![music(20 * SECOND)]);
        let sound = sound.with_status(move |now| match now {
            now if now < 3 * SECOND => SoundStatus::Open,
            _ => SoundStatus::Failed(status.clone()),
        });
        assert_eq!(error(finish(setup.start(sound).unwrap()).1), gone.into());
        // It says that it is open, but nothing comes any more.
        let mut sound = setup.sound(vec![music(20 * SECOND)]);
        sound = sound.with_status(|now| match now {
            now if now < 3 * SECOND => SoundStatus::Open,
            _ => SoundStatus::Opening(String::new()),
        });
        let outcome = finish(setup.start(sound).unwrap()).1;
        let stopped = matches!(error(outcome), RecognizeError::Sound(SoundError::Device(_)));
        assert!(stopped);
        assert!(setup.service.asked().is_empty());
    }

    #[test]
    fn the_louder_tap_is_recognized() {
        let setup = setup(vec![song()]);
        // There are 5 s of the quiet one first.
        let quiet = vec![0.002; 320_000];
        let mut late = vec![0.0; 32_000];
        late.extend(music(20 * SECOND));
        let (_, outcome) = finish(setup.start(setup.sound(vec![quiet, late])).unwrap());
        assert_eq!(outcome, found());
        let asked = setup.asked();
        assert!(asked.len() == 1 && near(asked[0], 5.0), "{asked:?}");
        let time = setup.clock.steady().as_secs_f64();
        assert!(near(time, 7.0), "{time}");
    }

    #[test]
    fn a_second_sound_without_music_does_not_hide_the_first_request() {
        for answer in [no_match(None), Err(ServiceError::Lost)] {
            let setup = setup(vec![answer.clone()]);
            // After the first request the other tap is louder, with something that has no peaks.
            let mut late = vec![0.0; 88_000];
            late.resize(320_000, 0.9);
            let sound = setup.sound(vec![music(20 * SECOND), late]);
            let (stages, outcome) = finish(setup.start(sound).unwrap());
            assert_eq!(stages[3..], [Stage::ListeningOn, Stage::Asking]);
            assert_eq!(setup.asked().len(), 1);
            match answer {
                Ok(_) => assert_eq!(outcome, Outcome::NotFound),
                Err(lost) => {
                    let Outcome::Failed { error, again } = outcome else {
                        panic!("{outcome:?}");
                    };
                    assert_eq!(error, lost.into());
                    assert!(again.is_some());
                }
            }
        }
    }

    #[test]
    fn only_one_at_a_time() {
        let setup = setup(vec![song(), song()]);
        let gate = setup.service.hold();
        let first = setup.start(setup.sound(vec![music(20 * SECOND)])).unwrap();
        assert!(setup.recognizer.is_running());
        let second = setup.recognizer.start(&setup.settings, || panic!("opened"));
        assert_eq!(second.unwrap_err(), RecognizeError::Busy);
        drop(gate);
        assert_eq!(finish(first).1, found());
        assert_eq!(setup.recognize().1, found());
    }

    #[test]
    fn cancelling_closes_the_source() {
        let setup = setup(vec![song()]);
        // While it asks.
        let _gate = setup.service.hold();
        let sound = setup.sound(vec![music(20 * SECOND)]);
        let is_closed = sound.is_closed();
        let recognition = setup.start(sound).unwrap();
        while setup.service.asked().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        recognition.cancel();
        assert_eq!(error(finish(recognition).1), RecognizeError::Cancelled);
        assert!(is_closed.load(Ordering::Acquire));

        // While it listens, and because nobody is interested any more.
        let sound = setup.sound(vec![]);
        let is_closed = sound.is_closed();
        let events = {
            let recognition = setup.start(sound).unwrap();
            recognition.events().clone()
        };
        let last = events.iter().last();
        assert!(matches!(last, Some(Event::Done(Outcome::Failed { .. }))));
        assert!(is_closed.load(Ordering::Acquire));
        assert_eq!(setup.asked().len(), 1);
    }

    #[test]
    fn a_refusal_is_not_repeated() {
        for refusal in [
            ServiceError::Refused { status: 403 },
            ServiceError::Changed("x".into()),
            ServiceError::Trouble { status: 500 },
            ServiceError::Timeout,
            ServiceError::Offline("x".into()),
        ] {
            let setup = setup(vec![Err(refusal.clone()), song()]);
            let Outcome::Failed { error, again } = setup.recognize().1 else {
                panic!("{refusal}");
            };
            assert_eq!(again.is_some(), refusal.is_passing());
            assert_eq!(error, refusal.into());
            assert_eq!(setup.asked().len(), 1);
        }
    }

    #[test]
    fn a_broken_connection_costs_one_of_the_two_requests() {
        let lost = || Err(ServiceError::Lost);
        let setup = setup(vec![lost(), song(), lost(), lost(), song()]);
        assert_eq!(setup.recognize().1, found());
        assert_eq!(setup.asked()[1], 12.0);
        let Outcome::Failed { error, again } = setup.recognize().1 else {
            panic!("no error");
        };
        assert_eq!(error, ServiceError::Lost.into());
        assert_eq!(setup.asked().len(), 4);

        // The user asks for it.
        let again = again.unwrap();
        let recognition = setup.recognizer.try_again(&setup.settings, again).unwrap();
        // The last request was only a moment ago.
        let stages = vec![Stage::Waiting, Stage::Asking];
        assert_eq!(finish(recognition), (stages, found()));
        assert_eq!(setup.asked()[4], 12.0);

        setup.clock.advance(10 * SECOND);
        let again = setup.recognizer.try_again(&setup.settings, signature());
        assert_eq!(finish(again.unwrap()).0, [Stage::Asking]);
    }

    #[test]
    fn too_many_requests_make_a_pause() {
        let retry_after = Some(100 * SECOND);
        let setup = setup(vec![Err(ServiceError::TooMany { retry_after }), song()]);
        let RecognizeError::RateLimited { until } = error(setup.recognize().1) else {
            panic!("no pause");
        };
        assert_eq!(until, setup.clock.now() + 100 * SECOND);
        let open = || panic!("opened");
        let result = setup.recognizer.start(&setup.settings, open);
        assert_eq!(result.unwrap_err(), RecognizeError::RateLimited { until });
        assert!(!setup.recognizer.is_running());
        setup.clock.advance(100 * SECOND);
        assert_eq!(setup.recognize().1, found());
    }

    #[test]
    fn a_macro_in_a_loop_stays_within_the_limits() {
        let setup = setup((0..40).map(|_| song()).collect());
        let mut times = Vec::new();
        let limit = loop {
            match setup.start(setup.sound(vec![music(20 * SECOND)])) {
                Ok(recognition) => assert_eq!(finish(recognition).1, found()),
                Err(error) => break error,
            }
            times.push(setup.clock.steady());
        };
        assert_eq!(times.len(), 30);
        assert!(times.windows(2).all(|t| t[1] - t[0] >= 10 * SECOND));
        assert!(matches!(limit, RecognizeError::OwnLimit { .. }));
        assert_eq!(setup.asked().len(), 30);
    }

    #[test]
    fn a_panic_ends_it_as_well() {
        let setup = setup(vec![song()]);
        let open = || panic!("this belongs to the test");
        let recognition = setup.recognizer.start(&setup.settings, open).unwrap();
        let outcome = finish(recognition).1;
        assert!(matches!(error(outcome), RecognizeError::Stopped(_)));
        assert_eq!(setup.recognize().1, found());
    }
}
