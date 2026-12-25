//! Starting at login, for the setting `general.launch_at_login`.
//!
//! - **Linux**: a desktop file in the XDG autostart directory.
//! - **Windows**: a value under the user's `Run` registry key. Not run on this OS yet.
//! - **macOS**: a launch agent of the user. Not run on this OS yet.

use std::io;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

/// The identifier of the application on macOS, also in `packaging/macos`.
#[cfg(any(target_os = "macos", test))]
pub(super) const ID: &str = "dev.rizzy.deck";

/// Why starting at login could not be changed.
#[derive(Debug, thiserror::Error)]
#[error("starting at login could not be {}: {source}", if *enable { "turned on" } else { "turned off" })]
pub struct AutostartError {
    enable: bool,
    source: io::Error,
}

/// Makes the system start this executable at login, or stops it from doing so. Writes only what is
/// not already as wanted.
pub fn set_enabled(enable: bool) -> Result<(), AutostartError> {
    let result = if enable {
        executable().and_then(|path| platform::enable(&path))
    } else {
        platform::disable()
    };
    result.map_err(|source| AutostartError { enable, source })
}

/// The file to start: for an AppImage the image itself, because its contents are mounted at a path
/// that is different every time.
fn executable() -> io::Result<PathBuf> {
    match std::env::var_os("APPIMAGE").filter(|_| cfg!(target_os = "linux")) {
        Some(image) => Ok(image.into()),
        None => std::env::current_exe(),
    }
}

/// Writes `contents` unless the file already has them.
#[cfg(unix)]
fn write_if_changed(path: &std::path::Path, contents: &str) -> io::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == contents) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    deck_core::fs::write_atomic(path, contents).map_err(io::Error::other)
}

/// Removes the file if it exists.
#[cfg(unix)]
fn remove(path: &std::path::Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
