//! Streaming sample-rate conversion for the decoder side (never the audio callback).
//!
//! Wraps rubato's FFT resampler so that a clip fed in arbitrary pieces comes out aligned with its
//! input to within a frame: the filter's start-up delay is removed and exactly `ceil(frames * out / in)` frames are
//! produced once the input has ended.

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler as _};

/// Interleaved stereo: every buffer in this crate holds two samples per frame.
pub(crate) const STEREO: usize = 2;

/// The resampler could not be built or run for the given rates.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot convert audio from {from} Hz to {to} Hz: {reason}")]
pub struct ResampleError {
    /// The rate of the file.
    pub from: u32,
    /// The rate of the engine.
    pub to: u32,
    /// What rubato reported.
    pub reason: String,
}

/// Converts interleaved stereo from one rate to another, piece by piece.
pub(crate) struct StreamResampler {
    from: u32,
    to: u32,
    // `None` when the rates are equal: samples pass through.
    fft: Option<Box<Fft<f32>>>,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    skip: usize,
    frames_in: u64,
    frames_out: u64,
}

impl StreamResampler {
    const CHUNK: usize = 1024;

    pub(crate) fn new(from: u32, to: u32) -> Result<Self, ResampleError> {
        let mut resampler = Self {
            from,
            to,
            fft: None,
            pending: Vec::new(),
            scratch: Vec::new(),
            skip: 0,
            frames_in: 0,
            frames_out: 0,
        };
        if from != to {
            let fft = Fft::new(
                from as usize,
                to as usize,
                Self::CHUNK,
                STEREO,
                FixedSync::Both,
            )
            .map_err(|error| resampler.error(error))?;
            resampler.scratch = vec![0.0; fft.output_frames_max() * STEREO];
            resampler.skip = fft.output_delay();
            resampler.fft = Some(Box::new(fft));
        }
        Ok(resampler)
    }

    /// Forgets everything fed so far, ready for another clip.
    pub(crate) fn reset(&mut self) {
        self.pending.clear();
        self.frames_in = 0;
        self.frames_out = 0;
        if let Some(fft) = &mut self.fft {
            fft.reset();
            self.skip = fft.output_delay();
        }
    }

    /// Feeds whole frames and appends what is ready to `out`.
    pub(crate) fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<(), ResampleError> {
        debug_assert!(input.len().is_multiple_of(STEREO));
        self.frames_in += (input.len() / STEREO) as u64;
        let Some(chunk) = self.fft.as_ref().map(|fft| fft.input_frames_next()) else {
            out.extend_from_slice(input);
            return Ok(());
        };
        self.pending.extend_from_slice(input);
        let mut used = 0;
        while (self.pending.len() - used) / STEREO >= chunk {
            self.convert(used, None, out)?;
            used += chunk * STEREO;
        }
        self.pending.drain(..used);
        Ok(())
    }

    /// Ends the input and appends the frames still inside the filter.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), ResampleError> {
        if self.fft.is_none() {
            return Ok(());
        }
        let expected =
            (u128::from(self.frames_in) * u128::from(self.to)).div_ceil(u128::from(self.from));
        let expected = u64::try_from(expected).unwrap_or(u64::MAX);
        let mut left = self.pending.len() / STEREO;
        while self.frames_out < expected {
            self.convert(0, Some(left), out)?;
            left = 0;
        }
        let extra = (self.frames_out - expected) as usize;
        out.truncate(out.len() - extra * STEREO);
        self.frames_out = expected;
        self.pending.clear();
        Ok(())
    }

    // Runs one chunk that starts at sample `start` of `pending`. With `partial`, only that many
    // frames are real and the rest is silence.
    fn convert(
        &mut self,
        start: usize,
        partial: Option<usize>,
        out: &mut Vec<f32>,
    ) -> Result<(), ResampleError> {
        let (from, to) = (self.from, self.to);
        let fail = |reason: String| ResampleError { from, to, reason };
        let Some(fft) = &mut self.fft else {
            return Ok(());
        };
        let frames = partial.unwrap_or_else(|| fft.input_frames_next());
        let capacity = self.scratch.len() / STEREO;
        let input = &self.pending[start..start + frames * STEREO];
        let input =
            InterleavedSlice::new(input, STEREO, frames).map_err(|e| fail(e.to_string()))?;
        let mut output = InterleavedSlice::new_mut(&mut self.scratch, STEREO, capacity)
            .map_err(|e| fail(e.to_string()))?;
        let mut indexing = Indexing::new();
        if let Some(partial) = partial {
            indexing = indexing.partial_len(partial);
        }
        let (_, written) = fft
            .process_into_buffer(&input, &mut output, Some(&indexing))
            .map_err(|e| fail(e.to_string()))?;
        let skipped = self.skip.min(written);
        self.skip -= skipped;
        out.extend_from_slice(&self.scratch[skipped * STEREO..written * STEREO]);
        self.frames_out += (written - skipped) as u64;
        Ok(())
    }

    fn error(&self, error: impl std::fmt::Display) -> ResampleError {
        ResampleError {
            from: self.from,
            to: self.to,
            reason: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine(rate: u32, hz: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let s = (TAU * hz * i as f32 / rate as f32).sin() * 0.5;
                [s, -s]
            })
            .collect()
    }

    fn run(from: u32, to: u32, input: &[f32], piece: usize) -> Vec<f32> {
        let mut resampler = StreamResampler::new(from, to).unwrap();
        let mut out = Vec::new();
        for part in input.chunks(piece * STEREO) {
            resampler.push(part, &mut out).unwrap();
        }
        resampler.finish(&mut out).unwrap();
        out
    }

    #[test]
    fn output_is_aligned_and_has_the_expected_length() {
        for (from, to) in [(44_100, 48_000), (96_000, 48_000), (8_000, 48_000)] {
            let frames = from as usize / 2 + 17;
            let out = run(from, to, &sine(from, 440.0, frames), 333);
            let expected = (frames as u64 * u64::from(to)).div_ceil(u64::from(from)) as usize;
            assert_eq!(out.len() / STEREO, expected, "{from} -> {to}");
            // Away from the edges, where the filter sees silence before and after the clip.
            let middle: Vec<_> = out
                .chunks(STEREO)
                .enumerate()
                .skip(2_000)
                .take(18_000)
                .collect();
            // The sine that fits best: its phase tells how far the output is shifted.
            let angle = |i: usize| f64::from(TAU) * 440.0 * i as f64 / f64::from(to);
            let part = |wave: fn(f64) -> f64| {
                let sum: f64 = middle
                    .iter()
                    .map(|&(i, frame)| f64::from(frame[0]) * wave(angle(i)))
                    .sum();
                2.0 * sum / middle.len() as f64
            };
            let (in_phase, shifted) = (part(f64::sin), part(f64::cos));
            assert!(
                (in_phase.hypot(shifted) - 0.5).abs() < 1e-3,
                "{from} -> {to}"
            );
            let shift = shifted.atan2(in_phase) / angle(1);
            assert!(shift.abs() < 1.0, "{from} -> {to}: off by {shift} frames");
            for (i, frame) in middle {
                let fit = in_phase * angle(i).sin() + shifted * angle(i).cos();
                assert!(
                    (f64::from(frame[0]) - fit).abs() < 1e-3,
                    "{from} -> {to} at {i}"
                );
                assert_eq!(frame[0], -frame[1]);
            }
        }
    }

    #[test]
    fn piece_size_does_not_matter_and_reset_starts_over() {
        let input = sine(44_100, 1000.0, 10_000);
        let whole = run(44_100, 48_000, &input, 10_000);
        assert_eq!(whole, run(44_100, 48_000, &input, 7));

        let mut resampler = StreamResampler::new(44_100, 48_000).unwrap();
        let mut out = Vec::new();
        resampler.push(&input[..5000], &mut out).unwrap();
        resampler.reset();
        out.clear();
        resampler.push(&input, &mut out).unwrap();
        resampler.finish(&mut out).unwrap();
        assert_eq!(whole, out);
    }

    #[test]
    fn tiny_and_empty_clips_work() {
        assert!(run(44_100, 48_000, &[], 1).is_empty());
        assert_eq!(run(44_100, 48_000, &[0.5, 0.5], 1).len(), 2 * STEREO);
        assert_eq!(run(48_000, 48_000, &[0.1, 0.2], 1), [0.1, 0.2]);
    }
}
