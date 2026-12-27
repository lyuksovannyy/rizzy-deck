//! The focused window on Windows. Not run on Windows yet; it compiles for it.
//!
//! Store apps live in a window of `ApplicationFrameHost.exe`. The process that is reported is the
//! one of the window inside, which is the app.

use super::{FocusedWindow, Publisher, WindowEvents, WindowWatcher, watch_thread};
use crate::error::{InputError, Result};
use std::cell::RefCell;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, TRUE};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND,
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
    GetForegroundWindow, GetMessageW, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, InternalGetWindowText, IsWindowVisible, KillTimer, MSG, OBJID_WINDOW,
    PM_NOREMOVE, PeekMessageW, PostQuitMessage, PostThreadMessageW, SetTimer,
    WINEVENT_OUTOFCONTEXT, WM_QUIT, WM_TIMER, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows_sys::core::BOOL;

/// The process that hosts the windows of store apps.
const FRAME_HOST: &str = "applicationframehost.exe";

/// The classes of the windows of Explorer that show the desktop.
const DESKTOP: [&str; 2] = ["Progman", "WorkerW"];

/// How often to look whether the foreground window has become full screen, in milliseconds. The event
/// for a new size also comes with every step of the pointer and the text cursor of any program.
const LOOK_AGAIN: u32 = 1000;

/// Watches the foreground window.
pub(super) struct Win32Watcher;

impl WindowWatcher for Win32Watcher {
    fn backend(&self) -> &'static str {
        "win32"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        Ok(foreground())
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        let windows = top_windows()?.into_iter().filter(|w| is_on_taskbar(*w));
        Ok(windows
            .filter_map(describe)
            // A store app that sleeps leaves its empty frame, which is not an application.
            .filter(|window| {
                let process = window.process.as_deref().unwrap_or_default();
                !window.title.is_empty() && !process.eq_ignore_ascii_case(FRAME_HOST)
            })
            .collect())
    }

    fn watch(&self) -> Result<WindowEvents> {
        watch_thread(run, |thread| {
            // SAFETY: no pointers. If the thread is gone, the call fails, which is fine.
            unsafe { PostThreadMessageW(thread, WM_QUIT, 0, 0) };
        })
    }
}

thread_local! {
    /// The callback of a WinEvent hook gets no pointer of ours, but runs on the thread that set it.
    static PUBLISHER: RefCell<Option<Publisher>> = const { RefCell::new(None) };
}

fn publish() {
    let window = foreground();
    let listening = PUBLISHER.with_borrow_mut(|publisher| match publisher {
        Some(publisher) => publisher.publish(window),
        None => true,
    });
    if !listening {
        // SAFETY: no pointers. It ends the message loop of this thread.
        unsafe { PostQuitMessage(0) };
    }
}

/// Hooks the events and handles messages until `WM_QUIT`.
fn run(publisher: Publisher, ready: flume::Sender<Result<u32>>) {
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
        // Before `unhook`, which may set another error.
        let error = std::io::Error::last_os_error();
        unhook(hooks);
        let _ = ready.send(Err(InputError::os("hooking window events", error)));
        return;
    }
    PUBLISHER.set(Some(publisher));
    // First of all let `watch` return: its caller may be the UI thread, which other windows of this
    // process need to answer messages.
    // SAFETY: no arguments.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    publish();
    // SAFETY: no window and no callback: it only sends WM_TIMER to this thread. Without the timer, a
    // window that becomes full screen is noticed with the next event.
    let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, LOOK_AGAIN, None) };
    // SAFETY: `message` is valid for writes. The result is 0 for WM_QUIT and -1 for errors.
    while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
        if message.message == WM_TIMER {
            publish();
        }
        // SAFETY: the message was just filled in.
        unsafe { DispatchMessageW(&message) };
    }
    if timer != 0 {
        // SAFETY: the timer was made above on this thread.
        unsafe { KillTimer(std::ptr::null_mut(), timer) };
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
    let described = describe(window)?;
    let fullscreen = is_fullscreen(window, &described.app_id);
    Some(FocusedWindow {
        fullscreen,
        ..described
    })
}

/// Whether the foreground window has the whole display. `None` if it is gone.
fn is_fullscreen(window: HWND, class: &str) -> Option<bool> {
    let mut state = 0;
    // SAFETY: `state` is valid for writes. A program that has the display for itself is the one in
    // front, as it loses the display with the keyboard.
    let asked = unsafe { SHQueryUserNotificationState(&mut state) };
    if asked >= 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN {
        return Some(true);
    }
    let mut area = RECT::default();
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    // SAFETY: both pointers are valid for writes, and `cbSize` has the size of the structure.
    let found = unsafe {
        GetWindowRect(window, &mut area) != 0
            && GetMonitorInfoW(
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            ) != 0
    };
    // SAFETY: no pointers.
    let style = unsafe { GetWindowLongW(window, GWL_STYLE) } as u32;
    found.then(|| {
        style & WS_CAPTION != WS_CAPTION
            && !DESKTOP.contains(&class)
            && covers(&area, &monitor.rcMonitor)
    })
}

fn covers(window: &RECT, display: &RECT) -> bool {
    window.left <= display.left
        && window.top <= display.top
        && window.right >= display.right
        && window.bottom >= display.bottom
}

/// The windows on the desktop, those in front first.
fn top_windows() -> Result<Vec<HWND>> {
    unsafe extern "system" fn visit(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: it is the pointer to `found` below, which outlives the enumeration.
        unsafe { &mut *(found as *mut Vec<HWND>) }.push(window);
        TRUE
    }
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `found` lives longer than the call, which runs the callback on this thread.
    if unsafe { EnumWindows(Some(visit), &raw mut found as LPARAM) } == 0 {
        let error = std::io::Error::last_os_error();
        return Err(InputError::os("listing the open windows", error));
    }
    Ok(found)
}

/// Whether the window manager hides a window that counts as visible: that of a suspended store app, a
/// surface of the shell, or a window on another virtual desktop.
fn is_cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the attribute is one number, which has a valid place of that size. On an error, such as
    // for a window that is gone, it stays 0.
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of_val(&cloaked) as u32,
        )
    };
    cloaked != 0
}

/// Whether the taskbar has a button for a window: a visible one that belongs to no other, unless
/// its style says otherwise.
fn is_on_taskbar(window: HWND) -> bool {
    // SAFETY: no pointers. For a window that is gone these return 0 or null.
    let (visible, style, owner) = unsafe {
        (
            IsWindowVisible(window) != 0,
            GetWindowLongW(window, GWL_EXSTYLE) as u32,
            GetWindow(window, GW_OWNER),
        )
    };
    visible
        && (style & WS_EX_APPWINDOW != 0 || (style & WS_EX_TOOLWINDOW == 0 && owner.is_null()))
        && !is_cloaked(window)
}

fn describe(window: HWND) -> Option<FocusedWindow> {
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
        // `GetWindowTextW` would send a message to windows of this process and wait for the thread
        // that owns them. This reads what Windows has stored and never waits.
        // SAFETY: the same.
        title: read_text(|buffer, length| unsafe { InternalGetWindowText(window, buffer, length) }),
        pid: Some(pid),
        process: file_name(&executable),
        executable,
        id: Some((window as usize).to_string()),
        ..FocusedWindow::default()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_covers_its_display() {
        let area = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let display = area(-1920, 0, 0, 1080);
        assert!(covers(&display, &display));
        assert!(covers(&area(-1928, -8, 8, 1088), &display));
        assert!(!covers(&area(-1920, 0, 0, 1040), &display));
        assert!(!covers(&area(0, 0, 1920, 1080), &display));
    }
}
