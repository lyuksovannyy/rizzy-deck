//! The `Run` key of the current user. Not run on this OS yet.

use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows_sys::core::{PCWSTR, w};

const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE: PCWSTR = w!("rizzy-deck");

pub fn enable(executable: &Path) -> io::Result<()> {
    let quote = u16::from(b'"');
    let command: Vec<u16> = std::iter::once(quote)
        .chain(executable.as_os_str().encode_wide())
        .chain([quote, 0])
        .collect();
    let bytes = u32::try_from(command.len() * 2)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the path is too long"))?;
    // SAFETY: the names are NUL-terminated constants, and `command` is NUL-terminated and holds
    // `bytes` bytes that outlive the call.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            KEY,
            VALUE,
            REG_SZ,
            command.as_ptr().cast(),
            bytes,
        )
    })
}

pub fn disable() -> io::Result<()> {
    // SAFETY: the names are NUL-terminated constants.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, VALUE) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        status => check(status),
    }
}

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}
