//! The console that the program was started from, on Windows.
//!
//! A release build is a windowed program, so that no console opens next to it. Such a program has no
//! output at first, even if it was typed into a terminal. A terminal does not wait for it either, so
//! what it prints comes after the next prompt; `start /wait rizzy-deck --help` in cmd waits. Other
//! systems make no difference between the kinds of program. Not run on this OS yet.

#[cfg(windows)]
static ATTACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Prints to the terminal that this program was started from, if it was, and unless its output goes
/// to a file or another program.
pub fn attach() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
        };
        // SAFETY: no pointers. The standard library asks for the handles again with each output, and
        // attaching sets them.
        let attached = unsafe {
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            (output.is_null() || output == INVALID_HANDLE_VALUE)
                && AttachConsole(ATTACH_PARENT_PROCESS) != 0
        };
        ATTACHED.store(attached, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Lets go of the terminal before the program goes on by itself: closing the terminal, or Ctrl+C in
/// it, would end it.
pub fn detach() {
    #[cfg(windows)]
    if ATTACHED.swap(false, std::sync::atomic::Ordering::Relaxed) {
        // SAFETY: no pointers; it was attached above.
        unsafe { windows_sys::Win32::System::Console::FreeConsole() };
    }
}
