//! A recording, or the replay buffer, while it runs.
//!
//! Both work the same way and differ only in where the encoders put their output: into files or into
//! [`Ring`]s. A session has a [`Timeline`] that all of its tracks share. The program track gets the
//! frames of [`Program`]; every single picture source has a thread that samples it at a constant
//! frame rate; and one thread cuts the sound for all tracks out of the sample grids of the sources.
//! Everything is taken by its time, so all tracks agree to the frame and the sample, and a source
//! that is late, pauses or ends is black or silent for exactly that time.

use crate::audio::{Limiter, SpeechLog, Stereo};
use crate::compositor::{BufferPool, Compositor, bgra_to_nv12};
use crate::disk;
use crate::encoder::{AudioFileFormat, EncoderCatalog, VideoCodec};
use crate::error::RecorderError;
use crate::events::{Events, RecorderEvent};
use crate::ffmpeg::Ffmpeg;
use crate::hub::{AUDIO_DELAY, AudioSource, SourceHub, VIDEO_DELAY, VideoSource};
use crate::manifest::{
    Activity, CallInfo, Manifest, ManifestTrack, Mark, ProgramFile, Roster, TrackKind, TrackSource,
    chapters, merge_marks,
};
use crate::mkv::RawVideo;
use crate::naming::{date, ensure_id_folder, sanitize, unix_ms};
use crate::pacing::FrameRate;
use crate::pipeline::{AudioPart, file_argument};
use crate::program::{Format, FormatLock, Program, ProgramFrame};
use crate::ring::{Ring, Storage};
use crate::scene::CanvasSize;
use crate::settings::{Container, RecorderSettings};
use crate::setup::{AudioTrackSpec, IsoMedia, IsoSource};
use crate::timeline::{SAMPLE_RATE, Timeline, sample_at};
use crate::track::{Target, Track, TrackVideo, black};
use bytes::Bytes;
use deck_core::color::Rgb;
use deck_core::media::{MediaClock, PixelFormat, VideoFrame};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Sources get this long to deliver something before a session starts without them.
const WARM_UP: Duration = Duration::from_millis(1500);
/// The sound of a picture source is kept back this long for its first picture, whose size the
/// encoder has to know.
const WAIT_FOR_SIZE: Duration = Duration::from_secs(4);
/// The size of the file of a source that has sound but no picture.
const UNKNOWN_SIZE: CanvasSize = CanvasSize::new(1280, 720);
/// Never go back further than the sources remember.
const MAX_BACKLOG: u64 = 11 * SAMPLE_RATE as u64;
/// Samples handled at once: a fifth of a second.
const BLOCK: u64 = SAMPLE_RATE as u64 / 5;
/// The name of the program file without extension.
const PROGRAM_STEM: &str = "program";
/// The name of the file with all voices, as the call recorder calls it.
const VOICES_STEM: &str = "all audio";

/// Where a session puts its output.
pub(crate) enum Destination {
    /// Files in this folder.
    Folder(PathBuf),
    /// Buffers of this length, in memory or below this folder.
    Rings {
        length: Duration,
        folder: Option<PathBuf>,
    },
}

/// What a session is made of.
pub(crate) struct SessionPlan {
    pub destination: Destination,
    pub settings: RecorderSettings,
    pub catalog: EncoderCatalog,
    pub hub: SourceHub,
    pub events: Events,
    pub call: CallInfo,
    /// Whether to record the program.
    pub program: bool,
    pub audio: Vec<AudioTrackSpec>,
    pub sources: Vec<IsoSource>,
    /// The frame rate of the scene.
    pub rate: FrameRate,
}

struct MixInput {
    spec: AudioTrackSpec,
    source: Arc<AudioSource>,
}

/// A track with everything the manifest says about it.
struct Entry {
    id: String,
    /// `None` for the program and the mix of all voices.
    kind: Option<TrackKind>,
    label: String,
    user_id: Option<String>,
    source: Option<TrackSource>,
    /// The name of the file relative to the folder, without extension.
    stem: PathBuf,
    /// The names of its audio streams.
    streams: Vec<String>,
    /// `None` until its size is known.
    track: Mutex<Option<Track>>,
    ring: Mutex<Option<Arc<Ring>>>,
    size: Mutex<Option<CanvasSize>>,
    /// When there was a picture or sound, in milliseconds.
    seen: Mutex<Vec<(u64, u64)>>,
    speech: Mutex<SpeechLog>,
}

/// Interruptions shorter than this are not worth a mark.
const JOIN_MS: u64 = 500;

impl Entry {
    /// How its pictures are encoded.
    fn codec(&self) -> Option<VideoCodec> {
        Some(self.track.lock().as_ref()?.encoder()?.codec)
    }

    fn note(&self, start_ms: u64, end_ms: u64) {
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
    Separate(deck_core::media::SourceId),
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
    timeline: Mutex<Timeline>,
    entries: Mutex<Vec<Arc<Entry>>>,
    feeds: Mutex<Vec<Feed>>,
    mix: Mutex<Vec<MixInput>>,
    voices: Mutex<Vec<Arc<AudioSource>>>,
    marks: Mutex<Vec<Mark>>,
    /// Frames that were not even drawn.
    skipped: AtomicU64,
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

    /// Starts the encoder of an entry. `at` is the time in the session.
    fn start_track(
        &self,
        entry: &Entry,
        video: Option<(CanvasSize, FrameRate)>,
        at: Duration,
    ) -> Result<(), RecorderError> {
        let settings = &self.plan.settings;
        let is_video = video.is_some();
        let video = match video {
            Some((size, rate)) => {
                let size = size.even();
                *entry.size.lock() = Some(size);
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
                Some(TrackVideo {
                    raw,
                    encoders: encoders.into(),
                    quality: settings.quality,
                })
            }
            None => None,
        };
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
                    let format = settings.audio_files;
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
                let ring = Ring::new(*length, is_video, storage)
                    .map_err(RecorderError::io("cannot create the replay buffer"))?;
                let ring = Arc::new(ring);
                *entry.ring.lock() = Some(ring.clone());
                Target::Ring(ring)
            }
        };
        let codec_args = match (&self.plan.destination, is_video) {
            (_, true) => settings.audio_codec.args(settings.audio_bitrate),
            (Destination::Folder(_), false) => {
                settings.audio_files.codec_args(settings.audio_bitrate)
            }
            // Encoded once more when it is saved, to begin at exactly the right sample.
            (Destination::Rings { .. }, false) => {
                let mut args = AudioFileFormat::Flac.codec_args(0);
                args.extend(["-frame_size", "1024"].map(str::to_owned));
                args
            }
        };
        let track = Track::start(
            entry.stem.display().to_string(),
            self.ffmpeg().clone(),
            self.plan.events.clone(),
            target,
            video,
            AudioPart {
                titles: entry.streams.clone(),
                codec_args,
            },
            at,
        )?;
        *entry.track.lock() = Some(track);
        Ok(())
    }

    fn push_video(&self, entry: &Entry, at: Duration, picture: Bytes) {
        if let Some(track) = &*entry.track.lock() {
            track.push_video(at, picture);
        }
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
                for source in self.voices.lock().iter() {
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
        if !with_program && plan.sources.is_empty() {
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

        let sources = plan.sources.clone();
        let now = MediaClock::now();
        let start = lock
            .as_ref()
            .map_or(now, |lock| lock.format.next_frame(now));
        let core = Arc::new(Core {
            timeline: Mutex::new(Timeline::new(start)),
            entries: Mutex::default(),
            feeds: Mutex::default(),
            mix: Mutex::new(mix),
            voices: Mutex::default(),
            marks: Mutex::default(),
            skipped: AtomicU64::new(0),
            program_done: AtomicBool::new(!with_program),
            names: Mutex::default(),
            plan,
        });
        let session = Self {
            core,
            created_ms: unix_ms(),
            threads: Mutex::default(),
            lock: Mutex::new(lock),
        };
        if let Some(format) = session.format() {
            session.start_program(program, format)?;
        }
        for source in sources {
            session.add_source(&source)?;
        }
        let core = session.core.clone();
        let pump = spawn("deck-record-audio", move || pump_audio(&core))?;
        session.threads.lock().push(pump);
        drop((warming, sounds));
        Ok(session)
    }

    fn start_program(&self, program: &Program, format: Format) -> Result<(), RecorderError> {
        let core = self.core.clone();
        let mut streams = vec!["Program".to_owned()];
        let mut inputs = vec![Inputs::Mix];
        for spec in core.plan.audio.iter().filter(|s| s.record_separately) {
            streams.push(spec.name.clone());
            inputs.push(Inputs::Separate(spec.source_id.clone()));
        }
        if core.plan.audio.is_empty() {
            streams.clear();
            inputs.clear();
        }
        let entry = Arc::new(Entry {
            id: PROGRAM_STEM.to_owned(),
            kind: None,
            label: "Program".to_owned(),
            user_id: None,
            source: None,
            stem: core.unique(PROGRAM_STEM.into()),
            streams,
            track: Mutex::default(),
            ring: Mutex::default(),
            size: Mutex::default(),
            seen: Mutex::default(),
            speech: Mutex::default(),
        });
        core.start_track(&entry, Some((format.size, format.rate)), Duration::ZERO)?;
        core.entries.lock().push(entry.clone());
        add_feeds(&core, &entry, inputs, 0);

        let mut last = None;
        program.add_sink(Box::new(move |frame: &ProgramFrame<'_>| {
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
                    core.skipped.fetch_add(frame.skipped, Ordering::Relaxed);
                }
                last = Some(index);
                core.push_video(&entry, format.rate.time_of(index), frame.nv12());
            }
            true
        }));
        Ok(())
    }

    /// Records another source from now on. Its file starts with the session all the same.
    pub fn add_source(&self, source: &IsoSource) -> Result<(), RecorderError> {
        let core = &self.core;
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
            None => sanitize(&source.name).into(),
        };
        let stem = core.unique(folder.join(kind.file_stem()));
        let at = core.elapsed();
        let mut entry = Entry {
            id: stem.to_string_lossy().replace('\\', "/"),
            kind: Some(kind),
            label: source.label(),
            user_id: source.owner.as_ref().map(|owner| owner.user_id.clone()),
            source: Some(source.origin()),
            stem,
            streams: vec![source.name.clone()],
            track: Mutex::default(),
            ring: Mutex::default(),
            size: Mutex::default(),
            seen: Mutex::default(),
            speech: Mutex::default(),
        };
        match &source.media {
            IsoMedia::Audio { source, .. } => {
                let sound = core.plan.hub.audio(source);
                let entry = Arc::new(entry);
                core.start_track(&entry, None, at)?;
                core.entries.lock().push(entry.clone());
                let inputs = Inputs::Fixed(vec![sound.clone()]);
                add_feeds(core, &entry, vec![inputs], sample_at(at));
                if kind.is_voice() {
                    core.voices.lock().push(sound);
                    self.start_voice_mix(at)?;
                }
            }
            IsoMedia::Video { source, audio, fps } => {
                let sounds: Vec<_> = audio.iter().map(|id| core.plan.hub.audio(id)).collect();
                if sounds.is_empty() {
                    entry.streams.clear();
                }
                let entry = Arc::new(entry);
                let settings = &core.plan.settings;
                let rate = fps.unwrap_or_else(|| settings.source_rate(core.plan.rate));
                let pictures = core.plan.hub.video(source);
                core.entries.lock().push(entry.clone());
                if !sounds.is_empty() {
                    let inputs = vec![Inputs::Fixed(sounds.clone())];
                    add_feeds(core, &entry, inputs, sample_at(at));
                }
                let core = core.clone();
                let run = move || record_pictures(&core, &entry, &pictures, &sounds, rate, at);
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
        let entry = Arc::new(Entry {
            id: VOICES_STEM.to_owned(),
            kind: None,
            label: "All audio".to_owned(),
            user_id: None,
            source: None,
            stem: core.unique(VOICES_STEM.into()),
            streams: vec!["All audio".to_owned()],
            track: Mutex::default(),
            ring: Mutex::default(),
            size: Mutex::default(),
            seen: Mutex::default(),
            speech: Mutex::default(),
        });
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

    fn format(&self) -> Option<Format> {
        self.lock.lock().as_ref().map(|lock| lock.format)
    }

    pub fn pause(&self) {
        let at = self.boundary();
        self.core.timeline.lock().pause(at);
    }

    pub fn resume(&self) {
        let at = self.boundary();
        self.core.timeline.lock().resume(at);
    }

    pub fn is_paused(&self) -> bool {
        self.core.timeline.lock().is_paused()
    }

    /// Sets a mark and returns its time and name.
    pub fn mark(&self, label: Option<String>) -> (Duration, String) {
        let at = self.core.elapsed();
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
            dropped: self.core.skipped.load(Ordering::Relaxed),
            marks: self.core.marks.lock().len(),
            ..Stats::default()
        };
        let mut buffered: Option<Duration> = None;
        for entry in self.core.entries.lock().iter() {
            if let Some(ring) = &*entry.ring.lock() {
                let (held, bytes) = ring.buffered();
                stats.bytes += bytes;
                buffered = Some(buffered.map_or(held, |least| least.min(held)));
            }
            let Some(track) = &*entry.track.lock() else {
                continue;
            };
            stats.bytes += track.bytes();
            stats.dropped += track.dropped();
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
    fn files(&self, folder: &Path) -> Vec<(Arc<Entry>, Vec<PathBuf>)> {
        let entries = self.core.entries.lock().clone();
        let files = |entry: &Arc<Entry>| {
            let track = entry.track.lock();
            let files = track.as_ref().map_or(&[][..], Track::files);
            files
                .iter()
                .filter_map(|file| file.strip_prefix(folder).ok())
                .map(Path::to_owned)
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
        files: &[(Arc<Entry>, Vec<PathBuf>)],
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
        let name = |file: &PathBuf| {
            let parts: Vec<_> = file.iter().map(|part| part.to_string_lossy()).collect();
            parts.join("/")
        };
        let mut manifest = Manifest {
            kind: kind.to_owned(),
            call: self.core.plan.call.clone(),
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
        for (entry, files) in files {
            let Some(first) = files.first() else {
                continue;
            };
            let Some(kind) = entry.kind else {
                if entry.id == VOICES_STEM {
                    manifest.full_audio = Some(name(first));
                } else {
                    let size = entry.size.lock().unwrap_or(UNKNOWN_SIZE);
                    manifest.program = Some(ProgramFile {
                        file: name(first),
                        audio_streams: entry.streams.clone(),
                        width: size.width,
                        height: size.height,
                        more_files: files[1..].iter().map(name).collect(),
                    });
                }
                continue;
            };
            let activity = entry.activity(kind).window(from, length);
            let seen = entry.seen.lock().clone();
            let cut = |at: u64| at.clamp(from, from + length) - from;
            let start = seen.first().map_or(0, |span| cut(span.0));
            let end = seen.last().map_or(length, |span| cut(span.1));
            for (n, file) in files.iter().enumerate() {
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
                    duration_ms: end.saturating_sub(start),
                    bytes: size_of(&name(file)),
                    marks: activity.marks(),
                    source: entry.source.clone(),
                });
            }
            activities.push(activity);
        }
        if manifest.tracks.is_empty()
            && let Some(program) = &manifest.program
        {
            // A program that opens only `tracks` has something to play, too. Otherwise the program
            // would only double the sound of the single sources.
            manifest.tracks.push(ManifestTrack {
                id: PROGRAM_STEM.to_owned(),
                kind: TrackKind::StreamVideo,
                label: "Program".to_owned(),
                user_id: None,
                file: program.file.clone(),
                start_offset_ms: 0,
                duration_ms: length,
                bytes: size_of(&program.file),
                marks: Vec::new(),
                source: None,
            });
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
        for thread in self.threads.lock().drain(..) {
            let _ = thread.join();
        }
        let end = Instant::now() + Duration::from_secs(2);
        while !self.core.program_done.load(Ordering::Relaxed) && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        *self.lock.lock() = None;
        let Some(folder) = self.folder().map(Path::to_owned) else {
            return Err(RecorderError::NotRecording);
        };
        let entries = self.core.entries.lock().clone();
        let events = &self.core.plan.events;
        thread::scope(|scope| {
            for entry in &entries {
                let closing = entry.track.lock().as_mut().map(Track::close);
                scope.spawn(move || {
                    if let Some(Err(reason)) = closing.map(|closing| closing.finish()) {
                        events.publish(RecorderEvent::Failed {
                            what: format!("recording {}", entry.stem.display()),
                            reason,
                        });
                    }
                });
            }
        });

        let mut files = self.files(&folder);
        for (entry, files) in &mut files {
            let silent = !self.has_sound_since(entry, 0);
            files.retain(|file| {
                let path = folder.join(file);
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
            if entry.id != PROGRAM_STEM {
                continue;
            }
            for file in files {
                match self.convert(entry, &folder.join(&*file), chapters(&user_marks, length)) {
                    Ok(path) => {
                        if let Ok(relative) = path.strip_prefix(&folder) {
                            *file = relative.to_owned();
                        }
                    }
                    // The Matroska file is still there and complete.
                    Err(error) => {
                        self.core.plan.events.publish(RecorderEvent::Failed {
                            what: "completing the program recording".to_owned(),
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
                message: "no source delivered anything".to_owned(),
            });
        }
        let manifest = self.manifest("recording", &files, 0, length, roster, true);
        manifest.save(&folder)?;
        Ok(Saved {
            program: manifest.program.map(|program| folder.join(program.file)),
            folder,
        })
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

    /// Adds chapters and changes the file format, if there is a need for either. Returns the file
    /// that takes the place of `file`.
    fn convert(
        &self,
        entry: &Entry,
        file: &Path,
        chapters: Option<String>,
    ) -> Result<PathBuf, RecorderError> {
        let container = self.core.plan.settings.container;
        if chapters.is_none() && container == Container::Mkv {
            return Ok(file.to_owned());
        }
        let format = container_args(container, entry.codec());
        let extension = match container {
            Container::Mkv => "mkv",
            Container::Mp4 => "mp4",
        };
        replace_file(self.core.ffmpeg(), file, chapters, extension, &format)
    }

    /// The time in the session.
    pub fn now(&self) -> Duration {
        self.core.elapsed()
    }

    /// Saves the last `length` up to `end` into `folder`, while the buffer goes on.
    pub fn save_replay(
        &self,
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
        while Instant::now() < deadline
            && rings
                .iter()
                .any(|(_, ring)| ring.end_ms() + missing < end_ms)
        {
            thread::sleep(Duration::from_millis(20));
        }
        let mut cutoff = Ring::cutoff_ms(end_ms, length);
        if let Some(earliest) = self.earliest(&rings) {
            // A buffer that is still filling up.
            cutoff = cutoff.max(earliest);
        }
        let mut files: Vec<(Arc<Entry>, Vec<PathBuf>)> = Vec::new();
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
            let saved = self.complete_replay(&entry, &raw, folder, (cutoff, end_ms))?;
            files.push((entry, vec![saved]));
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
        Ok(Saved {
            program: manifest.program.map(|program| folder.join(program.file)),
            folder: folder.to_owned(),
        })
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
        (from, to): (u64, u64),
    ) -> Result<PathBuf, RecorderError> {
        let settings = &self.core.plan.settings;
        let is_program = entry.id == PROGRAM_STEM;
        let (extension, args) = if entry.size.lock().is_none() {
            let format = settings.audio_files;
            let mut args = format.codec_args(settings.audio_bitrate);
            let pad = "aresample=async=1:min_hard_comp=0.01:first_pts=0";
            args.extend(["-af", pad].map(str::to_owned));
            args.extend(format.container_args().iter().map(|arg| (*arg).to_owned()));
            (format.extension(), args)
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

impl Drop for Session {
    fn drop(&mut self) {
        // The threads leave when the timeline has ended; nothing is left to wait for otherwise.
        self.stop();
        for thread in self.threads.lock().drain(..) {
            let _ = thread.join();
        }
    }
}

/// How to copy media into a file of this kind.
fn container_args(container: Container, codec: Option<VideoCodec>) -> Vec<String> {
    let args: &[&str] = match (container, codec) {
        (Container::Mkv, _) => &["-c", "copy", "-f", "matroska"],
        // Apple's players know HEVC only by this name; others do not care.
        (Container::Mp4, Some(VideoCodec::Hevc)) => &[
            "-c",
            "copy",
            "-tag:v",
            "hvc1",
            "-f",
            "mp4",
            "-movflags",
            "+faststart",
        ],
        (Container::Mp4, _) => &["-c", "copy", "-f", "mp4", "-movflags", "+faststart"],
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
        if checked.elapsed() > Duration::from_millis(500) {
            checked = Instant::now();
            let at = core.elapsed();
            let entries = core.entries.lock().clone();
            for entry in entries {
                if let Some(track) = &mut *entry.track.lock() {
                    track.check(at);
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Samples one source of pictures at a constant frame rate until the end of the timeline.
fn record_pictures(
    core: &Core,
    entry: &Entry,
    source: &VideoSource,
    sounds: &[Arc<AudioSource>],
    rate: FrameRate,
    since: Duration,
) {
    let mut converter = Converter::default();
    let mut index = rate.nearest(since);
    let mut size: Option<CanvasSize> = None;
    loop {
        let out = rate.time_of(index);
        let (media, stopped, current) = {
            let timeline = core.timeline.lock();
            let now = MediaClock::now().saturating_sub(VIDEO_DELAY);
            let current = rate.index_at(timeline.out_at_or_before(now));
            (timeline.media_at(out), timeline.is_stopped(), current)
        };
        let Some(media) = media else {
            if stopped {
                return;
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
        if current >= index + 2 {
            if size.is_some() {
                core.skipped.fetch_add(current - index, Ordering::Relaxed);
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
        let size = match size {
            Some(size) => size,
            None => {
                let known = frame
                    .as_ref()
                    .map(|f| (f.width(), f.height()))
                    .or(source.size());
                let sound_waits = out.saturating_sub(since) > WAIT_FOR_SIZE
                    && sounds.iter().any(|sound| sound.was_heard());
                let chosen = match known {
                    Some((width, height)) => CanvasSize::new(width, height).even(),
                    None if sound_waits => UNKNOWN_SIZE,
                    None => continue,
                };
                if let Err(error) = core.start_track(entry, Some((chosen, rate)), out) {
                    core.plan.events.publish(RecorderEvent::Failed {
                        what: format!("recording {}", entry.stem.display()),
                        reason: error.to_string(),
                    });
                    return;
                }
                *size.insert(chosen)
            }
        };
        core.push_video(entry, out, converter.convert(frame, size, rate));
    }
}

/// Turns the frames of a source into NV12 of a fixed size.
#[derive(Default)]
struct Converter {
    compositor: Compositor,
    pool: BufferPool,
    black: Option<Bytes>,
    last: Option<(VideoFrame, Bytes)>,
}

impl Converter {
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
        let picture = if own_size == size && frame.format() == PixelFormat::Nv12 {
            // Only padding between rows has to go.
            let packed = frame.stride() == size.width as usize;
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
            bgra_to_nv12(&fitted, &mut data);
            self.pool.share(data)
        };
        self.last = Some((frame, picture.clone()));
        picture
    }
}
