//! Extensions of rizzy-deck: sandboxed Native Shell views in the GPUI Kit window.
//!
//! An extension is a folder with a [manifest] and a program: a component in TSX or
//! JavaScript, or one in Rust that is [built in](BuiltIn). It adds commands, palette rows, pages in
//! the main window and panels in the palette. It reaches the app only through the
//! [host API](api), as far as its [`Capabilities`] go, and nothing else outside its sandbox.
//!
//! | Item | What it is for |
//! |---|---|
//! | [`ExtensionHost`] | Finds, enables, installs and runs extensions; no UI |
//! | [`ExtensionSurface`] | A GPUI view of one page or panel, with its error state |
//! | [`manifest`] | The format of `manifest.json` |
//! | [`Capabilities`] | What an extension declares, and the sandbox made of it |
//! | [`settings`] | The settings an extension declares |
//! | [`api`] | The protocol between extensions and the app |
//! | [`widgets`] | The components of `deck/ui` |
//! | [`color_tools`] | The example extension, in Rust |
//!
//! ```no_run
//! # use deck_core::prelude::*;
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let registry = CommandRegistry::new();
//! let host = deck_ext::ExtensionHost::new(
//!     &Paths::resolve()?,
//!     registry.clone(),
//!     &[deck_ext::color_tools::BUILT_IN],
//! )?;
//! registry.invoke(&Invocation::new("ext.color-tools.open"))?;
//! # Ok(()) }
//! ```
//!
//! Nothing here depends on the OS except through GPUI and Native Shell. It has run on Linux; it was
//! not run on Windows or macOS yet.
//!
//! # TSX
//!
//! With the cargo feature `tsx`, the entry of an installed extension may be TSX, TypeScript or
//! JavaScript. It is one module that imports only `nsh`, `nsh/*` and `deck/ui`. Without the feature
//! those extensions are listed as [broken](ExtensionState::Broken), with the reason, and the ones
//! in Rust work.
//!
//! An extension of several modules is bundled with `nsh build`, and its entry is the `bundle.js`
//! that writes. The app reads that one file: chunks (`--split`), `assets/` and the bytecode are
//! not supported, and since `nsh build` does not know `deck/ui`, bundled code uses `nsh`,
//! `nsh/base` and `host.call("deck", ...)` instead.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod api;
mod capability;
mod code;
pub mod color_tools;
mod data;
mod error;
mod extension;
mod host;
mod limit;
pub mod manifest;
pub mod settings;
mod store;
mod surface;
mod theme;
pub mod widgets;

pub use capability::{Capabilities, HOST_FUNCTION, URL_SCHEMES};
pub use code::{BuiltIn, runs_scripts};
pub use error::{ExtError, ManifestError};
#[doc(hidden)]
pub use extension::Connection;
pub use host::{
    DamagedFile, ExtensionHost, ExtensionInfo, ExtensionRow, ExtensionState, Health, HostEvent,
    PaletteResults, SurfaceKind, Target,
};
pub use manifest::Manifest;
pub use surface::ExtensionSurface;
pub use theme::HostTheme;

use nsh_core::prelude::*;

/// The specifier of the set in TSX is `deck/ui`.
#[native_module("deck/ui")]
fn native(registry: &mut Registry) {
    registry.register::<widgets::DeckButton>();
    registry.register::<widgets::DeckField>();
    registry.register::<widgets::DeckRow>();
    registry.register::<widgets::DeckSection>();
    registry.register::<widgets::DeckSwitch>();
    registry.register::<widgets::DeckSwatch>();
    registry.module::<widgets::Deck>();
}

/// The UI sets extensions can import: `nsh/base` and `deck/ui`.
pub fn ui_sets() -> Vec<Registry> {
    vec![nsh_base::registry(), registry()]
}
