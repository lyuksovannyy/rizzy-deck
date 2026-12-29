//! The lock-free bridge between two threads whose clocks may differ.
//!
//! A [`RingWriter`] takes audio in the producer's format, a [`RingReader`] hands it out in the
//! consumer's. Everything between a device, or another part of the application, and the mix thread
//! goes through such a pair. The reader does the work: it converts the sample rate and, for live
//! streams, bends the conversion ratio so that the amount of buffered audio stays constant however
//! much the clocks disagree.
//!
//! # How the buffer level is measured
//!
//! Producers deliver bursts (a device period, a network packet), so the raw fill level is a
//! sawtooth. The writer notes when it last delivered, and the reader adds the audio that must have
//! been produced since. The result is smooth no matter how reader and writer interleave, which lets
//! the control loop be slow and inaudible. The target is the largest recent burst, plus the largest
//! recent read, plus a safety margin. The margin grows when a device stream runs dry, and goes back
//! to where it was once the stream has been steady for a while.
//!
//! # Sleep
//!
//! An output that has nothing to play need not run. Its reader [falls asleep](RingReader::sleep),
//! silence is not written any more, and the first sound calls whoever has to start the device again.
//!
//! # Fed rings
//!
//! A producer that follows the reader's clock needs none of that. Its reader takes exactly the audio
//! a block needs and not a frame more, so a producer that delivers one block per block never runs
//! dry.

use crate::channel_map::{ChannelMap, MAX_DEVICE_CHANNELS};
use crate::drift::{DriftController, MAX_CORRECTION};
use crate::error::AudioError;
use deck_core::media::AudioFormat;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Adjustable, Async, FixedAsync, Indexing, Resampler, Resizable, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Most frames produced per run of the resampler, and the length of the fades around a gap.
const CHUNK: usize = 64;
/// How much audio a live reader lets pile up beyond its target before it drops some, in seconds.
/// Below that the drift control works it off inaudibly.
const MAX_EXCESS: f64 = 0.06;
/// How fast the target shrinks once bursts have become smaller, in seconds per second. Following at
/// once would be heard as a change of pitch.
const RELEASE: f64 = 0.000_5;
/// Silent input frames in front of a fed sound that is resampled. The resampler needs up to two
/// frames more than the ratio says, which a producer of exactly one block per block never has.
const LEAD: usize = 2;
/// The largest margin a stream that keeps running dry can reach.
const MAX_MARGIN: Duration = Duration::from_millis(60);
/// Seconds without a dropout after which a grown margin starts to shrink, at [`RELEASE`].
const STEADY: f64 = 30.0;
/// Seconds after the first audio in which a dropout says nothing about the ones to come: the device
/// and the threads are still starting.
const SETTLING: f64 = 1.0;
/// A gap longer than this, in seconds, is not lateness but a producer that paused, such as an
/// application that stopped playing. It is not counted, and no margin would have helped.
const PAUSE: f64 = 0.5;
/// What counts as silence: 100 dB below full scale.
const SILENCE: f32 = 1e-5;

/// What clocks the producer of a ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pace {
    /// The producer has its own clock: a device, a call, a capture. Needs drift control.
    Live,
    /// The producer writes whenever there is room, so the reader's clock rules.
    Fed,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RingSpec {
    pub input: AudioFormat,
    pub output: AudioFormat,
    pub pace: Pace,
    /// Buffered on top of what bursts need.
    pub margin: Duration,
    /// Whether the margin grows when the ring runs dry. For devices, whose data never ends.
    pub adaptive: bool,
    pub capacity: Duration,
}

/// Counters both ends and any observer share.
#[derive(Debug, Default)]
pub(crate) struct RingStats {
    /// When the producer last delivered, in nanoseconds of the media clock.
    last_push: AtomicU64,
    /// Largest delivery since the reader last looked, in ring frames.
    burst: AtomicU32,
    /// Times the reader wanted audio and there was none, except when a stream had not started. For a
    /// fed ring the end of a sound looks the same.
    pub underruns: AtomicU64,
    /// Losses that the device itself reported, as of the last look of the device thread.
    pub device_xruns: AtomicU64,
    /// Frames thrown away because the reader was too slow.
    pub dropped: AtomicU64,
    /// Clock difference the drift control found, in parts per million.
    pub drift_ppm: AtomicI32,
    /// Delay through the ring and the resampler, in microseconds.
    pub latency_us: AtomicU32,
    /// Delay of the device in front of the writer, in microseconds: the age of the last frame of a
    /// delivery, since the wait for the rest of the delivery is part of `latency_us`.
    pub device_latency_us: AtomicU32,
    /// Whether the reader sleeps until there is sound.
    asleep: AtomicBool,
    /// Wakes the reader.
    alarm: Alarm,
}

/// What the writer calls once when there is sound for a sleeping reader. It runs in the real-time
/// thread, so it may do no more than write to an event descriptor.
#[derive(Default)]
struct Alarm(OnceLock<Box<dyn Fn() + Send + Sync>>);

impl fmt::Debug for Alarm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.get().is_some() {
            "Alarm(set)"
        } else {
            "Alarm"
        })
    }
}

/// Whether nobody would hear these samples.
pub(crate) fn is_silent(samples: &[f32]) -> bool {
    samples.iter().all(|sample| sample.abs() < SILENCE)
}

impl RingStats {
    /// Whether the reader sleeps, because there was nothing to play for a while.
    pub fn is_asleep(&self) -> bool {
        self.asleep.load(Ordering::Relaxed)
    }

    /// Sets what wakes a sleeping reader; only the first call counts.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "only the Linux client pauses outputs")
    )]
    pub fn set_alarm(&self, alarm: impl Fn() + Send + Sync + 'static) {
        let _ = self.alarm.0.set(Box::new(alarm));
    }

    pub fn latency(&self) -> Duration {
        let ring = self.latency_us.load(Ordering::Relaxed);
        let device = self.device_latency_us.load(Ordering::Relaxed);
        Duration::from_micros(u64::from(ring) + u64::from(device))
    }
}

pub(crate) fn ring(spec: RingSpec) -> Result<(RingWriter, RingReader), AudioError> {
    for format in [spec.input, spec.output] {
        let channels = usize::from(format.channels);
        if !(4_000..=768_000).contains(&format.sample_rate)
            || !(1..=MAX_DEVICE_CHANNELS).contains(&channels)
        {
            return Err(AudioError::UnsupportedFormat(format!(
                "{} Hz with {channels} channels",
                format.sample_rate
            )));
        }
    }
    // Resampling costs per channel, so the fold-down happens before it and the fan-out after.
    let channels = spec.input.channels.min(spec.output.channels);
    let width = usize::from(channels);
    let capacity = spec.input.frames_in(spec.capacity).max(8 * CHUNK);
    let (producer, consumer) = rtrb::RingBuffer::new(capacity * width);
    let stats = Arc::new(RingStats::default());

    let same_rate = spec.input.sample_rate == spec.output.sample_rate;
    let ratio = f64::from(spec.output.sample_rate) / f64::from(spec.input.sample_rate);
    let resampler = if same_rate && spec.pace == Pace::Fed {
        None
    } else {
        let parameters = SincInterpolationParameters::new(128, WindowFunction::BlackmanHarris2)
            .interpolation(SincInterpolationType::Linear)
            .oversampling_factor(256);
        let resampler = Async::<f32>::new_sinc(
            ratio,
            1.0 + 2.0 * MAX_CORRECTION,
            &parameters,
            CHUNK,
            width,
            FixedAsync::Output,
        )
        .map_err(|error| AudioError::UnsupportedFormat(error.to_string()))?;
        Some(resampler)
    };
    let input_max = resampler
        .as_ref()
        .map_or(CHUNK, Resampler::input_frames_max);

    let writer = RingWriter {
        producer,
        map: ChannelMap::new(spec.input.channels, channels),
        format: spec.input,
        stats: stats.clone(),
        frame: vec![0.0; usize::from(spec.input.channels)],
        mapped: vec![0.0; width],
        called: false,
    };
    let reader = RingReader {
        consumer,
        stats,
        width,
        input_rate: f64::from(spec.input.sample_rate),
        output_rate: f64::from(spec.output.sample_rate),
        map: ChannelMap::new(channels, spec.output.channels),
        resampler,
        ratio,
        input: vec![0.0; input_max * width],
        chunk: vec![0.0; CHUNK * width],
        chunk_at: CHUNK,
        pace: spec.pace,
        adaptive: spec.adaptive,
        base_margin: spec.margin.as_secs_f64(),
        margin: spec.margin.as_secs_f64(),
        steady: 0.0,
        now: Duration::ZERO,
        first: None,
        dry: None,
        waking: false,
        capacity,
        state: State::Filling,
        started: 0,
        played: false,
        lead: 0,
        skip: 0,
        control: DriftController::default(),
        target: 0.0,
        burst: RecentMax::default(),
        request: RecentMax::default(),
        window_end: Duration::ZERO,
    };
    Ok((writer, reader))
}

/// The producing end. Never allocates, blocks or fails after it was made.
pub(crate) struct RingWriter {
    producer: rtrb::Producer<f32>,
    map: ChannelMap,
    format: AudioFormat,
    stats: Arc<RingStats>,
    frame: Vec<f32>,
    mapped: Vec<f32>,
    /// Whether the sleeping reader was called already.
    called: bool,
}

impl RingWriter {
    /// Like [`Self::write_or_drop`], for an output that may sleep: it is not bothered with silence
    /// then, and is woken by sound.
    pub fn write_or_wake(&mut self, samples: &[f32], now: Duration) {
        if !self.stats.asleep.load(Ordering::SeqCst) {
            self.called = false;
        } else if !self.called && is_silent(samples) {
            return;
        }
        self.write_or_drop(samples, now, |sample| sample);
        // The reader may have fallen asleep just now without seeing these samples.
        fence(Ordering::SeqCst);
        if !self.called
            && self.stats.asleep.load(Ordering::SeqCst)
            && let Some(alarm) = self.stats.alarm.0.get()
        {
            self.called = true;
            alarm();
        }
    }

    /// Writes interleaved samples in the producer's format and returns how many frames fitted.
    pub fn write<T: Copy>(
        &mut self,
        samples: &[T],
        now: Duration,
        convert: impl Fn(T) -> f32,
    ) -> usize {
        let channels = self.frame.len();
        let width = self.mapped.len();
        let offered = samples.len() / channels;
        let frames = offered.min(self.producer.slots() / width);
        if let Ok(mut chunk) = self.producer.write_chunk(frames * width) {
            // The ring holds whole frames, so neither half splits one.
            let (first, second) = chunk.as_mut_slices();
            let slots = first
                .chunks_exact_mut(width)
                .chain(second.chunks_exact_mut(width));
            for (slot, source) in slots.zip(samples.chunks_exact(channels)) {
                for (out, sample) in self.frame.iter_mut().zip(source) {
                    let sample = convert(*sample);
                    *out = if sample.is_finite() { sample } else { 0.0 };
                }
                if self.map.is_identity() {
                    slot.copy_from_slice(&self.frame);
                } else {
                    self.map.apply(&self.frame, slot);
                }
            }
            chunk.commit_all();
        }
        if frames > 0 {
            self.stats
                .burst
                .fetch_max(frames.min(u32::MAX as usize) as u32, Ordering::Relaxed);
            self.stats
                .last_push
                .store(now.as_nanos() as u64, Ordering::Release);
        }
        frames
    }

    /// Like [`Self::write`], for producers that cannot wait: what does not fit is counted as lost.
    pub fn write_or_drop<T: Copy>(
        &mut self,
        samples: &[T],
        now: Duration,
        convert: impl Fn(T) -> f32,
    ) -> usize {
        let written = self.write(samples, now, convert);
        let lost = samples.len() / self.frame.len() - written;
        if lost > 0 {
            self.stats.dropped.fetch_add(lost as u64, Ordering::Relaxed);
        }
        written
    }

    pub fn free_frames(&self) -> usize {
        self.producer.slots() / self.mapped.len()
    }

    pub fn buffered_frames(&self) -> usize {
        self.producer.buffer().capacity() / self.mapped.len() - self.free_frames()
    }

    pub fn is_abandoned(&self) -> bool {
        self.producer.is_abandoned()
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    pub fn stats(&self) -> &Arc<RingStats> {
        &self.stats
    }
}

/// The largest value of the current and the previous time window.
#[derive(Debug, Default)]
struct RecentMax {
    current: usize,
    previous: usize,
}

impl RecentMax {
    fn add(&mut self, value: usize) {
        self.current = self.current.max(value);
    }

    fn get(&self) -> usize {
        self.current.max(self.previous)
    }

    fn roll(&mut self) {
        self.previous = std::mem::take(&mut self.current);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Waiting for enough audio to start.
    Filling,
    Running,
    /// A fed producer had nothing left; this many output frames of silence still push the
    /// resampler's tail out.
    Flushing(usize),
}

/// The consuming end. Never allocates, blocks or fails after it was made.
pub(crate) struct RingReader {
    consumer: rtrb::Consumer<f32>,
    stats: Arc<RingStats>,
    /// Channels in the ring.
    width: usize,
    input_rate: f64,
    output_rate: f64,
    map: ChannelMap,
    /// `None` copies samples unchanged.
    resampler: Option<Async<f32>>,
    /// Nominal output frames per input frame.
    ratio: f64,
    input: Vec<f32>,
    chunk: Vec<f32>,
    /// First frame of `chunk` that was not handed out yet.
    chunk_at: usize,
    pace: Pace,
    adaptive: bool,
    /// The margin it was made with.
    base_margin: f64,
    /// The margin it needs at the moment.
    margin: f64,
    /// Seconds without a dropout.
    steady: f64,
    /// The time of the current read.
    now: Duration,
    /// When audio came through for the first time.
    first: Option<Duration>,
    /// Since when it is dry, if it is and was not before.
    dry: Option<Duration>,
    /// It slept, so what waits in the ring is the start of a sound.
    waking: bool,
    capacity: usize,
    state: State,
    /// Output frames since the last start, up to the end of the fade that begins it.
    started: usize,
    /// Whether audio ever came through, so that the delay is known.
    played: bool,
    /// Silent input frames to feed the resampler before the next ones from the ring.
    lead: usize,
    /// Frames to throw away after fading out.
    skip: usize,
    control: DriftController,
    /// Wanted level in input frames.
    target: f64,
    burst: RecentMax,
    request: RecentMax,
    window_end: Duration,
}

impl RingReader {
    /// Lets go of the silence in the ring and sleeps until there is sound, see
    /// [`RingWriter::write_or_wake`]. Returns false if there is sound already.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "only the Linux client pauses outputs")
    )]
    pub fn sleep(&mut self) -> bool {
        self.discard(self.fill());
        self.state = State::Filling;
        self.chunk_at = CHUNK;
        self.dry = None;
        self.restart();
        self.stats.asleep.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        if self.fill() > 0 {
            self.wake();
            return false;
        }
        true
    }

    /// Ends a [sleep](Self::sleep).
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "only the Linux client pauses outputs")
    )]
    pub fn wake(&mut self) {
        self.waking = true;
        self.stats.asleep.store(false, Ordering::SeqCst);
    }

    /// Fills `out`, interleaved in the consumer's format, and returns whether it holds audio.
    /// Without audio it is silent.
    pub fn read(&mut self, out: &mut [f32], now: Duration) -> bool {
        let out_channels = self.map.output_channels();
        let frames = out.len() / out_channels;
        let done = match (self.pace, &self.resampler) {
            (Pace::Live, _) => self.read_live(out, frames, now),
            (Pace::Fed, Some(_)) => self.read_resampled(out, frames),
            (Pace::Fed, None) => self.read_copied(out, frames),
        };
        out[done * out_channels..].fill(0.0);
        done > 0
    }

    /// Fills the start of `out` and returns how many frames that is, as the other two do.
    fn read_live(&mut self, out: &mut [f32], frames: usize, now: Duration) -> usize {
        self.now = now;
        self.regulate(frames, now);
        let mut done = 0;
        while done < frames {
            if self.chunk_at == CHUNK {
                if self.state == State::Filling {
                    break;
                }
                self.render(CHUNK);
                self.chunk_at = 0;
            }
            let n = (CHUNK - self.chunk_at).min(frames - done);
            self.emit(self.chunk_at, n, out, done);
            self.chunk_at += n;
            done += n;
        }
        done
    }

    /// Renders no more than this block needs. Audio the producer has yet to deliver is therefore
    /// only missed when it is really late.
    fn read_resampled(&mut self, out: &mut [f32], frames: usize) -> usize {
        if self.state != State::Running && self.fill() > 0 {
            // After a gap the filter goes on from the silence it was fed, without a click.
            self.state = State::Running;
            self.lead = LEAD;
        }
        let mut done = 0;
        while done < frames && self.state != State::Filling {
            let n = CHUNK.min(frames - done);
            self.render(n);
            self.emit(0, n, out, done);
            done += n;
        }
        done
    }

    /// Hands out the samples as they are.
    fn read_copied(&mut self, out: &mut [f32], frames: usize) -> usize {
        let ready = self.fill().min(frames);
        let mut done = 0;
        while done < ready {
            let n = CHUNK.min(ready - done);
            let samples = &mut self.chunk[..n * self.width];
            if self.consumer.pop_entire_slice(samples).is_err() {
                // Only this thread removes samples, so what was counted is there.
                samples.fill(0.0);
            }
            self.emit(0, n, out, done);
            done += n;
        }
        if ready > 0 {
            self.state = State::Running;
        }
        if ready < frames && self.state == State::Running {
            self.stats.underruns.fetch_add(1, Ordering::Relaxed);
            self.state = State::Filling;
        }
        ready
    }

    /// Maps `frames` frames of `chunk` from `from` on to frame `at` of `out`.
    fn emit(&self, from: usize, frames: usize, out: &mut [f32], at: usize) {
        let out_channels = self.map.output_channels();
        let from = &self.chunk[from * self.width..][..frames * self.width];
        let to = &mut out[at * out_channels..][..frames * out_channels];
        if self.map.is_identity() {
            to.copy_from_slice(from);
        } else {
            from.chunks_exact(self.width)
                .zip(to.chunks_exact_mut(out_channels))
                .for_each(|(input, output)| self.map.apply(input, output));
        }
    }

    /// Delay from the moment of capture to the output, for a live stream that has started. Before
    /// that nobody knows how large the producer's bursts are.
    pub fn live_latency(&self) -> Option<Duration> {
        (self.pace == Pace::Live && self.played).then(|| self.stats.latency())
    }

    pub fn stats(&self) -> &Arc<RingStats> {
        &self.stats
    }

    fn fill(&self) -> usize {
        self.consumer.slots() / self.width
    }

    /// Frames in the ring; buffered audio in input frames, as it would be if the producer delivered
    /// continuously; and the seconds since the last delivery.
    fn level(&self, now: Duration) -> (usize, f64, f64) {
        let mut pushed = self.stats.last_push.load(Ordering::Acquire);
        let mut fill = self.fill();
        // A delivery in between would count twice or not at all; it is rare, so look again.
        for _ in 0..3 {
            let again = self.stats.last_push.load(Ordering::Acquire);
            if again == pushed {
                break;
            }
            pushed = again;
            fill = self.fill();
        }
        let since = now
            .saturating_sub(Duration::from_nanos(pushed))
            .as_secs_f64();
        let produced = (since * self.input_rate).min(self.burst.get() as f64);
        let carried = (CHUNK - self.chunk_at) as f64 / self.ratio;
        (fill, fill as f64 + produced + carried, since)
    }

    /// Starts and steers a live stream; called once per read of `frames`.
    fn regulate(&mut self, frames: usize, now: Duration) {
        self.burst
            .add(self.stats.burst.swap(0, Ordering::Relaxed) as usize);
        self.request.add(frames);
        if now >= self.window_end {
            self.window_end = now + Duration::from_secs(3);
            self.burst.roll();
            self.request.roll();
        }

        let elapsed = frames as f64 / self.output_rate;
        self.steady += elapsed;
        if self.steady > STEADY {
            self.margin = (self.margin - RELEASE * elapsed).max(self.base_margin);
        }

        let (fill, level, since) = self.level(now);
        let burst = self.burst.get() as f64;
        // Never aim for more than the ring can hold between two bursts.
        let needed =
            (burst + self.request.get() as f64 / self.ratio + self.margin * self.input_rate)
                .min((self.capacity as f64 - burst).max(self.capacity as f64 / 2.0));
        self.target = if self.state == State::Filling {
            needed
        } else {
            needed.max(self.target - RELEASE * elapsed * self.input_rate)
        };
        let target = self.target;
        let delay = self.resampler.as_ref().map_or(0, Resampler::output_delay);
        let latency = target / self.input_rate + delay as f64 / self.output_rate;
        self.stats
            .latency_us
            .store((latency * 1e6) as u32, Ordering::Relaxed);

        match self.state {
            State::Filling => {
                // What a producer left behind when it stopped is not worth waiting for more.
                let stopped = since > 2.0 * burst / self.input_rate + self.margin;
                if fill > 0 && (level >= target || stopped) {
                    let mut excess = level - target;
                    if std::mem::take(&mut self.waking) && excess < MAX_EXCESS * self.input_rate {
                        // The device took a moment to start; its first sound is played whole.
                        excess = 0.0;
                    }
                    self.discard((excess as usize).min(fill - 1));
                    self.end_gap(now);
                    self.first.get_or_insert(now);
                    self.control.relax();
                    self.apply_ratio();
                    self.state = State::Running;
                    self.played = true;
                }
            }
            State::Running => {
                let error = (level - target) / self.input_rate;
                self.control.update(error, elapsed);
                self.apply_ratio();
                if error > MAX_EXCESS && self.skip == 0 {
                    self.skip = (level - target) as usize;
                }
            }
            State::Flushing(_) => {}
        }
    }

    /// Audio is back. Only now it is known whether the producer was late or had paused.
    fn end_gap(&mut self, now: Duration) {
        let Some(dry) = self.dry.take() else { return };
        if now.saturating_sub(dry).as_secs_f64() > PAUSE {
            return;
        }
        self.stats.underruns.fetch_add(1, Ordering::Relaxed);
        let is_settled =
            (self.first).is_some_and(|first| dry.saturating_sub(first).as_secs_f64() > SETTLING);
        if self.adaptive && is_settled {
            self.margin = (self.margin * 1.5).min(MAX_MARGIN.as_secs_f64());
            self.steady = 0.0;
        }
    }

    fn apply_ratio(&mut self) {
        let correction = self.control.correction();
        if let Some(resampler) = &mut self.resampler {
            // In range by construction; a refusal would keep the previous ratio.
            let _ = resampler.set_resample_ratio(self.ratio * (1.0 - correction), true);
        }
        self.stats
            .drift_ppm
            .store((correction * 1e6) as i32, Ordering::Relaxed);
    }

    fn discard(&mut self, frames: usize) {
        if frames > 0
            && let Ok(chunk) = self.consumer.read_chunk(frames * self.width)
        {
            chunk.commit_all();
        }
    }

    /// Produces the next `frames` frames of `chunk`, and moves on to the next state at a gap. Live
    /// streams always render whole chunks.
    fn render(&mut self, frames: usize) {
        if self.pace == Pace::Fed
            && let Some(resampler) = &mut self.resampler
        {
            // At most the size it was made with, which is all it asks for.
            let _ = resampler.set_chunk_size(frames);
        }
        let needed = self
            .resampler
            .as_ref()
            .map_or(CHUNK, Resampler::input_frames_next);
        let wanted = if matches!(self.state, State::Flushing(_)) {
            0
        } else {
            needed
        };
        let lead = self.lead.min(wanted);
        self.lead -= lead;
        let taken = lead + (wanted - lead).min(self.fill());
        let (silence, samples) = self.input[..taken * self.width].split_at_mut(lead * self.width);
        silence.fill(0.0);
        if self.consumer.pop_entire_slice(samples).is_err() {
            // Only this thread removes samples, so what was counted is there.
            samples.fill(0.0);
        }
        self.resample(needed, taken);

        let mut fade_out = false;
        match self.state {
            State::Flushing(left) if left <= frames => {
                self.state = State::Filling;
                self.restart();
            }
            State::Flushing(left) => self.state = State::Flushing(left - frames),
            _ if taken < needed && self.pace == Pace::Fed => {
                // The end of a sound, or a late producer: let the filter ring out.
                self.stats.underruns.fetch_add(1, Ordering::Relaxed);
                let delay = self.resampler.as_ref().map_or(0, Resampler::output_delay);
                self.state = State::Flushing(2 * delay);
            }
            _ if taken < needed => {
                self.dry = Some(self.now);
                fade_out = true;
                self.state = State::Filling;
            }
            _ if self.skip > 0 => {
                fade_out = true;
                let excess = std::mem::take(&mut self.skip).min(self.fill());
                self.discard(excess);
                self.stats
                    .dropped
                    .fetch_add(excess as u64, Ordering::Relaxed);
            }
            _ => {}
        }
        if self.pace == Pace::Live {
            // An emptied filter lets the signal through after its delay only, so that is where the
            // fade begins.
            let delay = self.resampler.as_ref().map_or(0, Resampler::output_delay);
            let started = self.started;
            if started < delay + CHUNK {
                self.fade(|i| (started + i).saturating_sub(delay).min(CHUNK) as f32 / CHUNK as f32);
                self.started += CHUNK;
            }
        }
        if fade_out {
            self.fade(|i| 1.0 - (i + 1) as f32 / CHUNK as f32);
            self.restart();
        }
    }

    /// Runs `taken` frames of `input`, padded with silence to `needed`, into `chunk`.
    fn resample(&mut self, needed: usize, taken: usize) {
        let width = self.width;
        let Some(resampler) = &mut self.resampler else {
            // Copying needs no rendering, see `read_copied`.
            return;
        };
        let indexing = Indexing {
            partial_len: (taken < needed).then_some(taken),
            ..Indexing::default()
        };
        let input = InterleavedSlice::new(&self.input[..taken * width], width, taken);
        let output = InterleavedSlice::new_mut(&mut self.chunk[..], width, CHUNK);
        // The sizes come from the resampler itself, so none of this can fail; silence is the safe
        // answer if it did.
        let done = match (input, output) {
            (Ok(input), Ok(mut output)) => resampler
                .process_into_buffer(&input, &mut output, Some(&indexing))
                .is_ok(),
            _ => false,
        };
        if !done {
            self.chunk.fill(0.0);
        }
    }

    /// Clears the filter history, keeping the learned ratio.
    fn restart(&mut self) {
        if let Some(resampler) = &mut self.resampler {
            resampler.reset();
        }
        self.started = 0;
        self.skip = 0;
        self.apply_ratio();
    }

    fn fade(&mut self, gain: impl Fn(usize) -> f32) {
        for (i, frame) in self.chunk.chunks_exact_mut(self.width).enumerate() {
            frame.iter_mut().for_each(|s| *s *= gain(i));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINE: AudioFormat = AudioFormat::STEREO_48K;

    fn spec(input: AudioFormat, output: AudioFormat, pace: Pace) -> RingSpec {
        RingSpec {
            input,
            output,
            pace,
            margin: Duration::from_millis(5),
            adaptive: false,
            capacity: Duration::from_millis(500),
        }
    }

    fn at(seconds: f64) -> Duration {
        Duration::from_secs_f64(10.0 + seconds)
    }

    /// Two devices with clocks of their own, on a simulated time line.
    struct Clocks {
        input: AudioFormat,
        /// Producer's clock error.
        ppm: f64,
        period: usize,
        block: usize,
        output: AudioFormat,
        /// Largest scheduling delay of the producer in seconds.
        jitter: f64,
        seconds: f64,
        frequency: f64,
    }

    struct Outcome {
        left: Vec<f32>,
        underruns: u64,
        dropped: u64,
        ppm: f64,
        /// Extremes of the real buffer level in seconds during the second half.
        level: (f64, f64),
        latency: Duration,
    }

    impl Clocks {
        fn run(&self) -> Outcome {
            let (mut writer, mut reader) = ring(spec(self.input, self.output, Pace::Live)).unwrap();
            let rate = f64::from(self.input.sample_rate) * (1.0 + self.ppm * 1e-6);
            let channels = usize::from(self.input.channels);
            let out_channels = usize::from(self.output.channels);
            let mut period = vec![0.0f32; self.period * channels];
            let mut block = vec![0.0f32; self.block * out_channels];
            let (mut produced, mut consumed) = (0usize, 0usize);
            let mut left = Vec::new();
            let mut level = (f64::MAX, f64::MIN);
            let mut seed = 7u32;
            let mut delay = 0.0;
            loop {
                let next_out = consumed as f64 / f64::from(self.output.sample_rate);
                if next_out > self.seconds {
                    break;
                }
                let next_in = (produced + self.period) as f64 / rate + delay;
                if next_in <= next_out {
                    for (i, frame) in period.chunks_exact_mut(channels).enumerate() {
                        // The tone is exact in real time, whatever the producer's clock says.
                        let t = (produced + i) as f64 / rate;
                        frame.fill((t * self.frequency * std::f64::consts::TAU).sin() as f32 * 0.5);
                    }
                    writer.write_or_drop(&period, at(next_in), |s| s);
                    produced += self.period;
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    delay = f64::from(seed) / f64::from(u32::MAX) * self.jitter;
                } else {
                    reader.read(&mut block, at(next_out));
                    left.extend(block.iter().step_by(out_channels));
                    if next_out > self.seconds / 2.0 {
                        let (_, frames, _) = reader.level(at(next_out));
                        let seconds = frames / reader.input_rate;
                        level = (level.0.min(seconds), level.1.max(seconds));
                    }
                    consumed += self.block;
                }
            }
            let stats = reader.stats();
            Outcome {
                left,
                underruns: stats.underruns.load(Ordering::Relaxed),
                dropped: stats.dropped.load(Ordering::Relaxed),
                ppm: f64::from(stats.drift_ppm.load(Ordering::Relaxed)),
                level,
                latency: reader.stats().latency(),
            }
        }
    }

    /// How far `samples` are from a sine of `frequency`, as a fraction of its power.
    fn residual(samples: &[f32], frequency: f64, rate: f64) -> f64 {
        let (mut s, mut c, mut power) = (0.0, 0.0, 0.0);
        for (i, sample) in samples.iter().enumerate() {
            let phase = i as f64 / rate * frequency * std::f64::consts::TAU;
            let x = f64::from(*sample);
            s += x * phase.sin();
            c += x * phase.cos();
            power += x * x;
        }
        let n = samples.len() as f64;
        1.0 - (s * s + c * c) * 2.0 / n / power
    }

    #[test]
    fn clocks_that_differ_stay_together_for_minutes() {
        for (rate, ppm) in [
            (48_000, 150.0),
            (48_000, -150.0),
            (44_100, 80.0),
            (96_000, -40.0),
        ] {
            let clocks = Clocks {
                input: AudioFormat::new(rate, 2),
                ppm,
                period: 480,
                block: 240,
                output: ENGINE,
                jitter: 0.002,
                seconds: 120.0,
                frequency: 440.0,
            };
            let outcome = clocks.run();
            assert_eq!(outcome.underruns, 0, "{rate} {ppm}");
            assert_eq!(outcome.dropped, 0, "{rate} {ppm}");
            assert!((outcome.ppm - ppm).abs() < 60.0, "{ppm}: {}", outcome.ppm);
            // Without compensation 150 ppm over the second minute would move the level by 9 ms.
            let (low, high) = outcome.level;
            assert!(high - low < 0.004, "{rate} {ppm}: {low} {high}");

            // The tone comes out at its true pitch and clean. Short windows, because the ratio is
            // allowed to wander within a few ppm.
            let tail = &outcome.left[outcome.left.len() - 48_000..];
            for window in tail.chunks(4_800) {
                let residual = residual(window, 440.0, 48_000.0);
                assert!(residual < 1e-4, "{rate} {ppm}: {residual}");
            }
        }
    }

    #[test]
    fn an_uncompensated_ring_would_have_failed() {
        // The same clocks through a reader whose control loop is disabled, to show the test above
        // tests something.
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Live)).unwrap();
        let rate = 48_000.0 * (1.0 - 300e-6);
        let (mut produced, mut consumed) = (0usize, 0usize);
        while consumed < 48_000 * 60 {
            let now = consumed as f64 / 48_000.0;
            if (produced + 480) as f64 / rate <= now {
                writer.write_or_drop(&[0.1f32; 960], at(now), |s| s);
                produced += 480;
            } else {
                reader.control = DriftController::default();
                reader.read(&mut [0.0; 480], at(now));
                reader.control = DriftController::default();
                consumed += 240;
            }
        }
        assert!(reader.stats().underruns.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn large_device_periods_raise_the_target_instead_of_running_dry() {
        let clocks = Clocks {
            input: ENGINE,
            ppm: 50.0,
            period: 2_048,
            block: 240,
            output: ENGINE,
            jitter: 0.001,
            seconds: 30.0,
            frequency: 440.0,
        };
        let outcome = clocks.run();
        assert_eq!(outcome.underruns, 0);
        assert!(outcome.latency > Duration::from_millis(47));
        assert!(outcome.latency < Duration::from_millis(56));
    }

    #[test]
    fn smaller_bursts_lower_the_delay_without_a_change_of_pitch() {
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Live)).unwrap();
        let mut block = [0.0f32; 480];
        let mut delays = Vec::new();
        for step in 0..12_000u32 {
            let now = at(f64::from(step) * 0.005);
            // 40 ms at a time for the first 10 s, then 5 ms.
            let blocks = if step <= 2_000 { 8 } else { 1 };
            if step % blocks == 0 {
                writer.write_or_drop(&vec![0.1f32; 480 * blocks as usize], now, |s| s);
            }
            reader.read(&mut block, now);
            if step >= 2_000 {
                let ppm = reader.stats().drift_ppm.load(Ordering::Relaxed);
                assert!(ppm.abs() < 800, "{ppm} at step {step}");
            }
            delays.push(reader.stats().latency());
        }
        assert!(delays[1_900] > Duration::from_millis(49));
        assert!(delays[11_999] < Duration::from_millis(30));
        assert_eq!(reader.stats().underruns.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn it_feeds_an_output_device_of_another_format() {
        let clocks = Clocks {
            input: ENGINE,
            ppm: -100.0,
            period: 240,
            block: 441,
            output: AudioFormat::new(44_100, 6),
            jitter: 0.001,
            seconds: 60.0,
            frequency: 1_000.0,
        };
        let outcome = clocks.run();
        assert_eq!(outcome.underruns, 0);
        let tail = &outcome.left[outcome.left.len() - 4_410..];
        assert!(residual(tail, 1_000.0, 44_100.0) < 1e-4);
    }

    #[test]
    fn a_stall_fades_out_and_the_stream_resumes() {
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Live)).unwrap();
        let mut out = Vec::new();
        let mut block = [0.0f32; 480];
        // 5 ms steps; the producer is silent from 0.5 s to 0.7 s.
        for step in 0..300 {
            let now = at(step as f64 * 0.005);
            if !(100..140).contains(&step) {
                writer.write_or_drop(&[0.5f32; 480], now, |s| s);
            }
            reader.read(&mut block, now);
            out.extend(block.iter().step_by(2).copied());
        }
        assert_eq!(reader.stats().underruns.load(Ordering::Relaxed), 1);
        assert!(out[20_000] > 0.49, "plays before");
        assert_eq!(out[30_000], 0.0, "silent during");
        assert!(*out.last().unwrap() > 0.49, "plays after");
        let jump = out.windows(2).map(|w| (w[1] - w[0]).abs());
        assert!(jump.fold(0.0, f32::max) < 0.05, "no click");
    }

    /// Runs a device ring in 5 ms steps, during some of which the producer stalls, and returns the
    /// delay after each and the dropouts.
    fn with_stalls(steps: u32, stalls: impl Fn(u32) -> bool) -> (Vec<Duration>, u64) {
        let adaptive = RingSpec {
            adaptive: true,
            ..spec(ENGINE, ENGINE, Pace::Live)
        };
        let (mut writer, mut reader) = ring(adaptive).unwrap();
        let mut block = [0.0f32; 480];
        let mut delays = Vec::new();
        for step in 0..steps {
            let now = at(f64::from(step) * 0.005);
            if !stalls(step) {
                writer.write_or_drop(&[0.5f32; 480], now, |s| s);
            }
            reader.read(&mut block, now);
            delays.push(reader.stats().latency());
        }
        (delays, reader.stats().underruns.load(Ordering::Relaxed))
    }

    #[test]
    fn the_delay_returns_to_normal_after_dropouts() {
        // Six stalls of 100 ms, 2 s apart, then three minutes of peace.
        let stall = |step: u32| (1_000..3_400).contains(&step) && step % 400 < 20;
        let (delays, underruns) = with_stalls(40_000, stall);
        assert_eq!(underruns, 6);
        let normal = delays[900];
        assert!(delays[4_000] > normal + Duration::from_millis(30));
        let steady = delays[8_000];
        assert!(steady > normal + Duration::from_millis(30), "not at once");
        let last = delays[39_999];
        assert!(
            last < normal + Duration::from_millis(1),
            "{normal:?} {last:?}"
        );
    }

    #[test]
    fn dropouts_at_the_start_and_pauses_do_not_add_delay() {
        let normal = with_stalls(2_000, |_| false).0[1_999];
        // Late three times within the first second.
        let (delays, underruns) = with_stalls(2_000, |step| step < 180 && step % 60 > 40);
        assert_eq!(underruns, 3);
        assert!(delays[1_999].abs_diff(normal) < Duration::from_millis(1));
        // An application that stops playing for 2 s at a time is not late.
        let (delays, underruns) = with_stalls(4_000, |step| step > 400 && step % 800 < 400);
        assert_eq!(underruns, 0);
        assert!(delays[3_999].abs_diff(normal) < Duration::from_millis(1));
    }

    #[test]
    fn an_output_sleeps_through_silence_and_plays_the_whole_first_sound() {
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Live)).unwrap();
        let calls = Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let alarm = move || {
            counter.fetch_add(1, Ordering::Relaxed);
        };
        reader.stats().set_alarm(alarm);
        let mut block = [0.0f32; 480];
        for step in 0..100 {
            writer.write_or_wake(&[0.0; 480], at(f64::from(step) * 0.005));
            reader.read(&mut block, at(f64::from(step) * 0.005));
        }
        assert!(reader.sleep());
        for step in 100..1_000 {
            writer.write_or_wake(&[0.0; 480], at(f64::from(step) * 0.005));
        }
        assert_eq!(writer.buffered_frames(), 0, "silence is not kept");
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        // A rising ramp, of which the device plays the first part 40 ms late.
        let mut heard = Vec::new();
        for step in 0..100u32 {
            let now = at(5.0 + f64::from(step) * 0.005);
            let sound: Vec<f32> = (0..480)
                .map(|i| (step * 240 + i / 2 + 1) as f32 * 1e-4 % 1.0)
                .collect();
            writer.write_or_wake(&sound, now);
            if step == 8 {
                reader.wake();
            }
            if step >= 8 {
                reader.read(&mut block, now);
                heard.extend(block.iter().step_by(2).copied());
            }
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1, "called once");
        assert_eq!(reader.stats().dropped.load(Ordering::Relaxed), 0);
        // The first peak of the ramp is 10000 frames after its start.
        let peak = heard.iter().position(|s| *s > 0.95).unwrap();
        let start = heard.iter().position(|s| *s > 1e-3).unwrap();
        assert!((9_300..9_700).contains(&(peak - start)), "{start} {peak}");
        // Sound that comes while it falls asleep keeps it awake.
        assert!(!{
            writer.write_or_wake(&[0.5; 480], at(6.0));
            reader.stats.asleep.store(true, Ordering::SeqCst);
            reader.fill() == 0
        });
    }

    #[test]
    fn a_backlog_is_dropped_without_a_click() {
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Live)).unwrap();
        let mut block = [0.0f32; 480];
        let mut out = Vec::new();
        for step in 0..400 {
            let now = at(step as f64 * 0.005);
            writer.write_or_drop(&[0.5f32; 480], now, |s| s);
            if step == 200 {
                // A hiccup made the producer deliver 200 ms at once.
                writer.write_or_drop(&vec![0.5f32; 2 * 9_600], now, |s| s);
            }
            reader.read(&mut block, now);
            out.extend(block.iter().step_by(2).copied());
        }
        let (_, level, _) = reader.level(at(2.0));
        assert!(level < 0.35 * 48_000.0, "{level}");
        let jump = out.windows(2).map(|w| (w[1] - w[0]).abs());
        assert!(jump.fold(0.0, f32::max) < 0.05, "no click");
    }

    #[test]
    fn the_tail_of_a_live_stream_is_played_when_it_stops_short_of_the_target() {
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Live)).unwrap();
        writer.write_or_drop(&[0.5f32; 400], at(0.0), |s| s);
        let mut block = [0.0f32; 480];
        let mut heard = 0.0f32;
        for step in 0..20 {
            reader.read(&mut block, at(step as f64 * 0.005));
            heard = block.iter().fold(heard, |a, b| a.max(*b));
        }
        assert!(heard > 0.3, "{heard}");
        assert_eq!(reader.fill(), 0);
    }

    #[test]
    fn a_fed_ring_of_the_same_rate_is_bit_exact() {
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Fed)).unwrap();
        let samples: Vec<f32> = (0..2_000).map(|i| (i as f32 * 0.37).sin()).collect();
        assert_eq!(writer.write(&samples, at(0.0), |s| s), 1_000);
        let mut out = vec![9.0; 2_400];
        assert!(reader.read(&mut out, at(0.0)));
        assert_eq!(&out[..2_000], &samples[..]);
        assert!(out[2_000..].iter().all(|s| *s == 0.0));
        assert!(!reader.read(&mut out, at(0.1)));
        assert!(!reader.read(&mut out, at(0.2)));
        assert_eq!(
            reader.stats().underruns.load(Ordering::Relaxed),
            1,
            "the end"
        );
    }

    /// Pushes one block before each read, as a producer that renders along with the mixer does.
    fn block_by_block(input: AudioFormat, blocks: usize, late: Option<usize>) -> (Vec<f32>, u64) {
        const FRAMES: usize = 240;
        let (mut writer, mut reader) = ring(spec(input, ENGINE, Pace::Fed)).unwrap();
        let channels = usize::from(input.channels);
        let rate = input.sample_rate as usize;
        let sample = |i: usize| (i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin();
        let mut out = Vec::new();
        let mut pushed = 0;
        for block in 0..blocks {
            if late != Some(block) {
                let end = (block + 1) * FRAMES * rate / 48_000;
                let samples: Vec<f32> = (pushed..end)
                    .flat_map(|i| std::iter::repeat_n(sample(i), channels))
                    .collect();
                assert_eq!(writer.write(&samples, at(0.0), |s| s), end - pushed);
                pushed = end;
            }
            let mut read = [9.0; 2 * FRAMES];
            reader.read(&mut read, at(0.0));
            out.extend(read.iter().step_by(2));
        }
        (out, reader.stats().underruns.load(Ordering::Relaxed))
    }

    #[test]
    fn a_fed_producer_of_one_block_per_block_leaves_no_gaps() {
        for rate in [48_000, 24_000, 44_100, 22_050, 96_000, 11_025] {
            for channels in [1, 2, 6] {
                let (out, underruns) = block_by_block(AudioFormat::new(rate, channels), 400, None);
                assert_eq!(underruns, 0, "{rate}");
                let gaps = out.windows(3).skip(600).filter(|w| **w == [0.0; 3]);
                assert_eq!(gaps.count(), 0, "{rate}");
                let left = residual(&out[48_000..], 440.0, 48_000.0);
                assert!(left < 1e-4, "{rate}: {left}");
            }
        }
    }

    #[test]
    fn a_fed_producer_that_is_late_is_counted_and_goes_on_cleanly() {
        let (out, underruns) = block_by_block(ENGINE, 100, Some(50));
        assert_eq!(underruns, 1);
        assert!(out[50 * 240..51 * 240].iter().all(|s| *s == 0.0));
        let (out, underruns) = block_by_block(AudioFormat::new(24_000, 1), 100, Some(50));
        assert_eq!(underruns, 1);
        assert!(residual(&out[60 * 240..], 440.0, 48_000.0) < 1e-4);
    }

    #[test]
    fn a_fed_ring_of_another_rate_plays_to_the_very_end() {
        let input = AudioFormat::new(44_100, 1);
        let (mut writer, mut reader) = ring(spec(input, ENGINE, Pace::Fed)).unwrap();
        let samples: Vec<f32> = (0..4_410)
            .map(|i| (i as f32 / 44_100.0 * 440.0 * std::f32::consts::TAU).sin())
            .collect();
        assert_eq!(writer.write(&samples, at(0.0), |s| s), 4_410);
        let mut out = vec![0.0; 2 * 9_600];
        reader.read(&mut out, at(0.0));
        let energy = |s: &[f32]| s.iter().map(|x| f64::from(x * x)).sum::<f64>();
        // 100 ms of a unit sine is 4800 frames of mean power one half, on both sides.
        assert!(
            (energy(&out) / 4_800.0 - 1.0).abs() < 0.01,
            "{}",
            energy(&out)
        );
        assert!(out[2 * 5_200..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn a_full_ring_refuses_and_counts() {
        let (mut writer, reader) = ring(RingSpec {
            capacity: Duration::from_millis(20),
            ..spec(ENGINE, ENGINE, Pace::Live)
        })
        .unwrap();
        assert_eq!(writer.free_frames(), 960);
        assert_eq!(writer.write_or_drop(&[0.0f32; 2_400], at(0.0), |s| s), 960);
        assert_eq!(writer.buffered_frames(), 960);
        assert_eq!(writer.stats().dropped.load(Ordering::Relaxed), 240);
        drop(reader);
        assert!(writer.is_abandoned());
    }

    #[test]
    fn samples_that_are_not_numbers_become_silence() {
        let (mut writer, mut reader) = ring(spec(ENGINE, ENGINE, Pace::Fed)).unwrap();
        writer.write(&[f32::NAN, 0.5, f32::INFINITY, -0.5], at(0.0), |s| s);
        let mut out = [9.0; 4];
        reader.read(&mut out, at(0.0));
        assert_eq!(out, [0.0, 0.5, 0.0, -0.5]);
    }

    #[test]
    fn impossible_formats_are_errors() {
        for bad in [
            AudioFormat::new(0, 2),
            AudioFormat::new(48_000, 0),
            AudioFormat::new(48_000, 100),
        ] {
            assert!(ring(spec(bad, ENGINE, Pace::Live)).is_err());
        }
    }
}
