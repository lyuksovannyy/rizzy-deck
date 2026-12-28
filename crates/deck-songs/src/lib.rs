//! Song recognition, without its user interface.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`sample`] | Collects the sound that a song is recognized by |
//! | [`fingerprint`] | Makes the signature of a sound, which is all that is sent |
//! | [`service`] | Who is asked for the song, and what can go wrong |
//! | [`limits`] | How often that may be asked |
//! | [`session`] | One recognition, from listening to the answer |
//! | [`shazam`] | The requests to Shazam and the reading of its answers. Only with the feature `shazam` |
//! | [`fake`] | Stands in for the service, the sound and the time in tests |
//! | [`song`] | What is known about a recognized song |
//! | [`providers`] | The sites a song can be opened on: the built-in ones, the user's, and the addresses they make |
//! | [`history`] | The recognized songs, in memory and on the disk |
//! | [`notice`] | Who is credited for the recognition, in short and in full |
//! | [`settings`] | The `[songs]` section of the settings, and every change of the list of providers |
//!
//! What somebody listens to is private. No log line, error or `Debug` output of this crate has a
//! title, an artist or the address of a song in it, nor any sound or signature, and the history is
//! readable by its owner only.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod fake;
pub mod fingerprint;
pub mod history;
pub mod limits;
pub mod notice;
pub mod providers;
pub mod sample;
pub mod service;
pub mod session;
pub mod settings;
#[cfg(feature = "shazam")]
pub mod shazam;
pub mod song;

pub use fingerprint::Signature;
pub use history::{EntryId, History, HistoryEntry, HistoryError, Opened, RemovedEntry};
pub use limits::Limits;
pub use notice::{NOTICE, NOTICE_FILE, NOTICE_IN_PACKAGE, NOTICE_SUMMARY};
pub use providers::{Listed, MusicProvider, Origin, ProviderError};
pub use sample::Sample;
pub use service::{Answer, CancelToken, Ids, RecognitionService, ServiceError};
pub use session::{
    ASK_THREAD, Access, Clock, Event, Outcome, Recognition, RecognizeError, Recognizer, Sound,
    SoundError, SoundStatus, Stage, THREAD,
};
pub use settings::{RemovedProvider, SongSettings, WHAT_I_HEAR, register};
#[cfg(feature = "shazam")]
pub use shazam::Shazam;
pub use song::{Pictures, Song};
