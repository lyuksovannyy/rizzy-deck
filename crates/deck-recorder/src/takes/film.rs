//! Exporting a take as one single file: every video that is shown where it is on the stage, and all sounds mixed, with
//! the changes to them. As it is played, so it is saved: the pictures come from the [`VideoDrawer`] and the sound from
//! the mixer of the player.
//!
//! # A file for every program
//!
//! The files of a recording need not be even: a source that stands still may give no pictures for a long time, a file
//! may have fewer of them than it says, and two sources of one take may have different rates. Many players and editors
//! stumble over that. So nothing of it gets into the new file, whatever the old ones are like:
//!
//! - There is one picture for each step of a constant rate, from the first to the end. Which one it is follows from the
//!   times in the files, and never from the rate that they claim. One that is still on comes again, also at the end.
//! - The sound has every sample from the first picture to the end, silence included, and so the pictures and the sound
//!   both begin at zero and end together.
//! - There is a key frame at least every two seconds, colors are kept for two by two pixels (`yuv420p`), and MP4 and MOV
//!   have their index in front.
//!
//! The recording is only read.

use super::draw::{DrawAsk, VideoDrawer};
use super::edit::{Edit, picture_within};
use super::export::{SaveEnd, SaveProgress, Saved, place_file};
use super::feeds::{PictureFeed, PictureSetup, SoundFeed, Wake};
use super::media::{Halt, Media};
use super::mosaic::{Arrangement, LayoutMode, Placed, StageRect, StageSize};
use super::playing::Mixer;
use super::sound::{SoundChain, frame_at, time_of};
use super::store::TakeStore;
use super::take::Take;
use super::view::{TakeView, arrange_edited};
use super::write::{FileSettings, FileWriter, reserve, sync};
use crate::compositor::{BufferPool, Compositor, Purpose, bgra_to_nv12};
use crate::disk;
use crate::encoder::{AudioCodec, AudioFileFormat, VideoCodec};
use crate::error::RecorderError;
use crate::naming::sanitize;
use crate::pacing::FrameRate;
use crate::scene::{CanvasSize, FitMode, ItemId, Scene, SceneId, SceneItem, SourceSpec};
use bytes::Bytes;
use deck_core::color::Rgb;
use deck_core::media::{SourceId, VideoFrame};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How much of a new file may be missing at its end, or be there too much: sounds fill up their last block.
const SLACK: Duration = Duration::from_millis(150);
/// The stage on which several videos are laid out, if the user has not put them on one of another shape.
const STAGE: StageSize = StageSize::new(1280.0, 720.0);
/// How wide the picture of several videos can be.
const WIDTHS: [f32; 4] = [1280.0, 1920.0, 2560.0, 3840.0];
/// Frames of sound that are mixed at once.
const MIX: u64 = 1024;

/// The rates that every program knows, from the lowest on.
pub const USUAL_RATES: [FrameRate; 12] = [
    fraction(24_000),
    FrameRate::whole(24),
    FrameRate::whole(25),
    fraction(30_000),
    FrameRate::whole(30),
    FrameRate::whole(50),
    fraction(60_000),
    FrameRate::whole(60),
    FrameRate::whole(75),
    FrameRate::whole(120),
    FrameRate::whole(144),
    FrameRate::whole(240),
];

/// The rates of television, such as 29.97.
const fn fraction(num: u32) -> FrameRate {
    match FrameRate::new(num, 1001) {
        Some(rate) => rate,
        // Not for a number that is not zero.
        None => FrameRate::whole(30),
    }
}

/// What a take can be exported as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilmFormat {
    /// What every program can play.
    #[default]
    Mp4,
    /// The same for the programs of Apple.
    Mov,
    /// With sounds in any format.
    Mkv,
    /// Only the sound.
    #[serde(untagged)]
    Sound(AudioFileFormat),
}

impl FilmFormat {
    /// Those with pictures.
    pub const FILMS: [Self; 3] = [Self::Mp4, Self::Mov, Self::Mkv];
    /// Those for a take without any.
    pub const SOUNDS: [Self; 6] = [
        Self::Sound(AudioFileFormat::Mp3),
        Self::Sound(AudioFileFormat::M4a),
        Self::Sound(AudioFileFormat::Ogg),
        Self::Sound(AudioFileFormat::Opus),
        Self::Sound(AudioFileFormat::Flac),
        Self::Sound(AudioFileFormat::Wav),
    ];

    /// Its usual name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mov => "MOV",
            Self::Mkv => "MKV",
            Self::Sound(format) => format.name(),
        }
    }

    /// The ending of its files.
    pub const fn ending(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Mkv => "mkv",
            Self::Sound(format) => format.extension(),
        }
    }

    /// Whether it has no pictures.
    pub const fn is_sound(self) -> bool {
        matches!(self, Self::Sound(_))
    }

    /// How its pictures can be encoded.
    pub const fn codecs(self) -> &'static [VideoCodec] {
        match self {
            Self::Mp4 | Self::Mkv => &VideoCodec::ALL,
            Self::Mov => &[VideoCodec::H264, VideoCodec::Hevc],
            Self::Sound(_) => &[],
        }
    }

    /// How its sound is encoded, where another one is `wanted`. In MP4 and MOV most programs hear nothing else.
    fn sound_codec(self, wanted: AudioCodec) -> AudioCodec {
        match self {
            Self::Mp4 | Self::Mov => AudioCodec::Aac,
            Self::Mkv | Self::Sound(_) => wanted,
        }
    }
}

/// What can be encoded on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilmSupport {
    /// For pictures.
    pub codecs: Vec<VideoCodec>,
    /// Files with only sound.
    pub sounds: Vec<AudioFileFormat>,
}

impl FilmSupport {
    /// The formats that can really be written: with pictures, or for a take without any.
    pub fn formats(&self, has_pictures: bool) -> Vec<FilmFormat> {
        if has_pictures {
            let films = FilmFormat::FILMS.into_iter();
            return films.filter(|it| !self.codecs_of(*it).is_empty()).collect();
        }
        let is_known = |format: &FilmFormat| match format {
            FilmFormat::Sound(format) => self.sounds.contains(format),
            _ => false,
        };
        let sounds = FilmFormat::SOUNDS.into_iter();
        sounds.filter(is_known).collect()
    }

    /// How the pictures of this format can be encoded.
    pub fn codecs_of(&self, format: FilmFormat) -> Vec<VideoCodec> {
        let codecs = format.codecs().iter().copied();
        codecs.filter(|codec| self.codecs.contains(codec)).collect()
    }
}

/// A take to export, with what is changed about it and how it is watched.
#[derive(Debug, Clone)]
pub struct FilmSave {
    /// The files beside the recording.
    pub store: TakeStore,
    /// The recording, which `edit` counts from, or a version of it.
    pub take: Arc<Take>,
    /// The changes.
    pub edit: Arc<Edit>,
    /// What is shown and heard, how loud, and the layout.
    pub view: TakeView,
    /// The layout of the settings, for a take without its own.
    pub usual: (LayoutMode, Option<Arrangement>),
    /// What it becomes.
    pub format: FilmFormat,
    /// Pictures per second.
    pub rate: FrameRate,
    /// How it is encoded. The size and the rates in it have no effect.
    pub settings: FileSettings,
}

/// The usual rate that is not below that of any of these videos, so that no picture is lost.
///
/// A take whose files do not say theirs gets 60. A very low one is raised, as some programs refuse it: it says more
/// about how rarely something moved than about how fast it may.
pub fn film_rate(take: &Take, tiles: &[usize]) -> FrameRate {
    let tiles = tiles.iter().filter_map(|tile| take.tiles.get(*tile));
    let pictures = tiles.flat_map(|tile| &tile.parts).map(|part| part.picture);
    let rates = pictures.map(|it| it.and_then(|it| it.fps).unwrap_or(FrameRate::FPS_60));
    let highest = rates.max_by(|a, b| a.as_f64().total_cmp(&b.as_f64()));
    usual_rate(highest.unwrap_or(FrameRate::FPS_60))
}

fn usual_rate(rate: FrameRate) -> FrameRate {
    // One that is off by less than a picture in ten seconds is meant.
    let is_enough = |usual: &&FrameRate| usual.as_f64() * 1.0005 >= rate.as_f64();
    if rate.as_f64() < 23.0 {
        return FrameRate::FPS_30;
    }
    let found = USUAL_RATES.iter().find(is_enough);
    found.copied().unwrap_or(FrameRate::whole(240))
}

/// The videos that are exported, by their places in the take.
pub fn film_tiles(take: &Take, edit: &Edit, view: &TakeView) -> Vec<usize> {
    let mut tiles = take.shown_tiles(view);
    tiles.retain(|tile| edit.is_kept(&take.tiles[*tile].id, None));
    tiles
}

/// The size of the pictures of an export: that of the video if there is only one, and otherwise large enough for the
/// one that is the largest on the stage. `None` without a video.
pub fn film_size(
    take: &Take,
    edit: &Edit,
    view: &TakeView,
    usual: (LayoutMode, Option<&Arrangement>),
) -> Option<CanvasSize> {
    let tiles = film_tiles(take, edit, view);
    Some(Layout::of(take, edit, view, usual, &tiles)?.size)
}

/// Where every video goes.
struct Layout {
    size: CanvasSize,
    /// The place in the take, and the pixels: left, top and size. From the bottom to the top.
    places: Vec<(usize, i32, i32, CanvasSize)>,
}

fn even(side: f32) -> u32 {
    // What is below zero becomes zero.
    ((side / 2.0).round() as u32).max(1) * 2
}

impl Layout {
    fn of(
        take: &Take,
        edit: &Edit,
        view: &TakeView,
        (usual, custom): (LayoutMode, Option<&Arrangement>),
        tiles: &[usize],
    ) -> Option<Self> {
        let size_of = |tile: usize| take.tiles[tile].size_with(edit).unwrap_or((1280, 720));
        if let [tile] = tiles {
            let (width, height) = size_of(*tile);
            let even = |side: u32| (side / 2).max(1) * 2;
            let size = CanvasSize::new(even(width), even(height));
            return Some(Self {
                size,
                places: vec![(*tile, 0, 0, size)],
            });
        }
        if tiles.is_empty() {
            return None;
        }
        let own = view.custom.as_ref().map(|own| own.stage);
        let own = own.or_else(|| custom.map(|custom| custom.stage));
        let is_custom = view.layout.unwrap_or(usual) == LayoutMode::Custom;
        let is_usable = |stage: &StageSize| {
            let shape = stage.width / stage.height;
            stage.width > 1.0 && stage.height > 1.0 && (0.2..5.0).contains(&shape)
        };
        let stage = own.filter(|_| is_custom).filter(is_usable).unwrap_or(STAGE);
        let places = arrange_edited(take, tiles, view, (usual, custom), edit, stage);
        let shown: Vec<(usize, StageRect)> = places
            .iter()
            .map(|Placed { input, rect }| (tiles[*input], rect.fitted(size_of(tiles[*input]))))
            .collect();
        let scales = shown
            .iter()
            .map(|(tile, rect)| size_of(*tile).0 as f32 / rect.width.max(1.0));
        let scale = scales.fold(0.0, f32::max);
        // A few pixels less are no reason for the next one.
        let is_enough = |width: &f32| *width >= stage.width * scale * 0.95;
        let width = WIDTHS.into_iter().find(is_enough).unwrap_or(WIDTHS[3]);
        let scale = width / stage.width;
        let size = CanvasSize::new(even(width), even(stage.height * scale));
        let places = shown.into_iter().map(|(tile, rect)| {
            let at = |start: f32| (start * scale).round() as i32;
            let size = CanvasSize::new(even(rect.width * scale), even(rect.height * scale));
            (tile, at(rect.x), at(rect.y), size)
        });
        Some(Self {
            size,
            places: places.collect(),
        })
    }
}

/// A film as whoever encodes it has to know it.
#[derive(Debug, Clone, PartialEq)]
pub struct FilmShape {
    /// What it becomes.
    pub format: FilmFormat,
    /// The size of its pictures, and how many there are. `None` if it is only sound.
    pub pictures: Option<(CanvasSize, u64)>,
    /// Pictures per second.
    pub rate: FrameRate,
    /// Whether it has a sound: in stereo at 48 kHz.
    pub has_sound: bool,
    /// How long it is.
    pub length: Duration,
    /// How it is encoded.
    pub settings: FileSettings,
}

/// A piece of a film, in the order of its time. Everything is there: nothing has to be filled in.
#[derive(Debug, Clone)]
pub enum FilmPiece<'a> {
    /// The next picture, in NV12. One like the one before shares its memory.
    Picture(&'a Bytes),
    /// The sound that follows, left and right in turn.
    Sound(&'a [f32]),
}

/// Takes the pieces of a film, each with its time in it.
pub type FilmSink<'a> = dyn FnMut(Duration, FilmPiece<'_>) -> io::Result<()> + 'a;

/// A film that can be made, more than once if an encoder fails.
pub struct Film<'a> {
    media: &'a Arc<dyn Media>,
    job: &'a FilmSave,
    layout: Option<Layout>,
    sounds: Vec<usize>,
    /// When its first picture begins in the take, and when it ends.
    range: Range<Duration>,
    /// The number of its first picture, counted from the start of the take.
    first: u64,
    shape: FilmShape,
}

/// One video while it is exported.
struct Reel {
    tile: usize,
    feed: PictureFeed,
    drawer: VideoDrawer,
    now: Option<VideoFrame>,
    next: Option<VideoFrame>,
    /// What was drawn last.
    drawn: Option<VideoFrame>,
}

impl Reel {
    /// Moves on to the picture that is on at this time.
    fn go_to(&mut self, at: Duration, is_over: &dyn Fn() -> bool) -> Result<(), RecorderError> {
        while self.now.as_ref().is_none_or(|now| now.pts() < at) {
            if self.next.is_none() {
                self.next = self.feed.wait_for_next(is_over)?;
            }
            let Some(next) = self.next.take_if(|next| next.pts() <= at) else {
                // It has ended, or stands still until later.
                break;
            };
            self.now = Some(next);
        }
        Ok(())
    }
}

impl<'a> Film<'a> {
    /// Its shape. The recording has to be [measured](Take::measure).
    fn new(media: &'a Arc<dyn Media>, job: &'a FilmSave) -> Result<Self, RecorderError> {
        let FilmSave {
            take, edit, view, ..
        } = job;
        let Range { start, end } = edit.range(take.length);
        let layout = match job.format.is_sound() {
            true => None,
            false => {
                let tiles = film_tiles(take, edit, view);
                let usual = (job.usual.0, job.usual.1.as_ref());
                let layout = Layout::of(take, edit, view, usual, &tiles);
                Some(layout.ok_or(RecorderError::NothingToSave)?)
            }
        };
        let sounds: Vec<usize> = take
            .sounds_on(view)
            .into_iter()
            .filter(|sound| {
                let sound = &take.sounds[*sound];
                !view.track(&sound.id).is_muted && edit.is_kept(&sound.id, sound.in_tile.as_deref())
            })
            .collect();
        if start >= end || (layout.is_none() && sounds.is_empty()) {
            return Err(RecorderError::NothingToSave);
        }
        let rate = job.rate;
        // As the player has it: the first picture is the one that begins within the millisecond of the start.
        let first = match layout {
            Some(_) => rate.index_at(picture_within(start, rate).min(end)),
            None => 0,
        };
        let start = match layout {
            Some(_) => rate.time_of(first),
            None => start,
        };
        let count = {
            let last = rate.index_at(end);
            let is_cut = rate.time_of(last) < end;
            (last + u64::from(is_cut)).saturating_sub(first).max(1)
        };
        let mut settings = job.settings.clone();
        settings.sound.codec = job.format.sound_codec(settings.sound.codec);
        let shape = FilmShape {
            format: job.format,
            pictures: layout.as_ref().map(|layout| (layout.size, count)),
            rate,
            has_sound: !sounds.is_empty(),
            length: end - start,
            settings,
        };
        Ok(Self {
            media,
            job,
            layout,
            sounds,
            range: start..end,
            first,
            shape,
        })
    }

    /// What it is.
    pub fn shape(&self) -> &FilmShape {
        &self.shape
    }

    fn reels(&self) -> Vec<Reel> {
        let FilmSave { take, edit, .. } = self.job;
        let wake: Wake = Arc::new(|| {});
        let places = self.layout.iter().flat_map(|layout| &layout.places);
        let reels = places.map(|(tile, _, _, size)| {
            let video = &take.tiles[*tile];
            let whole = video.size().unwrap_or((1280, 720));
            let even = |side: u32| (side / 2).max(1) * 2;
            let track = edit.track(&video.id);
            // What is cut off depends on every pixel. Everything else can be read in the size that it gets.
            let size = match (track.crop.is_none(), track.is_on_its_side()) {
                (true, false) => (size.width, size.height),
                (true, true) => (size.height, size.width),
                (false, _) => (even(whole.0), even(whole.1)),
            };
            let setup = PictureSetup {
                rate: self.shape.rate,
                size,
                use_hardware: false,
            };
            Reel {
                tile: *tile,
                feed: PictureFeed::open(
                    self.media.clone(),
                    video,
                    self.range.start,
                    setup,
                    wake.clone(),
                ),
                drawer: VideoDrawer::new(),
                now: None,
                next: None,
                drawn: None,
            }
        });
        reels.collect()
    }

    /// Makes all of it and hands it on, until there is no more, or `is_over`. Returns what could not be read: that is
    /// missing in the film. An error of the sink ends it without one of its own, as whoever has it knows why.
    pub fn run(
        &self,
        sink: &mut FilmSink<'_>,
        is_over: &dyn Fn() -> bool,
    ) -> Result<Option<String>, RecorderError> {
        let mut reels = self.reels();
        let mut mix = (!self.sounds.is_empty()).then(|| Mix::new(self));
        let result = self.make(&mut reels, mix.as_mut(), sink, is_over);
        let mut problems = reels.iter().filter_map(|reel| reel.feed.problem());
        let problem = problems.next().map(ToOwned::to_owned);
        let problem = problem.or_else(|| mix.as_ref().and_then(|mix| mix.problem.clone()));
        let mut threads: Vec<_> = (reels.into_iter())
            .filter_map(|reel| reel.feed.close())
            .collect();
        threads.extend(mix.and_then(|mix| mix.feed.close()));
        for thread in threads {
            if thread.join().is_err() {
                log::error!("a reader of an export panicked");
            }
        }
        result.map(|()| problem)
    }

    fn make(
        &self,
        reels: &mut [Reel],
        mut mix: Option<&mut Mix<'_>>,
        sink: &mut FilmSink<'_>,
        is_over: &dyn Fn() -> bool,
    ) -> Result<(), RecorderError> {
        let mut canvas = Canvas::default();
        let count = self.shape.pictures.map_or(0, |(_, count)| count);
        let start = self.range.start;
        for number in 0..count {
            if is_over() {
                return Err(RecorderError::Closed);
            }
            let at = self.shape.rate.time_of(self.first + number);
            for reel in reels.iter_mut() {
                reel.go_to(at, is_over)?;
            }
            let picture = self.draw(reels, &mut canvas, at);
            let own = self.shape.rate.time_of(number);
            if sink(own, FilmPiece::Picture(&picture)).is_err() {
                return Ok(());
            }
            if let Some(mix) = &mut mix {
                // A little ahead, as whoever writes the file wants both.
                let until = self
                    .shape
                    .rate
                    .time_of(self.first + number + 1)
                    .min(self.range.end);
                if !mix.go_to(frame_at(until), start, sink, is_over)? {
                    return Ok(());
                }
            }
        }
        if let Some(mix) = &mut mix {
            mix.go_to(frame_at(self.range.end), start, sink, is_over)?;
        }
        Ok(())
    }

    /// All videos at this time of the take.
    fn draw(&self, reels: &mut [Reel], canvas: &mut Canvas, at: Duration) -> Bytes {
        let FilmSave { take, edit, .. } = self.job;
        let Some(layout) = &self.layout else {
            return Bytes::new();
        };
        let ask = |tile: usize, size: CanvasSize| {
            let video = take.tiles[tile].video_at(at)?;
            Some(DrawAsk {
                edit,
                video,
                size,
                length: take.length,
                at,
            })
        };
        if let [reel] = reels {
            // Without the way through the colors of the screen every pixel stays as it was.
            let drawn = reel.now.as_ref().zip(ask(reel.tile, layout.size));
            return match drawn {
                Some((picture, ask)) => reel.drawer.draw_nv12(&ask, picture),
                None => canvas.black(layout.size),
            };
        }
        let mut is_new = canvas.last.is_none();
        for (reel, (tile, _, _, size)) in reels.iter_mut().zip(&layout.places) {
            let drawn = reel.now.as_ref().zip(ask(*tile, *size));
            if let Some(new) = drawn.and_then(|(picture, ask)| reel.drawer.draw(&ask, picture)) {
                reel.drawn = Some(new);
                is_new = true;
            }
        }
        match &canvas.last {
            Some(last) if !is_new => last.clone(),
            _ => canvas.compose(layout, reels),
        }
    }
}

/// Puts several videos together.
struct Canvas {
    compositor: Compositor,
    pool: BufferPool,
    last: Option<Bytes>,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            compositor: Compositor::for_watching(),
            pool: BufferPool::default(),
            last: None,
        }
    }
}

impl Canvas {
    fn compose(&mut self, layout: &Layout, reels: &[Reel]) -> Bytes {
        let source = |place: usize| SourceSpec::Window {
            id: SourceId::new("video of a take"),
            title: place.to_string(),
        };
        let items = layout.places.iter().enumerate();
        let items = items.map(|(place, (_, x, y, size))| {
            let (width, height) = (size.width as f32, size.height as f32);
            SceneItem {
                id: ItemId::new(place.to_string()),
                fit: FitMode::Stretch,
                ..SceneItem::new(source(place), *x as f32, *y as f32, width, height)
            }
        });
        let scene = Scene {
            id: SceneId::new("film"),
            name: String::new(),
            canvas: layout.size,
            fps: FrameRate::FPS_60,
            background: Rgb::new(0, 0, 0),
            items: items.collect(),
        };
        let frame_of = |asked: &SourceSpec| {
            let place = (0..reels.len()).find(|place| source(*place) == *asked)?;
            reels[place].drawn.clone()
        };
        let picture = self
            .compositor
            .render(&scene, layout.size, Duration::ZERO, frame_of);
        let mut out = self.pool.take();
        bgra_to_nv12(Purpose::Watching, &picture, &mut out);
        let made = self.pool.share(out);
        self.last = Some(made.clone());
        made
    }

    fn black(&mut self, size: CanvasSize) -> Bytes {
        let made = self.last.get_or_insert_with(|| {
            let pixels = size.width as usize * size.height as usize;
            let mut all = vec![16; pixels];
            all.resize(pixels * 3 / 2, 128);
            all.into()
        });
        made.clone()
    }
}

/// All sounds of a film as one.
struct Mix<'a> {
    film: &'a Film<'a>,
    mixer: Mixer,
    feed: SoundFeed,
    problem: Option<String>,
}

impl<'a> Mix<'a> {
    fn new(film: &'a Film<'a>) -> Self {
        let FilmSave {
            take, edit, view, ..
        } = film.job;
        let edits = film.sounds.iter();
        let edits = edits.map(|sound| edit.track(&take.sounds[*sound].id).sound);
        let run_in = edits.map(SoundChain::run_in).max().unwrap_or(0);
        let mut mixer = Mixer::new(1.0);
        mixer.begin(take, edit, &view.tracks, &film.sounds);
        let start = frame_at(film.range.start);
        let mut feed = SoundFeed::open(
            film.media.clone(),
            &take.sounds,
            film.sounds.clone(),
            (start, run_in),
            Arc::new(|| {}),
        );
        feed.ahead = mixer.latency(take, edit, &film.sounds);
        Self {
            film,
            mixer,
            feed,
            problem: None,
        }
    }

    /// Hands on everything before this frame. False if nobody wants it any more.
    fn go_to(
        &mut self,
        end: u64,
        start: Duration,
        sink: &mut FilmSink<'_>,
        is_over: &dyn Fn() -> bool,
    ) -> Result<bool, RecorderError> {
        let FilmSave {
            take, edit, view, ..
        } = self.film.job;
        while self.feed.cursor < end {
            let frames = (end - self.feed.cursor).min(MIX);
            self.feed.wait_for(frames, is_over)?;
            for (_, problem) in self.feed.take_problems() {
                self.problem.get_or_insert(problem);
            }
            let at = time_of(self.feed.cursor - frame_at(start));
            // It is not more than `MIX`.
            let frames = frames as usize;
            self.mixer
                .mix((take, edit), (&view.tracks, 1.0), &self.feed, frames);
            self.feed.skip(frames);
            if sink(at, FilmPiece::Sound(self.mixer.out())).is_err() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Exports a take into this folder, with this name and the ending of the format. " (2)" is added if there is such a file
/// already. The new one appears when it is complete and was looked into; until then, and after an error or if `halt`
/// ended it, nothing is there. Blocks.
///
/// It is refused within the folder of the recording, of which nothing is ever changed.
pub fn save_film(
    media: &Arc<dyn Media>,
    writer: &dyn FileWriter,
    job: &FilmSave,
    (folder, name): (&Path, &str),
    halt: &Halt,
    progress: &mut dyn FnMut(SaveProgress),
) -> Result<SaveEnd, RecorderError> {
    match export(media, writer, job, (folder, name), halt, progress) {
        // Whatever failed because it was ended.
        Err(_) if halt.is_set() => Ok(SaveEnd::Cancelled),
        result => result.map(SaveEnd::Saved),
    }
}

fn export(
    media: &Arc<dyn Media>,
    writer: &dyn FileWriter,
    job: &FilmSave,
    (folder, name): (&Path, &str),
    halt: &Halt,
    progress: &mut dyn FnMut(SaveProgress),
) -> Result<Saved, RecorderError> {
    let failed = RecorderError::io(format!("cannot save in {}", folder.display()));
    let real = folder.canonicalize().map_err(failed)?;
    let own = [job.store.folder(), &job.take.folder].map(Path::canonicalize);
    if (own.iter().flatten()).any(|own| real.starts_with(own)) {
        return Err(RecorderError::InsideRecording);
    }
    if job.store.keeps_edits() && !job.store.is_current()? {
        return Err(RecorderError::Replaced);
    }
    // Nobody replaces the files while they are read.
    let _saving = job.store.begin_saving();
    let mut job = job.clone();
    let mut take = Take::clone(&job.take);
    let unreadable = take.measure(&**media, halt);
    if halt.is_set() {
        return Err(RecorderError::Closed);
    }
    let tiles = film_tiles(&take, &job.edit, &job.view);
    let is_shown = |id: &str| tiles.iter().any(|tile| take.tiles[*tile].id == id);
    let is_heard = |id: &str| {
        let sound = take.sound(id);
        sound.is_some_and(|sound| {
            job.view.is_shown(id, sound.is_on) && job.edit.is_kept(id, sound.in_tile.as_deref())
        })
    };
    let mut wanted = unreadable
        .into_iter()
        .filter(|(id, _)| is_shown(id) && !job.format.is_sound() || is_heard(id));
    if let Some((_, error)) = wanted.next() {
        return Err(error);
    }
    drop(wanted);
    // About as much as is read of it.
    let bytes = tiles.iter().map(|tile| take.tiles[*tile].bytes).sum();
    disk::require(folder, bytes)?;
    job.take = Arc::new(take);
    let film = Film::new(media, &job)?;
    let (name, ending) = (sanitize(name), job.format.ending());
    let part = reserve(&folder.join(format!("{name}.{ending}")), ending)?;
    let begun = Instant::now();
    progress(SaveProgress::default());
    let mut progress = |done: f32| progress(SaveProgress::since(begun, done.into()));
    let result = (|| {
        let written = writer.write_film(&film, &part, halt, &mut progress)?;
        check(&**media, &film, &part, halt)?;
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        sync(&part)?;
        let file = place_file(&part, folder, &name, &format!(".{ending}"))?;
        progress(1.0);
        // Where the damage is nobody says here, as there may be several files in it.
        let damage = written.damage.map(|what| (job.take.folder.clone(), what));
        Ok(Saved {
            version: None,
            files: vec![file],
            damage,
        })
    })();
    if result.is_err() {
        // Not there if it could not even be made.
        let _ = fs::remove_file(&part);
    }
    result
}

/// Whether what was written is what it should be. An encoder may end well with a file that nobody can use.
fn check(
    media: &dyn Media,
    film: &Film<'_>,
    file: &Path,
    halt: &Halt,
) -> Result<(), RecorderError> {
    let found = media.probe(file, halt)?;
    let shape = film.shape();
    let bad = |problem: String| RecorderError::BadFile {
        file: file.to_owned(),
        problem,
    };
    let size = found.picture.map(|it| CanvasSize::new(it.width, it.height));
    if size != shape.pictures.map(|(size, _)| size) {
        return Err(bad("the pictures are not there as they should be".into()));
    }
    if found.sounds != usize::from(shape.has_sound) {
        return Err(bad(format!("it has {} sounds", found.sounds)));
    }
    let slack = SLACK.max(shape.rate.interval() * 2);
    if let Some(end) = found.end
        && end.abs_diff(shape.length) > slack
    {
        return Err(bad(format!(
            "it ends after {:.2} s, not {:.2} s",
            end.as_secs_f64(),
            shape.length.as_secs_f64()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
