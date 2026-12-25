//! What feeds a channel: ring buffers filled elsewhere, and the test tone.

use crate::ring::{Pace, RingReader, RingWriter};
use deck_core::media::{AudioFormat, MediaClock};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How another part of the application delivers audio to a channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PushSpec {
    /// The format of the pushed samples. Any rate and channel count is converted.
    pub format: AudioFormat,
    /// Whether the producer has a clock of its own, see [`Self::live`] and [`Self::fed`].
    pub live: bool,
    /// For live producers, how much audio is held back to ride out late deliveries.
    pub margin: Duration,
    /// The most audio that can wait in the buffer.
    pub capacity: Duration,
}

impl PushSpec {
    /// Audio that arrives at its own pace and cannot wait: a call participant, an application
    /// capture. Its clock is tracked, a gap is silence, and what does not fit is dropped.
    pub fn live(format: AudioFormat) -> Self {
        Self {
            format,
            live: true,
            margin: Duration::from_millis(10),
            capacity: Duration::from_millis(1_000),
        }
    }

    /// Audio that is produced as fast as the mixer takes it: a decoded file. The producer keeps the
    /// buffer topped up and never writes more than [`PushSource::free_frames`]. Playback starts with
    /// the first sample and, at the mixer's sample rate, is bit-exact. One block at a time, just
    /// before the mixer takes it, is enough.
    pub fn fed(format: AudioFormat) -> Self {
        Self {
            format,
            live: false,
            margin: Duration::ZERO,
            capacity: Duration::from_millis(100),
        }
    }

    /// Changes [`Self::margin`].
    #[must_use]
    pub fn with_margin(mut self, margin: Duration) -> Self {
        self.margin = margin;
        self
    }

    /// Changes [`Self::capacity`].
    #[must_use]
    pub fn with_capacity(mut self, capacity: Duration) -> Self {
        self.capacity = capacity;
        self
    }
}

/// The producing end of a channel that takes pushed audio, from
/// [`MixerHandle::push_source`](crate::MixerHandle::push_source).
///
/// Every method is lock-free and allocation-free, so it may be used in another audio callback.
pub struct PushSource {
    writer: RingWriter,
    live: bool,
}

impl PushSource {
    pub(crate) fn new(writer: RingWriter, live: bool) -> Self {
        Self { writer, live }
    }

    /// Queues interleaved samples and returns how many frames were taken.
    ///
    /// With a [live](PushSpec::live) source the rest is dropped and counted. With a
    /// [fed](PushSpec::fed) one the caller offers the rest again later.
    pub fn push(&mut self, samples: &[f32]) -> usize {
        self.push_with(samples, |sample| sample)
    }

    /// Like [`Self::push`], for 16-bit samples as Opus decoders and many capture APIs give.
    pub fn push_i16(&mut self, samples: &[i16]) -> usize {
        self.push_with(samples, |sample| f32::from(sample) / 32_768.0)
    }

    fn push_with<T: Copy>(&mut self, samples: &[T], convert: impl Fn(T) -> f32) -> usize {
        let now = MediaClock::now();
        if self.live {
            self.writer.write_or_drop(samples, now, convert)
        } else {
            self.writer.write(samples, now, convert)
        }
    }

    /// How many frames can be pushed right now.
    pub fn free_frames(&self) -> usize {
        self.writer.free_frames()
    }

    /// How many pushed frames the mixer has not taken yet. Zero means a sound was played out.
    pub fn buffered_frames(&self) -> usize {
        self.writer.buffered_frames()
    }

    /// Whether the channel is gone or was given another source, so that pushing is pointless.
    pub fn is_closed(&self) -> bool {
        self.writer.is_abandoned()
    }

    /// The format [`Self::push`] expects.
    pub fn format(&self) -> AudioFormat {
        self.writer.format()
    }

    /// How often the mixer wanted audio and there was none left. The end of a sound counts too, since
    /// it looks the same from there; a number that grows while a sound plays means that the producer
    /// is late.
    pub fn underruns(&self) -> u64 {
        self.writer.stats().underruns.load(Ordering::Relaxed)
    }

    /// Frames lost so far because they did not fit, or because too much had piled up.
    pub fn dropped_frames(&self) -> u64 {
        self.writer.stats().dropped.load(Ordering::Relaxed)
    }
}

/// A sine generator.
#[derive(Debug)]
pub(crate) struct Tone {
    phase: f64,
    step: f64,
    gain: f32,
}

impl Tone {
    pub fn new(frequency: f64, gain: f32, sample_rate: u32) -> Self {
        Self {
            phase: 0.0,
            step: frequency / f64::from(sample_rate.max(1)),
            gain,
        }
    }

    fn fill(&mut self, out: &mut [f32], channels: usize) {
        for frame in out.chunks_exact_mut(channels) {
            frame.fill((self.phase * std::f64::consts::TAU).sin() as f32 * self.gain);
            self.phase = (self.phase + self.step).fract();
        }
    }
}

/// A channel's source as the mix thread sees it.
#[allow(clippy::large_enum_variant, reason = "always boxed as a whole")]
pub(crate) enum RtSource {
    Silence,
    Tone(Tone),
    Ring(RingReader),
}

impl RtSource {
    /// Overwrites `out` with the next block, and returns whether there was any audio for it.
    pub fn read(&mut self, out: &mut [f32], channels: usize, now: Duration) -> bool {
        match self {
            Self::Silence => {
                out.fill(0.0);
                false
            }
            Self::Tone(tone) => {
                tone.fill(out, channels);
                true
            }
            Self::Ring(reader) => reader.read(out, now),
        }
    }

    /// How long ago the audio read now was captured. Only live sources that have started have an
    /// age.
    pub fn latency(&self) -> Option<Duration> {
        match self {
            Self::Ring(reader) => reader.live_latency(),
            _ => None,
        }
    }
}

impl From<bool> for Pace {
    fn from(live: bool) -> Self {
        if live { Self::Live } else { Self::Fed }
    }
}
