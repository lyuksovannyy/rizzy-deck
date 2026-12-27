//! Peak overviews for drawing a sound, computed once per file and cached on disk.

use crate::decode::{DecodeError, SoundInfo, SoundReader, frames_to_duration, guard, probe};
use crate::resample::STEREO;
use deck_core::fs::{load_json, save_json};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// The lowest, highest and mean level of a stretch of audio, both sides together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "[i16; 3]", into = "[i16; 3]")]
pub struct Peak {
    /// The lowest sample, at most 0.
    pub min: f32,
    /// The highest sample, at least 0.
    pub max: f32,
    /// The root mean square.
    pub rms: f32,
}

// Stored as integers: a third of the size, and finer than any screen.
const SCALE: f32 = 8_192.0;

impl From<[i16; 3]> for Peak {
    fn from([min, max, rms]: [i16; 3]) -> Self {
        Self {
            min: f32::from(min) / SCALE,
            max: f32::from(max) / SCALE,
            rms: f32::from(rms) / SCALE,
        }
    }
}

impl From<Peak> for [i16; 3] {
    fn from(peak: Peak) -> Self {
        // A cast from float to integer saturates.
        [peak.min, peak.max, peak.rms].map(|v| (v * SCALE).round() as i16)
    }
}

/// The overview of a whole file, with its exact length.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waveform {
    /// The format of this structure, to discard old cache files.
    version: u32,
    /// Frames per second of the file.
    pub sample_rate: u32,
    /// The exact number of frames in the file.
    pub frames: u64,
    /// How many frames each peak covers; the last one may cover fewer.
    pub frames_per_peak: u64,
    /// Between [`Waveform::RESOLUTION`] and twice that, or one per frame for tiny files.
    pub peaks: Vec<Peak>,
}

#[derive(Clone, Copy, Default)]
struct Bucket {
    min: f32,
    max: f32,
    squares: f64,
}

impl Bucket {
    fn merge(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
            squares: self.squares + other.squares,
        }
    }

    fn peak(self, frames: u64) -> Peak {
        let samples = (frames.max(1) * STEREO as u64) as f64;
        Peak {
            min: self.min,
            max: self.max,
            rms: (self.squares / samples).sqrt() as f32,
        }
    }
}

/// Builds an overview of audio whose length is not known: when there are too many buckets,
/// neighbours are merged and the bucket size doubles.
struct Builder {
    buckets: Vec<Bucket>,
    current: Bucket,
    filled: u64,
    size: u64,
    frames: u64,
}

impl Builder {
    fn new() -> Self {
        Self {
            buckets: Vec::with_capacity(2 * Waveform::RESOLUTION),
            current: Bucket::default(),
            filled: 0,
            size: 1,
            frames: 0,
        }
    }

    fn push(&mut self, samples: &[f32]) {
        for frame in samples.as_chunks::<STEREO>().0 {
            for &sample in frame {
                self.current.min = self.current.min.min(sample);
                self.current.max = self.current.max.max(sample);
                self.current.squares += f64::from(sample) * f64::from(sample);
            }
            self.frames += 1;
            self.filled += 1;
            if self.filled == self.size {
                self.buckets.push(std::mem::take(&mut self.current));
                self.filled = 0;
                if self.buckets.len() == 2 * Waveform::RESOLUTION {
                    for i in 0..Waveform::RESOLUTION {
                        self.buckets[i] = self.buckets[2 * i].merge(self.buckets[2 * i + 1]);
                    }
                    self.buckets.truncate(Waveform::RESOLUTION);
                    self.size *= 2;
                }
            }
        }
    }

    fn finish(self, sample_rate: u32) -> Waveform {
        let mut peaks: Vec<_> = self.buckets.iter().map(|b| b.peak(self.size)).collect();
        if self.filled > 0 {
            peaks.push(self.current.peak(self.filled));
        }
        Waveform {
            version: Waveform::VERSION,
            sample_rate,
            frames: self.frames,
            frames_per_peak: self.size,
            peaks,
        }
    }
}

impl Waveform {
    /// The least number of peaks kept for a file with at least as many frames.
    pub const RESOLUTION: usize = 1_024;
    const VERSION: u32 = 1;

    /// Decodes a whole file.
    pub fn compute(path: impl AsRef<Path>) -> Result<Self, DecodeError> {
        Ok(Self::scan(path.as_ref())?.1)
    }

    /// Decodes a whole file for its overview, and returns its format with the exact length.
    pub(crate) fn scan(path: &Path) -> Result<(SoundInfo, Self), DecodeError> {
        // The file's own rate, so that nothing is resampled.
        let rate = probe(path)?.sample_rate;
        guard(path, || {
            let mut reader = SoundReader::open(path, rate)?;
            let mut builder = Builder::new();
            while let Some(block) = reader.next_block()? {
                builder.push(block);
            }
            let waveform = builder.finish(rate);
            let mut info = reader.info();
            info.duration = Some(waveform.duration());
            Ok((info, waveform))
        })
    }

    /// Reads the overview from `cache`, or computes it and writes it there.
    ///
    /// A cache that cannot be read or written only costs time.
    pub fn load_or_compute(
        path: impl AsRef<Path>,
        cache: impl AsRef<Path>,
    ) -> Result<Self, DecodeError> {
        let (path, cache) = (path.as_ref(), cache.as_ref());
        if let Some(waveform) = Self::load(cache) {
            return Ok(waveform);
        }
        let waveform = Self::compute(path)?;
        waveform.store(cache);
        Ok(waveform)
    }

    /// The same for a file that may be hours long. `None` as soon as `goes_on` says no, which it is asked many
    /// times a second.
    pub fn load_or_compute_while(
        path: impl AsRef<Path>,
        cache: impl AsRef<Path>,
        goes_on: &dyn Fn() -> bool,
    ) -> Result<Option<Self>, DecodeError> {
        let (path, cache) = (path.as_ref(), cache.as_ref());
        if let Some(waveform) = Self::load(cache) {
            return Ok(Some(waveform));
        }
        let rate = probe(path)?.sample_rate;
        let waveform = guard(path, || {
            let mut reader = SoundReader::open(path, rate)?;
            let mut builder = Builder::new();
            while let Some(block) = reader.next_block()? {
                if !goes_on() {
                    return Ok(None);
                }
                builder.push(block);
            }
            Ok(Some(builder.finish(rate)))
        })?;
        if let Some(waveform) = &waveform {
            waveform.store(cache);
        }
        Ok(waveform)
    }

    /// The same for a sound that somebody else reads. `next` gives left and right samples of `sample_rate`, one block
    /// after the other, and none at the end; `None` from it gives all of it up, and nothing is cached.
    pub fn load_or_collect(
        cache: impl AsRef<Path>,
        sample_rate: u32,
        next: &mut dyn FnMut(&mut Vec<f32>) -> Option<()>,
    ) -> Option<Self> {
        let cache = cache.as_ref();
        if let Some(waveform) = Self::load(cache) {
            return Some(waveform);
        }
        let mut builder = Builder::new();
        let mut block = Vec::new();
        loop {
            block.clear();
            next(&mut block)?;
            if block.is_empty() {
                break;
            }
            builder.push(&block);
        }
        let waveform = builder.finish(sample_rate);
        waveform.store(cache);
        Some(waveform)
    }

    fn load(cache: &Path) -> Option<Self> {
        match load_json::<Self>(cache) {
            Ok(waveform) => Some(waveform).filter(Self::is_valid),
            Err(error) if error.is_not_found() => None,
            Err(error) => {
                log::warn!("ignoring a waveform cache file: {error}");
                None
            }
        }
    }

    pub(crate) fn store(&self, cache: &Path) {
        if let Err(error) = save_json(cache, self) {
            log::warn!("cannot cache a waveform: {error}");
        }
    }

    fn is_valid(&self) -> bool {
        self.version == Self::VERSION
            && self.sample_rate > 0
            && self.frames_per_peak > 0
            && self.peaks.len() as u64 == self.frames.div_ceil(self.frames_per_peak)
    }

    /// The exact length of the file.
    pub fn duration(&self) -> Duration {
        frames_to_duration(self.frames, self.sample_rate)
    }

    /// The loudest sample, 1.0 being full scale.
    pub fn max_level(&self) -> f32 {
        self.peaks
            .iter()
            .fold(0.0, |level: f32, p| level.max(p.max).max(-p.min))
    }

    /// The volume that brings the loudest sample to `level`, for a "normalize" button. 1.0 for a
    /// silent file.
    pub fn volume_for_level(&self, level: f32) -> f32 {
        let loudest = self.max_level();
        if loudest > 0.0 { level / loudest } else { 1.0 }
    }

    /// The peak of what lies between two times. Silent where the file has nothing.
    pub fn between(&self, from: Duration, to: Duration) -> Peak {
        let covers = self.frames_per_peak as f64 / f64::from(self.sample_rate.max(1));
        let index = |time: Duration| (time.as_secs_f64() / covers.max(f64::MIN_POSITIVE)) as usize;
        let from = index(from);
        let part = self.peaks.get(from..).unwrap_or_default();
        let part = &part[..part.len().min(index(to).saturating_sub(from).max(1))];
        let squares: f32 = part.iter().map(|p| p.rms * p.rms).sum();
        Peak {
            min: part.iter().fold(0.0, |v: f32, p| v.min(p.min)),
            max: part.iter().fold(0.0, |v: f32, p| v.max(p.max)),
            rms: (squares / part.len().max(1) as f32).sqrt(),
        }
    }

    /// Exactly `columns` peaks for drawing, each covering an equal share of the file.
    pub fn columns(&self, columns: usize) -> Vec<Peak> {
        let count = self.peaks.len();
        if count == 0 {
            return vec![Peak::default(); columns];
        }
        (0..columns)
            .map(|column| {
                let from = column * count / columns;
                let to = ((column + 1) * count).div_ceil(columns).max(from + 1);
                let part = &self.peaks[from..to.min(count)];
                let squares: f32 = part.iter().map(|p| p.rms * p.rms).sum();
                Peak {
                    min: part.iter().fold(0.0, |v: f32, p| v.min(p.min)),
                    max: part.iter().fold(0.0, |v: f32, p| v.max(p.max)),
                    rms: (squares / part.len() as f32).sqrt(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{constant_wav, ramp_wav};

    #[test]
    fn peaks_cover_the_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), "ramp.wav", 48_000, 2, 50_000);
        let waveform = Waveform::compute(&path).unwrap();
        assert_eq!(waveform.frames, 50_000);
        assert_eq!(waveform.duration(), frames_to_duration(50_000, 48_000));
        assert!(waveform.is_valid(), "{}", waveform.peaks.len());
        assert!((Waveform::RESOLUTION..=2 * Waveform::RESOLUTION).contains(&waveform.peaks.len()));
        // The ramp starts at -30 000 and its other side is negated.
        assert!((waveform.max_level() - 30_000.0 / 32_768.0).abs() < 1e-4);
        let columns = waveform.columns(10);
        assert_eq!(columns.len(), 10);
        // It crosses zero at 30 000 of 50 000 frames, in column 5 or 6.
        assert!(columns[0].max > 0.9 && columns[6].max < 0.2);
    }

    #[test]
    fn levels_and_small_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = constant_wav(dir.path(), "c.wav", 0.25, 3);
        let waveform = Waveform::compute(&path).unwrap();
        assert_eq!(waveform.peaks.len(), 3);
        assert_eq!(waveform.peaks[0].max, 0.25);
        assert_eq!(waveform.peaks[0].rms, 0.25);
        assert_eq!(waveform.volume_for_level(1.0), 4.0);
        assert_eq!(waveform.columns(7).len(), 7);
    }

    #[test]
    fn a_part_of_the_time_has_its_own_peak() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), "ramp.wav", 48_000, 2, 50_000);
        let waveform = Waveform::compute(&path).unwrap();
        let ms = Duration::from_millis;
        assert!(waveform.between(ms(0), ms(100)).max > 0.9);
        assert!(waveform.between(ms(600), ms(650)).max < 0.2);
        assert_eq!(waveform.between(ms(2000), ms(3000)), Peak::default());
    }

    #[test]
    fn a_long_file_can_be_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = constant_wav(dir.path(), "c.wav", 0.5, 4_000);
        let cache = dir.path().join("c.json");
        let given_up = Waveform::load_or_compute_while(&path, &cache, &|| false).unwrap();
        assert!(given_up.is_none() && !cache.exists());
        let made = Waveform::load_or_compute_while(&path, &cache, &|| true).unwrap();
        assert_eq!(made, Some(Waveform::compute(&path).unwrap()));
        assert!(cache.exists());
        let known = Waveform::load_or_compute_while(&path, &cache, &|| false).unwrap();
        assert_eq!(known, made);
    }

    #[test]
    fn a_sound_can_be_read_by_somebody_else() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("c.json");
        let given_up = Waveform::load_or_collect(&cache, 48_000, &mut |_| None);
        assert!(given_up.is_none() && !cache.exists());
        let mut left = 10;
        let mut next = |block: &mut Vec<f32>| {
            if left > 0 {
                left -= 1;
                block.resize(9600, 0.5);
            }
            Some(())
        };
        let made = Waveform::load_or_collect(&cache, 48_000, &mut next).unwrap();
        assert_eq!(made.duration(), Duration::from_secs(1));
        assert_eq!(made.max_level(), 0.5);
        let known = Waveform::load_or_collect(&cache, 48_000, &mut |_| None);
        assert_eq!(known, Some(made));
    }

    #[test]
    fn the_cache_is_used_and_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let path = constant_wav(dir.path(), "c.wav", 0.5, 4_000);
        let cache = dir.path().join("cache/c.json");
        let first = Waveform::load_or_compute(&path, &cache).unwrap();
        std::fs::remove_file(&path).unwrap();
        let second = Waveform::load_or_compute(&path, &cache).unwrap();
        assert_eq!(first.frames, second.frames);
        assert!((second.max_level() - 0.5).abs() < 1e-3);
        std::fs::write(&cache, "{").unwrap();
        assert!(Waveform::load_or_compute(&path, &cache).is_err());
        constant_wav(dir.path(), "c.wav", 0.5, 10);
        assert_eq!(Waveform::load_or_compute(&path, &cache).unwrap().frames, 10);
        assert!(load_json::<Waveform>(&cache).is_ok());
    }
}
