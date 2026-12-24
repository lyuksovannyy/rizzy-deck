//! One output of a session, which survives the end of its encoder.
//!
//! A graphics driver can be updated or crash in the middle of a recording. The track then goes on
//! with the next encoder in a new file, `name_2.mkv`, that begins with black and silence, so that it
//! also starts at the beginning of the session and lines up with everything else.

use crate::audio::Stereo;
use crate::encoder::{AudioFileFormat, Encoder, Quality};
use crate::error::RecorderError;
use crate::events::{Events, RecorderEvent};
use crate::ffmpeg::Ffmpeg;
use crate::mkv::RawVideo;
use crate::pacing::FrameRate;
use crate::pipeline::{AudioPart, Output, Pipeline, VideoPart};
use crate::ring::Ring;
use bytes::Bytes;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Give up after this many encoders in one session.
const MAX_STARTS: usize = 6;
/// The distance of the black frames that stand for a time before a file was started.
const PADDING: Duration = Duration::from_secs(1);

/// Real frames can be this far behind the time at which an encoder is replaced.
const PADDING_MARGIN: Duration = Duration::from_millis(250);

/// The times of black frames for the part of a file before `at`. The last one stays clear of the
/// first real frame: if both fell on the same frame of the grid, ffmpeg would move the real one, and
/// with it all that follow, to the next.
fn padding(at: Duration, rate: FrameRate) -> impl Iterator<Item = Duration> {
    let margin = PADDING_MARGIN.max(rate.interval() * 2);
    let later = (1..)
        .map(|n| PADDING * n)
        .take_while(move |time| *time + margin <= at);
    (at >= rate.interval() * 2)
        .then_some(Duration::ZERO)
        .into_iter()
        .chain(later)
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
    dropped: u64,
    /// Pipelines that failed and are completing what they have.
    closing: Vec<JoinHandle<()>>,
    problem: Option<String>,
}

impl Track {
    /// Starts it at `at`, the time in the session.
    pub fn start(
        name: String,
        ffmpeg: Ffmpeg,
        events: Events,
        target: Target,
        video: Option<TrackVideo>,
        audio: AudioPart,
        at: Duration,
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
            dropped: 0,
            closing: Vec::new(),
            problem: None,
        };
        track.start_pipeline(at)?;
        Ok(track)
    }

    fn start_pipeline(&mut self, at: Duration) -> Result<(), RecorderError> {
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
        let video = match &self.video {
            Some(video) => Some(VideoPart {
                raw: video.raw,
                encoder: video.encoders.front().cloned().ok_or_else(|| {
                    RecorderError::NoEncoder {
                        codec: "video".to_owned(),
                        reason: "every encoder failed".to_owned(),
                    }
                })?,
                quality: video.quality,
            }),
            None => None,
        };
        let pipeline = Pipeline::start(&self.ffmpeg, video.as_ref(), &self.audio, output)?;
        if let Some(video) = &video
            && file.is_some()
        {
            let picture = black(video.raw);
            for time in padding(at, video.raw.rate) {
                pipeline.push_shared_video(time, picture.clone());
                self.video_from = time + video.raw.rate.interval();
            }
        }
        self.files.extend(file);
        self.pipeline = Some(pipeline);
        Ok(())
    }

    /// Adds an NV12 picture; one there is no room for is counted as dropped.
    pub fn push_video(&self, at: Duration, picture: Bytes) {
        if let Some(pipeline) = &self.pipeline
            && at >= self.video_from
        {
            pipeline.push_video(at, picture);
        }
    }

    /// Adds sound beginning at a sample of the session.
    pub fn push_audio(&self, stream: usize, at: u64, samples: &[Stereo]) {
        if let Some(pipeline) = &self.pipeline {
            pipeline.push_audio(stream, at, samples);
        }
    }

    /// Replaces an encoder that failed. `at` is the current time in the session.
    pub fn check(&mut self, at: Duration) {
        let Some(reason) = self.pipeline.as_mut().and_then(Pipeline::failure) else {
            return;
        };
        log::warn!("{}: {reason}", self.name);
        if let Some(pipeline) = self.pipeline.take() {
            self.dropped += pipeline.dropped();
            let finish = move || {
                let _ = pipeline.finish();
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
            self.start_pipeline(at).map_err(|error| error.to_string())
        } else {
            Err("it failed too often".to_owned())
        };
        match restarted {
            Ok(()) => {
                self.events.publish(RecorderEvent::EncoderReplaced {
                    track: self.name.clone(),
                    reason,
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

    /// Frames there was no room for.
    pub fn dropped(&self) -> u64 {
        self.dropped + self.pipeline.as_ref().map_or(0, Pipeline::dropped)
    }

    /// How fast the encoder is.
    pub fn speed(&self) -> Option<f32> {
        self.pipeline.as_ref()?.speed()
    }

    /// The files so far.
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    /// The size of its files.
    pub fn bytes(&self) -> u64 {
        let size = |path: &PathBuf| path.metadata().map_or(0, |meta| meta.len());
        self.files.iter().map(size).sum()
    }

    /// Takes the encoder out, to be finished without holding up others.
    pub fn close(&mut self) -> Closing {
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

    #[test]
    fn padding_stays_clear_of_the_first_frame() {
        let ntsc = FrameRate::new(30_000, 1001).unwrap();
        for rate in [FrameRate::FPS_30, FrameRate::FPS_60, ntsc] {
            for index in 0..400 {
                let at = rate.time_of(index);
                let times: Vec<_> = padding(at, rate).collect();
                assert_eq!(times.is_empty(), index < 2);
                if let Some(last) = times.last() {
                    assert!(*last + rate.interval() < at, "{last:?} for {at:?}");
                    assert!(at - *last < PADDING + PADDING_MARGIN);
                }
            }
        }
    }
}
