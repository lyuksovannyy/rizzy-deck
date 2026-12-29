//! Reading files with ffmpeg: its command lines, its processes, and what it says about a file.
//!
//! # Times
//!
//! - Matroska rounds to milliseconds, so in a file with 60 pictures a second the second one is at 17 ms and
//!   not at 16.7 ms. Without [`TOLERANCE`], it would miss its turn: instead of the pictures 0, 1, 2, 3, 4, 5
//!   one would see 0, 0, 2, 3, 3, 5.
//! - The filter `fps` puts a picture in the first place that is not earlier (`round=up`), where it stays until
//!   the next one. That is the picture that was seen at that time. `tpad` repeats the last picture of the
//!   file once, as there would be none at all for a time behind it.
//! - Seeking never uses the exact seeking of ffmpeg. For pictures, that would leave out the one that is still
//!   on at the time asked for. For sounds, it cuts at the wrong place in a file that does not begin at zero:
//!   it adds the start of the file to the time. Instead everything from the key frame on is decoded, and the
//!   filters `fps` and `aresample` drop what is too early. The latter leaves up to a millisecond as it is.
//! - MPEG-TS and MPEG-PS have no list of their key frames. There ffmpeg goes to about the time asked for, wherever
//!   that is, and the first picture that comes out is a later one. So [`FfmpegMedia::before_key`] looks for a key
//!   frame first, further and further back.
//! - Files of others may begin at any time ([`Part::origin`](super::Part::origin)). `-itsoffset` takes that away from
//!   all their timestamps right after they are read, but not from the time to go to.

use super::gif;
use super::media::{
    About, AboutSound, Halt, KeyAsk, Media, PictureAsk, PictureInfo, PictureStream, Probe,
    SoundAsk, SoundStream, Stopper,
};
use super::sound::{SOUND_RATE, frame_at};
use crate::compositor::BufferPool;
use crate::error::RecorderError;
use crate::ffmpeg::{Ffmpeg, last_words, names_in, without_names};
use crate::pacing::FrameRate;
use crate::scene::CanvasSize;
use bytes::Bytes;
use deck_core::media::{PixelFormat, VideoFrame};
use deck_process::Tree;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::fs::{File, Metadata};
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

/// How much later than its turn a picture may be, in microseconds.
pub(super) const TOLERANCE: u32 = 1000;
/// How many threads decode a video. By default ffmpeg takes one per core, each of which needs a picture before
/// the first one comes out. On 16 cores, going to a time took 230 ms instead of 310 ms with four, which still
/// decode 3440x1440 five times as fast as it is played.
const THREADS: &str = "4";
/// How long looking into a file may take.
const PROBE_LIMIT: Duration = Duration::from_secs(20);
/// The same for a file that was cut off, all of which has to be read.
const SCAN_LIMIT: Duration = Duration::from_secs(60);
/// From this distance on, small pictures are looked up one by one. For closer ones every key frame of the
/// file is decoded, of which the recorder makes one every two seconds. In a file of 20 minutes, ten pictures
/// took 1.8 s instead of 35 s.
const SEEK_FROM: Duration = Duration::from_secs(5);
/// ffmpeg goes back by 3/23 s from the time it is asked for, in case pictures are not in order, and so misses
/// a key frame at that very time.
const LOOK_LATER: Duration = Duration::from_millis(140);
/// How many small pictures one process looks up.
const BATCH: usize = 10;
/// Decoders of compressed sound need some of it before the first sample is right: their blocks overlap, and some
/// remember more than that.
pub(super) const WARM_UP: Duration = Duration::from_secs(1);
/// How far before a time a key frame is looked for in a file without a list of them. If there is none in the last
/// of these, the file is read from its start.
const KEYS_WITHIN: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(15),
    Duration::from_secs(90),
];
/// How long that may take each time. It reads no more than that part of the file, without decoding it.
const KEYS_LIMIT: Duration = Duration::from_secs(10);
/// How much further back than it is to be sure of something in such a file: a second of a film and more is stored
/// before the sound that belongs to it, and the other way round.
pub(super) const ROUGHLY: Duration = Duration::from_secs(2);
/// What a file may be and may open. It is a film or a sound itself, and no list of other files or of addresses under
/// the name of one: ffmpeg would follow it. The formats are those of what the recorder writes and of all types in
/// `deck_media::kind`.
const MAY_OPEN: [&str; 4] = [
    "-protocol_whitelist",
    "file,pipe",
    "-format_whitelist",
    "mov,matroska,avi,flv,asf,ogg,mpegts,mpeg,mpegvideo,mp3,aac,flac,wav,w64,aiff,gif",
];
/// How an error calls what was being done. It is logged, and nobody else has to know what somebody watches.
pub(super) const READING: &str = "reading the file";
/// The first picture and the start of a file are the same moment, unless they are this far apart. Then something is
/// heard first, or there are pictures that are not meant to be seen.
const TOGETHER: Duration = Duration::from_millis(500);
/// Sound that begins this late has a gap at its start, and does not count from another time.
const LATE_START: Duration = Duration::from_millis(100);
/// The lines of ffmpeg's messages that are kept.
const WORDS: usize = 20;

/// Reads files with ffmpeg, one process per stream. Clones share what is known about files.
///
/// Decoding is done by the processor unless [`PictureAsk::use_hardware`] is set. If the hardware fails before
/// the first picture, the processor does it with as many threads as it likes.
#[derive(Clone)]
pub struct FfmpegMedia {
    ffmpeg: Ffmpeg,
    known: Arc<Mutex<HashMap<PathBuf, Known>>>,
    hardware_fails: Arc<AtomicBool>,
}

/// What changes when a file does.
type Stamp = (u64, Option<SystemTime>);

/// What was found out about a file.
#[derive(Clone)]
struct Known {
    stamp: Stamp,
    probe: Probe,
}

impl fmt::Debug for FfmpegMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FfmpegMedia")
            .field("ffmpeg", &self.ffmpeg)
            .finish_non_exhaustive()
    }
}

impl FfmpegMedia {
    /// With this program.
    pub fn new(ffmpeg: Ffmpeg) -> Self {
        Self {
            ffmpeg,
            known: Arc::default(),
            hardware_fails: Arc::default(),
        }
    }

    /// The program.
    pub fn ffmpeg(&self) -> &Ffmpeg {
        &self.ffmpeg
    }

    fn start(&self, args: Vec<OsString>) -> Result<Running, RecorderError> {
        let mut command = self.ffmpeg.command();
        command.arg("-nostdin").args(args);
        Running::start(&mut command, READING.to_owned())
    }

    /// What is in a file, from memory if it has not changed.
    fn know(&self, file: &Path, stop: &StopSwitch) -> Result<Probe, RecorderError> {
        let data = about_regular(file).map_err(RecorderError::io(READING))?;
        let stamp = (data.len(), data.modified().ok());
        if let Some(known) = self.known.lock().get(file)
            && known.stamp == stamp
        {
            return Ok(known.probe.clone());
        }
        let probe = self.look_into(file, stop)?;
        let known = Known {
            stamp,
            probe: probe.clone(),
        };
        self.known.lock().insert(file.to_owned(), known);
        Ok(probe)
    }

    /// Whether ffmpeg only roughly goes to a time in this file. What the recorder writes is not like that, so a file
    /// that nobody has looked into counts as a good one.
    fn is_rough(&self, file: &Path) -> bool {
        self.known
            .lock()
            .get(file)
            .is_some_and(|it| it.probe.about.is_rough)
    }

    /// The timestamp to go to, so that the picture of this time comes out. `None` to read from the start.
    fn before_key(&self, ask: &PictureAsk, at: Duration) -> Option<Duration> {
        if at <= ask.file_start {
            return None;
        }
        let to = at + ask.origin;
        if !self.is_rough(&ask.file) {
            return Some(to);
        }
        for within in KEYS_WITHIN {
            if at <= ask.file_start + within {
                break;
            }
            let args = packet_args(&ask.file, to - within, to);
            let found = (self.ffmpeg).ask("looking for a key frame", args, KEYS_LIMIT, |_| {});
            let packets = found.inspect_err(|error| log::debug!("{error}")).ok()?;
            if let Some(key) = last_key(&packets.stdout, to) {
                // Not every picture has a timestamp of its own in such a file. After some of them ffmpeg knows better.
                return Some(key.saturating_sub(ROUGHLY));
            }
        }
        None
    }

    fn look_into(&self, file: &Path, stop: &StopSwitch) -> Result<Probe, RecorderError> {
        let what = READING.to_owned();
        let ask = |args, limit| {
            if stop.is_off() {
                return Err(RecorderError::Closed);
            }
            let watch = |tree: &Arc<Tree>| stop.watch(tree);
            let found = self.ffmpeg.ask(&what, args, limit, watch);
            match stop.is_off() {
                true => Err(RecorderError::Closed),
                false => found,
            }
        };
        let found = ask(probe_args(file), PROBE_LIMIT)?;
        let Some(said) = Said::of(&found.stderr) else {
            return Err(RecorderError::Ffmpeg {
                what,
                message: found.message(),
            });
        };
        // Otherwise it is one that belongs to a sound, such as its cover.
        let picture = first_picture(&found.stdout).filter(|_| said.has_video);
        if said.has_video && picture.is_none() {
            return Err(match missing_decoder(&found.stderr) {
                Some(codec) => RecorderError::NoDecoder(codec),
                None => RecorderError::Ffmpeg {
                    what,
                    message: found.message(),
                },
            });
        }
        let mut damage = None;
        let is_guessed = found.stderr.contains("Estimating duration from bitrate");
        let end = match said.end.filter(|_| !is_guessed) {
            Some(end) => Some(end),
            None => match ask(scan_args(file), SCAN_LIMIT) {
                Ok(packets) => {
                    let mut lines = packets.stderr.lines();
                    let line = lines.find(|line| is_about_reading(line));
                    damage = line.map(|line| without_place(line).to_owned());
                    last_packet(&packets.stdout)
                }
                Err(RecorderError::Closed) => return Err(RecorderError::Closed),
                Err(error) => {
                    log::debug!("the end is not known: {error}");
                    None
                }
            }
            .or(said.end),
        };
        if said.about.is_gif {
            let gif = gif::look(file, end)?;
            let mut about = said.about;
            about.is_see_through = gif.is_see_through;
            return Ok(Probe {
                picture: picture.map(|picture| PictureInfo {
                    fps: gif.rate,
                    ..picture
                }),
                sounds: 0,
                start: Duration::ZERO,
                end: Some(gif.end),
                damage: damage.or(gif.damage),
                about,
            });
        }
        let probe = Probe {
            picture,
            sounds: said.about.sounds.len(),
            start: start_of(said.start, picture.and(first_time(&found.stderr))),
            end,
            damage,
            about: said.about,
        };
        Ok(probe)
    }
}

impl Media for FfmpegMedia {
    fn probe(&self, file: &Path, halt: &Halt) -> Result<Probe, RecorderError> {
        let stop = StopSwitch::default();
        halt.watch(stop.stopper());
        self.know(file, &stop)
    }

    fn pictures(&self, ask: &PictureAsk) -> Result<Box<dyn PictureStream>, RecorderError> {
        // How many come before the file begins.
        let mut black = 0;
        let first = ask.rate.nearest(ask.at);
        let time_of = |index| ask.rate.time_of(first + index);
        while time_of(black) + Duration::from_millis(1) < ask.file_start {
            black += 1;
        }
        let is_hardware = ask.use_hardware && !self.hardware_fails.load(Ordering::Relaxed);
        let from = self.before_key(ask, time_of(black));
        let args = picture_args(ask, time_of(black), from, is_hardware);
        let running = self.start(args)?;
        let stop = StopSwitch::default();
        stop.watch(&running.tree);
        Ok(Box::new(FfmpegPictures {
            running,
            frames: Frames::new(ask.size),
            retry: is_hardware.then(|| (self.clone(), ask.clone(), from)),
            stop,
            first,
            rate: ask.rate,
            black,
            next: 0,
        }))
    }

    fn key_pictures(&self, ask: &KeyAsk) -> Result<Box<dyn PictureStream>, RecorderError> {
        Ok(Box::new(FfmpegKeys {
            media: self.clone(),
            ask: ask.clone(),
            is_counted: ask.every < SEEK_FROM,
            count: None,
            running: None,
            frames: Frames::new(ask.size),
            stop: StopSwitch::default(),
            next: 0,
        }))
    }

    fn sounds(&self, ask: &SoundAsk) -> Result<Box<dyn SoundStream>, RecorderError> {
        if ask.sounds.is_empty() {
            return Err(RecorderError::NothingToPlay);
        }
        let is_rough = ask.sounds.iter().any(|sound| self.is_rough(&sound.file));
        let warm_up = WARM_UP + if is_rough { ROUGHLY } else { Duration::ZERO };
        let running = self.start(sound_args(ask, warm_up, true))?;
        Ok(Box::new(FfmpegSounds::new(running)))
    }
}

/// What the system says about a file, unless it is a pipe or a device, which may never end.
pub(super) fn about_regular(file: &Path) -> std::io::Result<Metadata> {
    let about = file.metadata()?;
    match about.is_file() {
        true => Ok(about),
        false => Err(std::io::Error::other("it is not a regular file")),
    }
}

/// `file:` keeps a name with a colon from being taken for an address.
pub(super) fn input(file: &Path) -> OsString {
    let mut name = OsString::from("file:");
    name.push(file);
    name
}

pub(super) fn seconds(time: Duration) -> String {
    format!("{}.{:06}", time.as_secs(), time.subsec_micros())
}

fn strings<const N: usize>(args: [&str; N]) -> impl Iterator<Item = OsString> {
    args.map(OsString::from).into_iter()
}

/// Goes to this timestamp, or to what comes before it.
pub(super) fn go_to(timestamp: Duration) -> impl Iterator<Item = OsString> {
    let args = strings(["-noaccurate_seek", "-seek_timestamp", "1", "-ss"]);
    args.chain([seconds(timestamp).into()])
}

/// The format of a file whose name ffmpeg might take for a pattern. With the ending of a picture, "a%03d.jpg" means all
/// of "a001.jpg", "a002.jpg" and so on to it, whatever is in the file of that name.
fn format_of(file: &Path) -> Option<&'static str> {
    if !file.as_os_str().as_encoded_bytes().contains(&b'%') {
        return None;
    }
    about_regular(file).ok()?;
    let mut head = Vec::new();
    let start = File::open(file).ok()?.take(12);
    { start }.read_to_end(&mut head).ok()?;
    Some(match head[..] {
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "mov",
        [0x1a, 0x45, 0xdf, 0xa3, ..] => "matroska",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'V', b'I', ..] => "avi",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', ..] => "wav",
        [b'F', b'O', b'R', b'M', ..] => "aiff",
        [b'O', b'g', b'g', b'S', ..] => "ogg",
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [b'F', b'L', b'V', ..] => "flv",
        [0x30, 0x26, 0xb2, 0x75, ..] => "asf",
        [0, 0, 1, 0xba, ..] => "mpeg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [0x47, ..] => "mpegts",
        [b'I', b'D', b'3', ..] => "mp3",
        _ => return None,
    })
}

/// Opens a file whose timestamps count from `origin`.
pub(super) fn open_args(file: &Path, origin: Duration) -> impl Iterator<Item = OsString> {
    let offset =
        (!origin.is_zero()).then(|| ["-itsoffset".into(), format!("-{}", seconds(origin))]);
    let offset = offset.into_iter().flatten().map(OsString::from);
    let format = format_of(file).map(|format| ["-f", format]);
    let format = format.into_iter().flatten().map(OsString::from);
    let how = strings(MAY_OPEN).chain(offset).chain(format);
    how.chain(["-i".into(), input(file)])
}

/// The pictures from `at` on. `from` is the timestamp to begin reading at.
fn picture_args(
    ask: &PictureAsk,
    at: Duration,
    from: Option<Duration>,
    is_hardware: bool,
) -> Vec<OsString> {
    let mut args = Vec::new();
    if is_hardware {
        args.extend(strings(["-hwaccel", "auto"]));
    } else if !ask.use_hardware {
        args.extend(strings(["-threads", THREADS]));
    }
    args.extend(from.into_iter().flat_map(go_to));
    args.push("-copyts".into());
    args.extend(open_args(&ask.file, ask.origin));
    // Those before the time asked for go into its place, and the last of them wins. A little earlier than
    // that, as ffmpeg rounds the time to the other side.
    let floor = i64::try_from(at.as_micros()).unwrap_or(i64::MAX) - i64::from(TOLERANCE / 2);
    let (at, rate) = (seconds(at), ask.rate);
    let CanvasSize { width, height } = ask.size;
    let filter = format!(
        "settb=AVTB,setpts='max(PTS-{TOLERANCE},{floor})',\
         tpad=stop=1:stop_mode=clone,fps={rate}:start_time={at}:round=up,\
         scale={width}:{height}:out_color_matrix=bt709:out_range=tv,format=nv12"
    );
    args.extend(strings(["-map", "0:V:0", "-an", "-sn", "-vf", &filter]));
    args.extend(strings(["-f", "rawvideo", "pipe:1"]));
    args
}

/// Every so often a small picture out of all key frames.
fn key_args(ask: &KeyAsk) -> Vec<OsString> {
    let mut args: Vec<_> = strings(["-skip_frame", "nokey", "-copyts"]).collect();
    args.extend(open_args(&ask.file, ask.origin));
    let CanvasSize { width, height } = ask.size;
    let filter = format!(
        "settb=AVTB,setpts=PTS-{TOLERANCE},fps=1/{}:start_time=0:round=up,\
         scale={width}:{height}:out_color_matrix=bt709:out_range=tv,format=nv12",
        seconds(ask.every)
    );
    args.extend(strings(["-map", "0:V:0", "-an", "-sn", "-vf", &filter]));
    args.extend(strings(["-f", "rawvideo", "pipe:1"]));
    args
}

/// The first key frame that is found for each of these times. In a file that is `is_rough` one from before it, as the
/// next one may be far away or missing.
fn lookup_args(ask: &KeyAsk, times: &[Duration], is_rough: bool) -> Vec<OsString> {
    let mut args = Vec::new();
    let mut filter = String::new();
    let CanvasSize { width, height } = ask.size;
    for (n, at) in times.iter().enumerate() {
        args.extend(strings(["-skip_frame", "nokey", "-threads", "1"]));
        if *at > ask.file_start {
            let at = match is_rough {
                true => at.saturating_sub(ROUGHLY),
                false => *at + LOOK_LATER,
            };
            args.extend(go_to(at + ask.origin));
        }
        args.extend(open_args(&ask.file, ask.origin));
        filter += &format!(
            "[{n}:V:0]trim=end_frame=1,setpts={n}/TB,\
             scale={width}:{height}:out_color_matrix=bt709:out_range=tv,format=nv12[v{n}];"
        );
    }
    for n in 0..times.len() {
        filter += &format!("[v{n}]");
    }
    filter += &format!("concat=n={}:v=1:a=0[o]", times.len());
    args.extend(strings(["-filter_complex", &filter, "-map", "[o]"]));
    args.extend(strings([
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "pipe:1",
    ]));
    args
}

/// The filter for a sound whose times are too late. An encoder for MP3 puts some silence before the sound, which
/// ffmpeg leaves out, but it goes on counting from its start: 1105 samples with LAME, the one it uses itself.
pub(super) fn on_time(file: &Path) -> &'static str {
    let is_mp3 = file
        .extension()
        .is_some_and(|own| own.eq_ignore_ascii_case("mp3"));
    if is_mp3 {
        "asetpts=PTS-1105/SR/TB,"
    } else {
        ""
    }
}

/// Reads from `warm_up` before the time on. If `goes_on`, there is silence after the end of each. Otherwise the first of
/// them that ends ends all.
pub(super) fn sound_args(ask: &SoundAsk, warm_up: Duration, goes_on: bool) -> Vec<OsString> {
    let (begin, pad) = (
        ask.at.saturating_sub(warm_up),
        if goes_on { ",apad" } else { "" },
    );
    let mut args: Vec<OsString> = Vec::new();
    let mut filter = String::new();
    let first = frame_at(ask.at);
    for (n, sound) in ask.sounds.iter().enumerate() {
        if begin > sound.file_start {
            args.extend(go_to(begin + sound.origin));
        }
        args.push("-vn".into());
        args.extend(open_args(&sound.file, sound.origin));
        // What is before the first sample is dropped, and what is missing there is silent. The rate changes before
        // that: a single `aresample` drops the wrong number of samples if it changes the rate as well, and 44.1 kHz
        // came too early after every seek.
        filter += &format!(
            "[{n}:a:{}]{}aresample=48000,aresample=async=1:first_pts={first},\
             aformat=sample_fmts=flt:channel_layouts=stereo{pad}[a{n}];",
            sound.stream,
            on_time(&sound.file),
        );
    }
    args.push("-copyts".into());
    let count = ask.sounds.len();
    for n in 0..count {
        filter += &format!("[a{n}]");
    }
    filter += &match count {
        1 => "anull[o]".to_owned(),
        _ => format!("amerge=inputs={count}[o]"),
    };
    args.extend(strings(["-filter_complex", &filter, "-map", "[o]"]));
    args.extend(strings(["-f", "f32le", "pipe:1"]));
    args
}

/// Has the header of the file and the time of its first picture on stderr, and the size and time base of that on stdout.
/// Without a video there is nothing to write, which ffmpeg calls an error, and it must not take the sounds instead: it
/// would decode them to their end.
fn probe_args(file: &Path) -> Vec<OsString> {
    let args = strings(["-nostdin", "-loglevel", "info", "-copyts"]);
    let mut args: Vec<_> = args.chain(open_args(file, Duration::ZERO)).collect();
    args.extend(strings(["-map", "0:V:0?", "-an", "-sn", "-dn"]));
    args.extend(strings(["-frames:v", "1", "-vf", "showinfo"]));
    args.extend(strings(["-c:v", "rawvideo", "-f", "framecrc", "pipe:1"]));
    args
}

/// Lists the packets of the video between two timestamps, without decoding them.
fn packet_args(file: &Path, from: Duration, to: Duration) -> Vec<OsString> {
    let mut args: Vec<OsString> = go_to(from).chain(["-copyts".into()]).collect();
    args.extend(open_args(file, Duration::ZERO));
    args.extend(strings(["-map", "0:V:0", "-c", "copy", "-to"]));
    args.push(seconds(to).into());
    args.extend(strings(["-f", "framecrc", "pipe:1"]));
    args
}

/// Lists every packet of a file without decoding it.
fn scan_args(file: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = strings(["-nostdin"]).collect();
    args.extend(open_args(file, Duration::ZERO));
    args.extend(strings(["-map", "0:V?", "-map", "0:a?", "-c", "copy"]));
    args.extend(strings(["-copyts", "-f", "framecrc", "pipe:1"]));
    args
}

/// What ffmpeg prints about a file it can open.
#[derive(Debug, Default, PartialEq)]
struct Said {
    has_video: bool,
    start: Duration,
    end: Option<Duration>,
    about: About,
}

/// What the lines are about that follow one with "Metadata:".
#[derive(Clone, Copy, PartialEq)]
enum Of {
    File,
    /// The last sound.
    Sound,
    Other,
}

impl Said {
    fn of(text: &str) -> Option<Self> {
        let mut lines = text.lines().map(str::trim);
        let first = lines.find(|line| line.starts_with("Input #0,"))?;
        // Behind it is the name of the file, which may say anything.
        let format = first.split_once(", from '").map_or(first, |(it, _)| it);
        // Matroska files say when they end, others how long they are.
        let says_end = format.contains("matroska");
        let mut said = Self {
            about: About {
                is_rough: format.contains("mpeg"),
                is_gif: format == "Input #0, gif",
                ..About::default()
            },
            ..Self::default()
        };
        let mut of = Of::File;
        // Some formats have the title of a song at its sound.
        let mut song = About::default();
        for line in lines {
            if line.starts_with("Output #0") || line.starts_with("Stream mapping") {
                break;
            }
            if let Some(line) = line.strip_prefix("Duration: ") {
                let mut parts = line.split(", ");
                let length = parts.next().and_then(clock);
                let start = parts.find_map(|part| part.strip_prefix("start: "));
                let start = start.and_then(|start| start.parse::<f64>().ok());
                let start = Duration::try_from_secs_f64(start.unwrap_or(0.0));
                said.start = start.unwrap_or_default();
                let start = said.start;
                said.end = length.map(|length| if says_end { length } else { start + length });
                of = Of::Other;
            } else if let Some(line) = line.strip_prefix("Stream #0:") {
                of = Of::Other;
                if let Some((place, _)) = line.split_once(": Audio: ") {
                    said.about.sounds.push(AboutSound {
                        title: None,
                        language: language(place),
                        is_default: line.contains("(default)"),
                    });
                    of = Of::Sound;
                } else if line.contains(": Video: ") && !line.contains("(attached pic)") {
                    let is_hdr = line.contains("smpte2084") || line.contains("arib-std-b67");
                    said.about.is_hdr |= !said.has_video && is_hdr;
                    said.has_video = true;
                } else {
                    said.about.has_cover |= line.contains(": Video: ");
                    said.about.has_subtitles |= line.contains(": Subtitle: ");
                }
            } else if ["Chapter", "Program ", "Stream group"]
                .iter()
                .any(|start| line.starts_with(start))
            {
                said.about.has_chapters |= line.starts_with("Chapter");
                of = Of::Other;
            } else if let Some((name, value)) = line.split_once(": ") {
                let (about, sound) = match of {
                    Of::File => (&mut said.about, None),
                    Of::Sound if said.about.sounds.len() == 1 => {
                        (&mut song, said.about.sounds.last_mut())
                    }
                    Of::Sound => {
                        if let Some(sound) = said.about.sounds.last_mut()
                            && name.trim().eq_ignore_ascii_case("title")
                        {
                            sound.title = words(value);
                        }
                        continue;
                    }
                    Of::Other => continue,
                };
                let place = match name.trim().to_ascii_lowercase().as_str() {
                    "title" => &mut about.title,
                    "artist" => &mut about.artist,
                    "album" => &mut about.album,
                    _ => continue,
                };
                *place = words(value);
                if let Some(sound) = sound {
                    sound.title.clone_from(&song.title);
                }
            }
        }
        if !said.has_video {
            let About {
                title,
                artist,
                album,
                ..
            } = song;
            let about = &mut said.about;
            about.title = about.title.take().or(title);
            about.artist = about.artist.take().or(artist);
            about.album = about.album.take().or(album);
        }
        Some(said)
    }
}

/// What somebody has written into a file, unless it is nothing or far too much.
fn words(text: &str) -> Option<String> {
    const MOST: usize = 200;
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(MOST).collect())
}

/// The language of a stream such as `1[0x2](eng)`.
fn language(place: &str) -> Option<String> {
    let (_, name) = place.split_once('(')?;
    let name = name.split(')').next()?;
    (name != "und").then(|| words(name)).flatten()
}

/// The codec that this ffmpeg cannot read, as different versions say it.
pub(super) fn missing_decoder(text: &str) -> Option<String> {
    let after = |start| text.split_once(start).map(|(_, rest)| rest);
    let new = after("no decoder found for: ").and_then(|rest| rest.lines().next());
    let old = after("Decoder (codec ").and_then(|rest| Some(rest.split_once(") not found")?.0));
    words(new.or(old)?)
}

/// The time of the first picture, from what the filter `showinfo` prints.
fn first_time(text: &str) -> Option<Duration> {
    let line = text
        .lines()
        .find(|line| line.contains("showinfo") && line.contains("] n:   0 "))?;
    let time = line.split_once("pts_time:")?.1.split_whitespace().next()?;
    Duration::try_from_secs_f64(time.parse().ok()?).ok()
}

/// The first timestamp of a file, by what its header says and by the time of its first picture.
fn start_of(header: Duration, picture: Option<Duration>) -> Duration {
    match picture {
        Some(picture) if picture.abs_diff(header) < TOGETHER => picture,
        None if header < LATE_START => Duration::ZERO,
        _ => header,
    }
}

/// How a sound is in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SoundFormat {
    /// Samples per second.
    pub rate: u32,
    /// One or two. More count as two.
    pub channels: u32,
}

impl SoundFormat {
    /// Those of all sounds of a file, from what ffmpeg prints about it.
    pub fn all(text: &str) -> Vec<Self> {
        let lines = text.lines().map(str::trim);
        let lines = lines.take_while(|line| !line.starts_with("Output #0"));
        let sounds = lines.filter_map(|line| {
            let line = line.strip_prefix("Stream #0:")?;
            Some(line.split_once(": Audio: ")?.1)
        });
        let read = |sound: &str| {
            let mut parts = sound.split(", ");
            let rate = parts.find_map(|part| part.strip_suffix(" Hz")?.parse().ok());
            let channels = match parts.next() {
                Some("mono" | "1 channels") => 1,
                _ => 2,
            };
            Self {
                // One that is not said stays at the rate that everything here has.
                rate: rate.unwrap_or(SOUND_RATE),
                channels,
            }
        };
        sounds.map(read).collect()
    }
}

/// A time such as `01:02:03.45`.
fn clock(text: &str) -> Option<Duration> {
    let mut parts = text.splitn(3, ':');
    let mut next = || parts.next()?.trim().parse::<f64>().ok();
    let (hours, minutes, seconds) = (next()?, next()?, next()?);
    Duration::try_from_secs_f64(hours * 3600.0 + minutes * 60.0 + seconds).ok()
}

/// The numbers of a line such as `#tb 0: 1/60`.
fn numbers(text: &str, name: &str, between: char) -> Option<(u32, u32)> {
    let line = text.lines().find_map(|line| line.strip_prefix(name))?;
    let (a, b) = line.trim().split_once(between)?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn first_picture(text: &str) -> Option<PictureInfo> {
    let (width, height) = numbers(text, "#dimensions 0: ", 'x')?;
    // Uncompressed pictures count time in pictures. If ffmpeg does not know how many there are, this is
    // the time base of the file, such as 1/1000.
    let rate = numbers(text, "#tb 0: ", '/').and_then(|(num, den)| FrameRate::new(den, num));
    let (width, height) = with_square_pixels(width, height, numbers(text, "#sar 0: ", '/'));
    (width > 0 && height > 0).then_some(PictureInfo {
        width,
        height,
        fps: rate.filter(|rate| rate.as_f64() <= 480.0),
    })
}

/// The size at which pictures are shown whose pixels are not square, without losing any of them.
fn with_square_pixels(width: u32, height: u32, shape: Option<(u32, u32)>) -> (u32, u32) {
    /// A shape that is further from a square is a mistake.
    const MOST: f64 = 4.0;
    let Some((across, down)) = shape.filter(|(across, down)| *across > 0 && *down > 0) else {
        return (width, height);
    };
    let ratio = f64::from(across) / f64::from(down);
    let longer = |side: u32, by: f64| (f64::from(side) * by).round() as u32;
    if !(1.0 / MOST..=MOST).contains(&ratio) {
        (width, height)
    } else if ratio >= 1.0 {
        (longer(width, ratio), height)
    } else {
        (width, longer(height, 1.0 / ratio))
    }
}

/// The packets in a list of `stream, dts, pts, duration, size, checksum`: each with its stream, those three times in
/// seconds, and whether it is a key frame.
fn packets(text: &str) -> impl Iterator<Item = (u32, [f64; 3], bool)> {
    let mut bases: HashMap<u32, f64> = HashMap::new();
    text.lines().filter_map(move |line| {
        if let Some(base) = line.strip_prefix("#tb ") {
            let (stream, base) = base.split_once(": ")?;
            let (num, den) = base.split_once('/')?;
            let (num, den): (u32, u32) = (num.parse().ok()?, den.parse().ok()?);
            let base = f64::from(num) / f64::from(den.max(1));
            bases.insert(stream.parse().ok()?, base);
            return None;
        }
        if line.starts_with('#') {
            return None;
        }
        let mut parts = line.split(',').map(str::trim);
        let stream = parts.next()?.parse().ok()?;
        let base = *bases.get(&stream)?;
        let mut time = || Some(parts.next()?.parse::<i64>().ok()? as f64 * base);
        let times = [time()?, time()?, time()?];
        // Flags are only there if they are something else than that of a key frame alone.
        let flags = parts.find_map(|part| part.strip_prefix("F=0x"));
        let flags = flags.map_or(Some(1), |flags| u32::from_str_radix(flags, 16).ok());
        Some((stream, times, flags.is_some_and(|flags| flags & 1 == 1)))
    })
}

/// The end of the last packet in such a list.
fn last_packet(text: &str) -> Option<Duration> {
    let ends = packets(text)
        .filter_map(|(_, [_, pts, length], _)| Duration::try_from_secs_f64(pts + length).ok());
    ends.max()
}

/// When the last key frame is stored that is shown at this time or before.
fn last_key(text: &str, at: Duration) -> Option<Duration> {
    let keys = packets(text)
        .filter(|(_, [_, pts, _], is_key)| *is_key && *pts <= at.as_secs_f64() + 0.001);
    let (_, [dts, ..], _) = keys.last()?;
    Duration::try_from_secs_f64(dts).ok()
}

/// Lets go of a stream from another thread, whichever process it has at the moment.
#[derive(Clone, Default)]
pub(super) struct StopSwitch(Arc<Mutex<(bool, Option<Arc<Tree>>)>>);

impl StopSwitch {
    /// This is the process to stop from now on.
    pub(super) fn watch(&self, tree: &Arc<Tree>) {
        let mut state = self.0.lock();
        if state.0 {
            tree.kill();
        }
        state.1 = Some(tree.clone());
    }

    fn is_off(&self) -> bool {
        self.0.lock().0
    }

    pub(super) fn stopper(&self) -> Stopper {
        let this = self.clone();
        Stopper::new(move || {
            let mut state = this.0.lock();
            state.0 = true;
            if let Some(tree) = &state.1 {
                tree.kill();
            }
        })
    }
}

/// What an ffmpeg gets from its standard input.
pub(super) enum Input {
    Nothing,
    Text(String),
    /// Whatever is written into [`Running::pipe`].
    Pipe,
}

/// An ffmpeg that writes to a pipe. It ends when this is dropped.
pub(super) struct Running {
    child: Child,
    pub(super) tree: Arc<Tree>,
    pub(super) out: Option<ChildStdout>,
    pub(super) pipe: Option<ChildStdin>,
    words: Arc<Mutex<VecDeque<String>>>,
    /// The first line about something that could not be read, see [`is_about_reading`].
    complaint: Arc<Mutex<Option<String>>>,
    listener: Option<JoinHandle<()>>,
    what: String,
    /// The files it was told of. It says their names in its messages, which are logged.
    names: Vec<String>,
}

impl Running {
    pub(super) fn start(command: &mut Command, what: String) -> Result<Self, RecorderError> {
        Self::start_with(command, what, Input::Nothing)
    }

    /// The same, with something for its standard input.
    pub(super) fn start_with(
        command: &mut Command,
        what: String,
        input: Input,
    ) -> Result<Self, RecorderError> {
        command.stdin(match input {
            Input::Text(_) | Input::Pipe => Stdio::piped(),
            Input::Nothing => Stdio::null(),
        });
        let mut running = Self::start_as_it_is(command, what)?;
        if let Input::Text(input) = input
            && let Some(mut pipe) = running.pipe.take()
        {
            // It may be more than the pipe holds, and ffmpeg may stop reading because of an error that it is
            // about to report.
            let write = move || drop(pipe.write_all(input.as_bytes()));
            let thread = std::thread::Builder::new().name("deck-ffmpeg-input".into());
            if let Err(error) = thread.spawn(write) {
                log::warn!("nobody writes to ffmpeg: {error}");
            }
        }
        Ok(running)
    }

    /// The same with the standard input that the command has.
    pub(super) fn start_as_it_is(
        command: &mut Command,
        what: String,
    ) -> Result<Self, RecorderError> {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let names = names_in(command);
        let started = deck_process::spawn(command);
        let (mut child, tree) = started.map_err(RecorderError::io(format!("{what}: ffmpeg")))?;
        let pipe = child.stdin.take();
        #[cfg(target_os = "linux")]
        if let Some(pipe) = &pipe {
            // As for the other direction below.
            let _ = rustix::pipe::fcntl_setpipe_size(pipe, 1 << 20);
        }
        let out = child.stdout.take();
        #[cfg(target_os = "linux")]
        if let Some(out) = &out {
            // The usual 64 KiB mean 40 changes between the processes for every picture.
            let _ = rustix::pipe::fcntl_setpipe_size(out, 1 << 20);
        }
        let words = Arc::<Mutex<VecDeque<String>>>::default();
        let complaint = Arc::<Mutex<Option<String>>>::default();
        let listener = child.stderr.take().and_then(|pipe| {
            let (words, complaint) = (words.clone(), complaint.clone());
            let listen = move || {
                let mut pipe = BufReader::new(pipe);
                let mut line = Vec::new();
                while pipe.read_until(b'\n', &mut line).is_ok_and(|len| len > 0) {
                    let said = String::from_utf8_lossy(&line).into_owned();
                    if is_about_reading(&said) {
                        complaint
                            .lock()
                            .get_or_insert_with(|| without_place(&said).to_owned());
                    }
                    let mut words = words.lock();
                    if words.len() == WORDS {
                        words.pop_front();
                    }
                    words.push_back(said);
                    line.clear();
                }
            };
            let thread = std::thread::Builder::new().name("deck-ffmpeg-words".into());
            thread
                .spawn(listen)
                .inspect_err(|error| log::warn!("nobody listens to ffmpeg: {error}"))
                .ok()
        });
        Ok(Self {
            child,
            tree: Arc::new(tree),
            out,
            pipe,
            words,
            complaint,
            listener,
            what,
            names,
        })
    }

    /// Fills all of it, or returns how much there was before the end.
    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, RecorderError> {
        let mut len = 0;
        while let Some(out) = &mut self.out
            && len < bytes.len()
        {
            match out.read(&mut bytes[len..]) {
                Ok(0) => break,
                Ok(more) => len += more,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(RecorderError::io(self.what.clone())(error)),
            }
        }
        Ok(len)
    }

    /// Why it ended, if it did not end well.
    pub(super) fn failure(&mut self) -> Option<RecorderError> {
        let status = self.tree.reap(&mut self.child);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        if status.is_ok_and(|status| status.success()) {
            return None;
        }
        Some(RecorderError::Ffmpeg {
            what: self.what.clone(),
            message: {
                let words = self.words.lock();
                let words = words.iter().map(|line| without_names(line, &self.names));
                // Before the end of it is cut off, which may be in the middle of a name.
                last_words(words.collect::<Vec<_>>().iter().map(String::as_str))
            },
        })
    }
}

impl Running {
    /// What it could not read, once [`Self::failure`] has said that it ended well. ffmpeg leaves out what is
    /// damaged, takes an error of the disk for the end of the file, and calls both a success.
    pub(super) fn complaint(&self) -> Option<String> {
        let complaint = self.complaint.lock().clone();
        complaint.map(|line| without_names(&line, &self.names))
    }
}

/// Whether a line that ffmpeg prints as an error is about the file it reads, and not about the one it writes or
/// about an encoder. What is not known counts as the former: it is what a recording is not given up for.
pub(super) fn is_about_reading(line: &str) -> bool {
    /// The names of whoever says it. A demuxer has all names of its format, such as `matroska,webm`.
    const WRITERS: &[&str] = &[
        "matroska",
        "mp4",
        "swscaler",
        "libx264",
        "libx265",
        "libsvtav1",
        "libmp3lame",
        "libvorbis",
        "libopus",
        "AVHWDeviceContext",
        "AVHWFramesContext",
    ];
    const WRITER_STARTS: &[&str] = &["out#", "vost#", "aost#", "enc:", "Parsed_", "fc#"];
    const WRITER_ENDS: &[&str] = &["_nvenc", "_vaapi", "_qsv", "_amf", "_videotoolbox"];
    // These print by themselves, whatever ffmpeg is told.
    const OTHERS: &[&str] = &["x265 [", "Svt", "libva", "Last message repeated"];
    let line = line.trim();
    if line.is_empty() || OTHERS.iter().any(|start| line.starts_with(start)) {
        return false;
    }
    let Some((name, _)) = line.strip_prefix('[').and_then(|own| own.split_once(" @ ")) else {
        return true;
    };
    !(WRITERS.contains(&name)
        || WRITER_STARTS.iter().any(|start| name.starts_with(start))
        || WRITER_ENDS.iter().any(|end| name.ends_with(end)))
}

/// A line without who said it, such as `[matroska,webm @ 0x55b9a2ae9b00]`.
fn without_place(line: &str) -> &str {
    let mut line = line.trim();
    while let Some((_, rest)) = line
        .strip_prefix('[')
        .and_then(|own| own.split_once("] "))
        .filter(|(name, _)| name.contains(" @ "))
    {
        line = rest.trim();
    }
    line
}

impl Drop for Running {
    fn drop(&mut self) {
        self.pipe = None;
        self.tree.kill();
        if let Err(error) = self.tree.reap(&mut self.child) {
            log::warn!("an ffmpeg did not end: {error}");
        }
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

/// Cuts what comes out of ffmpeg into pictures.
pub(super) struct Frames {
    size: CanvasSize,
    pool: BufferPool,
    last: Option<Bytes>,
}

impl Frames {
    pub(super) fn new(size: CanvasSize) -> Self {
        Self {
            size,
            pool: BufferPool::default(),
            last: None,
        }
    }

    fn frame(&self, data: Bytes, at: Duration) -> Result<VideoFrame, RecorderError> {
        let CanvasSize { width, height } = self.size;
        Ok(VideoFrame::packed(
            width,
            height,
            PixelFormat::Nv12,
            data,
            at,
        )?)
    }

    /// The next one, or `None` at the end. One like that before shares its memory, by which the player knows
    /// that nothing has to be drawn: a screen often stands still.
    pub(super) fn next(
        &mut self,
        running: &mut Running,
        at: Duration,
    ) -> Result<Option<VideoFrame>, RecorderError> {
        let len = PixelFormat::Nv12.buffer_len(
            self.size.width,
            self.size.height,
            PixelFormat::Nv12.min_stride(self.size.width),
        )?;
        let mut data = self.pool.take();
        data.resize(len, 0);
        if running.read(&mut data)? < len {
            return Ok(None);
        }
        let same = self.last.as_ref().filter(|last| last[..] == data[..]);
        let data = match same {
            Some(last) => last.clone(),
            None => self.pool.share(data),
        };
        self.last = Some(data.clone());
        self.frame(data, at).map(Some)
    }

    fn black(&mut self, at: Duration) -> Result<VideoFrame, RecorderError> {
        let data = match &self.last {
            Some(data) => data.clone(),
            None => {
                let CanvasSize { width, height } = self.size;
                let stride = PixelFormat::Nv12.min_stride(width);
                let mut data = vec![16; stride * height as usize];
                data.resize(PixelFormat::Nv12.buffer_len(width, height, stride)?, 128);
                self.last.insert(data.into()).clone()
            }
        };
        self.frame(data, at)
    }
}

struct FfmpegPictures {
    running: Running,
    frames: Frames,
    /// What to ask again without the graphics card, until there was a picture.
    retry: Option<(FfmpegMedia, PictureAsk, Option<Duration>)>,
    stop: StopSwitch,
    /// The number of the first picture, counted from the start of the take.
    first: u64,
    rate: FrameRate,
    /// How many come before the file begins.
    black: u64,
    next: u64,
}

impl PictureStream for FfmpegPictures {
    fn next(&mut self) -> Result<Option<VideoFrame>, RecorderError> {
        let at = self.rate.time_of(self.first + self.next);
        if self.next < self.black {
            self.next += 1;
            return self.frames.black(at).map(Some);
        }
        loop {
            let found = self.frames.next(&mut self.running, at)?;
            if found.is_some() {
                self.next += 1;
                self.retry = None;
                return Ok(found);
            }
            if self.stop.is_off() {
                return Ok(None);
            }
            let failure = self.running.failure();
            let is_first = self.next == self.black;
            if let Some((media, ask, from)) = self.retry.take()
                && is_first
            {
                log::info!("decoding without the graphics card: {failure:?}");
                media.hardware_fails.store(true, Ordering::Relaxed);
                let args = picture_args(&ask, at, from, false);
                self.running = media.start(args)?;
                self.stop.watch(&self.running.tree);
                continue;
            }
            return match failure {
                // What is damaged at the end was seen up to there.
                Some(error) if !is_first => {
                    log::warn!("{error}");
                    Ok(None)
                }
                Some(error) => Err(error),
                None if is_first => Err(RecorderError::Ffmpeg {
                    what: self.running.what.clone(),
                    message: "there are no pictures in it".to_owned(),
                }),
                None => Ok(None),
            };
        }
    }

    fn stopper(&self) -> Stopper {
        self.stop.stopper()
    }
}

struct FfmpegKeys {
    media: FfmpegMedia,
    ask: KeyAsk,
    /// Whether `count` is known. The file may have to be read for it, so that can be stopped as well.
    is_counted: bool,
    /// How many there are, if they are looked up one by one.
    count: Option<usize>,
    running: Option<Running>,
    frames: Frames,
    stop: StopSwitch,
    next: usize,
}

impl FfmpegKeys {
    fn time_of(&self, index: usize) -> Duration {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        self.ask.every.saturating_mul(index)
    }

    fn count(&mut self) -> Result<(), RecorderError> {
        let end = self.media.know(&self.ask.file, &self.stop)?.end;
        self.count = end.map(|end| {
            let end = end.saturating_sub(self.ask.origin);
            let every = self.ask.every.as_nanos().max(1);
            usize::try_from(end.as_nanos().div_ceil(every)).unwrap_or(usize::MAX)
        });
        self.is_counted = true;
        Ok(())
    }

    fn start(&mut self) -> Result<(), RecorderError> {
        let args = match self.count {
            None => key_args(&self.ask),
            Some(count) => {
                let times = self.next..count.min(self.next + BATCH);
                let times: Vec<_> = times.map(|index| self.time_of(index)).collect();
                lookup_args(&self.ask, &times, self.media.is_rough(&self.ask.file))
            }
        };
        let running = self.media.start(args)?;
        self.stop.watch(&running.tree);
        self.running = Some(running);
        Ok(())
    }
}

impl PictureStream for FfmpegKeys {
    fn next(&mut self) -> Result<Option<VideoFrame>, RecorderError> {
        if !self.is_counted {
            self.count()?;
        }
        if self.stop.is_off() || self.count.is_some_and(|count| self.next >= count) {
            return Ok(None);
        }
        let at = self.time_of(self.next);
        if self.running.is_none() {
            self.start()?;
        }
        let Some(running) = &mut self.running else {
            return Ok(None);
        };
        // The file begins later: ffmpeg fills that with its first picture.
        let is_early = at + Duration::from_millis(1) < self.ask.file_start;
        let mut found = self.frames.next(running, at)?;
        if found.is_none() {
            if self.stop.is_off() {
                return Ok(None);
            }
            if let Some(error) = running.failure() {
                if self.next == 0 {
                    return Err(error);
                }
                log::warn!("{error}");
            }
            // A part of the file is damaged. The others stay at their places.
            if self.count.is_some() && self.frames.last.is_some() {
                found = Some(self.frames.black(at)?);
            }
        }
        self.next += 1;
        if self.count.is_some() && self.next.is_multiple_of(BATCH) {
            self.running = None;
        }
        if is_early && found.is_some() {
            return Frames::new(self.ask.size).black(at).map(Some);
        }
        Ok(found)
    }

    fn stopper(&self) -> Stopper {
        self.stop.stopper()
    }
}

pub(super) struct FfmpegSounds {
    running: Running,
    stop: StopSwitch,
    bytes: Vec<u8>,
}

impl FfmpegSounds {
    /// What comes out of an ffmpeg with [`sound_args`].
    pub(super) fn new(running: Running) -> Self {
        let stop = StopSwitch::default();
        stop.watch(&running.tree);
        Self {
            running,
            stop,
            bytes: Vec::new(),
        }
    }

    pub(super) fn tree(&self) -> Arc<Tree> {
        self.running.tree.clone()
    }

    /// Ends it, and says what it could not read so far.
    pub(super) fn finish(mut self) -> Option<String> {
        self.running.tree.kill();
        // Why it ended is known, but only then everything that it said was heard.
        let _ = self.running.failure();
        self.running.complaint()
    }

    /// [`SoundStream::read`].
    pub(super) fn fill(&mut self, out: &mut [f32]) -> Result<(), RecorderError> {
        if self.fill_to_end(out)? < out.len() {
            // It never ends by itself.
            return Err(RecorderError::Ffmpeg {
                what: self.running.what.clone(),
                message: "it ended too early".to_owned(),
            });
        }
        Ok(())
    }

    /// The same for one that does end, and says how many samples there were. The rest is silent.
    pub(super) fn fill_to_end(&mut self, out: &mut [f32]) -> Result<usize, RecorderError> {
        self.bytes.resize(size_of_val(out), 0);
        let len = self.running.read(&mut self.bytes)?;
        if len < self.bytes.len() {
            if self.stop.is_off() {
                return Err(RecorderError::Closed);
            }
            if let Some(error) = self.running.failure() {
                return Err(error);
            }
            self.bytes[len..].fill(0);
        }
        for (sample, bytes) in out.iter_mut().zip(self.bytes.as_chunks::<4>().0) {
            *sample = f32::from_le_bytes(*bytes);
        }
        Ok(len / size_of::<f32>())
    }
}

impl SoundStream for FfmpegSounds {
    fn read(&mut self, out: &mut [f32]) -> Result<(), RecorderError> {
        self.fill(out)
    }

    fn stopper(&self) -> Stopper {
        self.stop.stopper()
    }
}

#[cfg(test)]
mod tests;
