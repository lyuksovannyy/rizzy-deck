//! The right to come to the front on Windows, which gives it only to the program that the user is
//! working with. Without it a window opens behind the others, or without the keyboard.
//!
//! The deck gets the right by itself when its tray icon is clicked and when a shortcut that Windows
//! registered for it is pressed. Not when its keyboard hook sees a shortcut, nor when another
//! process passes on a command. Other systems have no such rule here, so nothing is done there. Not
//! run on this OS yet.

/// Set to keep the deck from sending input of any kind.
#[cfg(windows)]
const NO_INPUT: &str = "RIZZY_DECK_NO_INPUT_DEVICES";

/// Whether the keyboard goes to a window of this process. True where it needs no attention.
pub fn is_ours() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        let mut pid = 0;
        // SAFETY: no requirements; a window that is gone, or none, leaves the id at zero.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
        pid == std::process::id()
    }
    #[cfg(not(windows))]
    true
}

/// Gets the right for this process, just before a window is to be activated.
///
/// Windows gives it to the process that caused the last input. So this sends a mouse event that
/// moves nothing and presses nothing, which no program notices.
pub fn claim() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEINPUT, SendInput,
        };
        let forbidden = std::env::var_os(NO_INPUT).is_some_and(|set| !set.is_empty() && set != "0");
        if is_ours() || forbidden {
            return;
        }
        let nothing = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: deck_core::injected::MARKER,
                },
            },
        };
        // SAFETY: one event of the size given.
        let sent = unsafe { SendInput(1, &nothing, size_of::<INPUT>() as i32) };
        if sent == 0 {
            // A program that runs as administrator has the keyboard.
            log::debug!("Windows keeps the deck from coming to the front");
        }
    }
}

/// Passes the right of this process, which the user has just started, on to another one.
pub fn pass_to(pid: u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
        // SAFETY: no pointers.
        if unsafe { AllowSetForegroundWindow(pid) } == 0 {
            // Started by something in the background, which cannot give what it does not have.
            log::debug!("the running deck may not come to the front");
        }
    }
    #[cfg(not(windows))]
    let _ = pid;
}
