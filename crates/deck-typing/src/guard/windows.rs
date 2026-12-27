//! The lock screen and the password fields of Windows. Not run on this OS yet; it only passed the
//! compiler.
//!
//! - Windows tells when the session is locked and when the computer goes to sleep. What is typed on the
//!   lock screen and in the question of UAC does not come to other programs anyway.
//! - A field of the classic kind has a style for passwords. All others are asked for with UI Automation.
//!   An app that says it has no such thing is read. One that does not answer within a second is not.
//!
//! An app that draws its own fields without UI Automation cannot be recognised.

use super::{Field, Guard, Reporter, is_password_field};
use crate::Setup;
use crate::windows::MessageWindow;
use flume::Sender;
use parking_lot::Mutex;
use std::cell::RefCell;
use std::io;
use std::ptr::null_mut;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, UIA_E_ELEMENTNOTAVAILABLE, UIA_E_NOTSUPPORTED,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Power::{
    RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
};
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    WTS_SESSIONSTATE_UNLOCK, WTSActive, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSRegisterSessionNotification, WTSSessionInfoEx, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, ES_PASSWORD, GUITHREADINFO,
    GWL_STYLE, GetClassNameW, GetGUIThreadInfo, GetMessageW, GetWindowLongW, MSG,
    PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, PostMessageW, WM_APP, WM_POWERBROADCAST,
    WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

/// Ends the thread.
const WM_END: u32 = WM_APP + 1;
/// How long an app may take to answer, in milliseconds.
const PATIENCE: u32 = 1_000;
/// How long to wait for the field that comes after one that has just gone.
const NEXT_FIELD: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(super) struct SessionLock(Option<Running>);

struct Running {
    locks: Arc<Locks>,
    /// The window of the thread that hears of the session, as a number.
    window: usize,
    listener: Option<JoinHandle<()>>,
    /// Tickets of questions about the field. Its thread ends when this is dropped.
    questions: Sender<u64>,
}

struct Locks {
    state: Mutex<State>,
    reporter: Reporter,
}

#[derive(Default)]
struct State {
    locked: Option<bool>,
    sleeps: bool,
}

impl Locks {
    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock();
        change(&mut state);
        // Within the lock, so that the reports have the right order.
        self.reporter.locked(match state.sleeps {
            true => Some(true),
            false => state.locked,
        });
    }
}

impl Guard for SessionLock {
    fn access(&self) -> Result<(), Setup> {
        Ok(())
    }

    fn tells_fields(&self) -> bool {
        true
    }

    fn start(&mut self, reporter: Reporter) -> Result<(), Setup> {
        let refused = |error: io::Error| Setup::from_error(&error);
        self.stop();
        let locks = Arc::new(Locks {
            state: Mutex::default(),
            reporter: reporter.clone(),
        });
        let (ready, started) = flume::bounded(1);
        let of_thread = locks.clone();
        let listener = std::thread::Builder::new()
            .name("typing-lock".into())
            .spawn(move || listen(of_thread, &ready))
            .map_err(refused)?;
        let gone = |_| {
            Err(io::Error::other(
                "the thread that watches the lock screen has ended",
            ))
        };
        let window = started.recv().unwrap_or_else(gone).map_err(refused)?;
        let (questions, asked) = flume::unbounded();
        self.0 = Some(Running {
            locks,
            window,
            listener: Some(listener),
            questions,
        });
        std::thread::Builder::new()
            .name("typing-field".into())
            .spawn(move || answer(&asked, &reporter))
            .map_err(refused)?;
        self.refresh();
        Ok(())
    }

    fn refresh(&mut self) {
        if let Some(running) = &self.0 {
            let locked = is_locked();
            running.locks.change(|state| state.locked = locked);
        }
    }

    fn ask_field(&mut self, ticket: u64) {
        if let Some(running) = &self.0 {
            let _ = running.questions.send(ticket);
        }
    }

    fn stop(&mut self) {
        if let Some(mut running) = self.0.take() {
            // SAFETY: a window that is gone only makes it fail.
            unsafe { PostMessageW(running.window as HWND, WM_END, 0, 0) };
            if let Some(listener) = running.listener.take() {
                let _ = listener.join();
            }
        }
    }
}

/// Whether the session is locked or not in front. `None` if Windows does not say.
fn is_locked() -> Option<bool> {
    let mut info: windows_sys::core::PWSTR = null_mut();
    let mut size = 0;
    // SAFETY: both places are valid for writes. The memory that comes back is given back below, after
    // its size was checked.
    unsafe {
        let is_done = WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &raw mut info,
            &raw mut size,
        );
        if is_done == 0 || info.is_null() {
            return None;
        }
        let answer = (size as usize >= size_of::<WTSINFOEXW>())
            .then(|| info.cast::<WTSINFOEXW>().read_unaligned())
            .filter(|info| info.Level == 1)
            .map(|info| info.Data.WTSInfoExLevel1);
        WTSFreeMemory(info.cast());
        let answer = answer?;
        if answer.SessionState != WTSActive {
            return Some(true);
        }
        match answer.SessionFlags as u32 {
            WTS_SESSIONSTATE_LOCK => Some(true),
            WTS_SESSIONSTATE_UNLOCK => Some(false),
            _ => None,
        }
    }
}

thread_local! {
    static LOCKS: RefCell<Option<Arc<Locks>>> = const { RefCell::new(None) };
}

/// The thread that hears of the session and of sleep.
fn listen(locks: Arc<Locks>, ready: &Sender<io::Result<usize>>) {
    let window = match MessageWindow::new("RizzyDeckTypingLock", Some(on_message)) {
        Ok(window) => window,
        Err(error) => return drop(ready.send(Err(error))),
    };
    LOCKS.set(Some(locks));
    // SAFETY: the window is ours and lives until both are given back below.
    let power = unsafe {
        if WTSRegisterSessionNotification(window.handle(), NOTIFY_FOR_THIS_SESSION) == 0 {
            let _ = ready.send(Err(io::Error::last_os_error()));
            return;
        }
        RegisterSuspendResumeNotification(window.handle(), DEVICE_NOTIFY_WINDOW_HANDLE)
    };
    let _ = ready.send(Ok(window.handle() as usize));
    let mut message = MSG::default();
    // SAFETY: `message` is valid for writes, and dispatched right after it was received.
    unsafe {
        while GetMessageW(&raw mut message, null_mut(), 0, 0) > 0 && message.message != WM_END {
            DispatchMessageW(&raw const message);
        }
        if power != 0 {
            UnregisterSuspendResumeNotification(power);
        }
        WTSUnRegisterSessionNotification(window.handle());
    }
    LOCKS.set(None);
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    LOCKS.with_borrow(|locks| {
        let Some(locks) = locks else { return };
        match (message, first as u32) {
            (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => {
                locks.change(|state| state.locked = Some(true));
            }
            (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => {
                locks.change(|state| state.locked = Some(false));
            }
            // Another user, or a remote connection.
            (WM_WTSSESSION_CHANGE, _) => locks.change(|state| state.locked = is_locked()),
            (WM_POWERBROADCAST, PBT_APMSUSPEND) => {
                locks.change(|state| state.sleeps = true);
                // Windows waits for this for a moment.
                locks.reporter.wait_until_forgotten();
            }
            (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => {
                locks.change(|state| state.sleeps = false);
            }
            _ => {}
        }
    });
    // SAFETY: the same arguments.
    unsafe { DefWindowProcW(window, message, first, second) }
}

/// The thread that asks apps about their fields. It may have to wait for one that hangs.
fn answer(questions: &flume::Receiver<u64>, reporter: &Reporter) {
    // SAFETY: once for this thread, and given back at its end.
    let has_com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    {
        let automation = automation();
        while let Ok(ticket) = questions.recv() {
            // Only the last question matters.
            let ticket = questions.try_iter().last().unwrap_or(ticket);
            let ask = || match (has_password_style(), &automation) {
                (true, _) => Field::Password(true),
                (false, Some(automation)) => ask_field(automation),
                (false, None) => Field::NoAnswer,
            };
            let is_password = is_password_field(ask, || std::thread::sleep(NEXT_FIELD));
            reporter.field(ticket, is_password);
        }
    }
    if has_com {
        // SAFETY: everything that came from COM was dropped above.
        unsafe { CoUninitialize() };
    }
}

fn automation() -> Option<IUIAutomation2> {
    // SAFETY: plain calls on a thread with COM.
    unsafe {
        let automation: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        automation.SetConnectionTimeout(PATIENCE).ok()?;
        automation.SetTransactionTimeout(PATIENCE).ok()?;
        Some(automation)
    }
}

fn ask_field(automation: &IUIAutomation2) -> Field {
    // SAFETY: plain calls.
    let answer = unsafe {
        automation
            .GetFocusedElement()
            .and_then(|element| element.CurrentIsPassword())
    };
    match answer {
        Ok(is_password) => Field::Password(is_password.as_bool()),
        Err(error) => match error.code().0 as u32 {
            UIA_E_NOTSUPPORTED => Field::NoSuchThing,
            UIA_E_ELEMENTNOTAVAILABLE => Field::Gone,
            _ => Field::NoAnswer,
        },
    }
}

/// Whether the focused window is a classic field for passwords.
fn has_password_style() -> bool {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..GUITHREADINFO::default()
    };
    let mut class = [0u16; 64];
    // SAFETY: both places are valid for writes and have the sizes that are told. A window that is gone
    // only makes a call fail.
    let (length, style) = unsafe {
        if GetGUIThreadInfo(0, &raw mut info) == 0 || info.hwndFocus.is_null() {
            return false;
        }
        let length = GetClassNameW(info.hwndFocus, class.as_mut_ptr(), class.len() as i32);
        (length, GetWindowLongW(info.hwndFocus, GWL_STYLE))
    };
    let class = &class[..usize::try_from(length).unwrap_or(0).min(class.len())];
    let class = String::from_utf16_lossy(class).to_lowercase();
    // The same bit means something else for other windows.
    class.contains("edit") && style & ES_PASSWORD != 0
}
