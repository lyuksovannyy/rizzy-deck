//! Clipboard history: what was copied, kept, searched and put back.
//!
//! [`Engine`] is the whole of it: it takes what a [`backend`] reports, decides what may be kept,
//! holds the [`history`] and saves it. Everything else is a part of that:
//!
//! - [`content`]: the formats of something that was copied, and which of them are read
//! - [`role`]: which formats are notes between programs, and not content
//! - [`sensitive`]: finding addresses and credentials in a text, to show it without them
//! - [`Kind`]: telling links, colors, images and files apart
//! - [`history`]: entries, pins and limits
//! - [`Search`]: finding entries as the user types
//! - [`Transform`]: changing a text on its way out
//! - [`ignore`]: applications whose copies are not kept
//! - [`backend`]: the clipboards of Wayland, X11, Windows and macOS, and one for tests
//!
//! Three rules hold everywhere. What an application marks as a secret is kept as [`Passwords`] says:
//! not at all, or apart from everything that is searched and shown, and on the disk only if the user
//! asked for that. No log line, error or `Debug` output has anything of what was copied in it. And the
//! files are readable by their owner only.

mod archive;
pub mod backend;
mod blobs;
pub mod content;
mod engine;
mod error;
pub mod history;
pub mod ignore;
mod kind;
pub mod role;
mod search;
pub mod sensitive;
mod store;
mod transform;

pub use blobs::Blob;
pub use engine::{
    Config, Engine, Event, Options, Passwords, Pause, Pixels, SkipNext, Snapshot, Status,
};
pub use error::{ClipboardError, Result, Skipped};
pub use history::{Entry, EntryId, Limits, Picture, Removed};
pub use ignore::{Focus, SourceApp};
pub use kind::{Color, Kind, Notation, parse_color};
pub use search::{Found, Search, excerpt, highlight, highlight_note, occurrences};
pub use sensitive::Masked;
pub use transform::Transform;
