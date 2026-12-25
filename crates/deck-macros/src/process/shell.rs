//! Opening through the Windows shell what is not a program. Not run on this OS yet.
#![allow(unsafe_code)]

use super::{Exit, RunningProgram};
use crate::host::ActionError;
use deck_core::executables::join_arguments;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION, ERROR_PATH_NOT_FOUND, GetLastError, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Opens a file, or a program the shell knows by this name.
pub fn open(target: &str, args: &[String]) -> Result<Box<dyn RunningProgram>, ActionError> {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (file, arguments) = (wide(target), wide(&join_arguments(args)));
    // Extensions of the shell need a single-threaded apartment, which is a matter of the thread.
    let thread = std::thread::Builder::new().name("macro-shell".into());
    let thread = thread.spawn(move || execute(&file, &arguments));
    let opened = thread
        .map_err(ActionError::failed)?
        .join()
        .map_err(|_| ActionError::Failed(format!("opening {target:?} broke off")))?;
    match opened {
        Ok(process) => Ok(Box::new(Opened(process))),
        Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => Err(ActionError::Failed(format!(
            "there is no program {target:?}"
        ))),
        Err(ERROR_NO_ASSOCIATION) => Err(ActionError::Failed(format!(
            "no program is set to open {target:?}"
        ))),
        Err(error) => Err(ActionError::Failed(format!(
            "{target:?} did not open: {}",
            std::io::Error::from_raw_os_error(error as i32)
        ))),
    }
}

/// The process that it started, if any, or the error of the system. Both texts end with a zero.
fn execute(file: &[u16], arguments: &[u16]) -> Result<Option<OwnedHandle>, u32> {
    // SAFETY: the texts end with a zero and live through the call, the structure has its size, and
    // a process handle returned is ours. The initialization is balanced on the same thread.
    unsafe {
        let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
        let initialized = CoInitializeEx(std::ptr::null(), flags) >= 0;
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        // Errors go to the macro and not into a dialog.
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpFile = file.as_ptr();
        info.lpParameters = arguments.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        let result = if ShellExecuteExW(&mut info) == 0 {
            Err(GetLastError())
        } else if info.hProcess.is_null() {
            Ok(None)
        } else {
            Ok(Some(OwnedHandle::from_raw_handle(info.hProcess)))
        };
        if initialized {
            CoUninitialize();
        }
        result
    }
}

/// `None` when a program that was running took it over.
struct Opened(Option<OwnedHandle>);

impl RunningProgram for Opened {
    fn try_wait(&mut self) -> Result<Option<Exit>, ActionError> {
        let Some(process) = &self.0 else {
            return Ok(Some(Exit { code: Some(0) }));
        };
        let mut code = 0;
        // SAFETY: the handle is open, and `code` is a valid place for the result.
        let read = unsafe {
            match WaitForSingleObject(process.as_raw_handle(), 0) {
                WAIT_TIMEOUT => return Ok(None),
                WAIT_OBJECT_0 => GetExitCodeProcess(process.as_raw_handle(), &mut code) != 0,
                _ => false,
            }
        };
        if !read {
            return Err(ActionError::failed(std::io::Error::last_os_error()));
        }
        Ok(Some(Exit {
            code: Some(code as i32),
        }))
    }
}
