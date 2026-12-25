//! Free space, on the disk and in memory.

use crate::error::RecorderError;
use std::path::Path;
use sysinfo::{MemoryRefreshKind, RefreshKind, System};

/// Free bytes for this user on the disk of `path`, or of the closest folder above that exists.
pub(crate) fn free(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|folder| folder.exists())?;
    fs4::available_space(existing)
        .inspect_err(|error| log::warn!("free space of {}: {error}", existing.display()))
        .ok()
}

/// Fails if less than `needed` bytes are free. A disk that does not tell counts as large enough.
pub(crate) fn require(path: &Path, needed: u64) -> Result<(), RecorderError> {
    match free(path) {
        Some(free) if free < needed => Err(RecorderError::LowDiskSpace {
            path: path.to_owned(),
            free,
            needed,
        }),
        _ => Ok(()),
    }
}

/// The most bytes a replay buffer may keep in memory: a quarter of what this computer has.
pub(crate) fn memory_for_replay() -> u64 {
    let what = RefreshKind::new().with_memory(MemoryRefreshKind::new().with_ram());
    let total = System::new_with_specifics(what).total_memory();
    // Zero if it is not known.
    let total = if total == 0 { 4 << 30 } else { total };
    (total / 4).max(256 << 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_the_closest_folder() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("a").join("b");
        assert!(free(&missing).unwrap() > 0);
        assert!(require(&missing, 1).is_ok());
        let error = require(&missing, u64::MAX).unwrap_err();
        assert!(matches!(error, RecorderError::LowDiskSpace { .. }));
    }
}
