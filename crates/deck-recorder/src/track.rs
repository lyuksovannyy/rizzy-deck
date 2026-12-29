//! One output of a session, which survives the end of its encoder.
//!
//! A graphics driver can be updated or crash in the middle of a recording. The track then goes on
//! with the next encoder in a new file, `name_2.mkv`, that begins with black and silence, so that it
//! also starts at the beginning of the session and lines up with everything else.

use crate::audio::Stereo;
use crate::encoder::{AudioFileFormat, Encoder, EncoderCatalog, Pace, Quality};
use crate::error::RecorderError;
use crate::events::{Events, RecorderEvent};
use crate::ffmpeg::Ffmpeg;
use crate::mkv::RawVideo;
use crate::pacing::FrameRate;
use crate::pipeline::{AudioPart, Output, Pipeline, SOUND_DELAY, SoundStart, VideoPart};
use crate::ring::Ring;
use crate::still::{Compared, Skipper};
use crate::timeline::sample_at;
use bytes::Bytes;
use flume::Receiver;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Give up after this many encoders in one session.
const MAX_STARTS: usize = 6;
/// Real frames can be this far behind the time at which an encoder is replaced.
const PADDING_MARGIN: Duration = Duration::from_millis(250);

/// The times of black frames for the part of a file from `from` to `at`: one at its beginning, which
/// lasts, and one shortly before the first real frame, so that nobody has to fade from hours ago. It
/// stays clear of that frame: if both fell on the same frame of the grid, ffmpeg would move the real
/// one, and with it all that follow, to the next.
fn padding(from: Duration, at: Duration, rate: FrameRate) -> Vec<Duration> {
    let margin = PADDING_MARGIN.max(rate.interval() * 2);
    let mut times = Vec::new();
    if from + rate.interval() * 2 <= at {
        times.push(from);
    }
    if from + margin * 2 <= at {
        times.push(at - margin);
    }
    times
}

/// Where a track goes.
#[derive(Clone)]
pub(crate) enum Target {
    Matroska(PathBuf),
    AudioFile(PathBuf, AudioFileFormat),
    Ring(Arc<Ring>),
}

/// The pictures of a track.
#[derive(Debug, Clone)]
pub(crate) struct TrackVideo {
    pub raw: RawVideo,
    /// The encoders to use, one after the other.
    pub encoders: VecDeque<Encoder>,
    pub quality: Quality,
    /// The videos that are recorded together, and share the memory for pictures that wait.
    pub share: u64,
    /// To leave out pictures that are the same as the one before, with encoders of which this says that
    /// they can be used for that.
    pub skipping: Option<EncoderCatalog>,
}

/// A black picture for an encoder.
pub(crate) fn black(raw: RawVideo) -> Bytes {
    let luma = raw.width as usize * raw.height as usize;
    let mut picture = vec![16; luma * 3 / 2];
    picture[luma..].fill(128);
    picture.into()
}

/// One output and the encoder that makes it.
pub(crate) struct Track {
    name: String,
    ffmpeg: Ffmpeg,
    events: Events,
    target: Target,
    video: Option<TrackVideo>,
    audio: AudioPart,
    pipeline: Option<Pipeline>,
    /// Frames before this time are covered by the padding.
    video_from: Duration,
    starts: usize,
    files: Vec<PathBuf>,
    /// For every file the time from which on it has what came in.
    begins: Vec<Duration>,
    /// Frames that are in no file. What failed encoders had taken is added when that is known.
    dropped: Arc<AtomicU64>,
    /// Frames that failed encoders had taken.
    taken: u64,
    /// Decides what is left out, if the encoder in use is one for that.
    skipper: Option<Skipper<Bytes>>,
    /// Pictures that were not given to failed encoders, as nothing had changed.
    unchanged: u64,
    /// Whether any of its files may have an uneven frame rate.
    is_uneven: bool,
    /// Pipelines that failed and are completing what they have.
    closing: Vec<JoinHandle<()>>,
    problem: Option<String>,
    /// Whether a file has sound far behind its pictures.
    unsorted: bool,
}

/// What a track begins with, when it does not begin at its start.
#[derive(Default)]
pub(crate) struct Before {
    /// Where its output begins, for a buffer. Files always begin at zero, and buffers with the first
    /// thing that comes if this is absent.
    pub from: Option<Duration>,
    /// Sound recorded before, from there on.
    pub sound: Option<Receiver<Vec<u8>>>,
}

impl Track {
    /// Starts it at `at`, the time in the session.
    #[expect(clippy::too_many_arguments)]
    pub fn start(
        name: String,
        ffmpeg: Ffmpeg,
        events: Events,
        target: Target,
        video: Option<TrackVideo>,
        audio: AudioPart,
        at: Duration,
        before: Before,
    ) -> Result<Self, RecorderError> {
        let mut track = Self {
            name,
            ffmpeg,
            events,
            target,
            video,
            audio,
            pipeline: None,
            video_from: Duration::ZERO,
            starts: 0,
            files: Vec::new(),
            begins: Vec::new(),
            dropped: Arc::default(),
            taken: 0,
            skipper: None,
            unchanged: 0,
            is_uneven: false,
            closing: Vec::new(),
            problem: None,
            unsorted: false,
        };
        track.start_pipeline(at, before)?;
        Ok(track)
    }

    fn start_pipeline(&mut self, at: Duration, before: Before) -> Result<(), RecorderError> {
        self.starts += 1;
        let part = |path: &PathBuf| match self.starts {
            1 => path.clone(),
            n => {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let extension = path.extension().unwrap_or_default().to_string_lossy();
                path.with_file_name(format!("{stem}_{n}.{extension}"))
            }
        };
        let (output, file) = match &self.target {
            Target::Matroska(path) => {
                let path = part(path);
                (Output::Matroska(path.clone()), Some(path))
            }
            Target::AudioFile(path, format) => {
                let path = part(path);
                (Output::AudioFile(path.clone(), *format), Some(path))
            }
            Target::Ring(ring) => {
                let ring = ring.clone();
                (Output::Packets(Box::new(move |item| ring.push(item))), None)
            }
        };
        let mut skips = false;
        let video =
            match &self.video {
                Some(video) => {
                    let encoder = video.encoders.front().cloned().ok_or_else(|| {
                        RecorderError::NoEncoder {
                            codec: "video".to_owned(),
                            reason: "every encoder failed".to_owned(),
                        }
                    })?;
                    skips = self.can_skip(video, &encoder);
                    Some(VideoPart {
                        raw: video.raw,
                        encoder,
                        quality: video.quality,
                        pace: match skips {
                            true => Pace::Changes {
                                has_all_keys: matches!(self.target, Target::Ring(_)),
                            },
                            false => Pace::Even,
                        },
                        share: video.share,
                    })
                }
                None => None,
            };
        let from = before.from.or(file.is_some().then_some(Duration::ZERO));
        let sound = SoundStart {
            from: from.map(sample_at),
            earlier: before.sound,
        };
        let pipeline = Pipeline::start(&self.ffmpeg, video.as_ref(), &self.audio, output, sound)?;
        if let Some((video, from)) = video.as_ref().zip(from) {
            let picture = black(video.raw);
            for time in padding(from, at, video.raw.rate) {
                pipeline.push_filler(time, picture.clone());
                self.video_from = time + video.raw.rate.interval();
            }
            self.unsorted |= !self.audio.titles.is_empty() && at > from + SOUND_DELAY;
        }
        self.begins.extend(file.is_some().then_some(at));
        self.files.extend(file);
        self.pipeline = Some(pipeline);
        // Nothing is in the new output yet.
        self.skipper = skips.then(Skipper::default);
        self.is_uneven |= skips;
        Ok(())
    }

    /// Whether unchanged pictures are left out with this encoder. Says so if they should be and cannot.
    fn can_skip(&self, video: &TrackVideo, encoder: &Encoder) -> bool {
        let Some(catalog) = &video.skipping else {
            return false;
        };
        let can = catalog.is_prompt(encoder);
        if !can {
            self.events.publish(RecorderEvent::Failed {
                what: format!("skipping unchanged frames of {}", self.name),
                reason: format!("{encoder} cannot do it here, so all frames are recorded"),
            });
        }
        can
    }

    /// Adds an NV12 picture; one there is no room for is counted as dropped. One that is the same as the
    /// one before is left out if this track does that.
    pub fn push_video(&mut self, at: Duration, picture: Bytes, compared: Compared) {
        match &self.pipeline {
            Some(pipeline) if at >= self.video_from => {
                let Some(skipper) = &mut self.skipper else {
                    pipeline.push_video(at, picture);
                    return;
                };
                if skipper.wants(at, &picture, compared) {
                    skipper.note(at, pipeline.push_video(at, picture));
                } else {
                    pipeline.leave_out(at);
                }
            }
            // The padding has this moment already, or no encoder works any more.
            _ => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Adds sound beginning at a sample of the session.
    pub fn push_audio(&self, stream: usize, at: u64, samples: &[Stereo]) {
        if let Some(pipeline) = &self.pipeline {
            pipeline.push_audio(stream, at, samples);
        }
    }

    /// Whether an encoder has ended, so that [`Self::check`] has something to do.
    pub fn is_ending(&self) -> bool {
        self.pipeline.as_ref().is_some_and(Pipeline::is_ending)
    }

    /// Replaces an encoder that failed. `at` is the current time in the session.
    pub fn check(&mut self, at: Duration) {
        let Some(reason) = self.pipeline.as_mut().and_then(Pipeline::failure) else {
            return;
        };
        log::warn!("{}: {reason}", self.name);
        if let Some(pipeline) = self.pipeline.take() {
            let dropped = self.dropped.clone();
            dropped.fetch_add(pipeline.dropped(), Ordering::Relaxed);
            self.taken += pipeline.taken();
            self.unchanged += pipeline.unchanged();
            let losses = pipeline.losses(self.files.last().cloned());
            let has_video = self.video.is_some();
            let finish = move || {
                let _ = pipeline.finish();
                if has_video {
                    dropped.fetch_add(losses(), Ordering::Relaxed);
                }
            };
            let thread = std::thread::Builder::new().name("deck-ffmpeg-end".into());
            self.closing.extend(thread.spawn(finish));
        }
        if let Some(video) = &mut self.video
            && video.encoders.len() > 1
        {
            video.encoders.pop_front();
        }
        let restarted = if self.starts < MAX_STARTS {
            self.start_pipeline(at, Before::default())
                .map_err(|error| error.to_string())
        } else {
            Err("it failed too often".to_owned())
        };
        match restarted {
            Ok(()) => {
                let file = self.files.last().and_then(|file| file.file_name());
                self.events.publish(RecorderEvent::EncoderReplaced {
                    track: self.name.clone(),
                    reason,
                    file: file.map(|name| name.to_string_lossy().into_owned()),
                    encoder: self.encoder().map(ToString::to_string),
                });
            }
            Err(error) => {
                let reason = format!("{reason}; {error}");
                self.problem = Some(reason.clone());
                self.events.publish(RecorderEvent::Failed {
                    what: format!("recording {}", self.name),
                    reason,
                });
            }
        }
    }

    /// The encoder in use.
    pub fn encoder(&self) -> Option<&Encoder> {
        self.video.as_ref()?.encoders.front()
    }

    /// Frames there was no room for, and frames that were lost with an encoder.
    pub fn dropped(&self) -> u64 {
        let gone = self.dropped.load(Ordering::Relaxed);
        gone + self.pipeline.as_ref().map_or(0, Pipeline::dropped)
    }

    /// Frames the encoders took, with those that failed later on.
    pub fn taken(&self) -> u64 {
        self.taken + self.pipeline.as_ref().map_or(0, Pipeline::taken)
    }

    /// Frames that were left out as nothing had changed.
    pub fn unchanged(&self) -> u64 {
        self.unchanged + self.pipeline.as_ref().map_or(0, Pipeline::unchanged)
    }

    /// Whether frames were left out in any of its files, or would have been.
    pub fn is_uneven(&self) -> bool {
        self.is_uneven
    }

    /// Why it records nothing more.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Whether sound of a file is so far behind its pictures that the file should be sorted.
    pub fn is_unsorted(&self) -> bool {
        self.unsorted
    }

    /// The part of the last seconds that was encoded in time.
    pub fn speed(&self) -> Option<f32> {
        self.pipeline.as_ref()?.speed()
    }

    /// The files so far.
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    /// The times from which on the files have pictures and sound. Before, they are black and silent.
    pub fn begins(&self) -> &[Duration] {
        &self.begins
    }

    /// The size of its files.
    pub fn bytes(&self) -> u64 {
        let size = |path: &PathBuf| path.metadata().map_or(0, |meta| meta.len());
        self.files.iter().map(size).sum()
    }

    /// Takes the encoder out, to be finished without holding up others.
    pub fn close(&mut self) -> Closing {
        // The file ends with its last picture, also if that was left out.
        let last = self.skipper.take().and_then(|mut skipper| skipper.finish());
        if let Some((pipeline, (at, picture))) = self.pipeline.as_ref().zip(last) {
            pipeline.push_filler(at, picture);
        }
        Closing {
            pipeline: self.pipeline.take(),
            earlier: std::mem::take(&mut self.closing),
            problem: self.problem.take(),
        }
    }
}

/// The end of a track.
pub(crate) struct Closing {
    pipeline: Option<Pipeline>,
    earlier: Vec<JoinHandle<()>>,
    problem: Option<String>,
}

impl Closing {
    /// Waits until its files are complete.
    pub fn finish(self) -> Result<(), String> {
        let result = self.pipeline.map_or(Ok(()), Pipeline::finish);
        for thread in self.earlier {
            let _ = thread.join();
        }
        self.problem.map_or(result, Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::{
        AudioCodec, BitDepth, EncoderCatalog, EncoderPreference, SampleRate, VideoCodec,
    };
    use crate::timeline::SAMPLE_RATE;
    use std::process::Command;
    use std::time::Instant;

    #[test]
    fn padding_stays_clear_of_the_first_frame() {
        let ntsc = FrameRate::new(30_000, 1001).unwrap();
        for rate in [FrameRate::FPS_30, FrameRate::FPS_60, ntsc] {
            for index in (0..400).chain([rate.nearest(Duration::from_secs(4 * 3600))]) {
                let at = rate.time_of(index);
                let times = padding(Duration::ZERO, at, rate);
                assert_eq!(times.is_empty(), index < 2);
                assert!(times.len() <= 2, "however late it is");
                if let Some(last) = times.last() {
                    assert!(*last + rate.interval() < at, "{last:?} for {at:?}");
                    assert!(at - *last < PADDING_MARGIN * 2);
                    assert_eq!(times[0], Duration::ZERO);
                }
            }
        }
    }

    /// The most memory a process has used, in megabytes.
    #[cfg(target_os = "linux")]
    fn peak_memory(id: u32) -> Option<u64> {
        let status = std::fs::read_to_string(format!("/proc/{id}/status")).ok()?;
        let line = status.lines().find(|line| line.starts_with("VmHWM"))?;
        let kilobytes: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kilobytes >> 10)
    }

    /// Not measured on other systems.
    #[cfg(not(target_os = "linux"))]
    fn peak_memory(_: u32) -> Option<u64> {
        None
    }

    /// Records three seconds of 1080p60 and a beep, from an hour after the start of the session on.
    #[test]
    #[ignore = "runs ffmpeg"]
    fn a_track_that_starts_after_an_hour_is_complete() {
        const SECONDS: u64 = 3;
        let rate = FrameRate::FPS_60;
        let ffmpeg = Ffmpeg::locate(None).unwrap();
        let catalog = EncoderCatalog::new(ffmpeg.clone());
        let pick = |preference| {
            let encoders = catalog.pick(VideoCodec::H264, preference, (1920, 1080));
            encoders.unwrap().into()
        };
        let raw = RawVideo {
            width: 1920,
            height: 1080,
            rate,
        };
        let dir = tempfile::tempdir().unwrap();
        for (name, hours, encoders) in [
            ("best", 1.0, Some(pick(EncoderPreference::Auto))),
            ("software", 1.0, Some(pick(EncoderPreference::Software))),
            // The silence is complete while pictures still come in.
            ("sooner", 0.03, Some(pick(EncoderPreference::Software))),
            ("sound", 1.0, None),
        ] {
            let start = Duration::from_secs_f64(3600.0 * hours);
            let has_video = encoders.is_some();
            let path = dir.path().join(match has_video {
                true => format!("{name}.mkv"),
                false => format!("{name}.flac"),
            });
            let video = encoders.map(|encoders| TrackVideo {
                raw,
                encoders,
                quality: Quality::Small,
                share: 1,
                skipping: None,
            });
            let (target, codec_args) = match has_video {
                true => (
                    Target::Matroska(path.clone()),
                    AudioCodec::Aac.args(192, BitDepth::Bits16),
                ),
                false => (
                    Target::AudioFile(path.clone(), AudioFileFormat::Flac),
                    AudioFileFormat::Flac.codec_args(0, BitDepth::Bits16),
                ),
            };
            let audio = AudioPart {
                titles: vec!["Beep".into()],
                codec_args,
                rate: SampleRate::default(),
            };
            let before = Before::default();
            let events = Events::new();
            let mut track = Track::start(
                name.into(),
                ffmpeg.clone(),
                events,
                target,
                video,
                audio,
                start,
                before,
            )
            .unwrap();
            let white: Bytes = vec![200; 1920 * 1080 * 3 / 2].into();
            let begun = Instant::now();
            let mut peak = 0;
            for n in 0..SECONDS * 60 {
                let at = start + rate.time_of(n);
                std::thread::sleep((at - start).saturating_sub(begun.elapsed()));
                if has_video {
                    track.push_video(at, white.clone(), Compared::default());
                }
                track.push_audio(0, sample_at(start) + n * 800, &[[0.5; 2]; 800]);
                if let Some(pipeline) = &track.pipeline {
                    peak = peak_memory(pipeline.process_id()).unwrap_or(peak).max(peak);
                }
                track.check(at);
            }
            assert_eq!((track.dropped(), track.files().len()), (0, 1), "{name}");
            assert_eq!(track.is_unsorted(), has_video);
            let pipeline = track.pipeline.take().unwrap();
            let messages = pipeline.messages();
            pipeline.finish().unwrap();
            println!("{name}: {peak} MB, {:?}", messages());
            assert!(messages().is_empty(), "{:?}", messages());
            assert!(peak < 1200, "{peak} MB");

            let decode = |args: &[&str]| {
                let mut command = Command::new("ffmpeg");
                command.args(["-v", "error", "-i"]).arg(&path).args(args);
                let output = command.output().unwrap();
                assert!(output.stderr.is_empty(), "{:?}", output.stderr);
                output.stdout
            };
            let sound = decode(&["-map", "0:a", "-ac", "1", "-f", "s16le", "-"]);
            let sound = sound.as_chunks::<2>().0;
            let first = sound
                .iter()
                .position(|v| i16::from_le_bytes(*v).unsigned_abs() > 8000);
            let away = first.unwrap() as i64 - sample_at(start) as i64;
            assert!(away.abs() < 1100, "{name}: {away} samples away");
            let length = sound.len() as f64 / f64::from(SAMPLE_RATE);
            assert!(
                (length - start.as_secs_f64() - 3.0).abs() < 0.05,
                "{length}"
            );
            if has_video {
                let pictures = ["-map", "0:v", "-vf", "scale=1:1,format=gray"];
                let pictures = decode(
                    &[
                        &pictures[..],
                        &["-fps_mode", "passthrough", "-f", "rawvideo", "-"],
                    ]
                    .concat(),
                );
                let bright = pictures.iter().filter(|v| **v > 100).count();
                assert_eq!(
                    (pictures.len(), bright),
                    (182, 180),
                    "two black ones before"
                );
            }
        }
    }
}
