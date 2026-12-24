//! The X11 connection, and errors.

use crate::error::{InputError, Result};
use x11rb::rust_connection::RustConnection;

const SERVICE: &str = "the X server";

/// Connects to `DISPLAY`. Returns the number of the screen too.
pub(crate) fn connect() -> Result<(RustConnection, usize)> {
    x11rb::connect(None).map_err(error)
}

pub(crate) fn error(error: impl std::fmt::Display) -> InputError {
    InputError::service(SERVICE, error)
}
