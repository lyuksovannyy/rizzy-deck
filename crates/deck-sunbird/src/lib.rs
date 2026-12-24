//! Discord calls as sources for rizzy-deck: the protocol between the Rizzy Deck Passthrough
//! plugin for Sunbird and the app, both ends of it, and the call recorder's library.
//!
//! # Design
//!
//! ```text
//! Discord Phoenix                                     rizzy-deck
//! ┌───────────────────────────────┐                  ┌──────────────────────────────┐
//! │ rizzy-deck-passthrough.js     │                  │ receiver::Receiver           │
//! │   who is where, names         │                  │   call, participants, events │
//! │ deck-sunbird-native           │  control: JSON   │   open_video / open_audio    │
//! │   reads the decoded media     │◄────────────────►│                              │
//! │   sender::Server              │  socket or pipe  │                              │
//! │                               │═════════════════►│                              │
//! └───────────────────────────────┘  shared memory   └──────────────────────────────┘
//! ```
//!
//! - **The plugin listens**, the app connects. So the plugin sleeps in the system while the app
//!   is closed, and either side can restart: the app looks for the plugin about once per second.
//! - **Control channel** ([`protocol`]): length-prefixed JSON with a versioned handshake over a
//!   Unix domain socket, or a named pipe on Windows. Only processes of the same user get in.
//! - **Media** ([`ring`]): one ring buffer in shared memory per stream the app asked for. The
//!   memory is passed as a file descriptor on Unix and by name on Windows. Pictures are raw I420
//!   as the hook provides them, sound is 16-bit or float PCM, each item with its capture time by
//!   the system's monotonic clock ([`clock`]).
//! - **Backpressure is dropping.** A full ring makes the plugin drop the new item and count it.
//!   Nothing the app does or fails to do makes Discord wait.
//! - One app at a time. Another one that connects is told that the plugin does not answer.
//!
//! The plugin's library is built without the default feature `receiver`, which keeps
//! `deck-core` out of Discord.
//!
//! # Platforms
//!
//! | | Link | Media in Discord |
//! | --- | --- | --- |
//! | Linux x86-64 | tested here end to end | yes, see `sunbird-plugin/README.md` |
//! | Linux, others | same code | call state and events only |
//! | macOS | written, type-checked, not run on this OS yet | call state and events only |
//! | Windows | written, type-checked, not run on this OS yet | call state and events only |
//!
//! # Use
//!
//! ```no_run
//! use deck_sunbird::{Event, Receiver, ReceiverConfig};
//!
//! let discord = Receiver::start(ReceiverConfig::new("rizzy-deck 0.1.0")?)?;
//! for event in discord.events().iter() {
//!     if let Event::SourceAdded(source) = event
//!         && source.kind.has_video()
//!     {
//!         let frames = discord.open_video(&source.info.id)?;
//!         println!("{}: {:?}", source.info.name, frames.recv()?.pts());
//!     }
//! }
//! # Ok::<_, Box<dyn std::error::Error>>(())
//! ```

#![warn(missing_docs)]

#[cfg(not(any(unix, windows)))]
compile_error!("deck-sunbird needs Unix domain sockets or named pipes");

pub mod clock;
mod endpoint;
#[cfg(feature = "receiver")]
mod events;
pub mod protocol;
#[cfg(feature = "receiver")]
pub mod receiver;
#[cfg(feature = "receiver")]
pub mod recordings;
pub mod ring;
pub mod sender;
#[cfg(feature = "receiver")]
mod settings;
mod sys;

pub use endpoint::{ENDPOINT_ENV, Endpoint};
#[cfg(feature = "receiver")]
pub use events::{DiscordSource, Event};
#[cfg(feature = "receiver")]
pub use receiver::{OpenError, Receiver, ReceiverConfig, Stats, Status};
#[cfg(feature = "receiver")]
pub use settings::SunbirdSettings;
pub use sys::Waker;

/// Where Discord's CDN has a user's picture. Without a hash the picture is one of the default
/// ones.
///
/// ```
/// let url = deck_sunbird::avatar_url("80351110224678912", Some("8342729096ea3675442027381ff50dfe"));
/// assert!(url.ends_with("/80351110224678912/8342729096ea3675442027381ff50dfe.png?size=128"));
/// assert!(deck_sunbird::avatar_url("80351110224678912", None).contains("/embed/avatars/"));
/// ```
pub fn avatar_url(user_id: &str, hash: Option<&str>) -> String {
    const CDN: &str = "https://cdn.discordapp.com";
    let hash =
        hash.filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    match (hash, user_id.parse::<u64>()) {
        (Some(hash), Ok(id)) => format!("{CDN}/avatars/{id}/{hash}.png?size=128"),
        (_, id) => format!("{CDN}/embed/avatars/{}.png", (id.unwrap_or(0) >> 22) % 6),
    }
}
