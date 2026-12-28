//! Files that rizzy-deck shows in its viewer: what they are, which ones are beside them, and their pixels.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`kind`] | What a file is, by its first bytes and its name. The one list of extensions and MIME types |
//! | [`folder`] | The files beside the opened one, in the order a person expects |
//! | [`picture`] | Reading a picture, upright and with limits |
//! | [`levels`] | The pixels of a picture in several sizes, cut into pieces that a graphics card takes |
//! | [`animation`] | The pictures of an animation with their times |
//!
//! Everything blocks, so call it from a worker thread. Nothing is logged, and no error names a file.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod animation;
pub mod folder;
pub mod kind;
pub mod levels;
pub mod picture;

pub use animation::Animation;
pub use kind::{FileType, Kind};
pub use levels::{Levels, Turn};
pub use picture::{Opened, PictureError, Source};
