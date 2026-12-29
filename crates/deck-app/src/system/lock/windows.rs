//! The lock screen of Windows: the notifications of the session, for a window that nobody sees on a thread of its
//! own. Not run on this OS yet.

use super::{LockError, LockWatch, OnLock};
use deck_core::flume::{self, Sender};
use std::cell::RefCell;
use std::io;
use std::ptr::{null, null_mut};
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MSG, PostMessageW, RegisterClassW, WM_APP, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK,
};

/// Ends the thread.
const WM_END: u32 = WM_APP + 1;

thread_local! {
    static ON_LOCK: RefCell<Option<OnLock>> = const { RefCell::new(None) };
}

struct Watch {
    /// The window, as a number.
    window: usize,
    thread: Option<JoinHandle<()>>,
}

impl LockWatch for Watch {
    fn source(&self) -> &str {
        "the session of Windows"
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: a window that is gone only makes it fail.
        unsafe { PostMessageW(self.window as HWND, WM_END, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn open(on_lock: OnLock) -> Result<Box<dyn LockWatch>, LockError> {
    let failed = |error: io::Error| LockError::Failed(error.to_string());
    let (ready, started) = flume::bounded(1);
    let thread = std::thread::Builder::new()
        .name("screen lock".into())
        .spawn(move || listen(on_lock, &ready))
        .map_err(failed)?;
    let window = started
        .recv()
        .unwrap_or_else(|_| Err(io::Error::other("its thread has ended")))
        .map_err(failed)?;
    Ok(Box::new(Watch {
        window,
        thread: Some(thread),
    }))
}

fn listen(on_lock: OnLock, ready: &Sender<io::Result<usize>>) {
    let class: Vec<u16> = "RizzyDeckScreenLock\0".encode_utf16().collect();
    // SAFETY: the name ends with a zero and outlives both calls. Registering it a second time fails, which
    // changes nothing. The rest may be null.
    let window = unsafe {
        let instance = GetModuleHandleW(null());
        let description = WNDCLASSW {
            lpfnWndProc: Some(on_message),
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
        let _ = ready.send(Err(io::Error::last_os_error()));
        return;
    }
    ON_LOCK.set(Some(on_lock));
    // SAFETY: the window is ours, was made by this thread, and is destroyed once, at the end. `message` is valid
    // for writes, and dispatched right after it was received.
    unsafe {
        if WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) == 0 {
            let _ = ready.send(Err(io::Error::last_os_error()));
        } else {
            let _ = ready.send(Ok(window as usize));
            let mut message = MSG::default();
            while GetMessageW(&raw mut message, null_mut(), 0, 0) > 0 && message.message != WM_END {
                DispatchMessageW(&raw const message);
            }
            WTSUnRegisterSessionNotification(window);
        }
        DestroyWindow(window);
    }
    ON_LOCK.set(None);
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    if (message, first as u32) == (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) {
        ON_LOCK.with_borrow(|on_lock| {
            if let Some(on_lock) = on_lock {
                on_lock();
            }
        });
    }
    // SAFETY: the same arguments.
    unsafe { DefWindowProcW(window, message, first, second) }
}
