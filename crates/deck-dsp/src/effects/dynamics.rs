//! Compressor, limiter, gate, expander, de-esser and multiband compressor.
//!
//! All of them link the channels: the loudest channel drives one gain for every channel, so the
//! stereo image stays put.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::{Effect, Telemetry};
use crate::util::biquad::{Biquad, Coeffs, Crossover, Shape};
use crate::util::delay::Align;
use crate::util::oversample::PeakFinder;
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use crate::util::{db_to_gain, flush, gain_to_db, ms_to_samples, time_coeff};

choice_enum! {
    /// How a compressor measures the level.
    Detection {
        /// Follows peaks: fast and strict.
        Peak = "Peak",
        /// Follows the RMS level over 10 ms: closer to perceived loudness. A sine reads 3 dB lower
        /// than with peak detection.
        Rms = "RMS",
    }
}

/// Smallest value among the last `len` pushed, in constant amortized time.
#[derive(Clone, Debug, Default)]
struct SlidingMin {
    /// Ring of (value, time) with rising values.
    queue: Vec<(f32, u64)>,
    first: usize,
    count: usize,
    now: u64,
    len: u64,
}

impl SlidingMin {
    fn new(len: usize) -> Self {
        Self {
            queue: vec![(0.0, 0); len + 1],
            first: 0,
            count: 0,
            now: 0,
            len: len as u64,
        }
    }

    #[inline]
    fn push(&mut self, x: f32) -> f32 {
        let size = self.queue.len();
        self.now += 1;
        if self.count > 0 && self.queue[self.first].1 + self.len <= self.now {
            self.first = (self.first + 1) % size;
            self.count -= 1;
        }
        while self.count > 0 && self.queue[(self.first + self.count - 1) % size].0 >= x {
            self.count -= 1;
        }
        self.queue[(self.first + self.count) % size] = (x, self.now);
        self.count += 1;
        self.queue[self.first].0
    }

    fn clear(&mut self) {
        self.count = 0;
        self.first = 0;
    }
}

/// How long a peak counts, in milliseconds: one period of the lowest voice, so that the level does
/// not flutter between its cycles. Kept short, because hold and release times start after it.
const PEAK_WINDOW_MS: f32 = 15.0;

/// Turns samples into a level in dB.
#[derive(Clone, Debug, Default)]
struct Detector {
    /// Negated recent samples; the smallest one is the peak.
    recent: SlidingMin,
    square: f32,
    rms_coeff: f32,
}

impl Detector {
    fn prepare(&mut self, sample_rate: f32) {
        self.recent = SlidingMin::new(ms_to_samples(PEAK_WINDOW_MS, sample_rate).max(1));
        self.rms_coeff = time_coeff(0.010, sample_rate);
        self.square = 0.0;
    }

    /// Highest level within [`PEAK_WINDOW_MS`].
    #[inline]
    fn peak(&mut self, x: f32) -> f32 {
        gain_to_db(self.recent.push(-x.abs()))
    }

    #[inline]
    fn rms(&mut self, x: f32) -> f32 {
        let square = x * x;
        self.square = flush(square + (self.square - square) * self.rms_coeff);
        0.5 * gain_to_db(self.square)
    }

    fn reset(&mut self) {
        self.recent.clear();
        self.square = 0.0;
    }
}

/// Longest time a fresh effect may take to settle, in milliseconds.
const MAX_SETTLING_MS: f32 = 400.0;

/// Samples until a level detector and an attack have caught up with the signal.
fn settling(attack_ms: f32, sample_rate: f32) -> usize {
    ms_to_samples((30.0 + 3.0 * attack_ms).min(MAX_SETTLING_MS), sample_rate)
}

/// Moves towards a target with different speeds up and down.
#[derive(Clone, Copy, Debug, Default)]
struct Ballistics {
    attack: f32,
    release: f32,
    value: f32,
}

impl Ballistics {
    fn set(&mut self, attack_ms: f32, release_ms: f32, sample_rate: f32) {
        self.attack = time_coeff(attack_ms * 0.001, sample_rate);
        self.release = time_coeff(release_ms * 0.001, sample_rate);
    }

    /// `target` above the value counts as attack.
    #[inline]
    fn next(&mut self, target: f32) -> f32 {
        let coeff = if target > self.value {
            self.attack
        } else {
            self.release
        };
        self.value = flush(target + (self.value - target) * coeff);
        self.value
    }
}

/// Gain reduction in dB (0 or more) of a compressor with a soft knee, for a steady level.
fn compression(level_db: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
    let over = level_db - threshold;
    let slope = 1.0 - 1.0 / ratio;
    if 2.0 * over <= -knee {
        0.0
    } else if knee > 0.0 && 2.0 * over < knee {
        slope * (over + knee / 2.0).powi(2) / (2.0 * knee)
    } else {
        slope * over
    }
}

#[inline]
fn loudest(frame: &[f32]) -> f32 {
    frame.iter().fold(0.0, |p, x| p.max(x.abs()))
}

params! {
    /// Settings of [`Compressor`].
    CompressorParams {
        /// Level above which the signal is turned down.
        threshold_db: num(-20.0, -60.0, 0.0, "dB", Linear) "Threshold";
        /// Decibels in for one decibel out, above the threshold.
        ratio: num(3.0, 1.0, 30.0, ":1", Log) "Ratio";
        /// Width of the soft transition around the threshold.
        knee_db: num(6.0, 0.0, 24.0, "dB", Linear) "Knee";
        /// Time to react to a louder signal.
        attack_ms: num(8.0, 0.1, 200.0, "ms", Log) "Attack";
        /// Time to recover.
        release_ms: num(120.0, 5.0, 2000.0, "ms", Log) "Release";
        /// Gain after compression.
        makeup_db: num(0.0, -12.0, 36.0, "dB", Linear) "Makeup Gain";
        /// Delays the signal so the compressor can react before a peak arrives. Adds latency.
        lookahead_ms: num(0.0, 0.0, 20.0, "ms", Linear) "Lookahead";
        /// High-pass on the detector only, so rumble does not trigger compression. 20 Hz is off.
        sidechain_hz: num(20.0, 20.0, 1000.0, "Hz", Log) "Sidechain High-pass";
        /// Level detector.
        detection: choice(Detection, Rms) "Detection";
        /// Share of the compressed signal; below 100 the dry signal is mixed in (parallel).
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

impl CompressorParams {
    /// Output level for a steady input level, without makeup and mix: the curve to draw.
    pub fn static_curve_db(&self, input_db: f32) -> f32 {
        input_db - compression(input_db, self.threshold_db, self.ratio, self.knee_db)
    }
}

/// Feed-forward compressor with soft knee, lookahead, sidechain filter and parallel mix.
#[derive(Debug)]
pub struct Compressor {
    p: CompressorParams,
    sample_rate: f32,
    channels: usize,
    lookahead: usize,
    align: Align,
    sidechain: Biquad,
    detector: Detector,
    reduction: Ballistics,
    makeup: Smoothed,
    mix: Smoothed,
    meter: f32,
}

impl Compressor {
    /// Creates the effect.
    pub fn new(p: CompressorParams) -> Self {
        Self {
            makeup: Smoothed::new(p.makeup_db),
            mix: Smoothed::new(p.mix / 100.0),
            p,
            sample_rate: 0.0,
            channels: 0,
            lookahead: 0,
            align: Align::default(),
            sidechain: Biquad::new(),
            detector: Detector::default(),
            reduction: Ballistics::default(),
            meter: 0.0,
        }
    }

    fn retune(&mut self) {
        self.reduction
            .set(self.p.attack_ms, self.p.release_ms, self.sample_rate);
        self.sidechain.set(if self.p.sidechain_hz <= 20.0 {
            Coeffs::IDENTITY
        } else {
            Coeffs::design(
                Shape::HighPass,
                f64::from(self.sample_rate),
                f64::from(self.p.sidechain_hz),
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            )
        });
    }
}

impl Effect for Compressor {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.lookahead = ms_to_samples(self.p.lookahead_ms, self.sample_rate);
        self.align = Align::new(channels, self.lookahead);
        self.sidechain.prepare(self.sample_rate, channels);
        self.detector.prepare(self.sample_rate);
        self.makeup.prepare(self.sample_rate, SMOOTH_MS);
        self.mix.prepare(self.sample_rate, SMOOTH_MS);
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let filtered = !self.sidechain.is_identity();
        let mut most = 0.0f32;
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let level = if filtered {
                self.sidechain.advance();
                frame.iter().enumerate().fold(0.0f32, |p, (ch, x)| {
                    p.max(self.sidechain.tick(ch, f64::from(*x)).abs() as f32)
                })
            } else {
                loudest(frame)
            };
            // Both run all the time, so that switching between them needs no start-up.
            let (peak_db, rms_db) = (self.detector.peak(level), self.detector.rms(level));
            let db = match self.p.detection {
                Detection::Peak => peak_db,
                Detection::Rms => rms_db,
            };
            let target = compression(db, self.p.threshold_db, self.p.ratio, self.p.knee_db);
            let reduction = self.reduction.next(target);
            most = most.max(reduction);
            let wet = db_to_gain(self.makeup.next() - reduction);
            let mix = self.mix.next();
            let gain = 1.0 + (wet - 1.0) * mix;
            for x in frame {
                *x = self.align.tick(*x) * gain;
            }
        }
        self.sidechain.flush();
        self.meter = most;
    }

    fn latency_samples(&self) -> usize {
        self.lookahead
    }

    fn settling_samples(&self) -> usize {
        settling(self.p.attack_ms, self.sample_rate)
    }

    fn reset(&mut self) {
        self.align.clear();
        self.sidechain.reset();
        self.detector.reset();
        self.reduction.value = 0.0;
        self.makeup.finish();
        self.mix.finish();
        self.meter = 0.0;
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Compressor).clone();
        self.makeup.set(self.p.makeup_db);
        self.mix.set(self.p.mix / 100.0);
        self.retune();
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            gain_reduction_db: self.meter,
            ..Telemetry::default()
        }
    }
}

params! {
    /// Settings of [`Limiter`].
    LimiterParams {
        /// Gain before the limiter.
        gain_db: num(0.0, -12.0, 36.0, "dB", Linear) "Input Gain";
        /// Level the output never exceeds.
        ceiling_db: num(-1.0, -24.0, 0.0, "dB", Linear) "Ceiling";
        /// Time to prepare for a peak; also the latency.
        lookahead_ms: num(3.0, 0.5, 20.0, "ms", Log) "Lookahead";
        /// Time to recover.
        release_ms: num(80.0, 5.0, 1000.0, "ms", Log) "Release";
        /// Also catches peaks between samples, which appear when the signal becomes analog or is
        /// encoded, and stays 0.3 dB below the ceiling to be safe.
        true_peak: flag(true) "True Peak";
    }
}

/// Samples by which the true-peak filter lags behind the signal.
const TRUE_PEAK_DELAY: usize = PeakFinder::DELAY;
/// How far below the ceiling the true-peak mode aims, in dB. Covers what the measurement misses and
/// what the moving gain adds between the samples.
const TRUE_PEAK_MARGIN_DB: f32 = 0.3;

/// Look-ahead brick-wall limiter.
///
/// The gain each sample needs is held over the lookahead (sliding minimum) and then averaged over
/// the same span, which gives a smooth fade that has fully arrived when the peak comes out. The
/// result can only be lower than needed, so the ceiling holds for every sample by construction.
///
/// In true-peak mode the limiter also aims 0.3 dB below the ceiling. Measured with an independent
/// interpolator, music, speech, full-band noise and bursts close to the Nyquist frequency then stay
/// below the ceiling between the samples too.
#[derive(Debug)]
pub struct Limiter {
    p: LimiterParams,
    sample_rate: f32,
    channels: usize,
    window: usize,
    align: Align,
    detect_align: Align,
    finders: Vec<PeakFinder>,
    minimum: SlidingMin,
    /// Gain after the release, before averaging.
    envelope: f32,
    release: f32,
    average: Vec<f32>,
    average_pos: usize,
    average_sum: f64,
    last_true_peak: f32,
    input: Smoothed,
    ceiling: Smoothed,
    meter: f32,
}

/// Highest sample the limiter lets through.
fn aim(p: &LimiterParams, true_peak: bool) -> f32 {
    db_to_gain(p.ceiling_db - if true_peak { TRUE_PEAK_MARGIN_DB } else { 0.0 })
}

impl Limiter {
    /// Creates the effect.
    pub fn new(p: LimiterParams) -> Self {
        Self {
            input: Smoothed::new(db_to_gain(p.gain_db)),
            ceiling: Smoothed::new(aim(&p, p.true_peak)),
            p,
            sample_rate: 0.0,
            channels: 0,
            window: 1,
            align: Align::default(),
            detect_align: Align::default(),
            finders: Vec::new(),
            minimum: SlidingMin::default(),
            envelope: 1.0,
            release: 0.0,
            average: Vec::new(),
            average_pos: 0,
            average_sum: 0.0,
            last_true_peak: 0.0,
            meter: 0.0,
        }
    }

    fn detector_delay(&self) -> usize {
        if self.p.true_peak { TRUE_PEAK_DELAY } else { 0 }
    }
}

impl Effect for Limiter {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.window = ms_to_samples(self.p.lookahead_ms, self.sample_rate).max(1);
        self.detect_align = Align::new(1, self.detector_delay());
        self.align = Align::new(channels, self.latency_samples());
        self.finders = vec![PeakFinder::new(); if self.p.true_peak { channels } else { 0 }];
        self.minimum = SlidingMin::new(self.window);
        self.average = vec![1.0; self.window];
        self.input.prepare(self.sample_rate, SMOOTH_MS);
        self.ceiling.prepare(self.sample_rate, SMOOTH_MS);
        self.release = time_coeff(self.p.release_ms * 0.001, self.sample_rate);
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let mut lowest = 1.0f32;
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let input = self.input.next();
            let ceiling = self.ceiling.next();
            frame.iter_mut().for_each(|x| *x *= input);
            let mut peak = self.detect_align.tick(loudest(frame));
            if self.p.true_peak {
                let mut between = 0.0f32;
                for (finder, x) in self.finders.iter_mut().zip(frame.iter()) {
                    between = between.max(finder.push(*x));
                }
                // A peak between two samples has to lower both of them.
                peak = peak.max(between).max(self.last_true_peak);
                self.last_true_peak = between;
            }
            let needed = if peak > ceiling { ceiling / peak } else { 1.0 };
            let held = self.minimum.push(needed);
            self.envelope = if held < self.envelope {
                held
            } else {
                held + (self.envelope - held) * self.release
            };
            let oldest = std::mem::replace(&mut self.average[self.average_pos], self.envelope);
            self.average_pos = (self.average_pos + 1) % self.window;
            self.average_sum += f64::from(self.envelope) - f64::from(oldest);
            let gain = (self.average_sum / self.window as f64) as f32;
            lowest = lowest.min(gain);
            for x in frame {
                // The clamp only removes rounding errors and the edge of a moving ceiling.
                *x = (self.align.tick(*x) * gain).clamp(-ceiling, ceiling);
            }
        }
        self.meter = -gain_to_db(lowest.min(1.0));
    }

    fn latency_samples(&self) -> usize {
        self.window - 1 + self.detector_delay()
    }

    fn reset(&mut self) {
        self.align.clear();
        self.detect_align.clear();
        self.finders.iter_mut().for_each(PeakFinder::reset);
        self.minimum.clear();
        self.envelope = 1.0;
        self.average.fill(1.0);
        self.average_sum = self.window as f64;
        self.last_true_peak = 0.0;
        self.input.finish();
        self.ceiling.finish();
        self.meter = 0.0;
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, Limiter);
        self.input.set(db_to_gain(p.gain_db));
        self.ceiling.set(aim(p, self.p.true_peak));
        self.release = time_coeff(p.release_ms * 0.001, self.sample_rate);
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            gain_reduction_db: self.meter,
            ..Telemetry::default()
        }
    }
}

params! {
    /// Settings of [`Gate`].
    GateParams {
        /// Level that opens the gate.
        threshold_db: num(-45.0, -90.0, 0.0, "dB", Linear) "Threshold";
        /// How far the level must fall below the threshold before the gate closes.
        hysteresis_db: num(6.0, 0.0, 24.0, "dB", Linear) "Hysteresis";
        /// Time to open.
        attack_ms: num(2.0, 0.1, 100.0, "ms", Log) "Attack";
        /// Time the gate stays open after the level fell.
        hold_ms: num(120.0, 0.0, 2000.0, "ms", Linear) "Hold";
        /// Time to close.
        release_ms: num(150.0, 5.0, 2000.0, "ms", Log) "Release";
        /// Volume while closed. The lowest value is silence.
        range_db: num(-80.0, -80.0, 0.0, "dB", Linear) "Range";
    }
}

/// Noise gate with hysteresis and hold.
#[derive(Debug)]
pub struct Gate {
    p: GateParams,
    sample_rate: f32,
    channels: usize,
    detector: Detector,
    open: bool,
    hold: u32,
    gain: Ballistics,
}

fn range_gain(db: f32) -> f32 {
    if db <= -80.0 { 0.0 } else { db_to_gain(db) }
}

impl Gate {
    /// Creates the effect.
    pub fn new(p: GateParams) -> Self {
        Self {
            p,
            sample_rate: 0.0,
            channels: 0,
            detector: Detector::default(),
            open: false,
            hold: 0,
            gain: Ballistics::default(),
        }
    }

    fn hold_samples(&self) -> u32 {
        ms_to_samples(self.p.hold_ms, self.sample_rate) as u32
    }
}

impl Effect for Gate {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.detector.prepare(self.sample_rate);
        self.gain
            .set(self.p.attack_ms, self.p.release_ms, self.sample_rate);
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let closed = range_gain(self.p.range_db);
        let hold = self.hold_samples();
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let level = self.detector.peak(loudest(frame));
            if level >= self.p.threshold_db {
                self.open = true;
                self.hold = hold;
            } else if self.open && level < self.p.threshold_db - self.p.hysteresis_db {
                if self.hold == 0 {
                    self.open = false;
                } else {
                    self.hold -= 1;
                }
            }
            let gain = self.gain.next(if self.open { 1.0 } else { closed });
            frame.iter_mut().for_each(|x| *x *= gain);
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn settling_samples(&self) -> usize {
        settling(self.p.attack_ms, self.sample_rate)
    }

    fn reset(&mut self) {
        self.detector.reset();
        self.open = false;
        self.hold = 0;
        self.gain.value = range_gain(self.p.range_db);
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Gate).clone();
        self.gain
            .set(self.p.attack_ms, self.p.release_ms, self.sample_rate);
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            gain_reduction_db: -gain_to_db(self.gain.value.clamp(1e-5, 1.0)),
            ..Telemetry::default()
        }
    }
}

params! {
    /// Settings of [`Expander`].
    ExpanderParams {
        /// Level below which the signal is turned down.
        threshold_db: num(-40.0, -90.0, 0.0, "dB", Linear) "Threshold";
        /// Decibels the output falls for each decibel the input falls below the threshold.
        ratio: num(2.0, 1.0, 20.0, ":1", Log) "Ratio";
        /// Width of the soft transition around the threshold.
        knee_db: num(6.0, 0.0, 24.0, "dB", Linear) "Knee";
        /// Once the signal is up, the threshold drops by this much, so levels that hover around it
        /// do not flutter.
        hysteresis_db: num(3.0, 0.0, 24.0, "dB", Linear) "Hysteresis";
        /// Most reduction.
        range_db: num(-40.0, -80.0, 0.0, "dB", Linear) "Range";
        /// Time to come back up.
        attack_ms: num(3.0, 0.1, 100.0, "ms", Log) "Attack";
        /// Time the gain stays up after the level fell.
        hold_ms: num(50.0, 0.0, 2000.0, "ms", Linear) "Hold";
        /// Time to go down.
        release_ms: num(150.0, 5.0, 2000.0, "ms", Log) "Release";
    }
}

impl ExpanderParams {
    /// Output level for a steady input level, for a signal that comes from silence.
    pub fn static_curve_db(&self, input_db: f32) -> f32 {
        input_db - expansion(input_db, self.threshold_db, self)
    }
}

/// Gain reduction in dB (0 or more) of the expander for a steady level.
fn expansion(level_db: f32, threshold: f32, p: &ExpanderParams) -> f32 {
    // The mirror image of a compressor whose slope is `ratio - 1`.
    let under = threshold - level_db;
    let slope = p.ratio - 1.0;
    let reduction = if 2.0 * under <= -p.knee_db {
        0.0
    } else if p.knee_db > 0.0 && 2.0 * under < p.knee_db {
        slope * (under + p.knee_db / 2.0).powi(2) / (2.0 * p.knee_db)
    } else {
        slope * under
    };
    reduction.min(-p.range_db)
}

/// Downward expander: a gentler gate.
#[derive(Debug)]
pub struct Expander {
    p: ExpanderParams,
    sample_rate: f32,
    channels: usize,
    detector: Detector,
    open: bool,
    hold: u32,
    /// Negated gain reduction, so that opening counts as attack.
    gain_db: Ballistics,
}

impl Expander {
    /// Creates the effect.
    pub fn new(p: ExpanderParams) -> Self {
        Self {
            p,
            sample_rate: 0.0,
            channels: 0,
            detector: Detector::default(),
            open: false,
            hold: 0,
            gain_db: Ballistics::default(),
        }
    }
}

impl Effect for Expander {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.detector.prepare(self.sample_rate);
        self.gain_db
            .set(self.p.attack_ms, self.p.release_ms, self.sample_rate);
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let hold = ms_to_samples(self.p.hold_ms, self.sample_rate) as u32;
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let level = self.detector.peak(loudest(frame));
            if level >= self.p.threshold_db {
                self.open = true;
                self.hold = hold;
            } else if level < self.p.threshold_db - self.p.hysteresis_db {
                if self.hold == 0 {
                    self.open = false;
                } else {
                    self.hold -= 1;
                }
            }
            let target = if self.open && self.hold > 0 {
                0.0
            } else if self.open {
                -expansion(level, self.p.threshold_db - self.p.hysteresis_db, &self.p)
            } else {
                -expansion(level, self.p.threshold_db, &self.p)
            };
            let gain = db_to_gain(self.gain_db.next(target));
            frame.iter_mut().for_each(|x| *x *= gain);
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn settling_samples(&self) -> usize {
        settling(self.p.attack_ms, self.sample_rate)
    }

    fn reset(&mut self) {
        self.detector.reset();
        self.open = false;
        self.hold = 0;
        self.gain_db.value = self.p.range_db;
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Expander).clone();
        self.gain_db
            .set(self.p.attack_ms, self.p.release_ms, self.sample_rate);
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            gain_reduction_db: -self.gain_db.value.min(0.0),
            ..Telemetry::default()
        }
    }
}

params! {
    /// Settings of [`DeEsser`].
    DeEsserParams {
        /// Start of the sibilant range; only what is above gets turned down.
        freq_hz: num(5500.0, 2000.0, 12000.0, "Hz", Log) "Frequency";
        /// Level of the sibilant range above which it is turned down.
        threshold_db: num(-30.0, -60.0, 0.0, "dB", Linear) "Threshold";
        /// Strength.
        ratio: num(4.0, 1.0, 20.0, ":1", Log) "Ratio";
        /// Most reduction.
        range_db: num(12.0, 0.0, 30.0, "dB", Linear) "Range";
        /// Time to react.
        attack_ms: num(1.0, 0.1, 20.0, "ms", Log) "Attack";
        /// Time to recover.
        release_ms: num(60.0, 5.0, 500.0, "ms", Log) "Release";
        /// Plays only the sibilant range, to find the right frequency.
        listen: flag(false) "Listen";
    }
}

/// Split-band de-esser: a Linkwitz-Riley crossover whose upper band has its own compressor.
#[derive(Debug)]
pub struct DeEsser {
    p: DeEsserParams,
    sample_rate: f32,
    channels: usize,
    crossover: Crossover,
    detector: Detector,
    reduction: Ballistics,
    low_gain: Smoothed,
    bands: Vec<(f64, f64)>,
    meter: f32,
}

impl DeEsser {
    /// Creates the effect.
    pub fn new(p: DeEsserParams) -> Self {
        Self {
            low_gain: Smoothed::new(if p.listen { 0.0 } else { 1.0 }),
            p,
            sample_rate: 0.0,
            channels: 0,
            crossover: Crossover::new(),
            detector: Detector::default(),
            reduction: Ballistics::default(),
            bands: Vec::new(),
            meter: 0.0,
        }
    }

    fn retune(&mut self) {
        self.crossover.set(self.sample_rate, self.p.freq_hz);
        self.reduction
            .set(self.p.attack_ms, self.p.release_ms, self.sample_rate);
    }
}

impl Effect for DeEsser {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.crossover.prepare(self.sample_rate, channels);
        self.detector.prepare(self.sample_rate);
        self.low_gain.prepare(self.sample_rate, SMOOTH_MS);
        self.bands = vec![(0.0, 0.0); channels];
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let mut most = 0.0f32;
        for frame in interleaved.chunks_exact_mut(self.channels) {
            self.crossover.advance();
            let mut level = 0.0f32;
            for (ch, (x, band)) in frame.iter().zip(&mut self.bands).enumerate() {
                *band = self.crossover.split(ch, f64::from(*x));
                level = level.max(band.1.abs() as f32);
            }
            let db = self.detector.peak(level);
            let target =
                compression(db, self.p.threshold_db, self.p.ratio, 4.0).min(self.p.range_db);
            let reduction = self.reduction.next(target);
            most = most.max(reduction);
            let high_gain = db_to_gain(-reduction);
            let low_gain = self.low_gain.next();
            for (x, (low, high)) in frame.iter_mut().zip(&self.bands) {
                *x = *low as f32 * low_gain + *high as f32 * high_gain;
            }
        }
        self.crossover.flush();
        self.meter = most;
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn settling_samples(&self) -> usize {
        settling(self.p.attack_ms, self.sample_rate)
    }

    fn reset(&mut self) {
        self.crossover.reset();
        self.detector.reset();
        self.reduction.value = 0.0;
        self.low_gain.finish();
        self.meter = 0.0;
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, DeEsser).clone();
        self.low_gain.set(if self.p.listen { 0.0 } else { 1.0 });
        self.retune();
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            gain_reduction_db: self.meter,
            ..Telemetry::default()
        }
    }
}

params! {
    /// Settings of [`MultibandCompressor`]. Bands are numbered from low to high; the fourth is
    /// unused when `four_bands` is off.
    MultibandCompressorParams {
        /// Four bands instead of three.
        four_bands: flag(true) "Four Bands";
        /// Border between bands 1 and 2.
        crossover1_hz: num(120.0, 40.0, 1000.0, "Hz", Log) "Crossover 1";
        /// Border between bands 2 and 3.
        crossover2_hz: num(1000.0, 200.0, 5000.0, "Hz", Log) "Crossover 2";
        /// Border between bands 3 and 4.
        crossover3_hz: num(5000.0, 1000.0, 16000.0, "Hz", Log) "Crossover 3";
        /// Threshold of band 1.
        band1_threshold_db: num(-24.0, -60.0, 0.0, "dB", Linear) "Band 1 Threshold";
        /// Ratio of band 1.
        band1_ratio: num(2.5, 1.0, 20.0, ":1", Log) "Band 1 Ratio";
        /// Attack of band 1.
        band1_attack_ms: num(20.0, 0.1, 200.0, "ms", Log) "Band 1 Attack";
        /// Release of band 1.
        band1_release_ms: num(200.0, 5.0, 2000.0, "ms", Log) "Band 1 Release";
        /// Gain of band 1.
        band1_gain_db: num(0.0, -24.0, 24.0, "dB", Linear) "Band 1 Gain";
        /// Threshold of band 2.
        band2_threshold_db: num(-24.0, -60.0, 0.0, "dB", Linear) "Band 2 Threshold";
        /// Ratio of band 2.
        band2_ratio: num(2.5, 1.0, 20.0, ":1", Log) "Band 2 Ratio";
        /// Attack of band 2.
        band2_attack_ms: num(12.0, 0.1, 200.0, "ms", Log) "Band 2 Attack";
        /// Release of band 2.
        band2_release_ms: num(150.0, 5.0, 2000.0, "ms", Log) "Band 2 Release";
        /// Gain of band 2.
        band2_gain_db: num(0.0, -24.0, 24.0, "dB", Linear) "Band 2 Gain";
        /// Threshold of band 3.
        band3_threshold_db: num(-26.0, -60.0, 0.0, "dB", Linear) "Band 3 Threshold";
        /// Ratio of band 3.
        band3_ratio: num(2.5, 1.0, 20.0, ":1", Log) "Band 3 Ratio";
        /// Attack of band 3.
        band3_attack_ms: num(6.0, 0.1, 200.0, "ms", Log) "Band 3 Attack";
        /// Release of band 3.
        band3_release_ms: num(100.0, 5.0, 2000.0, "ms", Log) "Band 3 Release";
        /// Gain of band 3.
        band3_gain_db: num(0.0, -24.0, 24.0, "dB", Linear) "Band 3 Gain";
        /// Threshold of band 4.
        band4_threshold_db: num(-30.0, -60.0, 0.0, "dB", Linear) "Band 4 Threshold";
        /// Ratio of band 4.
        band4_ratio: num(2.5, 1.0, 20.0, ":1", Log) "Band 4 Ratio";
        /// Attack of band 4.
        band4_attack_ms: num(3.0, 0.1, 200.0, "ms", Log) "Band 4 Attack";
        /// Release of band 4.
        band4_release_ms: num(70.0, 5.0, 2000.0, "ms", Log) "Band 4 Release";
        /// Gain of band 4.
        band4_gain_db: num(0.0, -24.0, 24.0, "dB", Linear) "Band 4 Gain";
    }
}

impl MultibandCompressorParams {
    /// Threshold, ratio, attack, release and gain of each band.
    fn bands(&self) -> [[f32; 5]; 4] {
        [
            [
                self.band1_threshold_db,
                self.band1_ratio,
                self.band1_attack_ms,
                self.band1_release_ms,
                self.band1_gain_db,
            ],
            [
                self.band2_threshold_db,
                self.band2_ratio,
                self.band2_attack_ms,
                self.band2_release_ms,
                self.band2_gain_db,
            ],
            [
                self.band3_threshold_db,
                self.band3_ratio,
                self.band3_attack_ms,
                self.band3_release_ms,
                self.band3_gain_db,
            ],
            [
                self.band4_threshold_db,
                self.band4_ratio,
                self.band4_attack_ms,
                self.band4_release_ms,
                self.band4_gain_db,
            ],
        ]
    }

    /// Crossover frequencies in rising order, at least a third of an octave apart.
    fn crossovers(&self) -> [f32; 3] {
        let a = self.crossover1_hz;
        let b = self.crossover2_hz.max(a * 1.26);
        [a, b, self.crossover3_hz.max(b * 1.26)]
    }
}

/// Splits channels into three or four bands that add up to a flat magnitude.
///
/// A plain tree of Linkwitz-Riley crossovers does not sum flat, because the low bands miss the
/// phase shift of the later splits. All-pass filters at those frequencies put it back.
#[derive(Debug)]
struct BandSplitter {
    splits: [Crossover; 3],
    /// `allpass[0]` corrects band 1 at split 2, `[1]` band 1 at split 3, `[2]` band 2 at split 3.
    allpass: [Biquad; 3],
}

impl BandSplitter {
    fn new() -> Self {
        Self {
            splits: std::array::from_fn(|_| Crossover::new()),
            allpass: std::array::from_fn(|_| Biquad::new()),
        }
    }

    fn prepare(&mut self, sample_rate: f32, channels: usize) {
        self.splits
            .iter_mut()
            .for_each(|s| s.prepare(sample_rate, channels));
        self.allpass
            .iter_mut()
            .for_each(|s| s.prepare(sample_rate, channels));
    }

    fn set(&mut self, sample_rate: f32, freqs: [f32; 3]) {
        for (s, f) in self.splits.iter_mut().zip(freqs) {
            s.set(sample_rate, f);
        }
        for (a, f) in self.allpass.iter_mut().zip([freqs[1], freqs[2], freqs[2]]) {
            a.set(Coeffs::design(
                Shape::AllPass,
                f64::from(sample_rate),
                f64::from(f),
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ));
        }
    }

    #[inline]
    fn advance(&mut self) {
        self.splits.iter_mut().for_each(Crossover::advance);
        self.allpass.iter_mut().for_each(Biquad::advance);
    }

    #[inline]
    fn split(&mut self, ch: usize, x: f64, four: bool) -> [f64; 4] {
        let (mut b1, rest) = self.splits[0].split(ch, x);
        let (mut b2, rest) = self.splits[1].split(ch, rest);
        b1 = self.allpass[0].tick(ch, b1);
        if !four {
            return [b1, b2, rest, 0.0];
        }
        let (b3, b4) = self.splits[2].split(ch, rest);
        b1 = self.allpass[1].tick(ch, b1);
        b2 = self.allpass[2].tick(ch, b2);
        [b1, b2, b3, b4]
    }

    fn flush(&mut self) {
        self.splits.iter_mut().for_each(Crossover::flush);
        self.allpass.iter_mut().for_each(Biquad::flush);
    }

    fn reset(&mut self) {
        self.splits.iter_mut().for_each(Crossover::reset);
        self.allpass.iter_mut().for_each(Biquad::reset);
    }
}

/// Three or four compressors behind a crossover that sums flat.
#[derive(Debug)]
pub struct MultibandCompressor {
    p: MultibandCompressorParams,
    settings: [[f32; 5]; 4],
    sample_rate: f32,
    channels: usize,
    splitter: BandSplitter,
    detectors: [Detector; 4],
    reductions: [Ballistics; 4],
    gains: [Smoothed; 4],
    bands: Vec<[f64; 4]>,
    meter: [f32; 4],
}

impl MultibandCompressor {
    /// Creates the effect.
    pub fn new(p: MultibandCompressorParams) -> Self {
        let settings = p.bands();
        Self {
            gains: settings.map(|b| Smoothed::new(b[4])),
            settings,
            p,
            sample_rate: 0.0,
            channels: 0,
            splitter: BandSplitter::new(),
            detectors: std::array::from_fn(|_| Detector::default()),
            reductions: [Ballistics::default(); 4],
            bands: Vec::new(),
            meter: [0.0; 4],
        }
    }

    fn retune(&mut self) {
        self.settings = self.p.bands();
        self.splitter.set(self.sample_rate, self.p.crossovers());
        for ((r, g), s) in self
            .reductions
            .iter_mut()
            .zip(&mut self.gains)
            .zip(&self.settings)
        {
            r.set(s[2], s[3], self.sample_rate);
            g.set(s[4]);
        }
    }
}

impl Effect for MultibandCompressor {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.splitter.prepare(self.sample_rate, channels);
        self.bands = vec![[0.0; 4]; channels];
        for (d, g) in self.detectors.iter_mut().zip(&mut self.gains) {
            d.prepare(self.sample_rate);
            g.prepare(self.sample_rate, SMOOTH_MS);
        }
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let four = self.p.four_bands;
        let count = if four { 4 } else { 3 };
        let mut most = [0.0f32; 4];
        for frame in interleaved.chunks_exact_mut(self.channels) {
            self.splitter.advance();
            for (ch, (x, bands)) in frame.iter().zip(&mut self.bands).enumerate() {
                *bands = self.splitter.split(ch, f64::from(*x), four);
            }
            let mut gain = [0.0f32; 4];
            for b in 0..count {
                let level = self
                    .bands
                    .iter()
                    .fold(0.0f32, |p, bands| p.max(bands[b].abs() as f32));
                let db = self.detectors[b].rms(level);
                let [threshold, ratio, ..] = self.settings[b];
                let reduction = self.reductions[b].next(compression(db, threshold, ratio, 6.0));
                most[b] = most[b].max(reduction);
                gain[b] = db_to_gain(self.gains[b].next() - reduction);
            }
            for (x, bands) in frame.iter_mut().zip(&self.bands) {
                *x = bands.iter().zip(gain).map(|(v, g)| *v as f32 * g).sum();
            }
        }
        self.splitter.flush();
        self.meter = most;
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn settling_samples(&self) -> usize {
        let slowest = self.settings.iter().fold(0.0f32, |a, s| a.max(s[2]));
        settling(slowest, self.sample_rate)
    }

    fn reset(&mut self) {
        self.splitter.reset();
        self.detectors.iter_mut().for_each(Detector::reset);
        self.reductions.iter_mut().for_each(|r| r.value = 0.0);
        self.gains.iter_mut().for_each(Smoothed::finish);
        self.meter = [0.0; 4];
    }

    fn update(&mut self, config: &EffectConfig) {
        // The band count cannot glide; see `EffectConfig::needs_rebuild`.
        self.p = MultibandCompressorParams {
            four_bands: self.p.four_bands,
            ..params_or_return!(config, MultibandCompressor).clone()
        };
        self.retune();
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            gain_reduction_db: self.meter.iter().fold(0.0, |a, b| a.max(*b)),
            band_reduction_db: self.meter,
            ..Telemetry::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{gain_at, peak, rms, run, sine, spread, true_peak_db};

    /// Output level in dB of a steady sine whose peak is at `db`.
    fn steady(fx: &mut dyn Effect, db: f32) -> f32 {
        let mono: Vec<f32> = sine(1000.0, 48_000, 96_000)
            .iter()
            .map(|x| x * db_to_gain(db))
            .collect();
        let mut s = spread(&mono, 2);
        run(fx, &mut s, 2);
        gain_to_db(rms(&s[96_000..]) * std::f32::consts::SQRT_2)
    }

    #[test]
    fn compressor_follows_its_static_curve() {
        for detection in Detection::ALL {
            // RMS detection sees a sine 3 dB below its peak.
            let offset = if *detection == Detection::Rms {
                3.01
            } else {
                0.0
            };
            for (ratio, knee) in [(2.0, 0.0), (4.0, 12.0), (20.0, 6.0)] {
                let p = CompressorParams {
                    threshold_db: -24.0,
                    ratio,
                    knee_db: knee,
                    detection: *detection,
                    ..Default::default()
                };
                for level in [-50.0, -30.0, -24.0, -18.0, -12.0, -3.0] {
                    let mut fx = Compressor::new(p.clone());
                    fx.prepare(48_000, 2, 480);
                    let got = steady(&mut fx, level);
                    let expected = p.static_curve_db(level - offset) + offset;
                    assert!(
                        (got - expected).abs() < 0.35,
                        "{detection:?} {ratio}:1 knee {knee} at {level}: {got} vs {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn compressor_makeup_mix_and_sidechain() {
        let base = CompressorParams {
            threshold_db: -30.0,
            ratio: 10.0,
            ..Default::default()
        };
        let mut dry = Compressor::new(CompressorParams {
            mix: 0.0,
            ..base.clone()
        });
        dry.prepare(48_000, 2, 480);
        assert!((steady(&mut dry, -6.0) + 6.0).abs() < 0.01);
        let mut loud = Compressor::new(CompressorParams {
            makeup_db: 12.0,
            ..Default::default()
        });
        loud.prepare(48_000, 2, 480);
        assert!((steady(&mut loud, -50.0) + 38.0).abs() < 0.05);
        // A 1 kHz high-pass on the detector ignores a 60 Hz hum.
        let mut fx = Compressor::new(CompressorParams {
            sidechain_hz: 1000.0,
            ..base
        });
        fx.prepare(48_000, 2, 480);
        let hum = sine(60.0, 48_000, 48_000);
        let mut s = spread(&hum, 2);
        run(&mut fx, &mut s, 2);
        assert!((peak(&s[48_000..]) - 1.0).abs() < 0.02);
    }

    #[test]
    fn lookahead_catches_the_attack() {
        let burst = |lookahead_ms| {
            let mut fx = Compressor::new(CompressorParams {
                threshold_db: -30.0,
                ratio: 20.0,
                attack_ms: 1.0,
                detection: Detection::Peak,
                lookahead_ms,
                ..Default::default()
            });
            fx.prepare(48_000, 1, 480);
            let mut s = vec![0.0; 4800];
            s.extend(sine(1000.0, 48_000, 9600));
            run(&mut fx, &mut s, 1);
            peak(&s)
        };
        assert!(burst(0.0) > 0.5);
        assert!(burst(5.0) < 0.1);
    }

    #[test]
    fn limiter_never_exceeds_its_ceiling() {
        for (true_peak, lookahead_ms) in [(false, 0.5), (true, 3.0), (true, 20.0)] {
            let mut fx = Limiter::new(LimiterParams {
                gain_db: 18.0,
                ceiling_db: -3.0,
                lookahead_ms,
                true_peak,
                ..Default::default()
            });
            fx.prepare(48_000, 2, 480);
            let mut noise = crate::util::osc::Noise::new(3);
            let mut s: Vec<f32> = (0..96_000)
                .map(|n| noise.next() * if (n / 7000) % 2 == 0 { 1.0 } else { 0.05 })
                .collect();
            run(&mut fx, &mut s, 2);
            let ceiling = db_to_gain(-3.0);
            assert!(peak(&s) <= ceiling, "{}", peak(&s));
            assert!(peak(&s) > ceiling * 0.5);
        }
    }

    /// The ceiling must come from the gain curve, not from the final safety clamp.
    #[test]
    fn limiter_gain_alone_holds_the_ceiling() {
        let mut fx = Limiter::new(LimiterParams {
            gain_db: 12.0,
            ceiling_db: -6.0,
            true_peak: false,
            ..Default::default()
        });
        fx.prepare(48_000, 1, 480);
        let mut s = sine(997.0, 48_000, 48_000);
        run(&mut fx, &mut s, 1);
        // A clamped sine would have harmonics; a smoothly limited one has almost none.
        let fundamental = crate::test_util::band_energy(&s[8000..], 48_000, 900.0, 1100.0);
        let harmonics = crate::test_util::band_energy(&s[8000..], 48_000, 1900.0, 20_000.0);
        assert!(
            harmonics / fundamental < 1e-4,
            "{}",
            harmonics / fundamental
        );
    }

    #[test]
    fn true_peak_mode_holds_peaks_between_samples() {
        // A quarter-rate sine with its crests exactly between the samples.
        let mono: Vec<f32> = (0..48_000)
            .map(|n| (std::f32::consts::FRAC_PI_2 * n as f32 + std::f32::consts::FRAC_PI_4).sin())
            .collect();
        let measure = |true_peak| {
            let mut fx = Limiter::new(LimiterParams {
                ceiling_db: -6.0,
                true_peak,
                gain_db: 6.0,
                ..Default::default()
            });
            fx.prepare(48_000, 1, 480);
            let mut s = mono.clone();
            run(&mut fx, &mut s, 1);
            true_peak_db(&s[24_000..30_000])
        };
        assert!(measure(false) > -3.5);
        assert!((measure(true) + 6.3).abs() < 0.1, "{}", measure(true));
    }

    /// Hard cases for an interpolator: energy up to the Nyquist frequency, and signals that start
    /// and stop.
    #[test]
    fn true_peaks_stay_below_the_ceiling() {
        let noise = |cutoff: Option<f64>| -> Vec<f32> {
            let mut noise = crate::util::osc::Noise::new(11);
            let mut filters = [Biquad::new(), Biquad::new(), Biquad::new(), Biquad::new()];
            for (i, f) in filters.iter_mut().enumerate() {
                f.prepare(48_000.0, 1);
                if let Some(cutoff) = cutoff {
                    let q = crate::util::biquad::butterworth_q(4, i);
                    f.set(Coeffs::design(Shape::LowPass, 48_000.0, cutoff, q, 0.0));
                    f.finish();
                }
            }
            let mut s: Vec<f32> = (0..24_000).map(|_| noise.next()).collect();
            filters.iter_mut().for_each(|f| f.process(&mut s));
            s
        };
        let bursts = |freq: f32| -> Vec<f32> {
            sine(freq, 48_000, 24_000)
                .iter()
                .enumerate()
                .map(|(n, x)| if (n / 700) % 2 == 0 { *x } else { 0.0 })
                .collect()
        };
        for (name, input) in [
            ("white noise", noise(None)),
            ("noise to 15 kHz", noise(Some(15_000.0))),
            ("noise to 18 kHz", noise(Some(18_000.0))),
            ("bursts at 997 Hz", bursts(997.0)),
            ("bursts at 11 kHz", bursts(11_025.0)),
            ("bursts at 0.9 Nyquist", bursts(21_600.0)),
        ] {
            for lookahead_ms in [0.5, 3.0] {
                let mut fx = Limiter::new(LimiterParams {
                    gain_db: 12.0,
                    lookahead_ms,
                    ..Default::default()
                });
                fx.prepare(48_000, 1, 480);
                let mut s = input.clone();
                run(&mut fx, &mut s, 1);
                let top = true_peak_db(&s);
                assert!(top <= -1.0, "{name}, {lookahead_ms} ms: {top} dBTP");
                assert!(top > -3.0, "{name}, {lookahead_ms} ms: {top} dBTP");
            }
        }
    }

    #[test]
    fn limiter_leaves_quiet_signals_alone() {
        let mut fx = Limiter::new(LimiterParams::default());
        fx.prepare(48_000, 1, 480);
        let input: Vec<f32> = sine(440.0, 48_000, 9600).iter().map(|x| x * 0.5).collect();
        let mut s = input.clone();
        run(&mut fx, &mut s, 1);
        let d = fx.latency_samples();
        for n in d..9600 {
            assert!((s[n] - input[n - d]).abs() < 1e-6);
        }
    }

    #[test]
    fn gate_static_behaviour() {
        let p = GateParams {
            threshold_db: -40.0,
            range_db: -30.0,
            ..Default::default()
        };
        for (level, reduction) in [(-60.0, 30.0), (-45.0, 30.0), (-38.0, 0.0), (-10.0, 0.0)] {
            let mut fx = Gate::new(p.clone());
            fx.prepare(48_000, 2, 480);
            let got = level - steady(&mut fx, level);
            assert!((got - reduction).abs() < 0.1, "at {level}: {got}");
        }
        // Hysteresis: a level just under the threshold keeps an open gate open.
        let mut fx = Gate::new(p);
        fx.prepare(48_000, 2, 480);
        steady(&mut fx, -20.0);
        assert!((steady(&mut fx, -44.0) + 44.0).abs() < 0.1);
        steady(&mut fx, -50.0);
        assert!((steady(&mut fx, -50.0) + 80.0).abs() < 0.1);
    }

    #[test]
    fn gate_holds_before_closing() {
        let mut fx = Gate::new(GateParams {
            hold_ms: 200.0,
            release_ms: 5.0,
            threshold_db: -30.0,
            ..Default::default()
        });
        fx.prepare(48_000, 1, 480);
        let mut s: Vec<f32> = sine(1000.0, 48_000, 9600);
        s.extend(vec![0.001f32; 48_000]);
        run(&mut fx, &mut s, 1);
        // The detector forgets a peak after 15 ms, then the hold starts.
        assert!(s[9600 + 48 * 210] > 0.0009);
        assert!(s[9600 + 48 * 250] < 0.0001);
    }

    /// Hold and release set the timing, not the detector.
    #[test]
    fn short_releases_are_short() {
        // Milliseconds from the end of a full-scale sine until a quiet tail has the wanted level.
        let time = |fx: &mut dyn Effect, done: &dyn Fn(f32) -> bool| {
            fx.prepare(48_000, 1, 480);
            let mut s = sine(1000.0, 48_000, 9600);
            s.extend([0.001; 14_400]);
            run(fx, &mut s, 1);
            let last = s[9600..].iter().rposition(|x| !done(*x / 0.001));
            last.map_or(0.0, |n| n as f32 / 48.0)
        };
        let mut gate = Gate::new(GateParams {
            hold_ms: 0.0,
            release_ms: 5.0,
            ..Default::default()
        });
        let closed = time(&mut gate, &|gain| gain < 0.01);
        assert!((15.0..45.0).contains(&closed), "gate: {closed} ms");
        let mut expander = Expander::new(ExpanderParams {
            hold_ms: 0.0,
            release_ms: 5.0,
            ..Default::default()
        });
        let down = time(&mut expander, &|gain| gain < 0.11);
        assert!((15.0..45.0).contains(&down), "expander: {down} ms");
        let mut compressor = Compressor::new(CompressorParams {
            threshold_db: -40.0,
            ratio: 20.0,
            release_ms: 5.0,
            detection: Detection::Peak,
            ..Default::default()
        });
        let recovered = time(&mut compressor, &|gain| gain > 0.9);
        assert!(
            (15.0..45.0).contains(&recovered),
            "compressor: {recovered} ms"
        );
    }

    /// The short detector must still bridge the cycles of a deep voice.
    #[test]
    fn peak_detection_does_not_flutter_on_a_deep_voice() {
        let mut detector = Detector::default();
        detector.prepare(48_000.0);
        // One pulse per period at 70 Hz.
        let levels: Vec<f32> = (0..48_000)
            .map(|n| detector.peak(if n % 685 == 0 { 0.5 } else { 0.01 }))
            .collect();
        assert!(levels.iter().all(|db| (db + 6.02).abs() < 0.01));
    }

    #[test]
    fn expander_follows_its_static_curve() {
        for (ratio, knee) in [(2.0, 0.0), (4.0, 10.0)] {
            let p = ExpanderParams {
                threshold_db: -30.0,
                ratio,
                knee_db: knee,
                range_db: -25.0,
                hold_ms: 0.0,
                ..Default::default()
            };
            for level in [-60.0, -40.0, -34.0, -20.0] {
                let mut fx = Expander::new(p.clone());
                fx.prepare(48_000, 2, 480);
                let (got, expected) = (steady(&mut fx, level), p.static_curve_db(level));
                assert!(
                    (got - expected).abs() < 0.8,
                    "{ratio}:1 at {level}: {got} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn de_esser_only_touches_the_top() {
        let make = || {
            let mut fx = DeEsser::new(DeEsserParams::default());
            fx.prepare(48_000, 2, 480);
            fx
        };
        assert!((steady(&mut make(), -6.0) + 6.0).abs() < 0.1);
        let mut fx = make();
        let mut s = spread(&sine(15_000.0, 48_000, 48_000), 2);
        run(&mut fx, &mut s, 2);
        assert!((gain_to_db(rms(&s[48_000..]) * std::f32::consts::SQRT_2) + 12.0).abs() < 0.3);
        // Below the threshold the crossover alone is flat.
        for f in [200.0, 5500.0, 6000.0, 12_000.0] {
            let mut fx = DeEsser::new(DeEsserParams {
                threshold_db: 0.0,
                ..Default::default()
            });
            fx.prepare(48_000, 2, 480);
            assert!(gain_at(&mut fx, f).abs() < 0.02);
        }
    }

    #[test]
    fn multiband_crossover_sums_flat() {
        for four_bands in [false, true] {
            let mut fx = MultibandCompressor::new(MultibandCompressorParams {
                four_bands,
                band1_ratio: 1.0,
                band2_ratio: 1.0,
                band3_ratio: 1.0,
                band4_ratio: 1.0,
                ..Default::default()
            });
            fx.prepare(48_000, 2, 480);
            for f in [
                30.0, 90.0, 120.0, 200.0, 700.0, 1000.0, 1500.0, 4000.0, 5000.0, 8000.0, 18_000.0,
            ] {
                let g = gain_at(&mut fx, f);
                assert!(g.abs() < 0.1, "four={four_bands} {f} Hz: {g} dB");
            }
        }
    }

    #[test]
    fn multiband_reports_the_band_that_works() {
        let mut fx = MultibandCompressor::new(MultibandCompressorParams::default());
        fx.prepare(48_000, 2, 480);
        let mut s = spread(&sine(60.0, 48_000, 24_000), 2);
        run(&mut fx, &mut s, 2);
        let t = fx.telemetry();
        assert!(
            t.band_reduction_db[0] > 8.0 && t.band_reduction_db[3] < 0.1,
            "{t:?}"
        );
    }
}
