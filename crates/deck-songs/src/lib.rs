//! Song recognition, without its user interface.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`song`] | What is known about a recognized song |
//! | [`providers`] | The sites a song can be opened on: the built-in ones, the user's, and the addresses they make |
//! | [`history`] | The recognized songs, in memory and on the disk |
//!
//! What somebody listens to is private. No log line, error or `Debug` output of this crate has a
//! title, an artist or the address of a song in it, and the history is readable by its owner only.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod history;
pub mod providers;
pub mod song;

pub use history::{EntryId, History, HistoryEntry, HistoryError, Opened, RemovedEntry};
pub use providers::{Listed, MusicProvider, Origin, ProviderError};
pub use song::Song;
