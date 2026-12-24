//! Keeps sources open while somebody uses them, and remembers their most recent media.
//!
//! Each source has a thread that opens it, empties its channel, and opens it again when it ends or
//! fails. Users ask for the picture or the sound at a time, never for the newest: everything the
//! recorder makes lags a little behind the clock, so that what belongs to a moment has arrived when
//! that moment is drawn, however long each source takes to deliver.

use crate::audio::{SampleGrid, Stereo};
use crate::error::SourceError;
use crate::events::{Events, RecorderEvent};
use crate::scene::SourceSpec;
use crate::source::SourceProvider;
use deck_core::media::{AudioChunk, MediaClock, SourceId, VideoFrame};
use flume::RecvTimeoutError;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

/// How far pictures lag behind the clock.
pub(crate) const VIDEO_DELAY: Duration = Duration::from_millis(50);
/// How far sound lags behind: more, because it cannot be repaired when it arrives too late.
pub(crate) const AUDIO_DELAY: Duration = Duration::from_millis(300);
/// How long pictures are kept: the delay, and some for a thread that wakes up late.
const VIDEO_HISTORY: Duration = Duration::from_millis(120);
/// Seconds of sound kept, for a file that is started after its sound.
const AUDIO_HISTORY: u32 = 12;
/// How often threads look whether they are still needed.
const CHECK: Duration = Duration::from_millis(100);
/// Wait this long before a source that ended or failed is opened again.
const RETRY: Duration = Duration::from_millis(1500);

/// Opens every source at most once.
#[derive(Clone)]
pub(crate) struct SourceHub {
    inner: Arc<Inner>,
}

struct Inner {
    provider: Arc<dyn SourceProvider>,
    events: Events,
    video: Mutex<HashMap<SourceSpec, Weak<VideoSource>>>,
    audio: Mutex<HashMap<SourceId, Weak<AudioSource>>>,
}

/// An open source of pictures. It is closed when the last user drops it.
pub(crate) struct VideoSource {
    state: Arc<Mutex<VideoState>>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct VideoState {
    /// In the order of their times.
    frames: VecDeque<VideoFrame>,
    /// When it ended, until it is back.
    ended: Option<Duration>,
    size: Option<(u32, u32)>,
    failed: bool,
}

/// An open source of sound. It is closed when the last user drops it.
pub(crate) struct AudioSource {
    state: Arc<Mutex<AudioState>>,
    stop: Arc<AtomicBool>,
}

struct AudioState {
    grid: SampleGrid,
    heard: bool,
}

impl Drop for VideoSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for AudioSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl VideoState {
    fn push(&mut self, frame: VideoFrame) {
        if self
            .frames
            .back()
            .is_some_and(|last| last.pts() > frame.pts())
        {
            // The source has started over with an earlier time.
            self.frames.clear();
        }
        self.ended = None;
        self.failed = false;
        self.size = Some((frame.width(), frame.height()));
        self.frames.push_back(frame);
        self.forget(MediaClock::now());
    }

    /// Keeps one frame older than the history, as that is the one seen at its start.
    fn forget(&mut self, now: Duration) {
        let limit = now.saturating_sub(VIDEO_HISTORY);
        while self
            .frames
            .get(1)
            .is_some_and(|second| second.pts() <= limit)
        {
            self.frames.pop_front();
        }
    }
}

impl VideoSource {
    /// The picture that was on at a time; `None` before the first and after the last.
    pub fn frame_at(&self, time: Duration) -> Option<VideoFrame> {
        let state = self.state.lock();
        if state.ended.is_some_and(|end| end <= time) {
            return None;
        }
        state.frames.iter().rfind(|f| f.pts() <= time).cloned()
    }

    /// The size of its pictures as far as known.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.state.lock().size
    }

    /// Whether there is something to show, or no hope for it.
    pub fn is_settled(&self) -> bool {
        let state = self.state.lock();
        state.failed || !state.frames.is_empty()
    }
}

impl AudioSource {
    /// Adds its sound to `out`; `from` is a sample of the media clock. Returns whether there was any.
    pub fn add_to(&self, from: u64, gain: f32, out: &mut [Stereo]) -> bool {
        self.state.lock().grid.add_to(from, gain, out)
    }

    /// Whether it ever sent anything.
    pub fn was_heard(&self) -> bool {
        self.state.lock().heard
    }
}

impl SourceHub {
    pub fn new(provider: Arc<dyn SourceProvider>, events: Events) -> Self {
        Self {
            inner: Arc::new(Inner {
                provider,
                events,
                video: Mutex::default(),
                audio: Mutex::default(),
            }),
        }
    }

    /// The source for `spec`, opened in the background if it is not open yet.
    pub fn video(&self, spec: &SourceSpec) -> Arc<VideoSource> {
        let mut open = self.inner.video.lock();
        if let Some(source) = open.get(spec).and_then(Weak::upgrade) {
            return source;
        }
        open.retain(|_, source| source.strong_count() > 0);
        let source = Arc::new(VideoSource {
            state: Arc::default(),
            stop: Arc::default(),
        });
        open.insert(spec.clone(), Arc::downgrade(&source));
        let (state, stop) = (source.state.clone(), source.stop.clone());
        let (hub, spec) = (self.clone(), spec.clone());
        let name = describe(&spec);
        self.spawn(
            name,
            stop.clone(),
            move || {
                let stream = hub.inner.provider.open_video(&spec)?;
                if stream.size.is_some() {
                    state.lock().size = stream.size;
                }
                drain(&stream.frames, &stop, |frame| state.lock().push(frame));
                Ok(())
            },
            {
                let state = source.state.clone();
                move |failed| {
                    let mut state = state.lock();
                    state.failed = failed;
                    state.ended.get_or_insert_with(MediaClock::now);
                }
            },
        );
        source
    }

    /// The source with this id, opened in the background if it is not open yet.
    pub fn audio(&self, id: &SourceId) -> Arc<AudioSource> {
        let mut open = self.inner.audio.lock();
        if let Some(source) = open.get(id).and_then(Weak::upgrade) {
            return source;
        }
        open.retain(|_, source| source.strong_count() > 0);
        let source = Arc::new(AudioSource {
            state: Arc::new(Mutex::new(AudioState {
                grid: SampleGrid::new(AUDIO_HISTORY),
                heard: false,
            })),
            stop: Arc::default(),
        });
        open.insert(id.clone(), Arc::downgrade(&source));
        let (state, stop) = (source.state.clone(), source.stop.clone());
        let (hub, id) = (self.clone(), id.clone());
        let name = id.to_string();
        self.spawn(
            name,
            stop.clone(),
            move || {
                let stream = hub.inner.provider.open_audio(&id)?;
                drain(&stream.chunks, &stop, |chunk: AudioChunk| {
                    let mut state = state.lock();
                    state.heard |= chunk.frames() > 0;
                    state.grid.push(&chunk);
                });
                Ok(())
            },
            {
                let state = source.state.clone();
                move |_| state.lock().grid.end_input()
            },
        );
        source
    }

    /// Runs `open` again and again until `stop` is set. `ended` hears of every end and whether it
    /// was a failure.
    fn spawn(
        &self,
        name: String,
        stop: Arc<AtomicBool>,
        mut open: impl FnMut() -> Result<(), SourceError> + Send + 'static,
        mut ended: impl FnMut(bool) + Send + 'static,
    ) {
        let events = self.inner.events.clone();
        let run = move || {
            let mut last_error = None;
            while !stop.load(Ordering::Relaxed) {
                let result = open();
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                ended(result.is_err());
                let error = result.err();
                if error != last_error
                    && let Some(error) = &error
                {
                    log::warn!("source {name}: {error}");
                    events.publish(RecorderEvent::SourceFailed {
                        source: name.clone(),
                        error: error.clone(),
                    });
                }
                last_error = error;
                let mut waited = Duration::ZERO;
                while waited < RETRY && !stop.load(Ordering::Relaxed) {
                    thread::sleep(CHECK);
                    waited += CHECK;
                }
            }
        };
        let thread = thread::Builder::new().name("deck-source".into()).spawn(run);
        if let Err(error) = thread {
            log::error!("cannot start a thread for a source: {error}");
        }
    }
}

/// Passes everything on until the source ends or `stop` is set.
fn drain<T>(items: &flume::Receiver<T>, stop: &AtomicBool, mut take: impl FnMut(T)) {
    while !stop.load(Ordering::Relaxed) {
        match items.recv_timeout(CHECK) {
            Ok(item) => take(item),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// A source in a few words for messages.
pub(crate) fn describe(spec: &SourceSpec) -> String {
    match spec {
        SourceSpec::Display { id } => format!("display {id}"),
        SourceSpec::Window { id, title } if title.is_empty() => format!("window {id}"),
        SourceSpec::Window { title, .. } => format!("window {title:?}"),
        SourceSpec::Camera { id } => format!("camera {id}"),
        SourceSpec::Image { path } => format!("image {}", path.display()),
        SourceSpec::Color { color } => format!("color {color}"),
        SourceSpec::Text(text) => {
            let short: String = text.text.chars().take(30).collect();
            format!("text {short:?}")
        }
        SourceSpec::TestPattern { .. } => "test pattern".to_owned(),
        SourceSpec::DiscordCamera { user_id } => format!("Discord camera of {user_id}"),
        SourceSpec::DiscordStream { user_id } => format!("Discord stream of {user_id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{AudioStream, VideoStream};
    use deck_core::media::{PixelFormat, video_channel};
    use std::sync::atomic::AtomicUsize;

    fn frame(value: u8, pts: Duration) -> VideoFrame {
        VideoFrame::packed(1, 1, PixelFormat::Bgra8, vec![value; 4], pts).unwrap()
    }

    fn wait_for(what: impl Fn() -> bool) {
        for _ in 0..500 {
            if what() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("it did not happen");
    }

    /// Sends two frames and ends, every time it is opened.
    #[derive(Default)]
    struct Flaky {
        opened: Arc<AtomicUsize>,
    }

    impl SourceProvider for Flaky {
        fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError> {
            if matches!(spec, SourceSpec::Window { .. }) {
                return Err(SourceError::NotFound("window".into()));
            }
            self.opened.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = video_channel();
            tx.send(frame(1, MediaClock::ago(Duration::from_secs(9))))
                .unwrap();
            tx.send(frame(2, MediaClock::now())).unwrap();
            Ok(VideoStream::new(rx))
        }

        fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
            Err(SourceError::NotFound(id.to_string()))
        }
    }

    #[test]
    fn frames_by_time() {
        let mut state = VideoState::default();
        let now = MediaClock::now();
        let ago = |ms| now.saturating_sub(Duration::from_millis(ms));
        for (value, ms) in [(1, 900), (2, 500), (3, 60), (4, 20)] {
            state.push(frame(value, ago(ms)));
        }
        let source = VideoSource {
            state: Arc::new(Mutex::new(state)),
            stop: Arc::default(),
        };
        let at = |ms| source.frame_at(ago(ms)).map(|f| f.data()[0]);
        assert_eq!([at(0), at(50), at(100)], [Some(4), Some(3), Some(2)]);
        assert_eq!(at(600), None, "forgotten");
        source.state.lock().ended = Some(ago(10));
        assert_eq!([at(15), at(5)], [Some(4), None]);
    }

    #[test]
    fn ended_sources_are_opened_again_and_shared() {
        let events = Events::new();
        let heard = events.subscribe();
        let flaky = Flaky::default();
        let opened = flaky.opened.clone();
        let hub = SourceHub::new(Arc::new(flaky), events);
        let spec = SourceSpec::Camera { id: "a".into() };
        let one = hub.video(&spec);
        let two = hub.video(&spec);
        assert!(Arc::ptr_eq(&one, &two));
        wait_for(|| one.is_settled() && one.frame_at(MediaClock::now()).is_none());
        wait_for(|| opened.load(Ordering::Relaxed) >= 2);
        drop((one, two));

        let window = hub.video(&SourceSpec::Window {
            id: "w".into(),
            title: String::new(),
        });
        wait_for(|| window.is_settled());
        let event = heard.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(event, RecorderEvent::SourceFailed { source, .. } if source == "window w")
        );
    }
}
