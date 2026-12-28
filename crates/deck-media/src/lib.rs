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
//! | [`any_path`] | Paths that need not be Unicode, in a file or a message |
//!
//! Everything blocks, so call it from a worker thread. Nothing is logged, and no error names a file.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod animation;
pub mod any_path;
pub mod drawing;
pub mod folder;
pub mod kind;
pub mod levels;
pub mod picture;
pub mod recent;

pub use animation::Animation;
pub use any_path::AnyPath;
pub use kind::{FileType, Kind};
pub use levels::{Levels, Turn};
pub use picture::{Opened, PictureError, Source};
pub use recent::{RecentFile, RecentFiles};
