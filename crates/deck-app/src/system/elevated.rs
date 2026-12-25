//! Running a program as administrator on Windows. Not run on this OS yet.

use std::path::Path;

/// Registers a COM component for all users with `regsvr32`. Windows asks the user for permission.
/// Blocks until it is done.
pub fn register_component(dll: &Path) -> Result<(), String> {
    // `regsvr32` tells of a failure in a dialog of its own without `/s`; here it is in the result.
    let code = run("regsvr32.exe", &format!("/s \"{}\"", dll.display()))?;
    explain(code)
}

/// What the exit code of `regsvr32` means.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn explain(code: u32) -> Result<(), String> {
    match code {
        0 => Ok(()),
        3 => Err(
            "Windows could not load the file; it may be damaged, so install the program \
                  again"
                .into(),
        ),
        4 => Err("the file is not a camera component; install the program again".into()),
        5 => Err(
            "the component could not write its registration, which needs an administrator".into(),
        ),
        code => Err(format!("regsvr32 ended with code {code}")),
    }
}

#[cfg(windows)]
fn run(program: &str, arguments: &str) -> Result<u32, String> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_CANCELLED, GetLastError, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (verb, program, arguments) = (wide("runas"), wide(program), wide(arguments));
    // The question of Windows comes to the front only for the program in front.
    super::foreground::claim();
    // The shell wants a single-threaded apartment, which the calling thread may not be.
    let work = move || -> Result<u32, String> {
        let failed = |error: u32| {
            if error == ERROR_CANCELLED {
                "the permission of an administrator was not given".to_owned()
            } else {
                std::io::Error::from_raw_os_error(error as i32).to_string()
            }
        };
        // SAFETY: the strings end with a zero and outlive the calls, the structure has its size, and
        // the handle is ours to close. The initialization is balanced on the same thread.
        unsafe {
            let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
            let initialized = CoInitializeEx(std::ptr::null(), flags) >= 0;
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
            info.lpVerb = verb.as_ptr();
            info.lpFile = program.as_ptr();
            info.lpParameters = arguments.as_ptr();
            info.nShow = SW_HIDE;
            let result = if ShellExecuteExW(&mut info) == 0 {
                Err(failed(GetLastError()))
            } else if info.hProcess.is_null() {
                Err("Windows did not say how it went".into())
            } else {
                let mut code = 0;
                let ended = WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0
                    && GetExitCodeProcess(info.hProcess, &mut code) != 0;
                let result = if ended {
                    Ok(code)
                } else {
                    Err(failed(GetLastError()))
                };
                CloseHandle(info.hProcess);
                result
            };
            if initialized {
                CoUninitialize();
            }
            result
        }
    };
    let thread = std::thread::Builder::new().name("administrator".into());
    let thread = thread.spawn(work).map_err(|error| error.to_string())?;
    thread
        .join()
        .unwrap_or_else(|_| Err("it broke off".to_owned()))
}

#[cfg(not(windows))]
fn run(_: &str, _: &str) -> Result<u32, String> {
    Err("components are registered on Windows only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_registration_is_explained() {
        assert_eq!(explain(0), Ok(()));
        assert!(explain(5).unwrap_err().contains("administrator"));
        assert_eq!(explain(9).unwrap_err(), "regsvr32 ended with code 9");
    }
}
