//! Sound: bringing every source onto one 48 kHz stereo sample grid, mixing, and finding speech.

mod grid;
mod mixer;
mod resample;
mod speech;

pub(crate) use grid::SampleGrid;
pub(crate) use mixer::Limiter;
pub(crate) use speech::SpeechLog;

/// One sample of left and right.
pub(crate) type Stereo = [f32; 2];
