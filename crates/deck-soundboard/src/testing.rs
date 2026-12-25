//! Generated WAV files for the unit tests.

use std::path::{Path, PathBuf};

pub(crate) struct WavFixture;

impl WavFixture {
    /// Frame `index` of a ramp fixture: never repeats within 60 000 frames, so any offset shows.
    pub(crate) fn ramp_value(index: usize) -> i16 {
        ((index % 60_000) as i32 - 30_000) as i16
    }
}

fn write(path: &Path, rate: u32, channels: u16, samples: impl Iterator<Item = i16>) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for sample in samples {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
}

/// A ramp; the second channel is the first one negated.
pub(crate) fn ramp_wav(dir: &Path, name: &str, rate: u32, channels: u16, frames: usize) -> PathBuf {
    let path = dir.join(name);
    let samples = (0..frames).flat_map(|i| {
        let value = WavFixture::ramp_value(i);
        [value, -value].into_iter().take(channels.into())
    });
    write(&path, rate, channels, samples);
    path
}

/// Every sample has the same value: gains and fades can be read straight off the output.
pub(crate) fn constant_wav(dir: &Path, name: &str, value: f32, frames: usize) -> PathBuf {
    let path = dir.join(name);
    let value = (value * 32768.0) as i16;
    write(&path, 48_000, 2, (0..frames * 2).map(|_| value));
    path
}
