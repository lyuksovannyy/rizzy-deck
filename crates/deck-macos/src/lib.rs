//! What several crates of rizzy-deck need from macOS.
//!
//! - [`Permission`]: what macOS lets a program do only after the user has agreed, whether they
//!   have, how to ask them, and the page of System Settings where they can change their mind. The
//!   texts and addresses exist on every system, so that the user interface can be tested anywhere.
//! - `tap` (macOS only): the sound of other applications, through Core Audio's process taps.
//!
//! Not run on this OS yet; `scripts/check-macos.sh` type-checks it.
//!
//! # Versions
//!
//! The application needs macOS 14.2 ([`MINIMUM_VERSION`]), because cpal links to functions that are
//! new there, and the loader refuses a program with a missing function. Recording the sound of
//! applications needs macOS 14.6, which is checked at run time.
//!
//! # Signatures
//!
//! macOS remembers a permission together with the signature of the program. An ad-hoc signature is
//! different after every build, so the user is asked again after each one, and old entries in System
//! Settings look right but do nothing. Only a build signed with a certificate keeps them.

#![warn(missing_docs)]
#![deny(unsafe_op_in_unsafe_fn)]

mod permission;
#[cfg(target_os = "macos")]
pub mod tap;

pub use permission::{Access, Permission};

/// The oldest macOS that the application starts on. `packaging/macos` says the same.
pub const MINIMUM_VERSION: &str = "14.2";
