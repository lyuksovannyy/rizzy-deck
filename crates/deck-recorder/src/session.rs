//! A recording, or the replay buffer, while it runs.
//!
//! Both work the same way and differ only in where the encoders put their output: into files or into
//! [`Ring`]s. A session has a [`Timeline`] that all of its tracks share. The program track gets the
//! frames of [`Program`]; every single picture source has a thread that samples it at a constant
//! frame rate; and one thread cuts the sound for all tracks out of the sample grids of the sources.
//! Everything is taken by its time, so all tracks agree to the frame and the sample, and a source
//! that is late, pauses or ends is black or silent for exactly that time.

use crate::audio::{Limiter, SpeechLog, Stereo};
use crate::compositor::{BufferPool, Compositor, Purpose, bgra_to_nv12};
use crate::disk;
use crate::early::EarlySound;
use crate::encoder::{
    AudioFileFormat, Backend, BitDepth, Encoder, EncoderCatalog, Room, SampleRate, VideoCodec,
};
use crate::error::RecorderError;
use crate::events::{Events, RecorderEvent, TrackHealth, TrackState};
use crate::ffmpeg::Ffmpeg;
use crate::hub::{AUDIO_DELAY, AudioSource, CATCH_UP, SourceHub, VIDEO_DELAY, VideoSource};
use crate::manifest::{
    Activity, CallInfo, Manifest, ManifestTrack, Mark, ProgramFile, Roster, TrackKind, TrackSource,
    chapters, merge_marks, rate_of,
};
use crate::mkv::RawVideo;
use crate::naming::{date, ensure_id_folder, sanitize, unix_ms};
use crate::pacing::FrameRate;
use crate::pipeline::{AudioPart, SOUND_DELAY, file_argument};
use crate::program::{Format, FormatLock, Program, ProgramFrame};
use crate::rates::{Counts, FrameReport, Judge, Shortfall};
use crate::ring::{Held, Keep, Ring, Storage};
use crate::scene::CanvasSize;
use crate::settings::{Container, RecorderSettings};
use crate::setup::{AudioTrackSpec, IsoMedia, IsoSource, RecorderMode};
use crate::still::Compared;
use crate::timeline::{SAMPLE_RATE, Timeline, sample_at};
use crate::track::{Before, Target, Track, TrackVideo, black};
use bytes::Bytes;
use deck_core::color::Rgb;
use deck_core::media::{MediaClock, PixelFormat, SourceId, VideoFrame};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Sources get this long to deliver something before a session starts without them.
const WARM_UP: Duration = Duration::from_millis(1500);
/// The sound of a picture source is kept back this long for its first picture, whose size the
/// encoder has to know. Then it is recorded by itself until there is one; see `early.rs`.
const WAIT_FOR_SIZE: Duration = Duration::from_secs(4);
/// A source that gets this much larger, in pixels, is recorded into a new file.
const GROWTH: f64 = 1.2;
/// That is, once it has kept its new size for this long: windows are dragged, and streams grow in
/// steps.
const SETTLED: Duration = Duration::from_secs(1);
/// Files one source can be spread over because of its size.
const MAX_SIZES: usize = 6;
/// Never go back further than the sources remember.
const MAX_BACKLOG: u64 = 11 * SAMPLE_RATE as u64;
/// Samples handled at once: a fifth of a second.
const BLOCK: u64 = SAMPLE_RATE as u64 / 5;
/// Replays begin at the key frame before, so this much more than their length is kept.
const REPLAY_SLACK: Duration = Duration::from_secs(4);
/// The name of the program file without extension.
pub(crate) const PROGRAM_STEM: &str = "program";
/// The name of the file with all voices, as the call recorder calls it.
pub(crate) const VOICES_STEM: &str = "all audio";

/// Where a session puts its output.
pub(crate) enum Destination {
    /// Files in this folder.
    Folder(PathBuf),
    /// Buffers of this length, in memory or below this folder.
    Rings {
        length: Keep,
        folder: Option<PathBuf>,
    },
}

/// What a session is made of.
pub(crate) struct SessionPlan {
    pub destination: Destination,
    pub settings: RecorderSettings,
    /// The format for sound that is encoded once more later.
    pub lossless: AudioFileFormat,
    pub catalog: EncoderCatalog,
    pub hub: SourceHub,
    pub events: Events,
    /// Whether to record the program.
    pub program: bool,
    pub audio: Vec<AudioTrackSpec>,
    pub sources: Vec<IsoSource>,
    /// The call it begins in.
    pub call: Option<CallInfo>,
    /// Whether more may come later, so that it can start without any.
    pub expects_sources: bool,
    /// The frame rate of the scene, or of the videos of split mode.
    pub rate: FrameRate,
    /// Whether every source is recorded by itself, without a scene.
    pub mode: RecorderMode,
}

impl SessionPlan {
    /// The frame rate of a single source that has none of its own.
    fn source_rate(&self) -> FrameRate {
        match self.mode {
            RecorderMode::Standard => self.settings.source_rate(self.rate),
            RecorderMode::Split => self.rate,
        }
    }

    /// How many encoders the graphics card takes for the videos it begins with. Takes a moment if
    /// there are many. Two work with every driver there is.
    fn room(&self) -> usize {
        let videos = self.videos();
        let size = CanvasSize::FULL_HD;
        let settings = &self.settings;
        let picked =
            (self.catalog).pick(settings.codec, settings.encoder, (size.width, size.height));
        match picked.ok().and_then(|list| list.into_iter().next()) {
            Some(first) if videos > 2 => self.catalog.room(&first, videos),
            _ => videos,
        }
    }

    /// The videos it begins with.
    fn videos(&self) -> usize {
        let videos = self
            .sources
            .iter()
            .filter(|source| source.kind().is_video());
        videos.count() + usize::from(self.program)
    }
}

struct MixInput {
    spec: AudioTrackSpec,
    source: Arc<AudioSource>,
}

/// A track with everything the manifest says about it.
struct Entry {
    id: String,
    /// What it records, for a single source.
    iso: Option<IsoSource>,
    /// The time in the session at which another entry took over, or, only in buffers, its source was
    /// taken out of the setup. In a buffer it stays for as long as a replay can reach back.
    removed: Mutex<Option<Duration>>,
    /// `None` for the program and the mix of all voices.
    kind: Option<TrackKind>,
    label: String,
    user_id: Option<String>,
    source: Option<TrackSource>,
    /// The name of the file relative to the folder, without extension.
    stem: PathBuf,
    /// The names of its audio streams.
    streams: Vec<String>,
    /// `None` until its size is known, or there is enough sound to start without.
    track: Mutex<Option<Track>>,
    ring: Mutex<Option<Arc<Ring>>>,
    /// The size of its pictures; `None` as long as it has none.
    size: Mutex<Option<CanvasSize>>,
    /// When there was a picture or sound, in milliseconds.
    seen: Mutex<Vec<(u64, u64)>>,
    speech: Mutex<SpeechLog>,
    /// Where its pictures or its sound come from, for a single source.
    picture: Option<Weak<VideoSource>>,
    sound: Option<Weak<AudioSource>>,
    /// Why it could not be started.
    problem: Mutex<Option<String>>,
    frames: Frames,
    /// How many replays are being saved that wait for its present, so that no picture is left out.
    awaited: AtomicUsize,
}

/// What was counted of the pictures of an entry.
#[derive(Default)]
struct Frames {
    /// The frames per second it should have, times a thousand.
    wanted: AtomicU64,
    composed: AtomicU64,
    skipped: AtomicU64,
    repeated: AtomicU64,
    judge: Mutex<Judge>,
    misses: Mutex<Misses>,
}

impl Frames {
    fn add(&self, repeated: bool) {
        self.composed.fetch_add(1, Ordering::Relaxed);
        self.repeated
            .fetch_add(u64::from(repeated), Ordering::Relaxed);
    }
}

/// Which failures to meet the frame rate have been reported.
#[derive(Debug, Default)]
struct Misses {
    /// What it is now, and since when.
    now: Option<(Shortfall, Duration)>,
    told: Vec<Shortfall>,
}

impl Misses {
    /// A moment in which another program takes everything is not worth a message.
    const PATIENCE: Duration = Duration::from_secs(3);

    /// Whether this is to be reported now.
    fn see(&mut self, shortfall: Option<Shortfall>, at: Duration) -> Option<Shortfall> {
        let reason = shortfall.filter(|reason| reason.loses_frames());
        let since = match (self.now, reason) {
            (_, None) => {
                self.now = None;
                return None;
            }
            (Some((before, since)), Some(reason)) if before == reason => since,
            (_, Some(reason)) => self.now.insert((reason, at)).1,
        };
        let reason = reason.filter(|reason| {
            at.saturating_sub(since) >= Self::PATIENCE && !self.told.contains(reason)
        })?;
        self.told.push(reason);
        Some(reason)
    }
}

/// Interruptions shorter than this are not worth a mark.
const JOIN_MS: u64 = 500;

impl Entry {
    /// One without a source. The parts that differ are to be filled in.
    fn new(stem: PathBuf, label: &str, streams: Vec<String>) -> Self {
        Self {
            id: stem.to_string_lossy().replace('\\', "/"),
            iso: None,
            removed: Mutex::default(),
            kind: None,
            label: label.to_owned(),
            user_id: None,
            source: None,
            stem,
            streams,
            track: Mutex::default(),
            ring: Mutex::default(),
            size: Mutex::default(),
            seen: Mutex::default(),
            speech: Mutex::default(),
            picture: None,
            sound: None,
            problem: Mutex::default(),
            frames: Frames::default(),
            awaited: AtomicUsize::new(0),
        }
    }

    /// Notes what its frames are doing, some times a second.
    fn look(&self, at: Duration) {
        let count = |of: &AtomicU64| of.load(Ordering::Relaxed);
        let counts = match &*self.track.lock() {
            Some(track) if track.encoder().is_some() => Counts {
                composed: count(&self.frames.composed),
                skipped: count(&self.frames.skipped),
                repeated: count(&self.frames.repeated),
                dropped: track.dropped(),
                encoded: track.taken(),
                unchanged: track.unchanged(),
            },
            _ => return,
        };
        self.frames.judge.lock().look(at, counts);
    }

    /// How its frames are doing; `None` if it has no pictures. `program` is the rate of the sources
    /// of the program.
    fn frames(&self, program: Option<f64>) -> Option<FrameReport> {
        (*self.size.lock())?;
        let source = match &self.picture {
            Some(picture) => picture.upgrade().and_then(|source| source.status().fps),
            None => program,
        };
        let wanted = self.frames.wanted.load(Ordering::Relaxed) as f64 / 1000.0;
        Some(self.frames.judge.lock().report(wanted, source))
    }

    /// How it is doing, and what is wrong with it.
    fn health(&self) -> (TrackHealth, Option<String>) {
        let has_track = {
            let track = self.track.lock();
            let problem = track.as_ref().and_then(Track::problem).map(str::to_owned);
            if let Some(problem) = problem.or_else(|| self.problem.lock().clone()) {
                return (TrackHealth::Failed, Some(problem));
            }
            track.is_some()
        };
        let (live, error) = if let Some(picture) = &self.picture {
            let status = picture.upgrade().map(|source| source.status());
            status.map_or((false, None), |status| (status.live, status.error))
        } else if let Some(sound) = &self.sound {
            let health = sound.upgrade().map(|source| source.health());
            health.unwrap_or_default()
        } else {
            // The program and the mix are always there.
            (true, None)
        };
        let was_there = match &self.picture {
            Some(_) => has_track,
            None => !self.seen.lock().is_empty(),
        };
        let health = match (live, was_there) {
            (true, _) => TrackHealth::Recording,
            (false, true) => TrackHealth::Interrupted,
            (false, false) => TrackHealth::Waiting,
        };
        (health, error.map(|error| error.to_string()))
    }

    /// How its pictures are encoded.
    fn codec(&self) -> Option<VideoCodec> {
        Some(self.track.lock().as_ref()?.encoder()?.codec)
    }

    /// Whether it has only sound up to now, but is there for pictures.
    fn awaits_picture(&self) -> bool {
        self.picture.is_some() && self.size.lock().is_none()
    }

    /// Whether pictures that are the same as the one before are left out, if the encoder can do that.
    fn skips_unchanged(&self) -> bool {
        self.iso.as_ref().is_some_and(|iso| iso.skips_unchanged)
    }

    fn is_removed(&self) -> bool {
        self.removed.lock().is_some()
    }

    /// What it turned out to be: a picture source without a picture is only its sound.
    fn kind_recorded(&self) -> Option<TrackKind> {
        match self.kind {
            Some(kind) if kind.is_video() && self.size.lock().is_none() => {
                Some(TrackKind::StreamAudio)
            }
            kind => kind,
        }
    }

    /// Completes its output without holding up anybody.
    fn close(&self) {
        let Some(mut track) = self.track.lock().take() else {
            return;
        };
        let finish = move || {
            if let Err(reason) = track.close().finish() {
                log::warn!("closing a replay track: {reason}");
            }
        };
        let thread = thread::Builder::new().name("deck-ffmpeg-end".into());
        if let Err(error) = thread.spawn(finish) {
            log::warn!("cannot start a thread: {error}");
        }
    }

    /// For how long it had pictures or sound that were recorded.
    fn recorded(&self, elapsed: Duration) -> Duration {
        if self.kind.is_none() {
            // The program and the mix are always there.
            return elapsed;
        }
        let seen = self.seen.lock();
        Duration::from_millis(seen.iter().map(|(start, end)| end - start).sum())
    }

    fn note(&self, start_ms: u64, end_ms: u64) {
        let has_failed = |track: &Track| track.problem().is_some();
        if self.track.lock().as_ref().is_some_and(has_failed) {
            return;
        }
        let mut seen = self.seen.lock();
        match seen.last_mut() {
            Some(last) if start_ms <= last.1 + JOIN_MS => last.1 = last.1.max(end_ms),
            _ => seen.push((start_ms, end_ms)),
        }
    }

    fn activity(&self, kind: TrackKind) -> Activity {
        Activity {
            kind,
            user_id: self.user_id.clone(),
            label: self.label.clone(),
            spans: match kind.is_voice() {
                true => self.speech.lock().speech(),
                false => self.seen.lock().clone(),
            },
        }
    }
}

enum Inputs {
    /// Everything that is part of the program.
    Mix,
    /// One track of the program by its source.
    Separate(SourceId),
    /// Everybody who speaks.
    Voices,
    Fixed(Vec<Arc<AudioSource>>),
}

/// Sound on its way into one audio stream.
struct Feed {
    entry: Arc<Entry>,
    stream: usize,
    inputs: Inputs,
    limiter: Limiter,
    /// The next sample of the recording to be written.
    position: u64,
}

/// What the threads of a session share.
struct Core {
    plan: SessionPlan,
    /// The call it is about, which may have begun after it.
    call: Mutex<Option<CallInfo>>,
    timeline: Mutex<Timeline>,
    entries: Mutex<Vec<Arc<Entry>>>,
    feeds: Mutex<Vec<Feed>>,
    mix: Mutex<Vec<MixInput>>,
    /// With the ids of their entries.
    voices: Mutex<Vec<(String, Arc<AudioSource>)>>,
    /// Threads that read back sound from before the first picture. They end when the video file has
    /// taken all of it.
    early: Mutex<Vec<JoinHandle<()>>>,
    marks: Mutex<Vec<Mark>>,
    /// What the graphics card can still do for it.
    room: Mutex<Room>,
    program_done: AtomicBool,
    /// The names already used for files.
    names: Mutex<HashSet<PathBuf>>,
}

/// A running recording or replay buffer.
pub(crate) struct Session {
    core: Arc<Core>,
    created_ms: u64,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// Size and pace of the program must not change while it is recorded.
    lock: Mutex<Option<FormatLock>>,
}

/// How a session is doing.
#[derive(Debug, Default)]
pub(crate) struct Stats {
    pub elapsed: Duration,
    pub bytes: u64,
    pub dropped: u64,
    pub speed: Option<f32>,
    pub encoder: Option<String>,
    pub marks: usize,
    /// The shortest of the buffers.
    pub buffered: Duration,
}

/// Files that are complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saved {
    pub folder: PathBuf,
    pub program: Option<PathBuf>,
    /// Files the program goes on in.
    pub more_files: Vec<PathBuf>,
}

/// One of the files of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    /// Relative to the folder.
    file: PathBuf,
    /// When it takes over from the one before, in milliseconds of the session. It is black and
    /// silent until then.
    from_ms: u64,
    /// How long after the start of the manifest the file itself begins, in milliseconds.
    starts_ms: u64,
}

impl Core {
    fn ffmpeg(&self) -> &Ffmpeg {
        self.plan.catalog.ffmpeg()
    }

    fn elapsed(&self) -> Duration {
        self.timeline.lock().elapsed(MediaClock::now())
    }

    /// A file name that no other track has.
    fn unique(&self, stem: PathBuf) -> PathBuf {
        let mut names = self.names.lock();
        let mut candidate = stem.clone();
        let mut n = 1;
        // Not case sensitive, like the file systems of Windows and macOS.
        while !names.insert(candidate.to_string_lossy().to_lowercase().into()) {
            n += 1;
            let name = stem.file_name().unwrap_or_default().to_string_lossy();
            candidate = stem.with_file_name(format!("{name} {n}"));
        }
        candidate
    }

    /// Starts the encoder of an entry. `at` is the time in the session. If the entry has recorded
    /// sound without pictures up to now, that becomes the beginning of the new one.
    fn start_track(
        self: &Arc<Self>,
        entry: &Arc<Entry>,
        video: Option<(CanvasSize, FrameRate)>,
        at: Duration,
    ) -> Result<(), RecorderError> {
        let settings = &self.plan.settings;
        let is_video = video.is_some();
        let is_waiting = !is_video && entry.awaits_picture();
        let size = video.map(|(size, _)| size.even());
        let video = match video {
            Some((size, rate)) => {
                let size = size.even();
                let raw = RawVideo {
                    width: size.width,
                    height: size.height,
                    rate,
                };
                let encoders = self.plan.catalog.pick(
                    settings.codec,
                    settings.encoder,
                    (size.width, size.height),
                )?;
                let encoders = self.within_limits(encoders, &entry.label);
                let wanted = (rate.as_f64() * 1000.0) as u64;
                entry.frames.wanted.store(wanted, Ordering::Relaxed);
                Some(TrackVideo {
                    raw,
                    encoders: encoders.into(),
                    quality: settings.quality,
                    share: self.plan.videos().max(1) as u64,
                    skipping: entry.skips_unchanged().then(|| self.plan.catalog.clone()),
                })
            }
            None => None,
        };
        let mut new_ring = None;
        let target = match &self.plan.destination {
            Destination::Folder(folder) => {
                let path = |extension: &str| {
                    let mut name = folder.join(&entry.stem).into_os_string();
                    name.push(".");
                    name.push(extension);
                    PathBuf::from(name)
                };
                let target = if is_video {
                    Target::Matroska(path("mkv"))
                } else {
                    let format = match is_waiting {
                        true => self.plan.lossless,
                        false => settings.audio_files,
                    };
                    Target::AudioFile(path(format.extension()), format)
                };
                let (Target::Matroska(file) | Target::AudioFile(file, _)) = &target else {
                    return Err(RecorderError::NothingToRecord);
                };
                if let Some(parent) = file.parent() {
                    fs::create_dir_all(parent).map_err(RecorderError::io(format!(
                        "cannot create {}",
                        parent.display()
                    )))?;
                }
                target
            }
            Destination::Rings { length, folder } => {
                let storage = match folder {
                    Some(folder) => {
                        Storage::Folder(folder.join(crate::scene::ItemId::unique().as_str()))
                    }
                    None => Storage::Memory,
                };
                let ring = Ring::new(length.clone(), is_video, storage)
                    .map_err(RecorderError::io("cannot create the replay buffer"))?;
                let ring = Arc::new(ring);
                new_ring = Some(ring.clone());
                Target::Ring(ring)
            }
        };
        let (codec_args, rate) = match (&self.plan.destination, is_video) {
            (_, true) => settings.video_sound(),
            // It becomes part of a video, or gets the format that is set when the recording ends.
            (Destination::Folder(_), false) if is_waiting => waiting_sound(self.plan.lossless),
            (Destination::Folder(_), false) => settings.file_sound(),
            // Encoded once more when it is saved, to begin at exactly the right sample, and only
            // then in the format that is set. It has to be as exact as that.
            (Destination::Rings { .. }, false) => {
                let depth = match is_waiting {
                    true => BitDepth::Bits24,
                    false => settings.audio_file_bits,
                };
                (
                    buffer_args(self.plan.lossless, depth),
                    SampleRate::default(),
                )
            }
        };
        let has_early = is_video && entry.track.lock().is_some();
        let old_ring = entry.ring.lock().clone().filter(|_| has_early);
        // In a buffer, the new track goes as far back as a replay of now would.
        let from_ms = match &self.plan.destination {
            Destination::Rings { length, .. } => old_ring
                .as_ref()
                .and_then(|ring| ring.start_ms())
                .map(|start| {
                    Ring::cutoff_ms(at.as_millis() as u64, length.length()).max(Ring::key_ms(start))
                }),
            Destination::Folder(_) => None,
        };
        // A few seconds are enough to never let the encoder wait.
        let (early_tx, early_rx) = flume::bounded(4);
        let track = Track::start(
            entry.stem.display().to_string(),
            self.ffmpeg().clone(),
            self.plan.events.clone(),
            target,
            video,
            AudioPart {
                titles: entry.streams.clone(),
                codec_args,
                rate,
            },
            at,
            Before {
                from: from_ms.map(Duration::from_millis),
                sound: has_early.then_some(early_rx),
            },
        )?;
        let early = {
            let mut current = entry.track.lock();
            *entry.size.lock() = size;
            if new_ring.is_some() {
                *entry.ring.lock() = new_ring;
            }
            current.replace(track)
        };
        if let Some(early) = early {
            let core = self.clone();
            let name = entry.stem.display().to_string();
            let run = move || {
                if let Err(error) = core.read_early(early, old_ring.zip(from_ms), &early_tx) {
                    core.plan.events.publish(RecorderEvent::Failed {
                        what: format!("adding the sound before the first picture of {name}"),
                        reason: error.to_string(),
                    });
                }
            };
            let thread = spawn("deck-early-sound", run)?;
            self.early.lock().push(thread);
        }
        Ok(())
    }

    /// Leaves out the encoders of the graphics card if it cannot take one more, and says so.
    fn within_limits(&self, encoders: Vec<Encoder>, track: &str) -> Vec<Encoder> {
        let Some(first) = encoders.first().cloned() else {
            return encoders;
        };
        let others = encoders.iter().filter(|e| e.backend != first.backend);
        let others: Vec<Encoder> = others.cloned().collect();
        let Some(instead) = others.first().map(ToString::to_string) else {
            return encoders;
        };
        if first.backend == Backend::Software
            || (self.room.lock()).take(|| self.plan.catalog.room(&first, 1) == 1)
        {
            return encoders;
        }
        log::warn!("{track}: no room for another {first} encoder, using {instead}");
        self.plan.events.publish(RecorderEvent::HardwareFull {
            track: track.to_owned(),
            full: first.to_string(),
            instead,
        });
        others
    }

    /// Completes a track that has only sound, and sends that sound to the one that follows it. The
    /// file is removed then; if something fails, it stays.
    fn read_early(
        &self,
        mut early: Track,
        ring: Option<(Arc<Ring>, u64)>,
        out: &flume::Sender<Vec<u8>>,
    ) -> Result<(), RecorderError> {
        let finished = early.close().finish();
        if let Some((ring, from_ms)) = ring {
            return match ring.snapshot(from_ms, u64::MAX) {
                Some(packets) => EarlySound::Packets(packets).read(self.ffmpeg(), out),
                None => Ok(()),
            };
        }
        if let Err(reason) = finished {
            // What there is of it can still be read, as a rule.
            log::warn!("the sound before the first picture: {reason}");
        }
        let files = early.files().to_vec();
        if files.is_empty() {
            return Ok(());
        }
        EarlySound::Files(files.clone()).read(self.ffmpeg(), out)?;
        for file in files {
            if let Err(error) = fs::remove_file(&file) {
                log::warn!("cannot remove {}: {error}", file.display());
            }
        }
        Ok(())
    }

    /// Records a source from now on in another file with a larger picture. The one it had is
    /// completed. `None` if its source was taken out meanwhile.
    fn grow(
        self: &Arc<Self>,
        old: &Arc<Entry>,
        size: CanvasSize,
        rate: FrameRate,
        at: Duration,
    ) -> Result<Option<Arc<Entry>>, RecorderError> {
        let stem = old.iso.as_ref().map_or_else(
            || old.stem.clone(),
            |iso| old.stem.with_file_name(iso.kind().file_stem()),
        );
        let stem = self.unique(stem);
        let entry = Arc::new(Entry {
            iso: old.iso.clone(),
            kind: old.kind,
            user_id: old.user_id.clone(),
            source: old.source.clone(),
            picture: old.picture.clone(),
            ..Entry::new(stem, &old.label, old.streams.clone())
        });
        self.start_track(&entry, Some((size, rate)), at)?;
        {
            // In the order of `forget_removed`.
            let mut entries = self.entries.lock();
            let mut removed = old.removed.lock();
            if removed.is_some() {
                drop((removed, entries));
                entry.close();
                return Ok(None);
            }
            *removed = Some(at);
            entries.push(entry.clone());
        }
        // Its sound goes on where it was, which is a little behind the pictures.
        for feed in self.feeds.lock().iter_mut() {
            if Arc::ptr_eq(&feed.entry, old) {
                feed.entry = entry.clone();
            }
        }
        if let Destination::Rings { .. } = &self.plan.destination {
            old.close();
        } else if let Some(closing) = old.track.lock().as_mut().map(Track::close) {
            let (events, name) = (self.plan.events.clone(), old.stem.display().to_string());
            let finish = move || {
                if let Err(reason) = closing.finish() {
                    events.publish(RecorderEvent::Failed {
                        what: format!("recording {name}"),
                        reason,
                    });
                }
            };
            self.early.lock().push(spawn("deck-ffmpeg-end", finish)?);
        }
        log::info!(
            "{} is now {}x{} and goes on in {}",
            old.stem.display(),
            size.width,
            size.height,
            entry.stem.display()
        );
        Ok(Some(entry))
    }

    fn push_video(&self, entry: &Entry, at: Duration, picture: Bytes, is_same: bool) {
        if let Some(track) = &mut *entry.track.lock() {
            let compared = Compared {
                is_same,
                is_awaited: entry.awaited.load(Ordering::Relaxed) > 0,
            };
            track.push_video(at, picture, compared);
        }
    }

    /// Finds out whether the encoder of a source can leave out what has not changed, if it is to. That
    /// takes a moment the first time, in which nothing should be waiting to be recorded.
    fn try_skipping(&self, source: &IsoSource) {
        let settings = &self.plan.settings;
        let size = CanvasSize::FULL_HD;
        if source.skips_unchanged
            && let Ok(encoders) = (self.plan.catalog).pick(
                settings.codec,
                settings.encoder,
                (size.width, size.height),
            )
            && let Some(first) = encoders.first()
        {
            self.plan.catalog.is_prompt(first);
        }
    }

    /// Notes how the frames of every track are doing, and says so when some are lost for long.
    fn watch_frames(&self, now: Duration) {
        let entries = self.entries.lock().clone();
        for entry in entries.iter().filter(|entry| !entry.is_removed()) {
            entry.look(now);
            let Some(report) = entry.frames(None) else {
                continue;
            };
            let missed = entry.frames.misses.lock().see(report.shortfall, now);
            // Nobody waits for the files of a replay yet, and they would say the same as the recording.
            if let Some(reason) = missed
                && matches!(self.plan.destination, Destination::Folder(_))
            {
                let measured = report.measured.unwrap_or_default();
                let (name, wanted) = (&entry.label, report.wanted);
                log::warn!("{name}: {measured:.1} instead of {wanted:.0} fps, as {reason}");
                self.plan.events.publish(RecorderEvent::RateMissed {
                    track: name.clone(),
                    reason,
                    measured,
                    wanted,
                });
            }
        }
    }

    /// Drops entries whose source was removed before the time a replay reaches back to.
    fn forget_removed(&self, now: Duration) {
        let Destination::Rings { length, .. } = &self.plan.destination else {
            return;
        };
        let is_old = |entry: &Entry| {
            let removed = *entry.removed.lock();
            removed.is_some_and(|at| at + length.length() + REPLAY_SLACK < now)
        };
        self.entries.lock().retain(|entry| {
            let old = is_old(entry);
            if old {
                let name = entry.stem.to_string_lossy().to_lowercase();
                self.names.lock().remove(Path::new(&name));
            }
            !old
        });
    }

    /// Cuts out the sound up to a sample of the recording and gives it to the tracks.
    fn pump(&self, until: u64) {
        let timeline = self.timeline.lock().clone();
        let mut mixed: Vec<Stereo> = Vec::new();
        for feed in self.feeds.lock().iter_mut() {
            // Without an encoder yet, the sound waits in the history of its source.
            if feed.entry.track.lock().is_none() {
                continue;
            }
            feed.position = feed.position.max(until.saturating_sub(MAX_BACKLOG));
            while feed.position < until {
                let end = until.min(feed.position + BLOCK);
                mixed.clear();
                mixed.resize((end - feed.position) as usize, [0.0; 2]);
                let mut heard = false;
                for run in timeline.sample_runs(feed.position, end) {
                    let from = (run.out - feed.position) as usize;
                    let out = &mut mixed[from..from + run.len as usize];
                    heard |= self.mix(&feed.inputs, run.media, out);
                }
                feed.limiter.process(&mut mixed);
                if heard {
                    let ms = |sample: u64| sample * 1000 / u64::from(SAMPLE_RATE);
                    if feed.entry.source_is_sound() {
                        feed.entry.note(ms(feed.position), ms(end));
                    }
                    if feed.entry.kind.is_some_and(TrackKind::is_voice) {
                        feed.entry.speech.lock().push(feed.position, &mixed);
                    }
                }
                if let Some(track) = &*feed.entry.track.lock() {
                    track.push_audio(feed.stream, feed.position, &mixed);
                }
                feed.position = end;
            }
        }
    }

    /// Adds up the inputs from a sample of the media clock on.
    fn mix(&self, inputs: &Inputs, from: u64, out: &mut [Stereo]) -> bool {
        let mut heard = false;
        match inputs {
            Inputs::Mix => {
                for input in self.mix.lock().iter().filter(|i| i.spec.in_program) {
                    heard |= input.source.add_to(from, input.spec.gain, out);
                }
            }
            Inputs::Separate(id) => {
                let mix = self.mix.lock();
                if let Some(input) = mix.iter().find(|i| i.spec.source_id == *id) {
                    heard = input.source.add_to(from, input.spec.gain, out);
                }
            }
            Inputs::Voices => {
                for (_, source) in self.voices.lock().iter() {
                    heard |= source.add_to(from, 1.0, out);
                }
            }
            Inputs::Fixed(sources) => {
                for source in sources {
                    heard |= source.add_to(from, 1.0, out);
                }
            }
        }
        heard
    }
}

impl Entry {
    /// Whether it is a file with only sound.
    fn source_is_sound(&self) -> bool {
        !matches!(self.source, Some(TrackSource::Video { .. })) && self.kind.is_some()
    }
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>, RecorderError> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map_err(RecorderError::io("cannot start a thread"))
}

impl Session {
    pub fn start(plan: SessionPlan, program: &Program) -> Result<Self, RecorderError> {
        let with_program = plan.program;
        if !with_program && plan.sources.is_empty() && !plan.expects_sources {
            return Err(RecorderError::NothingToRecord);
        }
        // Everything is opened first and then waited for once.
        let lock = with_program.then(|| program.lock_format());
        let mix = open_mix(&plan.hub, &plan.audio);
        let warming = plan
            .sources
            .iter()
            .filter_map(|source| match &source.media {
                IsoMedia::Video { source, .. } => Some(plan.hub.video(source)),
                IsoMedia::Audio { .. } => None,
            });
        let warming: Vec<_> = warming.collect();
        let sounds: Vec<_> = plan
            .sources
            .iter()
            .flat_map(|source| match &source.media {
                IsoMedia::Video { audio, .. } => audio.iter().collect::<Vec<_>>(),
                IsoMedia::Audio { source, .. } => vec![source],
            })
            .map(|id| plan.hub.audio(id))
            .collect();
        let end = Instant::now() + WARM_UP;
        if with_program {
            program.wait_for_sources(WARM_UP);
        }
        while Instant::now() < end && !warming.iter().all(|source| source.is_settled()) {
            thread::sleep(Duration::from_millis(10));
        }
        // The codec's encoders are tested before the clock starts; `pick` remembers them.
        plan.catalog.working(plan.settings.codec)?;
        let mut room = Room::default();
        room.prove(plan.room());

        let sources = plan.sources.clone();
        let core = Core {
            // It begins when all is ready, below.
            timeline: Mutex::new(Timeline::new(Duration::ZERO)),
            entries: Mutex::default(),
            feeds: Mutex::default(),
            mix: Mutex::new(mix),
            voices: Mutex::default(),
            early: Mutex::default(),
            marks: Mutex::default(),
            room: Mutex::new(room),
            program_done: AtomicBool::new(!with_program),
            names: Mutex::default(),
            call: Mutex::new(plan.call.clone()),
            plan,
        };
        for source in &sources {
            core.try_skipping(source);
        }
        let now = MediaClock::now();
        let start = lock
            .as_ref()
            .map_or(now, |lock| lock.format.next_frame(now));
        *core.timeline.lock() = Timeline::new(start);
        let core = Arc::new(core);
        let session = Self {
            core,
            created_ms: unix_ms(),
            threads: Mutex::default(),
            lock: Mutex::new(lock),
        };
        if let Some(format) = session.format() {
            session.start_program(program, format)?;
        }
        // One that does not work is no reason to go without the others.
        let mut problems = Vec::new();
        for source in sources {
            if let Err(error) = session.add_source(&source) {
                problems.push((source.name, error));
            }
        }
        let nothing_works =
            session.core.entries.lock().is_empty() && !session.core.plan.expects_sources;
        if nothing_works && !problems.is_empty() {
            return Err(problems.swap_remove(0).1);
        }
        for (name, error) in problems {
            session.core.plan.events.publish(RecorderEvent::Failed {
                what: format!("recording {name}"),
                reason: error.to_string(),
            });
        }
        let core = session.core.clone();
        let pump = spawn("deck-record-audio", move || pump_audio(&core))?;
        session.threads.lock().push(pump);
        drop((warming, sounds));
        Ok(session)
    }

    fn start_program(&self, program: &Program, format: Format) -> Result<(), RecorderError> {
        let core = self.core.clone();
        // The mix is always there, silent if there is nothing in it: sound can be added at any time.
        let mut streams = vec!["Program".to_owned()];
        let mut inputs = vec![Inputs::Mix];
        for (source, name) in self.separate_streams() {
            streams.push(name);
            inputs.push(Inputs::Separate(source));
        }
        let stem = core.unique(PROGRAM_STEM.into());
        let entry = Arc::new(Entry::new(stem, "Program", streams));
        core.start_track(&entry, Some((format.size, format.rate)), Duration::ZERO)?;
        core.entries.lock().push(entry.clone());
        add_feeds(&core, &entry, inputs, 0);

        let mut last = None;
        program.add_sink(Box::new(move |frame: &ProgramFrame<'_>| {
            let size = CanvasSize::new(frame.frame.width(), frame.frame.height());
            if size != format.size {
                // One that was being drawn while the format was locked, or one after the end.
                let stopped = core.timeline.lock().is_stopped();
                if stopped {
                    core.program_done.store(true, Ordering::Relaxed);
                }
                return !stopped;
            }
            let time = frame.frame.pts();
            let (out, stopped) = {
                let timeline = core.timeline.lock();
                let past_the_end = timeline
                    .end()
                    .is_some_and(|end| timeline.out_at_or_before(time) >= end);
                (timeline.out_at(time), past_the_end)
            };
            let Some(out) = out else {
                if stopped {
                    core.program_done.store(true, Ordering::Relaxed);
                }
                return !stopped;
            };
            // A pause can end between two frames.
            let index = format.rate.nearest(out);
            if last.is_none_or(|last| last < index) {
                if last.is_some() {
                    let skipped = &entry.frames.skipped;
                    skipped.fetch_add(frame.skipped, Ordering::Relaxed);
                }
                last = Some(index);
                entry.frames.add(frame.repeated);
                core.push_video(&entry, format.rate.time_of(index), frame.nv12(), false);
            }
            true
        }));
        Ok(())
    }

    /// Makes the single sources the given ones, and returns those that could not be added.
    ///
    /// A recording goes on with what was removed or renamed until its end, so only what is recorded
    /// nowhere yet is new to it. A buffer has no end: there, removed sources are closed at once, and
    /// changed ones begin anew.
    pub fn set_sources(&self, sources: &[IsoSource]) -> Vec<(String, RecorderError)> {
        let is_buffer = matches!(self.core.plan.destination, Destination::Rings { .. });
        let entries = self.core.entries.lock().clone();
        let mut present = Vec::new();
        for entry in entries.iter().filter(|entry| !entry.is_removed()) {
            let Some(iso) = &entry.iso else {
                continue;
            };
            if is_buffer && !sources.iter().any(|source| source.same_file(iso)) {
                self.remove(entry);
            } else {
                present.push(iso);
            }
        }
        let is_new = |source: &&IsoSource| !present.iter().any(|iso| iso.same_media(source));
        let add = |source: &IsoSource| {
            let error = self.add_source(source).err()?;
            Some((source.name.clone(), error))
        };
        sources.iter().filter(is_new).filter_map(add).collect()
    }

    /// Says which call it is in, for one that began before it. The first call counts.
    pub fn join_call(&self, call: &CallInfo) {
        self.core.call.lock().get_or_insert_with(|| call.clone());
    }

    /// Whether there was nothing to record yet, and it waits for people to come.
    pub fn is_waiting(&self) -> bool {
        self.core.plan.expects_sources && self.core.entries.lock().is_empty()
    }

    /// Closes the source of an entry. What was recorded stays in the buffer until it is too old.
    fn remove(&self, entry: &Arc<Entry>) {
        *entry.removed.lock() = Some(self.core.elapsed());
        self.core
            .feeds
            .lock()
            .retain(|feed| !Arc::ptr_eq(&feed.entry, entry));
        self.core.voices.lock().retain(|(id, _)| *id != entry.id);
        // The thread of a picture source does the same when it sees that it is no longer needed.
        entry.close();
        // One that has just taken over because the picture grew.
        let entries = self.core.entries.lock().clone();
        let next = entries
            .iter()
            .find(|other| !other.is_removed() && other.iso.is_some() && other.iso == entry.iso);
        if let Some(next) = next {
            self.remove(next);
        }
    }

    /// Records another source from now on. Its file starts with the session all the same.
    fn add_source(&self, source: &IsoSource) -> Result<(), RecorderError> {
        let core = &self.core;
        core.try_skipping(source);
        let kind = source.kind();
        let folder = match &source.owner {
            Some(owner) => match &core.plan.destination {
                Destination::Folder(folder) => {
                    let path = ensure_id_folder(folder, "", &source.label(), &owner.user_id)?;
                    path.file_name().map(PathBuf::from).unwrap_or_default()
                }
                Destination::Rings { .. } => format!(
                    "{} ({})",
                    sanitize(&source.label()),
                    sanitize(&owner.user_id)
                )
                .into(),
            },
            None => source.folder_name().into(),
        };
        let stem = core.unique(folder.join(kind.file_stem()));
        let at = core.elapsed();
        let mut entry = Entry {
            iso: Some(source.clone()),
            kind: Some(kind),
            user_id: source.owner.as_ref().map(|owner| owner.user_id.clone()),
            source: Some(source.origin()),
            ..Entry::new(stem, &source.label(), vec![source.name.clone()])
        };
        match &source.media {
            IsoMedia::Audio { source, .. } => {
                let sound = core.plan.hub.audio(source);
                entry.sound = Some(Arc::downgrade(&sound));
                let entry = Arc::new(entry);
                core.start_track(&entry, None, at)?;
                core.entries.lock().push(entry.clone());
                let inputs = Inputs::Fixed(vec![sound.clone()]);
                add_feeds(core, &entry, vec![inputs], sample_at(at));
                // Split mode keeps everything apart.
                if kind.is_voice() && core.plan.mode == RecorderMode::Standard {
                    core.voices.lock().push((entry.id.clone(), sound));
                    self.start_voice_mix(at)?;
                }
            }
            IsoMedia::Video { source, audio, fps } => {
                let sounds: Vec<_> = audio.iter().map(|id| core.plan.hub.audio(id)).collect();
                if sounds.is_empty() {
                    entry.streams.clear();
                }
                let rate = fps.unwrap_or_else(|| core.plan.source_rate());
                let pictures = core.plan.hub.video(source);
                entry.picture = Some(Arc::downgrade(&pictures));
                let entry = Arc::new(entry);
                core.entries.lock().push(entry.clone());
                if !sounds.is_empty() {
                    let inputs = vec![Inputs::Fixed(sounds.clone())];
                    add_feeds(core, &entry, inputs, sample_at(at));
                }
                let core = core.clone();
                let run = move || {
                    let entry = record_pictures(&core, entry, &pictures, &sounds, rate, at);
                    if entry.is_removed() {
                        // It may have been started just after the removal.
                        entry.close();
                    }
                };
                self.threads.lock().push(spawn("deck-record-video", run)?);
            }
        }
        Ok(())
    }

    /// Starts the file with all voices together when the first one comes.
    fn start_voice_mix(&self, at: Duration) -> Result<(), RecorderError> {
        let core = &self.core;
        if core
            .entries
            .lock()
            .iter()
            .any(|entry| entry.id == VOICES_STEM)
        {
            return Ok(());
        }
        let stem = core.unique(VOICES_STEM.into());
        let entry = Entry::new(stem, "All audio", vec!["All audio".to_owned()]);
        let entry = Arc::new(entry);
        core.start_track(&entry, None, at)?;
        core.entries.lock().push(entry.clone());
        add_feeds(core, &entry, vec![Inputs::Voices], sample_at(at));
        Ok(())
    }

    /// Changes gains and what is part of the program. Tracks that were not there at the start get no
    /// audio stream of their own any more.
    pub fn set_audio(&self, specs: &[AudioTrackSpec]) {
        // Opened before the old ones are closed, so that nothing is interrupted.
        let mix = open_mix(&self.core.plan.hub, specs);
        *self.core.mix.lock() = mix;
    }

    /// The start of the next program frame, where pausing leaves whole frames.
    fn boundary(&self) -> Duration {
        let now = MediaClock::now();
        self.format().map_or(now, |format| format.next_frame(now))
    }

    /// Whether it records the program.
    pub fn has_program(&self) -> bool {
        self.core.plan.program
    }

    /// The sources with an audio stream of their own beside the program, and the names of these
    /// streams.
    pub fn separate_streams(&self) -> Vec<(SourceId, String)> {
        separate_streams(&self.core.plan.audio)
    }

    /// Lets the program change its size and frame rate again. Only for a session that is stopped and
    /// whose last frames nobody needs.
    pub fn unlock_format(&self) {
        *self.lock.lock() = None;
    }

    /// The size and pace of the program while it is locked.
    pub fn format(&self) -> Option<Format> {
        self.lock.lock().as_ref().map(|lock| lock.format)
    }

    /// Lets a buffer reach further back from now on, or less far. What it holds stays.
    pub fn set_length(&self, length: Duration) {
        if let Destination::Rings { length: keep, .. } = &self.core.plan.destination {
            keep.set(length);
        }
    }

    /// Pauses or continues, or does whichever changes something.
    pub fn set_paused(&self, paused: Option<bool>) {
        let at = self.boundary();
        let mut timeline = self.core.timeline.lock();
        match paused.unwrap_or(!timeline.is_paused()) {
            true => timeline.pause(at),
            false => timeline.resume(at),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.core.timeline.lock().is_paused()
    }

    /// Sets a mark at a time of the media clock and returns its time in the session and its name.
    pub fn mark(&self, at: Duration, label: Option<String>) -> (Duration, String) {
        let at = self.out_at(at);
        let mut marks = self.core.marks.lock();
        let label = label
            .filter(|label| !label.trim().is_empty())
            .unwrap_or_else(|| format!("Mark {}", marks.len() + 1));
        marks.push(Mark::by_user(at.as_millis() as u64, label.clone()));
        (at, label)
    }

    /// The end of the timeline. What belongs to the time before still arrives.
    pub fn stop(&self) {
        let at = self.boundary();
        self.core.timeline.lock().stop(at);
    }

    pub fn stats(&self) -> Stats {
        let mut stats = Stats {
            elapsed: self.core.elapsed(),
            marks: self.core.marks.lock().len(),
            ..Stats::default()
        };
        let mut buffered: Option<Duration> = None;
        for entry in self.core.entries.lock().iter() {
            if let Some(ring) = &*entry.ring.lock() {
                let (held, bytes) = ring.buffered();
                stats.bytes += bytes;
                if !entry.is_removed() {
                    buffered = Some(buffered.map_or(held, |least| least.min(held)));
                }
            }
            let Some(track) = &*entry.track.lock() else {
                continue;
            };
            stats.bytes += track.bytes();
            stats.dropped += track.dropped() + entry.frames.skipped.load(Ordering::Relaxed);
            if let Some(speed) = track.speed()
                && track.encoder().is_some()
            {
                stats.speed = Some(stats.speed.map_or(speed, |least| least.min(speed)));
            }
            if stats.encoder.is_none() {
                stats.encoder = track.encoder().map(ToString::to_string);
            }
        }
        stats.buffered = buffered.unwrap_or_default();
        stats
    }

    /// How it records.
    pub fn mode(&self) -> RecorderMode {
        self.core.plan.mode
    }

    /// How every file is doing that is still being written, the program first. `program` is the rate
    /// of the sources of the program.
    pub fn tracks(&self, program: Option<f64>) -> Vec<TrackState> {
        let entries = self.core.entries.lock().clone();
        let elapsed = self.core.elapsed();
        let state = |entry: &Arc<Entry>| {
            let (health, problem) = entry.health();
            // Before the literal, in which every lock would be held to its end.
            let size = *entry.size.lock();
            let frames = entry.frames(program);
            let recorded = entry.recorded(elapsed);
            let track = entry.track.lock();
            let track = track.as_ref();
            TrackState {
                id: entry.id.clone(),
                name: entry.label.clone(),
                kind: entry.kind,
                source: entry.source.clone(),
                health,
                problem,
                size,
                recorded,
                encoder: track.and_then(Track::encoder).map(ToString::to_string),
                bytes: track.map_or(0, Track::bytes),
                frames,
            }
        };
        let present = entries.iter().filter(|entry| !entry.is_removed());
        present.map(state).collect()
    }

    /// How far back a buffer reaches at most.
    pub fn length(&self) -> Option<Duration> {
        match &self.core.plan.destination {
            Destination::Folder(_) => None,
            Destination::Rings { length, .. } => Some(length.length()),
        }
    }

    /// What every buffer takes.
    pub fn held(&self) -> Vec<Held> {
        let now = self.core.elapsed();
        let entries = self.core.entries.lock();
        let held = |entry: &Arc<Entry>| {
            let ring = entry.ring.lock();
            let removed = *entry.removed.lock();
            Some(Held {
                stays_from_ms: removed.map(|at| {
                    let ago = now.saturating_sub(at + REPLAY_SLACK);
                    ago.as_millis() as u64
                }),
                ..ring.as_ref()?.held()
            })
        };
        entries.iter().filter_map(held).collect()
    }

    pub fn folder(&self) -> Option<&Path> {
        match &self.core.plan.destination {
            Destination::Folder(folder) => Some(folder),
            Destination::Rings { .. } => None,
        }
    }

    /// Writes the manifest as it is now, for the case that this computer crashes.
    pub fn save_draft(&self, roster: &Roster) -> Result<(), RecorderError> {
        let Some(folder) = self.folder() else {
            return Ok(());
        };
        let files = self.files(folder);
        let length = self.core.elapsed().as_millis() as u64;
        self.manifest("recording", &files, 0, length, roster, false)
            .save(folder)
    }

    /// The files of every entry, relative to the folder.
    fn files(&self, folder: &Path) -> Vec<(Arc<Entry>, Vec<Part>)> {
        let entries = self.core.entries.lock().clone();
        let files = |entry: &Arc<Entry>| {
            let track = entry.track.lock();
            let Some(track) = track.as_ref() else {
                return Vec::new();
            };
            let parts = track.files().iter().zip(track.begins()).enumerate();
            parts
                .filter_map(|(n, (file, begin))| {
                    Some(Part {
                        file: file.strip_prefix(folder).ok()?.to_owned(),
                        // Nothing came before the first one, however late it is.
                        from_ms: if n == 0 { 0 } else { begin.as_millis() as u64 },
                        // Whatever came before is filled in.
                        starts_ms: 0,
                    })
                })
                .collect()
        };
        entries
            .into_iter()
            .map(|entry| {
                let files = files(&entry);
                (entry, files)
            })
            .collect()
    }

    /// Describes `files`, which hold `length` milliseconds from `from` of the session on.
    fn manifest(
        &self,
        kind: &str,
        files: &[(Arc<Entry>, Vec<Part>)],
        from: u64,
        length: u64,
        roster: &Roster,
        complete: bool,
    ) -> Manifest {
        let size_of = |file: &str| {
            let size = self
                .folder()
                .and_then(|folder| folder.join(file).metadata().ok());
            size.map_or(0, |meta| meta.len())
        };
        let name = |part: &Part| {
            let parts: Vec<_> = part
                .file
                .iter()
                .map(|part| part.to_string_lossy())
                .collect();
            parts.join("/")
        };
        let mut manifest = Manifest {
            kind: kind.to_owned(),
            call: self.core.call.lock().clone().unwrap_or_default(),
            date: date(self.created_ms),
            created_unix_ms: self.created_ms,
            duration_ms: length,
            full_audio: None,
            tracks: Vec::new(),
            marks: Vec::new(),
            participants: Vec::new(),
            program: None,
            complete,
        };
        let mut activities = Vec::new();
        let mut program_parts = &[][..];
        let mut program_size = (None, None, None);
        for (entry, files) in files {
            let Some(first) = files.first() else {
                continue;
            };
            // All files of an entry have this size: a source that grew has another entry.
            let size = *entry.size.lock();
            let fps =
                rate_of(entry.frames.wanted.load(Ordering::Relaxed)).filter(|_| size.is_some());
            let picture = (
                size.map(|size| size.width),
                size.map(|size| size.height),
                fps,
            );
            let Some(kind) = entry.kind_recorded() else {
                if entry.id == VOICES_STEM {
                    manifest.full_audio = Some(name(first));
                } else {
                    program_parts = files;
                    program_size = picture;
                    let size = size.unwrap_or(CanvasSize::new(0, 0));
                    let starts = |n| part_span(files, n, (from, length), (0, length)).0;
                    manifest.program = Some(ProgramFile {
                        file: name(first),
                        audio_streams: entry.streams.clone(),
                        width: size.width,
                        height: size.height,
                        fps,
                        file_start_ms: first.starts_ms,
                        more_files: files[1..].iter().map(name).collect(),
                        more_from_ms: (1..files.len()).map(starts).collect(),
                    });
                }
                continue;
            };
            let is_uneven = entry.track.lock().as_ref().is_some_and(Track::is_uneven);
            let activity = entry.activity(kind).window(from, length);
            let seen = entry.seen.lock().clone();
            let cut = |at: u64| at.clamp(from, from + length) - from;
            let start = seen.first().map_or(0, |span| cut(span.0));
            let end = seen.last().map_or(length, |span| cut(span.1));
            for (n, file) in files.iter().enumerate() {
                let (start, end) = part_span(files, n, (from, length), (start, end));
                manifest.tracks.push(ManifestTrack {
                    id: match n {
                        0 => entry.id.clone(),
                        n => format!("{}#{}", entry.id, n + 1),
                    },
                    kind,
                    label: entry.label.clone(),
                    user_id: entry.user_id.clone(),
                    file: name(file),
                    start_offset_ms: start,
                    file_start_ms: file.starts_ms,
                    duration_ms: end.saturating_sub(start),
                    bytes: size_of(&name(file)),
                    width: picture.0,
                    height: picture.1,
                    fps: picture.2,
                    skips_unchanged: is_uneven,
                    marks: activity.marks(),
                    source: entry.source.clone(),
                });
            }
            activities.push(activity);
        }
        if manifest.tracks.is_empty() {
            // A program that opens only `tracks` has something to play, too. Otherwise the program
            // would only double the sound of the single sources.
            for (n, file) in program_parts.iter().enumerate() {
                let (start, end) = part_span(program_parts, n, (from, length), (0, length));
                manifest.tracks.push(ManifestTrack {
                    id: match n {
                        0 => PROGRAM_STEM.to_owned(),
                        n => format!("{PROGRAM_STEM}#{}", n + 1),
                    },
                    kind: TrackKind::StreamVideo,
                    label: match n {
                        0 => "Program".to_owned(),
                        n => format!("Program, part {}", n + 1),
                    },
                    user_id: None,
                    file: name(file),
                    start_offset_ms: start,
                    file_start_ms: file.starts_ms,
                    duration_ms: end - start,
                    bytes: size_of(&name(file)),
                    width: program_size.0,
                    height: program_size.1,
                    fps: program_size.2,
                    skips_unchanged: false,
                    marks: Vec::new(),
                    source: None,
                });
            }
        }
        let marks: Vec<Mark> = self
            .core
            .marks
            .lock()
            .iter()
            .filter(|mark| (from..=from + length).contains(&mark.start_ms))
            .map(|mark| Mark::by_user(mark.start_ms - from, mark.title.clone()))
            .collect();
        manifest.marks = merge_marks(&activities, &marks);
        let timeline = self.core.timeline.lock().clone();
        let out_ms = |clock: u64| {
            let out = timeline.out_at_or_before(Duration::from_millis(clock));
            (out.as_millis() as u64).clamp(from, from + length) - from
        };
        manifest.participants = roster.participants(out_ms, length);
        manifest
    }

    /// Waits for the last frames and samples, completes all files and writes the manifest. Call
    /// [`Self::stop`] before.
    pub fn finish(&self, roster: &Roster) -> Result<Saved, RecorderError> {
        let end = Instant::now() + Duration::from_secs(2);
        while !self.core.program_done.load(Ordering::Relaxed) && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        self.unlock_format();
        for thread in self.threads.lock().drain(..) {
            let _ = thread.join();
        }
        self.save_waiting_sound();
        let Some(folder) = self.folder().map(Path::to_owned) else {
            return Err(RecorderError::NotRecording);
        };
        let entries = self.core.entries.lock().clone();
        let events = &self.core.plan.events;
        let failure = Mutex::new(None);
        thread::scope(|scope| {
            for entry in &entries {
                let closing = entry.track.lock().as_mut().map(Track::close);
                let failure = &failure;
                scope.spawn(move || {
                    if let Some(Err(reason)) = closing.map(|closing| closing.finish()) {
                        *failure.lock() = Some(reason.clone());
                        events.publish(RecorderEvent::Failed {
                            what: format!("recording {}", entry.stem.display()),
                            reason,
                        });
                    }
                });
            }
        });

        for thread in self.core.early.lock().drain(..) {
            let _ = thread.join();
        }

        let mut files = self.files(&folder);
        for (entry, files) in &mut files {
            let silent = !self.has_sound_since(entry, 0);
            files.retain(|part| {
                let path = folder.join(&part.file);
                let keep = !silent && path.metadata().is_ok_and(|meta| meta.len() > 0);
                if !keep {
                    log::info!("{} is empty", path.display());
                    let _ = fs::remove_file(&path);
                    // Only if nothing else is in it.
                    let _ = path.parent().map(fs::remove_dir);
                }
                keep
            });
        }
        let length = self.core.elapsed().as_millis() as u64;
        let user_marks = self.core.marks.lock().clone();
        for (entry, files) in &mut files {
            let is_program = entry.id == PROGRAM_STEM;
            let unsorted = entry.track.lock().as_ref().is_some_and(Track::is_unsorted);
            if !is_program && !unsorted {
                continue;
            }
            for Part { file, .. } in files {
                let chapters = chapters(&user_marks, length).filter(|_| is_program);
                let container = match is_program {
                    true => self.core.plan.settings.container,
                    false => Container::Mkv,
                };
                // Packets this far apart in the file are to be put in order.
                let apart = unsorted.then(|| Duration::from_millis(length) + SOUND_DELAY);
                match self.convert(entry, &folder.join(&*file), chapters, container, apart) {
                    Ok(path) => {
                        if let Ok(relative) = path.strip_prefix(&folder) {
                            *file = relative.to_owned();
                        }
                    }
                    // The Matroska file is still there and complete.
                    Err(error) => {
                        self.core.plan.events.publish(RecorderEvent::Failed {
                            what: format!("completing {}", entry.stem.display()),
                            reason: error.to_string(),
                        });
                    }
                }
            }
        }
        // Now it is certain that no picture comes any more.
        for (entry, files) in files.iter_mut().filter(|(entry, _)| entry.awaits_picture()) {
            for Part { file, .. } in files {
                match self.complete_sound(&folder.join(&*file)) {
                    Ok(path) => {
                        if let Ok(relative) = path.strip_prefix(&folder) {
                            *file = relative.to_owned();
                        }
                    }
                    // The file without loss is still there and complete.
                    Err(error) => {
                        self.core.plan.events.publish(RecorderEvent::Failed {
                            what: format!("completing {}", entry.stem.display()),
                            reason: error.to_string(),
                        });
                    }
                }
            }
        }
        if files.iter().all(|(_, files)| files.is_empty()) {
            let _ = fs::remove_file(folder.join(crate::manifest::MANIFEST_FILE));
            let _ = fs::remove_dir(&folder);
            return Err(RecorderError::Ffmpeg {
                what: "recording".to_owned(),
                message: match (failure.into_inner(), entries.is_empty()) {
                    // The sources are not to blame if the encoders are why nothing is there.
                    (Some(reason), _) => reason,
                    (None, true) => match self.mode() {
                        RecorderMode::Standard => "nobody was in a call while it ran",
                        RecorderMode::Split => {
                            "nothing that the rules are about was there while it ran"
                        }
                    }
                    .to_owned(),
                    (None, false) => "no source delivered anything".to_owned(),
                },
            });
        }
        let manifest = self.manifest("recording", &files, 0, length, roster, true);
        manifest.save(&folder)?;
        Ok(Saved::new(folder, manifest.program))
    }

    /// Records the sound of sources that were still waiting for their first picture when the
    /// recording ended. It is all in the history of its source.
    fn save_waiting_sound(&self) {
        let core = &self.core;
        let waiting: Vec<Arc<Entry>> = {
            let feeds = core.feeds.lock();
            let is_waiting = |feed: &&Feed| {
                feed.entry.track.lock().is_none()
                    && !feed.entry.is_removed()
                    && matches!(&feed.inputs, Inputs::Fixed(sounds)
                        if sounds.iter().any(|sound| sound.was_heard()))
            };
            let waiting = feeds.iter().filter(is_waiting);
            waiting.map(|feed| feed.entry.clone()).collect()
        };
        let end = core.elapsed();
        for entry in &waiting {
            if let Err(error) = core.start_track(entry, None, end) {
                core.plan.events.publish(RecorderEvent::Failed {
                    what: format!("recording {}", entry.stem.display()),
                    reason: error.to_string(),
                });
            }
        }
        if !waiting.is_empty() {
            core.pump(sample_at(end));
        }
    }

    /// Whether a file with only sound is worth keeping: something was heard after `from_ms`. Always
    /// true for files with pictures.
    fn has_sound_since(&self, entry: &Entry, from_ms: u64) -> bool {
        let heard = |entry: &Entry| entry.seen.lock().iter().any(|span| span.1 > from_ms);
        if entry.id == VOICES_STEM {
            let entries = self.core.entries.lock();
            let mut voices = entries
                .iter()
                .filter(|e| e.kind.is_some_and(TrackKind::is_voice));
            return voices.any(|voice| heard(voice));
        }
        !entry.source_is_sound() || heard(entry)
    }

    /// Adds chapters, changes the file format and sorts packets that are up to `apart` away from
    /// their place, if there is a need for any of it. Returns the file that takes the place of
    /// `file`.
    fn convert(
        &self,
        entry: &Entry,
        file: &Path,
        chapters: Option<String>,
        container: Container,
        apart: Option<Duration>,
    ) -> Result<PathBuf, RecorderError> {
        if chapters.is_none() && container == Container::Mkv && apart.is_none() {
            return Ok(file.to_owned());
        }
        let mut format = container_args(container, entry.codec());
        if let Some(apart) = apart {
            let micros = apart.as_micros().to_string();
            format.extend(["-max_interleave_delta".to_owned(), micros]);
        }
        let extension = match container {
            Container::Mkv => "mkv",
            Container::Mp4 => "mp4",
        };
        replace_file(self.core.ffmpeg(), file, chapters, extension, &format)
    }

    /// Gives sound that waited for a picture the format of sound files. Returns the file that takes
    /// the place of `file`.
    fn complete_sound(&self, file: &Path) -> Result<PathBuf, RecorderError> {
        let plan = &self.core.plan;
        let format = plan.settings.audio_files;
        let is_done =
            format == plan.lossless && plan.settings.file_sound() == waiting_sound(plan.lossless);
        if is_done {
            return Ok(file.to_owned());
        }
        let args = sound_file_args(&plan.settings, 0);
        replace_file(self.core.ffmpeg(), file, None, format.extension(), &args)
    }

    /// The time in the session at a time of the media clock.
    pub fn out_at(&self, media: Duration) -> Duration {
        self.core.timeline.lock().out_at_or_before(media)
    }

    /// Has all tracks write every picture until the result is dropped, whether or not it is new, so that a
    /// replay that is saved meanwhile has everything up to now.
    pub fn await_present(&self) -> Awaiting {
        let entries = self.core.entries.lock().clone();
        for entry in &entries {
            entry.awaited.fetch_add(1, Ordering::Relaxed);
        }
        Awaiting(entries)
    }

    /// Saves the last `length` up to `end` into `folder`, while the buffer goes on. Whoever calls it has
    /// what [`Self::await_present`] returns.
    pub fn save_replay(
        &self,
        _: &Awaiting,
        end: Duration,
        length: Duration,
        folder: &Path,
        roster: &Roster,
    ) -> Result<Saved, RecorderError> {
        let end_ms = end.as_millis() as u64;
        let rings: Vec<(Arc<Entry>, Arc<Ring>)> = self
            .core
            .entries
            .lock()
            .iter()
            .filter_map(|entry| Some((entry.clone(), entry.ring.lock().clone()?)))
            .collect();
        // What happened up to now is still on its way through the encoders.
        let deadline = Instant::now() + Duration::from_secs(4);
        let missing = 40 + self.core.plan.rate.interval().as_millis() as u64;
        let has_come = |entry: &Entry, ring: &Ring| {
            // Its sound is there long before a picture that was held back until now.
            let there = match entry.skips_unchanged() && entry.size.lock().is_some() {
                true => ring.pictures_end_ms(),
                false => ring.end_ms(),
            };
            there + missing >= end_ms
        };
        while Instant::now() < deadline
            && rings
                .iter()
                .any(|(entry, ring)| !entry.is_removed() && !has_come(entry, ring))
        {
            thread::sleep(Duration::from_millis(20));
        }
        let mut cutoff = Ring::cutoff_ms(end_ms, length);
        if let Some(earliest) = self.earliest(&rings) {
            // A buffer that is still filling up.
            cutoff = cutoff.max(earliest);
        }
        let mut files: Vec<(Arc<Entry>, Vec<Part>)> = Vec::new();
        for (entry, ring) in rings {
            if !self.has_sound_since(&entry, cutoff) {
                continue;
            }
            let Some(snapshot) = ring.snapshot(cutoff, end_ms) else {
                continue;
            };
            let raw = folder.join(format!("{}.part.mkv", entry.stem.display()));
            if let Some(parent) = raw.parent() {
                fs::create_dir_all(parent).map_err(RecorderError::io(format!(
                    "cannot create {}",
                    parent.display()
                )))?;
            }
            snapshot
                .write(&raw)
                .map_err(RecorderError::io(format!("cannot write {}", raw.display())))?;
            let first_ms = snapshot.first_ms();
            let saved = self.complete_replay(&entry, &raw, folder, first_ms, (cutoff, end_ms))?;
            let part = Part {
                // Sound is padded, but a picture cannot be put before the others without encoding
                // them again.
                starts_ms: match entry.size.lock().is_some() {
                    true => first_ms,
                    false => 0,
                },
                file: saved,
                from_ms: 0,
            };
            files.push((entry, vec![part]));
        }
        if files.is_empty() {
            return Err(RecorderError::ReplayEmpty);
        }
        let mut manifest = self.manifest("replay", &files, cutoff, end_ms - cutoff, roster, true);
        // The call recorder stamps a replay when it is saved.
        manifest.created_unix_ms = unix_ms();
        manifest.date = date(manifest.created_unix_ms);
        for track in &mut manifest.tracks {
            let size = folder.join(&track.file).metadata().map(|meta| meta.len());
            track.bytes = size.unwrap_or(0);
        }
        manifest.save(folder)?;
        Ok(Saved::new(folder.to_owned(), manifest.program))
    }

    /// The start of the program's buffer, or of the fullest one.
    fn earliest(&self, rings: &[(Arc<Entry>, Arc<Ring>)]) -> Option<u64> {
        let start = |ring: &Arc<Ring>| ring.start_ms();
        let program = rings.iter().find(|(entry, _)| entry.id == PROGRAM_STEM);
        match program {
            Some((_, ring)) => start(ring),
            None => rings.iter().filter_map(|(_, ring)| start(ring)).min(),
        }
    }

    /// Turns the packets of a replay into a proper file, with an index, and removes `raw`.
    fn complete_replay(
        &self,
        entry: &Entry,
        raw: &Path,
        folder: &Path,
        first_ms: u64,
        (from, to): (u64, u64),
    ) -> Result<PathBuf, RecorderError> {
        let settings = &self.core.plan.settings;
        let is_program = entry.id == PROGRAM_STEM;
        let (extension, args) = if entry.size.lock().is_none() {
            let extension = settings.audio_files.extension();
            (extension, sound_file_args(settings, first_ms))
        } else if is_program && settings.container == Container::Mp4 {
            ("mp4", container_args(Container::Mp4, entry.codec()))
        } else {
            ("mkv", container_args(Container::Mkv, entry.codec()))
        };
        let marks: Vec<Mark> = (self.core.marks.lock().iter())
            .filter(|mark| (from..=to).contains(&mark.start_ms))
            .map(|mark| Mark::by_user(mark.start_ms - from, mark.title.clone()))
            .collect();
        let chapters = chapters(&marks, to - from).filter(|_| is_program);
        let name = PathBuf::from(format!("{}.{extension}", entry.stem.display()));
        remux(
            self.core.ffmpeg(),
            raw,
            chapters,
            &args,
            &folder.join(&name),
        )?;
        let _ = fs::remove_file(raw);
        Ok(name)
    }
}

/// See [`Session::await_present`].
pub(crate) struct Awaiting(Vec<Arc<Entry>>);

impl Drop for Awaiting {
    fn drop(&mut self) {
        for entry in &self.0 {
            entry.awaited.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The threads leave when the timeline has ended; nothing is left to wait for otherwise.
        self.stop();
        for thread in self.threads.lock().drain(..) {
            let _ = thread.join();
        }
    }
}

impl Saved {
    fn new(folder: PathBuf, program: Option<ProgramFile>) -> Self {
        let mut files = program.into_iter().flat_map(|program| {
            let files = std::iter::once(program.file).chain(program.more_files);
            files.map(|file| folder.join(file)).collect::<Vec<_>>()
        });
        Self {
            program: files.next(),
            more_files: files.collect(),
            folder,
        }
    }
}

/// The part of `activity` that is in the `n`th file. Both are in milliseconds after `from`, where
/// the manifest begins, which describes `length` of them.
fn part_span(
    parts: &[Part],
    n: usize,
    (from, length): (u64, u64),
    activity: (u64, u64),
) -> (u64, u64) {
    let cut = |part: &Part| part.from_ms.clamp(from, from + length) - from;
    let begin = parts.get(n).map_or(0, cut);
    let end = parts.get(n + 1).map_or(length, cut);
    let start = activity.0.max(begin);
    (start, activity.1.min(end).max(start))
}

/// How sound is encoded that waits for the first picture of its source: better than any choice for
/// the video needs it.
fn waiting_sound(lossless: AudioFileFormat) -> (Vec<String>, SampleRate) {
    let args = lossless.codec_args(0, BitDepth::Bits24);
    (args, SampleRate::default())
}

/// How sound by itself is encoded in a replay buffer.
fn buffer_args(lossless: AudioFileFormat, depth: BitDepth) -> Vec<String> {
    let mut args = lossless.codec_args(0, depth);
    // Sound that is not compressed comes in the blocks that the encoder is given.
    if lossless == AudioFileFormat::Flac {
        args.extend(["-frame_size", "1024"].map(str::to_owned));
    }
    args
}

/// How to turn sound without loss that begins this late into a sound file as it is set.
fn sound_file_args(settings: &RecorderSettings, first_ms: u64) -> Vec<String> {
    let (mut args, rate) = settings.file_sound();
    args.extend(["-af".to_owned(), replay_padding(first_ms, rate)]);
    let container = settings.audio_files.container_args();
    args.extend(container.iter().map(|arg| (*arg).to_owned()));
    args
}

/// The filter that puts silence before the sound of a replay that begins this late. `aresample` can
/// do that as well, but makes all of it at once in memory.
fn replay_padding(first_ms: u64, rate: SampleRate) -> String {
    let samples = first_ms * u64::from(SAMPLE_RATE) / 1000;
    format!(
        "aresample=async=1:min_hard_comp=0.01,adelay=delays={samples}S:all=1,asetpts=N{},{}",
        rate.filter(),
        crate::pipeline::even_blocks(4096)
    )
}

/// The tracks with an audio stream of their own.
pub(crate) fn separate_streams(audio: &[AudioTrackSpec]) -> Vec<(SourceId, String)> {
    audio
        .iter()
        .filter(|spec| spec.record_separately)
        .map(|spec| (spec.source_id.clone(), spec.name.clone()))
        .collect()
}

/// How to copy media into a file of this kind. Both take every [`AudioCodec`](crate::AudioCodec);
/// older versions of ffmpeg call Opus and FLAC in MP4 an experiment, and want to be told that it is
/// meant.
fn container_args(container: Container, codec: Option<VideoCodec>) -> Vec<String> {
    let args: &[&str] = match (container, codec) {
        (Container::Mkv, _) => &["-c", "copy", "-f", "matroska"],
        // Apple's players know HEVC only by this name; others do not care.
        (Container::Mp4, Some(VideoCodec::Hevc)) => &[
            "-c",
            "copy",
            "-tag:v",
            "hvc1",
            "-strict",
            "experimental",
            "-f",
            "mp4",
            "-movflags",
            "+faststart",
        ],
        (Container::Mp4, _) => &[
            "-c",
            "copy",
            "-strict",
            "experimental",
            "-f",
            "mp4",
            "-movflags",
            "+faststart",
        ],
    };
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// Converts a recording to another file, which replaces it once it is complete.
fn replace_file(
    ffmpeg: &Ffmpeg,
    file: &Path,
    chapters: Option<String>,
    extension: &str,
    format: &[String],
) -> Result<PathBuf, RecorderError> {
    let folder = file.parent().unwrap_or(file);
    let size = file.metadata().map_or(0, |meta| meta.len());
    disk::require(folder, size + size / 50 + (16 << 20))?;
    let done = file.with_extension(extension);
    let temporary = file.with_extension(format!("part.{extension}"));
    let result = remux(ffmpeg, file, chapters, format, &temporary).and_then(|()| {
        fs::rename(&temporary, &done).map_err(RecorderError::io(format!(
            "cannot write {}",
            done.display()
        )))
    });
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if done != file {
        let _ = fs::remove_file(file);
    }
    Ok(done)
}

fn remux(
    ffmpeg: &Ffmpeg,
    from: &Path,
    chapters: Option<String>,
    format: &[String],
    to: &Path,
) -> Result<(), RecorderError> {
    let own = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    // Without copyts, a file whose picture begins late would be moved to the front.
    let mut args = own(&["-copyts", "-i", &file_argument(from)]);
    if chapters.is_some() {
        args.extend(own(&[
            "-f",
            "ffmetadata",
            "-i",
            "pipe:0",
            "-map_chapters",
            "1",
        ]));
    }
    args.extend(own(&["-map", "0", "-map_metadata", "0"]));
    args.extend_from_slice(format);
    args.push(file_argument(to));
    // Copying is limited by the disk: hours of recording take minutes.
    let limit = Duration::from_secs(3 * 3600);
    let input = chapters.unwrap_or_default();
    ffmpeg.run("completing the recording", args, input.as_bytes(), limit)?;
    Ok(())
}

/// Opens the sources of the program's sound.
fn open_mix(hub: &SourceHub, specs: &[AudioTrackSpec]) -> Vec<MixInput> {
    let open = |spec: &AudioTrackSpec| MixInput {
        spec: spec.clone(),
        source: hub.audio(&spec.source_id),
    };
    specs.iter().map(open).collect()
}

fn add_feeds(core: &Core, entry: &Arc<Entry>, inputs: Vec<Inputs>, position: u64) {
    let feeds = inputs.into_iter().enumerate().map(|(stream, inputs)| Feed {
        entry: entry.clone(),
        stream,
        inputs,
        limiter: Limiter::default(),
        position,
    });
    core.feeds.lock().extend(feeds);
}

/// Moves sound until the end of the timeline, and looks after the encoders.
fn pump_audio(core: &Core) {
    let mut checked = Instant::now();
    loop {
        let (until, last) = {
            let timeline = core.timeline.lock();
            let now = MediaClock::now().saturating_sub(AUDIO_DELAY);
            let until = sample_at(timeline.out_at_or_before(now));
            let last = timeline.end().is_some_and(|end| until >= sample_at(end));
            (until, last)
        };
        core.pump(until);
        if last {
            return;
        }
        // One that has ended is replaced at once, as everything until then is lost. Asking all of them
        // how they are is only needed for those that hang.
        let is_due = checked.elapsed() > Duration::from_millis(500);
        let entries = core.entries.lock().clone();
        for entry in entries {
            if let Some(track) = &mut *entry.track.lock()
                && (is_due || track.is_ending())
            {
                track.check(core.elapsed());
            }
        }
        if is_due {
            checked = Instant::now();
            let now = core.elapsed();
            core.forget_removed(now);
            core.watch_frames(now);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Notices when the pictures of a source have become larger for good.
#[derive(Debug, Default)]
struct Growth {
    /// A size, and since when it is that.
    candidate: Option<(CanvasSize, Duration)>,
}

impl Growth {
    /// The size to record from now on, if it is another than `size`.
    fn see(&mut self, size: CanvasSize, own: CanvasSize, at: Duration) -> Option<CanvasSize> {
        let pixels = |size: CanvasSize| f64::from(size.width) * f64::from(size.height);
        if pixels(own) < pixels(size) * GROWTH {
            self.candidate = None;
            return None;
        }
        match self.candidate {
            Some((candidate, since)) if candidate == own => {
                (at.saturating_sub(since) >= SETTLED).then_some(own)
            }
            _ => {
                self.candidate = Some((own, at));
                None
            }
        }
    }
}

/// Samples one source of pictures at a constant frame rate until the end of the timeline. Returns
/// the entry it recorded last.
fn record_pictures(
    core: &Arc<Core>,
    mut entry: Arc<Entry>,
    source: &VideoSource,
    sounds: &[Arc<AudioSource>],
    rate: FrameRate,
    since: Duration,
) -> Arc<Entry> {
    let entry_skips = entry.skips_unchanged();
    let new_converter = || Converter {
        compares: entry_skips,
        ..Converter::default()
    };
    let mut converter = new_converter();
    let mut growth = Growth::default();
    let mut sizes = 1;
    let mut index = rate.nearest(since);
    let mut size: Option<CanvasSize> = None;
    let mut only_sound = false;
    let mut last_picture = None;
    while !entry.is_removed() {
        let out = rate.time_of(index);
        let (media, stopped, current) = {
            let timeline = core.timeline.lock();
            let now = MediaClock::now().saturating_sub(VIDEO_DELAY);
            let current = rate.index_at(timeline.out_at_or_before(now));
            (timeline.media_at(out), timeline.is_stopped(), current)
        };
        let Some(media) = media else {
            if stopped {
                return entry;
            }
            thread::sleep(Duration::from_millis(5));
            continue;
        };
        let wait = (media + VIDEO_DELAY).saturating_sub(MediaClock::now());
        if !wait.is_zero() {
            // In pieces, as a pause may move the frame.
            thread::sleep(wait.min(Duration::from_millis(40)));
            continue;
        }
        if current >= index + rate.patience(CATCH_UP) {
            if size.is_some() {
                (entry.frames.skipped).fetch_add(current - index, Ordering::Relaxed);
            }
            index = current;
            continue;
        }
        index += 1;

        let frame = source.frame_at(media);
        let start_ms = out.as_millis() as u64;
        if frame.is_some() {
            entry.note(start_ms, rate.time_of(index).as_millis() as u64);
        }
        let grown = size.zip(frame.as_ref()).and_then(|(size, frame)| {
            let own = CanvasSize::new(frame.width(), frame.height()).even();
            growth.see(size, own, out).filter(|_| sizes < MAX_SIZES)
        });
        if let Some(grown) = grown {
            sizes += 1;
            growth = Growth::default();
            match core.grow(&entry, grown, rate, out) {
                Ok(Some(next)) => {
                    entry = next;
                    size = Some(grown);
                    converter = new_converter();
                    entry.note(start_ms, rate.time_of(index).as_millis() as u64);
                }
                Ok(None) => return entry,
                // It goes on as it was, with smaller pictures.
                Err(error) => log::warn!("{} keeps its size: {error}", entry.stem.display()),
            }
        }
        let size = match size {
            Some(size) => size,
            None => {
                let known = frame
                    .as_ref()
                    .map(|f| (f.width(), f.height()))
                    .or(source.size());
                let sound_waits = !only_sound
                    && out.saturating_sub(since) > WAIT_FOR_SIZE
                    && sounds.iter().any(|sound| sound.was_heard());
                let known = known.map(|(width, height)| CanvasSize::new(width, height).even());
                if known.is_none() && !sound_waits {
                    continue;
                }
                if let Err(error) = core.start_track(&entry, known.map(|size| (size, rate)), out) {
                    *entry.problem.lock() = Some(error.to_string());
                    core.plan.events.publish(RecorderEvent::Failed {
                        what: format!("recording {}", entry.stem.display()),
                        reason: error.to_string(),
                    });
                    return entry;
                }
                let Some(known) = known else {
                    only_sound = true;
                    continue;
                };
                *size.insert(known)
            }
        };
        let picture = frame.as_ref().map(VideoFrame::pts);
        entry.frames.add(last_picture == Some(picture));
        last_picture = Some(picture);
        let (picture, is_same) = converter.next(frame, size, rate);
        core.push_video(&entry, out, picture, is_same);
    }
    entry
}

/// Turns the frames of a source into NV12 of a fixed size.
#[derive(Default)]
struct Converter {
    compositor: Compositor,
    pool: BufferPool,
    black: Option<Bytes>,
    last: Option<(VideoFrame, Bytes)>,
    /// Whether to look for pictures that are the same as the one before.
    compares: bool,
    before: Option<Bytes>,
}

fn is_same_data(a: &Bytes, b: &Bytes) -> bool {
    // Nothing has to be read if it is the same memory.
    a.len() == b.len() && (a.as_ptr() == b.as_ptr() || a == b)
}

/// Whether both have the same bytes, padding included. That finds the usual case, a capture that sends a
/// picture again; whatever it misses is found once it is converted.
fn is_same_frame(a: &VideoFrame, b: &VideoFrame) -> bool {
    let shape = |frame: &VideoFrame| {
        (
            frame.width(),
            frame.height(),
            frame.format(),
            frame.stride(),
        )
    };
    shape(a) == shape(b) && is_same_data(a.data(), b.data())
}

impl Converter {
    /// The next picture, and whether it is known to be the same as the one before, which is only looked at
    /// if it `compares`. Comparing stops at the first difference and reads the memory once if there is
    /// none, which is less work than converting the picture.
    fn next(
        &mut self,
        frame: Option<VideoFrame>,
        size: CanvasSize,
        rate: FrameRate,
    ) -> (Bytes, bool) {
        if !self.compares {
            return (self.convert(frame, size, rate), false);
        }
        if let Some((last, picture)) = &mut self.last
            && let Some(frame) = &frame
            && let Some(before) = &self.before
            // Black may have been on in between.
            && before.as_ptr() == picture.as_ptr()
            && is_same_frame(last, frame)
        {
            // The older one can be used for something new.
            last.clone_from(frame);
            return (picture.clone(), true);
        }
        let picture = self.convert(frame, size, rate);
        let before = self.before.replace(picture.clone());
        let is_same = before.is_some_and(|before| is_same_data(&before, &picture));
        (picture, is_same)
    }

    fn convert(&mut self, frame: Option<VideoFrame>, size: CanvasSize, rate: FrameRate) -> Bytes {
        let Some(frame) = frame else {
            let raw = RawVideo {
                width: size.width,
                height: size.height,
                rate,
            };
            return self.black.get_or_insert_with(|| black(raw)).clone();
        };
        if let Some((last, picture)) = &self.last
            && last.data().as_ptr() == frame.data().as_ptr()
            && (last.pts(), last.width(), last.height())
                == (frame.pts(), frame.width(), frame.height())
        {
            return picture.clone();
        }
        let own_size = CanvasSize::new(frame.width(), frame.height());
        let is_yuv = matches!(frame.format(), PixelFormat::Nv12 | PixelFormat::I420);
        let picture = if own_size == size && is_yuv {
            // Only padding between rows has to go, or the planes of the colors have to be woven.
            let packed =
                frame.format() == PixelFormat::Nv12 && frame.stride() == size.width as usize;
            if packed && frame.data().len() == size.width as usize * size.height as usize * 3 / 2 {
                frame.data().clone()
            } else {
                let mut data = self.pool.take();
                // It has no way to fail for a frame that exists.
                let _ = frame.convert_into(PixelFormat::Nv12, &mut data);
                self.pool.share(data)
            }
        } else {
            let fitting = own_size == size && frame.format() == PixelFormat::Bgra8;
            let fitted = match fitting {
                true => frame.clone(),
                false => self.compositor.fit(&frame, size, Rgb::new(0, 0, 0)),
            };
            let mut data = self.pool.take();
            bgra_to_nv12(Purpose::Recording, &fitted, &mut data);
            self.pool.share(data)
        };
        self.last = Some((frame, picture.clone()));
        picture
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_grows_only_when_its_size_has_settled() {
        let mut growth = Growth::default();
        let small = CanvasSize::new(320, 180);
        let large = CanvasSize::new(1280, 720);
        let ms = Duration::from_millis;
        let mut see = |size, at| growth.see(small, size, ms(at));
        assert_eq!(see(small, 0), None);
        // A window that is being dragged.
        assert_eq!(see(CanvasSize::new(640, 360), 100), None);
        assert_eq!(see(CanvasSize::new(800, 450), 900), None);
        assert_eq!(see(large, 1000), None);
        assert_eq!(see(large, 1900), None);
        // It was only for a moment.
        assert_eq!(see(small, 1950), None);
        assert_eq!(see(large, 2000), None);
        assert_eq!(see(large, 3000), Some(large));
        // Not worth a file.
        assert_eq!(see(CanvasSize::new(330, 186), 9000), None);
        assert_eq!(see(CanvasSize::new(330, 186), 19_000), None);
    }

    #[test]
    fn every_file_of_a_track_has_its_own_time() {
        let part = |from_ms| Part {
            file: PathBuf::new(),
            from_ms,
            starts_ms: 0,
        };
        let parts = [part(0), part(3000), part(5000)];
        let span = |n, activity| part_span(&parts, n, (0, 7000), activity);
        assert_eq!(span(0, (0, 7000)), (0, 3000));
        assert_eq!(span(1, (0, 7000)), (3000, 5000));
        assert_eq!(span(2, (0, 7000)), (5000, 7000));
        // It was on only during the second one.
        assert_eq!(span(0, (3500, 4000)), (3500, 3500));
        assert_eq!(span(1, (3500, 4000)), (3500, 4000));
        assert_eq!(part_span(&[part(0)], 0, (2000, 1000), (10, 900)), (10, 900));
    }

    #[test]
    fn pictures_of_the_right_size_are_only_repacked() {
        let (width, height) = (4u32, 4u32);
        let data: Vec<u8> = (0..24).map(|n| n * 9).collect();
        let frame = VideoFrame::packed(
            width,
            height,
            PixelFormat::I420,
            data.clone(),
            Duration::ZERO,
        )
        .unwrap();
        let size = CanvasSize::new(width, height);
        let picture = Converter::default().convert(Some(frame), size, FrameRate::FPS_30);
        assert_eq!(picture[..16], data[..16], "the brightness is not touched");
        let woven: Vec<u8> = (0..4).flat_map(|n| [data[16 + n], data[20 + n]]).collect();
        assert_eq!(picture[16..], woven[..]);
    }

    #[test]
    fn the_slightest_change_is_seen_and_the_same_bytes_are_not() {
        let size = CanvasSize::new(4, 4);
        let frame = |data: Vec<u8>, ms| {
            let at = Duration::from_millis(ms);
            Some(VideoFrame::packed(4, 4, PixelFormat::Bgra8, data, at).unwrap())
        };
        let grey = vec![128; 64];
        let mut changed = grey.clone();
        changed[60..63].fill(136);
        let mut converter = Converter {
            compares: true,
            ..Converter::default()
        };
        let mut look = |frame: Option<VideoFrame>| converter.next(frame, size, FrameRate::FPS_30).1;
        assert!(!look(None), "nothing was before");
        assert!(look(None));
        let first = frame(grey.clone(), 1);
        assert!(!look(first.clone()));
        assert!(look(first), "the source sent nothing new");
        assert!(look(frame(grey.clone(), 2)), "it sent the same again");
        assert!(!look(frame(changed.clone(), 3)), "one pixel is different");
        assert!(look(frame(changed, 4)));
        assert!(!look(frame(grey.clone(), 5)));
        assert!(!look(None), "the source has ended");
        assert!(!look(frame(grey.clone(), 6)), "and is back with the same");
        // Another way to the same picture.
        let nv12 = converter
            .next(frame(grey.clone(), 7), size, FrameRate::FPS_30)
            .0;
        let nv12 = VideoFrame::packed(4, 4, PixelFormat::Nv12, nv12.to_vec(), Duration::ZERO);
        assert!(converter.next(nv12.ok(), size, FrameRate::FPS_30).1);

        let mut plain = Converter::default();
        for ms in 1..4 {
            let (_, is_same) = plain.next(frame(grey.clone(), ms), size, FrameRate::FPS_30);
            assert!(!is_same, "nobody asked");
        }
        assert!(plain.before.is_none());
    }

    #[test]
    fn sound_that_is_encoded_again_later_has_no_loss() {
        use BitDepth::{Bits16, Bits24};
        let (flac, wav) = (AudioFileFormat::Flac, AudioFileFormat::Wav);
        let flac24 = "-c:a flac -sample_fmt s32 -bits_per_raw_sample 24";
        let waiting = |lossless| {
            let (args, rate) = waiting_sound(lossless);
            assert_eq!(rate, SampleRate::Hz48000);
            args.join(" ")
        };
        assert_eq!(waiting(flac), flac24);
        assert_eq!(waiting(wav), "-c:a pcm_s24le");
        let buffer = |lossless, depth| buffer_args(lossless, depth).join(" ");
        assert_eq!(buffer(flac, Bits24), format!("{flac24} -frame_size 1024"));
        // For an ffmpeg without FLAC. The option is unknown to it.
        assert_eq!(buffer(wav, Bits16), "-c:a pcm_s16le");
        assert_eq!(buffer(wav, Bits24), "-c:a pcm_s24le");
    }

    /// What ffprobe says about the sound of a file: codec, sample rate, bits and length.
    fn sound_of(file: &Path) -> (String, u32, u32, f64) {
        let entries = "stream=codec_name,sample_rate,bits_per_raw_sample:format=duration";
        let output = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "a:0", "-of", "json"])
            .args(["-show_entries", entries])
            .arg(file)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", file.display());
        assert!(output.stderr.is_empty(), "{}", file.display());
        let found: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let stream = &found["streams"][0];
        let number = |value: &serde_json::Value| value.as_str().and_then(|v| v.parse::<f64>().ok());
        (
            stream["codec_name"].as_str().unwrap_or_default().to_owned(),
            number(&stream["sample_rate"]).unwrap_or_default() as u32,
            number(&stream["bits_per_raw_sample"]).unwrap_or_default() as u32,
            number(&found["format"]["duration"]).unwrap_or_default(),
        )
    }

    /// Reads a file to its end, as a player does.
    fn plays(ffmpeg: &Ffmpeg, file: &Path) {
        let args = ["-xerror", "-i", &file_argument(file), "-f", "null", "-"];
        let limit = Duration::from_secs(20);
        ffmpeg.run("playing", args, &[], limit).unwrap();
    }

    /// Every combination of the settings for sound, with the arguments a recording has. It needs
    /// nothing but ffmpeg and ffprobe, and leaves nothing outside of its temporary folder.
    #[test]
    #[ignore = "runs ffmpeg"]
    fn every_kind_of_sound_is_written_and_opens() {
        use crate::encoder::{AudioCodec, BitDepth, Pace, Quality};
        use crate::pipeline::{Output, Pipeline, SoundStart, VideoPart};
        let ffmpeg = Ffmpeg::locate(None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let picture = Bytes::from(vec![100; 64 * 64 * 3 / 2]);
        let video = VideoPart {
            raw: RawVideo {
                width: 64,
                height: 64,
                rate: FrameRate::FPS_30,
            },
            encoder: Encoder {
                backend: Backend::Software,
                codec: VideoCodec::H264,
                device: None,
            },
            quality: Quality::Small,
            pace: Pace::Even,
            share: 1,
        };
        // A second of a tone.
        let record = |video: Option<&VideoPart>, output, (codec_args, rate)| {
            let part = AudioPart {
                titles: vec!["Tone".into()],
                codec_args,
                rate,
            };
            let start = SoundStart {
                from: Some(0),
                earlier: None,
            };
            let pipeline = Pipeline::start(&ffmpeg, video, &part, output, start).unwrap();
            for n in 0..30 {
                if video.is_some() {
                    pipeline.push_video(FrameRate::FPS_30.time_of(n), picture.clone());
                }
                let tone = |i: u64| [((n * 1600 + i) as f32 * 0.0576).sin() * 0.3; 2];
                let tone: Vec<_> = (0..1600).map(tone).collect();
                pipeline.push_audio(0, n * 1600, &tone);
            }
            pipeline.finish().unwrap();
        };
        let check = |what: &str, file: &Path, codec: &str, rate: u32, bits: Option<u32>| {
            let found = sound_of(file);
            plays(&ffmpeg, file);
            println!(
                "{what:<36} {} {} {} {:.3} s",
                found.0, found.1, found.2, found.3
            );
            assert_eq!((&*found.0, found.1), (codec, rate), "{what}");
            assert!(bits.is_none_or(|bits| bits == found.2), "{what}: {found:?}");
            assert!((found.3 - 1.0).abs() < 0.08, "{what}: {found:?}");
        };
        let mut settings = RecorderSettings::default();
        for (depth, rate) in BitDepth::ALL
            .into_iter()
            .flat_map(|depth| SampleRate::ALL.map(|rate| (depth, rate)))
        {
            settings.audio_bits = depth;
            settings.audio_file_bits = depth;
            settings.audio_rate = rate;
            let about = format!("{} bit {} Hz", depth.bits(), rate.hertz());
            for codec in AudioCodec::ALL {
                settings.audio_codec = codec;
                let mkv = dir.path().join("a.mkv");
                let sound = settings.video_sound();
                let hertz = sound.1.hertz();
                record(Some(&video), Output::Matroska(mkv.clone()), sound);
                let bits = codec.is_lossless().then_some(depth.bits());
                let name = codec.name().to_lowercase();
                check(
                    &format!("MKV {} {about}", codec.name()),
                    &mkv,
                    &name,
                    hertz,
                    bits,
                );
                let args = container_args(Container::Mp4, Some(VideoCodec::H264));
                let mp4 = replace_file(&ffmpeg, &mkv, None, "mp4", &args).unwrap();
                check(
                    &format!("MP4 {} {about}", codec.name()),
                    &mp4,
                    &name,
                    hertz,
                    bits,
                );
            }
            for format in AudioFileFormat::ALL {
                settings.audio_files = format;
                let end = format.extension();
                let file = dir.path().join(format!("a.{end}"));
                let sound = settings.file_sound();
                let hertz = sound.1.hertz();
                record(None, Output::AudioFile(file.clone(), format), sound);
                let codec = match (format, depth) {
                    (AudioFileFormat::Flac, _) => "flac",
                    (AudioFileFormat::Wav, BitDepth::Bits16) => "pcm_s16le",
                    (AudioFileFormat::Wav, BitDepth::Bits24) => "pcm_s24le",
                    (AudioFileFormat::Mp3, _) => "mp3",
                    (AudioFileFormat::M4a, _) => "aac",
                    (AudioFileFormat::Ogg | AudioFileFormat::Opus, _) => "opus",
                };
                // ffprobe has no raw bits for WAV with 16.
                let bits = (format == AudioFileFormat::Flac).then_some(depth.bits());
                check(
                    &format!("{} {about}", format.name()),
                    &file,
                    codec,
                    hertz,
                    bits,
                );
                // As a replay is saved.
                let raw = dir.path().join("raw.mkv");
                let args = sound_file_args(&settings, 0);
                for lossless in [AudioFileFormat::Flac, AudioFileFormat::Wav] {
                    let ring = buffer_args(lossless, settings.audio_file_bits);
                    let sound = (ring, SampleRate::default());
                    record(None, Output::Matroska(raw.clone()), sound);
                    let saved = dir.path().join(format!("replay.{end}"));
                    remux(&ffmpeg, &raw, None, &args, &saved).unwrap();
                    let what = format!("replay {} {about}", format.name());
                    check(&what, &saved, codec, hertz, bits);
                    // As sound that waited for a picture until the end.
                    let waited = dir.path().join(format!("w.{}", lossless.extension()));
                    let output = Output::AudioFile(waited.clone(), lossless);
                    record(None, output, waiting_sound(lossless));
                    let done = replace_file(&ffmpeg, &waited, None, end, &args).unwrap();
                    let what = format!("waited {} {about}", format.name());
                    check(&what, &done, codec, hertz, bits);
                }
            }
        }
    }
}
