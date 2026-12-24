//! Level and loudness meters.
//!
//! [`LoudnessMeter`] measures by ITU-R BS.1770 and EBU R128. [`level_meter`] makes a pair: a
//! [`LevelMeter`] that lives in the audio callback and a [`MeterReader`] any other thread can poll
//! without locks.

use crate::util::biquad::{Coeffs, State};
use crate::util::oversample::Upsampler;
use crate::util::{gain_to_db, time_coeff};
use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

/// Reading of a loudness meter before it has heard anything: silence.
pub const SILENCE_LUFS: f32 = f32::NEG_INFINITY;

/// Sub-blocks of 100 ms in the short-term window of 3 s.
const SHORT: usize = 30;
/// Sub-blocks in the momentary window of 400 ms.
const MOMENTARY: usize = 4;
/// Histogram of block loudness from -70 LUFS upwards in steps of 0.05 LU.
const HISTOGRAM_BINS: usize = 1800;
const HISTOGRAM_STEP: f64 = 0.05;
const ABSOLUTE_GATE: f64 = -70.0;

/// The two K-weighting filters, for any sample rate.
fn k_weighting(sample_rate: f64) -> [Coeffs; 2] {
    // Analog prototypes behind the 48 kHz coefficients printed in BS.1770.
    let shelf = {
        let k = (PI * 1_681.974_450_955_533 / sample_rate).tan();
        let q = 0.707_175_236_955_419_6;
        let vh = 10f64.powf(3.999_843_853_973_347 / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        Coeffs {
            b0: (vh + vb * k / q + k * k) / a0,
            b1: 2.0 * (k * k - vh) / a0,
            b2: (vh - vb * k / q + k * k) / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
        }
    };
    let high_pass = {
        let k = (PI * 38.135_470_876_024_44 / sample_rate).tan();
        let q = 0.500_327_037_323_877_3;
        let a0 = 1.0 + k / q + k * k;
        Coeffs {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
        }
    };
    [shelf, high_pass]
}

fn lufs(energy: f64) -> f32 {
    if energy <= 0.0 {
        SILENCE_LUFS
    } else {
        (-0.691 + 10.0 * energy.log10()) as f32
    }
}

/// Weight of a channel: surround channels count 1.41 times, the LFE of 5.1 not at all.
fn channel_weight(channel: usize, channels: usize) -> f64 {
    match (channels, channel) {
        (5, 3..) => 1.41,
        (6.., 3) => 0.0,
        (6.., 4..) => 1.41,
        _ => 1.0,
    }
}

/// Momentary, short-term and integrated loudness and true peak, by EBU R128.
///
/// Memory use is constant for any program length: gated blocks go into a histogram. `process` is
/// safe on the audio thread. Channel order is L, R, C, (LFE,) Ls, Rs.
#[derive(Clone, Debug)]
pub struct LoudnessMeter {
    filters: [Coeffs; 2],
    states: Vec<[State; 2]>,
    weights: Vec<f64>,
    block_len: usize,
    block_pos: usize,
    block_energy: f64,
    /// Mean energy of the last sub-blocks, newest at `newest`.
    recent: [f64; SHORT],
    newest: usize,
    filled: usize,
    /// Number and summed energy of the blocks per loudness step.
    histogram: Vec<(u64, f64)>,
    upsamplers: Vec<Upsampler>,
    true_peak: f32,
    blocks: u64,
}

impl LoudnessMeter {
    /// Creates a meter for a stream format.
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            filters: k_weighting(f64::from(sample_rate.max(1))),
            states: vec![[State::default(); 2]; channels],
            weights: (0..channels).map(|c| channel_weight(c, channels)).collect(),
            block_len: (sample_rate as usize / 10).max(1),
            block_pos: 0,
            block_energy: 0.0,
            recent: [0.0; SHORT],
            newest: 0,
            filled: 0,
            histogram: vec![(0, 0.0); HISTOGRAM_BINS],
            upsamplers: Vec::new(),
            true_peak: 0.0,
            blocks: 0,
        }
    }

    /// Also measures the true peak. Costs about as much as everything else together.
    #[must_use]
    pub fn with_true_peak(mut self) -> Self {
        self.upsamplers = vec![Upsampler::new(); self.states.len()];
        self
    }

    /// Measures interleaved frames.
    pub fn process(&mut self, interleaved: &[f32]) {
        let channels = self.states.len();
        if channels == 0 {
            return;
        }
        let [shelf, high_pass] = self.filters;
        for frame in interleaved.chunks_exact(channels) {
            for ((x, state), weight) in frame.iter().zip(&mut self.states).zip(&self.weights) {
                let y = state[0].tick(&shelf, f64::from(*x));
                let y = state[1].tick(&high_pass, y);
                self.block_energy += y * y * weight;
            }
            self.block_pos += 1;
            if self.block_pos == self.block_len {
                self.finish_block();
            }
        }
        for state in self.states.iter_mut().flatten() {
            state.flush();
        }
        if !self.upsamplers.is_empty() {
            for frame in interleaved.chunks_exact(channels) {
                for (x, up) in frame.iter().zip(&mut self.upsamplers) {
                    let peak = up.push(*x).iter().fold(x.abs(), |p, y| p.max(y.abs()));
                    self.true_peak = self.true_peak.max(peak);
                }
            }
        }
    }

    fn finish_block(&mut self) {
        self.newest = (self.newest + 1) % SHORT;
        self.recent[self.newest] = self.block_energy / self.block_len as f64;
        self.block_energy = 0.0;
        self.block_pos = 0;
        self.filled = (self.filled + 1).min(SHORT);
        self.blocks += 1;
        if self.filled >= MOMENTARY {
            // Gating blocks are 400 ms long and overlap by 75%: one per sub-block.
            let energy = self.mean(MOMENTARY);
            let loudness = f64::from(lufs(energy));
            if loudness > ABSOLUTE_GATE {
                let bin = ((loudness - ABSOLUTE_GATE) / HISTOGRAM_STEP) as usize;
                let slot = &mut self.histogram[bin.min(HISTOGRAM_BINS - 1)];
                slot.0 += 1;
                slot.1 += energy;
            }
        }
    }

    fn mean(&self, blocks: usize) -> f64 {
        (0..blocks)
            .map(|i| self.recent[(self.newest + SHORT - i) % SHORT])
            .sum::<f64>()
            / blocks as f64
    }

    /// Loudness of the last 400 ms in LUFS.
    pub fn momentary(&self) -> f32 {
        if self.filled < MOMENTARY {
            SILENCE_LUFS
        } else {
            lufs(self.mean(MOMENTARY))
        }
    }

    /// Loudness of the last 3 s in LUFS. During the first 3 s, of what there is.
    pub fn short_term(&self) -> f32 {
        if self.filled < MOMENTARY {
            SILENCE_LUFS
        } else {
            lufs(self.mean(self.filled))
        }
    }

    /// Gated loudness since the start or the last [`reset`](Self::reset), in LUFS.
    pub fn integrated(&self) -> f32 {
        let total = |bins: &[(u64, f64)]| {
            bins.iter()
                .fold((0u64, 0.0f64), |(n, e), (c, s)| (n + c, e + s))
        };
        let (count, energy) = total(&self.histogram);
        if count == 0 {
            return SILENCE_LUFS;
        }
        let relative_gate = f64::from(lufs(energy / count as f64)) - 10.0;
        let first = ((relative_gate - ABSOLUTE_GATE) / HISTOGRAM_STEP).max(0.0) as usize;
        let (count, energy) = total(&self.histogram[first.min(HISTOGRAM_BINS)..]);
        if count == 0 {
            SILENCE_LUFS
        } else {
            lufs(energy / count as f64)
        }
    }

    /// Highest true peak so far in dBTP, or silence without [`with_true_peak`](Self::with_true_peak).
    pub fn true_peak_db(&self) -> f32 {
        if self.true_peak > 0.0 {
            gain_to_db(self.true_peak)
        } else {
            f32::NEG_INFINITY
        }
    }

    /// Number of finished 100 ms blocks; readings only change when it does.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// Forgets everything.
    pub fn reset(&mut self) {
        self.states.fill([State::default(); 2]);
        self.block_pos = 0;
        self.block_energy = 0.0;
        self.recent = [0.0; SHORT];
        self.filled = 0;
        self.reset_integrated();
        self.upsamplers.iter_mut().for_each(Upsampler::reset);
    }

    /// Restarts the integrated loudness and the true peak.
    pub fn reset_integrated(&mut self) {
        self.histogram.fill((0, 0.0));
        self.true_peak = 0.0;
    }
}

/// An `f32` in an atomic cell.
#[derive(Debug, Default)]
pub(crate) struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(value: f32) -> Self {
        Self(AtomicU32::new(value.to_bits()))
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }

    pub fn set(&self, value: f32) {
        self.0.store(value.to_bits(), Relaxed);
    }
}

/// Most channels a [`LevelMeter`] reports one by one.
pub const METER_CHANNELS: usize = 8;

/// One reading of a [`LevelMeter`]. Levels are in dBFS, silence is minus infinity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    /// Channels with a reading.
    pub channels: usize,
    /// Peak per channel; falls by 24 dB per second, so short peaks stay visible.
    pub peak_db: [f32; METER_CHANNELS],
    /// RMS per channel over about 100 ms.
    pub rms_db: [f32; METER_CHANNELS],
    /// Whether a sample passed 0 dBFS since the last [`MeterReader::reset`].
    pub clipped: bool,
    /// Momentary loudness.
    pub momentary_lufs: f32,
    /// Short-term loudness.
    pub short_term_lufs: f32,
    /// Integrated loudness since the last [`MeterReader::reset`].
    pub integrated_lufs: f32,
}

#[derive(Debug)]
struct SharedLevels {
    channels: usize,
    peak: [AtomicF32; METER_CHANNELS],
    rms: [AtomicF32; METER_CHANNELS],
    clipped: AtomicBool,
    momentary: AtomicF32,
    short_term: AtomicF32,
    integrated: AtomicF32,
    reset: AtomicBool,
}

/// The audio side of a level meter. `process` is real-time safe.
#[derive(Debug)]
pub struct LevelMeter {
    shared: Arc<SharedLevels>,
    channels: usize,
    peak: [f32; METER_CHANNELS],
    square: [f32; METER_CHANNELS],
    peak_fall: f32,
    rms_coeff: f32,
    loudness: Option<LoudnessMeter>,
    seen_blocks: u64,
}

/// The reading side of a level meter. Cheap to clone and usable from any thread.
#[derive(Clone, Debug)]
pub struct MeterReader(Arc<SharedLevels>);

/// Creates a level meter. Without `loudness` it only measures peak and RMS, which costs less.
pub fn level_meter(sample_rate: u32, channels: usize, loudness: bool) -> (LevelMeter, MeterReader) {
    let silent = || std::array::from_fn(|_| AtomicF32::new(0.0));
    let shared = Arc::new(SharedLevels {
        channels: channels.min(METER_CHANNELS),
        peak: silent(),
        rms: silent(),
        clipped: AtomicBool::new(false),
        momentary: AtomicF32::new(SILENCE_LUFS),
        short_term: AtomicF32::new(SILENCE_LUFS),
        integrated: AtomicF32::new(SILENCE_LUFS),
        reset: AtomicBool::new(false),
    });
    let sr = sample_rate as f32;
    let meter = LevelMeter {
        shared: Arc::clone(&shared),
        channels,
        peak: [0.0; METER_CHANNELS],
        square: [0.0; METER_CHANNELS],
        // 24 dB per second.
        peak_fall: 10f32.powf(-24.0 / 20.0 / sr),
        rms_coeff: time_coeff(0.1, sr),
        loudness: loudness.then(|| LoudnessMeter::new(sample_rate, channels)),
        seen_blocks: 0,
    };
    (meter, MeterReader(shared))
}

impl LevelMeter {
    /// Measures interleaved frames and publishes the new readings.
    pub fn process(&mut self, interleaved: &[f32]) {
        if self.channels == 0 {
            return;
        }
        if self.shared.reset.swap(false, Relaxed) {
            self.shared.clipped.store(false, Relaxed);
            if let Some(l) = &mut self.loudness {
                l.reset_integrated();
                self.shared.integrated.set(SILENCE_LUFS);
            }
        }
        let mut top = 0.0f32;
        for ch in 0..self.shared.channels {
            let (mut peak, mut square) = (self.peak[ch], self.square[ch]);
            for x in interleaved.iter().skip(ch).step_by(self.channels) {
                let a = x.abs();
                top = top.max(a);
                peak = a.max(peak * self.peak_fall);
                square = a * a + (square - a * a) * self.rms_coeff;
            }
            self.peak[ch] = crate::util::flush(peak);
            self.square[ch] = crate::util::flush(square);
            self.shared.peak[ch].set(self.peak[ch]);
            self.shared.rms[ch].set(self.square[ch].sqrt());
        }
        if top > 1.0 {
            self.shared.clipped.store(true, Relaxed);
        }
        if let Some(l) = &mut self.loudness {
            l.process(interleaved);
            if l.blocks() != self.seen_blocks {
                self.seen_blocks = l.blocks();
                self.shared.momentary.set(l.momentary());
                self.shared.short_term.set(l.short_term());
                self.shared.integrated.set(l.integrated());
            }
        }
    }
}

fn level_db(level: f32) -> f32 {
    if level > 1e-7 {
        gain_to_db(level)
    } else {
        f32::NEG_INFINITY
    }
}

impl MeterReader {
    /// Current readings.
    pub fn read(&self) -> Levels {
        let s = &self.0;
        Levels {
            channels: s.channels,
            peak_db: std::array::from_fn(|c| level_db(s.peak[c].get())),
            rms_db: std::array::from_fn(|c| level_db(s.rms[c].get())),
            clipped: s.clipped.load(Relaxed),
            momentary_lufs: s.momentary.get(),
            short_term_lufs: s.short_term.get(),
            integrated_lufs: s.integrated.get(),
        }
    }

    /// Clears the clip indicator and restarts the integrated loudness.
    pub fn reset(&self) {
        self.0.reset.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{sine, spread};
    use crate::util::db_to_gain;

    /// A 1 kHz sine on `channels` channels: segments of (peak dBFS, seconds).
    fn program(sample_rate: u32, channels: usize, segments: &[(f32, f32)]) -> Vec<f32> {
        let mut out = Vec::new();
        for (db, seconds) in segments {
            let tone = sine(1000.0, sample_rate, (seconds * sample_rate as f32) as usize);
            let tone: Vec<f32> = tone.iter().map(|x| x * db_to_gain(*db)).collect();
            out.extend(spread(&tone, channels));
        }
        out
    }

    fn measure(sample_rate: u32, channels: usize, signal: &[f32]) -> LoudnessMeter {
        let mut m = LoudnessMeter::new(sample_rate, channels).with_true_peak();
        signal.chunks(480 * channels).for_each(|b| m.process(b));
        m
    }

    #[test]
    fn k_weighting_matches_the_printed_coefficients() {
        let [shelf, high_pass] = k_weighting(48_000.0);
        for (got, printed) in [
            (shelf.b0, 1.535_124_859_586_97),
            (shelf.b1, -2.691_696_189_406_38),
            (shelf.b2, 1.198_392_810_852_85),
            (shelf.a1, -1.690_659_293_182_41),
            (shelf.a2, 0.732_480_774_215_85),
            (high_pass.a1, -1.990_047_454_833_98),
            (high_pass.a2, 0.990_072_250_366_21),
        ] {
            assert!((got - printed).abs() < 1e-7, "{got} vs {printed}");
        }
    }

    /// Test signals 1 to 5 of EBU Tech 3341, tolerance 0.1 LU.
    #[test]
    fn matches_the_ebu_reference_signals() {
        for sample_rate in [44_100, 48_000, 96_000] {
            for level in [-23.0, -33.0] {
                let m = measure(sample_rate, 2, &program(sample_rate, 2, &[(level, 20.0)]));
                for reading in [m.momentary(), m.short_term(), m.integrated()] {
                    assert!(
                        (reading - level).abs() < 0.1,
                        "{sample_rate}: {reading} vs {level}"
                    );
                }
            }
        }
        let cases: [&[(f32, f32)]; 3] = [
            &[(-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0)],
            &[
                (-72.0, 10.0),
                (-36.0, 10.0),
                (-23.0, 60.0),
                (-36.0, 10.0),
                (-72.0, 10.0),
            ],
            &[(-26.0, 20.0), (-20.0, 20.1), (-26.0, 20.0)],
        ];
        for segments in cases {
            let i = measure(48_000, 2, &program(48_000, 2, segments)).integrated();
            assert!((i + 23.0).abs() < 0.1, "{segments:?}: {i}");
        }
    }

    /// Test signal 6 of EBU Tech 3341: five channels.
    #[test]
    fn weighs_surround_channels() {
        let tone = sine(1000.0, 48_000, 48_000 * 20);
        let gains = [-28.0, -28.0, -24.0, -30.0, -30.0].map(db_to_gain);
        let signal: Vec<f32> = tone.iter().flat_map(|x| gains.map(|g| g * x)).collect();
        let i = measure(48_000, 5, &signal).integrated();
        assert!((i + 23.0).abs() < 0.1, "{i}");
    }

    #[test]
    fn true_peak_and_silence() {
        // A quarter-rate sine 45 degrees off: samples at -9 dB, true peak -6 dB.
        let s: Vec<f32> = (0..48_000)
            .map(|n| (std::f32::consts::PI * (0.5 * n as f32 + 0.25)).sin() * 0.5)
            .collect();
        let m = measure(48_000, 1, &s);
        assert!((m.true_peak_db() + 6.0).abs() < 0.3, "{}", m.true_peak_db());
        let m = measure(48_000, 2, &vec![0.0; 96_000]);
        assert_eq!(m.integrated(), SILENCE_LUFS);
        assert_eq!(m.momentary(), SILENCE_LUFS);
    }

    #[test]
    fn level_meter_reports_across_threads() {
        let (mut meter, reader) = level_meter(48_000, 2, true);
        let s = program(48_000, 2, &[(-12.0, 2.0)]);
        std::thread::spawn(move || s.chunks(960).for_each(|b| meter.process(b)))
            .join()
            .unwrap();
        let r = reader.read();
        assert_eq!(r.channels, 2);
        assert!((r.peak_db[0] + 12.0).abs() < 0.1);
        assert!((r.rms_db[1] + 15.01).abs() < 0.1);
        assert!((r.momentary_lufs + 12.0).abs() < 0.2);
        assert!(!r.clipped);
    }

    #[test]
    fn clip_indicator_latches_until_reset() {
        let (mut meter, reader) = level_meter(48_000, 1, false);
        meter.process(&[1.5]);
        meter.process(&[0.0; 480]);
        assert!(reader.read().clipped);
        reader.reset();
        meter.process(&[0.0; 480]);
        assert!(!reader.read().clipped);
    }
}
