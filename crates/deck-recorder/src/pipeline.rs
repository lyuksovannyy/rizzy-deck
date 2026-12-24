//! One running ffmpeg: raw frames and samples in, a file or encoded packets out.
//!
//! Feeding never blocks. A thread of its own writes to ffmpeg, from a queue with room for what piles
//! up while an encoder starts or the disk is busy. When the queue is full, video frames are dropped
//! and counted, never sound.

use crate::audio::Stereo;
use crate::encoder::{AudioFileFormat, Encoder, INPUT_ARGS, Quality};
use crate::error::RecorderError;
use crate::ffmpeg::{Ffmpeg, last_words, wait};
use crate::mkv::{Demuxer, Item, RawVideo, feed_block, feed_header};
use crate::timeline::time_of_sample;
use bytes::Bytes;
use flume::{Receiver, Sender};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Video waiting for the encoder: over a second of 1080p60.
const MAX_QUEUED_VIDEO: u64 = 256 << 20;
/// Sound waiting for the encoder. If this much piles up, ffmpeg does not work any more.
const MAX_QUEUED_AUDIO: u64 = 64 << 20;
/// An ffmpeg that takes nothing for this long is stuck.
const STALL: Duration = Duration::from_secs(20);

/// The picture part of a pipeline.
#[derive(Debug, Clone)]
pub(crate) struct VideoPart {
    pub raw: RawVideo,
    pub encoder: Encoder,
    pub quality: Quality,
}

/// The sound part of a pipeline: one stream for each title.
#[derive(Debug, Clone, Default)]
pub(crate) struct AudioPart {
    pub titles: Vec<String>,
    pub codec_args: Vec<String>,
}

pub(crate) type PacketSink = Box<dyn FnMut(Item) + Send>;

/// Where the result goes.
pub(crate) enum Output {
    Matroska(PathBuf),
    AudioFile(PathBuf, AudioFileFormat),
    Packets(PacketSink),
}

enum Input {
    Video(Duration, Bytes, u64),
    Audio(u8, Duration, Vec<u8>),
}

#[derive(Default)]
struct Shared {
    queued_video: AtomicU64,
    queued_audio: AtomicU64,
    dropped: AtomicU64,
    /// The bits of an `f32`; zero for unknown.
    speed: AtomicU32,
    /// Everything was written, so that the end of ffmpeg is no failure.
    complete: AtomicBool,
    broken: AtomicBool,
    progress: Mutex<Option<Instant>>,
    messages: Mutex<VecDeque<String>>,
}

/// A running ffmpeg.
pub(crate) struct Pipeline {
    input: Option<Sender<Input>>,
    shared: Arc<Shared>,
    child: Child,
    writer: Option<JoinHandle<()>>,
    readers: Vec<JoinHandle<()>>,
    has_video: bool,
}

/// The whole command line after the program.
pub(crate) fn arguments(
    video: Option<&VideoPart>,
    audio: &AudioPart,
    output: &Output,
) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let own = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    args.extend(own(&[
        "-nostats",
        "-stats_period",
        "0.5",
        "-progress",
        "pipe:2",
    ]));
    if let Some(video) = video {
        args.extend(video.encoder.device_args());
    }
    args.extend(own(&INPUT_ARGS));
    if let Some(VideoPart {
        raw,
        encoder,
        quality,
    }) = video
    {
        args.extend(own(&["-map", "0:v"]));
        args.extend(encoder.output_args(*quality, (raw.width, raw.height), raw.rate));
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
        // Fills gaps with silence; in a file also from its beginning to the first sound.
        let start = match output {
            Output::Packets(_) => "",
            _ => ":first_pts=0",
        };
        args.push("-af".to_owned());
        args.push(format!("aresample=async=1:min_hard_comp=0.01{start}"));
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
                    Box::new(move || read_messages(stderr, &shared)),
                )?);
            }
            if let (Some(stdout), Some(sink)) = (child.stdout.take(), packets) {
                readers.push(spawn(
                    "deck-ffmpeg-out",
                    Box::new(move || read_packets(stdout, sink)),
                )?);
            }
            let stdin = child.stdin.take();
            let header = feed_header(video.map(|video| video.raw), audio.titles.len());
            let shared = shared.clone();
            spawn(
                "deck-ffmpeg-in",
                Box::new(move || {
                    if let Some(stdin) = stdin {
                        write_input(stdin, &header, &rx, &shared);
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
            child,
            writer: Some(writer),
            readers,
            has_video: video.is_some(),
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
        if queued > 0 && queued + size > MAX_QUEUED_VIDEO {
            self.shared.queued_video.fetch_sub(size, Ordering::Relaxed);
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.send(Input::Video(at, picture, size));
        true
    }

    /// Adds a picture that is in memory anyway, however many are waiting.
    pub fn push_shared_video(&self, at: Duration, picture: Bytes) {
        self.send(Input::Video(at, picture, 0));
    }

    /// Adds sound for the given audio stream, beginning at a sample of the recording.
    pub fn push_audio(&self, stream: usize, at: u64, samples: &[Stereo]) {
        let mut data = Vec::with_capacity(samples.len() * 8);
        for value in samples.as_flattened() {
            data.extend_from_slice(&value.to_le_bytes());
        }
        let size = data.len() as u64;
        self.shared.queued_audio.fetch_add(size, Ordering::Relaxed);
        let track = stream as u8 + if self.has_video { 2 } else { 1 };
        self.send(Input::Audio(track, time_of_sample(at), data));
    }

    /// Frames there was no room for.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// How fast ffmpeg says it is, once it knows.
    pub fn speed(&self) -> Option<f32> {
        let speed = f32::from_bits(self.shared.speed.load(Ordering::Relaxed));
        (speed > 0.0).then_some(speed)
    }

    /// Why it no longer works, if so.
    pub fn failure(&mut self) -> Option<String> {
        let stuck = self
            .shared
            .progress
            .lock()
            .is_some_and(|since| since.elapsed() > STALL)
            || self.shared.queued_audio.load(Ordering::Relaxed) > MAX_QUEUED_AUDIO;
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

fn write_input(stdin: ChildStdin, header: &[u8], input: &Receiver<Input>, shared: &Shared) {
    #[cfg(target_os = "linux")]
    {
        // The default of 64 kB means dozens of switches between the programs for each frame. More
        // than this needs privileges, and failing only costs some speed.
        let _ = rustix::pipe::fcntl_setpipe_size(&stdin, 1 << 20);
    }
    // Collects the small headers; frames are larger than the buffer and go straight through.
    let mut out = BufWriter::with_capacity(16 << 10, stdin);
    let mut write = || -> std::io::Result<()> {
        out.write_all(header)?;
        out.flush()?;
        for item in input {
            *shared.progress.lock() = Some(Instant::now());
            match item {
                Input::Video(at, data, size) => {
                    feed_block(&mut out, 1, at, &data)?;
                    shared.queued_video.fetch_sub(size, Ordering::Relaxed);
                }
                Input::Audio(track, at, data) => {
                    feed_block(&mut out, track, at, &data)?;
                    let size = data.len() as u64;
                    shared.queued_audio.fetch_sub(size, Ordering::Relaxed);
                }
            }
            if input.is_empty() {
                out.flush()?;
            }
            *shared.progress.lock() = None;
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

/// Reads the reports of `-progress` and keeps the last real messages.
fn read_messages(stderr: impl Read, shared: &Shared) {
    const KEYS: [&str; 11] = [
        "frame", "fps", "stream", "bitrate", "total", "out", "dup", "drop", "speed", "progress", "",
    ];
    for line in BufReader::new(stderr).split(b'\n') {
        let Ok(line) = line else {
            return;
        };
        let line = String::from_utf8_lossy(&line).trim().to_owned();
        if let Some((key, value)) = line.split_once('=')
            && !key.contains(' ')
            && KEYS.contains(&key.split('_').next().unwrap_or_default())
        {
            if key == "speed" {
                let speed = value.trim().trim_end_matches('x').trim();
                let speed: f32 = speed.parse().unwrap_or(0.0);
                shared.speed.store(speed.to_bits(), Ordering::Relaxed);
            }
            continue;
        }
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
    use crate::encoder::{AudioCodec, Backend, VideoCodec};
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
        }
    }

    fn audio(titles: &[&str]) -> AudioPart {
        AudioPart {
            titles: titles.iter().map(|t| (*t).to_owned()).collect(),
            codec_args: AudioCodec::Flac.args(0),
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
    }

    #[test]
    fn messages_are_told_from_progress() {
        let shared = Shared::default();
        let text = "frame=3\nout_time=00:00\nspeed=1.02x\n[x] bad option a=b\nprogress=end\n";
        read_messages(text.as_bytes(), &shared);
        assert_eq!(f32::from_bits(shared.speed.load(Ordering::Relaxed)), 1.02);
        assert_eq!(*shared.messages.lock(), ["[x] bad option a=b"]);
    }

    #[test]
    #[ignore = "needs ffmpeg"]
    fn writes_a_file_and_reports_failures() {
        let ffmpeg = Ffmpeg::locate(None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mkv");
        let output = Output::Matroska(path.clone());
        let pipeline = Pipeline::start(&ffmpeg, Some(&video()), &audio(&["a"]), output).unwrap();
        let picture = Bytes::from(vec![100; 64 * 64 * 3 / 2]);
        for n in 0..30 {
            assert!(pipeline.push_video(FrameRate::FPS_30.time_of(n), picture.clone()));
            pipeline.push_audio(0, n * 1600, &[[0.1; 2]; 1600]);
        }
        pipeline.finish().unwrap();
        assert!(path.metadata().unwrap().len() > 1000);

        let output = Output::Matroska(dir.path().join("missing/a.mkv"));
        let mut broken = Pipeline::start(&ffmpeg, Some(&video()), &audio(&[]), output).unwrap();
        broken.push_video(Duration::ZERO, picture);
        let end = Instant::now() + Duration::from_secs(5);
        while broken.failure().is_none() && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(broken.failure().unwrap().contains("No such file"));
        assert!(broken.finish().is_err());
    }
}
