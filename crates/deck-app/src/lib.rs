//! The rizzy-deck desktop application.
//!
//! The binary is a thin wrapper around this library, so that the UI tests and the screenshot
//! example drive the same code.
//!
//! # How the parts fit together
//!
//! - [`app`] starts the process: it claims the [single instance](ipc), opens the settings, installs
//!   [`services::Services`] as a GPUI global, applies the [`theme`] and opens the windows.
//! - Everything a user can trigger is a command in the `CommandRegistry` ([`commands`]). Handlers run
//!   on any thread; those that touch the UI send a [`services::Request`], which the main thread
//!   carries out ([`shell`]).
//! - Back ends report through channels. [`bridge`] delivers their messages to an entity on the main
//!   thread without polling.
//! - The [`palette`] talks to one [`palette::PaletteModel`], so the search engine can be swapped.
//! - Each feature page is one module under [`pages`] and one entry in its registry.
//!
//! # Adding a feature
//!
//! Fill in `src/pages/<name>/`. [`pages::Page::install`] runs once at startup, before any window
//! exists: register the settings sections and commands there, start the back end and keep it in a
//! GPUI global of your own. [`pages::Page::new`] builds the view each time the window opens.

pub mod app;
pub mod assets;
pub mod bridge;
pub mod cli;
pub mod commands;
pub mod ipc;
pub mod keys;
pub mod logging;
pub mod pages;
pub mod palette;
pub mod services;
pub mod shell;
pub mod system;
pub mod theme;
pub mod ui;
