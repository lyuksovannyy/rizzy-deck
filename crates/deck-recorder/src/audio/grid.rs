//! The recent sound of one source on the sample grid of the media clock.
//!
//! Sample `n` of a grid is the sound at `n / 48000` seconds of the clock, for every source, so that
//! mixing and cutting are plain index arithmetic. What a source did not deliver is silence.
//!
//! The clock of a sound card is not the clock of the computer. A source that slowly falls behind or
//! gets ahead is played up to half a percent faster or slower until it fits again, which nobody
//! hears, while a jump of more than [`JUMP`] is taken for a real gap. So is a smaller one that stays:
//! late chunks are followed by punctual ones, but after a lost chunk every later one is off by its
//! length, and pulling that straight slowly would leave sound and picture apart for seconds.

use super::Stereo;
use super::resample::Resampler;
use crate::timeline::{SAMPLE_RATE, sample_at};
use deck_core::media::AudioChunk;
use std::collections::VecDeque;
use std::ops::Range;

/// 40 ms: a chunk this far from where the last one ended is not jitter any more.
const JUMP: f64 = 0.04 * SAMPLE_RATE as f64;
/// Start correcting a steady difference of 5 ms, and stop below 1 ms.
const CORRECT_FROM: f64 = 0.005 * SAMPLE_RATE as f64;
const CORRECT_UNTIL: f64 = 0.001 * SAMPLE_RATE as f64;
const MAX_CORRECTION: f64 = 0.005;
/// If this many chunks in a row, and at least this many samples, are all off by [`STEP`] or more in
/// the same direction, something is missing. 8 ms is less than the usual chunks of 10 and 20 ms.
const STEP: f64 = 0.008 * SAMPLE_RATE as f64;
const STEP_CHUNKS: u32 = 4;
const STEP_SAMPLES: usize = SAMPLE_RATE as usize / 20;

/// The recent sound of one source.
pub(crate) struct SampleGrid {
    /// The grid index of the first sample kept.
    start: u64,
    samples: VecDeque<Stereo>,
    /// How many samples are kept.
    keep: usize,
    input: Option<Input>,
    scratch: Vec<Stereo>,
    mapped: Vec<Stereo>,
}

struct Input {
    rate: u32,
    resampler: Resampler,
    /// The grid index of the next sample out of the resampler.
    next: u64,
    /// The average distance of the chunks from where they were expected, in samples.
    drift: f64,
    correcting: bool,
    /// Chunks and their samples in a row that were off by [`STEP`], ahead if `early`.
    off: (u32, usize),
    early: bool,
}

impl SampleGrid {
    /// A grid that remembers this many seconds.
    pub fn new(seconds: u32) -> Self {
        Self {
            start: 0,
            samples: VecDeque::new(),
            keep: (seconds * SAMPLE_RATE) as usize,
            input: None,
            scratch: Vec::new(),
            mapped: Vec::new(),
        }
    }

    /// The indexes that are kept.
    pub fn range(&self) -> Range<u64> {
        self.start..self.start + self.samples.len() as u64
    }

    /// Adds the next chunk of the source.
    pub fn push(&mut self, chunk: &AudioChunk) {
        let format = chunk.format();
        let at = sample_at(chunk.pts());
        self.mapped.clear();
        to_stereo(chunk.samples(), format.channels, &mut self.mapped);

        let mut speed = 1.0;
        let continues = self.input.as_mut().is_some_and(|input| {
            let expected = input.next as f64 + input.resampler.pending(1.0);
            let distance = at as f64 - expected;
            if input.rate != format.sample_rate || distance.abs() > JUMP {
                return false;
            }
            let early = distance < 0.0;
            if distance.abs() < STEP || early != input.early {
                input.off = (0, 0);
            }
            input.early = early;
            if distance.abs() >= STEP {
                if input.off.0 >= STEP_CHUNKS && input.off.1 >= STEP_SAMPLES {
                    return false;
                }
                input.off.0 += 1;
                input.off.1 += self.mapped.len();
            }
            input.drift += (distance - input.drift) * 0.05;
            let limit = if input.correcting {
                CORRECT_UNTIL
            } else {
                CORRECT_FROM
            };
            input.correcting = input.drift.abs() > limit;
            if input.correcting {
                // Positive drift: too little sound came, so stretch it.
                speed = 1.0 - (input.drift / 10_000.0).clamp(-MAX_CORRECTION, MAX_CORRECTION);
            }
            true
        });
        if !continues {
            self.end_input();
            self.input = Some(Input {
                rate: format.sample_rate,
                resampler: Resampler::new(format.sample_rate),
                next: at,
                drift: 0.0,
                correcting: false,
                off: (0, 0),
                early: false,
            });
        }
        if let Some(input) = &mut self.input {
            self.scratch.clear();
            input.resampler.push(&self.mapped, speed, &mut self.scratch);
            let at = input.next;
            input.next += self.scratch.len() as u64;
            self.write(at);
        }
    }

    /// The source stopped: whatever is still in the filter comes out.
    pub fn end_input(&mut self) {
        if let Some(mut input) = self.input.take() {
            self.scratch.clear();
            input.resampler.flush(&mut self.scratch);
            self.write(input.next);
        }
    }

    /// Puts the scratch buffer at an index.
    fn write(&mut self, at: u64) {
        let end = self.range().end;
        if self.samples.is_empty() || at > end + self.keep as u64 {
            self.samples.clear();
            self.start = at;
        }
        let end = self.range().end;
        if at > end {
            self.samples.extend((end..at).map(|_| [0.0; 2]));
        }
        for (i, sample) in (at..).zip(&self.scratch) {
            let Some(index) = i.checked_sub(self.start) else {
                continue;
            };
            match self.samples.get_mut(index as usize) {
                Some(slot) => *slot = *sample,
                None => self.samples.push_back(*sample),
            }
        }
        let extra = self.samples.len().saturating_sub(self.keep);
        self.samples.drain(..extra);
        self.start += extra as u64;
    }

    /// Adds the sound from index `from` on to `out`, times `gain`. Returns whether there was any.
    pub fn add_to(&self, from: u64, gain: f32, out: &mut [Stereo]) -> bool {
        let kept = self.range();
        let wanted = from..from + out.len() as u64;
        let (first, last) = (wanted.start.max(kept.start), wanted.end.min(kept.end));
        if first >= last {
            return false;
        }
        let out = &mut out[(first - from) as usize..(last - from) as usize];
        let range = (first - kept.start) as usize..(last - kept.start) as usize;
        for (out, sample) in out.iter_mut().zip(self.samples.range(range)) {
            out[0] += sample[0] * gain;
            out[1] += sample[1] * gain;
        }
        true
    }
}

/// Mixes any number of channels down to two. More than two are taken to be in the usual order:
/// front left, front right, center, low frequencies, then the back and side pairs.
fn to_stereo(samples: &[f32], channels: u16, out: &mut Vec<Stereo>) {
    const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match channels {
        1 => out.extend(samples.iter().map(|sample| [*sample; 2])),
        2 => out.extend_from_slice(samples.as_chunks::<2>().0),
        4 => out.extend(samples.as_chunks::<4>().0.iter().map(|s| {
            let volume = 1.0 / (1.0 + SIDE);
            [(s[0] + s[2] * SIDE) * volume, (s[1] + s[3] * SIDE) * volume]
        })),
        _ => out.extend(samples.chunks_exact(usize::from(channels)).map(|s| {
            let center = s[2] * SIDE;
            let (mut left, mut right, mut volume) = (s[0] + center, s[1] + center, 1.0 + SIDE);
            for pair in s.get(4..).unwrap_or_default().as_chunks::<2>().0 {
                left += pair[0] * SIDE;
                right += pair[1] * SIDE;
                volume += SIDE;
            }
            [left / volume, right / volume]
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::media::AudioFormat;
    use std::time::Duration;

    fn chunk(format: AudioFormat, value: f32, frames: usize, pts: Duration) -> AudioChunk {
        let samples = vec![value; frames * usize::from(format.channels)];
        AudioChunk::new(format, samples, pts).unwrap()
    }

    fn read(grid: &SampleGrid, from: u64, len: usize) -> Vec<f32> {
        let mut out = vec![[0.0; 2]; len];
        grid.add_to(from, 1.0, &mut out);
        out.into_iter().map(|s| s[0]).collect()
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn chunks_land_at_their_time_and_gaps_are_silent() {
        let mut grid = SampleGrid::new(10);
        let format = AudioFormat::MONO_48K;
        grid.push(&chunk(format, 0.5, 480, ms(1000)));
        grid.push(&chunk(format, 0.5, 480, ms(1010)));
        // A real gap.
        grid.push(&chunk(format, 0.25, 480, ms(1200)));
        grid.end_input();
        let got = read(&grid, 47_990, 10_000);
        let at = |i: usize| got[i - 47_990];
        assert_eq!(
            (at(47_999), at(48_000), at(48_959), at(48_960)),
            (0.0, 0.5, 0.5, 0.0)
        );
        assert_eq!((at(57_599), at(57_600)), (0.0, 0.25));
    }

    #[test]
    fn jitter_does_not_tear_the_sound() {
        let mut grid = SampleGrid::new(10);
        for i in 0..200u64 {
            let late = [0, 3, 1, 4, 2][i as usize % 5];
            let pts = ms(1000 + i * 10 + late);
            grid.push(&chunk(AudioFormat::MONO_48K, 0.5, 480, pts));
        }
        let got = read(&grid, 48_100, 90_000);
        assert!(got.iter().all(|s| *s == 0.5));
    }

    #[test]
    fn a_lost_chunk_does_not_shift_what_follows() {
        let mut grid = SampleGrid::new(10);
        // 20 ms packets that count up; two are lost, one after the other.
        for i in (0..100u64).filter(|i| ![30, 60].contains(i)) {
            let value = i as f32 / 100.0;
            let pts = ms(1000 + i * 20);
            grid.push(&chunk(AudioFormat::MONO_48K, value, 960, pts));
        }
        for i in [29, 40, 59, 70, 99u64] {
            let got = read(&grid, sample_at(ms(1000 + i * 20)) + 300, 300);
            let right = got.iter().all(|s| (s - i as f32 / 100.0).abs() < 1e-6);
            assert!(right, "packet {i} is not in its place: {:?}", got[0]);
        }
    }

    #[test]
    fn a_slow_clock_is_followed() {
        // A device that delivers 0.1% too little: 60 ms are missing after a minute.
        let mut grid = SampleGrid::new(2);
        let format = AudioFormat::MONO_48K;
        for i in 0..6000u64 {
            let pts = Duration::from_micros(1_000_000 + i * 10_010);
            grid.push(&chunk(format, 0.5, 480, pts));
        }
        let ideal = sample_at(Duration::from_micros(1_000_000 + 6000 * 10_010));
        let off = ideal.abs_diff(grid.range().end + 16);
        assert!(off < 300, "{off} samples off");
        let end = grid.range().end;
        assert!(
            read(&grid, end - 9000, 9000)
                .iter()
                .all(|s| (s - 0.5).abs() < 0.001)
        );
    }

    #[test]
    fn old_sound_is_forgotten_and_format_changes_work() {
        let mut grid = SampleGrid::new(1);
        let format = AudioFormat::new(44_100, 2);
        for i in 0..300 {
            grid.push(&chunk(format, 0.5, 441, ms(5000 + i * 10)));
        }
        assert_eq!(grid.range().end - grid.range().start, 48_000);
        grid.push(&chunk(AudioFormat::STEREO_48K, 0.1, 960, ms(8000)));
        grid.end_input();
        assert_eq!(read(&grid, sample_at(ms(8010)), 1), [0.1]);
        // Long silence does not fill the memory.
        grid.push(&chunk(AudioFormat::STEREO_48K, 0.1, 960, ms(4_000_000)));
        assert!(grid.range().end - grid.range().start <= 48_000);
    }

    #[test]
    fn surround_is_mixed_down() {
        let mut out = Vec::new();
        to_stereo(&[1.0; 6], 6, &mut out);
        assert!((out[0][0] - 1.0).abs() < 1e-6);
        to_stereo(&[1.0, 0.0, 0.0], 3, &mut out);
        assert!(out[1][0] > 0.5 && out[1][1] == 0.0);
    }
}
