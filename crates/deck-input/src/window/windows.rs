//! The focused window on Windows. Not run on Windows yet; it compiles for it.
//!
//! Store apps live in a window of `ApplicationFrameHost.exe`. The process that is reported is the
//! one of the window inside, which is the app.

use super::{FocusedWindow, Publisher, WindowEvents, WindowWatcher, events};
use crate::error::{InputError, Result};
use std::cell::RefCell;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, TRUE};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND,
    EnumChildWindows, GetClassNameW, GetForegroundWindow, GetMessageW, GetWindowTextW,
    GetWindowThreadProcessId, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    WINEVENT_OUTOFCONTEXT, WM_QUIT,
};
use windows_sys::core::BOOL;

/// The process that hosts the windows of store apps.
const FRAME_HOST: &str = "applicationframehost.exe";

/// Watches the foreground window.
pub(super) struct Win32Watcher;

impl WindowWatcher for Win32Watcher {
    fn backend(&self) -> &'static str {
        "win32"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        Ok(foreground())
    }

    fn watch(&self) -> Result<WindowEvents> {
        let (ready_tx, ready_rx) = flume::bounded::<Result<u32>>(1);
        let (stop_tx, stop_rx) = flume::bounded::<()>(0);
        let (thread_tx, thread_rx) = flume::bounded::<u32>(1);
        let (publisher, events) = events(move || {
            drop(stop_tx);
            if let Ok(thread) = thread_rx.recv() {
                // SAFETY: no pointers. If the thread is gone, the call fails, which is fine.
                unsafe { PostThreadMessageW(thread, WM_QUIT, 0, 0) };
            }
        });
        std::thread::Builder::new()
            .name("deck-window-watcher".into())
            .spawn(move || run(publisher, &ready_tx, &stop_rx))
            .map_err(|error| InputError::os("starting the window watcher", error))?;
        let thread = ready_rx
            .recv()
            .map_err(|_| InputError::service("Windows", "the window watcher ended"))??;
        // The channel has room for it and `events` holds the receiver.
        let _ = thread_tx.send(thread);
        Ok(events)
    }
}

thread_local! {
    /// The callback of a WinEvent hook gets no pointer of ours, but runs on the thread that set it.
    static PUBLISHER: RefCell<Option<Publisher>> = const { RefCell::new(None) };
}

fn publish() {
    PUBLISHER.with_borrow_mut(|publisher| {
        if let Some(publisher) = publisher {
            publisher.publish(foreground());
        }
    });
}

/// Hooks the events and handles messages until `WM_QUIT`.
fn run(publisher: Publisher, ready: &flume::Sender<Result<u32>>, stopped: &flume::Receiver<()>) {
    let mut message = MSG::default();
    // SAFETY: `message` is valid for writes. This makes the message queue of the thread, so that
    // `PostThreadMessageW` works from now on.
    unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    let hook = |event| {
        // SAFETY: the callback is a function that lives forever, and it runs on this thread only,
        // while it waits for messages.
        unsafe {
            SetWinEventHook(
                event,
                event,
                std::ptr::null_mut(),
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        }
    };
    let hooks = [EVENT_SYSTEM_FOREGROUND, EVENT_OBJECT_NAMECHANGE].map(hook);
    if hooks.iter().any(|hook| hook.is_null()) {
        unhook(hooks);
        let error = std::io::Error::last_os_error();
        let _ = ready.send(Err(InputError::os("hooking window events", error)));
        return;
    }
    PUBLISHER.set(Some(publisher));
    publish();
    // SAFETY: no arguments.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    // SAFETY: `message` is valid for writes. The result is 0 for WM_QUIT and -1 for errors.
    while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
        // SAFETY: the message was just filled in.
        unsafe { DispatchMessageW(&message) };
        if stopped.is_disconnected() {
            break;
        }
    }
    unhook(hooks);
    PUBLISHER.set(None);
}

fn unhook(hooks: [HWINEVENTHOOK; 2]) {
    for hook in hooks.into_iter().filter(|hook| !hook.is_null()) {
        // SAFETY: the handle comes from `SetWinEventHook` on this thread and is not used again.
        unsafe { UnhookWinEvent(hook) };
    }
}

unsafe extern "system" fn on_event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_OBJECT_NAMECHANGE {
        // Every button and list item reports its name. Only the foreground window's title counts.
        // SAFETY: no arguments.
        let focused = unsafe { GetForegroundWindow() };
        if object != OBJID_WINDOW || child != CHILDID_SELF as i32 || window != focused {
            return;
        }
    }
    publish();
}

fn foreground() -> Option<FocusedWindow> {
    // SAFETY: no arguments. It is null while the focus moves.
    let window = unsafe { GetForegroundWindow() };
    if window.is_null() {
        return None;
    }
    let mut pid = process_id(window)?;
    let mut executable = image_name(pid);
    if file_name(&executable).is_some_and(|name| name.to_lowercase() == FRAME_HOST)
        && let Some(app) = store_app(window, pid)
    {
        pid = app;
        executable = image_name(pid);
    }
    Some(FocusedWindow {
        // SAFETY: the function writes at most as many units as the buffer has.
        app_id: read_text(|buffer, length| unsafe { GetClassNameW(window, buffer, length) }),
        // SAFETY: the same.
        title: read_text(|buffer, length| unsafe { GetWindowTextW(window, buffer, length) }),
        pid: Some(pid),
        process: file_name(&executable),
        executable,
    })
}

fn process_id(window: HWND) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: `pid` is valid for writes; a window that is gone leaves it alone.
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    (pid != 0).then_some(pid)
}

fn read_text(read: impl Fn(*mut u16, i32) -> i32) -> String {
    let mut buffer = [0u16; 1024];
    let length = read(buffer.as_mut_ptr(), buffer.len() as i32);
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

fn file_name(path: &Option<PathBuf>) -> Option<String> {
    Some(path.as_ref()?.file_name()?.to_string_lossy().into_owned())
}

/// The program of a process. Works for programs of an administrator too.
fn image_name(pid: u32) -> Option<PathBuf> {
    // SAFETY: no pointers. The result is null if it is refused.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    // Paths can be longer than MAX_PATH.
    let mut buffer = vec![0u16; 32 * 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer has `length` units, and the handle is open.
    let done = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        )
    };
    // SAFETY: the handle was opened above and is not used again.
    unsafe { CloseHandle(process) };
    (done != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize])))
}

/// The process of the store app inside a frame window.
fn store_app(frame: HWND, frame_pid: u32) -> Option<u32> {
    struct Search {
        frame_pid: u32,
        found: Option<u32>,
    }
    unsafe extern "system" fn visit(child: HWND, search: LPARAM) -> BOOL {
        // SAFETY: it is the pointer to `search` below, which outlives the enumeration.
        let search = unsafe { &mut *(search as *mut Search) };
        match process_id(child) {
            Some(pid) if pid != search.frame_pid => {
                search.found = Some(pid);
                0
            }
            _ => TRUE,
        }
    }
    let mut search = Search {
        frame_pid,
        found: None,
    };
    // SAFETY: `search` lives longer than the call, which runs the callback on this thread.
    unsafe { EnumChildWindows(frame, Some(visit), &raw mut search as LPARAM) };
    search.found
}
