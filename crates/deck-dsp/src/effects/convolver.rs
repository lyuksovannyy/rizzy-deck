//! Convolution with a recorded impulse response.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::fft::{Bin, Fft};
use crate::util::resample::resample_all;
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use crate::util::{db_to_gain, dot, flush};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Longest impulse response that is used; the rest is cut off.
pub const MAX_IMPULSE_SECONDS: usize = 12;

/// A recorded impulse response. Clones share the samples.
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "ImpulseData", into = "ImpulseData")]
pub struct ImpulseResponse {
    sample_rate: u32,
    channels: usize,
    samples: Arc<[f32]>,
}

#[derive(Serialize, Deserialize)]
struct ImpulseData {
    sample_rate: u32,
    channels: usize,
    samples: Vec<f32>,
}

/// Why samples cannot be used as an impulse response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImpulseError {
    /// No samples, no channels, or a sample count that is not a multiple of the channels.
    #[error("the impulse response has no complete frames")]
    Empty,
    /// A sample rate outside of 1 kHz to 768 kHz.
    #[error("the impulse response has an unusable sample rate of {0} Hz")]
    SampleRate(u32),
    /// NaN or infinite samples.
    #[error("the impulse response contains invalid samples")]
    NotFinite,
}

impl ImpulseResponse {
    /// Takes interleaved samples. Mono responses apply to every channel; with more channels, each
    /// stream channel uses the response channel of the same number.
    pub fn new(
        sample_rate: u32,
        channels: usize,
        interleaved: &[f32],
    ) -> Result<Self, ImpulseError> {
        if channels == 0 || interleaved.is_empty() || !interleaved.len().is_multiple_of(channels) {
            return Err(ImpulseError::Empty);
        }
        if !(1000..=768_000).contains(&sample_rate) {
            return Err(ImpulseError::SampleRate(sample_rate));
        }
        if interleaved.iter().any(|x| !x.is_finite()) {
            return Err(ImpulseError::NotFinite);
        }
        Ok(Self {
            sample_rate,
            channels,
            samples: interleaved.into(),
        })
    }

    /// Sample rate of the recording.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channels of the recording.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Length in frames.
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }
}

impl PartialEq for ImpulseResponse {
    fn eq(&self, other: &Self) -> bool {
        self.sample_rate == other.sample_rate
            && self.channels == other.channels
            // Shared samples are the usual case and need no comparison.
            && (Arc::ptr_eq(&self.samples, &other.samples) || self.samples == other.samples)
    }
}

impl std::fmt::Debug for ImpulseResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImpulseResponse")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("frames", &self.frames())
            .finish()
    }
}

impl TryFrom<ImpulseData> for ImpulseResponse {
    type Error = ImpulseError;

    fn try_from(d: ImpulseData) -> Result<Self, ImpulseError> {
        Self::new(d.sample_rate, d.channels, &d.samples)
    }
}

impl From<ImpulseResponse> for ImpulseData {
    fn from(i: ImpulseResponse) -> Self {
        Self {
            sample_rate: i.sample_rate,
            channels: i.channels,
            samples: i.samples.to_vec(),
        }
    }
}

params! {
    /// Settings of [`Convolver`].
    ConvolverParams {
        /// Volume of the convolved signal.
        wet_db: num(0.0, -60.0, 24.0, "dB", Linear) "Wet";
        /// Volume of the dry signal. The lowest value turns it off.
        dry_db: num(-80.0, -80.0, 12.0, "dB", Linear) "Dry";
        /// Scales the response to unit energy, so different recordings are about equally loud.
        normalize: flag(true) "Normalize";
        @extra {
            /// The impulse response. Default none, which passes the signal unchanged.
            #[serde(skip_serializing_if = "Option::is_none")]
            impulse: Option<ImpulseResponse> = None;
        }
    }
}

/// Partition length. The first partition runs in the time domain, so there is no latency.
const PART: usize = 256;

/// One response channel, cut into partitions.
struct Kernel {
    /// The first `PART` taps in reverse, for a dot product with the history.
    head: Vec<f32>,
    /// Spectra of the following partitions, `bins` values each.
    tail: Vec<Bin>,
}

struct Channel {
    /// The last `2 * PART` inputs; the older half is the previous block.
    history: Vec<f32>,
    /// Input spectra of past blocks, newest at `newest`.
    spectra: Vec<Bin>,
    /// Output of the tail for the current block.
    ready: Vec<f32>,
}

/// Zero-latency partitioned convolution.
///
/// The first 256 taps are a plain FIR filter. The rest is multiplied in the frequency domain, one
/// 256-sample block later, which is exactly when its first output is due.
pub struct Convolver {
    p: ConvolverParams,
    kernels: Vec<Kernel>,
    channels: Vec<Channel>,
    fft: Fft,
    parts: usize,
    newest: usize,
    pos: usize,
    sum: Vec<Bin>,
    time: Vec<f32>,
    /// Gain that brings the response to unit energy.
    unit_gain: f32,
    /// Volume of the response, normalization included.
    wet: Smoothed,
    dry: Smoothed,
}

fn dry_gain(db: f32) -> f32 {
    if db <= -80.0 { 0.0 } else { db_to_gain(db) }
}

impl Convolver {
    /// Creates the effect.
    pub fn new(p: ConvolverParams) -> Self {
        let fft = Fft::new(2 * PART);
        Self {
            kernels: Vec::new(),
            channels: Vec::new(),
            parts: 0,
            newest: 0,
            pos: 0,
            sum: vec![Bin::default(); fft.bins()],
            time: vec![0.0; 2 * PART],
            fft,
            unit_gain: 1.0,
            wet: Smoothed::new(db_to_gain(p.wet_db)),
            dry: Smoothed::new(dry_gain(p.dry_db)),
            p,
        }
    }

    fn retune(&mut self) {
        let normalize = if self.p.normalize {
            self.unit_gain
        } else {
            1.0
        };
        self.wet.set(db_to_gain(self.p.wet_db) * normalize);
        self.dry.set(dry_gain(self.p.dry_db));
    }

    /// Finishes a block: queues its spectrum and computes the tail for the next block.
    fn transform(&mut self) {
        let bins = self.fft.bins();
        self.newest = (self.newest + self.parts - 1) % self.parts;
        for (i, ch) in self.channels.iter_mut().enumerate() {
            let kernel = &self.kernels[i % self.kernels.len()];
            self.time.copy_from_slice(&ch.history);
            self.fft.forward(
                &mut self.time,
                &mut ch.spectra[self.newest * bins..][..bins],
            );
            self.sum.fill(Bin::default());
            for (part, k) in kernel.tail.chunks_exact(bins).enumerate() {
                let slot = (self.newest + part) % self.parts;
                let x = &ch.spectra[slot * bins..][..bins];
                for ((s, a), b) in self.sum.iter_mut().zip(x).zip(k) {
                    s.re += a.re * b.re - a.im * b.im;
                    s.im += a.re * b.im + a.im * b.re;
                }
            }
            self.fft.inverse(&mut self.sum, &mut self.time);
            // Overlap-save: the second half is free of wrap-around.
            ch.ready.copy_from_slice(&self.time[PART..]);
            ch.history.copy_within(PART.., 0);
        }
    }
}

impl Effect for Convolver {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.wet.prepare(sample_rate as f32, SMOOTH_MS);
        self.dry.prepare(sample_rate as f32, SMOOTH_MS);
        self.kernels.clear();
        self.channels.clear();
        self.parts = 0;
        let Some(impulse) = &self.p.impulse else {
            return;
        };
        let limit = MAX_IMPULSE_SECONDS * impulse.sample_rate as usize;
        let mut responses: Vec<Vec<f32>> = (0..impulse.channels.min(channels.max(1)))
            .map(|ch| {
                let one: Vec<f32> = impulse
                    .samples
                    .iter()
                    .skip(ch)
                    .step_by(impulse.channels)
                    .take(limit)
                    .copied()
                    .collect();
                resample_all(&one, impulse.sample_rate, sample_rate)
            })
            .collect();
        // Resampling keeps the wave shape, so the sum over more samples needs a smaller scale.
        let scale = impulse.sample_rate as f32 / sample_rate as f32;
        let energy = responses.iter().map(|r| dot(r, r)).fold(0.0f32, f32::max);
        self.unit_gain = (energy.max(1e-12).sqrt() * scale).recip();
        for r in &mut responses {
            r.iter_mut().for_each(|x| *x *= scale);
            r.resize(r.len().next_multiple_of(PART).max(PART), 0.0);
        }
        let bins = self.fft.bins();
        self.parts = (responses[0].len() / PART - 1).max(1);
        for r in &responses {
            let (head, tail) = r.split_at(PART);
            let mut spectra = Vec::with_capacity(self.parts * bins);
            for part in tail.as_chunks::<PART>().0 {
                self.time[..PART].copy_from_slice(part);
                self.time[PART..].fill(0.0);
                self.fft.forward(&mut self.time, &mut self.sum);
                spectra.extend_from_slice(&self.sum);
            }
            self.kernels.push(Kernel {
                head: head.iter().rev().copied().collect(),
                tail: spectra,
            });
        }
        self.channels = (0..channels)
            .map(|_| Channel {
                history: vec![0.0; 2 * PART],
                spectra: vec![Bin::default(); self.parts * bins],
                ready: vec![0.0; PART],
            })
            .collect();
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels.is_empty() || self.kernels.is_empty() {
            return;
        }
        for frame in interleaved.chunks_exact_mut(self.channels.len()) {
            let wet = self.wet.next();
            let dry = self.dry.next();
            let i = PART + self.pos;
            for (ch, (x, state)) in frame.iter_mut().zip(&mut self.channels).enumerate() {
                let kernel = &self.kernels[ch % self.kernels.len()];
                state.history[i] = flush(*x);
                let y = dot(&state.history[i + 1 - PART..=i], &kernel.head) + state.ready[self.pos];
                *x = *x * dry + y * wet;
            }
            self.pos += 1;
            if self.pos == PART {
                self.pos = 0;
                self.transform();
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        for ch in &mut self.channels {
            ch.history.fill(0.0);
            ch.spectra.fill(Bin::default());
            ch.ready.fill(0.0);
        }
        self.pos = 0;
        self.newest = 0;
        self.wet.finish();
        self.dry.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        // A new response goes through `needs_rebuild`; it cannot be loaded on the audio thread.
        let p = params_or_return!(config, Convolver);
        self.p.wet_db = p.wet_db;
        self.p.dry_db = p.dry_db;
        self.p.normalize = p.normalize;
        self.retune();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, run};
    use crate::util::osc::Noise;

    fn build(ir: &[f32], channels: usize, sample_rate: u32) -> Convolver {
        let mut fx = Convolver::new(ConvolverParams {
            normalize: false,
            impulse: Some(ImpulseResponse::new(sample_rate, channels, ir).unwrap()),
            ..Default::default()
        });
        fx.prepare(48_000, 2, 480);
        fx
    }

    #[test]
    fn equals_direct_convolution() {
        let mut noise = Noise::new(9);
        for len in [1, 200, 256, 257, 1000, 3000] {
            let ir: Vec<f32> = (0..len * 2).map(|_| noise.next() * 0.1).collect();
            let input: Vec<f32> = (0..8000).map(|_| noise.next()).collect();
            let mut out = input.clone();
            run(&mut build(&ir, 2, 48_000), &mut out, 2);
            for ch in 0..2 {
                let (x, h, y) = (
                    channel(&input, 2, ch),
                    channel(&ir, 2, ch),
                    channel(&out, 2, ch),
                );
                for n in (0..x.len()).step_by(37) {
                    let direct: f32 = (0..=n.min(len - 1)).map(|k| h[k] * x[n - k]).sum();
                    assert!((direct - y[n]).abs() < 2e-4, "len {len} ch {ch} at {n}");
                }
            }
        }
    }

    #[test]
    fn no_impulse_passes_the_signal() {
        let mut fx = Convolver::new(ConvolverParams::default());
        fx.prepare(48_000, 2, 480);
        let mut s = vec![0.3; 960];
        fx.process(&mut s);
        assert_eq!(s, vec![0.3; 960]);
    }

    #[test]
    fn resampled_responses_keep_their_gain() {
        // A 10 ms box average has a gain of 1 for slow signals at any recording rate.
        let ir = vec![1.0 / 240.0; 240];
        let mut fx = build(&ir, 1, 24_000);
        let mut s = vec![0.5; 9600];
        run(&mut fx, &mut s, 2);
        assert!((s[9000] - 0.5).abs() < 0.01, "{}", s[9000]);
    }

    /// `normalize` used to be ignored by a running effect.
    #[test]
    fn normalize_works_on_a_running_effect() {
        use crate::chain::{Chain, ProcessSpec};
        use crate::test_util::peak;
        let ir: Vec<f32> = (0..4000).map(|n| (-(n as f32) / 400.0).exp()).collect();
        let settings = |normalize| {
            EffectConfig::from(ConvolverParams {
                normalize,
                impulse: Some(ImpulseResponse::new(48_000, 1, &ir).unwrap()),
                ..Default::default()
            })
        };
        let level = |chain: &mut Chain| {
            let mut s = vec![0.01; 960 * 40];
            s.chunks_mut(960).for_each(|b| chain.process(b));
            peak(&s[960 * 30..])
        };
        let fresh = |normalize| {
            let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
            handle.add(settings(normalize)).unwrap();
            level(&mut chain)
        };
        let (plain, normalized) = (fresh(false), fresh(true));
        assert!(plain > 5.0 * normalized);
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let id = handle.add(settings(false)).unwrap();
        assert!((level(&mut chain) / plain - 1.0).abs() < 1e-3);
        handle.set_param(id, "normalize", 1.0).unwrap();
        assert!((level(&mut chain) / normalized - 1.0).abs() < 1e-3);
        handle.set_param(id, "normalize", 0.0).unwrap();
        assert!((level(&mut chain) / plain - 1.0).abs() < 1e-3);
    }

    #[test]
    fn rejects_unusable_responses() {
        assert_eq!(
            ImpulseResponse::new(48_000, 2, &[1.0; 3]),
            Err(ImpulseError::Empty)
        );
        assert_eq!(
            ImpulseResponse::new(48_000, 0, &[1.0]),
            Err(ImpulseError::Empty)
        );
        assert_eq!(
            ImpulseResponse::new(5, 1, &[1.0]),
            Err(ImpulseError::SampleRate(5))
        );
        assert_eq!(
            ImpulseResponse::new(48_000, 1, &[f32::NAN]),
            Err(ImpulseError::NotFinite)
        );
    }
}
