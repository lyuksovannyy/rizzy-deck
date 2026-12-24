//! Real-time audio effects, voice changers and meters. Pure signal processing: this crate opens no
//! device and starts no thread.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[macro_use]
mod params;

mod config;
mod effect;
pub mod effects;
pub mod meter;
#[cfg(test)]
mod test_util;
mod util;

pub use config::*;
pub use effect::{Effect, Telemetry};
pub use effects::denoise::warm_up_audio_thread;
pub use meter::{LevelMeter, Levels, LoudnessMeter, MeterReader, level_meter};
pub use params::{ParamKind, ParamSpec, Scale};
pub use util::biquad::{Coeffs, Shape, butterworth_q};
pub use util::{db_to_gain, gain_to_db};
