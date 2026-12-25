//! Keeps sources open while somebody uses them, and remembers their most recent media.
//!
//! Each source has a thread that opens it, empties its channel, and opens it again when it ends or
//! fails, unless it was refused or the permission for it was taken back. Users ask for the picture or
//! the sound at a time, never for the newest: everything the recorder makes lags a little behind the
//! clock, so that what belongs to a moment has arrived when that moment is drawn, however long each
//! source takes to deliver.

use crate::audio::{SampleGrid, Stereo};
use crate::error::SourceError;
use crate::events::{Events, RecorderEvent};
use crate::rates::Arrivals;
use crate::scene::SourceSpec;
use crate::source::{SourceEnd, SourceProvider};
use deck_core::media::{AudioChunk, MediaClock, SourceId, VideoFrame};
use flume::{Receiver, RecvTimeoutError, Selector, Sender};
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

/// How far pictures lag behind the clock.
pub(crate) const VIDEO_DELAY: Duration = Duration::from_millis(50);
/// How far sound lags behind: more, because it cannot be repaired when it arrives too late.
pub(crate) const AUDIO_DELAY: Duration = Duration::from_millis(300);
/// How late a frame may be drawn and still get the right pictures.
pub(crate) const CATCH_UP: Duration = Duration::from_millis(100);
/// How long pictures are kept: the delay, and what a thread that is late may catch up on.
const VIDEO_HISTORY: Duration = Duration::from_millis(170);
/// Seconds of sound kept, for a file that is started after its sound.
const AUDIO_HISTORY: u32 = 12;
/// Wait this long before a source that ended or failed is opened again.
const RETRY: Duration = Duration::from_millis(1500);
/// The wait grows by half with every failure in a row, up to this.
const LONGEST_RETRY: Duration = Duration::from_secs(10);

/// Opens every source at most once.
#[derive(Clone)]
pub(crate) struct SourceHub {
    inner: Arc<Inner>,
}

struct Inner {
    provider: Arc<dyn SourceProvider>,
    events: Events,
    video: Mutex<HashMap<SourceSpec, Slot<VideoSource>>>,
    audio: Mutex<HashMap<SourceId, Slot<AudioSource>>>,
}

/// A source and the thread that feeds it, which can live a little longer.
struct Slot<S> {
    source: Weak<S>,
    /// Closed when the thread has ended and with it everything the source had open.
    ended: Receiver<()>,
}

/// The way to the thread of a source. It ends when this is dropped.
struct Control(Sender<Retry>);

/// Open it now, whatever happened before.
struct Retry;

/// An open source of pictures. It is closed when the last user drops it.
pub(crate) struct VideoSource {
    state: Arc<Mutex<VideoState>>,
    control: Control,
}

#[derive(Default)]
struct VideoState {
    /// What was on from which time, in this order. `None` stands for nothing, after the end of the
    /// source.
    shown: VecDeque<(Duration, Option<VideoFrame>)>,
    /// When it last ended. What comes later cannot be shown before.
    ended: Duration,
    /// The history began earlier than what is left of it.
    is_cut: bool,
    size: Option<(u32, u32)>,
    arrivals: Arrivals,
    /// Why it could not be opened, until it delivers again.
    failure: Option<SourceError>,
}

/// How a source of pictures is doing; see
/// [`RecorderHandle::source_status`](crate::RecorderHandle::source_status).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SourceStatus {
    /// The size of its pictures as far as known.
    pub size: Option<(u32, u32)>,
    /// Whether it delivers pictures now.
    pub live: bool,
    /// The pictures per second it sent in the last two. A screen sends one only when something on it
    /// changes. `None` if it sends none, or began a moment ago.
    pub fps: Option<f64>,
    /// The pictures it has sent.
    pub captured: u64,
    /// Why it could not be opened, until it works again.
    pub error: Option<SourceError>,
}

/// An open source of sound. It is closed when the last user drops it.
pub(crate) struct AudioSource {
    state: Arc<Mutex<AudioState>>,
    control: Control,
}

struct AudioState {
    grid: SampleGrid,
    heard: bool,
    /// Whether it is open and has sent something since.
    live: bool,
    /// Why it could not be opened, until it delivers again.
    failure: Option<SourceError>,
}

impl VideoState {
    fn push(&mut self, frame: VideoFrame) {
        let from = frame.pts().max(self.ended);
        if self.shown.back().is_some_and(|last| last.0 > from) {
            // The source has started over with an earlier time.
            self.shown.clear();
            self.is_cut = false;
        }
        self.failure = None;
        self.arrivals.add(MediaClock::now());
        self.size = Some((frame.width(), frame.height()));
        self.shown.push_back((from, Some(frame)));
        self.forget(MediaClock::now());
    }

    /// Nothing is shown from `now` on.
    fn end(&mut self, now: Duration, failure: Option<SourceError>) {
        self.failure = failure;
        self.arrivals.clear();
        if let Some((last, Some(_))) = self.shown.back() {
            self.ended = now.max(*last);
            self.shown.push_back((self.ended, None));
        }
    }

    /// Keeps one frame older than the history, as that is the one seen at its start.
    fn forget(&mut self, now: Duration) {
        let limit = now.saturating_sub(VIDEO_HISTORY);
        while self.shown.get(1).is_some_and(|second| second.0 <= limit) {
            self.shown.pop_front();
            self.is_cut = true;
        }
    }
}

impl VideoSource {
    /// The picture that was on at a time; `None` before the first, after the last and in between
    /// while the source was away. For a time that is forgotten already it is the oldest one left.
    pub fn frame_at(&self, time: Duration) -> Option<VideoFrame> {
        let state = self.state.lock();
        let on = state.shown.iter().rfind(|(from, _)| *from <= time);
        let oldest = || state.shown.front().filter(|_| state.is_cut);
        on.or_else(oldest)?.1.clone()
    }

    /// The size of its pictures as far as known.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.state.lock().size
    }

    /// How it is doing.
    pub fn status(&self) -> SourceStatus {
        let state = self.state.lock();
        SourceStatus {
            size: state.size,
            fps: state.arrivals.rate(MediaClock::now()),
            captured: state.arrivals.total,
            live: matches!(state.shown.back(), Some((_, Some(_)))),
            error: state.failure.clone(),
        }
    }

    /// Whether there is something to show, or no hope for it.
    pub fn is_settled(&self) -> bool {
        let state = self.state.lock();
        state.failure.is_some() || !state.shown.is_empty()
    }
}

impl AudioSource {
    /// Adds its sound to `out`; `from` is a sample of the media clock. Returns whether there was any.
    pub fn add_to(&self, from: u64, gain: f32, out: &mut [Stereo]) -> bool {
        self.state.lock().grid.add_to(from, gain, out)
    }

    /// Whether it works now, and if not, why, if that is known.
    pub fn health(&self) -> (bool, Option<SourceError>) {
        let state = self.state.lock();
        (state.live, state.failure.clone())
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
        self.shared(&self.inner.video, spec, |control, before, wake| {
            let state = Arc::<Mutex<VideoState>>::default();
            let source = Arc::new(VideoSource {
                state: state.clone(),
                control,
            });
            let (hub, spec, ending) = (self.clone(), spec.clone(), state.clone());
            let ended = self.spawn(
                describe(&spec),
                before,
                wake,
                move |wake| {
                    let stream = hub.inner.provider.open_video(&spec)?;
                    if stream.size.is_some() {
                        state.lock().size = stream.size;
                    }
                    let any = drain(&stream.frames, wake, |frame| state.lock().push(frame));
                    Ok(End::of(any, wake, stream.end))
                },
                move |failure| ending.lock().end(MediaClock::now(), failure),
            );
            (source, ended)
        })
    }

    /// The source with this id, opened in the background if it is not open yet.
    pub fn audio(&self, id: &SourceId) -> Arc<AudioSource> {
        self.shared(&self.inner.audio, id, |control, before, wake| {
            let state = Arc::new(Mutex::new(AudioState {
                grid: SampleGrid::new(AUDIO_HISTORY),
                heard: false,
                live: false,
                failure: None,
            }));
            let source = Arc::new(AudioSource {
                state: state.clone(),
                control,
            });
            let (hub, id, ending) = (self.clone(), id.clone(), state.clone());
            let ended = self.spawn(
                id.to_string(),
                before,
                wake,
                move |wake| {
                    let stream = hub.inner.provider.open_audio(&id)?;
                    let any = drain(&stream.chunks, wake, |chunk: AudioChunk| {
                        let mut state = state.lock();
                        state.heard |= chunk.frames() > 0;
                        state.live = true;
                        state.failure = None;
                        state.grid.push(&chunk);
                    });
                    Ok(End::of(any, wake, stream.end))
                },
                move |failure| {
                    let mut state = ending.lock();
                    state.grid.end_input();
                    state.live = false;
                    state.failure = failure;
                },
            );
            (source, ended)
        })
    }

    /// The source in use, or a new one from `make`, which gets the thread before it to wait for.
    fn shared<K: Hash + Eq + Clone, S>(
        &self,
        slots: &Mutex<HashMap<K, Slot<S>>>,
        key: &K,
        make: impl FnOnce(Control, Option<Receiver<()>>, Receiver<Retry>) -> (Arc<S>, Receiver<()>),
    ) -> Arc<S> {
        let mut slots = slots.lock();
        if let Some(source) = slots.get(key).and_then(|slot| slot.source.upgrade()) {
            return source;
        }
        slots.retain(|_, slot| !slot.ended.is_disconnected());
        let before = slots.remove(key).map(|slot| slot.ended);
        let (tx, rx) = flume::bounded(1);
        let (source, ended) = make(Control(tx), before, rx);
        let slot = Slot {
            source: Arc::downgrade(&source),
            ended,
        };
        slots.insert(key.clone(), slot);
        source
    }

    /// How a source that somebody uses is doing.
    pub fn video_status(&self, spec: &SourceSpec) -> Option<SourceStatus> {
        let source = self.inner.video.lock().get(spec)?.source.upgrade()?;
        Some(source.status())
    }

    /// Opens a source at once that failed or was refused, if somebody uses it.
    pub fn retry_video(&self, spec: &SourceSpec) {
        let slots = self.inner.video.lock();
        if let Some(source) = slots.get(spec).and_then(|slot| slot.source.upgrade()) {
            // One request waiting is enough.
            let _ = source.control.0.try_send(Retry);
        }
    }

    /// Like [`Self::retry_video`].
    pub fn retry_audio(&self, id: &SourceId) {
        let slots = self.inner.audio.lock();
        if let Some(source) = slots.get(id).and_then(|slot| slot.source.upgrade()) {
            let _ = source.control.0.try_send(Retry);
        }
    }

    /// Runs `open` again and again until `wake` is closed, which says how the source ended.
    /// `ended` hears of every end and of the failure if it was one. Before anything else it waits for
    /// `before`, as many cameras can only be opened once at a time. The result is closed when the
    /// thread has ended.
    fn spawn(
        &self,
        name: String,
        before: Option<Receiver<()>>,
        wake: Receiver<Retry>,
        mut open: impl FnMut(&Receiver<Retry>) -> Result<End, SourceError> + Send + 'static,
        mut ended: impl FnMut(Option<SourceError>) + Send + 'static,
    ) -> Receiver<()> {
        let events = self.inner.events.clone();
        let (alive, end) = flume::bounded::<()>(0);
        let run = move || {
            let _alive = alive;
            if let Some(before) = before {
                // Nothing is ever sent.
                let _ = before.recv();
            }
            let mut last_error = None;
            let mut was_on = false;
            let mut pause = RETRY;
            while !wake.is_disconnected() {
                let result = open(&wake);
                if wake.is_disconnected() {
                    return;
                }
                let error = match result {
                    Err(error) => {
                        ended(Some(error.clone()));
                        Some(error)
                    }
                    Ok(End { any, why }) => {
                        if any {
                            pause = RETRY;
                        }
                        // One that will not come back by itself counts as one that failed.
                        let (reason, refused) = match why {
                            Some(error) if error.may_pass() => (Some(error.to_string()), None),
                            refused => (None, refused),
                        };
                        ended(refused.clone());
                        if any && refused.is_none() {
                            log::info!("source {name} ended: {reason:?}");
                            let source = name.clone();
                            events.publish(RecorderEvent::SourceEnded { source, reason });
                        }
                        refused
                    }
                };
                // That one is gone needs no second message after the one that it ended.
                let is_known = was_on && matches!(error, Some(SourceError::NotFound(_)));
                was_on = error.is_none();
                if error != last_error
                    && !is_known
                    && let Some(error) = &error
                {
                    log::warn!("source {name}: {error}");
                    events.publish(RecorderEvent::SourceFailed {
                        source: name.clone(),
                        error: error.clone(),
                    });
                }
                let asked = if error.as_ref().is_none_or(SourceError::may_pass) {
                    wake.recv_timeout(pause)
                } else {
                    wake.recv().map_err(RecvTimeoutError::from)
                };
                last_error = error;
                match asked {
                    Ok(Retry) => {
                        // Whoever asks wants to hear of it when it fails again.
                        last_error = None;
                        pause = RETRY;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        pause = (pause + pause / 2).min(LONGEST_RETRY);
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        };
        let thread = thread::Builder::new().name("deck-source".into()).spawn(run);
        if let Err(error) = thread {
            log::error!("cannot start a thread for a source: {error}");
        }
        end
    }
}

/// How a source that could be opened ended.
struct End {
    /// Whether anything came from it.
    any: bool,
    why: Option<SourceError>,
}

impl End {
    fn of(any: bool, wake: &Receiver<Retry>, why: Option<SourceEnd>) -> Self {
        // Nobody is interested any more when `wake` is closed, and then it did not end by itself.
        let why = why.filter(|_| !wake.is_disconnected());
        let why = why.and_then(|why| why());
        Self { any, why }
    }
}

/// Passes everything on until the source ends or `wake` is closed, and says whether there was
/// anything.
fn drain<T>(items: &Receiver<T>, wake: &Receiver<Retry>, mut take: impl FnMut(T)) -> bool {
    let mut any = false;
    // Asking for a source that works changes nothing.
    while !wake.is_disconnected() {
        let item = Selector::new()
            .recv(items, |item| Some(item.ok()))
            .recv(wake, |_| None)
            .wait();
        match item {
            Some(Some(item)) => {
                any = true;
                take(item);
            }
            Some(None) => break,
            None => {}
        }
    }
    any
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
    use deck_core::media::{PixelFormat, VideoTx, video_channel};
    use std::sync::atomic::{AtomicUsize, Ordering};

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
            control: Control(flume::bounded(1).0),
        };
        let at = |ms| source.frame_at(ago(ms)).map(|f| f.data()[0]);
        assert_eq!([at(0), at(50), at(100)], [Some(4), Some(3), Some(2)]);
        assert_eq!(at(600), Some(2), "forgotten, so the oldest there is");
        source.state.lock().end(ago(10), None);
        assert_eq!([at(15), at(5)], [Some(4), None]);
    }

    #[test]
    fn a_gap_stays_empty_when_the_source_is_back() {
        let start = MediaClock::now() + Duration::from_secs(1);
        let time = |ms| start + Duration::from_millis(ms);
        let source = VideoSource {
            state: Arc::default(),
            control: Control(flume::bounded(1).0),
        };
        let at = |ms| source.frame_at(time(ms)).map(|f| f.data()[0]);
        source.state.lock().push(frame(1, time(0)));
        source.state.lock().end(time(20), None);
        source
            .state
            .lock()
            .end(time(30), Some(SourceError::Failed("gone".into())));
        source.state.lock().push(frame(2, time(60)));
        assert_eq!(
            [at(10), at(20), at(35), at(59), at(60)],
            [Some(1), None, None, None, Some(2)]
        );
        // A still picture can have a time from before the gap.
        source.state.lock().end(time(80), None);
        source.state.lock().push(frame(3, time(0)));
        assert_eq!([at(70), at(80), at(90)], [Some(2), Some(3), Some(3)]);
    }

    /// Counts how often it is opened and how many streams are open at the same time.
    #[derive(Default)]
    struct Exclusive {
        opened: Arc<AtomicUsize>,
        open: Arc<AtomicUsize>,
        most: Arc<AtomicUsize>,
        senders: Mutex<Vec<VideoTx>>,
        error: Option<SourceError>,
    }

    struct Guard(Arc<AtomicUsize>);

    impl Drop for Guard {
        fn drop(&mut self) {
            // A camera takes a moment to close.
            thread::sleep(Duration::from_millis(50));
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl SourceProvider for Exclusive {
        fn open_video(&self, _: &SourceSpec) -> Result<VideoStream, SourceError> {
            self.opened.fetch_add(1, Ordering::SeqCst);
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            let now = self.open.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            let (tx, rx) = video_channel();
            tx.send(frame(1, MediaClock::now())).unwrap();
            self.senders.lock().push(tx);
            Ok(VideoStream::new(rx).with_guard(Guard(self.open.clone())))
        }

        fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
            Err(SourceError::NotFound(id.to_string()))
        }
    }

    #[test]
    fn a_source_is_closed_before_it_is_opened_again() {
        let camera = Exclusive::default();
        let (opened, open, most) = (
            camera.opened.clone(),
            camera.open.clone(),
            camera.most.clone(),
        );
        let hub = SourceHub::new(Arc::new(camera), Events::new());
        let spec = SourceSpec::Camera { id: "a".into() };
        for round in 1..=5 {
            let source = hub.video(&spec);
            wait_for(|| source.is_settled());
            assert_eq!(opened.load(Ordering::SeqCst), round);
        }
        assert_eq!(most.load(Ordering::SeqCst), 1);
        // One that nobody waited for does not get in the way of the next.
        drop(hub.video(&spec));
        let last = hub.video(&spec);
        wait_for(|| last.is_settled());
        drop(last);
        wait_for(|| open.load(Ordering::SeqCst) == 0);
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_refusal_is_final_until_somebody_asks() {
        for error in [
            SourceError::Denied("the user cancelled the dialog".into()),
            SourceError::Unsupported("display".into()),
        ] {
            let portal = Exclusive {
                error: Some(error.clone()),
                ..Exclusive::default()
            };
            let opened = portal.opened.clone();
            let events = Events::new();
            let heard = events.subscribe();
            let hub = SourceHub::new(Arc::new(portal), events);
            let spec = SourceSpec::Display { id: "a".into() };
            let source = hub.video(&spec);
            wait_for(|| source.is_settled());
            thread::sleep(RETRY + Duration::from_millis(500));
            assert_eq!(opened.load(Ordering::SeqCst), 1);
            hub.retry_video(&spec);
            wait_for(|| opened.load(Ordering::SeqCst) == 2);
            for _ in 0..2 {
                let event = heard.recv_timeout(Duration::from_secs(5)).unwrap();
                assert!(
                    matches!(event, RecorderEvent::SourceFailed { error: got, .. } if got == error)
                );
            }
            // Using it anew asks as well.
            drop(source);
            let _source = hub.video(&spec);
            wait_for(|| opened.load(Ordering::SeqCst) == 3);
        }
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
        let ended = RecorderEvent::SourceEnded {
            source: "camera a".into(),
            reason: None,
        };
        assert_eq!(event, ended);
        let mut events = heard.iter().skip_while(|event| *event == ended);
        let event = events.next().unwrap();
        assert!(
            matches!(event, RecorderEvent::SourceFailed { source, .. } if source == "window w")
        );
    }

    /// Shows one picture and is then ended by the desktop.
    struct Withdrawn {
        opened: Arc<AtomicUsize>,
        why: Option<SourceError>,
    }

    impl SourceProvider for Withdrawn {
        fn open_video(&self, _: &SourceSpec) -> Result<VideoStream, SourceError> {
            if self.opened.fetch_add(1, Ordering::SeqCst) > 0 {
                return Err(SourceError::NotFound("window".into()));
            }
            let (tx, rx) = video_channel();
            tx.send(frame(1, MediaClock::now())).unwrap();
            let why = self.why.clone();
            Ok(VideoStream::new(rx).with_end(|| why))
        }

        fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
            Err(SourceError::NotFound(id.to_string()))
        }
    }

    #[test]
    fn a_source_the_user_stopped_sharing_stays_closed() {
        let stopped = SourceError::Denied("sharing was stopped".into());
        let provider = Withdrawn {
            opened: Arc::default(),
            why: Some(stopped.clone()),
        };
        let opened = provider.opened.clone();
        let events = Events::new();
        let heard = events.subscribe();
        let hub = SourceHub::new(Arc::new(provider), events);
        let spec = SourceSpec::Display { id: "a".into() };
        let source = hub.video(&spec);
        wait_for(|| source.status().error.is_some());
        assert_eq!(source.status().error, Some(stopped.clone()));
        assert!(source.frame_at(MediaClock::now()).is_none());
        let event = heard.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(event, RecorderEvent::SourceFailed { error, .. } if error == stopped));
        thread::sleep(RETRY + Duration::from_millis(500));
        assert_eq!(
            opened.load(Ordering::SeqCst),
            1,
            "opened without being asked"
        );
        hub.retry_video(&spec);
        wait_for(|| opened.load(Ordering::SeqCst) == 2);
    }

    #[test]
    fn the_end_of_a_source_is_told_once() {
        let events = Events::new();
        let heard = events.subscribe();
        let provider = Withdrawn {
            opened: Arc::default(),
            why: Some(SourceError::Failed("it was unplugged".into())),
        };
        let opened = provider.opened.clone();
        let hub = SourceHub::new(Arc::new(provider), events);
        let source = hub.video(&SourceSpec::Camera { id: "a".into() });
        wait_for(|| opened.load(Ordering::SeqCst) == 2 && source.status().error.is_some());
        thread::sleep(Duration::from_millis(50));
        let ended = RecorderEvent::SourceEnded {
            source: "camera a".into(),
            reason: Some("it was unplugged".into()),
        };
        // That it is not found afterwards says nothing new.
        assert_eq!(heard.drain().collect::<Vec<_>>(), [ended]);
    }

    #[test]
    fn the_status_tells_the_size_and_the_failure() {
        let hub = SourceHub::new(Arc::new(Flaky::default()), Events::new());
        let spec = SourceSpec::Camera { id: "a".into() };
        assert_eq!(hub.video_status(&spec), None);
        let camera = hub.video(&spec);
        wait_for(|| hub.video_status(&spec).unwrap().size == Some((1, 1)));
        let gone = SourceSpec::Window {
            id: "w".into(),
            title: String::new(),
        };
        let _window = hub.video(&gone);
        wait_for(|| hub.video_status(&gone).unwrap().error.is_some());
        let status = hub.video_status(&gone).unwrap();
        assert_eq!(status.error, Some(SourceError::NotFound("window".into())));
        assert!(!status.live);
        drop(camera);
        assert_eq!(hub.video_status(&spec), None);
    }
}
