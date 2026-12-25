//! Audio devices, streams and the two-mix mixer of rizzy-deck.
//!
//! [`AudioEngine`] runs the mixer; [`MixerHandle`] controls it from any thread:
//!
//! ```no_run
//! use deck_audio::{
//!     AudioEngine, ChannelConfig, EngineConfig, MixId, MixerConfig, PushSpec, SourceConfig, TapPoint,
//! };
//! use deck_core::media::AudioFormat;
//!
//! # fn main() -> Result<(), deck_audio::AudioError> {
//! let engine = AudioEngine::start(EngineConfig::default())?;
//! let mixer = engine.handle();
//! mixer.apply_config(MixerConfig::default())?;
//!
//! let mic = mixer.add_channel(ChannelConfig::new("Microphone", SourceConfig::default_input()))?;
//! mixer.set_fader(mic, MixId::Stream, -3.0)?;
//!
//! let pads = mixer.add_channel(ChannelConfig::new("Soundpad", SourceConfig::push("soundpad")))?;
//! let mut source = mixer.push_source(pads, PushSpec::fed(AudioFormat::STEREO_48K))?;
//! source.push(&[0.0; 960]);
//!
//! let recording = mixer.tap(TapPoint::Mix(MixId::Stream))?;
//! for chunk in recording.receiver() {
//!     println!("{:?}: {} frames", chunk.pts(), chunk.frames());
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Signal flow
//!
//! ```text
//! source -> input gain -> processor -> mute -+-> monitor fader -> monitor mix -> processor -> master -> device
//!           (device, push, tone)             |
//!                      meter, pre-fader tap -+-> stream fader  -> stream mix  -> processor -> master -> device
//! ```
//!
//! There are exactly two mixes, as in Wave Link: [`MixId::Monitor`] is what the user hears and
//! [`MixId::Stream`] what the audience gets, usually through a virtual device that `deck-routing`
//! creates. Every channel has an independent fader and mute for each. "Hear in monitor" is the
//! monitor fader's mute seen from the other side. Solo affects the monitor mix only, unless
//! [`SoloScope::Both`] is chosen.
//!
//! # Threads and clocks
//!
//! The mixer has a thread of its own that mixes a block (5 ms) whenever the computer's monotonic
//! clock says so. No device drives it. That costs a few milliseconds compared to mixing in the
//! output callback, and buys three things: a device can come and go without a hole in the other mix
//! or in a recording, no device is more important than another, and the time of every block is known
//! exactly on the clock video frames use.
//!
//! Devices have crystals of their own and drift apart from the computer's clock. Between each device
//! callback and the mix thread sits a lock-free ring buffer whose reader resamples with a ratio that
//! a slow control loop adjusts, so that the buffered amount stays constant. The same mechanism
//! serves [live push sources](PushSpec::live). The buffer is as large as the device's bursts require
//! and grows when a stream runs dry.
//!
//! A device thread looks at the devices about once a second and keeps the wanted streams open: it
//! follows the default device, waits for a missing one, and reopens a stream that failed or went
//! quiet. A third thread turns tapped audio into chunks.
//!
//! The mix function and the device callbacks never allocate, lock, log or block. Tests with a counting
//! allocator (`tests/realtime.rs`) check the heap part, for the mix function on its own, and for a
//! running engine with its device callbacks, mix thread and both outputs. Commands, replaced objects, samples, meters
//! and counters cross threads through lock-free queues and atomics. What cpal and the system do
//! around a callback is outside this crate's control: cpal's PulseAudio client, for one, takes a
//! mutex of its own.
//!
//! # Platforms
//!
//! | | Devices | Priority of audio threads | Status |
//! |---|---|---|---|
//! | Linux | PulseAudio protocol (PipeWire or PulseAudio), else ALSA | real-time, nice or rtkit, as the system allows | run on PipeWire |
//! | Windows | WASAPI, shared mode | "Pro Audio" class | not run on this OS yet |
//! | macOS | Core Audio | time-constraint policy | not run on this OS yet |
//!
//! On Windows the list of inputs also has what the computer plays: the desktop without this program
//! ([`DESKTOP_SOUND`]), every output, and every application with sound.
//!
//! On any other system cpal has no devices, and the mixer still runs.
//!
//! Each channel opens its own stream, so two channels may use the same microphone, except on plain
//! ALSA hardware that only one stream can open. With a real PulseAudio server, cpal 0.18.2 limits the
//! record buffer to one period, which can keep a source silent; the engine then retries with larger
//! periods, at the price of delay.

#![warn(missing_docs)]

mod channel_map;
mod config;
mod cpal_backend;
mod device;
mod drift;
mod engine;
mod error;
pub mod gain;
mod graph;
mod handle;
mod loopback;
mod meter;
mod priority;
mod processor;
mod ring;
mod source;
mod supervisor;
mod tap;

pub use channel_map::ChannelMap;
pub use config::{
    ChannelConfig, ChannelId, MAX_CHANNELS, MixConfig, MixId, MixerConfig, SendConfig, SoloScope,
    SourceConfig,
};
pub use cpal_backend::{CpalBackend, SupportedFormat};
pub use device::{
    Backend, CaptureSink, DeviceId, DeviceInfo, DeviceList, DeviceSelection, Direction,
    NullBackend, OpenStream, PlaybackFeed, StreamFault, StreamHealth, StreamRequest,
};
pub use engine::{AudioEngine, EngineConfig, OfflineMixer};
pub use error::AudioError;
pub use handle::{
    AudioEvent, Endpoint, MeterPoint, Meters, MixerHandle, StreamState, StreamStatus,
};
pub use loopback::DESKTOP_SOUND;
pub use meter::{METER_RATE, Meter};
pub use processor::Processor;
pub use source::{PushSource, PushSpec};
pub use tap::{Tap, TapPoint};
