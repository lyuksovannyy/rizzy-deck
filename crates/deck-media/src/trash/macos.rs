//! The trash of the Finder. Not run on this OS yet.
//!
//! The system puts the file into the trash of its drive and says where that is. The file is taken out by moving it, as
//! there is no call for that; macOS may refuse it to a program that the user has not allowed to look into the trash,
//! and then the file stays there.

use super::{Trash, TrashError, Trashed};
use objc2_foundation::{NSFeatureUnsupportedError, NSFileManager, NSFileNoSuchFileError, NSURL};
use std::io;
use std::path::Path;

pub struct Finder;

impl Trash for Finder {
    fn put(&self, file: &Path) -> Result<Trashed, TrashError> {
        let original = std::path::absolute(file)?;
        // Not what a link leads to.
        original
            .symlink_metadata()
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => TrashError::Gone,
                _ => TrashError::Io(error),
            })?;
        let url = NSURL::from_file_path(&original)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut now = None;
        let manager = NSFileManager::defaultManager();
        let moved = manager.trashItemAtURL_resultingItemURL_error(&url, Some(&mut now));
        moved.map_err(|error| match error.code() {
            code if code == NSFeatureUnsupportedError => TrashError::NoTrash,
            code if code == NSFileNoSuchFileError => TrashError::Gone,
            // The words of the system may name the file.
            code => io::Error::other(format!("macOS refused it with the number {code}")).into(),
        })?;
        let now = now.and_then(|url| url.to_file_path());
        let now = now.ok_or_else(|| io::Error::other("macOS does not say where the file is"))?;
        Ok(Trashed {
            original,
            file: now,
            note: None,
        })
    }
}
