//! Noise suppression with RNNoise.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::{Effect, Telemetry};
use crate::util::delay::Align;
use crate::util::flush;
use crate::util::resample::Resampler;
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use nnnoiseless::DenoiseState;

/// Rate RNNoise was trained for.
const RATE: u32 = 48_000;
/// Samples per RNNoise frame: 10 ms.
const FRAME: usize = DenoiseState::FRAME_SIZE;
/// Most 48 kHz samples one input sample can complete, reached at a stream rate of 3 kHz.
const MAX_STEP: usize = 16;

params! {
    /// Settings of [`NoiseSuppression`].
    NoiseSuppressionParams {
        /// Share of the cleaned signal. Below 100 some room sound stays.
        strength: num(100.0, 0.0, 100.0, "%", Linear) "Strength";
        /// Mutes frames whose speech probability is below this value. 0 turns the voice gate off.
        voice_threshold: num(0.0, 0.0, 99.0, "%", Linear) "Voice Threshold";
        /// How long the voice gate stays open after speech.
        grace_ms: num(250.0, 0.0, 2000.0, "ms", Linear) "Voice Hold";
    }
}

/// Makes the one-time allocations of the noise suppressor for the calling thread.
///
/// The FFT inside RNNoise keeps its tables in thread-local storage and creates them on first use.
/// Call this once from the audio thread before streaming (for example in the first callback, or
/// before a worker enters its loop). Without it, the first frame a [`NoiseSuppression`] processes
/// on a new thread allocates; nothing after that does.
pub fn warm_up_audio_thread() {
    let mut state = DenoiseState::new();
    let mut out = [0.0; FRAME];
    // Silence would skip parts of the model.
    let input: [f32; FRAME] = std::array::from_fn(|n| ((n * 37) % 101) as f32 * 20.0 - 1000.0);
    for _ in 0..3 {
        state.process_frame(&mut out, &input);
    }
}

struct Channel {
    state: Box<DenoiseState<'static>>,
    to_model: Option<Resampler>,
    from_model: Option<Resampler>,
    input: Vec<f32>,
    denoised: Vec<f32>,
    /// Finished output samples at the stream rate, as a ring.
    queue: Vec<f32>,
    read: usize,
    write: usize,
    voice: f32,
    gate: f32,
    hold: f32,
}

impl Channel {
    fn enqueue(queue: &mut [f32], write: &mut usize, x: f32) {
        queue[*write] = flush(x);
        *write = (*write + 1) % queue.len();
    }

    /// Runs the model on a full frame and queues the result.
    fn frame(&mut self, threshold: f32, grace_frames: f32) {
        self.voice = self
            .state
            .process_frame(&mut self.denoised, &self.input)
            .clamp(0.0, 1.0);
        self.input.clear();
        if self.voice >= threshold {
            self.hold = grace_frames;
        }
        let open = threshold <= 0.0 || self.voice >= threshold || self.hold > 0.0;
        self.hold = (self.hold - 1.0).max(0.0);
        // Opening takes one frame and closing about ten. The model delays its output by one
        // frame, so the gate opens before the word starts.
        let target = if open {
            1.0
        } else {
            (self.gate - 0.1).max(0.0)
        };
        let step = (target - self.gate) / FRAME as f32;
        for y in &self.denoised {
            self.gate += step;
            let y = y * self.gate / 32_768.0;
            match &mut self.from_model {
                Some(r) => r.push(y, |v| Self::enqueue(&mut self.queue, &mut self.write, v)),
                None => Self::enqueue(&mut self.queue, &mut self.write, y),
            }
        }
        self.gate = target;
    }
}

/// Removes steady and sudden background noise from speech with a recurrent neural network.
///
/// Fans, hum, traffic and keyboards drop by 30 dB and more. Loud noise that is perfectly white (as
/// strong at 15 kHz as at 100 Hz) looks like consonants to the model and is reduced only a little;
/// a gate or a low-pass in front helps there.
///
/// Streams at other rates are converted to 48 kHz and back inside. The latency is about 20 ms at
/// 48 kHz and 21 ms at other rates. See [`warm_up_audio_thread`] for the allocation on first use.
pub struct NoiseSuppression {
    p: NoiseSuppressionParams,
    sample_rate: u32,
    channels: Vec<Channel>,
    latency: usize,
    align: Align,
    strength: Smoothed,
}

impl NoiseSuppression {
    /// Creates the effect.
    pub fn new(p: NoiseSuppressionParams) -> Self {
        Self {
            sample_rate: 0,
            channels: Vec::new(),
            latency: 0,
            align: Align::default(),
            strength: Smoothed::new(p.strength / 100.0),
            p,
        }
    }

    /// Output samples queued ahead, so the queue never runs dry between two frames.
    fn head_start(&self) -> usize {
        // One frame at the stream rate, plus a little for the uneven steps of the converters.
        let frame = (FRAME * self.sample_rate as usize).div_ceil(RATE as usize);
        if self.sample_rate == RATE {
            frame - 1
        } else {
            frame + 2
        }
    }
}

impl Effect for NoiseSuppression {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate.max(1);
        let head_start = self.head_start();
        let convert = self.sample_rate != RATE;
        self.channels = (0..channels)
            .map(|_| Channel {
                state: DenoiseState::new(),
                to_model: convert.then(|| Resampler::new(self.sample_rate, RATE)),
                from_model: convert.then(|| Resampler::new(RATE, self.sample_rate)),
                input: Vec::with_capacity(FRAME),
                denoised: vec![0.0; FRAME],
                queue: vec![0.0; 3 * head_start + 64],
                read: 0,
                write: head_start,
                voice: 0.0,
                gate: 1.0,
                hold: 0.0,
            })
            .collect();
        // The model overlaps its frames by one, so it returns the frame before the current one.
        let model = (FRAME * self.sample_rate as usize).div_ceil(RATE as usize);
        let converters = self.channels.first().map_or(0.0, |c| {
            let up = c.to_model.as_ref().map_or(0, Resampler::delay) as f32;
            let down = c.from_model.as_ref().map_or(0, Resampler::delay) as f32;
            up + down * self.sample_rate as f32 / RATE as f32
        });
        self.latency = head_start + model + converters.round() as usize;
        self.align = Align::new(channels, self.latency);
        self.strength.prepare(sample_rate as f32, SMOOTH_MS);
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels.is_empty() {
            return;
        }
        let threshold = self.p.voice_threshold / 100.0;
        let grace_frames = self.p.grace_ms / 10.0;
        for frame in interleaved.chunks_exact_mut(self.channels.len()) {
            let strength = self.strength.next();
            for (x, ch) in frame.iter_mut().zip(&mut self.channels) {
                // The model wants 16-bit amplitudes.
                let scaled = *x * 32_768.0;
                let mut made = [0.0f32; MAX_STEP];
                let mut count = 0;
                match &mut ch.to_model {
                    Some(r) => r.push(scaled, |v| {
                        if count < MAX_STEP {
                            made[count] = v;
                            count += 1;
                        }
                    }),
                    None => {
                        made[0] = scaled;
                        count = 1;
                    }
                }
                for v in &made[..count] {
                    ch.input.push(*v);
                    if ch.input.len() == FRAME {
                        ch.frame(threshold, grace_frames);
                    }
                }
                let wet = ch.queue[ch.read];
                ch.read = (ch.read + 1) % ch.queue.len();
                let dry = self.align.tick(*x);
                *x = dry + (wet - dry) * strength;
            }
        }
    }

    fn latency_samples(&self) -> usize {
        self.latency
    }

    fn reset(&mut self) {
        let head_start = self.head_start();
        for ch in &mut self.channels {
            // Silence pushes the old signal out of the model. Its learned picture of the noise
            // stays, which is what a stream that resumes wants.
            ch.input.clear();
            ch.input.resize(FRAME, 0.0);
            for _ in 0..4 {
                ch.state.process_frame(&mut ch.denoised, &ch.input);
            }
            ch.input.clear();
            for r in [&mut ch.to_model, &mut ch.from_model].into_iter().flatten() {
                r.reset();
            }
            ch.queue.fill(0.0);
            ch.read = 0;
            ch.write = head_start;
            ch.voice = 0.0;
            ch.gate = 1.0;
            ch.hold = 0.0;
        }
        self.align.clear();
        self.strength.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, NoiseSuppression).clone();
        self.strength.set(self.p.strength / 100.0);
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            voice_probability: self.channels.iter().fold(0.0, |a, c| a.max(c.voice)),
            ..Telemetry::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{rms, run, voice};
    use crate::util::osc::Noise;

    fn denoise(p: NoiseSuppressionParams, sample_rate: u32, input: &[f32]) -> (Vec<f32>, usize) {
        let mut fx = NoiseSuppression::new(p);
        fx.prepare(sample_rate, 1, 480);
        let mut s = input.to_vec();
        run(&mut fx, &mut s, 1);
        (s, fx.latency_samples())
    }

    #[test]
    fn removes_noise_at_every_rate() {
        for sample_rate in [16_000, 44_100, 48_000, 96_000] {
            // Like a fan or a room, most of the energy lies in the low end. (The model of RNNoise
            // takes loud, perfectly white noise for consonants and lets much of it through.)
            let mut noise = Noise::new(11);
            let mut low = 0.0;
            let input: Vec<f32> = (0..sample_rate * 4)
                .map(|_| {
                    low += 0.1 * (noise.next() - low);
                    low * 0.05
                })
                .collect();
            let (s, _) = denoise(NoiseSuppressionParams::default(), sample_rate, &input);
            let half = 2 * sample_rate as usize;
            let cut = 20.0 * (rms(&s[half..]) / rms(&input[half..])).log10();
            assert!(cut < -25.0, "{sample_rate}: {cut} dB");
        }
    }

    #[test]
    fn keeps_the_voice_and_reports_its_latency() {
        for sample_rate in [44_100, 48_000] {
            let input = voice(sample_rate, sample_rate as usize * 4);
            let (s, latency) = denoise(NoiseSuppressionParams::default(), sample_rate, &input);
            let from = sample_rate as usize;
            let similarity = |delay: usize| {
                let (a, b) = (&s[from + delay..], &input[from..input.len() - delay]);
                let ab: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
                ab / (rms(a) * rms(b) * a.len() as f32)
            };
            let best = (latency - 60..latency + 60)
                .max_by(|a, b| similarity(*a).total_cmp(&similarity(*b)))
                .unwrap();
            assert!(
                best.abs_diff(latency) <= 2,
                "{sample_rate}: {best} vs {latency}"
            );
            assert!(
                similarity(best) > 0.8,
                "{sample_rate}: {}",
                similarity(best)
            );
        }
    }

    #[test]
    fn voice_gate_mutes_what_is_not_speech() {
        let mut noise = Noise::new(4);
        let input: Vec<f32> = (0..96_000).map(|_| noise.next() * 0.1).collect();
        let p = NoiseSuppressionParams {
            voice_threshold: 90.0,
            grace_ms: 0.0,
            ..Default::default()
        };
        let (s, _) = denoise(p, 48_000, &input);
        assert!(rms(&s[72_000..]) < 1e-6);
    }
}
