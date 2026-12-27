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
//! Texts are kept in memory that is overwritten afterwards, except for the [`Candidate`]s, which are
//! the answer.
//!
//! # How it decides
//!
//! A text is read as if it had been typed in each layout, and what the same keys give in each other one
//! is compared with it. How likely both are comes from the frequency of words and of groups of three
//! letters in each language, counted from the sentences of Tatoeba (`data/generate.py`).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod choose;
mod convert;
mod cycle;
mod data;
mod language;
mod languages;
#[cfg(test)]
mod measure;
mod model;
mod table;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod typed;

pub use choose::{Candidate, Context, Look, Verdict, choose};
pub use cycle::Cycle;
pub use language::Language;
pub use languages::{XkbLayout, add_locales};
pub use table::{Kind, Layout, LayoutId, Level, Out, Table};
pub use typed::{TypedChoice, TypedKey, choose_typed};
