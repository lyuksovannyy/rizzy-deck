//! The sound that a song is recognized by.

use crate::fingerprint::{SAMPLE_RATE, Signature};
use deck_core::media::{AudioChunk, AudioFormat};
use deck_dsp::analysis::resample_all;
use deck_dsp::gain_to_db;
use std::fmt;
use std::time::Duration;

/// The most sound that is kept. Shazam does not answer to 15 s and more.
pub(crate) const LONGEST: Duration = Duration::from_secs(12);

/// Anything quieter, -60 dBFS, is silence.
const QUIET: f32 = 0.001;

/// How far the times of two chunks may be off before there is something missing between them.
const JUMP: Duration = Duration::from_millis(20);

/// Collects up to 12 s of sound from the chunks of a source, beginning with the first that is louder
/// than -60 dBFS.
///
/// It lives in memory only, and `Debug` says nothing about what is heard.
#[derive(Clone)]
pub struct Sample {
    /// One channel, at the rate it came in.
    sound: Vec<f32>,
    rate: u32,
    /// When the next chunk should begin.
    next: Duration,
    level: f32,
    /// The sum of the squares of the sound.
    energy: f64,
}

impl Default for Sample {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sample")
            .field("duration", &self.duration())
            .finish_non_exhaustive()
    }
}

impl Sample {
    /// Nothing yet.
    pub fn new() -> Self {
        Self {
            sound: Vec::new(),
            rate: SAMPLE_RATE,
            next: Duration::ZERO,
            level: gain_to_db(0.0),
            energy: 0.0,
        }
    }

    /// Takes the next chunk, in any format.
    ///
    /// If there is a gap before it, because chunks were lost, as much silence takes their place: what
    /// follows would be too early otherwise.
    pub fn push(&mut self, chunk: &AudioChunk) {
        let format = chunk.format();
        let channels = usize::from(format.channels);
        let mono = chunk.samples().chunks_exact(channels).map(|frame| {
            let x = frame.iter().sum::<f32>() / f32::from(format.channels);
            if x.is_finite() { x } else { 0.0 }
        });
        let peak = mono.clone().fold(0.0f32, |peak, x| peak.max(x.abs()));
        self.level = gain_to_db(peak);

        let start = if self.sound.is_empty() {
            let Some(start) = mono.clone().position(|x| x.abs() >= QUIET) else {
                return;
            };
            self.rate = format.sample_rate;
            start
        } else {
            if self.rate != format.sample_rate {
                self.sound = resample_all(&self.sound, self.rate, format.sample_rate);
                self.energy *= f64::from(format.sample_rate) / f64::from(self.rate);
                self.rate = format.sample_rate;
            }
            let gap = chunk.pts().saturating_sub(self.next);
            if gap > JUMP {
                let silence = format.frames_in(gap.min(LONGEST));
                self.keep(std::iter::repeat_n(0.0, silence));
            }
            0
        };
        self.keep(mono.skip(start));
        self.next = chunk.pts().saturating_add(chunk.duration());
    }

    fn keep(&mut self, sound: impl Iterator<Item = f32>) {
        let most = self.format().frames_in(LONGEST);
        let room = most.saturating_sub(self.sound.len());
        let before = self.sound.len();
        self.sound.extend(sound.take(room));
        let new = self.sound[before..].iter();
        self.energy += new.map(|x| f64::from(*x).powi(2)).sum::<f64>();
    }

    /// How loud and long the sound is, to choose between two samples of the same time.
    pub(crate) fn loudness(&self) -> f64 {
        self.energy / f64::from(self.rate)
    }

    fn format(&self) -> AudioFormat {
        AudioFormat::new(self.rate, 1)
    }

    /// How much sound there is. Zero as long as everything was silent.
    pub fn duration(&self) -> Duration {
        self.format().duration_of(self.sound.len())
    }

    /// Whether there are 12 s. Further chunks only change the [level](Self::level).
    pub fn is_full(&self) -> bool {
        self.sound.len() >= self.format().frames_in(LONGEST)
    }

    /// The highest level of the last chunk in dBFS, for a meter. -200 without any sound.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Makes the signature of the sound so far. `None` if nothing in it stands out: there is
    /// nothing to ask about then.
    ///
    /// It takes a moment, so not on the thread that draws or records.
    pub fn signature(&self) -> Option<Signature> {
        Signature::of(&resample_all(&self.sound, self.rate, SAMPLE_RATE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::tests::{melody, peaks_of};

    const MS: Duration = Duration::from_millis(1);

    fn chunk(format: AudioFormat, samples: Vec<f32>, pts: Duration) -> AudioChunk {
        AudioChunk::new(format, samples, pts).unwrap()
    }

    /// 100 ms of a constant.
    fn flat(value: f32, pts: Duration) -> AudioChunk {
        chunk(AudioFormat::MONO_48K, vec![value; 4800], pts)
    }

    #[test]
    fn it_begins_with_the_first_sound() {
        let mut sample = Sample::new();
        sample.push(&flat(0.0, Duration::ZERO));
        sample.push(&flat(0.0009, 100 * MS));
        assert_eq!(sample.duration(), Duration::ZERO);
        assert!((sample.level() + 60.9).abs() < 0.1);
        assert_eq!(sample.signature(), None);

        let mut late = vec![0.0; 4800];
        late[2400..].fill(0.5);
        sample.push(&chunk(AudioFormat::MONO_48K, late, 200 * MS));
        assert_eq!(sample.duration(), 50 * MS);
        // Silence after that belongs to the song.
        sample.push(&flat(0.0, 300 * MS));
        assert_eq!(sample.duration(), 150 * MS);
        assert_eq!(sample.level(), -200.0);
    }

    #[test]
    fn it_ends_after_twelve_seconds() {
        let mut sample = Sample::new();
        for i in 0..119 {
            sample.push(&flat(0.5, 100 * MS * i));
        }
        assert!(!sample.is_full());
        for i in 119..130 {
            sample.push(&flat(0.25, 100 * MS * i));
        }
        assert!(sample.is_full());
        assert_eq!(sample.duration(), LONGEST);
        assert!((sample.level() + 12.04).abs() < 0.01);
    }

    #[test]
    fn lost_chunks_become_silence() {
        let mut sample = Sample::new();
        sample.push(&flat(0.5, 1000 * MS));
        // The times of a tap move a little, and back once it knows its delay.
        sample.push(&flat(0.5, 1110 * MS));
        sample.push(&flat(0.5, 900 * MS));
        assert_eq!(sample.duration(), 300 * MS);
        sample.push(&flat(0.5, 1300 * MS));
        assert_eq!(sample.duration(), 700 * MS);
        assert_eq!(sample.sound[3 * 4800 - 1], 0.5);
        assert!(sample.sound[3 * 4800..6 * 4800].iter().all(|x| *x == 0.0));
        assert_eq!(sample.sound[6 * 4800], 0.5);
        sample.push(&flat(0.5, Duration::MAX / 2));
        assert_eq!(sample.duration(), LONGEST);
    }

    #[test]
    fn channels_are_averaged_and_broken_values_are_silence() {
        let mut sample = Sample::new();
        let samples = vec![0.5, 0.0, f32::NAN, 0.5, f32::INFINITY, 0.0, 0.25, 0.75];
        sample.push(&chunk(AudioFormat::STEREO_48K, samples, Duration::ZERO));
        assert_eq!(sample.sound, [0.25, 0.0, 0.0, 0.5]);
    }

    #[test]
    fn the_format_may_change_on_the_way() {
        let mut sample = Sample::new();
        sample.push(&flat(0.5, Duration::ZERO));
        let other = AudioFormat::new(44_100, 2);
        sample.push(&chunk(other, vec![0.5; 8820], 100 * MS));
        assert_eq!(sample.duration(), 200 * MS);
        assert_eq!(sample.sound.len(), 8820);
        assert!((sample.loudness() - 0.2 * 0.25).abs() < 1e-3);
    }

    #[test]
    fn the_format_hardly_matters_for_the_peaks() {
        let sixteen = peaks_of(&melody(SAMPLE_RATE, 6.0));
        for rate in [44_100, 48_000] {
            let format = AudioFormat::new(rate, 2);
            let sound = melody(rate, 6.0);
            let mut sample = Sample::new();
            for (i, part) in sound.chunks(rate as usize / 100).enumerate() {
                let stereo: Vec<f32> = part.iter().flat_map(|x| [*x, *x]).collect();
                sample.push(&chunk(format, stereo, 10 * MS * i as u32));
            }
            let other = peaks_of(&resample_all(&sample.sound, rate, SAMPLE_RATE));
            for (a, b) in sixteen.iter().zip(&other) {
                let is_there = |p: &&crate::fingerprint::tests::Peak| {
                    b.iter().any(|q| {
                        p.frame.abs_diff(q.frame) <= 1
                            && p.bin.abs_diff(q.bin) <= 2
                            && p.level.abs_diff(q.level) <= 40
                    })
                };
                let same = a.iter().filter(is_there).count();
                assert!(a.len() >= 5, "{}", a.len());
                assert!(same * 10 >= a.len() * 9, "{rate}: {same} of {}", a.len());
                assert!(a.len().abs_diff(b.len()) * 10 <= a.len());
            }
        }
    }

    #[test]
    fn debug_output_has_no_sound() {
        let mut sample = Sample::new();
        sample.push(&flat(0.5, Duration::ZERO));
        assert_eq!(format!("{sample:?}"), "Sample { duration: 100ms, .. }");
    }
}
