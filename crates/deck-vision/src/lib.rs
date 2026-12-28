//! Reads text and codes from pictures, on this machine. No picture, text or code leaves it. The only thing
//! that uses the network is [`ocr::TextReader::download`], which gets the data for a language.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`picture`] | A picture to read: from a frame or an image file, with limits, and parts of it |
//! | [`selection`] | What part of a picture somebody drew a rectangle over |
//! | [`codes`] | QR codes and barcodes, with nothing to install |
//! | [`payload`] | What is in a code: a link, a password, a contact, a place, text and more |
//! | [`language`] | The languages, by tag and by the names the engines have for them |
//! | [`ocr`] | Text, with what Windows and macOS have for it, and with Tesseract |
//!
//! Everything blocks, so call it from a worker thread. [`Cancel`] ends a call early.
//!
//! What was read is private: no type here shows it in its `Debug`, no error quotes it, and nothing
//! is logged.

// Only `ocr::macos` has some.
#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod codes;
pub mod language;
pub mod ocr;
pub mod payload;
pub mod picture;
pub mod selection;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Ends a reading that is still going on. Clones belong to the same reading.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    /// One that was not used yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ends the reading, which then fails with its `Cancelled` error.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Whether [`Self::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// A part of a picture, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Area {
    /// Distance from the left edge.
    pub x: u32,
    /// Distance from the upper edge.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl Area {
    /// The smallest area with both in it.
    pub fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}
