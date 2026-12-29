//! The thread of a [`Player`](super::Player).
//!
//! # What drives it
//!
//! While it plays, the sound output is the clock: the time that is seen is the time that is heard. The output
//! counts in blocks of some milliseconds, so [`Clock`] follows the clock of the computer and corrects that
//! slowly. Without sounds, silence is played, which counts the same.
//!
//! If a video cannot follow, first the rate of its pictures goes down (see [`Worker::fall_behind`]), and if it
//! is more than [`LATE`] behind, no more sound is given to the output. That runs dry, its count stands still,
//! and so everything waits for the video, without a sound that is lost.
//!
//! When nothing plays and every picture is there, the thread waits for a command.

use super::draw::{DrawAsk, TextBox, VideoDrawer};
use super::edit::{Edit, SoundEdit, gain, picture_within};
use super::feeds::{PICTURES_BEHIND, PictureFeed, PictureSetup, SoundFeed, Wake};
use super::media::{Halt, Media};
use super::player::{
    OnPictures, PlayView, PlayerEvent, PlayerProblem, PlayerState, ProblemWith, Seek, Shown,
};
use super::sound::{
    CHAIN_BLOCK, Limiter, RAMP, Ramp, SOUND_RATE, SoundChain, SoundMaker, SoundOut, fade_sound,
    frame_at, run_in_from, time_of,
};
use super::strip::KeyPictures;
use super::take::{MAX_SOUNDS, Sound, Take};
use super::view::TrackView;
use crate::error::RecorderError;
use crate::pacing::FrameRate;
use crate::scene::{CanvasSize, Crop};
use deck_core::bus::Bus;
use deck_core::flume::{Receiver, Sender};
use deck_core::media::VideoFrame;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A video that is later than this makes everything wait.
const LATE: Duration = Duration::from_millis(500);
/// How long a dragged time has to rest before the real picture is looked for.
const REST: Duration = Duration::from_millis(120);
/// How long it may wait for media without saying so.
const PATIENCE: Duration = Duration::from_millis(300);
/// The time between two looks at the sound output while playing.
const TICK: Duration = Duration::from_millis(5);
/// How often the position is told while playing.
const TELL: Duration = Duration::from_millis(40);
/// Frames of sound that have to be there before it plays.
const START: u64 = SOUND_RATE as u64 / 10;
/// The most frames that are mixed at once.
const MIX: usize = SOUND_RATE as usize / 50;
/// How far ahead a stream is opened that takes over from another one without a gap.
const TAKE_OVER: Duration = Duration::from_millis(400);
/// Over this time pictures that are missing are counted.
const WINDOW: Duration = Duration::from_secs(2);
/// Which part of them may be missing.
const MAY_MISS: f64 = 0.1;
/// The sound output is closed after a pause of this length.
const REST_OF_OUTPUT: Duration = Duration::from_secs(10);
/// The widths in which videos are decoded, so that not every change of the window opens the files again.
const WIDTHS: [u32; 6] = [320, 640, 960, 1280, 1920, 2560];
/// With fewer pictures per second than this each is shown more than once. A little less than films have.
const SLOWEST: f64 = 23.0;
/// How many key pictures a video has at most, unless they would be closer than [`KEYS_APART`].
const KEYS: u32 = 120;
/// The recorder makes a key frame every two seconds.
const KEYS_APART: Duration = Duration::from_secs(2);
/// If there are more than this, ten are made first.
const KEYS_AT_ONCE: u32 = 20;

/// What a player is told.
pub(super) enum Command {
    Edit(Arc<Edit>),
    View(PlayView),
    Play,
    Pause,
    Seek(Duration, Seek),
    Step(i32),
    /// There is something new in a queue.
    Wake,
    /// Key pictures of a video. `true` if better ones follow.
    Keys(usize, Result<KeyPictures, RecorderError>, bool),
    Close,
}

/// What a player may be asked at any time.
#[derive(Default)]
pub(super) struct Shared {
    pub state: Mutex<PlayerState>,
    /// How many times it was sent somewhere.
    pub moves: AtomicU64,
    pub events: Bus<PlayerEvent>,
    pub keys: Mutex<BTreeMap<usize, Arc<KeyPictures>>>,
}

/// The time that is heard, which moves evenly although the output counts in blocks.
struct Clock {
    at: f64,
    /// What was given last. It never goes back.
    given: f64,
    last: Instant,
    heard: u64,
    changed: Instant,
}

impl Clock {
    /// How far it may be off before it jumps, in seconds.
    const JUMP: f64 = 0.05;
    /// How far it goes on by itself, in seconds.
    const ALONE: f64 = 0.01;

    fn new(now: Instant) -> Self {
        Self {
            at: 0.0,
            given: 0.0,
            last: now,
            heard: 0,
            changed: now,
        }
    }

    /// The time since the start, when so many frames were heard of those that were pushed.
    fn tick(&mut self, now: Instant, heard: u64, pushed: u64) -> Duration {
        let passed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        if heard != self.heard {
            self.heard = heard;
            self.changed = now;
        }
        let seconds = |frames: u64| frames as f64 / f64::from(SOUND_RATE);
        let heard = seconds(heard);
        if self.heard > 0 {
            self.at += passed;
            let off = heard - self.at;
            if off.abs() > Self::JUMP {
                self.at = heard;
            } else {
                self.at += off * (passed / 0.1).min(1.0);
            }
            // An output that stands still, because it was unplugged or has nothing to play, is not left
            // behind.
            let is_alive = now.saturating_duration_since(self.changed) < Duration::from_millis(30);
            let ahead = if is_alive { Self::ALONE } else { 0.0 };
            self.at = self.at.min(heard + ahead).min(seconds(pushed));
        }
        self.given = self.given.max(self.at);
        Duration::from_secs_f64(self.given)
    }
}

/// A video that is watched.
struct Screen {
    /// Its place in [`Take::tiles`].
    tile: usize,
    /// The box its pictures are decoded into.
    size: (u32, u32),
    feed: Option<PictureFeed>,
    /// Takes over as soon as it has the picture of the present time.
    next: Option<PictureFeed>,
    drawer: VideoDrawer,
    /// The number of the picture that was due last, for counting.
    due: u64,
}

impl Screen {
    fn is_ready(&self, at: Duration) -> bool {
        self.feed.as_ref().is_none_or(|feed| feed.is_ready(at))
    }
}

/// Pictures that were due, and those that were not there in time. One that the player itself was too late for
/// does not count: opening the files again would only make that worse.
struct Count {
    since: Instant,
    due: u64,
    missing: u64,
}

impl Count {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            due: 0,
            missing: 0,
        }
    }
}

/// A chain of effects, and where it is.
struct Running {
    chain: SoundChain,
    /// The frame that it takes next. After any other one it has to be run in again.
    next: Option<u64>,
}

impl Running {
    fn new(edit: SoundEdit) -> Self {
        Self {
            chain: SoundChain::new(edit),
            next: None,
        }
    }

    /// The sound at this place of the feed with its effects, from the cursor on.
    fn read(&mut self, edit: SoundEdit, feed: &SoundFeed, place: usize, out: &mut [f32]) {
        let start = feed.cursor + self.chain.latency() as u64;
        let run_in = SoundChain::run_in(edit);
        if self.next != Some(start) && run_in > 0 {
            if self.next.is_some() {
                self.chain = SoundChain::new(edit);
            }
            // What is no longer there cannot be heard; the blocks stay the same ones.
            let mut at = run_in_from(start, run_in).max(feed.first());
            let mut unheard = [0.0; 2 * CHAIN_BLOCK];
            while at < start {
                let to_block = CHAIN_BLOCK as u64 - at % CHAIN_BLOCK as u64;
                let frames = to_block.min(start - at);
                let part = &mut unheard[..2 * frames as usize];
                feed.copy(place, at, part);
                self.chain.process(part);
                at += frames;
            }
        }
        feed.copy(place, start, out);
        self.chain.process(out);
        self.next = Some(start + (out.len() / 2) as u64);
    }
}

/// One of the sounds that are mixed.
struct Voice {
    now: Running,
    edit: SoundEdit,
    /// The chain before the last change, with its changes, and how many frames it is still heard. Going from one to
    /// the other at once would click.
    before: Option<(Running, SoundEdit, u32)>,
    /// The volume of the view.
    volume: Ramp,
}

impl Voice {
    fn new(edit: SoundEdit) -> Self {
        Self {
            now: Running::new(edit),
            edit,
            before: None,
            volume: Ramp::new(0.0),
        }
    }

    fn read(
        &mut self,
        edit: SoundEdit,
        feed: &SoundFeed,
        place: usize,
        out: &mut [f32],
        spare: &mut Vec<f32>,
    ) {
        if !self.now.chain.set(edit) {
            let old = std::mem::replace(&mut self.now, Running::new(edit));
            let is_going_on = old.next == Some(feed.cursor + old.chain.latency() as u64);
            self.before = is_going_on.then_some((old, self.edit, RAMP));
        }
        self.edit = edit;
        self.now.read(edit, feed, place, out);
        if let Some((old, edit, left)) = &mut self.before {
            spare.resize(out.len(), 0.0);
            old.read(*edit, feed, place, spare);
            for (out, old) in out.chunks_mut(2).zip(spare.chunks(2)) {
                let share = *left as f32 / RAMP as f32;
                *left = left.saturating_sub(1);
                for (out, old) in out.iter_mut().zip(old) {
                    *out += (old - *out) * share;
                }
            }
            if *left == 0 {
                self.before = None;
            }
        }
    }
}

/// Makes one sound of all: for the output of a player, and for a [film](super::film).
pub(super) struct Mixer {
    /// By place in [`Take::sounds`].
    sounds: BTreeMap<usize, Voice>,
    all: Ramp,
    limiter: Limiter,
    one: Vec<f32>,
    spare: Vec<f32>,
    out: Vec<f32>,
}

/// Work on a thread of its own that can be stopped.
struct Job {
    halt: Halt,
    thread: JoinHandle<()>,
}

pub(super) struct Worker {
    media: Arc<dyn Media>,
    take: Arc<Take>,
    maker: SoundMaker,
    on_pictures: OnPictures,
    commands: Sender<Command>,
    is_woken: Arc<AtomicBool>,
    shared: Arc<Shared>,

    edit: Arc<Edit>,
    view: PlayView,
    /// The time that is seen and heard.
    position: Duration,
    is_playing: bool,
    /// Until when a drag has to rest.
    dragging: Option<Instant>,

    screens: Vec<Screen>,
    /// How much was given up because this computer is too slow; see [`Self::fall_behind`].
    slowness: u32,
    count: Count,

    out: Option<Box<dyn SoundOut>>,
    looked_at_out: Option<Instant>,
    /// Since when the output has nothing to do.
    idle: Option<Instant>,
    sound: Option<SoundFeed>,
    next_sound: Option<SoundFeed>,
    mixer: Mixer,
    /// Runs while sound is played: where it began, and how much was pushed.
    clock: Option<(Clock, Duration, u64)>,
    /// Everything waits for a video.
    is_held: bool,

    /// Since when media are missing, and whether that is long enough to say so.
    waiting: Option<Instant>,
    is_loading: bool,
    problems: Vec<PlayerProblem>,
    told: Instant,
    told_position: (Duration, u64),
    /// How many times it has gone where it was sent, counting those that were passed over.
    moves: u64,

    /// Makes key pictures.
    keys: Option<Job>,
    /// Videos that have key pictures, or cannot have any.
    has_keys: Vec<usize>,
    /// Readers that were told to end.
    ending: Vec<JoinHandle<()>>,
}

impl Worker {
    pub fn new(
        media: Arc<dyn Media>,
        take: Arc<Take>,
        maker: SoundMaker,
        on_pictures: OnPictures,
        commands: Sender<Command>,
        shared: Arc<Shared>,
    ) -> Self {
        let now = Instant::now();
        Self {
            media,
            take,
            maker,
            on_pictures,
            commands,
            is_woken: Arc::default(),
            shared,
            edit: Arc::default(),
            view: PlayView::default(),
            position: Duration::ZERO,
            is_playing: false,
            dragging: None,
            screens: Vec::new(),
            slowness: 0,
            count: Count::new(now),
            out: None,
            looked_at_out: None,
            idle: None,
            sound: None,
            next_sound: None,
            mixer: Mixer::new(0.0),
            clock: None,
            is_held: false,
            waiting: None,
            is_loading: false,
            problems: Vec::new(),
            told: now,
            told_position: (Duration::ZERO, 0),
            moves: 0,
            keys: None,
            has_keys: Vec::new(),
            ending: Vec::new(),
        }
    }

    pub fn run(mut self, commands: &Receiver<Command>) {
        loop {
            let first = match self.tick() {
                None => commands.recv().ok(),
                // Nothing came: only the time has.
                Some(wait) => match commands.recv_timeout(wait) {
                    Ok(command) => Some(command),
                    Err(_) if commands.is_disconnected() => None,
                    Err(_) => continue,
                },
            };
            let Some(first) = first else {
                break;
            };
            if !self.obey(std::iter::once(first).chain(commands.try_iter())) {
                break;
            }
        }
        self.finish();
    }

    /// Follows everything that queued up. False at the end.
    fn obey(&mut self, commands: impl Iterator<Item = Command>) -> bool {
        // Of several times to go to only the last one counts.
        let mut seek = None;
        for command in commands {
            match command {
                Command::Seek(at, how) => {
                    self.moves += 1;
                    seek = Some((at, how));
                    continue;
                }
                Command::Wake => {
                    self.is_woken.store(false, Ordering::Release);
                    continue;
                }
                Command::Close => return false,
                _ => {}
            }
            if let Some((at, how)) = seek.take() {
                self.seek(at, how);
            }
            match command {
                Command::Edit(edit) => self.set_edit(edit),
                Command::View(view) => self.set_view(view),
                Command::Play => self.play(),
                Command::Pause => self.pause(),
                Command::Step(pictures) => {
                    self.moves += 1;
                    self.step(pictures);
                }
                Command::Keys(tile, keys, is_first) => self.take_keys(tile, keys, is_first),
                Command::Seek(..) | Command::Wake | Command::Close => {}
            }
        }
        if let Some((at, how)) = seek {
            self.seek(at, how);
        }
        true
    }

    fn finish(mut self) {
        self.out = None;
        if let Some(Job { halt, thread }) = self.keys.take() {
            halt.set();
            self.ending.push(thread);
        }
        for screen in std::mem::take(&mut self.screens) {
            self.retire(screen.feed);
            self.retire(screen.next);
        }
        self.drop_sound();
        for thread in self.ending {
            if thread.join().is_err() {
                log::error!("a reader of the player panicked");
            }
        }
    }

    fn wake(&self) -> Wake {
        let (commands, is_woken) = (self.commands.clone(), self.is_woken.clone());
        Arc::new(move || {
            if !is_woken.swap(true, Ordering::AcqRel) {
                // Nobody is there to be woken at the end.
                let _ = commands.send(Command::Wake);
            }
        })
    }

    fn retire(&mut self, feed: Option<PictureFeed>) {
        self.ending.retain(|thread| !thread.is_finished());
        self.ending.extend(feed.and_then(PictureFeed::close));
    }

    fn drop_sound(&mut self) {
        let feeds = [self.sound.take(), self.next_sound.take()];
        let threads = feeds.into_iter().flatten().filter_map(SoundFeed::close);
        self.ending.extend(threads);
    }

    // Times

    /// What is played. An edit counts in milliseconds, so a picture that begins within the one of the start is the
    /// first, as it is in the saved file.
    fn range(&self) -> Range<Duration> {
        let Range { start, end } = self.edit.range(self.take.length);
        match self.take.picture_rate() {
            Some(rate) => picture_within(start, rate).min(end)..end,
            None => start..end,
        }
    }

    /// Pictures per second of the videos.
    fn own_rate(&self) -> FrameRate {
        self.take.picture_rate().unwrap_or(FrameRate::FPS_30)
    }

    /// Pictures per second that are shown: [`Self::own_rate`], more if that is lower than that of films, and
    /// less if this computer is too slow.
    fn rate(&self) -> FrameRate {
        let mut rate = self.own_rate();
        // More of the same picture, so that all of them are on for the same time. Films have 23.976.
        while rate.as_f64() < SLOWEST {
            rate = FrameRate::new(rate.num() * 2, rate.den()).unwrap_or(FrameRate::FPS_30);
        }
        for _ in 1..self.slowness {
            rate = FrameRate::new(rate.num(), rate.den() * 2).unwrap_or(rate);
        }
        rate
    }

    /// The time of the last picture before the end.
    fn last_picture(&self) -> Duration {
        let (rate, Range { start, end }) = (self.rate(), self.range());
        let index = rate.index_at(end);
        let index = match rate.time_of(index) >= end {
            true => index.saturating_sub(1),
            false => index,
        };
        rate.time_of(index).max(start)
    }

    /// The time whose pictures are shown: at the end the last ones.
    fn shown_time(&self) -> Duration {
        self.position.min(self.last_picture())
    }

    // Commands

    fn set_edit(&mut self, edit: Arc<Edit>) {
        let before = self.range();
        self.edit = edit;
        let Range { start, end } = self.range();
        let inside = self.position.clamp(start, end);
        if inside != self.position {
            self.seek(inside, Seek::Exact);
        } else if before.end != end && self.position == before.end && !self.is_playing {
            // It was at the old end, where it showed the last picture.
            self.go(inside);
        }
        self.resize_screens();
    }

    fn set_view(&mut self, view: PlayView) {
        let old = std::mem::replace(&mut self.view, view);
        if old.tiles == self.view.tiles {
            return;
        }
        let mut screens = std::mem::take(&mut self.screens);
        let gone = |screen: &mut Screen| !self.view.tiles.contains_key(&screen.tile);
        let gone: Vec<Screen> = screens.extract_if(.., gone).collect();
        self.screens = screens;
        for screen in gone {
            self.forget(&ProblemWith::Tile(self.id_of(screen.tile)));
            self.retire(screen.feed);
            self.retire(screen.next);
        }
        for tile in self.view.tiles.keys().copied().collect::<Vec<_>>() {
            let is_there = self.screens.iter().any(|screen| screen.tile == tile);
            if is_there || tile >= self.take.tiles.len() {
                continue;
            }
            let size = self.decoded_size(tile);
            let mut screen = Screen {
                tile,
                size,
                feed: None,
                next: None,
                drawer: VideoDrawer::new(),
                due: 0,
            };
            if self.dragging.is_none() {
                screen.feed = Some(self.open_pictures(tile, size, self.present(false)));
            }
            self.screens.push(screen);
        }
        self.resize_screens();
    }

    fn play(&mut self) {
        if self.is_playing {
            return;
        }
        let end = self.range().end;
        if self.dragging.is_none() && (self.position >= end || self.position > self.last_picture())
        {
            self.go(self.range().start);
        }
        self.is_playing = true;
        self.idle = None;
    }

    fn pause(&mut self) {
        self.is_playing = false;
        self.stop_sound();
    }

    fn seek(&mut self, at: Duration, how: Seek) {
        let Range { start, end } = self.range();
        let at = at.clamp(start, end);
        match how {
            Seek::Exact => {
                self.dragging = None;
                self.go(at);
            }
            Seek::Drag => {
                if self.dragging.is_some() && at == self.position {
                    return;
                }
                self.stop_sound();
                self.position = at;
                self.dragging = Some(Instant::now() + REST);
                // Nothing is decoded for times that are only passed.
                for index in 0..self.screens.len() {
                    let next = self.screens[index].next.take();
                    self.retire(next);
                    let feed = self.screens[index].feed.take();
                    self.retire(feed);
                }
                self.show_keys();
            }
        }
    }

    fn step(&mut self, pictures: i32) {
        self.dragging = None;
        self.pause();
        self.slowness = 0;
        // Where each picture is shown more than once, all of it is one step.
        let rate = self.own_rate();
        let now = rate.index_at(self.shown_time());
        let index = now.saturating_add_signed(pictures.into());
        let first = rate.index_at(self.range().start);
        let last = rate.index_at(self.last_picture());
        let at = rate.time_of(index.clamp(first, last.max(first)));
        // Where the kept pictures end, some more are read, for the next steps back.
        let rate = self.rate();
        let from = match pictures < 0 {
            true => rate.time_of(rate.index_at(at).saturating_sub(PICTURES_BEHIND as u64 - 1)),
            false => at,
        };
        self.go_from(at.max(self.range().start), from);
    }

    /// Goes to a time, and has the pictures from there on.
    fn go(&mut self, at: Duration) {
        self.go_from(at, at);
    }

    /// The same, with pictures from `from` on, which is not later.
    fn go_from(&mut self, at: Duration, from: Duration) {
        self.stop_sound();
        self.position = at;
        // The computer may have less to do than before. The graphics card takes longer for the first picture,
        // so for a single one it is not asked.
        self.slowness = match self.is_playing {
            true => self.slowness.min(1),
            false => 0,
        };
        let (at, from) = (self.shown_time(), from.min(self.last_picture()));
        for index in 0..self.screens.len() {
            let next = self.screens[index].next.take();
            self.retire(next);
            let (tile, size) = (self.screens[index].tile, self.screens[index].size);
            let setup = self.setup(size);
            if let Some(feed) = &mut self.screens[index].feed {
                // Hardware is no reason to open it again.
                let same = feed.setup.rate == setup.rate && feed.setup.size == setup.size;
                if same && feed.reaches(at) {
                    feed.rewind(at);
                    continue;
                }
            }
            let feed = self.open_pictures(tile, size, from);
            let old = self.screens[index].feed.replace(feed);
            self.retire(old);
        }
    }

    // Pictures

    fn id_of(&self, tile: usize) -> String {
        let tile = self.take.tiles.get(tile);
        tile.map(|tile| tile.id.clone()).unwrap_or_default()
    }

    /// The time at which a stream has to begin that is opened now: a little ahead while playing, because the
    /// time goes on until its first picture is there.
    fn present(&self, takes_over: bool) -> Duration {
        let at = self.shown_time();
        match self.clock.is_some() && !self.is_held {
            true if takes_over => at + TAKE_OVER,
            true => at + TAKE_OVER / 2,
            false => at,
        }
        .min(self.last_picture())
    }

    fn setup(&self, size: (u32, u32)) -> PictureSetup {
        PictureSetup {
            rate: self.rate(),
            size,
            use_hardware: self.slowness > 0,
        }
    }

    fn open_pictures(&self, tile: usize, size: (u32, u32), at: Duration) -> PictureFeed {
        let (media, setup) = (self.media.clone(), self.setup(size));
        PictureFeed::open(media, &self.take.tiles[tile], at, setup, self.wake())
    }

    /// The box in which a video is decoded, so that what is left of it after cropping fills its room.
    fn decoded_size(&self, tile: usize) -> (u32, u32) {
        let video = &self.take.tiles[tile];
        let Some((width, height)) = video.size() else {
            return (WIDTHS[0], WIDTHS[0]);
        };
        let room = self.view.tiles.get(&tile).copied();
        let room = room.unwrap_or(CanvasSize::new(WIDTHS[0], WIDTHS[0]));
        let track = self.edit.track(&video.id);
        let room = match track.is_on_its_side() {
            true => CanvasSize::new(room.height, room.width),
            false => room,
        };
        let (kept_x, kept_y) = kept(track.crop);
        let shape = f64::from(width) / f64::from(height);
        let wanted = f64::from(room.width) / kept_x;
        let wanted = wanted.min(f64::from(room.height) / kept_y * shape);
        // A few pixels are no reason for the next size.
        let step = WIDTHS
            .into_iter()
            .find(|step| f64::from(*step) >= wanted * 0.95);
        let across = step.unwrap_or(width).min(width).max(1);
        let down = (f64::from(across) / shape).ceil() as u32;
        (across, down.max(1))
    }

    /// Decodes videos in another size if their room or their crop asks for it.
    fn resize_screens(&mut self) {
        for index in 0..self.screens.len() {
            let tile = self.screens[index].tile;
            let size = self.decoded_size(tile);
            if size == self.screens[index].size {
                continue;
            }
            self.screens[index].size = size;
            if self.dragging.is_none() {
                let next = self.open_pictures(tile, size, self.present(true));
                let old = self.screens[index].next.replace(next);
                self.retire(old);
            }
        }
    }

    /// Gives up something, as this computer is too slow: first the processor leaves the decoding to the
    /// graphics card, then there are half as many pictures, then a quarter.
    fn fall_behind(&mut self, now: Instant) {
        let Count { due, missing, .. } = std::mem::replace(&mut self.count, Count::new(now));
        let can_halve = self.rate().as_f64() / 2.0 >= 14.0;
        if self.slowness > 0 && !can_halve {
            return;
        }
        self.slowness += 1;
        log::info!(
            "{} of {} pictures were missing, going on with {} per second{}",
            missing,
            due,
            self.rate(),
            if self.slowness == 1 {
                " and hardware"
            } else {
                ""
            }
        );
        // The graphics card needs some time to start.
        let ahead = if self.is_held {
            Duration::ZERO
        } else {
            TAKE_OVER
        };
        let at = (self.present(true) + ahead).min(self.last_picture());
        for index in 0..self.screens.len() {
            let (tile, size) = (self.screens[index].tile, self.screens[index].size);
            let next = self.open_pictures(tile, size, at);
            let old = self.screens[index].next.replace(next);
            self.retire(old);
        }
    }

    /// Moves all videos to the present time, and hands over those that have changed.
    fn show(&mut self, now: Instant) {
        let at = self.shown_time();
        let is_running = self.clock.is_some() && !self.is_held;
        let mut pictures = Vec::new();
        for index in 0..self.screens.len() {
            let screen = &mut self.screens[index];
            if let Some(next) = &mut screen.next {
                next.advance(at);
                let has_come = next.now().is_some() && next.is_ready(at);
                if has_come || next.problem().is_some() {
                    let old = std::mem::replace(&mut screen.feed, screen.next.take());
                    self.retire(old);
                }
            }
            let screen = &mut self.screens[index];
            let Some(feed) = &mut screen.feed else {
                continue;
            };
            feed.advance(at);
            // While another stream is about to take over, this one is known to be too slow.
            if is_running && screen.next.is_none() && at >= feed.start && !feed.has_ended() {
                let due = feed.setup.rate.index_at(at);
                if due != screen.due {
                    screen.due = due;
                    self.count.due += 1;
                    self.count.missing += u64::from(!feed.is_ready(at));
                }
            }
            let problem = feed.problem().map(ToOwned::to_owned);
            // While something is looked for, only that is shown and nothing on the way to it.
            let picture = feed
                .now()
                .filter(|_| is_running || feed.is_ready(at))
                .cloned();
            let tile = screen.tile;
            if let Some(picture) = picture
                && let Some(drawn) = self.draw(index, &picture, at)
            {
                pictures.push((tile, drawn));
            }
            let with = ProblemWith::Tile(self.id_of(tile));
            match problem {
                Some(message) => self.report(with, message),
                None => self.forget(&with),
            }
        }
        if !pictures.is_empty() {
            let texts = self.boxes(&pictures);
            (self.on_pictures)(Shown {
                at,
                pictures,
                texts,
            });
        }
        let is_late = |screen: &Screen| !screen.is_ready(at.saturating_sub(LATE));
        if is_running && self.screens.iter().any(is_late) {
            self.is_held = true;
            self.fall_behind(now);
        } else if self.is_held && self.screens.iter().all(|screen| screen.is_ready(at)) {
            self.is_held = false;
            self.count = Count::new(now);
        } else if now.saturating_duration_since(self.count.since) >= WINDOW {
            let missing = self.count.missing as f64;
            if is_running && missing > self.count.due as f64 * MAY_MISS {
                self.fall_behind(now);
            } else {
                self.count = Count::new(now);
            }
        }
    }

    /// Draws a picture with the edit. `None` if that is what is shown already.
    fn draw(&mut self, index: usize, picture: &VideoFrame, at: Duration) -> Option<VideoFrame> {
        let screen = &mut self.screens[index];
        let tile = self.take.tiles.get(screen.tile)?;
        let video = tile.video_at(at)?;
        let (width, height) = (f64::from(picture.width()), f64::from(picture.height()));
        let (whole, left) = (video.whole(), video.kept(&self.edit).size);
        let kept_x = f64::from(left.width) / f64::from(whole.width);
        let kept_y = f64::from(left.height) / f64::from(whole.height);
        let side = |len: f64| (len.round() as u32).max(1);
        let mut size = CanvasSize::new(side(width * kept_x), side(height * kept_y));
        let shape = |(width, height): (u32, u32)| f64::from(width) / f64::from(height);
        let own = shape(tile.size()?);
        if (width / height / own - 1.0).abs() >= 0.02 {
            // A file of another shape than the largest one has black borders.
            size.width = side(f64::from(size.height) * own * kept_x / kept_y);
        }
        if self.edit.track(video.id).is_on_its_side() {
            size = CanvasSize::new(size.height, size.width);
        }
        let ask = DrawAsk {
            edit: &self.edit,
            video,
            size,
            length: self.take.length,
            at,
        };
        screen.drawer.draw(&ask, picture)
    }

    /// The texts on the pictures of these videos.
    fn boxes(&self, pictures: &[(usize, VideoFrame)]) -> Vec<(usize, Vec<TextBox>)> {
        let shown = pictures.iter().filter_map(|(tile, _)| {
            let screen = self.screens.iter().find(|screen| screen.tile == *tile)?;
            Some((*tile, screen.drawer.boxes().to_vec()))
        });
        shown.collect()
    }

    // Key pictures

    fn show_keys(&mut self) {
        let at = self.shown_time();
        let mut pictures = Vec::new();
        for index in 0..self.screens.len() {
            let tile = self.screens[index].tile;
            let keys = self.shared.keys.lock().get(&tile).cloned();
            if let Some(picture) = keys.and_then(|keys| keys.at(at).cloned())
                && let Some(drawn) = self.draw(index, &picture, at)
            {
                pictures.push((tile, drawn));
            }
        }
        if !pictures.is_empty() {
            let texts = self.boxes(&pictures);
            (self.on_pictures)(Shown {
                at,
                pictures,
                texts,
            });
        }
    }

    /// Makes key pictures for one video after the other, once the first pictures are there.
    fn make_keys(&mut self) {
        if self.keys.is_some() || self.waiting.is_some() || self.take.length.is_zero() {
            return;
        }
        let missing = |screen: &&Screen| !self.has_keys.contains(&screen.tile);
        let Some(tile) = self.screens.iter().find(missing).map(|screen| screen.tile) else {
            return;
        };
        self.has_keys.push(tile);
        let (media, take, commands) =
            (self.media.clone(), self.take.clone(), self.commands.clone());
        let halt = Halt::default();
        let stop = halt.clone();
        let work = move || {
            let every = (take.length / KEYS).max(KEYS_APART);
            let is_long = take.length > every * KEYS_AT_ONCE;
            let coarse = is_long.then(|| (take.length / 10, true));
            for (every, is_first) in coarse.into_iter().chain([(every, false)]) {
                let keys = KeyPictures::read(&*media, &take.tiles[tile], every, &stop);
                let has_failed = keys.is_err();
                let is_first = is_first && !has_failed;
                if commands.send(Command::Keys(tile, keys, is_first)).is_err() || has_failed {
                    return;
                }
            }
        };
        let thread = std::thread::Builder::new().name("deck-key-pictures".into());
        match thread.spawn(work) {
            Ok(thread) => self.keys = Some(Job { halt, thread }),
            Err(error) => log::warn!("no key pictures: {error}"),
        }
    }

    fn take_keys(&mut self, tile: usize, keys: Result<KeyPictures, RecorderError>, is_first: bool) {
        if !is_first && let Some(job) = self.keys.take() {
            self.ending.push(job.thread);
        }
        match keys {
            Ok(keys) => {
                self.shared.keys.lock().insert(tile, Arc::new(keys));
                self.shared.events.publish(PlayerEvent::KeyPictures(tile));
                if self.dragging.is_some() {
                    self.show_keys();
                }
            }
            Err(error) => log::warn!("no key pictures of {}: {error}", self.id_of(tile)),
        }
    }

    // Sound

    /// Silence at once. What was not heard yet is kept for playing on.
    fn stop_sound(&mut self) {
        if self.clock.take().is_some()
            && let Some(out) = &mut self.out
        {
            out.restart();
        }
        self.is_held = false;
    }

    /// The sounds that are read.
    fn wanted_sounds(&self) -> Vec<usize> {
        let is_on = |index: &usize| {
            let sound = &self.take.sounds[*index];
            let view = self.view.tracks.get(&sound.id);
            view.and_then(|view| view.is_shown).unwrap_or(sound.is_on)
        };
        let all = 0..self.take.sounds.len();
        all.filter(is_on).take(MAX_SOUNDS).collect()
    }

    fn open_sound(&self, sounds: Vec<usize>, start: u64) -> SoundFeed {
        let media = self.media.clone();
        let run_in = self.run_in(&sounds);
        SoundFeed::open(
            media,
            &self.take.sounds,
            sounds,
            (start, run_in),
            self.wake(),
        )
    }

    /// How much the effects on these sounds have to hear before they are right.
    fn run_in(&self, sounds: &[usize]) -> u64 {
        let of = |index: &usize| {
            let id = &self.take.sounds[*index].id;
            SoundChain::run_in(self.edit.track(id).sound)
        };
        sounds.iter().map(of).max().unwrap_or(0)
    }

    /// Has the sounds that are wanted from the present time on, or soon.
    fn follow_sounds(&mut self) {
        let wanted = self.wanted_sounds();
        let is_running = self.clock.is_some();
        let start = frame_at(self.position);
        let run_in = self.run_in(&wanted);
        let ahead = self.mixer.latency(&self.take, &self.edit, &wanted);
        for feed in [&mut self.sound, &mut self.next_sound]
            .into_iter()
            .flatten()
        {
            feed.ahead = ahead;
        }
        if let Some(sound) = &mut self.sound
            && !is_running
            && (sound.sounds != wanted || !sound.go_to(start) || !sound.reaches_back(start, run_in))
        {
            self.drop_sound();
        }
        let Some(sound) = &self.sound else {
            let mut sound = self.open_sound(wanted, start);
            sound.ahead = ahead;
            self.sound = Some(sound);
            return;
        };
        let latest = self.next_sound.as_ref().unwrap_or(sound);
        if latest.sounds != wanted {
            let start = sound.cursor + frame_at(TAKE_OVER);
            let next = self.open_sound(wanted, start);
            let old = self.next_sound.replace(next);
            self.ending.extend(old.and_then(SoundFeed::close));
        }
        let mut problems = Vec::new();
        if let Some(sound) = &mut self.sound {
            sound.pull();
            problems.extend(sound.take_problems());
            if let Some(next) = &mut self.next_sound {
                next.catch_up(sound.cursor);
                problems.extend(next.take_problems());
            }
        }
        for (index, message) in problems {
            let id = self.take.sounds[index].id.clone();
            self.report(ProblemWith::Sound(id), message);
        }
        if let (Some(sound), Some(next)) = (&self.sound, &mut self.next_sound)
            && sound.cursor >= next.start
            && next.go_to(sound.cursor)
            && next.available() >= START
        {
            let old = std::mem::replace(&mut self.sound, self.next_sound.take());
            self.ending.extend(old.and_then(SoundFeed::close));
        }
        // What could not be read once may be read again after a seek.
        if let Some(sound) = &self.sound {
            let all = &self.take.sounds;
            self.problems.retain(|problem| match &problem.with {
                ProblemWith::Sound(id) => {
                    let index = all.iter().position(|sound| sound.id == *id);
                    !index.is_some_and(|index| sound.plays(index))
                }
                _ => true,
            });
        }
    }

    /// Keeps the sound output fed, and starts the clock when everything is there.
    fn play_sound(&mut self, now: Instant) {
        if self.out.is_none() {
            self.out = Some((self.maker)());
            self.looked_at_out = None;
        }
        self.follow_sounds();
        let end = frame_at(self.range().end);
        let at = self.shown_time();
        let is_ready = self.screens.iter().all(|screen| screen.is_ready(at));
        let (Some(sound), Some(out)) = (&mut self.sound, &mut self.out) else {
            return;
        };
        if self.clock.is_none() {
            let left = end.saturating_sub(sound.cursor);
            if !is_ready || sound.available() < START.min(left) {
                return;
            }
            out.restart();
            self.mixer.all = Ramp::new(0.0);
            self.clock = Some((Clock::new(now), self.position, 0));
            self.count = Count::new(now);
        }
        let Some((_, _, pushed)) = &mut self.clock else {
            return;
        };
        while !self.is_held {
            let left = end.saturating_sub(sound.cursor).min(sound.available());
            let left = usize::try_from(left).unwrap_or(usize::MAX);
            let frames = left.min(out.free()).min(MIX);
            if frames == 0 {
                break;
            }
            let view = &self.view;
            let all = if view.is_muted { 0.0 } else { view.volume };
            let what = (&*self.take, &*self.edit);
            self.mixer.mix(what, (&view.tracks, all), sound, frames);
            let taken = out.push(&self.mixer.out);
            sound.skip(taken);
            *pushed += taken as u64;
            if taken < frames {
                break;
            }
        }
    }

    /// Whether the sound output ran dry before the end.
    fn is_starved(&self) -> bool {
        let Some(((_, _, pushed), (sound, out))) =
            (self.clock.as_ref()).zip(self.sound.as_ref().zip(self.out.as_ref()))
        else {
            return false;
        };
        out.heard() >= *pushed
            && sound.available() == 0
            && sound.cursor < frame_at(self.range().end)
    }

    fn look_at_out(&mut self, now: Instant) {
        const OFTEN: Duration = Duration::from_millis(500);
        let Some(out) = &self.out else {
            return;
        };
        let last = self.looked_at_out;
        if last.is_some_and(|last| now.saturating_duration_since(last) < OFTEN) {
            return;
        }
        self.looked_at_out = Some(now);
        match out.problem() {
            Some(message) => self.report(ProblemWith::Output, message),
            None => self.forget(&ProblemWith::Output),
        }
    }

    // Telling

    fn report(&mut self, with: ProblemWith, message: String) {
        match self.problems.iter_mut().find(|known| known.with == with) {
            Some(known) => known.message = message,
            None => {
                log::warn!("{with:?} does not play: {message}");
                self.problems.push(PlayerProblem { with, message });
            }
        }
    }

    fn forget(&mut self, with: &ProblemWith) {
        self.problems.retain(|known| known.with != *with);
    }

    fn tell(&mut self, now: Instant) {
        let state = PlayerState {
            position: self.position,
            is_playing: self.is_playing,
            is_loading: self.is_loading,
            reduced_fps: (self.slowness > 1).then(|| self.rate().as_f64().round() as u32),
            problems: self.problems.clone(),
            moves: self.moves,
        };
        let mut shared = self.shared.state.lock();
        let at_old_position = PlayerState {
            position: shared.position,
            moves: shared.moves,
            ..state.clone()
        };
        let has_changed = *shared != at_old_position;
        *shared = state.clone();
        drop(shared);
        if has_changed {
            self.shared.events.publish(PlayerEvent::State(state));
        }
        let is_due = self.clock.is_none() || now.saturating_duration_since(self.told) >= TELL;
        if (self.position, self.moves) != self.told_position && is_due {
            self.told = now;
            self.told_position = (self.position, self.moves);
            let position = PlayerEvent::Position(self.position);
            self.shared.events.publish(position);
        }
    }

    // Time passes

    /// Does what is to be done now. Returns when to come again; `None` if there is nothing to do without a
    /// command.
    fn tick(&mut self) -> Option<Duration> {
        let now = Instant::now();
        if let Some(until) = self.dragging {
            if now < until {
                self.waiting = None;
                self.is_loading = false;
                self.tell(now);
                return Some(until - now);
            }
            self.dragging = None;
            self.go(self.position);
        }

        let end = self.range().end;
        if let (Some((clock, base, pushed)), Some(out)) = (&mut self.clock, &self.out) {
            let passed = clock.tick(now, out.heard(), *pushed);
            self.position = (*base + passed).min(end);
            // The last frame may lie a little before the end.
            if self.position + time_of(1) >= end {
                self.pause();
                self.position = end;
            }
        }
        if self.is_playing {
            self.play_sound(now);
        }
        self.show(now);
        self.look_at_out(now);

        let at = self.shown_time();
        let is_missing = !self.screens.iter().all(|screen| screen.is_ready(at));
        let is_stopped = self.clock.is_none() || self.is_held || self.is_starved();
        let is_waiting = match self.is_playing {
            true => is_stopped,
            false => is_missing,
        };
        let waited = self
            .waiting
            .map(|since| now.saturating_duration_since(since));
        let has_no_patience = waited.is_some_and(|waited| waited >= PATIENCE);
        if has_no_patience && !is_waiting {
            log::debug!("waited for {:?}", waited.unwrap_or_default());
        } else if has_no_patience && !self.is_loading {
            self.explain(at);
        }
        self.is_loading = is_waiting && has_no_patience;
        self.waiting = is_waiting.then(|| self.waiting.unwrap_or(now));
        self.make_keys();
        self.tell(now);
        self.wait(now)
    }

    /// Writes down what everything waits for.
    fn explain(&self, at: Duration) {
        let sound = self.sound.as_ref().map(SoundFeed::available);
        let videos = self.screens.iter().map(|screen| {
            let feed = screen.feed.as_ref();
            let now = feed.and_then(|feed| feed.now().map(VideoFrame::pts));
            (screen.tile, now, screen.next.is_some())
        });
        log::debug!(
            "waiting at {at:?}, held: {}, frames of sound: {sound:?}, videos: {:?}",
            self.is_held,
            videos.collect::<Vec<_>>()
        );
    }

    fn wait(&mut self, now: Instant) -> Option<Duration> {
        let passed = |since: Instant| now.saturating_duration_since(since);
        // The moment at which it says that it is loading.
        let patience = self
            .waiting
            .map(|since| PATIENCE.saturating_sub(passed(since)));
        let patience = patience.filter(|left| !left.is_zero());
        if self.clock.is_some() {
            if self.is_held {
                return Some(TICK * 2);
            }
            let rate = self.rate();
            let next = rate.time_of(rate.index_at(self.position) + 1);
            let next = next.saturating_sub(self.position);
            return Some(next.clamp(Duration::from_micros(300), TICK));
        }
        if self.is_playing || self.out.is_none() {
            return patience;
        }
        // A device that is not needed any more is given back.
        let idle = *self.idle.get_or_insert(now);
        let left = REST_OF_OUTPUT.saturating_sub(passed(idle));
        if left.is_zero() {
            self.out = None;
            self.forget(&ProblemWith::Output);
            self.tell(now);
            return patience;
        }
        Some(patience.map_or(left, |patience| patience.min(left)))
    }
}

/// How loud a sound is for whoever watches. What is left out will not be heard later either.
fn volume_of(sound: &Sound, edit: &Edit, tracks: &BTreeMap<String, TrackView>) -> f32 {
    let track = tracks.get(&sound.id).copied().unwrap_or_default();
    let is_on = track.is_shown.unwrap_or(sound.is_on)
        && !track.is_muted
        && edit.is_kept(&sound.id, sound.in_tile.as_deref());
    if is_on { gain(track.volume_db) } else { 0.0 }
}

impl Mixer {
    /// One whose volume begins with this.
    pub fn new(volume: f32) -> Self {
        Self {
            sounds: BTreeMap::new(),
            all: Ramp::new(volume),
            limiter: Limiter::default(),
            one: Vec::new(),
            spare: Vec::new(),
            out: Vec::new(),
        }
    }

    /// Lets these sounds have their volumes from the first frame on. Otherwise they come up from silence, so that nothing
    /// clicks when somebody begins to listen.
    pub fn begin(
        &mut self,
        take: &Take,
        edit: &Edit,
        tracks: &BTreeMap<String, TrackView>,
        sounds: &[usize],
    ) {
        for index in sounds {
            let sound = &take.sounds[*index];
            let mut voice = Voice::new(edit.track(&sound.id).sound);
            voice.volume = Ramp::new(volume_of(sound, edit, tracks));
            self.sounds.insert(*index, voice);
        }
    }

    /// What was mixed last.
    pub fn out(&self) -> &[f32] {
        &self.out
    }

    /// How much further than the others the sound is read that is ahead most. A chain that is about to change counts
    /// with what it will be.
    pub fn latency(&mut self, take: &Take, edit: &Edit, sounds: &[usize]) -> u64 {
        let of = |index: &usize| {
            let edited = edit.track(&take.sounds[*index].id).sound;
            let known = self.sounds.get(index).filter(|voice| voice.edit == edited);
            let now = known.map(|voice| voice.now.chain.latency());
            now.unwrap_or_else(|| SoundChain::latency_of(edited)) as u64
        };
        sounds.iter().map(of).max().unwrap_or(0)
    }

    /// The next frames, into [`Self::out`]. `all` is the volume of all together.
    pub fn mix(
        &mut self,
        (take, edit): (&Take, &Edit),
        (tracks, all): (&BTreeMap<String, TrackView>, f32),
        feed: &SoundFeed,
        frames: usize,
    ) {
        self.out.clear();
        self.out.resize(2 * frames, 0.0);
        self.one.resize(2 * frames, 0.0);
        for (place, index) in feed.sounds.iter().enumerate() {
            let sound = &take.sounds[*index];
            let edited = edit.track(&sound.id).sound;
            let voice = self
                .sounds
                .entry(*index)
                .or_insert_with(|| Voice::new(edited));
            voice.volume.set(volume_of(sound, edit, tracks));
            voice.read(edited, feed, place, &mut self.one, &mut self.spare);
            for (out, one) in self.out.chunks_mut(2).zip(self.one.chunks(2)) {
                let volume = voice.volume.next();
                for (out, one) in out.iter_mut().zip(one) {
                    *out += one * volume;
                }
            }
        }
        self.all.set(if all.is_finite() {
            all.clamp(0.0, 1.0)
        } else {
            0.0
        });
        fade_sound(edit.fades(take.length), feed.cursor, &mut self.out);
        for frame in self.out.chunks_mut(2) {
            let volume = self.all.next();
            for sample in frame {
                *sample *= volume;
            }
        }
        self.limiter.process(&mut self.out);
    }
}

/// How much of the width and the height is left after cropping.
fn kept(crop: Crop) -> (f64, f64) {
    let side = |a: f32, b: f32| {
        let kept = 1.0 - f64::from(a.clamp(0.0, 1.0)) - f64::from(b.clamp(0.0, 1.0));
        kept.max(0.01)
    };
    (side(crop.left, crop.right), side(crop.top, crop.bottom))
}

#[cfg(test)]
mod tests;
