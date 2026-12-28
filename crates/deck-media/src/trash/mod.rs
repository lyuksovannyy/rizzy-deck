//! The trash of the system, with a way back.
//!
//! | System | How | State |
//! |---|---|---|
//! | Linux | The [specification] of freedesktop.org: the trash in the folder of the user, or the one of the drive | tested |
//! | Windows | `IFileOperation`, which says where the file went | not run on this OS yet |
//! | macOS | `trashItemAtURL`, which says it as well | not run on this OS yet |
//!
//! Nothing here deletes a file. Where a drive has no trash, that is an [error](TrashError::NoTrash), and the user is
//! asked.
//!
//! [specification]: https://specifications.freedesktop.org/trash/1.0/

#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(all(unix, not(target_os = "macos")))]
pub use linux::FolderTrash;

use deck_core::fs::{place_new, sync_folder};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Why something did not get into the trash, or not out of it. The file is where it was.
#[derive(Debug, thiserror::Error)]
pub enum TrashError {
    /// The drive has no trash, or none that the user may write to.
    #[error("this drive has no trash")]
    NoTrash,
    /// The file to put there is not there.
    #[error("the file is not there any more")]
    Gone,
    /// Another file has the name now.
    #[error("another file has this name now")]
    NameTaken,
    /// It was taken out of the trash, or the trash was emptied.
    #[error("the file is not in the trash any more")]
    NotInTrash,
    /// Something else.
    #[error("the trash cannot be used: {0}")]
    Io(io::Error),
}

impl From<io::Error> for TrashError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A file in the trash.
#[derive(Clone, PartialEq, Eq)]
pub struct Trashed {
    /// Where it was.
    pub original: PathBuf,
    /// Where it is now.
    pub file: PathBuf,
    /// What the system wrote down about it, if that is a file of its own.
    pub note: Option<PathBuf>,
}

impl fmt::Debug for Trashed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Trashed(..)")
    }
}

impl Trashed {
    /// Puts the file back where it was. Fails if there is another one now.
    pub fn restore(&self) -> Result<(), TrashError> {
        self.check()?;
        place_new(&self.file, &self.original).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => TrashError::NameTaken,
            _ => TrashError::Io(error),
        })?;
        self.forget_note();
        Ok(())
    }

    /// Puts the file back in place of the one that is there now, which is gone then.
    pub fn restore_over(&self) -> Result<(), TrashError> {
        self.check()?;
        std::fs::rename(&self.file, &self.original)?;
        if let Some(folder) = self.original.parent() {
            sync_folder(folder);
        }
        self.forget_note();
        Ok(())
    }

    fn check(&self) -> Result<(), TrashError> {
        match self.file.symlink_metadata() {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(TrashError::NotInTrash),
            Err(error) => Err(error.into()),
        }
    }

    /// The file is back, so nothing about it is in the trash.
    fn forget_note(&self) {
        if let Some(note) = &self.note
            && let Err(error) = std::fs::remove_file(note)
        {
            log::debug!("a note in the trash stays: {error}");
        }
    }
}

/// Where files go that the user does not want any more. Everything blocks.
pub trait Trash: Send + Sync {
    /// Moves a file into the trash. Its name is free then. A link goes itself, and not what it leads to.
    fn put(&self, file: &Path) -> Result<Trashed, TrashError>;

    /// Has a file in the trash that is about to be replaced. It stays in its place as well where the system allows
    /// that, so that there is never nothing with its name. Look whether it did.
    fn keep(&self, file: &Path) -> Result<Trashed, TrashError> {
        self.put(file)
    }
}

/// The trash of this system. `data_home` is the folder for data of the applications of the user, for Linux.
pub fn system(data_home: Option<PathBuf>) -> Arc<dyn Trash> {
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(data_home) = data_home {
        return Arc::new(FolderTrash::new(data_home.join("Trash")));
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    drop(data_home);
    #[cfg(target_os = "macos")]
    return Arc::new(macos::Finder);
    #[cfg(windows)]
    return Arc::new(windows::RecycleBin);
    #[cfg(not(any(target_os = "macos", windows)))]
    Arc::new(NoTrash)
}

/// For a system without one. Nothing gets into it.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoTrash;

impl Trash for NoTrash {
    fn put(&self, _: &Path) -> Result<Trashed, TrashError> {
        Err(TrashError::NoTrash)
    }
}
