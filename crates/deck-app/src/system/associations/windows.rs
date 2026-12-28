//! The registration that the installer or `scripts/setup.ps1` wrote. Since Windows 8 a program cannot make itself the
//! default. Not run on this OS yet.
//!
//! Windows 11 opens the page of the program with the address; Windows 10 shows the page for all of them.

use super::{AssociationError, Group, Standing};
use std::ptr;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows_sys::core::w;

pub fn look() -> Standing {
    // The name in the registry, escaped for an address.
    let page =
        |scope: &str| Standing::InSettings(format!("ms-settings:defaultapps?{scope}=Rizzy%20Deck"));
    if is_registered(HKEY_CURRENT_USER) {
        page("registeredAppUser")
    } else if is_registered(HKEY_LOCAL_MACHINE) {
        page("registeredAppMachine")
    } else {
        Standing::ByHand(
            "Windows does not know this copy of Rizzy Deck. The installer registers it, and so does \
             scripts\\setup.ps1. Until then, choose \u{201c}Open with\u{201d} and \u{201c}Choose another \
             app\u{201d} on a file."
                .into(),
        )
    }
}

fn is_registered(root: HKEY) -> bool {
    // SAFETY: the names are NUL-terminated constants, and without a buffer only the presence of the value is
    // asked for.
    let status = unsafe {
        RegGetValueW(
            root,
            w!(r"Software\RegisteredApplications"),
            w!("Rizzy Deck"),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    status == ERROR_SUCCESS
}

pub fn make_default(_: &[Group]) -> Result<(), AssociationError> {
    Err(AssociationError::Unsupported)
}
