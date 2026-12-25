//! COM registrations.

use std::path::PathBuf;
#[cfg(feature = "camera-source")]
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::Foundation::ERROR_SUCCESS;
#[cfg(feature = "camera-source")]
use windows::Win32::System::Registry::{
    HKEY, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW,
    RegSetValueExW,
};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};
use windows::core::{HSTRING, PCWSTR};
#[cfg(feature = "camera-source")]
use windows::core::{Result, w};

fn class_key(clsid: &str) -> String {
    format!("SOFTWARE\\Classes\\CLSID\\{clsid}")
}

/// The DLL of a class that is registered for all users, for 64-bit or else for 32-bit programs.
pub(super) fn registered_dll(clsid: &str) -> Option<PathBuf> {
    let key = HSTRING::from(format!("{}\\InprocServer32", class_key(clsid)));
    [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY]
        .into_iter()
        .find_map(|view| {
            let mut path = [0u16; 1024];
            let mut size = size_of_val(&path) as u32;
            // SAFETY: the buffer has `size` bytes, and the strings are valid for the call.
            let result = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    &key,
                    PCWSTR::null(),
                    RRF_RT_REG_SZ | view,
                    None,
                    Some(path.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            };
            if result != ERROR_SUCCESS {
                return None;
            }
            // The size counts the zero at the end.
            let len = (size as usize / 2).saturating_sub(1).min(path.len());
            Some(PathBuf::from(String::from_utf16_lossy(&path[..len])))
        })
}

#[cfg(feature = "camera-source")]
/// Registers an in-process class for all users. Needs administrator rights.
pub(super) fn register(clsid: &str, name: &str, dll: &HSTRING) -> Result<()> {
    set(&class_key(clsid), PCWSTR::null(), &name.into())?;
    let server = format!("{}\\InprocServer32", class_key(clsid));
    set(&server, PCWSTR::null(), dll)?;
    set(&server, w!("ThreadingModel"), &"Both".into())
}

#[cfg(feature = "camera-source")]
fn set(key: &str, name: PCWSTR, value: &HSTRING) -> Result<()> {
    let bytes: Vec<u8> = value
        .iter()
        .chain(&[0])
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let mut handle = HKEY::default();
    // SAFETY: all strings are valid for the calls, and the key is closed.
    unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(key),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut handle,
            None,
        )
        .ok()?;
        let result = RegSetValueExW(handle, name, None, REG_SZ, Some(&bytes));
        let _ = RegCloseKey(handle);
        result.ok()
    }
}

#[cfg(feature = "camera-source")]
/// Removes the registration of a class. It is fine if there is none.
pub(super) fn unregister(clsid: &str) -> Result<()> {
    // SAFETY: the string is valid for the call.
    let result = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(class_key(clsid))) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    result.ok()
}
