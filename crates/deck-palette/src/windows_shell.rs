//! The Windows shell API: opening things and listing `shell:AppsFolder`. Not run on this OS yet.
#![allow(unsafe_code)]

use crate::open::OpenError;
use std::ffi::OsStr;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT,
    SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, Result, w};

/// Runs `job` on a thread of its own in a single-threaded COM apartment, as shell extensions need,
/// whatever the calling thread uses.
fn in_apartment<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let thread = std::thread::Builder::new().name("palette-shell".into());
    let thread = thread.spawn(move || {
        // SAFETY: the reserved pointer is null, and a successful call is balanced below on the same
        // thread, after `job` has dropped its COM objects.
        let initialized =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let result = job();
        if initialized.is_ok() {
            // SAFETY: balances the successful `CoInitializeEx` above.
            unsafe { CoUninitialize() };
        }
        result
    });
    thread.ok()?.join().ok()
}

/// Opens a file, an address or a `shell:` path as Explorer would.
pub fn execute(target: &OsStr) -> std::result::Result<(), OpenError> {
    let refused = |reason: String| OpenError::Refused {
        target: target.to_string_lossy().into_owned(),
        reason,
    };
    let file = HSTRING::from(target);
    let code = in_apartment(move || {
        // SAFETY: the strings are null-terminated and live through the call; the others may be null.
        let instance = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        instance.0 as isize
    });
    match code {
        // Documented as success; the lower values are errors.
        Some(code) if code > 32 => Ok(()),
        Some(2 | 3) => Err(refused("it does not exist".into())),
        Some(5) => Err(refused("access is denied".into())),
        Some(31) => Err(refused("no application is associated with it".into())),
        Some(code) => Err(refused(format!("the shell reported error {code}"))),
        None => Err(refused("the shell thread could not run".into())),
    }
}

/// An entry of `shell:AppsFolder`: what the Start Menu can launch, packaged apps included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellApp {
    /// The name shown.
    pub name: String,
    /// The application user model id. That of a packaged app contains "!".
    pub aumid: String,
}

/// Lists `shell:AppsFolder`.
pub fn apps_folder() -> Vec<ShellApp> {
    in_apartment(|| {
        list_apps_folder().unwrap_or_else(|error| {
            log::warn!("cannot list the packaged apps: {error}");
            Vec::new()
        })
    })
    .unwrap_or_default()
}

fn list_apps_folder() -> Result<Vec<ShellApp>> {
    // SAFETY: COM is initialized on this thread by `in_apartment`; the ids are valid for the calls,
    // and the interfaces are released when dropped.
    let items: IEnumShellItems = unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        folder.BindToHandler(None, &BHID_EnumItems)?
    };
    let mut apps = Vec::new();
    loop {
        let mut next = [None];
        // SAFETY: `next` is a valid array of one; the count is optional for one item.
        unsafe { items.Next(&mut next, None)? };
        let [Some(item)] = next else { break };
        if let (Ok(name), Ok(aumid)) = (
            display_name(&item, SIGDN_NORMALDISPLAY),
            display_name(&item, SIGDN_PARENTRELATIVEPARSING),
        ) {
            apps.push(ShellApp { name, aumid });
        }
    }
    Ok(apps)
}

fn display_name(item: &IShellItem, form: SIGDN) -> Result<String> {
    // SAFETY: on success the shell returns a null-terminated string that the caller frees with
    // `CoTaskMemFree`; it is copied before that.
    unsafe {
        let name = item.GetDisplayName(form)?;
        let text = String::from_utf16_lossy(name.as_wide());
        CoTaskMemFree(Some(name.0 as *const _));
        Ok(text)
    }
}
