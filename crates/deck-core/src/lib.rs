//! UI-free foundation of rizzy-deck.
//!
//! Every feature crate and the app build on the types defined here. Nothing in this crate opens a
//! window, talks to a device or needs an async runtime: APIs block, and events arrive on `flume`
//! channels.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`platform`] | Which OS this is, and the shared "this machine lacks X, here is how to get it" error |
//! | [`paths`] | Where config, data, cache and state live, per OS convention |
//! | [`fs`] | Atomic writes and typed JSON/TOML load and save, with errors that name the file; keeping a copy of what cannot be read |
//! | [`executables`] | Finding programs that others have installed and this one, and quoting for Windows and desktop entries |
//! | [`settings`] | The thread-safe settings store, its typed sections and the descriptors a settings UI is generated from |
//! | [`color`] | sRGB colors, hex parsing, WCAG contrast and perceptual (OKLCH) adjustments |
//! | [`accent`] | The accent color choices and the button/tint/text palette derived from each |
//! | [`apps`] | Whether an application is on a list of the user, and the known password managers |
//! | [`keys`] | Physical keys, mouse buttons and modifiers, with evdev, Windows, macOS, X11 and portal codes |
//! | [`injected`] | Telling the input the deck simulates from the user's |
//! | [`shortcut`] | A modifier set plus a key or mouse button: parsing, display per OS, validity as a global hotkey |
//! | [`fuzzy`] | Fuzzy matching and ranking for the command palette |
//! | [`command`] | The command registry through which hotkeys, macros and the palette trigger every feature |
//! | [`text`] | Wording the whole interface shares, such as an error as a sentence |
//! | [`media`] | Video frames, audio chunks, pixel conversions and capture source identities |
//! | [`bus`] | Non-blocking broadcast to many receivers, and a drop-oldest channel |
//!
//! ```
//! use deck_core::prelude::*;
//! use std::sync::Arc;
//!
//! let registry = CommandRegistry::new();
//! registry.register(
//!     Command::new("recorder.toggle", "Toggle recording")
//!         .with_shortcut("Ctrl+Shift+F9".parse().unwrap()),
//!     Arc::new(|_| Ok(())),
//! );
//! registry.invoke(&Invocation::new("recorder.toggle")).unwrap();
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod accent;
pub mod apps;
pub mod bus;
pub mod color;
pub mod command;
pub mod executables;
pub mod fs;
pub mod fuzzy;
pub mod injected;
pub mod keys;
pub mod media;
pub mod paths;
pub mod platform;
pub mod renamed;
pub mod settings;
pub mod shortcut;
pub mod text;

/// What the application is called wherever people read its name. The program, its folders and its
/// command line are "rizzy-deck".
pub const APP_NAME: &str = "Rizzy Deck";

/// The `bytes` that [`media::VideoFrame`] keeps its pixels in.
pub use bytes;
/// The `flume` this crate's channels come from, so that dependents name the same version.
pub use flume;
/// The `serde_json` whose [`serde_json::Value`] holds the arguments of a [`command::Invocation`].
pub use serde_json;
/// The `toml` whose [`toml::Value`] the settings store speaks.
pub use toml;

/// The types most crates need, for `use deck_core::prelude::*;`.
pub mod prelude {
    pub use crate::accent::{Accent, AccentPalette, Tint};
    pub use crate::bus::{Bus, LossySender, lossy_channel};
    pub use crate::color::Rgb;
    pub use crate::command::{
        Command, CommandError, CommandHandler, CommandId, CommandRegistry, Invocation,
        RegistryChange,
    };
    pub use crate::fuzzy::{FuzzyMatch, FuzzyMatcher, fuzzy_match, rank};
    pub use crate::keys::{Key, Modifiers, MouseButton};
    pub use crate::media::{
        AudioChunk, AudioFormat, AudioRx, AudioTx, MediaClock, PixelFormat, SourceId, SourceInfo,
        SourceKind, VideoFrame, VideoRx, VideoTx,
    };
    pub use crate::paths::Paths;
    pub use crate::platform::{Platform, PlatformError};
    pub use crate::settings::{
        Section, SettingDescriptor, SettingKind, SettingsChange, SettingsStore,
    };
    pub use crate::shortcut::{Shortcut, Trigger};
}
