//! A window that nobody sees, for messages of Windows. Not run on this OS yet.

use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, RegisterClassW, WNDCLASSW, WNDPROC,
};

/// It belongs to the thread that made it, and has to be dropped there.
pub(crate) struct MessageWindow(HWND);

impl MessageWindow {
    /// `class` is a name of its own for each `procedure`.
    pub(crate) fn new(class: &str, procedure: WNDPROC) -> io::Result<Self> {
        let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends with a zero and outlives both calls. Registering it a second time fails,
        // which changes nothing. The rest may be null.
        let window = unsafe {
            let instance = GetModuleHandleW(null());
            let description = WNDCLASSW {
                lpfnWndProc: procedure,
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..WNDCLASSW::default()
            };
            RegisterClassW(&raw const description);
            CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                instance,
                null(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(window))
    }

    pub(crate) fn handle(&self) -> HWND {
        self.0
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        // SAFETY: ours, made by this thread, and destroyed once.
        unsafe { DestroyWindow(self.0) };
    }
}
