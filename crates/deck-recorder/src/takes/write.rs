//! Writing one file with the edits applied: [`write_file`]. It knows nothing of recordings, versions and
//! folders; [`save`](super::save) goes around it.
//!
//! # What is changed in pictures and sounds
//!
//! A [`VideoDrawer`](super::VideoDrawer) draws it, as it does for the player. So the pictures go through this
//! program: one ffmpeg decodes those that are kept, and another one encodes what was made of them, together with the
//! sound of the file (`write/feed.rs`). A sound with effects goes the same way through a
//! [`SoundChain`](super::SoundChain). A file in which neither is changed takes the shorter way through one ffmpeg, or
//! none.
//!
//! # When a file is encoded again
//!
//! Between two key frames, which are up to two seconds apart, a video can only be decoded from the one before,
//! and at its end the last pictures may need one that comes after them. So copying the encoded pictures could
//! only cut at certain places: it would begin too early, or leave pictures in the file that the user cut off,
//! which may be what the cut is for. Therefore ([`Way`]):
//!
//! - What is not cut, does not move and has nothing drawn on it is copied byte by byte. Nothing is lost.
//! - What is likewise and only begins at another time, because it came later than the start, is copied packet by
//!   packet into a new file. Nothing is lost.
//! - Of a video of which only a sound is changed the pictures are copied, and so are its other sounds.
//! - Everything else is decoded and encoded again. Then a cut is exact: a video begins with the picture that
//!   was on at that time, and has none from the end on; a sound is cut at the sample. It costs time, and a
//!   little quality unless the format has no loss, as FLAC and WAV.
//!
//! # Times
//!
//! The time zero of the new file is the start of the trim, whatever the file. Pictures keep their distance to
//! it: they are not moved to a grid that begins there, or the files of a recording would be up to a picture
//! apart. The first one is at zero, also if it came earlier and was still on.
//!
//! # Platforms
//!
//! Cuts were measured on Linux with x264, NVENC and VAAPI. The same code is not run on Windows and macOS yet.

use self::feed::Feed;
use super::decode::{
    Input, Running, SoundFormat, StopSwitch, TOLERANCE, WARM_UP, go_to, input, on_time, open_args,
    seconds,
};
use super::edit::{Edit, EditedVideo};
use super::film::{Film, FilmSupport};
use super::media::{Halt, Media, PictureInfo, Probe};
use super::sound::SOUND_RATE;
use crate::encoder::{
    AudioCodec, AudioFileFormat, BitDepth, Encoder, EncoderCatalog, EncoderPreference, Quality,
    SampleRate, VideoCodec,
};
use crate::error::RecorderError;
use crate::pacing::FrameRate;
use crate::pipeline::even_blocks;
use crate::scene::CanvasSize;
use crate::settings::RecorderSettings;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

mod feed;
mod film;

/// How far from its length a file may end: the formats of sound fill up their last block.
const SLACK: Duration = Duration::from_millis(150);
/// How long ffmpeg may work without getting any further. Its encoder for AAC was seen in an endless loop, with a
/// short loud tone after silence in one channel at 192 kbit/s (version 9.1).
const PATIENCE: Duration = Duration::from_secs(120);
/// What is copied at once.
const CHUNK: usize = 1 << 20;

/// How the pictures of a file are encoded.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoSettings {
    /// The format.
    pub codec: VideoCodec,
    /// What encodes them.
    pub encoder: EncoderPreference,
    /// How good they are.
    pub quality: Quality,
    /// The size; `None` for that of the file, after cropping. It is made even.
    pub size: Option<CanvasSize>,
    /// The most pictures per second; `None` for as many as the file has.
    pub rate: Option<FrameRate>,
}

/// How the sound of a file is encoded.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundSettings {
    /// The format in videos. That of a file with only sound follows from its extension.
    pub codec: AudioCodec,
    /// Kilobits per second, where there is loss.
    pub bitrate: u32,
    /// How exact it is where there is no loss; `None` for as exact as in the file.
    pub depth: Option<BitDepth>,
    /// The sample rate; `None` for that of the file.
    pub rate: Option<SampleRate>,
}

/// How files are written that have to be encoded.
#[derive(Debug, Clone, PartialEq)]
pub struct FileSettings {
    /// The pictures.
    pub video: VideoSettings,
    /// The sound.
    pub sound: SoundSettings,
}

impl From<&RecorderSettings> for FileSettings {
    /// The formats and qualities that are set for recording, with everything else as it is in the file.
    fn from(settings: &RecorderSettings) -> Self {
        Self {
            video: VideoSettings {
                codec: settings.codec,
                encoder: settings.encoder,
                quality: settings.quality,
                size: None,
                rate: None,
            },
            sound: SoundSettings {
                codec: settings.audio_codec,
                bitrate: settings.audio_bitrate,
                depth: None,
                rate: None,
            },
        }
    }
}

/// A sound of a file that is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptSound {
    /// Its place among the audio streams of the file.
    pub stream: usize,
    /// What the changes call it, in [`Edit::tracks`].
    pub id: String,
}

/// One file to write, with the changes to it.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteAsk {
    /// The file to read.
    pub file: PathBuf,
    /// Its first timestamp; see [`Part::file_start`](super::Part::file_start).
    pub file_start: Duration,
    /// Where it ends, on the same clock, if known.
    pub file_end: Option<Duration>,
    /// Its pictures, if there are some.
    pub picture: Option<PictureInfo>,
    /// Its sounds to keep.
    pub sounds: Vec<KeptSound>,
    /// Whether that is all it has.
    pub has_all_sounds: bool,
    /// The changes. Its times are on the clock of the file.
    pub edit: Arc<Edit>,
    /// What the changes call the video in it: [`TextLayer::tile`](super::TextLayer::tile). Empty without pictures.
    pub video: String,
    /// The length of the take, from which the end of the edit follows.
    pub length: Duration,
    /// The chapters of the new file, in ffmpeg's format for metadata.
    pub chapters: Option<String>,
    /// How to encode it, if it has to be.
    pub settings: FileSettings,
    /// What is special about it if the recorder did not write it.
    pub foreign: Foreign,
}

/// What is special about a file of somebody else. By default nothing is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Foreign {
    /// [`Part::origin`](super::Part::origin). All other times count from there.
    pub origin: Duration,
    /// [`About::is_rough`](super::About::is_rough).
    pub is_rough: bool,
    /// The new file has another format, so nothing of it is copied.
    pub is_converted: bool,
    /// The new file gets the cover, too.
    pub keeps_cover: bool,
    /// Only what everybody may know about the file is kept of what it says about itself, and not where it was made.
    pub is_for_others: bool,
}

/// What has to be done to write a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// It stays as it is.
    Keep,
    /// Its packets get other times.
    Move,
    /// The same, but for sounds in it that are changed: these are decoded and encoded again.
    EncodeSounds,
    /// It is decoded and encoded again.
    Encode,
}

impl WriteAsk {
    /// What is kept, on the clock of the file.
    pub fn range(&self) -> Range<Duration> {
        let Range { start, end } = self.edit.range(self.length);
        // An unknown end is that of the take.
        start..self.file_end.unwrap_or(end).min(end).max(start)
    }

    /// The first moment of the file that is kept.
    fn origin(&self) -> Duration {
        self.range().start.max(self.file_start)
    }

    /// The first moment of its sounds that is kept.
    fn sound_origin(&self) -> Duration {
        match self.picture {
            // In a video, the sound begins with the pictures.
            Some(_) => self.origin(),
            None => self.range().start,
        }
    }

    /// When the new file begins, on its own clock.
    pub fn new_start(&self) -> Duration {
        match self.picture {
            Some(_) => self.origin() - self.range().start,
            // Most formats of sound have no times. What comes before is silent.
            None => Duration::ZERO,
        }
    }

    /// When the new file ends, on its own clock.
    pub fn new_length(&self) -> Duration {
        let Range { start, end } = self.range();
        end - start
    }

    /// The video in it as the edit knows it.
    fn edited(&self) -> Option<EditedVideo<'_>> {
        Some(EditedVideo {
            id: &self.video,
            picture: self.picture?,
        })
    }

    /// Whether its pictures look different: something is drawn on them, or cut off.
    pub fn is_drawn_on(&self) -> bool {
        let range = self.range();
        self.picture.is_some() && self.edit.is_drawn_on(&self.video, &range, self.length)
    }

    /// Whether this sound of it sounds different.
    pub fn is_changed(&self, sound: &KeptSound) -> bool {
        (self.edit).is_sound_changed(&sound.id, &self.range(), self.length)
    }

    /// What has to be done.
    pub fn way(&self) -> Way {
        let Range { start, end } = self.edit.range(self.length);
        let is_cut = start > self.file_start || self.file_end.is_none_or(|own| own > end);
        // Without a trim there is nothing to cut, even if the end is not known.
        let is_cut = is_cut && self.edit.is_trimmed(self.length);
        let video = &self.settings.video;
        let is_changed = self.picture.is_some() && (video.size.is_some() || video.rate.is_some());
        let is_changed = is_changed || self.is_drawn_on();
        let has_new_sound = self.sounds.iter().any(|sound| self.is_changed(sound));
        match (is_cut || is_changed, start.is_zero()) {
            _ if self.foreign.is_converted => Way::Encode,
            (true, _) => Way::Encode,
            _ if has_new_sound && self.picture.is_some() => Way::EncodeSounds,
            _ if has_new_sound => Way::Encode,
            (false, true) if self.has_all_sounds && !self.foreign.is_for_others => Way::Keep,
            (false, true) => Way::Move,
            // A file with only sound gets less silence at its start, and that is a part of the sound.
            (false, false) if self.picture.is_none() => Way::Encode,
            (false, false) => Way::Move,
        }
    }

    /// The size of the new pictures. Encoders want it even.
    pub fn new_size(&self) -> Option<CanvasSize> {
        let picture = self.picture?;
        if self.way() != Way::Encode {
            return Some(CanvasSize::new(picture.width, picture.height));
        }
        let own = self.edited()?.canvas(&self.edit);
        let size = self.settings.video.size.unwrap_or(own);
        let even = |side: u32| (side / 2).max(1) * 2;
        Some(CanvasSize::new(even(size.width), even(size.height)))
    }

    /// How many pictures per second the new file has at most.
    fn rate(&self) -> FrameRate {
        let own = self.picture.and_then(|picture| picture.fps);
        let own = own.unwrap_or(FrameRate::FPS_60);
        let wanted = self.settings.video.rate;
        let fewer = wanted.filter(|wanted| wanted.as_f64() < own.as_f64());
        fewer.unwrap_or(own)
    }
}

/// The extension for the edited copy of a file: its own if something can be written with it.
pub fn extension_for(file: &Path, has_pictures: bool) -> &'static str {
    let own = file.extension().unwrap_or_default().to_string_lossy();
    if has_pictures {
        let mp4 = ["mp4", "m4v", "mov"];
        let is_mp4 = mp4.iter().any(|known| own.eq_ignore_ascii_case(known));
        return if is_mp4 { "mp4" } else { "mkv" };
    }
    sound_format(&own).extension()
}

fn sound_format(extension: &str) -> AudioFileFormat {
    let mut all = AudioFileFormat::ALL.into_iter();
    let found = all.find(|format| format.extension().eq_ignore_ascii_case(extension));
    // Without loss, whatever it was.
    found.unwrap_or(AudioFileFormat::Flac)
}

/// What there is to say about a file that was written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Written {
    /// What could not be read of the old file, in the words of ffmpeg. That is missing in the new one: a video
    /// stands still there, and a sound is silent. Nobody should give up the old file for it.
    pub damage: Option<String>,
    /// The new file has no cover, although one was to be [kept](Foreign::keeps_cover).
    pub has_lost_cover: bool,
}

/// Does the work of a file that cannot be copied as it is. [`FfmpegWriter`] does it with ffmpeg.
pub trait FileWriter: Send + Sync {
    /// Writes the file `to`, whose extension says the format. `progress` hears from 0 to 1 how far it is, a few
    /// times a second. `halt` ends it early, with [`RecorderError::Closed`]. What is there after an error is
    /// of no use.
    fn write(
        &self,
        ask: &WriteAsk,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError>;

    /// What a film can be written with. Blocks for up to a few seconds the first time, as every encoder is tried.
    fn support(&self) -> Result<FilmSupport, RecorderError>;

    /// Writes a film that is made here into the file `to`, likewise.
    fn write_film(
        &self,
        film: &Film<'_>,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError>;
}

/// Writes one file with the changes to it. The new one appears at `to` when it is complete and was looked into,
/// also over one that is there, such as the file that is read. Until then, and after an error or if `halt` ended
/// it with [`RecorderError::Closed`], nothing has changed. A damaged file is written as far as it can be read; see
/// [`Written`]. Blocks.
pub fn write_file(
    media: &dyn Media,
    writer: &dyn FileWriter,
    ask: &WriteAsk,
    to: &Path,
    halt: &Halt,
    progress: &mut dyn FnMut(f32),
) -> Result<Written, RecorderError> {
    let extension = to.extension().unwrap_or_default().to_string_lossy();
    let part = reserve(to, &extension)?;
    let result = (|| {
        let written = match ask.way() {
            Way::Keep => {
                copy(&ask.file, &part, halt, progress)?;
                Written::default()
            }
            Way::Move | Way::EncodeSounds | Way::Encode => {
                let written = writer.write(ask, &part, halt, progress)?;
                let found = media.probe(&part, halt)?;
                check(ask, &part, &found, written.damage.is_some())?;
                written
            }
        };
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        sync(&part)?;
        let failed = RecorderError::io(format!("cannot write {}", to.display()));
        fs::rename(&part, to).map_err(failed)?;
        progress(1.0);
        Ok(written)
    })();
    if result.is_err() {
        // Not there if it could not even be made.
        let _ = fs::remove_file(&part);
    }
    // Whatever failed because it was ended.
    match halt.is_set() && result.is_err() {
        true => Err(RecorderError::Closed),
        false => result,
    }
}

/// Makes an empty file beside this one, to be filled and then renamed or deleted. Only one that is made here may be
/// written over, and deleted: the folder may be one of the user.
pub(super) fn reserve(to: &Path, extension: &str) -> Result<PathBuf, RecorderError> {
    let mut names = (1_u32..).map(|n| match n {
        1 => to.with_extension(format!("part.{extension}")),
        n => to.with_extension(format!("part{n}.{extension}")),
    });
    loop {
        // There are more numbers than files.
        let part = names.next().unwrap_or_else(|| to.to_owned());
        match File::options().write(true).create_new(true).open(&part) {
            Ok(_) => return Ok(part),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                let what = format!("cannot write {}", part.display());
                return Err(RecorderError::io(what)(error));
            }
        }
    }
}

/// Waits until a file is on the disk, before another one is given up for it.
pub(super) fn sync(file: &Path) -> Result<(), RecorderError> {
    // Windows wants to be able to write.
    let open = File::options().append(true).open(file);
    let synced = open.and_then(|file| file.sync_all());
    synced.map_err(RecorderError::io(format!(
        "cannot write {}",
        file.display()
    )))
}

fn copy(
    from: &Path,
    to: &Path,
    halt: &Halt,
    progress: &mut dyn FnMut(f32),
) -> Result<(), RecorderError> {
    let failed = |file: &Path| RecorderError::io(format!("copying {}", file.display()));
    let mut source = File::open(from).map_err(failed(from))?;
    let total = source.metadata().map_err(failed(from))?.len();
    let mut target = File::create(to).map_err(failed(to))?;
    let mut chunk = vec![0; CHUNK];
    let mut done = 0_u64;
    loop {
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        let len = source.read(&mut chunk).map_err(failed(from))?;
        if len == 0 {
            return Ok(());
        }
        target.write_all(&chunk[..len]).map_err(failed(to))?;
        done += len as u64;
        progress((done as f64 / total.max(1) as f64).min(1.0) as f32);
    }
}

/// Whether what was written is what it should be. An encoder may end well with a file that nobody can use. What is
/// made of a damaged file may end earlier.
fn check(
    ask: &WriteAsk,
    file: &Path,
    found: &Probe,
    is_damaged: bool,
) -> Result<(), RecorderError> {
    let bad = |problem: String| RecorderError::BadFile {
        file: file.to_owned(),
        problem,
    };
    let size = found.picture.map(|p| CanvasSize::new(p.width, p.height));
    if size != ask.new_size() {
        return Err(bad("the pictures are not there as they should be".into()));
    }
    if found.sounds != ask.sounds.len() {
        let wanted = ask.sounds.len();
        return Err(bad(format!("it has {} sounds, not {wanted}", found.sounds)));
    }
    let Some(end) = found.end.filter(|_| ask.file_end.is_some()) else {
        return Ok(());
    };
    // Where the last picture ends is not in every file.
    let pictures = ask.picture.map(|_| ask.rate().interval() * 2);
    let slack = SLACK.max(pictures.unwrap_or_default());
    let wanted = ask.new_length();
    let is_short = end + slack < wanted && !is_damaged;
    if is_short || end > wanted + slack {
        let seconds = |time: Duration| time.as_secs_f64();
        return Err(bad(format!(
            "it ends after {:.2} s, not {:.2} s",
            seconds(end),
            seconds(wanted)
        )));
    }
    Ok(())
}

/// Writes files with ffmpeg, one process per file.
#[derive(Debug, Clone)]
pub struct FfmpegWriter {
    encoders: EncoderCatalog,
    patience: Duration,
}

impl FfmpegWriter {
    /// With these encoders, and the ffmpeg they are of. The first file with pictures takes a second longer, as
    /// it is found out which encoders work.
    pub fn new(encoders: EncoderCatalog) -> Self {
        Self {
            encoders,
            patience: PATIENCE,
        }
    }

    /// Runs it, and once more with the simpler encoder for AAC if it hangs.
    fn run(
        &self,
        ask: &WriteAsk,
        mut args: Vec<OsString>,
        feed: Option<&Feed<'_>>,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError> {
        let hung = || RecorderError::Ffmpeg {
            what: format!("saving {}", ask.file.display()),
            message: "ffmpeg did not get any further".to_owned(),
        };
        if let Some(written) = self.run_once(ask, args.clone(), feed, halt, progress)? {
            return Ok(written);
        }
        let Some(at) = args.iter().position(|arg| arg == "aac") else {
            return Err(hung());
        };
        log::warn!("{}", hung());
        args.splice(at + 1..at + 1, ["-aac_coder", "fast"].map(OsString::from));
        self.run_once(ask, args, feed, halt, progress)?
            .ok_or_else(hung)
    }

    /// `None` if it hangs.
    fn run_once(
        &self,
        ask: &WriteAsk,
        args: Vec<OsString>,
        feed: Option<&Feed<'_>>,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Option<Written>, RecorderError> {
        let mut command = self.encoders.ffmpeg().command();
        command.args(["-nostats", "-stats_period", "0.25"]);
        command.args(["-progress", "pipe:1"]).args(args);
        let what = format!("saving {}", ask.file.display());
        let input = match (feed, &ask.chapters) {
            (Some(_), _) => Input::Pipe,
            (None, Some(chapters)) => Input::Text(chapters.clone()),
            (None, None) => Input::Nothing,
        };
        let mut running = Running::start_with(&mut command, what, input)?;
        let stop = StopSwitch::default();
        stop.watch(&running.tree);
        halt.watch(stop.stopper());
        let Some(feed) = feed else {
            let is_through = self.follow(ask.new_length(), &mut running, progress);
            return finished(ask, running, is_through, halt);
        };
        let sources = feed.start(self.encoders.ffmpeg())?;
        sources.watched_by(halt);
        let (pipe, decoders) = (running.pipe.take(), sources.stoppers());
        let encoder = running.tree.clone();
        let is_over = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let made = scope.spawn(|| feed.run(sources, pipe, &is_over, || encoder.kill()));
            let is_through = self.follow(ask.new_length(), &mut running, progress);
            if !is_through {
                running.tree.kill();
            }
            // Nobody needs any more of it.
            is_over.store(true, Ordering::Release);
            for decoder in decoders {
                decoder.stop();
            }
            let made = made.join();
            let written = finished(ask, running, is_through, halt);
            if halt.is_set() {
                return Err(RecorderError::Closed);
            }
            let damage = made.unwrap_or_else(|_| {
                Err(RecorderError::Ffmpeg {
                    what: format!("saving {}", ask.file.display()),
                    message: "the changes could not be made".to_owned(),
                })
            })?;
            let mut written = written?;
            if let Some(written) = &mut written {
                written.damage = written.damage.take().or(damage);
            }
            Ok(written)
        })
    }

    /// Tells how far it is until it ends. False if it does not get any further.
    fn follow(
        &self,
        length: Duration,
        running: &mut Running,
        progress: &mut dyn FnMut(f32),
    ) -> bool {
        let length = length.as_secs_f64().max(0.001);
        // It goes on telling the same while an encoder hangs.
        let (mut last, mut since) = (f64::NEG_INFINITY, Instant::now());
        let lines = running.out.take().map(BufReader::new);
        for line in lines
            .into_iter()
            .flat_map(|lines| lines.lines().map_while(Result::ok))
        {
            // It is "N/A" before the first packet.
            let time = line.strip_prefix("out_time_us=");
            if let Some(time) = time.and_then(|time| time.trim().parse::<f64>().ok())
                && time > last
            {
                (last, since) = (time, Instant::now());
                progress((time / 1e6 / length).clamp(0.0, 1.0) as f32);
            } else if since.elapsed() > self.patience {
                return false;
            }
        }
        true
    }

    /// Takes another format for the sound in a video if ffmpeg cannot make the one that is wanted, as the recorder
    /// does. A file with only sound keeps its format, or it would need another name.
    fn adapt_sound(&self, ask: &mut WriteAsk, to: &Path) -> Result<(), RecorderError> {
        if ask.sounds.is_empty() {
            return Ok(());
        }
        let support = self.encoders.audio()?;
        if ask.picture.is_some() {
            let codec = &mut ask.settings.sound.codec;
            *codec = support.codec(*codec);
            return Ok(());
        }
        let format = sound_format(&extension_of(to));
        support.format_lacks(format).map_or(Ok(()), |encoder| {
            Err(RecorderError::NoEncoder {
                codec: format.name().to_owned(),
                reason: format!(
                    "ffmpeg {} was built without {encoder}",
                    self.encoders.ffmpeg().version()
                ),
            })
        })
    }

    /// What ffmpeg says about a file.
    fn describe(&self, file: &Path) -> Option<String> {
        let args = ["-loglevel", "info"].map(OsString::from);
        let args = args.into_iter().chain(open_args(file, Duration::ZERO));
        let limit = Duration::from_secs(20);
        // It complains that nothing is to be written, and says what is in the file before.
        let said = self
            .encoders
            .ffmpeg()
            .ask("reading a sound", args, limit, |_| {});
        Some(said.ok()?.stderr)
    }

    /// What a file says about itself that everybody may know.
    fn tags(&self, file: &Path) -> Result<Vec<(String, String)>, RecorderError> {
        let args = ["-f", "ffmetadata", "pipe:1"].map(OsString::from);
        let args = open_args(file, Duration::ZERO).chain(args);
        let limit = Duration::from_secs(20);
        let said =
            self.encoders
                .ffmpeg()
                .ask("reading what a file is called", args, limit, |_| {})?;
        // Without anything to write it complains, and there is nothing to keep then.
        Ok(tags_for_others(&said.stdout))
    }

    /// The codec of an uncompressed sound, such as `pcm_s24le`.
    fn pcm(&self, file: &Path) -> Option<String> {
        let said = self.describe(file)?;
        let codec = said.split_once("Audio: pcm_")?.1;
        let codec = codec.split(|c: char| !c.is_ascii_alphanumeric()).next()?;
        Some(format!("pcm_{codec}"))
    }
}

/// What became of an ffmpeg that has ended, or does not get any further.
fn finished(
    ask: &WriteAsk,
    mut running: Running,
    is_through: bool,
    halt: &Halt,
) -> Result<Option<Written>, RecorderError> {
    if !is_through {
        return Ok(None);
    }
    let failure = running.failure();
    if halt.is_set() {
        return Err(RecorderError::Closed);
    }
    let damage = damage(ask, &running);
    failure.map_or(
        Ok(Some(Written {
            damage,
            ..Written::default()
        })),
        Err,
    )
}

/// It leaves out what it cannot read, and the last picture before it is held: such a file is as long as it should be,
/// and nothing but these words tells it from a good one.
fn damage(ask: &WriteAsk, running: &Running) -> Option<String> {
    let damage = running.complaint();
    if let Some(damage) = &damage {
        log::warn!("{} cannot all be read: {damage}", ask.file.display());
    }
    damage
}

impl FileWriter for FfmpegWriter {
    fn write(
        &self,
        ask: &WriteAsk,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError> {
        let way = ask.way();
        let tags = match ask.foreign.is_for_others {
            true => Some(self.tags(&ask.file)?),
            false => None,
        };
        let tags = tags.as_deref();
        if !matches!(way, Way::Encode | Way::EncodeSounds) {
            return self.run(ask, move_args(ask, None, tags, to), None, halt, progress);
        }
        let mut ask = ask.clone();
        self.adapt_sound(&mut ask, to)?;
        let ask = &ask;
        let has_new_sound = ask.sounds.iter().any(|sound| ask.is_changed(sound));
        let said = has_new_sound.then(|| self.describe(&ask.file)).flatten();
        let formats = said.map_or_else(Vec::new, |said| SoundFormat::all(&said));
        let size = ask.new_size().filter(|_| way == Way::Encode);
        let feed = Feed::new(ask, size, &formats, to)?;
        let feed = feed.as_ref();
        if way == Way::EncodeSounds {
            return self.run(ask, move_args(ask, feed, tags, to), feed, halt, progress);
        }
        let Some(size) = ask.new_size() else {
            let is_wav = extension_of(to) == "wav" && ask.settings.sound.depth.is_none();
            let pcm = is_wav.then(|| self.pcm(&ask.file)).flatten();
            let args = encode_args(ask, None, pcm.as_deref(), feed, tags, to);
            return self.run(ask, args, feed, halt, progress);
        };
        let VideoSettings { codec, encoder, .. } = ask.settings.video;
        let encoders = (self.encoders).pick(codec, encoder, (size.width, size.height))?;
        let mut last = RecorderError::Closed;
        for encoder in encoders {
            if halt.is_set() {
                return Err(RecorderError::Closed);
            }
            let args = encode_args(ask, Some(&encoder), None, feed, tags, to);
            match self.run(ask, args, feed, halt, progress) {
                Ok(written) => return Ok(written),
                Err(error) => {
                    // It may have no room for another video at the moment.
                    log::warn!("{encoder}: {error}");
                    last = error;
                }
            }
        }
        Err(last)
    }

    fn support(&self) -> Result<FilmSupport, RecorderError> {
        let audio = self.encoders.audio()?;
        let works = |codec: &VideoCodec| {
            let found = self.encoders.working(*codec);
            found.is_ok_and(|found| !found.is_empty())
        };
        Ok(FilmSupport {
            codecs: VideoCodec::ALL.into_iter().filter(works).collect(),
            sounds: AudioFileFormat::ALL
                .into_iter()
                .filter(|format| audio.format_lacks(*format).is_none())
                .collect(),
        })
    }

    fn write_film(
        &self,
        film: &Film<'_>,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError> {
        self.make_film(film, to, halt, progress)
    }
}

fn extension_of(file: &Path) -> String {
    let extension = file.extension().unwrap_or_default();
    extension.to_string_lossy().to_ascii_lowercase()
}

/// Adds arguments given as one text.
fn add(args: &mut Vec<OsString>, text: &str) {
    args.extend(text.split(' ').map(OsString::from));
}

/// What a file for others may say about itself. A camera writes where it was, and what else it writes nobody knows.
const FOR_OTHERS: [&str; 15] = [
    "title",
    "artist",
    "album_artist",
    "album",
    "date",
    "year",
    "genre",
    "track",
    "disc",
    "composer",
    "performer",
    "copyright",
    "language",
    "show",
    "creation_time",
];

/// Those of [`FOR_OTHERS`] in ffmpeg's format for metadata.
fn tags_for_others(text: &str) -> Vec<(String, String)> {
    /// Longer ones are no names.
    const MOST: usize = 1000;
    let mut tags = Vec::new();
    // The first line says what it is.
    let mut chars = text.split_once('\n').map_or("", |(_, rest)| rest).chars();
    let (mut name, mut words) = (None::<String>, String::new());
    loop {
        match chars.next() {
            Some('\\') => words.extend(chars.next()),
            Some('=') if name.is_none() => name = Some(std::mem::take(&mut words)),
            // What is about the streams and the chapters.
            Some('[') if name.is_none() && words.is_empty() => return tags,
            end @ (Some('\n') | None) => {
                let value = std::mem::take(&mut words);
                if let Some(name) = name.take().map(|name| name.to_ascii_lowercase())
                    && FOR_OTHERS.contains(&name.as_str())
                    && value.len() <= MOST
                {
                    tags.push((name, value));
                }
                if end.is_none() {
                    return tags;
                }
            }
            Some(letter) => words.push(letter),
        }
    }
}

/// The chapters, and what the file and its sounds are called. `tags` are all that the file may say about itself, or else
/// it says the same as the old one.
fn add_names(ask: &WriteAsk, tags: Option<&[(String, String)]>, args: &mut Vec<OsString>) {
    let chapters = if ask.chapters.is_some() { 1 } else { -1 };
    let from = if tags.is_some() { -1 } else { 0 };
    add(
        args,
        &format!("-map_metadata {from} -map_chapters {chapters}"),
    );
    if tags.is_some() && ask.picture.is_some() {
        add(args, "-map_metadata:s:v -1");
    }
    if let (None, None, [sound]) = (tags, ask.picture, &ask.sounds[..]) {
        // Some formats keep the names of a song with its sound, and others with the file.
        add(args, &format!("-map_metadata:g 0:s:a:{}", sound.stream));
    }
    for (name, value) in tags.into_iter().flatten() {
        args.push("-metadata".into());
        args.push(format!("{name}={value}").into());
    }
    for (n, KeptSound { stream, .. }) in ask.sounds.iter().enumerate() {
        if tags.is_some() && ask.picture.is_none() {
            add(args, &format!("-map_metadata:s:a:{n} -1"));
        } else {
            add(args, &format!("-map_metadata:s:a:{n} 0:s:a:{stream}"));
        }
        let is_first = if n == 0 { "default" } else { "0" };
        add(args, &format!("-disposition:a:{n} {is_first}"));
    }
}

/// The picture that belongs to a sound, as it is.
fn add_cover(ask: &WriteAsk, args: &mut Vec<OsString>) {
    if ask.foreign.keeps_cover && ask.picture.is_none() {
        add(args, "-map 0:v:0 -c:v copy -disposition:v:0 attached_pic");
    }
}

fn chapters_input(ask: &WriteAsk, args: &mut Vec<OsString>) {
    if ask.chapters.is_some() {
        add(args, "-f ffmetadata -i pipe:0");
    }
}

/// How a video file of this kind is written.
fn container(to: &Path, codec: Option<VideoCodec>) -> &'static str {
    match (extension_of(to).as_str(), codec) {
        // Apple's players know HEVC only by this name.
        ("mp4", Some(VideoCodec::Hevc)) => {
            "-tag:v hvc1 -strict experimental -f mp4 -movflags +faststart"
        }
        ("mp4", _) => "-strict experimental -f mp4 -movflags +faststart",
        ("mov", Some(VideoCodec::Hevc)) => "-tag:v hvc1 -f mov -movflags +faststart",
        ("mov", _) => "-f mov -movflags +faststart",
        _ => "-f matroska",
    }
}

/// The same packets at other times, but for the sounds that come from `feed`.
fn move_args(
    ask: &WriteAsk,
    feed: Option<&Feed<'_>>,
    tags: Option<&[(String, String)]>,
    to: &Path,
) -> Vec<OsString> {
    let mut args = Vec::new();
    add(&mut args, "-copyts");
    let start = ask.range().start + ask.foreign.origin;
    args.extend(open_args(&ask.file, start));
    match feed {
        Some(feed) => feed.add_inputs(&mut args),
        None => chapters_input(ask, &mut args),
    }
    let inputs = |sound: &KeptSound| feed.and_then(|feed| feed.sound_input(sound.stream));
    let inputs: Vec<_> = ask.sounds.iter().map(inputs).collect();
    let made = inputs.iter().enumerate();
    let codec = ask.settings.sound.codec;
    let chains = made.filter_map(|(n, input)| {
        let rate = ask.settings.sound.rate.map(|rate| codec.rate(rate));
        let format = feed.and_then(|feed| feed.sound_format(ask.sounds[n].stream));
        let made = made_format(format, codec == AudioCodec::Opus);
        let chain = sound_chain(ask, rate, 1024, Some(made));
        Some(format!("[{}]{chain}[a{n}]", input.as_ref()?))
    });
    let chains: Vec<_> = chains.collect();
    if !chains.is_empty() {
        args.push("-filter_complex".into());
        args.push(chains.join(";").into());
    }
    if ask.picture.is_some() {
        add(&mut args, "-map 0:V:0");
    }
    for (n, (input, KeptSound { stream, .. })) in inputs.iter().zip(&ask.sounds).enumerate() {
        add(
            &mut args,
            &match input {
                Some(_) => format!("-map [a{n}]"),
                None => format!("-map 0:a:{stream}"),
            },
        );
    }
    add_names(ask, tags, &mut args);
    if chains.is_empty() {
        add(&mut args, "-c copy");
    } else {
        add(&mut args, "-c:v copy");
        args.extend(sound_args(&ask.settings.sound, None, None));
        for (n, _) in inputs.iter().enumerate().filter(|(_, made)| made.is_none()) {
            add(&mut args, &format!("-c:a:{n} copy"));
        }
        add(&mut args, "-max_muxing_queue_size 4096");
    }
    match ask.picture {
        Some(_) => add(&mut args, container(to, None)),
        None => {
            let format = sound_format(&extension_of(to));
            args.extend(format.container_args().iter().map(OsString::from));
        }
    }
    args.push(input(to));
    args
}

/// Opens the file to decode what is kept of it.
fn add_file(ask: &WriteAsk, args: &mut Vec<OsString>) {
    let begin = ask.origin().saturating_sub(WARM_UP);
    // Where nobody can go to an exact place, all of it is read, or its first pictures would be missing.
    if begin > ask.file_start && !ask.foreign.is_rough {
        args.extend(go_to(begin + ask.foreign.origin));
    }
    add(args, "-copyts");
    args.extend(open_args(&ask.file, ask.foreign.origin));
}

/// Decodes from before the start on, cuts exactly, and encodes. What is changed comes from `feed`.
fn encode_args(
    ask: &WriteAsk,
    encoder: Option<&Encoder>,
    pcm: Option<&str>,
    feed: Option<&Feed<'_>>,
    tags: Option<&[(String, String)]>,
    to: &Path,
) -> Vec<OsString> {
    let settings = &ask.settings;
    let mut args: Vec<OsString> = Vec::new();
    args.extend(
        encoder
            .iter()
            .flat_map(|encoder| encoder.device_args())
            .map(OsString::from),
    );
    add_file(ask, &mut args);
    match feed {
        Some(feed) => feed.add_inputs(&mut args),
        None => chapters_input(ask, &mut args),
    }

    let mut chains = Vec::new();
    let mut output = Vec::new();
    if let (Some(encoder), Some(size)) = (encoder, ask.new_size()) {
        let rate = ask.rate();
        let mut video =
            encoder.output_args(settings.video.quality, (size.width, size.height), rate);
        let made = feed.and_then(Feed::picture_chain);
        let (from, mut chain) =
            made.unwrap_or_else(|| ("0:V:0".to_owned(), picture_chain(ask, size)));
        // There is one filter per stream, and this encoder has one of its own.
        if let Some(at) = video.iter().position(|arg| arg == "-vf") {
            let filter: Vec<String> = video.drain(at..(at + 2).min(video.len())).collect();
            chain = format!("{chain},{}", filter[1..].join(","));
        }
        // Every picture has the time that the filter gave it.
        if let Some(at) = video.iter().position(|arg| arg == "-fps_mode")
            && let Some(mode) = video.get_mut(at + 1)
        {
            "passthrough".clone_into(mode);
        }
        chains.push(format!("[{from}]{chain}[v]"));
        add(&mut output, "-map [v]");
        output.extend(video.into_iter().map(OsString::from));
        // Otherwise times are rounded to the rate of the pictures.
        add(&mut output, "-enc_time_base:v 1:90000");
    }
    let format = sound_format(&extension_of(to));
    let rate = match encoder {
        Some(_) => settings
            .sound
            .rate
            .map(|rate| settings.sound.codec.rate(rate)),
        None => settings.sound.rate.map(|rate| format.rate(rate)),
    };
    let is_opus = match encoder {
        Some(_) => settings.sound.codec == AudioCodec::Opus,
        None => matches!(format, AudioFileFormat::Ogg | AudioFileFormat::Opus),
    };
    for (n, KeptSound { stream, .. }) in ask.sounds.iter().enumerate() {
        let input = feed.and_then(|feed| feed.sound_input(*stream));
        let own = feed.and_then(|feed| feed.sound_format(*stream));
        let made = input.is_some().then(|| made_format(own, is_opus));
        let block = if encoder.is_some() { 1024 } else { 4096 };
        let chain = sound_chain(ask, rate, block, made);
        let from = input.unwrap_or_else(|| format!("0:a:{stream}"));
        chains.push(format!("[{from}]{chain}[a{n}]"));
        add(&mut output, &format!("-map [a{n}]"));
    }
    args.push("-filter_complex".into());
    args.push(chains.join(";").into());
    args.extend(output);
    add_names(ask, tags, &mut args);
    add_cover(ask, &mut args);
    if !ask.sounds.is_empty() {
        args.extend(sound_args(
            &settings.sound,
            encoder.is_none().then_some(format),
            pcm,
        ));
    }
    add(&mut args, "-max_muxing_queue_size 4096");
    match encoder {
        Some(encoder) => add(&mut args, container(to, Some(encoder.codec))),
        None => args.extend(format.container_args().iter().map(OsString::from)),
    }
    args.push(input(to));
    args
}

/// Which pictures of a file are kept, on the grid of its rate.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kept {
    rate: FrameRate,
    /// The number of the first one.
    first: u64,
    count: u64,
}

impl Kept {
    fn of(ask: &WriteAsk) -> Self {
        let rate = ask.rate();
        let tolerance = Duration::from_micros(TOLERANCE.into());
        // A time in milliseconds is that of the picture that begins within it.
        let first = rate.index_at(ask.origin() + tolerance);
        let end = ask.range().end.saturating_sub(tolerance);
        let mut last = rate.index_at(end);
        if rate.time_of(last) >= end {
            last = last.saturating_sub(1);
        }
        Self {
            rate,
            first,
            count: last.saturating_sub(first) + 1,
        }
    }

    /// The filter that lets only these through. Its places of `fps` are those of the player, so that the same
    /// pictures are seen.
    fn chain(self, ask: &WriteAsk) -> String {
        let at = self.rate.time_of(self.first);
        let floor = i64::try_from(at.as_micros()).unwrap_or(i64::MAX) - i64::from(TOLERANCE / 2);
        // Where the source stood still at the end there are no more pictures, but the last one is still on.
        let hold = match ask.file_end {
            Some(_) => "tpad=stop=-1:stop_mode=clone,",
            None => "",
        };
        format!(
            "settb=AVTB,setpts='max(PTS-{TOLERANCE},{floor})',\
             fps={}:start_time={}:round=up,{hold}trim=end_frame={}",
            self.rate,
            seconds(at),
            self.count
        )
    }
}

/// Gives pictures with the times of the old file those of the new one.
fn new_times(ask: &WriteAsk) -> String {
    let start = ask.range().start.as_micros();
    format!("settb=AVTB,setpts='max(PTS-{start},0)'")
}

/// The size, and the colors as the encoders are told that they are.
fn picture_format(size: CanvasSize) -> String {
    format!(
        "scale={}:{}:out_color_matrix=bt709:out_range=tv,format=nv12",
        size.width, size.height
    )
}

/// The pictures of the range.
fn picture_chain(ask: &WriteAsk, size: CanvasSize) -> String {
    let (kept, times) = (Kept::of(ask).chain(ask), new_times(ask));
    format!("{kept},{times},{}", picture_format(size))
}

/// What a sound that is made here is brought back to: what it is in the file.
fn made_format(own: Option<SoundFormat>, is_opus: bool) -> SoundFormat {
    let own = own.unwrap_or(SoundFormat {
        rate: SOUND_RATE,
        channels: 2,
    });
    SoundFormat {
        // Opus does not know most others, and it would be converted twice.
        rate: if is_opus { SOUND_RATE } else { own.rate },
        ..own
    }
}

/// A sound of the range, with what is missing in it silent. One that is `made` here has the times of the new file, and
/// only what is kept.
fn sound_chain(
    ask: &WriteAsk,
    rate: Option<SampleRate>,
    block: u32,
    made: Option<SoundFormat>,
) -> String {
    let Range { start, end } = ask.range();
    let origin = ask.sound_origin();
    let own = made.map(|made| made.rate).filter(|own| *own != SOUND_RATE);
    let rate = rate.map(SampleRate::hertz).or(own);
    let rate = rate.map(|rate| format!(",aresample={rate}"));
    let single = match made {
        Some(SoundFormat { channels: 1, .. }) => ",pan=mono|c0=c0",
        _ => "",
    };
    let is_late = !(origin - start).is_zero();
    let late = seconds(origin - start);
    let cut = match made.is_some() {
        true if is_late => format!("asetpts=PTS-{late}/TB,"),
        true => String::new(),
        false => format!(
            "{2}atrim=start={0}:end={1},asetpts=PTS-{0}/TB,",
            seconds(origin),
            seconds(end),
            on_time(&ask.file),
        ),
    };
    let back = match is_late {
        true => format!(",asetpts=PTS+{late}/TB"),
        false => String::new(),
    };
    format!(
        "{cut}aresample=async=1:min_hard_comp=0.01:first_pts=0{}{single},{}{back}",
        rate.unwrap_or_default(),
        even_blocks(block),
    )
}

/// `format` for a file with only sound.
fn sound_args(
    settings: &SoundSettings,
    format: Option<AudioFileFormat>,
    pcm: Option<&str>,
) -> Vec<OsString> {
    let is_flac = match format {
        Some(format) => format == AudioFileFormat::Flac,
        None => settings.codec == AudioCodec::Flac,
    };
    let args = match (pcm, settings.depth) {
        (Some(pcm), _) => vec!["-c:a".to_owned(), pcm.to_owned()],
        // The encoder takes what comes, with 24 bits at most.
        (None, None) if is_flac => vec!["-c:a".to_owned(), "flac".to_owned()],
        (None, depth) => {
            let depth = depth.unwrap_or(BitDepth::Bits24);
            match format {
                Some(format) => format.codec_args(settings.bitrate, depth),
                None => settings.codec.args(settings.bitrate, depth),
            }
        }
    };
    args.into_iter().map(OsString::from).collect()
}

#[cfg(test)]
mod tests;
