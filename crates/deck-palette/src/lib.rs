//! The engine behind the command palette, without any UI.

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod address;
pub mod apps;
pub mod browsers;
pub mod cache;
pub mod engines;
pub mod item;
pub mod matching;
pub mod open;
pub mod ranking;
pub mod usage;
#[cfg(windows)]
mod windows_shell;
