//! Real-time audio effects, voice changers, meters and presets. Pure signal processing: this crate
//! opens no device and starts no thread.
//!
//! # Design
//!
//! - [`EffectConfig`] describes any effect as plain serde data. Every parameter has a documented
//!   range and default, and [`EffectKind::specs`] lists them for a UI.
//! - [`EffectConfig::build`] turns a description into an [`Effect`]. Effects work on interleaved
//!   `f32` samples with any number of channels at any sample rate. `prepare` allocates, everything
//!   else is safe on an audio thread.
//! - [`Chain`] runs effects in a row in the audio callback, and [`ChainHandle`] edits it from any
//!   other thread without locks and without clicks. See [`chain`] for how.
//! - [`meter`] and [`mod@spectrum`] measure levels, EBU R128 loudness and the spectrum for the UI.
//! - [`analysis`] looks at a recorded sound as a whole, for recognizing songs.
//! - [`presets`] holds the built-in microphone and voice-changer chains, and loads and saves the
//!   user's own.
//!
//! ```
//! use deck_dsp::{Chain, ProcessSpec, builtin_presets};
//!
//! let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
//! // Control thread: pick a preset, then change one parameter.
//! let robot = builtin_presets().into_iter().find(|p| p.name == "Robot").unwrap();
//! let nodes = handle.load_preset(&robot).unwrap();
//! handle.set_param(nodes[0], "freq_hz", 90.0).unwrap();
//! // Audio thread: 10 ms of interleaved stereo.
//! let mut block = vec![0.0f32; 960];
//! chain.process(&mut block);
//! ```
//!
//! # Real-time rules
//!
//! `process` never allocates, frees, locks or logs; a test with a counting allocator proves it for
//! every effect and for the chain while it is being edited. There is one exception that lies
//! outside of this crate: RNNoise creates its FFT tables on the first frame it sees on a thread.
//! Call [`warm_up_audio_thread`] once on the audio thread to get that over with.
//!
//! Filter memory and delay lines are cleared before they decay into denormal numbers, so silence
//! costs no more than sound, without changing the floating-point mode of the host's thread.
//!
//! # Platforms
//!
//! There is no platform code. Linux (x86-64) is where the tests ran. Windows and macOS are checked
//! by the compiler only and were not run yet.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[macro_use]
mod params;

pub mod analysis;
pub mod chain;
mod config;
mod effect;
pub mod effects;
pub mod meter;
pub mod presets;
pub mod spectrum;
#[cfg(test)]
mod test_util;
mod util;

pub use chain::{
    Chain, ChainError, ChainHandle, ChainSlot, MAX_EFFECTS, NodeId, NodeInfo, ProcessSpec,
};
pub use config::*;
pub use effect::{Effect, Telemetry};
pub use effects::denoise::warm_up_audio_thread;
pub use meter::{LevelMeter, Levels, LoudnessMeter, MeterReader, level_meter};
pub use params::{ParamKind, ParamSpec, Scale};
pub use presets::{
    ChainPreset, PresetCategory, builtin_presets, delete_preset, load_presets, microphone_presets,
    voice_presets,
};
pub use spectrum::{SpectrumAnalyzer, SpectrumConfig, SpectrumTap};
pub use util::biquad::{Coeffs, Shape, butterworth_q};
pub use util::{db_to_gain, gain_to_db};
