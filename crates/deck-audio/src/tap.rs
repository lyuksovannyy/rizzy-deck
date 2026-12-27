//! Copies of channels and mixes for the recorder.
//!
//! The mix thread writes samples and their times into lock-free rings; a normal thread turns them
//! into [`AudioChunk`]s. A consumer that does not keep up loses audio, which is counted, and never
//! holds up the mix.

use crate::config::{ChannelId, MixId};
use crate::handle::Endpoint;
use deck_core::flume;
use deck_core::media::{AudioChunk, AudioFormat, AudioRx, AudioTx, audio_channel};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How much audio a tap ring holds before the chunk thread must have looked.
const RING: Duration = Duration::from_millis(500);
/// Length of the chunks a tap delivers.
const CHUNK: Duration = Duration::from_millis(10);
/// How far a time may be off the running count before the tap starts a new run.
const JUMP: Duration = Duration::from_millis(20);

/// Where a [`Tap`] listens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TapPoint {
    /// A channel after its input gain, processor and mute, before the faders. Of a
    /// [split](crate::SourceConfig::is_split) channel it is what others get.
    ChannelPreFader(ChannelId),
    /// The same, but what the user gets of a split channel.
    ChannelForUser(ChannelId),
    /// What a channel contributes to a mix, after that mix's fader.
    ChannelPostFader(ChannelId, MixId),
    /// A finished mix, exactly as it is sent to its output device.
    Mix(MixId),
}

impl TapPoint {
    pub(crate) fn channel(self) -> Option<ChannelId> {
        match self {
            Self::ChannelPreFader(id)
            | Self::ChannelForUser(id)
            | Self::ChannelPostFader(id, _) => Some(id),
            Self::Mix(_) => None,
        }
    }
}

/// A running copy of a channel or a mix. Dropping it, or its receiver, ends the tap.
///
/// The receiver disconnects when the tapped channel is removed or the engine stops.
///
/// Chunks are 10 ms in the engine's format and follow each other without gaps, silence included.
/// `pts` is the time the audio was captured: the delay of the device, of the buffer in front of the
/// mixer and of the processors is subtracted, so taps line up with video. For a mix, whose channels
/// have different delays, it is the largest delay of any live channel that can be heard in it. While
/// there is none, because all are muted, faded out or removed, the times go on as before instead of
/// jumping back and forth with every press of a mute button.
///
/// The times make one jump when the first live audio arrives, since its delay is not known before,
/// and when the delay changes by more than 20 ms (another device, a grown buffer). Otherwise they are
/// exact multiples of the sample period.
#[derive(Debug)]
pub struct Tap {
    receiver: AudioRx,
    point: TapPoint,
    dropped: Arc<AtomicU64>,
}

impl Tap {
    /// The chunks.
    pub fn receiver(&self) -> &AudioRx {
        &self.receiver
    }

    /// Only the receiver, for code that takes an [`AudioRx`].
    pub fn into_receiver(self) -> AudioRx {
        self.receiver
    }

    /// What to ask [`MixerHandle::stream_status`](crate::MixerHandle::stream_status) for: the device
    /// behind this sound. The chunks do not tell whether it is open, as they are silent until then.
    ///
    /// `None` for a mix. A channel that uses no device is [`Idle`](crate::StreamState::Idle) for ever.
    pub fn endpoint(&self) -> Option<Endpoint> {
        self.point.channel().map(Endpoint::Channel)
    }

    /// Frames lost so far because the receiver was not read fast enough.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy)]
struct Mark {
    pts: Duration,
    frames: usize,
}

/// The mix thread's end.
pub(crate) struct TapWriter {
    pub id: u64,
    pub point: TapPoint,
    samples: rtrb::Producer<f32>,
    marks: rtrb::Producer<Mark>,
    /// Delay of the live audio, as last measured.
    source: Option<Duration>,
    /// The whole delay the current run of times is based on.
    latency: Option<Duration>,
    channels: usize,
    dropped: Arc<AtomicU64>,
}

impl TapWriter {
    /// Queues a block that is heard at `time`, was captured `source` earlier if it holds live audio,
    /// and spent `processing` in a processor on top of that.
    pub fn write(
        &mut self,
        block: &[f32],
        time: Duration,
        source: Option<Duration>,
        processing: Duration,
    ) {
        let frames = block.len() / self.channels;
        if self.marks.is_full() || self.samples.push_entire_slice(block).is_err() {
            self.dropped.fetch_add(frames as u64, Ordering::Relaxed);
            return;
        }
        if source.is_some() {
            if self.source.is_none() {
                // Until now the times were a guess, however close.
                self.latency = None;
            }
            self.source = source;
        }
        let latency = self.source.unwrap_or_default() + processing;
        // The measured latency moves by fractions of a millisecond; the times must not.
        let latency = match self.latency {
            Some(held) if held.abs_diff(latency) <= JUMP => held,
            _ => *self.latency.insert(latency),
        };
        let mark = Mark {
            pts: time.saturating_sub(latency),
            frames,
        };
        // There is room, see above.
        let _ = self.marks.push(mark);
    }
}

/// The chunk thread's end.
pub(crate) struct TapReader {
    pub id: u64,
    samples: rtrb::Consumer<f32>,
    marks: rtrb::Consumer<Mark>,
    tx: AudioTx,
    format: AudioFormat,
    pending: Vec<f32>,
    pending_pts: Duration,
    chunk_frames: usize,
    dropped: Arc<AtomicU64>,
}

/// Why a [`TapReader`] is finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TapEnd {
    /// Nobody receives any more; the mix thread must be told.
    Unwatched,
    /// The mix thread let go of it.
    Removed,
}

pub(crate) fn tap(
    id: u64,
    point: TapPoint,
    format: AudioFormat,
    block_frames: usize,
) -> (TapWriter, TapReader, Tap) {
    let channels = usize::from(format.channels);
    let frames = format.frames_in(RING).max(4 * block_frames);
    let (samples_tx, samples_rx) = rtrb::RingBuffer::new(frames * channels);
    let (marks_tx, marks_rx) = rtrb::RingBuffer::new(frames / block_frames + 1);
    let (tx, receiver) = audio_channel();
    let dropped = Arc::new(AtomicU64::new(0));
    let writer = TapWriter {
        id,
        point,
        samples: samples_tx,
        marks: marks_tx,
        source: None,
        latency: None,
        channels,
        dropped: dropped.clone(),
    };
    let reader = TapReader {
        id,
        samples: samples_rx,
        marks: marks_rx,
        tx,
        format,
        pending: Vec::new(),
        pending_pts: Duration::ZERO,
        chunk_frames: format.frames_in(CHUNK).max(1),
        dropped: dropped.clone(),
    };
    let tap = Tap {
        receiver,
        point,
        dropped,
    };
    (writer, reader, tap)
}

impl TapReader {
    /// Delivers what the mix thread queued. Returns why the tap ended, if it did.
    pub fn poll(&mut self) -> Option<TapEnd> {
        // Checked before the rings are emptied, so that nothing queued last is lost.
        let removed = self.marks.is_abandoned();
        let channels = usize::from(self.format.channels);
        while let Ok(mark) = self.marks.pop() {
            let held = self.pending.len() / channels;
            let expected = self.pending_pts + self.format.duration_of(held);
            if held > 0 && expected.abs_diff(mark.pts) > Duration::from_micros(100) {
                self.send(held);
            }
            if self.pending.is_empty() {
                self.pending_pts = mark.pts;
            }
            let start = self.pending.len();
            self.pending.resize(start + mark.frames * channels, 0.0);
            // The samples were queued before their mark.
            let _ = self.samples.pop_entire_slice(&mut self.pending[start..]);
            while self.pending.len() >= self.chunk_frames * channels {
                self.send(self.chunk_frames);
            }
        }
        if removed {
            let rest = self.pending.len() / channels;
            if rest > 0 {
                self.send(rest);
            }
            return Some(TapEnd::Removed);
        }
        self.tx.is_disconnected().then_some(TapEnd::Unwatched)
    }

    fn send(&mut self, frames: usize) {
        let samples: Vec<f32> = self
            .pending
            .drain(..frames * usize::from(self.format.channels))
            .collect();
        let pts = self.pending_pts;
        self.pending_pts += self.format.duration_of(frames);
        // The format was checked when the engine started, so this cannot fail.
        let Ok(chunk) = AudioChunk::new(self.format, samples, pts) else {
            return;
        };
        if let Err(flume::TrySendError::Full(_)) = self.tx.try_send(chunk) {
            self.dropped.fetch_add(frames as u64, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: AudioFormat = AudioFormat::STEREO_48K;
    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn blocks_become_even_chunks_with_steady_times() {
        let (mut writer, mut reader, tap) = tap(1, TapPoint::Mix(MixId::Stream), FORMAT, 240);
        for i in 0..8u32 {
            // The measured latency wobbles.
            let latency = 20 * MS + Duration::from_micros(u64::from(i) * 100);
            writer.write(
                &[i as f32; 480],
                1_000 * MS + 5 * MS * i,
                Some(latency),
                Duration::ZERO,
            );
        }
        assert_eq!(reader.poll(), None);
        let chunks: Vec<_> = tap.receiver().drain().collect();
        assert_eq!(chunks.len(), 4);
        for (i, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.frames(), 480);
            assert_eq!(chunk.pts(), 980 * MS + 10 * MS * i as u32);
            assert_eq!(chunk.samples()[0], (2 * i) as f32);
            assert_eq!(chunk.samples()[959], (2 * i + 1) as f32);
        }
    }

    #[test]
    fn a_real_change_of_latency_starts_a_new_run() {
        let (mut writer, mut reader, tap) = tap(1, TapPoint::Mix(MixId::Stream), FORMAT, 240);
        writer.write(&[0.0; 480], 1_000 * MS, Some(10 * MS), Duration::ZERO);
        writer.write(&[0.0; 480], 1_005 * MS, Some(50 * MS), Duration::ZERO);
        writer.write(&[0.0; 480], 1_010 * MS, Some(50 * MS), Duration::ZERO);
        reader.poll();
        let chunks: Vec<_> = tap.receiver().drain().collect();
        assert_eq!(chunks[0].frames(), 240);
        assert_eq!(chunks[0].pts(), 990 * MS);
        assert_eq!(chunks[1].frames(), 480);
        assert_eq!(chunks[1].pts(), 955 * MS);
    }

    #[test]
    fn the_first_live_audio_sets_the_times_and_its_absence_keeps_them() {
        let (mut writer, mut reader, tap) = tap(1, TapPoint::Mix(MixId::Stream), FORMAT, 240);
        for (i, source) in [None, Some(15 * MS), None, Some(16 * MS)]
            .into_iter()
            .enumerate()
        {
            writer.write(&[0.0; 480], 1_000 * MS + 5 * MS * i as u32, source, 3 * MS);
        }
        reader.poll();
        let chunks: Vec<_> = tap.receiver().drain().collect();
        assert_eq!((chunks[0].pts(), chunks[0].frames()), (997 * MS, 240));
        assert_eq!((chunks[1].pts(), chunks[1].frames()), (987 * MS, 480));
    }

    #[test]
    fn a_consumer_that_sleeps_costs_audio_but_nothing_else() {
        let (mut writer, mut reader, tap) = tap(1, TapPoint::Mix(MixId::Stream), FORMAT, 240);
        for i in 0..1_000u32 {
            writer.write(&[0.0; 480], 5 * MS * i, None, Duration::ZERO);
            reader.poll();
        }
        assert_eq!(tap.receiver().len(), 64);
        assert_eq!(tap.dropped_frames(), 240_000 - 64 * 480);
        // The chunk thread itself being late is counted too.
        let before = tap.dropped_frames();
        for i in 0..200u32 {
            writer.write(&[0.0; 480], 5 * MS * i, None, Duration::ZERO);
        }
        assert!(tap.dropped_frames() > before);
    }

    #[test]
    fn both_ends_notice_the_other_leaving() {
        let (mut writer, mut reader, tap1) = tap(1, TapPoint::Mix(MixId::Stream), FORMAT, 240);
        writer.write(&[0.5; 480], MS, None, Duration::ZERO);
        drop(writer);
        assert_eq!(reader.poll(), Some(TapEnd::Removed));
        assert_eq!(tap1.receiver().recv().unwrap().frames(), 240, "the rest");
        drop(reader);
        assert!(tap1.receiver().recv().is_err());

        let (_writer, mut reader, tap2) = tap(2, TapPoint::Mix(MixId::Stream), FORMAT, 240);
        drop(tap2.into_receiver());
        assert_eq!(reader.poll(), Some(TapEnd::Unwatched));
    }
}
