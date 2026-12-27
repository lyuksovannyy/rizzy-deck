//! Song recognition, without its user interface.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`sample`] | Collects the sound that a song is recognized by |
//! | [`fingerprint`] | Makes the signature of a sound, which is all that is sent |
//! | [`song`] | What is known about a recognized song |
//! | [`providers`] | The sites a song can be opened on: the built-in ones, the user's, and the addresses they make |
//! | [`history`] | The recognized songs, in memory and on the disk |
//! | [`settings`] | The `[songs]` section of the settings, and every change of the list of providers |
//!
//! What somebody listens to is private. No log line, error or `Debug` output of this crate has a
//! title, an artist or the address of a song in it, nor any sound or signature, and the history is
//! readable by its owner only.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod fingerprint;
pub mod history;
pub mod providers;
pub mod sample;
pub mod settings;
pub mod song;

pub use fingerprint::Signature;
pub use history::{EntryId, History, HistoryEntry, HistoryError, Opened, RemovedEntry};
pub use providers::{Listed, MusicProvider, Origin, ProviderError};
pub use sample::Sample;
pub use settings::{RemovedProvider, SongSettings, WHAT_I_HEAR, register};
pub use song::Song;
