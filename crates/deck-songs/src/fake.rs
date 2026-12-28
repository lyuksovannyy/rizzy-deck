//! Stand-ins for tests, here and in the app: a service that is not asked anything, music that nobody
//! hears, and a clock that does not take its time.

use crate::fingerprint::Signature;
use crate::sample::Sample;
use crate::service::{Answer, CancelToken, Ids, RecognitionService, ServiceError};
use crate::session::{Clock, Sound, SoundStatus};
use crate::song::{Pictures, Song};
use deck_core::flume::{self, Receiver, Sender};
use deck_core::media::{AudioChunk, AudioFormat, AudioRx, AudioTx};
use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// An answer of Shazam to a match, in the form of a real one, with an invented song: [`song`].
pub const ANSWER: &str = include_str!("../data/answer.json");

const FORMAT: AudioFormat = AudioFormat {
    sample_rate: 16_000,
    channels: 1,
};
/// The length of a chunk.
const CHUNK: Duration = Duration::from_millis(10);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A service that gives the answers it was told to.
#[derive(Default)]
pub struct FakeService {
    answers: Mutex<VecDeque<Result<Answer, ServiceError>>>,
    asked: Mutex<Vec<(Ids, Duration)>>,
    /// While there is a receiver, it waits for something in it.
    gate: Mutex<Option<Receiver<()>>>,
}

impl FakeService {
    /// Gives these answers in turn, and after them that there is no match.
    pub fn new(answers: impl IntoIterator<Item = Result<Answer, ServiceError>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
            ..Self::default()
        })
    }

    /// Makes it wait with every answer, until it gets a message for it, the sender is dropped, or the
    /// request is cancelled.
    pub fn hold(&self) -> Sender<()> {
        let (sender, gate) = flume::unbounded();
        *lock(&self.gate) = Some(gate);
        sender
    }

    /// The ids and the length of the sound of each request.
    pub fn asked(&self) -> Vec<(Ids, Duration)> {
        lock(&self.asked).clone()
    }
}

impl RecognitionService for FakeService {
    fn recognize(
        &self,
        ids: &Ids,
        signature: &Signature,
        cancel: &CancelToken,
    ) -> Result<Answer, ServiceError> {
        let length = Duration::from_millis(signature.milliseconds().into());
        lock(&self.asked).push((*ids, length));
        let gate = lock(&self.gate).clone();
        if let Some(gate) = gate {
            let (stop, stopped) = flume::bounded::<()>(1);
            cancel.on_cancel(move || drop(stop));
            let is_open = flume::Selector::new()
                .recv(&gate, |_| true)
                .recv(&stopped, |_| false)
                .wait();
            if !is_open {
                return Err(ServiceError::Lost);
            }
        }
        let answer = lock(&self.answers).pop_front();
        answer.unwrap_or(Ok(Answer::NoMatch { listen_more: None }))
    }
}

/// A clock that runs far ahead of the real one, but stands still during a request unless told
/// otherwise.
#[derive(Default)]
pub struct FakeClock {
    /// In microseconds.
    time: AtomicU64,
    runs_on: AtomicBool,
}

impl FakeClock {
    /// It begins at the same time every time.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Lets time pass.
    pub fn advance(&self, time: Duration) {
        let time = u64::try_from(time.as_micros()).unwrap_or(u64::MAX);
        self.time.fetch_add(time, Ordering::AcqRel);
    }

    /// Whether time passes during a request.
    pub fn run_on(&self, runs_on: bool) {
        self.runs_on.store(runs_on, Ordering::Release);
    }
}

impl Clock for FakeClock {
    fn steady(&self) -> Duration {
        Duration::from_micros(self.time.load(Ordering::Acquire))
    }

    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000) + self.steady()
    }

    fn wait(&self, time: Duration, is_answered: Option<&dyn Fn() -> bool>) {
        match is_answered {
            Some(is_answered) if !self.runs_on.load(Ordering::Acquire) => {
                if !is_answered() {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            _ => {
                self.advance(time);
                // Whoever watches gets a chance.
                std::thread::yield_now();
            }
        }
    }
}

/// A source that plays given sounds along with a clock, and is silent after them.
pub struct FakeSound {
    clock: Arc<dyn Clock>,
    /// 16 kHz mono.
    sounds: Vec<Vec<f32>>,
    senders: Vec<AudioTx>,
    taps: Vec<AudioRx>,
    started: Duration,
    sent: usize,
    script: Box<dyn FnMut(Duration) -> SoundStatus + Send>,
    is_closed: Arc<AtomicBool>,
}

impl FakeSound {
    /// A source with a tap for each of the sounds, which are 16 kHz mono. See [`music`].
    pub fn new(clock: Arc<dyn Clock>, sounds: Vec<Vec<f32>>) -> Self {
        let (senders, taps) = sounds.iter().map(|_| flume::unbounded()).unzip();
        let started = clock.steady();
        Self {
            clock,
            sounds,
            senders,
            taps,
            started,
            sent: 0,
            script: Box::new(|_| SoundStatus::Open),
            is_closed: Arc::default(),
        }
    }

    /// Has another status than open, by the time since it was made. It sends nothing unless it is
    /// open.
    pub fn with_status(
        mut self,
        script: impl FnMut(Duration) -> SoundStatus + Send + 'static,
    ) -> Self {
        self.script = Box::new(script);
        self
    }

    /// Becomes true when the source is closed.
    pub fn is_closed(&self) -> Arc<AtomicBool> {
        self.is_closed.clone()
    }
}

impl Drop for FakeSound {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::Release);
    }
}

impl Sound for FakeSound {
    fn taps(&self) -> &[AudioRx] {
        &self.taps
    }

    fn status(&mut self) -> SoundStatus {
        let time = self.clock.steady().saturating_sub(self.started);
        let status = (self.script)(time);
        let step = FORMAT.frames_in(CHUNK);
        while FORMAT.duration_of(self.sent + step) <= time {
            let range = self.sent..self.sent + step;
            self.sent += step;
            if status != SoundStatus::Open {
                continue;
            }
            for (sound, sender) in self.sounds.iter().zip(&self.senders) {
                let at = |i| sound.get(i).copied().unwrap_or(0.0);
                let samples: Vec<f32> = range.clone().map(at).collect();
                let pts = self.started + FORMAT.duration_of(range.start);
                if let Ok(chunk) = AudioChunk::new(FORMAT, samples, pts) {
                    let _ = sender.send(chunk);
                }
            }
        }
        status
    }
}

/// The invented song of [`ANSWER`], of which everything is known. Nothing is at its addresses.
pub fn song() -> Song {
    let picture = |name: &str| Some(format!("https://images.example.com/{name}cc.jpg"));
    Song {
        album: Some("Paper Boats - Single".to_owned()),
        year: Some("2026".to_owned()),
        ids: [("apple-music".to_owned(), "1900000001".to_owned())].into(),
        genre: Some("Alternative".to_owned()),
        record_label: Some("Example Records".to_owned()),
        isrc: Some("QZXYZ2600001".to_owned()),
        is_explicit: true,
        length_ms: Some(187_500),
        place_ms: Some(61_250),
        pictures: Pictures {
            cover: picture("paper-boats/400x400"),
            large_cover: picture("paper-boats/800x800"),
            any_cover: picture("paper-boats/{w}x{h}"),
            artist: picture("the-example/800x800"),
        },
        preview: Some("https://audio.example.com/paper-boats.p.m4a".to_owned()),
        page: Some("https://www.shazam.com/track/1100000001/paper-boats".to_owned()),
        ..Song::new("Paper Boats (feat. Nobody)", "The Example & Nobody")
    }
}

/// Something with enough peaks for a signature: notes that swell and fade, 16 kHz mono. It is loud from
/// the first moment on.
pub fn music(length: Duration) -> Vec<f32> {
    const NOTE: usize = 2400;
    let note = |i: usize| 300.0 + (i * 733 % 4000) as f32;
    (0..FORMAT.frames_in(length))
        .map(|n| {
            let time = n as f32 / FORMAT.sample_rate as f32;
            let place = (n % NOTE) as f32 / NOTE as f32;
            let swell = 0.1 + 0.4 * (place * TAU / 2.0).sin();
            // From a cosine, so that the first value is not silent.
            swell * (TAU * (note(n / NOTE) * time).fract()).cos()
        })
        .collect()
}

/// A signature of 5 s of [`music`].
///
/// # Panics
///
/// Never, as there are always peaks in it.
pub fn signature() -> Signature {
    let mut sample = Sample::new();
    let sound = music(Duration::from_secs(5));
    if let Ok(chunk) = AudioChunk::new(FORMAT, sound, Duration::ZERO) {
        sample.push(&chunk);
    }
    // The tests of the signature check that this kind of sound has one.
    sample.signature().expect("the music has peaks")
}
