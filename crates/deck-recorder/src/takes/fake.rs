//! Files and a sound output for tests, which need neither ffmpeg nor a device.
//!
//! ```
//! use deck_recorder::takes::fake::{FakeMedia, FakeSound, picture_number, take};
//! use deck_recorder::takes::{Media, PictureAsk};
//! use deck_recorder::{CanvasSize, FrameRate};
//! use std::time::Duration;
//!
//! # fn main() -> Result<(), deck_recorder::RecorderError> {
//! // Two videos and a sound, each with ten seconds.
//! let take = take(&[(1920, 1080), (1280, 720)], 1);
//! let media = FakeMedia::of(&take);
//! let mut pictures = media.pictures(&PictureAsk {
//!     file: take.tiles[0].parts[0].file.clone(),
//!     file_start: Duration::ZERO,
//!     origin: Duration::ZERO,
//!     at: Duration::from_secs(2),
//!     rate: FrameRate::FPS_30,
//!     size: CanvasSize::new(320, 180),
//!     use_hardware: false,
//! })?;
//! // The file has 60 pictures a second, and each says which one it is.
//! assert_eq!(pictures.next()?.as_ref().and_then(picture_number), Some(120));
//! assert_eq!(pictures.next()?.as_ref().and_then(picture_number), Some(122));
//!
//! // Nothing moves on until the test says so.
//! let sound = FakeSound::default();
//! let mut out = sound.maker()();
//! out.push(&[0.0; 960]);
//! sound.advance(Duration::from_millis(5));
//! assert_eq!(out.heard(), 240);
//! # Ok(())
//! # }
//! ```

use super::decode::READING;
use super::film::{Film, FilmPiece, FilmShape, FilmSupport};
use super::media::{
    About, Halt, KeyAsk, Media, PictureAsk, PictureInfo, PictureStream, Probe, SoundAsk,
    SoundInput, SoundStream, Stopper,
};
use super::sound::{SOUND_RATE, SoundMaker, SoundOut, frame_at};
use super::take::{Part, Sound, Take, TakeKind, Tile};
use super::write::{FileWriter, WriteAsk, Written};
use crate::encoder::{AudioFileFormat, VideoCodec};
use crate::error::RecorderError;
use crate::manifest::TrackKind;
use crate::pacing::FrameRate;
use crate::scene::CanvasSize;
use deck_core::media::{PixelFormat, VideoFrame};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The length of a [`FakeFile`] and of [`take`].
pub const LENGTH: Duration = Duration::from_secs(10);
/// The loudest sample of a sound; see [`sample_at`].
pub const LOUDEST: f32 = 0.25;

/// A file that is not there. It begins at zero and is ten seconds long unless it is told otherwise.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeFile {
    /// Its pictures.
    pub picture: Option<PictureInfo>,
    /// How many sounds it has.
    pub sounds: usize,
    /// The time of the take when it begins.
    pub start: Duration,
    /// The time of the take when it ends.
    pub end: Duration,
    /// How long every picture, and every read of sound, takes.
    pub delay: Duration,
    /// How long looking into it takes, and opening its sounds.
    pub look: Duration,
    /// Why it cannot be read, if so.
    pub broken: Option<String>,
    /// What [`Probe::damage`] says.
    pub damage: Option<String>,
    /// What it says about itself.
    pub about: About,
}

impl FakeFile {
    /// A video with 60 pictures per second and without sound.
    pub fn video(width: u32, height: u32) -> Self {
        Self {
            picture: Some(PictureInfo {
                width,
                height,
                fps: Some(FrameRate::FPS_60),
            }),
            sounds: 0,
            ..Self::sound()
        }
    }

    /// A file with one sound.
    pub fn sound() -> Self {
        Self {
            picture: None,
            sounds: 1,
            start: Duration::ZERO,
            end: LENGTH,
            delay: Duration::ZERO,
            look: Duration::ZERO,
            broken: None,
            damage: None,
            about: About::default(),
        }
    }
}

/// What a [`FakeMedia`] was asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Asked {
    /// [`Media::probe`].
    Probe(PathBuf),
    /// [`Media::pictures`].
    Pictures(PictureAsk),
    /// [`Media::key_pictures`].
    KeyPictures(KeyAsk),
    /// [`Media::sounds`].
    Sounds(SoundAsk),
}

#[derive(Default)]
struct Files {
    known: HashMap<PathBuf, FakeFile>,
    others: Option<FakeFile>,
    asked: Vec<Asked>,
}

/// Files that a test makes up. Clones share them. A file changed with [`Self::add`] is another one for
/// streams that are opened afterwards.
#[derive(Clone, Default)]
pub struct FakeMedia {
    files: Arc<Mutex<Files>>,
    open: Arc<AtomicUsize>,
}

impl FakeMedia {
    /// The files of a take, as it describes them.
    pub fn of(take: &Take) -> Self {
        let media = Self::default();
        let sounds = take.sounds.iter().flat_map(|sound| &sound.parts);
        for part in sounds {
            let mut files = media.files.lock();
            let file = files.known.entry(part.file.clone()).or_insert(FakeFile {
                start: part.file_start,
                end: take.length,
                ..FakeFile::sound()
            });
            file.sounds = file.sounds.max(part.stream + 1);
        }
        for part in take.tiles.iter().flat_map(|tile| &tile.parts) {
            let mut files = media.files.lock();
            let sounds = files.known.get(&part.file).map_or(0, |file| file.sounds);
            let file = FakeFile {
                picture: part.picture.or(FakeFile::video(1280, 720).picture),
                sounds,
                start: part.file_start,
                end: take.length,
                ..FakeFile::sound()
            };
            files.known.insert(part.file.clone(), file);
        }
        media
    }

    /// Adds a file, or changes it.
    pub fn add(&self, path: impl Into<PathBuf>, file: FakeFile) {
        self.files.lock().known.insert(path.into(), file);
    }

    /// Changes a file that is there.
    pub fn change(&self, path: &Path, change: impl FnOnce(&mut FakeFile)) {
        if let Some(file) = self.files.lock().known.get_mut(path) {
            change(file);
        }
    }

    /// What every other file is. Without this, it is not there.
    pub fn set_others(&self, file: FakeFile) {
        self.files.lock().others = Some(file);
    }

    /// Everything it was asked so far.
    pub fn asked(&self) -> Vec<Asked> {
        self.files.lock().asked.clone()
    }

    /// How many streams are open now.
    pub fn open_streams(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    fn file(&self, path: &Path) -> Result<FakeFile, RecorderError> {
        let files = self.files.lock();
        let file = files.known.get(path).or(files.others.as_ref());
        let Some(file) = file.cloned() else {
            let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
            return Err(RecorderError::io(path.display().to_string())(missing));
        };
        match file.broken {
            Some(message) => Err(RecorderError::Ffmpeg {
                what: READING.to_owned(),
                message,
            }),
            None => Ok(file),
        }
    }

    fn note(&self, asked: Asked) {
        self.files.lock().asked.push(asked);
    }

    fn stream(&self, path: &Path, times: Times, size: CanvasSize) -> Opened {
        let file = self.file(path)?;
        let Some(PictureInfo { fps, .. }) = file.picture else {
            return Err(RecorderError::Ffmpeg {
                what: READING.to_owned(),
                message: "there is no video in it".to_owned(),
            });
        };
        Ok(Box::new(FakePictures {
            session: Session::new(self, file.delay),
            fps: fps.unwrap_or(FrameRate::FPS_60),
            file,
            times,
            size,
            next: 0,
        }))
    }
}

type Opened = Result<Box<dyn PictureStream>, RecorderError>;

impl Media for FakeMedia {
    fn probe(&self, file: &Path, halt: &Halt) -> Result<Probe, RecorderError> {
        self.note(Asked::Probe(file.to_owned()));
        let look = self.file(file).map_or(Duration::ZERO, |file| file.look);
        let session = Session::new(self, look);
        halt.watch(session.stopper());
        if !session.wait() {
            return Err(RecorderError::Closed);
        }
        self.file(file).map(|file| Probe {
            picture: file.picture,
            sounds: file.sounds,
            start: Duration::ZERO,
            end: Some(file.end),
            damage: file.damage,
            about: file.about,
        })
    }

    fn pictures(&self, ask: &PictureAsk) -> Opened {
        self.note(Asked::Pictures(ask.clone()));
        self.stream(&ask.file, Times::From(ask.at, ask.rate), ask.size)
    }

    fn key_pictures(&self, ask: &KeyAsk) -> Opened {
        self.note(Asked::KeyPictures(ask.clone()));
        self.stream(&ask.file, Times::Every(ask.every), ask.size)
    }

    fn sounds(&self, ask: &SoundAsk) -> Result<Box<dyn SoundStream>, RecorderError> {
        self.note(Asked::Sounds(ask.clone()));
        let files = ask.sounds.iter().map(|SoundInput { file, stream, .. }| {
            let found = self.file(file)?;
            if *stream < found.sounds {
                return Ok(found);
            }
            Err(RecorderError::Ffmpeg {
                what: READING.to_owned(),
                message: format!("it has no sound {stream}"),
            })
        });
        let files: Vec<FakeFile> = files.collect::<Result<_, _>>()?;
        let delay = files.iter().map(|file| file.delay).max();
        let look = files.iter().map(|file| file.look).max();
        Ok(Box::new(FakeSounds {
            session: Session::new(self, delay.unwrap_or_default()),
            opening: look.unwrap_or_default(),
            next: frame_at(ask.at),
            files,
        }))
    }
}

/// One open stream.
struct Session {
    open: Arc<AtomicUsize>,
    is_stopped: Arc<AtomicBool>,
    delay: Duration,
}

impl Session {
    fn new(media: &FakeMedia, delay: Duration) -> Self {
        media.open.fetch_add(1, Ordering::SeqCst);
        Self {
            open: media.open.clone(),
            is_stopped: Arc::default(),
            delay,
        }
    }

    fn stopper(&self) -> Stopper {
        let is_stopped = self.is_stopped.clone();
        Stopper::new(move || is_stopped.store(true, Ordering::SeqCst))
    }

    /// Takes as long as the file does. False if it was stopped.
    fn wait(&self) -> bool {
        self.wait_for(self.delay)
    }

    fn wait_for(&self, time: Duration) -> bool {
        let until = Instant::now() + time;
        loop {
            if self.is_stopped.load(Ordering::SeqCst) {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(2)));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::SeqCst);
    }
}

enum Times {
    From(Duration, FrameRate),
    Every(Duration),
}

struct FakePictures {
    session: Session,
    file: FakeFile,
    fps: FrameRate,
    times: Times,
    size: CanvasSize,
    next: u64,
}

impl PictureStream for FakePictures {
    fn next(&mut self) -> Result<Option<VideoFrame>, RecorderError> {
        let at = match self.times {
            Times::From(at, rate) => rate.time_of(rate.nearest(at) + self.next),
            Times::Every(every) => {
                every.saturating_mul(u32::try_from(self.next).unwrap_or(u32::MAX))
            }
        };
        // Behind the end there is still the last one.
        let is_last = self.next == 0 && matches!(self.times, Times::From(..));
        if !self.session.wait() || (at >= self.file.end && !is_last) {
            return Ok(None);
        }
        self.next += 1;
        let last = self.file.end.saturating_sub(self.fps.interval());
        let number = at.min(last).checked_sub(self.file.start);
        let number = number.map(|time| self.fps.index_at(time) as u16);
        Ok(Some(numbered(number, self.size, at)?))
    }

    fn stopper(&self) -> Stopper {
        self.session.stopper()
    }
}

struct FakeSounds {
    session: Session,
    /// How much longer the first block takes.
    opening: Duration,
    files: Vec<FakeFile>,
    /// The next frame, counted from the start of the take.
    next: u64,
}

impl SoundStream for FakeSounds {
    fn read(&mut self, out: &mut [f32]) -> Result<(), RecorderError> {
        let opening = std::mem::take(&mut self.opening);
        if !self.session.wait_for(opening + self.session.delay) {
            return Err(RecorderError::Closed);
        }
        for moment in out.chunks_mut((2 * self.files.len()).max(1)) {
            for (file, stereo) in self.files.iter().zip(moment.chunks_mut(2)) {
                let is_on = (frame_at(file.start)..frame_at(file.end)).contains(&self.next);
                let sample = if is_on { sample_at(self.next) } else { 0.0 };
                for (side, value) in stereo.iter_mut().zip([sample, -sample]) {
                    *side = value;
                }
            }
            self.next += 1;
        }
        Ok(())
    }

    fn stopper(&self) -> Stopper {
        self.session.stopper()
    }
}

/// The left sample of every [`FakeFile`] with sound at this frame, counted from the start of the take at
/// [`SOUND_RATE`]; the right one is the negative of it. It rises from 0 to [`LOUDEST`] every second, so that a
/// sample says when it is from.
pub fn sample_at(frame: u64) -> f32 {
    let rate = u64::from(SOUND_RATE);
    (frame % rate) as f32 / rate as f32 * LOUDEST
}

/// The number is written in 4 by 4 fields, white for a one, so that it survives scaling and conversion.
const FIELDS: usize = 4;

/// A picture that says its number, or a black one.
fn numbered(
    number: Option<u16>,
    size: CanvasSize,
    pts: Duration,
) -> Result<VideoFrame, RecorderError> {
    let bits = number.map_or(0, |number| number.wrapping_add(1));
    let (width, height) = (size.width as usize, size.height as usize);
    let mut data = Vec::with_capacity(width * height * 3 / 2 + width + height);
    for y in 0..height {
        for x in 0..width {
            let field = y * FIELDS / height * FIELDS + x * FIELDS / width;
            data.push(if bits >> field & 1 == 1 { 235 } else { 16 });
        }
    }
    let gray = 2 * width.div_ceil(2) * height.div_ceil(2);
    data.resize(data.len() + gray, 128);
    Ok(VideoFrame::packed(
        size.width,
        size.height,
        PixelFormat::Nv12,
        data,
        pts,
    )?)
}

/// The picture with this number, as a [`FakeFile`] has them at this size.
#[cfg(test)]
pub(crate) fn picture_of(number: u16, width: u32, height: u32) -> VideoFrame {
    let size = CanvasSize::new(width, height);
    // The size of the memory follows from that of the picture.
    numbered(Some(number), size, Duration::ZERO).unwrap()
}

/// Which picture of its file this is, counted from zero, also after it was scaled or made BGRA. `None` for a
/// black one. Pictures should be 16 pixels wide and high at least.
pub fn picture_number(picture: &VideoFrame) -> Option<u16> {
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let bytes = match picture.format() {
        PixelFormat::Bgra8 | PixelFormat::Rgba8 => 4,
        PixelFormat::Nv12 | PixelFormat::I420 => 1,
    };
    let rows: Vec<&[u8]> = picture.rows(0).collect();
    let mut bits = 0_u16;
    for field in 0..FIELDS * FIELDS {
        let middle = |n: usize, size: usize| (2 * n + 1) * size / (2 * FIELDS);
        let row = rows.get(middle(field / FIELDS, height))?;
        // Green is the second of both orders of colors.
        let at = middle(field % FIELDS, width) * bytes + bytes / 4;
        if *row.get(at)? > 127 {
            bits |= 1 << field;
        }
    }
    bits.checked_sub(1)
}

/// A film that a [`FakeWriter`] was given.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeFilm {
    /// What it should be.
    pub shape: FilmShape,
    /// Its pictures by their times: as [`picture_number`] reads all of each.
    pub pictures: Vec<(Duration, Option<u16>)>,
    /// The last of its pictures.
    pub last: Option<VideoFrame>,
    /// All of its sound, left and right in turn.
    pub sound: Vec<f32>,
}

#[derive(Default)]
struct Orders {
    asked: Vec<(WriteAsk, PathBuf)>,
    films: Vec<(FakeFilm, PathBuf)>,
    support: FilmSupport,
    fails_at: Option<usize>,
    stops_at: Option<(usize, Halt)>,
    is_wrong: bool,
    has_gap_at: Option<usize>,
    takes: Duration,
    /// [`FakeWriter::keep_start`].
    keeps_start: bool,
}

/// Writes small files that are there, with a text in them, and tells a [`FakeMedia`] what they would hold.
/// Clones share it.
#[derive(Clone)]
pub struct FakeWriter {
    media: FakeMedia,
    written: Arc<Mutex<Orders>>,
}

impl FakeWriter {
    /// One whose files this can read.
    pub fn new(media: &FakeMedia) -> Self {
        Self {
            media: media.clone(),
            written: Arc::new(Mutex::new(Orders {
                // Not everything, as on most computers.
                support: FilmSupport {
                    codecs: vec![VideoCodec::H264, VideoCodec::Av1],
                    sounds: vec![AudioFileFormat::Mp3, AudioFileFormat::Flac],
                },
                ..Orders::default()
            })),
        }
    }

    /// Lets the `n`th file fail, counted from 1, halfway.
    pub fn fail_at(&self, n: usize) {
        self.written.lock().fails_at = Some(n);
    }

    /// Lets every file succeed again.
    pub fn repair(&self) {
        let mut written = self.written.lock();
        (written.fails_at, written.stops_at, written.is_wrong) = (None, None, false);
        written.has_gap_at = None;
    }

    /// Lets it find the `n`th file, counted from 1, damaged, which it writes nevertheless.
    pub fn find_damage_at(&self, n: usize) {
        self.written.lock().has_gap_at = Some(n);
    }

    /// Sets this when the `n`th file, counted from 1, is halfway, as if the user gave up then.
    pub fn stop_at(&self, n: usize, halt: &Halt) {
        self.written.lock().stops_at = Some((n, halt.clone()));
    }

    /// Lets it write files that are much too short, without an error.
    pub fn write_wrong(&self) {
        self.written.lock().is_wrong = true;
    }

    /// Lets every file begin like the one it was made of, for whoever looks what it is.
    pub fn keep_start(&self) {
        self.written.lock().keeps_start = true;
    }

    /// How long a file takes from now on.
    pub fn take_time(&self, time: Duration) {
        self.written.lock().takes = time;
    }

    /// Everything it was asked, with where the file went. Those that are copied as they are do not come here.
    pub fn asked(&self) -> Vec<(WriteAsk, PathBuf)> {
        self.written.lock().asked.clone()
    }

    /// Every film it was given, with where the file went.
    pub fn films(&self) -> Vec<(FakeFilm, PathBuf)> {
        self.written.lock().films.clone()
    }

    /// Does with the `n`th file what the test wants.
    fn go_through(
        &self,
        n: usize,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(), RecorderError> {
        let (is_failing, stops, takes) = {
            let written = self.written.lock();
            let stops = written.stops_at.clone().filter(|(at, _)| *at == n);
            (written.fails_at == Some(n), stops, written.takes)
        };
        progress(0.5);
        if let Some((_, halt)) = stops {
            halt.set();
        }
        let end = Instant::now() + takes;
        while Instant::now() < end && !halt.is_set() {
            std::thread::sleep(Duration::from_millis(1));
        }
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        match is_failing {
            true => Err(RecorderError::Ffmpeg {
                what: "saving".to_owned(),
                message: "no space left".to_owned(),
            }),
            false => Ok(()),
        }
    }
}

impl FileWriter for FakeWriter {
    fn write(
        &self,
        ask: &WriteAsk,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError> {
        let (n, has_gap, is_wrong) = {
            let mut written = self.written.lock();
            written.asked.push((ask.clone(), to.to_owned()));
            let n = written.asked.len();
            (n, written.has_gap_at == Some(n), written.is_wrong)
        };
        let failed = RecorderError::io(format!("saving {}", to.display()));
        std::fs::write(to, format!("half of {}", ask.file.display())).map_err(failed)?;
        self.go_through(n, halt, progress)?;
        let Range { start, end } = ask.range();
        let (start, end) = (start.as_millis(), end.as_millis());
        let text = format!("{start} to {end} of {}", ask.file.display());
        let mut text = text.into_bytes();
        if self.written.lock().keeps_start {
            let old = std::fs::read(&ask.file).unwrap_or_default();
            text = [old, text].concat();
        }
        let failed = RecorderError::io(format!("saving {}", to.display()));
        std::fs::write(to, text).map_err(failed)?;
        let picture = ask.picture.zip(ask.new_size());
        let file = FakeFile {
            picture: picture.map(|(old, size)| PictureInfo {
                width: size.width,
                height: size.height,
                ..old
            }),
            sounds: ask.sounds.len(),
            start: ask.new_start(),
            end: match is_wrong {
                true => ask.new_length() / 4,
                false => ask.new_length(),
            },
            ..FakeFile::sound()
        };
        self.media.add(to, file);
        progress(1.0);
        Ok(Written {
            damage: has_gap.then(|| "File ended prematurely".to_owned()),
            ..Written::default()
        })
    }

    fn support(&self) -> Result<FilmSupport, RecorderError> {
        Ok(self.written.lock().support.clone())
    }

    fn write_film(
        &self,
        film: &Film<'_>,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError> {
        let shape = film.shape().clone();
        let size = shape.pictures.map(|(size, _)| size);
        let mut made = FakeFilm {
            shape,
            pictures: Vec::new(),
            last: None,
            sound: Vec::new(),
        };
        let mut take = |at: Duration, piece: FilmPiece<'_>| {
            match (piece, size) {
                (FilmPiece::Sound(stereo), _) => made.sound.extend_from_slice(stereo),
                (FilmPiece::Picture(data), Some(CanvasSize { width, height })) => {
                    let format = PixelFormat::Nv12;
                    let picture = VideoFrame::packed(width, height, format, data.clone(), at);
                    let picture = picture.map_err(std::io::Error::other)?;
                    made.pictures.push((at, picture_number(&picture)));
                    made.last = Some(picture);
                }
                (FilmPiece::Picture(_), None) => {
                    return Err(std::io::Error::other("it has no pictures"));
                }
            }
            Ok(())
        };
        let damage = film.run(&mut take, &|| halt.is_set())?;
        let (n, is_wrong) = {
            let mut written = self.written.lock();
            written.films.push((made.clone(), to.to_owned()));
            (written.films.len(), written.is_wrong)
        };
        let failed = RecorderError::io(format!("saving {}", to.display()));
        std::fs::write(to, "a film").map_err(failed)?;
        self.go_through(n, halt, progress)?;
        let FilmShape { length, rate, .. } = made.shape;
        let file = FakeFile {
            picture: size.map(|size| PictureInfo {
                width: size.width,
                height: size.height,
                fps: Some(rate),
            }),
            sounds: usize::from(made.shape.has_sound),
            end: if is_wrong { length / 4 } else { length },
            ..FakeFile::sound()
        };
        self.media.add(to, file);
        progress(1.0);
        Ok(Written {
            damage,
            ..Written::default()
        })
    }
}

/// How many frames a [`FakeSound`] holds: 200 ms.
const HOLDS: usize = SOUND_RATE as usize / 5;

#[derive(Default)]
struct Output {
    pushed: Vec<f32>,
    heard: usize,
    restarts: usize,
    opened: usize,
    open: usize,
    problem: Option<String>,
}

/// A sound output whose time a test moves by hand. Clones share it.
#[derive(Clone, Default)]
pub struct FakeSound(Arc<Mutex<Output>>);

impl FakeSound {
    /// Opens it, for a player.
    pub fn maker(&self) -> SoundMaker {
        let this = self.clone();
        Arc::new(move || {
            let mut output = this.0.lock();
            output.opened += 1;
            output.open += 1;
            drop(output);
            Box::new(OpenSound(this.clone()))
        })
    }

    /// Lets time pass. As with a real device, what was not there in time is not caught up on. Returns how much
    /// was heard.
    pub fn advance(&self, time: Duration) -> Duration {
        let mut output = self.0.lock();
        let left = output.pushed.len() / 2 - output.heard;
        let frames = left.min(frame_at(time) as usize);
        output.heard += frames;
        Duration::from_secs(frames as u64) / SOUND_RATE
    }

    /// The samples since the last restart that were heard: left and right in turns.
    pub fn heard(&self) -> Vec<f32> {
        let output = self.0.lock();
        output.pushed[..2 * output.heard].to_vec()
    }

    /// How many frames wait to be heard.
    pub fn waiting(&self) -> usize {
        let output = self.0.lock();
        output.pushed.len() / 2 - output.heard
    }

    /// How often it was started over.
    pub fn restarts(&self) -> usize {
        self.0.lock().restarts
    }

    /// How often it was opened.
    pub fn opened(&self) -> usize {
        self.0.lock().opened
    }

    /// Whether a player has it open.
    pub fn is_open(&self) -> bool {
        self.0.lock().open > 0
    }

    /// Makes it one without a device.
    pub fn set_problem(&self, problem: Option<String>) {
        self.0.lock().problem = problem;
    }
}

/// What a player has of a [`FakeSound`].
struct OpenSound(FakeSound);

impl Drop for OpenSound {
    fn drop(&mut self) {
        self.0.0.lock().open -= 1;
    }
}

impl SoundOut for OpenSound {
    fn free(&self) -> usize {
        HOLDS - self.0.waiting()
    }

    fn push(&mut self, stereo: &[f32]) -> usize {
        let frames = self.free().min(stereo.len() / 2);
        self.0.0.lock().pushed.extend(&stereo[..2 * frames]);
        frames
    }

    fn heard(&self) -> u64 {
        self.0.0.lock().heard as u64
    }

    fn restart(&mut self) {
        let mut output = self.0.0.lock();
        output.pushed.clear();
        output.heard = 0;
        output.restarts += 1;
    }

    fn problem(&self) -> Option<String> {
        self.0.0.lock().problem.clone()
    }
}

/// A Split take of ten seconds in the folder "/take", which is not there: videos of these sizes, "Screen",
/// "Screen 2" and so on, and so many sounds, "Sound", "Sound 2" and so on. The ids are the names.
pub fn take(videos: &[(u32, u32)], sounds: usize) -> Take {
    let name = |what: &str, n: usize| match n {
        0 => what.to_owned(),
        n => format!("{what} {}", n + 1),
    };
    let part = |name: &str, file: &str, picture| Part {
        file: Path::new("/take").join(name).join(file),
        stream: 0,
        from: Duration::ZERO,
        file_start: Duration::ZERO,
        origin: Duration::ZERO,
        picture,
    };
    let tiles = videos.iter().enumerate().map(|(n, (width, height))| {
        let name = name("Screen", n);
        let picture = FakeFile::video(*width, *height).picture;
        Tile {
            parts: vec![part(&name, "stream.mkv", picture)],
            id: name.clone(),
            label: name,
            kind: TrackKind::StreamVideo,
            user_id: None,
            bytes: 1_000_000,
            is_on: true,
        }
    });
    let sounds = (0..sounds).map(|n| {
        let name = name("Sound", n);
        Sound {
            parts: vec![part(&name, "stream audio.flac", None)],
            id: name.clone(),
            label: name,
            kind: TrackKind::StreamAudio,
            user_id: None,
            in_tile: None,
            bytes: 10_000,
            is_on: true,
        }
    });
    Take {
        folder: "/take".into(),
        kind: TakeKind::Split,
        length: LENGTH,
        tiles: tiles.collect(),
        sounds: sounds.collect(),
        marks: Vec::new(),
        missing: Vec::new(),
        is_complete: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Scene, SceneItem};

    const SECOND: Duration = Duration::from_secs(1);

    fn ask(file: &str, at: Duration) -> PictureAsk {
        PictureAsk {
            file: file.into(),
            file_start: Duration::ZERO,
            origin: Duration::ZERO,
            at,
            rate: FrameRate::FPS_60,
            size: CanvasSize::new(64, 36),
            use_hardware: false,
        }
    }

    #[test]
    fn pictures_say_which_one_they_are() {
        for number in [None, Some(0), Some(1), Some(599), Some(65_534)] {
            let picture = numbered(number, CanvasSize::new(320, 180), SECOND).unwrap();
            assert_eq!(picture_number(&picture), number);
            let source = crate::SourceSpec::Display { id: "x".into() };
            let mut scene = Scene::new("");
            let item = SceneItem::new(source, 0.0, 0.0, 1920.0, 1080.0);
            scene = scene.with_item(item);
            let mut compositor = crate::Compositor::new();
            let size = CanvasSize::new(100, 56);
            let small = compositor.render(&scene, size, SECOND, |_| Some(picture.clone()));
            assert_eq!(small.format(), PixelFormat::Bgra8);
            assert_eq!(picture_number(&small), number);
        }
    }

    #[test]
    fn a_file_begins_ends_and_breaks_when_it_is_told() {
        let media = FakeMedia::default();
        let file = FakeFile {
            start: SECOND,
            end: 2 * SECOND,
            ..FakeFile::video(640, 360)
        };
        media.add("/a", file);
        let mut pictures = media.pictures(&ask("/a", SECOND - SECOND / 60)).unwrap();
        let mut found = Vec::new();
        while let Some(picture) = pictures.next().unwrap() {
            found.push(picture_number(&picture));
        }
        assert_eq!(found[..3], [None, Some(0), Some(1)]);
        assert_eq!(found.last(), Some(&Some(59)));

        let keys = KeyAsk {
            file: "/a".into(),
            file_start: SECOND,
            origin: Duration::ZERO,
            every: SECOND / 2,
            size: CanvasSize::new(64, 36),
        };
        let mut keys = media.key_pictures(&keys).unwrap();
        let mut next = || keys.next().unwrap().map(|picture| picture_number(&picture));
        assert_eq!(
            [next(), next(), next(), next(), next()],
            [Some(None), Some(None), Some(Some(0)), Some(Some(30)), None]
        );

        media.change(Path::new("/a"), |file| file.broken = Some("Oh no".into()));
        assert!(media.probe(Path::new("/a"), &Halt::default()).is_err());
        assert!(media.pictures(&ask("/a", SECOND)).is_err());
        assert!(media.probe(Path::new("/b"), &Halt::default()).is_err());
        media.set_others(FakeFile::sound());
        assert_eq!(
            media
                .probe(Path::new("/b"), &Halt::default())
                .unwrap()
                .sounds,
            1
        );
        assert!(media.pictures(&ask("/b", SECOND)).is_err());
        assert_eq!(media.asked().len(), 7);
    }

    #[test]
    fn a_slow_stream_can_be_stopped_and_closes() {
        let media = FakeMedia::default();
        let file = FakeFile {
            delay: Duration::from_secs(600),
            ..FakeFile::video(640, 360)
        };
        media.add("/slow", file);
        let mut pictures = media.pictures(&ask("/slow", SECOND)).unwrap();
        assert_eq!(media.open_streams(), 1);
        let stopper = pictures.stopper();
        let reader = std::thread::spawn(move || pictures.next().unwrap());
        stopper.stop();
        assert_eq!(reader.join().unwrap(), None);
        assert_eq!(media.open_streams(), 0);
    }

    #[test]
    fn sounds_say_when_they_are_from() {
        let take = take(&[], 2);
        let media = FakeMedia::of(&take);
        let late = &take.sounds[1].parts[0].file;
        media.change(late, |file| file.start = SECOND + SECOND / 48_000);
        let sounds = take.sounds.iter().map(|sound| SoundInput {
            file: sound.parts[0].file.clone(),
            stream: 0,
            file_start: Duration::ZERO,
            origin: Duration::ZERO,
        });
        let ask = SoundAsk {
            at: SECOND - SECOND / 48_000,
            sounds: sounds.collect(),
        };
        let mut out = [9.0; 12];
        media.sounds(&ask).unwrap().read(&mut out).unwrap();
        let last = sample_at(47_999);
        let first = sample_at(1);
        assert!(last > 0.24 && first > 0.0);
        let wanted = [
            [last, -last, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0],
            [first, -first, first, -first],
        ];
        assert_eq!(out, *wanted.as_flattened());

        let mut wrong = ask;
        wrong.sounds[0].stream = 3;
        assert!(media.sounds(&wrong).is_err());
    }

    #[test]
    fn the_output_moves_by_hand() {
        let sound = FakeSound::default();
        let mut out = sound.maker()();
        assert_eq!(out.push(&vec![0.5; 40_000]), HOLDS);
        assert_eq!((out.free(), out.heard()), (0, 0));
        assert_eq!(sound.advance(SECOND / 10), SECOND / 10);
        assert_eq!((out.free(), out.heard()), (4800, 4800));
        assert_eq!(sound.heard().len(), 9600);
        // It runs dry, and what comes later is heard later.
        assert_eq!(sound.advance(SECOND), SECOND / 10);
        assert_eq!(out.push(&[0.1, 0.2]), 1);
        assert_eq!(out.heard(), 9600);
        out.restart();
        assert_eq!((out.free(), out.heard()), (HOLDS, 0));
        assert_eq!((sound.opened(), sound.restarts()), (1, 1));
    }
}
