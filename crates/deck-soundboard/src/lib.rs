//! The soundboard of rizzy-deck: boards of sounds, played over the user's headphones, the microphone, or
//! both, from buttons, global shortcuts, macros and the palette.
//!
//! [`Soundboard`] is the whole thing: a [`Library`] of [`Board`]s and [`Sound`]s, a [`Player`], what a
//! press does in each [`PlayMode`], and the [`commands`]. The parts also work on their own.
//!
//! ```no_run
//! use deck_core::prelude::{CommandRegistry, Paths, SettingsStore};
//! use deck_soundboard::{Soundboard, SoundboardSettings, Target};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let paths = Paths::resolve()?;
//! let settings = SettingsStore::open(&paths)?;
//! settings.register::<SoundboardSettings>();
//!
//! let soundboard = Soundboard::open(&paths, settings.get(), 48_000)?;
//! soundboard.register_commands(&CommandRegistry::new());
//!
//! // One for each output, moved into its audio callback.
//! let mut monitor = soundboard.player().renderer(Target::Monitor);
//! let mut buffer = vec![0.0; 960];
//! monitor.render(&mut buffer, 2, 48_000);
//!
//! let board = soundboard.library(|library| library.current_board().id.clone());
//! for result in soundboard.import_files(&board, ["airhorn.mp3"]) {
//!     let sound = result?;
//!     soundboard.press(&sound)?;
//!     soundboard.release(&sound);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Playback
//!
//! This crate opens no audio device. The mixer pulls audio by calling [`Renderer::render`] in its own
//! callback, once per output:
//!
//! ```text
//!  any thread          control (atomics)            audio callbacks
//!  Player::play ──┬── lock-free queue of taps ──▶ Renderer (monitor)
//!                 └── lock-free queue of taps ──▶ Renderer (microphone)
//!  loader thread ──── Arc'd clip, 30 s at most ──────▲   │
//!  decoder threads ── lock-free ring, 1 s ahead ─────┘   │ finished taps
//!  event thread ◀─────────────────────────────────────────┘ freed here; sends PlayerEvents
//! ```
//!
//! * A **voice** is one playing sound. Its state (play, pause, stop, volume, progress) is a handful of
//!   atomics shared by the control side and both renderers, so a sound that goes to the monitor and the
//!   microphone is started, paused and stopped as one. Each renderer keeps its own position, because two
//!   devices have two clocks; the monitor's is reported when there is one.
//! * **Short files** are decoded, resampled and kept in memory ahead of time. **Long ones**, and short
//!   ones that are not loaded yet, are decoded by a thread for each output while they play, so
//!   [`Player::play`] never waits for a disk or a decoder.
//! * [`Renderer::render`] never allocates, frees, waits or logs. What it is done with travels back to be
//!   freed elsewhere. A test counts allocations to keep it that way.
//! * **No clicks**: starting, stopping, pausing, trimmed loops and volume changes all have short ramps on
//!   top of a sound's own linear fades. A whole file that loops is joined as it is.
//! * An output that is not running gets no voices and cannot hold one forever: see
//!   [`PlayerConfig::stall_timeout`]. So keep rendering while nothing plays.
//!
//! # Files
//!
//! See [`library`] for where things are stored, [`bundle`] for exported boards, and [`decode`] for the
//! supported formats: MP3, WAV, AIFF, FLAC, Ogg Vorbis, Opus, ALAC and AAC-LC.
//!
//! # Platforms
//!
//! There is no code for a particular OS and no C dependency, so all platforms behave the same.
//!
//! | OS | Status |
//! |---|---|
//! | Linux | Tests pass; the `play` example ran on the default ALSA device |
//! | Windows | Compiles; not run on this OS yet |
//! | macOS | Compiles; not run on this OS yet |
//!
//! One difference to expect on Windows: a file cannot be deleted while it is being streamed, so the copy
//! of a sound that is deleted during playback goes away with the next edit of the library.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod bundle;
mod clip;
pub mod commands;
pub mod decode;
pub mod library;
mod model;
mod player;
mod resample;
mod settings;
mod soundboard;
#[cfg(test)]
mod testing;
mod waveform;

pub use bundle::{ExportedBoard, ImportedBoard, Skipped};
pub use decode::{DecodeError, EXTENSIONS, SoundInfo, SoundReader, probe};
pub use library::{ImportMode, Importer, Library, LibraryError, SearchHit};
pub use model::{Board, BoardId, PlayMode, Sound, SoundFile, SoundIcon, SoundId, Target, Targets};
pub use player::{
    EndReason, MAX_FADE, MAX_VOICES, MAX_VOLUME, PlayError, PlayRequest, Player, PlayerConfig,
    PlayerEvent, Renderer, VoiceId, VoiceInfo, VoicePolicy,
};
pub use resample::ResampleError;
pub use settings::SoundboardSettings;
pub use soundboard::{Soundboard, SoundboardError, SoundboardEvent};
pub use waveform::{Peak, Waveform};
