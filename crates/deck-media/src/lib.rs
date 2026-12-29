//! Files that rizzy-deck shows in its viewer: what they are, which ones are beside them, and their pixels.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`kind`] | What a file is, by its first bytes and its name. The one list of extensions and MIME types |
//! | [`folder`] | The files beside the opened one, in the order a person expects |
//! | [`picture`] | Reading a picture, upright and with limits |
//! | [`levels`] | The pixels of a picture in several sizes, cut into pieces that a graphics card takes |
//! | [`animation`] | The pictures of an animation with their times |
//! | [`drawing`] | Drawing the shapes of an SVG, which gets nothing but its own file |
//! | [`recent`] | The files that were opened last |
//! | [`edit`] | What can be changed about a picture, and drawing it that way |
//! | [`write`] | Making a file of a changed picture, and what the new file says about itself |
//! | [`exif`] | The notes of a camera in a picture, and taking some of them out |
//! | [`doc`], [`store`] | What is kept about files that were edited: changes that are not saved, and versions |
//! | [`names`] | Names for versions and for renamed files |
//! | [`save`] | Putting a finished file beside another one or in its place, and the way back |
//! | [`trash`] | The trash of the system |
//! | [`any_path`] | Paths that need not be Unicode, in a file or a message |
//!
//! Everything blocks, so call it from a worker thread. No log and no error names a file.

// Only `trash::windows` has some.
#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod animation;
pub mod any_path;
pub mod doc;
pub mod drawing;
pub mod edit;
pub mod exif;
pub mod folder;
pub mod kind;
pub mod levels;
pub mod names;
pub mod picture;
pub mod recent;
pub mod save;
pub mod store;
pub mod trash;
pub mod write;

pub use animation::Animation;
pub use any_path::AnyPath;
pub use doc::{ContentId, EditDoc, FileEdit, FileVersion};
pub use edit::PictureEdit;
pub use kind::{FileType, Kind};
pub use levels::{Levels, Turn};
pub use picture::{Opened, PictureError, Source};
pub use recent::{RecentFile, RecentFiles};
pub use store::{EditStore, StoreError};
