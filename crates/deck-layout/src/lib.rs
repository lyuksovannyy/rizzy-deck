//! Which keyboard layout a text was typed in, and what the same keys give in another one:
//! `ghbdtn` on a US layout is `привет` on a Russian one.
//!
//! It knows nothing about the system: `deck-input::layouts` reads the [`Layout`]s and switches them.
//!
//! - [`choose`] is for a text whose keys are not known, such as a selection.
//! - [`choose_typed`] is for keys that were recorded, with the layout they were typed in.
//!
//! # Privacy
//!
//! The text can be a password. No type here prints it: `Debug` of [`Candidate`] and [`Verdict`] has
//! lengths and layouts only. Nothing is logged, saved or learned.
//!
//! # Status
//!
//! The types are final. The choice is a placeholder without language data: [`choose`] converts key
//! by key and is never sure, and [`choose_typed`] always takes the last word.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod choose;
mod language;
mod table;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use choose::{Candidate, Context, TypedChoice, Verdict, choose, choose_typed};
pub use language::Language;
pub use table::{Kind, Layout, LayoutId, Level, Out, Table};
