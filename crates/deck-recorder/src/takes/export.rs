//! Saving an edited take: every video and sound that is not left out as a file of its own.
//!
//! To be written (package 4): [`save`]. The signatures are final.

use super::edit::Edit;
use super::media::Media;
use super::store::TakeStore;
use super::take::Take;
use crate::encoder::EncoderCatalog;
use crate::error::RecorderError;
use crate::settings::RecorderSettings;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Where the files go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveTo {
    /// Into a new version, with the next number.
    NewVersion,
    /// Over the files of the recording, or of this version. The old ones are gone afterwards. Until all new
    /// files are finished, nothing is touched.
    InPlace {
        /// [`EditsFile::base`](super::EditsFile::base).
        version: Option<u32>,
    },
    /// Somewhere else, without a manifest. One file is saved as `folder/name.ext`; several go into a new
    /// folder `folder/name`. " (2)" is added if there is one already.
    Elsewhere {
        /// The folder the user chose.
        folder: PathBuf,
        /// The name, without an extension.
        name: String,
    },
}

/// Everything about one save. It has copies, so the user can go on editing meanwhile.
#[derive(Debug, Clone)]
pub struct SaveJob {
    /// The files beside the recording.
    pub store: TakeStore,
    /// The recording itself, which `edit` counts from, also when a version is replaced.
    pub take: Arc<Take>,
    /// The changes.
    pub edit: Arc<Edit>,
    /// Where it goes.
    pub to: SaveTo,
}

/// How far a save is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SaveProgress {
    /// From 0 to 1, over all files.
    pub done: f32,
    /// How long it will take still, once that can be said.
    pub left: Option<Duration>,
}

/// What was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The new version, if it is one.
    pub version: Option<u32>,
    /// The files, for showing them in their folder.
    pub files: Vec<PathBuf>,
}

/// How a save ended, if nothing went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveEnd {
    /// Everything is there.
    Saved(Saved),
    /// It was stopped. No file is left of it, and nothing has changed.
    Cancelled,
}

/// Saves. Blocks until it is through; `stop` ends it early, and `progress` hears of it a few times a second.
/// After an error, too, no file is left and nothing has changed.
///
/// With [`SaveTo::InPlace`] the caller closes every [`Player`](super::Player) of the take before, as open files
/// cannot be replaced on Windows.
///
/// To be written by package 4.
pub fn save(
    media: &dyn Media,
    encoders: &EncoderCatalog,
    settings: &RecorderSettings,
    job: &SaveJob,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(SaveProgress),
) -> Result<SaveEnd, RecorderError> {
    let _ = (media, encoders, settings, job, stop, progress);
    Err(RecorderError::NotYet("saving an edited recording"))
}
