//! One running ffmpeg: raw frames and samples in, a file or encoded packets out.
//!
//! Feeding never blocks. A thread of its own writes to ffmpeg, from a queue with room for what piles
//! up while an encoder starts or the disk is busy. When the queue is full, video frames are dropped
//! and counted, never sound.
//!
//! The sound of an output has no holes. What is missing before the first sound of a track that starts
//! late, or later on, is written as silence by that thread, a second at a time between what is live
//! and no faster than [`PIECE_EVERY`] allows: ffmpeg would take an hour of silence much faster than
//! it can encode it, and then nothing else until it has, while pictures get lost. The file then has
//! some of its sound further back than its pictures, which [`SOUND_DELAY`] is about. ffmpeg could
//! fill the hole itself (`aresample=async=1`), but makes the silence in one piece in memory, 3 GB for
//! an hour, and fails to beyond 46 minutes. It only gets to correct rounded times.

use crate::audio::Stereo;
use crate::encoder::{AudioFileFormat, Encoder, INPUT_ARGS, Pace, Quality, SampleRate};
use crate::error::RecorderError;
use crate::ffmpeg::{Ffmpeg, last_words, wait};
use crate::mkv::{Demuxer, Item, RawVideo, count_frames, feed_block, feed_header};
use crate::timeline::{SAMPLE_RATE, time_of_sample};
use bytes::Bytes;
use flume::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How much video may wait for the encoder. The graphics card can take a second to start, and longer
/// when the computer is busy.
const VIDEO_QUEUE: Duration = Duration::from_millis(1500);
/// The memory that takes at least and at most, for one encoder.
const VIDEO_QUEUE_BYTES: std::ops::RangeInclusive<u64> = (256 << 20)..=(1 << 30);
/// For all videos of a recording together, as long as each has the least.
const ALL_QUEUES_BYTES: u64 = 2 << 30;
/// Sound waiting for the encoder. If this much piles up, ffmpeg does not work any more.
const MAX_QUEUED_AUDIO: u64 = 64 << 20;
/// An ffmpeg that takes nothing for this long is stuck.
const STALL: Duration = Duration::from_secs(20);
/// Samples of silence written at once.
const SILENCE: u64 = SAMPLE_RATE as u64;
/// How often such a piece of old sound is written while live things come in: a hundred times as fast
/// as it plays, so an hour takes 36 seconds. Every encoder is several times faster.
const PIECE_EVERY: Duration = Duration::from_millis(10);
/// The bytes of a sample of a raw stream.
pub(crate) const SAMPLE_BYTES: usize = size_of::<Stereo>();
/// If there was more silence to write than this, the sound can be so far behind the pictures in the
/// file that players have trouble, and the finished file is worth sorting. ffmpeg's muxer waits this
/// long for a stream before it writes the others.
pub(crate) const SOUND_DELAY: Duration = Duration::from_secs(10);

/// The picture part of a pipeline.
#[derive(Debug, Clone)]
pub(crate) struct VideoPart {
    pub raw: RawVideo,
    pub encoder: Encoder,
    pub quality: Quality,
    pub pace: Pace,
    /// How many videos share the memory for pictures that wait.
    pub share: u64,
}

/// The sound part of a pipeline: one stream for each title.
#[derive(Debug, Clone, Default)]
pub(crate) struct AudioPart {
    pub titles: Vec<String>,
    pub codec_args: Vec<String>,
    /// What the output has. What comes in always has [`SAMPLE_RATE`].
    pub rate: SampleRate,
}

/// Where the sound of an output begins.
#[derive(Debug, Default)]
pub(crate) struct SoundStart {
    /// The sample at which every stream begins, with silence if there is nothing yet. With the first
    /// sound if absent.
    pub from: Option<u64>,
    /// Sound recorded before, for the first stream from that sample on: raw samples in blocks. It is
    /// closed at the end.
    pub earlier: Option<Receiver<Vec<u8>>>,
}

pub(crate) type PacketSink = Box<dyn FnMut(Item) + Send>;

/// Where the result goes.
pub(crate) enum Output {
    Matroska(PathBuf),
    AudioFile(PathBuf, AudioFileFormat),
    Packets(PacketSink),
}

enum Input {
    /// The time, and whether it counts for the queue and the speed.
    Video(Duration, Bytes, bool),
    /// The stream and its sample.
    Audio(usize, u64, Vec<u8>),
}

#[derive(Default)]
struct Shared {
    queued_video: AtomicU64,
    queued_audio: AtomicU64,
    dropped: AtomicU64,
    /// Pictures that were left out because they were the same as the one before.
    unchanged: AtomicU64,
    /// Pictures that were given to it and should be in the output, with fillers.
    accepted: AtomicU64,
    /// Pictures that came out as packets.
    encoded: AtomicU64,
    /// Whether old sound is being written, for which live sound has to wait.
    filling: AtomicBool,
    meter: Mutex<Meter>,
    /// Everything was written, so that the end of ffmpeg is no failure.
    complete: AtomicBool,
    broken: AtomicBool,
    /// ffmpeg says nothing more, so it has ended or is about to.
    silent: AtomicBool,
    progress: Mutex<Option<Instant>>,
    messages: Mutex<VecDeque<String>>,
}

/// The bytes of pictures that may wait.
fn queue_limit(raw: RawVideo, share: u64) -> u64 {
    let picture = f64::from(raw.width) * f64::from(raw.height) * 1.5;
    let bytes = picture * raw.rate.as_f64() * VIDEO_QUEUE.as_secs_f64();
    let (least, most) = VIDEO_QUEUE_BYTES.into_inner();
    let most = most.min(ALL_QUEUES_BYTES / share.max(1)).max(least);
    (bytes as u64).clamp(least, most)
}

/// Measures whether the encoder keeps up: what part of the pictures of the last seconds it took.
///
/// ffmpeg takes only a few pictures ahead of its encoder, so what it took is what it encoded, give or
/// take a constant number. Its own `speed` is of no use here, as that is the average since the start
/// with all waiting and pauses.
#[derive(Debug, Default)]
struct Meter {
    now: Reading,
    history: VecDeque<Reading>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Reading {
    /// The time of the last picture.
    at: Duration,
    /// Pictures there were, with those there was no room for.
    offered: u64,
    /// Pictures ffmpeg took.
    taken: u64,
}

impl Meter {
    /// How far back it looks, in recorded time, so that pauses do not count.
    const WINDOW: Duration = Duration::from_secs(4);
    const STEP: Duration = Duration::from_millis(250);

    fn offer(&mut self, at: Duration) {
        self.now.at = self.now.at.max(at);
        self.now.offered += 1;
        // Before the first one is taken, ffmpeg is still starting.
        let last = self.history.back();
        if self.now.taken > 0 && last.is_none_or(|last| last.at + Self::STEP <= self.now.at) {
            self.history.push_back(self.now);
            let limit = self.now.at.saturating_sub(Self::WINDOW);
            while self.history.get(1).is_some_and(|next| next.at <= limit) {
                self.history.pop_front();
            }
        }
    }

    /// 1 if it keeps up, less if not.
    fn speed(&self) -> Option<f32> {
        let (first, last) = (self.history.front()?, self.history.back()?);
        if last.at - first.at < Duration::from_secs(1) {
            return None;
        }
        let offered = (last.offered - first.offered).max(1) as f32;
        // More than all of them when it catches up.
        Some(((last.taken - first.taken) as f32 / offered).min(1.0))
    }
}

/// A running ffmpeg.
pub(crate) struct Pipeline {
    input: Option<Sender<Input>>,
    shared: Arc<Shared>,
    max_queued_video: u64,
    child: Child,
    writer: Option<JoinHandle<()>>,
    readers: Vec<JoinHandle<()>>,
}

/// The whole command line after the program.
pub(crate) fn arguments(
    video: Option<&VideoPart>,
    audio: &AudioPart,
    output: &Output,
) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let own = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    args.push("-nostats".to_owned());
    if let Some(video) = video {
        args.extend(video.encoder.device_args());
    }
    args.extend(own(&INPUT_ARGS));
    if let Some(VideoPart {
        raw,
        encoder,
        quality,
        pace,
        ..
    }) = video
    {
        args.extend(own(&["-map", "0:v"]));
        args.extend(encoder.paced_args(*quality, (raw.width, raw.height), raw.rate, *pace));
    }
    for (i, title) in audio.titles.iter().enumerate() {
        args.extend(own(&["-map", &format!("0:a:{i}")]));
        let first = if i == 0 { "default" } else { "0" };
        args.extend(own(&[&format!("-disposition:a:{i}"), first]));
        if !matches!(output, Output::AudioFile(..)) {
            args.push(format!("-metadata:s:a:{i}"));
            args.push(format!("title={title}"));
        }
    }
    if !audio.titles.is_empty() {
        args.extend(audio.codec_args.iter().cloned());
        // Gaps are filled before; this keeps rounded times from adding up.
        let start = match output {
            Output::Packets(_) => "",
            _ => ":first_pts=0",
        };
        let blocks = even_blocks(match output {
            Output::AudioFile(..) => 4096,
            _ => 1024,
        });
        args.push("-af".to_owned());
        args.push(format!(
            "aresample=async=1:min_hard_comp=0.01{start}{},{blocks}",
            audio.rate.filter()
        ));
    }
    args.extend(own(&["-max_muxing_queue_size", "4096"]));
    match output {
        Output::Matroska(path) => {
            args.extend(own(&["-f", "matroska", "-cluster_time_limit", "1000"]));
            args.extend(own(&["-flush_packets", "1"]));
            args.push(file_argument(path));
        }
        Output::AudioFile(path, format) => {
            args.extend(own(format.container_args()));
            args.push(file_argument(path));
        }
        Output::Packets(_) => {
            args.extend(own(&["-f", "matroska", "-cluster_time_limit", "200"]));
            args.extend(own(&["-flush_packets", "1", "pipe:1"]));
        }
    }
    args
}

/// The filter that makes blocks of this many samples, whatever comes in. The FLAC encoder takes the
/// size of the first block for all of them, and fails if it is below 16.
pub(crate) fn even_blocks(samples: u32) -> String {
    format!("asetnsamples=n={samples}:p=0")
}

/// A path as ffmpeg takes it: without the prefix, a name with a colon would be a protocol.
pub(crate) fn file_argument(path: &std::path::Path) -> String {
    format!("file:{}", path.display())
}

impl Pipeline {
    pub fn start(
        ffmpeg: &Ffmpeg,
        video: Option<&VideoPart>,
        audio: &AudioPart,
        output: Output,
        sound: SoundStart,
    ) -> Result<Self, RecorderError> {
        let args = arguments(video, audio, &output);
        log::debug!("ffmpeg {}", args.join(" "));
        let packets = match output {
            Output::Packets(sink) => Some(sink),
            _ => None,
        };
        let failed = || RecorderError::io("cannot start ffmpeg");
        let mut child = ffmpeg
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(match packets {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed())?;

        let shared = Arc::<Shared>::default();
        let (tx, rx) = flume::unbounded();
        let mut readers = Vec::new();
        let spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
            thread::Builder::new()
                .name(name.to_owned())
                .spawn(run)
                .map_err(failed())
        };
        let start = || -> Result<JoinHandle<()>, RecorderError> {
            if let Some(stderr) = child.stderr.take() {
                let shared = shared.clone();
                readers.push(spawn(
                    "deck-ffmpeg-log",
                    Box::new(move || {
                        read_messages(stderr, &shared);
                        shared.silent.store(true, Ordering::Relaxed);
                    }),
                )?);
            }
            if let (Some(stdout), Some(mut sink)) = (child.stdout.take(), packets) {
                let (shared, has_video) = (shared.clone(), video.is_some());
                let sink: PacketSink = Box::new(move |item| {
                    if let Item::Packet(packet) = &item
                        && has_video
                        && packet.track == 1
                    {
                        shared.encoded.fetch_add(1, Ordering::Relaxed);
                    }
                    sink(item);
                });
                readers.push(spawn(
                    "deck-ffmpeg-out",
                    Box::new(move || read_packets(stdout, sink)),
                )?);
            }
            let stdin = child.stdin.take();
            let header = feed_header(video.map(|video| video.raw), audio.titles.len());
            let mut earlier = sound.earlier;
            let first = if video.is_some() { 2 } else { 1 };
            let sounds = (0..audio.titles.len())
                .map(|stream| SoundWriter {
                    track: first + stream as u8,
                    position: sound.from,
                    waiting: VecDeque::new(),
                    earlier: earlier.take(),
                })
                .collect();
            let shared = shared.clone();
            spawn(
                "deck-ffmpeg-in",
                Box::new(move || {
                    if let Some(stdin) = stdin {
                        write_input(stdin, &header, &rx, sounds, &shared);
                    }
                }),
            )
        };
        let writer = match start() {
            Ok(writer) => writer,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        Ok(Self {
            input: Some(tx),
            shared,
            max_queued_video: video.map_or(0, |video| queue_limit(video.raw, video.share)),
            child,
            writer: Some(writer),
            readers,
        })
    }

    fn send(&self, input: Input) {
        if let Some(tx) = &self.input {
            // The writer only leaves early when ffmpeg is gone, which `failure` reports.
            let _ = tx.send(input);
        }
    }

    /// Adds an NV12 picture. Returns whether there was room for it.
    pub fn push_video(&self, at: Duration, picture: Bytes) -> bool {
        let size = picture.len() as u64;
        let queued = self.shared.queued_video.fetch_add(size, Ordering::Relaxed);
        let accepted = queued == 0 || queued + size <= self.max_queued_video;
        self.shared.meter.lock().offer(at);
        if accepted {
            self.shared.accepted.fetch_add(1, Ordering::Relaxed);
            self.send(Input::Video(at, picture, true));
        } else {
            self.shared.queued_video.fetch_sub(size, Ordering::Relaxed);
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
        }
        accepted
    }

    /// Notes a picture that the encoder does not need to get. For its speed that counts as done.
    pub fn leave_out(&self, at: Duration) {
        let mut meter = self.shared.meter.lock();
        meter.offer(at);
        meter.now.taken += 1;
        self.shared.unchanged.fetch_add(1, Ordering::Relaxed);
    }

    /// Adds a picture that is needed however many are waiting: one that stands for the time before the live
    /// ones, or the last one of all.
    pub fn push_filler(&self, at: Duration, picture: Bytes) {
        self.shared.accepted.fetch_add(1, Ordering::Relaxed);
        self.send(Input::Video(at, picture, false));
    }

    /// Adds sound for the given audio stream, beginning at a sample of the recording.
    pub fn push_audio(&self, stream: usize, at: u64, samples: &[Stereo]) {
        let mut data = Vec::with_capacity(samples.len() * 8);
        for value in samples.as_flattened() {
            data.extend_from_slice(&value.to_le_bytes());
        }
        let size = data.len() as u64;
        self.shared.queued_audio.fetch_add(size, Ordering::Relaxed);
        self.send(Input::Audio(stream, at, data));
    }

    #[cfg(test)]
    pub fn process_id(&self) -> u32 {
        self.child.id()
    }

    /// What ffmpeg has to say, also after the end.
    #[cfg(test)]
    pub fn messages(&self) -> impl Fn() -> Vec<String> + use<> {
        let shared = self.shared.clone();
        move || shared.messages.lock().iter().cloned().collect()
    }

    /// Frames there was no room for.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Frames ffmpeg took, nearly all of which are encoded.
    pub fn taken(&self) -> u64 {
        let taken = self.shared.meter.lock().now.taken;
        taken.saturating_sub(self.unchanged())
    }

    /// Frames that were left out as nothing had changed.
    pub fn unchanged(&self) -> u64 {
        self.shared.unchanged.load(Ordering::Relaxed)
    }

    /// Something to ask, after [`Self::finish`], how many of the pictures it had room for are not in
    /// the output. `file` is where that went, unless it was packets.
    pub fn losses(&self, file: Option<PathBuf>) -> impl FnOnce() -> u64 + Send + use<> {
        let shared = self.shared.clone();
        move || {
            let kept = match file {
                Some(file) => File::open(&file)
                    .and_then(|file| count_frames(BufReader::new(file), 1))
                    .inspect_err(|error| log::warn!("cannot read {}: {error}", file.display()))
                    .unwrap_or(0),
                None => shared.encoded.load(Ordering::Relaxed),
            };
            shared.accepted.load(Ordering::Relaxed).saturating_sub(kept)
        }
    }

    /// Whether [`Self::failure`] is worth asking at once. Cheap.
    pub fn is_ending(&self) -> bool {
        self.shared.broken.load(Ordering::Relaxed) || self.shared.silent.load(Ordering::Relaxed)
    }

    /// The part of the last seconds that was encoded in time, once that is known.
    pub fn speed(&self) -> Option<f32> {
        self.shared.meter.lock().speed()
    }

    /// Why it no longer works, if so.
    pub fn failure(&mut self) -> Option<String> {
        let stuck = self
            .shared
            .progress
            .lock()
            .is_some_and(|since| since.elapsed() > STALL)
            || (self.shared.queued_audio.load(Ordering::Relaxed) > MAX_QUEUED_AUDIO
                && !self.shared.filling.load(Ordering::Relaxed));
        if stuck {
            let _ = self.child.kill();
            return Some("ffmpeg stopped responding".to_owned());
        }
        let gone = self.shared.broken.load(Ordering::Relaxed)
            || matches!(self.child.try_wait(), Ok(Some(_)) | Err(_));
        gone.then(|| self.message())
    }

    fn message(&self) -> String {
        let messages = self.shared.messages.lock();
        last_words(messages.iter().map(String::as_str))
    }

    /// Writes what is still waiting, and waits until the output is complete.
    pub fn finish(mut self) -> Result<(), String> {
        self.input = None;
        while self.writer.as_ref().is_some_and(|w| !w.is_finished()) {
            if self.failure().is_some() {
                // Unblocks the writer.
                let _ = self.child.kill();
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        // The index of a long recording on a slow disk takes a while.
        let ended = wait(&mut self.child, Duration::from_secs(120));
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
        match ended {
            Ok(true) if self.shared.complete.load(Ordering::Relaxed) => Ok(()),
            Ok(_) => Err(self.message()),
            Err(error) => Err(format!("ffmpeg did not finish: {error}")),
        }
    }
}

impl Drop for Pipeline {
    /// Leaves no process behind if it was not finished. ffmpeg still completes its file as its input
    /// ends here.
    fn drop(&mut self) {
        self.input = None;
        if self.writer.is_some() && !matches!(self.child.try_wait(), Ok(Some(_))) {
            let waiting = wait(&mut self.child, Duration::from_secs(5));
            if let Err(error) = waiting {
                log::warn!("ffmpeg had to be killed: {error}");
            }
        }
    }
}

/// One stream of sound on its way into ffmpeg, without holes.
struct SoundWriter {
    /// Its number in the raw stream.
    track: u8,
    /// The sample up to which it is written; `None` before it has begun.
    position: Option<u64>,
    /// Live sound that has to wait until everything before it is written.
    waiting: VecDeque<(u64, Vec<u8>)>,
    earlier: Option<Receiver<Vec<u8>>>,
}

impl SoundWriter {
    /// Whether there is something to write before the next live sound. Earlier sound that is not
    /// needed to get there is still written at the end, when nothing more comes.
    fn is_behind(&self, at_end: bool) -> bool {
        !self.waiting.is_empty() || (at_end && self.earlier.is_some())
    }

    /// Writes live sound, or keeps it if it does not continue what is there.
    fn push(&mut self, at: u64, data: Vec<u8>, out: &mut impl Write, shared: &Shared) -> Written {
        let continues = self.position.is_none_or(|position| at <= position);
        if self.waiting.is_empty() && self.earlier.is_none() && continues {
            return self.write_live(at, &data, out, shared);
        }
        self.waiting.push_back((at, data));
        Ok(())
    }

    fn write_live(
        &mut self,
        at: u64,
        data: &[u8],
        out: &mut impl Write,
        shared: &Shared,
    ) -> Written {
        feed_block(out, self.track, time_of_sample(at), data)?;
        self.position = Some(at + (data.len() / SAMPLE_BYTES) as u64);
        let size = data.len() as u64;
        shared.queued_audio.fetch_sub(size, Ordering::Relaxed);
        Ok(())
    }

    /// Writes up to a second of what is waiting or missing. Waits up to `patience` for earlier sound.
    fn catch_up(
        &mut self,
        at_end: bool,
        patience: Duration,
        out: &mut impl Write,
        shared: &Shared,
    ) -> Written {
        let begin = self.position;
        while self.is_behind(at_end) && self.write_piece(patience, out, shared)? {
            let written = self.position.unwrap_or(0) - begin.unwrap_or(0);
            if begin.is_none() || written >= SILENCE {
                break;
            }
        }
        Ok(())
    }

    /// Writes the next piece of what is waiting or missing. Returns whether there was one; if not,
    /// it has waited up to `patience` for earlier sound.
    fn write_piece(
        &mut self,
        patience: Duration,
        out: &mut impl Write,
        shared: &Shared,
    ) -> std::io::Result<bool> {
        let target = self.waiting.front().map(|(at, _)| *at);
        let position = self.position.or(target).unwrap_or(0);
        if target.is_some_and(|target| target <= position)
            && let Some((at, data)) = self.waiting.pop_front()
        {
            // Whatever is left of it was not before this.
            self.earlier = None;
            self.write_live(at, &data, out, shared)?;
            return Ok(true);
        }
        let missing = target.map(|target| target - position);
        let mut block = Vec::new();
        if let Some(earlier) = &self.earlier {
            match earlier.recv_timeout(patience) {
                Ok(data) => block = data,
                Err(RecvTimeoutError::Timeout) => return Ok(false),
                Err(RecvTimeoutError::Disconnected) => self.earlier = None,
            }
        }
        if block.is_empty() {
            // Without a target there is nothing to be silent for.
            let samples = missing.unwrap_or(0).min(SILENCE);
            block.resize(samples as usize * SAMPLE_BYTES, 0);
        } else if let Some(missing) = missing {
            let room = usize::try_from(missing).unwrap_or(usize::MAX);
            block.truncate(room.saturating_mul(SAMPLE_BYTES));
        }
        if !block.is_empty() {
            feed_block(out, self.track, time_of_sample(position), &block)?;
            self.position = Some(position + (block.len() / SAMPLE_BYTES) as u64);
        }
        Ok(true)
    }
}

type Written = std::io::Result<()>;

fn write_input(
    stdin: ChildStdin,
    header: &[u8],
    input: &Receiver<Input>,
    mut sounds: Vec<SoundWriter>,
    shared: &Shared,
) {
    #[cfg(target_os = "linux")]
    {
        // The default of 64 kB means dozens of switches between the programs for each frame. More
        // than this needs privileges, and failing only costs some speed.
        let _ = rustix::pipe::fcntl_setpipe_size(&stdin, 1 << 20);
    }
    // Collects the small headers; frames are larger than the buffer and go straight through.
    let mut out = BufWriter::with_capacity(16 << 10, stdin);
    let mut write = || -> Written {
        out.write_all(header)?;
        out.flush()?;
        let mut open = true;
        let mut next_piece = Instant::now();
        loop {
            let behind = sounds.iter().any(|sound| sound.is_behind(!open));
            shared.filling.store(behind, Ordering::Relaxed);
            let item = match (open, behind) {
                (true, true) => input
                    .recv_deadline(next_piece)
                    .map_err(|error| match error {
                        RecvTimeoutError::Timeout => TryRecvError::Empty,
                        RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                    }),
                (true, false) => {
                    // Waiting for the next live thing is no stall.
                    *shared.progress.lock() = None;
                    input.recv().map_err(TryRecvError::from)
                }
                (false, true) => Err(TryRecvError::Disconnected),
                (false, false) => break,
            };
            *shared.progress.lock() = Some(Instant::now());
            open = !matches!(item, Err(TryRecvError::Disconnected));
            let live = item.is_ok();
            match item {
                Ok(Input::Video(at, data, counts)) => {
                    feed_block(&mut out, 1, at, &data)?;
                    if counts {
                        let size = data.len() as u64;
                        shared.queued_video.fetch_sub(size, Ordering::Relaxed);
                        shared.meter.lock().now.taken += 1;
                    }
                }
                Ok(Input::Audio(stream, at, data)) => {
                    if let Some(sound) = sounds.get_mut(stream) {
                        sound.push(at, data, &mut out, shared)?;
                    }
                }
                Err(_) => {}
            }
            // At the end nothing has to wait for it any more.
            if !open || Instant::now() >= next_piece {
                next_piece = Instant::now() + PIECE_EVERY;
                let patience = Duration::from_millis(if live { 0 } else { 5 });
                for sound in &mut sounds {
                    sound.catch_up(!open, patience, &mut out, shared)?;
                }
            }
            if input.is_empty() {
                out.flush()?;
            }
        }
        out.flush()
    };
    match write() {
        Ok(()) => shared.complete.store(true, Ordering::Relaxed),
        Err(error) => {
            log::debug!("writing to ffmpeg failed: {error}");
            shared.broken.store(true, Ordering::Relaxed);
        }
    }
    *shared.progress.lock() = None;
}

/// Keeps the last messages.
fn read_messages(stderr: impl Read, shared: &Shared) {
    for line in BufReader::new(stderr).split(b'\n') {
        let Ok(line) = line else {
            return;
        };
        let line = String::from_utf8_lossy(&line).trim().to_owned();
        if line.is_empty() {
            continue;
        }
        log::debug!("ffmpeg: {line}");
        let mut messages = shared.messages.lock();
        if messages.len() >= 30 {
            messages.pop_front();
        }
        messages.push_back(line);
    }
}

fn read_packets(stdout: impl Read, mut sink: PacketSink) {
    let mut demuxer = Demuxer::new(BufReader::with_capacity(256 << 10, stdout));
    loop {
        match demuxer.next() {
            Ok(Some(item)) => sink(item),
            Ok(None) => return,
            Err(error) => {
                log::debug!("the output of ffmpeg ended early: {error}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::{AudioCodec, Backend, BitDepth, VideoCodec};
    use crate::pacing::FrameRate;

    fn video() -> VideoPart {
        VideoPart {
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
        }
    }

    #[test]
    fn many_videos_share_the_memory_for_what_waits() {
        let raw = |width, height, fps| RawVideo {
            width,
            height,
            rate: FrameRate::whole(fps),
        };
        let screen = raw(3440, 1440, 60);
        let wanted = 3440 * 1440 * 3 / 2 * 90;
        assert_eq!([1, 2, 3].map(|n| queue_limit(screen, n)), [wanted; 3]);
        assert_eq!(queue_limit(screen, 4), 512 << 20);
        assert_eq!(queue_limit(screen, 40), 256 << 20, "never less");
        assert_eq!(queue_limit(raw(3840, 2160, 120), 1), 1 << 30);
        assert_eq!(queue_limit(raw(640, 480, 30), 1), 256 << 20);
    }

    fn audio(titles: &[&str]) -> AudioPart {
        AudioPart {
            titles: titles.iter().map(|t| (*t).to_owned()).collect(),
            codec_args: AudioCodec::Flac.args(0, BitDepth::Bits16),
            rate: SampleRate::default(),
        }
    }

    #[test]
    fn command_lines() {
        let line = |video: Option<&VideoPart>, audio: &AudioPart, output: Output| {
            arguments(video, audio, &output).join(" ")
        };
        let both = line(
            Some(&video()),
            &audio(&["Program", "Mic"]),
            Output::Matroska("/x/a b.mkv".into()),
        );
        assert!(
            both.contains("-f matroska -i pipe:0 -map 0:v -c:v libx264"),
            "{both}"
        );
        assert!(
            both.contains("-map 0:a:1 -disposition:a:1 0 -metadata:s:a:1 title=Mic"),
            "{both}"
        );
        assert!(
            both.contains("first_pts=0") && both.ends_with(" file:/x/a b.mkv"),
            "{both}"
        );
        let silent = line(
            Some(&video()),
            &audio(&[]),
            Output::Packets(Box::new(|_| ())),
        );
        assert!(
            !silent.contains("aresample") && silent.ends_with(" pipe:1"),
            "{silent}"
        );
        let output = Output::AudioFile("a.wav".into(), AudioFileFormat::Wav);
        let sound = line(None, &audio(&["x"]), output);
        assert!(
            !sound.contains("0:v") && sound.ends_with("-rf64 auto -f wav file:a.wav"),
            "{sound}"
        );
        assert!(!sound.contains("44100"), "{sound}");
        // The times are put right at the rate they are in, and the blocks are made last.
        let cd = AudioPart {
            rate: SampleRate::Hz44100,
            ..audio(&["x"])
        };
        let sound = line(None, &cd, Output::Matroska("a.mkv".into()));
        let filter = "first_pts=0,aresample=44100,asetnsamples=n=1024:p=0 ";
        assert!(sound.contains(filter), "{sound}");
    }

    #[test]
    fn the_last_messages_are_kept() {
        let shared = Shared::default();
        let text: String = (0..40).map(|n| format!("line {n}\n\n")).collect();
        read_messages(text.as_bytes(), &shared);
        let messages = shared.messages.lock();
        assert_eq!((messages.len(), messages[0].as_str()), (30, "line 10"));
    }

    /// The speed at the end of feeding `seconds` at 60 fps to an encoder that makes `fps`, with
    /// room for 80 frames.
    fn measured(meter: &mut Meter, from: u64, seconds: u64, fps: u64) -> Option<f32> {
        let rate = FrameRate::FPS_60;
        let (mut waiting, mut budget) = (0, 0);
        for n in from * 60..(from + seconds) * 60 {
            budget += fps;
            meter.offer(rate.time_of(n));
            if waiting < 80 {
                waiting += 1;
            }
            while budget >= 60 && waiting > 0 {
                meter.now.taken += 1;
                waiting -= 1;
                budget -= 60;
            }
            budget = budget.min(60);
        }
        meter.speed()
    }

    #[test]
    fn the_speed_says_whether_it_keeps_up() {
        let mut meter = Meter::default();
        assert_eq!(meter.speed(), None);
        let speed = measured(&mut meter, 0, 3, 60).unwrap();
        assert!(speed > 0.98, "{speed}");
        // A pause and a late start are only jumps in the clock on the wall, not here.
        assert!(measured(&mut meter, 3, 1, 90).unwrap() > 0.98);
        // First the queue grows, then frames are dropped; both count.
        for seconds in [6, 30] {
            let speed = measured(&mut Meter::default(), 3600, seconds, 30).unwrap();
            assert!((0.45..0.55).contains(&speed), "{speed} after {seconds} s");
        }
    }

    fn sound(position: Option<u64>, earlier: Option<Receiver<Vec<u8>>>) -> SoundWriter {
        SoundWriter {
            track: 1,
            position,
            waiting: VecDeque::new(),
            earlier,
        }
    }

    /// Everything written: the sample it begins at, its samples and the first byte.
    fn written(mut stream: &[u8]) -> Vec<(u64, usize, u8)> {
        let mut found = Vec::new();
        while !stream.is_empty() {
            // As `feed_block` writes it: 12 bytes, the time, 9 bytes, the head of the block.
            let micros = u64::from_be_bytes(stream[21..29].try_into().unwrap());
            let size = u64::from_be_bytes(stream[4..12].try_into().unwrap()) & !(1 << 56);
            let data = &stream[42..12 + size as usize];
            let sample = crate::timeline::sample_at(Duration::from_micros(micros));
            found.push((sample, data.len() / SAMPLE_BYTES, data[0]));
            stream = &stream[12 + size as usize..];
        }
        found
    }

    #[test]
    fn holes_are_filled_in_pieces_and_earlier_sound_goes_first() {
        let shared = Shared::default();
        let none = Duration::ZERO;
        let live = |samples: usize| vec![7; samples * SAMPLE_BYTES];
        let mut out = Vec::new();
        let mut writer = sound(Some(0), None);
        writer.push(100_000, live(960), &mut out, &shared).unwrap();
        writer.push(100_960, live(960), &mut out, &shared).unwrap();
        assert!(out.is_empty());
        while writer.is_behind(false) {
            assert!(writer.write_piece(none, &mut out, &shared).unwrap());
        }
        writer.push(101_920, live(960), &mut out, &shared).unwrap();
        assert_eq!(
            written(&out),
            [
                (0, 48_000, 0),
                (48_000, 48_000, 0),
                (96_000, 4000, 0),
                (100_000, 960, 7),
                (100_960, 960, 7),
                (101_920, 960, 7),
            ]
        );

        // Without a start it begins with the first sound.
        out.clear();
        let mut writer = sound(None, None);
        writer.push(100_000, live(960), &mut out, &shared).unwrap();
        assert_eq!(written(&out), [(100_000, 960, 7)]);

        // Earlier sound that ends too soon is followed by silence, and too much is cut off.
        for (blocks, want) in [
            (1, [(0, 40_000, 5), (40_000, 10_000, 0), (50_000, 960, 7)]),
            (2, [(0, 40_000, 5), (40_000, 10_000, 5), (50_000, 960, 7)]),
        ] {
            out.clear();
            let (tx, rx) = flume::bounded(4);
            let mut writer = sound(Some(0), Some(rx));
            assert!(!writer.is_behind(false), "live pictures come first");
            writer.push(50_000, live(960), &mut out, &shared).unwrap();
            assert!(!writer.write_piece(none, &mut out, &shared).unwrap());
            for _ in 0..blocks {
                tx.send(vec![5; 40_000 * SAMPLE_BYTES]).unwrap();
            }
            drop(tx);
            while writer.is_behind(true) {
                writer.write_piece(none, &mut out, &shared).unwrap();
            }
            assert_eq!(written(&out), want);
        }

        // If nothing live comes any more, it is written all the same.
        out.clear();
        let (tx, rx) = flume::bounded(4);
        let mut writer = sound(Some(0), Some(rx));
        tx.send(vec![5; 40_000 * SAMPLE_BYTES]).unwrap();
        drop(tx);
        while writer.is_behind(true) {
            writer.write_piece(none, &mut out, &shared).unwrap();
        }
        assert_eq!(written(&out), [(0, 40_000, 5)]);
    }

    #[test]
    #[ignore = "needs ffmpeg"]
    fn takes_sound_in_pieces_of_any_size() {
        let ffmpeg = Ffmpeg::locate(None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        for format in AudioFileFormat::ALL {
            let path = dir.path().join(format!("a.{}", format.extension()));
            let output = Output::AudioFile(path.clone(), format);
            let part = AudioPart {
                titles: vec!["a".into()],
                codec_args: format.codec_args(128, BitDepth::Bits24),
                rate: format.rate(SampleRate::Hz44100),
            };
            let start = SoundStart {
                from: Some(0),
                earlier: None,
            };
            let pipeline = Pipeline::start(&ffmpeg, None, &part, output, start).unwrap();
            let mut at = 0;
            for len in [6, 1, 76, 966].into_iter().chain([991; 50]) {
                pipeline.push_audio(0, at, &vec![[0.1; 2]; len]);
                at += len as u64;
                thread::sleep(Duration::from_millis(2));
            }
            pipeline.finish().unwrap();
            assert!(path.metadata().unwrap().len() > 1000, "{format:?}");
        }
    }

    #[test]
    #[ignore = "needs ffmpeg"]
    fn writes_a_file_and_reports_failures() {
        let ffmpeg = Ffmpeg::locate(None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mkv");
        let output = Output::Matroska(path.clone());
        let pipeline = Pipeline::start(
            &ffmpeg,
            Some(&video()),
            &audio(&["a"]),
            output,
            SoundStart::default(),
        )
        .unwrap();
        let picture = Bytes::from(vec![100; 64 * 64 * 3 / 2]);
        for n in 0..30 {
            assert!(pipeline.push_video(FrameRate::FPS_30.time_of(n), picture.clone()));
            pipeline.push_audio(0, n * 1600, &[[0.1; 2]; 1600]);
        }
        pipeline.finish().unwrap();
        assert!(path.metadata().unwrap().len() > 1000);

        let output = Output::Matroska(dir.path().join("missing/a.mkv"));
        let mut broken = Pipeline::start(
            &ffmpeg,
            Some(&video()),
            &audio(&[]),
            output,
            SoundStart::default(),
        )
        .unwrap();
        broken.push_video(Duration::ZERO, picture);
        let end = Instant::now() + Duration::from_secs(5);
        while broken.failure().is_none() && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(broken.failure().unwrap().contains("No such file"));
        assert!(broken.finish().is_err());
    }
}
