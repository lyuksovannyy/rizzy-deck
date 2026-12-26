//! The program: the active scene, drawn frame after frame.
//!
//! One thread draws for everybody: recording, replay, preview and whoever subscribes, such as the
//! virtual camera. It sleeps while there is nobody, and leaves out the frames that nobody takes. Two
//! more take what it has drawn: one converts it for the encoders, the other makes the small pictures
//! for previews. So each of the three has the whole time of a frame for its part.
//!
//! What is only looked at is drawn by other threads than what is recorded, with a lower priority (see
//! [`Purpose`]), and in no larger size than somebody wants. A computer that is too slow for both loses
//! pictures of the preview first, though the two still share its memory and its cores: the numbers are
//! in `examples/frame_rate.rs`.
//!
//! Frame `n` stands for the moment
//! `origin + n / fps` of the media clock and is drawn [`VIDEO_DELAY`] later, from the pictures that
//! were on at that moment.

use crate::compositor::{BufferPool, Compositor, Purpose, bgra_to_nv12};
use crate::hub::{CATCH_UP, SourceHub, VIDEO_DELAY, VideoSource};
use crate::pacing::{Clock, FrameRate, Pacer, SystemClock};
use crate::scene::{CanvasSize, Scene, SceneId, SourceSpec};
use bytes::Bytes;
use deck_core::color::Rgb;
use deck_core::media::{LossySender, MediaClock, VideoFrame, VideoRx, lossy_channel};
use flume::{Receiver, Sender};
use parking_lot::{Condvar, Mutex};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// A new scene is shown when all of its sources have a picture, or after this long.
const SWITCH_PATIENCE: Duration = Duration::from_millis(700);

/// Which frames a subscriber gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewOptions {
    /// The largest size; the frame keeps the shape of the canvas. `None` for the size of the
    /// program itself, which costs nothing extra.
    pub max_size: Option<CanvasSize>,
    /// The highest frame rate. Frames are left out to get below it.
    pub max_fps: Option<FrameRate>,
}

impl Default for PreviewOptions {
    /// 960x540 at 30 fps.
    fn default() -> Self {
        Self {
            max_size: Some(CanvasSize::new(960, 540)),
            max_fps: Some(FrameRate::FPS_30),
        }
    }
}

/// The size and pace of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Format {
    pub size: CanvasSize,
    pub rate: FrameRate,
    /// When frame 0 was.
    pub origin: Duration,
}

impl Format {
    /// The start of the first frame at or after a time.
    pub fn next_frame(&self, time: Duration) -> Duration {
        let since = time.saturating_sub(self.origin);
        let index = self.rate.index_at(since);
        let at = self.origin + self.rate.time_of(index);
        if at >= time {
            at
        } else {
            self.origin + self.rate.time_of(index + 1)
        }
    }
}

/// A frame for the encoders.
pub(crate) struct ProgramFrame<'a> {
    pub frame: &'a VideoFrame,
    /// Frames left out right before it, because drawing or converting took too long.
    pub skipped: u64,
    /// Whether no source had a new picture since the frame before.
    pub repeated: bool,
    nv12: OnceCell<Bytes>,
    pool: &'a BufferPool,
}

impl ProgramFrame<'_> {
    /// The picture as NV12, converted once for all who ask.
    pub fn nv12(&self) -> Bytes {
        self.nv12
            .get_or_init(|| {
                let mut data = self.pool.take();
                bgra_to_nv12(Purpose::Recording, self.frame, &mut data);
                self.pool.share(data)
            })
            .clone()
    }
}

/// Receives every frame; returns false when it wants no more.
pub(crate) type Sink = Box<dyn FnMut(&ProgramFrame<'_>) -> bool + Send>;

/// Somebody who gets frames. It can be moved from one program to another.
#[derive(Clone)]
pub(crate) struct Tap {
    /// Clones have the same.
    number: u64,
    tx: LossySender<VideoFrame>,
    options: PreviewOptions,
    /// The time from which on the next frame is wanted.
    next: Duration,
}

impl Tap {
    pub fn new(options: PreviewOptions) -> (Self, VideoRx) {
        let (tx, rx) = lossy_channel(2);
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let tap = Self {
            number: NUMBER.fetch_add(1, Ordering::Relaxed),
            tx,
            options,
            next: Duration::ZERO,
        };
        (tap, rx)
    }

    /// Whether it gets the frame of this time of a program with this rate.
    fn takes(&mut self, time: Duration, rate: FrameRate) -> bool {
        if time < self.next {
            return false;
        }
        if let Some(limit) = self.options.max_fps {
            // Half a frame of slack, or 60 fps limited to 30 would sometimes give 20.
            let slack = rate.interval() / 2;
            let next = (self.next + limit.interval()).max(time);
            self.next = if limit.interval() > slack * 2 {
                next.max(time + slack)
            } else {
                time
            };
        }
        true
    }
}

/// A frame on its way to the encoders.
struct Drawn {
    frame: VideoFrame,
    skipped: u64,
    repeated: bool,
}

/// A frame on its way to those who watch, with their largest sizes.
struct Shown {
    frame: VideoFrame,
    to: Vec<(LossySender<VideoFrame>, Option<CanvasSize>)>,
}

/// Frames that may wait to be converted. When there are more, drawing waits.
const WAITING: usize = 2;

struct Fade {
    from: Arc<Scene>,
    start: Duration,
    length: Duration,
}

struct Pending {
    scene: Arc<Scene>,
    fade: Duration,
    deadline: Instant,
}

struct State {
    scene: Arc<Scene>,
    pending: Option<Pending>,
    fade: Option<Fade>,
    /// Holds open the sources that are drawn or about to be.
    sources: HashMap<SourceSpec, Arc<VideoSource>>,
    /// How many recordings need the format to stay as it is.
    locks: usize,
    format: Option<Format>,
    sinks: Vec<Sink>,
    /// They are taken out while they get a frame.
    sinks_busy: bool,
    taps: Vec<Tap>,
    render_time: Duration,
    stop: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    hub: SourceHub,
}

/// Draws the active scene.
pub(crate) struct Program {
    shared: Arc<Shared>,
    /// The one that draws, and those that end after it.
    threads: Vec<JoinHandle<()>>,
}

/// Keeps size and frame rate of the program unchanged while it exists.
pub(crate) struct FormatLock {
    shared: Arc<Shared>,
    pub format: Format,
}

impl Drop for FormatLock {
    fn drop(&mut self) {
        self.shared.state.lock().locks -= 1;
    }
}

impl State {
    /// Size and frame rate of the scene that is on or about to be.
    fn wanted_format(&self) -> (CanvasSize, FrameRate) {
        let pending = self.pending.as_ref().map(|pending| &pending.scene);
        let scene = pending.unwrap_or(&self.scene);
        (scene.canvas.even(), scene.fps)
    }

    /// Opens the sources of the scenes in use and closes all others.
    fn update_sources(&mut self, hub: &SourceHub) {
        let scenes = [
            Some(&self.scene),
            self.pending.as_ref().map(|p| &p.scene),
            self.fade.as_ref().map(|f| &f.from),
        ];
        let needed: Vec<&SourceSpec> = scenes
            .into_iter()
            .flatten()
            .flat_map(|scene| &scene.items)
            .filter(|item| item.visible)
            .map(|item| &item.source)
            .collect();
        self.sources.retain(|spec, _| needed.contains(&spec));
        for spec in needed {
            if !self.sources.contains_key(spec) {
                self.sources.insert(spec.clone(), hub.video(spec));
            }
        }
    }

    fn has_sinks(&self) -> bool {
        self.sinks_busy || !self.sinks.is_empty()
    }

    /// Whether frames are, or are about to be, recorded.
    fn is_recorded(&self) -> bool {
        self.locks > 0 || self.has_sinks()
    }

    fn is_used(&self) -> bool {
        self.is_recorded() || !self.taps.is_empty()
    }

    fn is_settled(&self, scene: &Scene) -> bool {
        let mut items = scene.items.iter().filter(|item| item.visible);
        items.all(|item| {
            let source = self.sources.get(&item.source);
            source.is_none_or(|source| source.is_settled())
        })
    }

    /// The format to draw in. It follows the scene unless it is locked.
    fn update_format(&mut self) -> Format {
        self.follow_format((self.scene.canvas.even(), self.scene.fps))
    }

    fn follow_format(&mut self, (size, rate): (CanvasSize, FrameRate)) -> Format {
        match self.format {
            Some(format) if self.locks > 0 || (format.size, format.rate) == (size, rate) => format,
            old => {
                let origin = match old {
                    Some(old) if old.rate == rate => old.origin,
                    _ => MediaClock::now(),
                };
                *self.format.insert(Format { size, rate, origin })
            }
        }
    }
}

impl Program {
    pub fn start(hub: SourceHub, scene: Scene) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                scene: Arc::new(scene),
                pending: None,
                fade: None,
                sources: HashMap::new(),
                locks: 0,
                format: None,
                sinks: Vec::new(),
                sinks_busy: false,
                taps: Vec::new(),
                render_time: Duration::ZERO,
                stop: false,
            }),
            wake: Condvar::new(),
            hub,
        });
        // These end when the one that draws does, or if it was never started.
        let (to_sinks, drawn) = flume::bounded(WAITING);
        let (to_taps, shown) = lossy_channel(1);
        let for_sinks = shared.clone();
        let for_drawing = shared.clone();
        let spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
            thread::Builder::new().name(name.into()).spawn(run)
        };
        let feed = move || feed_sinks(&for_sinks, &drawn);
        let feeding = spawn("deck-program-out", Box::new(feed))?;
        let showing = spawn("deck-preview", Box::new(move || feed_taps(&shown)))?;
        let draw = move || draw_frames(&for_drawing, &to_sinks, &to_taps);
        let drawing = spawn("deck-program", Box::new(draw))?;
        Ok(Self {
            shared,
            threads: vec![drawing, feeding, showing],
        })
    }

    /// Fixes size and frame rate, and wakes the sources. If a scene is about to be switched to, it
    /// decides.
    pub fn lock_format(&self) -> FormatLock {
        let mut state = self.shared.state.lock();
        let wanted = state.wanted_format();
        let format = state.follow_format(wanted);
        state.locks += 1;
        state.update_sources(&self.shared.hub);
        self.shared.wake.notify_all();
        FormatLock {
            shared: self.shared.clone(),
            format,
        }
    }

    /// Size and frame rate of the active scene, which the program has unless it is locked.
    pub fn wanted_format(&self) -> (CanvasSize, FrameRate) {
        self.shared.state.lock().wanted_format()
    }

    /// Waits until nobody holds the format any more, or for `patience`.
    pub fn wait_for_unlock(&self, patience: Duration) {
        let end = Instant::now() + patience;
        while self.shared.state.lock().locks > 0 && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until every source of the scene has a picture or failed, at most for `patience`.
    pub fn wait_for_sources(&self, patience: Duration) {
        let end = Instant::now() + patience;
        loop {
            let settled = {
                let state = self.shared.state.lock();
                state.is_settled(&state.scene)
            };
            if settled || Instant::now() >= end {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn add_sink(&self, sink: Sink) {
        self.shared.state.lock().sinks.push(sink);
        self.shared.wake.notify_all();
    }

    /// Frames for a preview or another program. The oldest is dropped when nobody takes them.
    pub fn subscribe(&self, options: PreviewOptions) -> VideoRx {
        let (tap, rx) = Tap::new(options);
        self.add_tap(tap);
        rx
    }

    pub fn add_tap(&self, tap: Tap) {
        self.shared.state.lock().taps.push(tap);
        self.shared.wake.notify_all();
    }

    /// Sends it nothing more.
    pub fn remove_tap(&self, tap: &Tap) {
        let mut state = self.shared.state.lock();
        state.taps.retain(|other| other.number != tap.number);
    }

    /// Goes to another scene, fading for this long.
    pub fn switch(&self, scene: Scene, fade: Duration) {
        let mut state = self.shared.state.lock();
        let scene = Arc::new(scene);
        if state.is_used() {
            state.pending = Some(Pending {
                scene,
                fade,
                deadline: Instant::now() + SWITCH_PATIENCE,
            });
            state.update_sources(&self.shared.hub);
        } else {
            state.scene = scene;
            state.pending = None;
        }
    }

    /// Replaces the scenes in use by their edited versions, at once.
    pub fn update(&self, scenes: &[Scene]) {
        let mut state = self.shared.state.lock();
        let edited = |id: &SceneId| scenes.iter().find(|s| s.id == *id).cloned().map(Arc::new);
        if let Some(scene) = edited(&state.scene.id) {
            state.scene = scene;
        }
        if let Some(pending) = &mut state.pending
            && let Some(scene) = edited(&pending.scene.id)
        {
            pending.scene = scene;
        }
        if state.is_used() {
            state.update_sources(&self.shared.hub);
        }
    }

    /// The pictures per second of the fastest screen, window or camera in the scene.
    pub fn source_rate(&self) -> Option<f64> {
        let state = self.shared.state.lock();
        let live = state.sources.iter().filter(|(spec, _)| spec.is_live());
        live.filter_map(|(_, source)| source.status().fps)
            .reduce(f64::max)
    }

    /// How long drawing the last frame took.
    pub fn render_time(&self) -> Duration {
        self.shared.state.lock().render_time
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.shared.state.lock().stop = true;
        self.shared.wake.notify_all();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// What the sources showed in a frame, by the time of their pictures.
type Seen = HashMap<SourceSpec, Option<Duration>>;

fn draw_frames(shared: &Shared, to_sinks: &Sender<Drawn>, to_taps: &LossySender<Shown>) {
    let mut compositor = Compositor::new();
    let mut seen = Seen::new();
    let mut pacer: Option<(Format, Pacer)> = None;
    loop {
        let format = {
            let mut state = shared.state.lock();
            state.taps.retain(|tap| !tap.tx.is_closed());
            while !state.is_used() && !state.stop {
                // Closes the sources.
                state.sources.clear();
                state.fade = None;
                if let Some(pending) = state.pending.take() {
                    state.scene = pending.scene;
                }
                pacer = None;
                shared.wake.wait(&mut state);
            }
            if state.stop {
                return;
            }
            state.update_sources(&shared.hub);
            state.update_format()
        };
        let pacer = match &mut pacer {
            Some((old, pacer)) if *old == format => pacer,
            slot => {
                let mut pacer = Pacer::new(format.rate, format.origin).with_patience(CATCH_UP);
                // The frames before now are nobody's loss.
                let _ = pacer.poll(SystemClock.now().saturating_sub(VIDEO_DELAY));
                &mut slot.insert((format, pacer)).1
            }
        };
        let tick = pacer.wait(&SystemClock, VIDEO_DELAY);
        let Some((drawn, shown)) = draw_frame(shared, format, tick, &mut compositor, &mut seen)
        else {
            continue;
        };
        if !shown.to.is_empty() {
            // One that is not finished with the frame before does not hold up anybody.
            let _ = to_taps.send(shown);
        }
        if let Some(drawn) = drawn {
            // Waits if the ones before are still being converted, and is late itself then.
            let _ = to_sinks.send(drawn);
        }
    }
}

/// Converts and hands out what was drawn, until nothing more is.
fn feed_sinks(shared: &Shared, drawn: &Receiver<Drawn>) {
    let pool = BufferPool::default();
    for drawn in drawn {
        // Taken out, so that a sink may use the program without a deadlock.
        let mut sinks = {
            let mut state = shared.state.lock();
            state.sinks_busy = true;
            std::mem::take(&mut state.sinks)
        };
        let program = ProgramFrame {
            frame: &drawn.frame,
            skipped: drawn.skipped,
            repeated: drawn.repeated,
            nv12: OnceCell::new(),
            pool: &pool,
        };
        sinks.retain_mut(|sink| sink(&program));
        let mut state = shared.state.lock();
        // Some may have been added meanwhile.
        sinks.append(&mut state.sinks);
        state.sinks = sinks;
        state.sinks_busy = false;
    }
}

/// Makes the pictures for previews and the like.
fn feed_taps(shown: &Receiver<Shown>) {
    let mut compositor = Compositor::for_watching();
    for Shown { frame, to } in shown {
        let size = CanvasSize::new(frame.width(), frame.height());
        for (tx, max_size) in to {
            let small = max_size.and_then(|max| shrink(size, max));
            let sent = match small {
                None => frame.clone(),
                Some(size) => compositor.fit(&frame, size, Rgb::new(0, 0, 0)),
            };
            // Closed ones are removed before the next frame.
            let _ = tx.send(sent);
        }
    }
}

/// `None` for a frame that nobody takes.
fn draw_frame(
    shared: &Shared,
    format: Format,
    tick: crate::pacing::Tick,
    compositor: &mut Compositor,
    seen: &mut Seen,
) -> Option<(Option<Drawn>, Shown)> {
    let time = tick.due;
    let started = Instant::now();
    let (scene, fade, sources, to, size) = {
        let mut state = shared.state.lock();
        let taps = state.taps.iter_mut();
        let to: Vec<_> = taps
            .filter_map(|tap| {
                let takes = tap.takes(time, format.rate);
                takes.then(|| (tap.tx.clone(), tap.options.max_size))
            })
            .collect();
        let is_recorded = state.is_recorded();
        if to.is_empty() && !is_recorded {
            return None;
        }
        compositor.purpose = match is_recorded {
            true => Purpose::Recording,
            false => Purpose::Watching,
        };
        let size = match is_recorded {
            true => format.size,
            false => largest(format.size, to.iter().map(|(_, max)| *max)),
        };
        let ready = state.pending.as_ref().is_some_and(|pending| {
            Instant::now() >= pending.deadline || state.is_settled(&pending.scene)
        });
        if ready && let Some(pending) = state.pending.take() {
            let from = std::mem::replace(&mut state.scene, pending.scene);
            state.fade = (!pending.fade.is_zero()).then_some(Fade {
                from,
                start: time,
                length: pending.fade,
            });
        }
        let amount = state.fade.as_ref().map(|fade| {
            let passed = time.saturating_sub(fade.start).as_secs_f32();
            passed / fade.length.as_secs_f32()
        });
        let fade = match (&state.fade, amount) {
            (Some(fade), Some(amount)) if amount < 1.0 => Some((fade.from.clone(), amount)),
            _ => None,
        };
        if fade.is_none() && state.fade.take().is_some() {
            state.update_sources(&shared.hub);
        }
        (state.scene.clone(), fade, state.sources.clone(), to, size)
    };
    let now = RefCell::new(Seen::with_capacity(sources.len()));
    let picture = |spec: &SourceSpec| {
        let frame = sources.get(spec)?.frame_at(time);
        let pts = frame.as_ref().map(VideoFrame::pts);
        now.borrow_mut().insert(spec.clone(), pts);
        frame
    };
    let mut frame = compositor.render(&scene, size, time, picture);
    if let Some((from, amount)) = fade {
        let from = compositor.render(&from, size, time, picture);
        frame = compositor.mix(&from, &frame, amount);
    }
    let render_time = started.elapsed();

    let now = now.into_inner();
    let repeated = *seen == now;
    *seen = now;

    let mut state = shared.state.lock();
    state.render_time = render_time;
    let drawn = state.has_sinks().then(|| Drawn {
        frame: frame.clone(),
        skipped: tick.skipped,
        repeated,
    });
    Some((drawn, Shown { frame, to }))
}

/// The smallest size of the program from which everybody gets what they want.
fn largest(size: CanvasSize, wanted: impl Iterator<Item = Option<CanvasSize>>) -> CanvasSize {
    let wanted = wanted.map(|max| max.and_then(|max| shrink(size, max)).unwrap_or(size));
    wanted
        .max_by_key(|size| u64::from(size.width) * u64::from(size.height))
        .unwrap_or(size)
}

/// The size of a picture of `size` that has to fit in `max`; `None` if it does already.
fn shrink(size: CanvasSize, max: CanvasSize) -> Option<CanvasSize> {
    let (width, height) = (f64::from(size.width), f64::from(size.height));
    let scale = (f64::from(max.width) / width).min(f64::from(max.height) / height);
    let side = |len: f64| ((len * scale).round() as u32).max(1);
    (scale < 1.0).then(|| CanvasSize::new(side(width), side(height)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::BuiltinSources;
    use crate::events::Events;
    use crate::scene::SceneItem;
    use crate::source::NoSources;

    fn colored(color: Rgb) -> Scene {
        let mut scene = Scene::new("test");
        scene.canvas = CanvasSize::new(64, 36);
        scene.fps = FrameRate::FPS_30;
        scene.with_item(SceneItem::new(
            SourceSpec::Color { color },
            0.0,
            0.0,
            64.0,
            36.0,
        ))
    }

    fn program(scene: Scene) -> Program {
        let sources = Arc::new(BuiltinSources::new(NoSources));
        Program::start(SourceHub::new(sources, Events::new()), scene).unwrap()
    }

    fn wait_for(frames: &VideoRx, what: impl Fn(&[u8]) -> bool) -> Vec<VideoFrame> {
        let mut seen = Vec::new();
        for _ in 0..150 {
            let frame = frames.recv_timeout(Duration::from_secs(5)).unwrap();
            let done = what(&frame.data()[..4]);
            seen.push(frame);
            if done {
                return seen;
            }
        }
        panic!("it did not appear");
    }

    #[test]
    fn frames_are_evenly_spaced_and_scenes_fade() {
        let program = program(colored(Rgb::new(255, 0, 0)));
        let everything = PreviewOptions {
            max_size: None,
            max_fps: None,
        };
        let frames = program.subscribe(everything);
        wait_for(&frames, |p| p == [0, 0, 255, 255]);
        program.switch(colored(Rgb::new(0, 0, 255)), Duration::from_millis(300));
        let seen = wait_for(&frames, |p| p == [255, 0, 0, 255]);
        let between = seen.iter().filter(|f| f.data()[0] > 0 && f.data()[2] > 0);
        assert!(between.count() >= 2, "it did not fade");
        for pair in seen.windows(2) {
            let step = (pair[1].pts() - pair[0].pts()).as_secs_f64() * 30.0;
            assert!((step - step.round()).abs() < 1e-3, "off the grid: {step}");
        }
    }

    #[test]
    fn frames_show_what_was_on_at_their_time() {
        let flash = SourceSpec::TestPattern {
            pattern: crate::scene::TestPattern::Flash,
            width: 64,
            height: 36,
            fps: FrameRate::FPS_60,
        };
        let mut scene = colored(Rgb::new(0, 0, 0));
        scene.items = vec![SceneItem::new(flash, 0.0, 0.0, 64.0, 36.0)];
        let program = program(scene);
        let frames = program.subscribe(PreviewOptions {
            max_size: None,
            max_fps: None,
        });
        wait_for(&frames, |p| p[0] == 255);
        let mut wrong = Vec::new();
        for _ in 0..70 {
            let frame = frames.recv_timeout(Duration::from_secs(5)).unwrap();
            let into = frame.pts().subsec_nanos();
            println!("{:?} {}", frame.pts(), frame.data()[0]);
            // The source has a frame at the start of every second, and at 100 ms.
            if (frame.data()[0] == 255) != (into < 100_000_000) {
                wrong.push(frame.pts());
            }
        }
        // A computer that is busy may be late once.
        assert!(wrong.len() <= 1, "{wrong:?}");
    }

    #[test]
    fn previews_are_small_and_the_format_can_be_locked() {
        let program = program(colored(Rgb::new(255, 0, 0)));
        let frames = program.subscribe(PreviewOptions {
            max_size: Some(CanvasSize::new(32, 32)),
            max_fps: None,
        });
        let frame = frames.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((frame.width(), frame.height()), (32, 18));

        let lock = program.lock_format();
        let mut large = colored(Rgb::new(0, 255, 0));
        large.canvas = CanvasSize::new(640, 640);
        program.switch(large, Duration::ZERO);
        // Letterboxed into the old shape.
        let seen = wait_for(&frames, |p| p == [0, 0, 0, 255]);
        assert_eq!(seen.last().map(|f| (f.width(), f.height())), Some((32, 18)));
        assert_eq!(program.lock_format().format, lock.format);
        let square = (CanvasSize::new(640, 640), FrameRate::FPS_30);
        assert_eq!(program.wanted_format(), square);
        drop(lock);
        program.wait_for_unlock(Duration::ZERO);
        // Also while the next scene still waits for its sources.
        let mut slow = colored(Rgb::new(0, 255, 0));
        slow.canvas = CanvasSize::new(100, 100);
        program.switch(slow, Duration::ZERO);
        assert_eq!(program.lock_format().format.size, CanvasSize::new(100, 100));
        let mut large = colored(Rgb::new(0, 255, 0));
        large.canvas = CanvasSize::new(640, 640);
        program.switch(large, Duration::ZERO);
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            let frame = frames.recv_timeout(Duration::from_secs(5)).unwrap();
            if frame.height() == 32 {
                return;
            }
        }
        panic!("the format did not follow the scene");
    }

    #[test]
    fn only_what_somebody_takes_is_drawn() {
        let hd = CanvasSize::FULL_HD;
        let max = |width, height| Some(CanvasSize::new(width, height));
        let size = |wanted: &[Option<CanvasSize>]| largest(hd, wanted.iter().copied());
        let small = size(&[max(640, 640), max(320, 90)]);
        assert_eq!(small, CanvasSize::new(640, 360));
        assert_eq!(size(&[max(640, 640), None]), hd);
        assert_eq!(size(&[max(4000, 4000)]), hd);

        // A preview with 5 of the 30 frames.
        let program = program(colored(Rgb::new(255, 0, 0)));
        let frames = program.subscribe(PreviewOptions {
            max_size: max(32, 32),
            max_fps: Some(FrameRate::whole(5)),
        });
        let frame = frames.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((frame.width(), frame.height()), (32, 18));
        let shared = &program.shared;
        let format = shared.state.lock().format.unwrap();
        let mut compositor = Compositor::new();
        let mut drawn = 0;
        for n in 1000..1030 {
            let tick = crate::pacing::Tick {
                index: n,
                due: format.origin + format.rate.time_of(n),
                skipped: 0,
            };
            let made = draw_frame(shared, format, tick, &mut compositor, &mut Seen::new());
            drawn += usize::from(made.is_some());
            assert!(made.is_none_or(|(_, shown)| shown.frame.width() == 32));
        }
        assert!((1..=10).contains(&drawn), "{drawn}");
        assert_eq!(compositor.purpose, Purpose::Watching);
        // Every frame counts for a recording, in the whole size.
        let _lock = program.lock_format();
        let tick = crate::pacing::Tick {
            index: 1031,
            due: format.origin + format.rate.time_of(1031),
            skipped: 0,
        };
        let made = draw_frame(shared, format, tick, &mut compositor, &mut Seen::new());
        assert_eq!(made.map(|(_, shown)| shown.frame.width()), Some(64));
        assert_eq!(compositor.purpose, Purpose::Recording);
    }

    #[test]
    fn frames_of_a_format() {
        let format = Format {
            size: CanvasSize::FULL_HD,
            rate: FrameRate::FPS_30,
            origin: Duration::from_secs(10),
        };
        let third = Duration::from_nanos(33_333_333);
        assert_eq!(
            format.next_frame(Duration::from_secs(3)),
            Duration::from_secs(10)
        );
        assert_eq!(
            format.next_frame(Duration::from_millis(10_001)),
            format.origin + third
        );
        assert_eq!(
            format.next_frame(format.origin + third),
            format.origin + third
        );
    }
}
