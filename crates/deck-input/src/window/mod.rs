//! The focused window: which application it is, its title, and a stream of changes.
//!
//! [`open`] picks the backend for the desktop:
//!
//! | Desktop | How | Changes | Status |
//! |---|---|---|---|
//! | KDE Plasma 5 and 6 | a KWin script that reports over D-Bus | events | run on Plasma 6 Wayland |
//! | Hyprland | its sockets | events | run on 0.57 |
//! | Sway, i3 | the i3 IPC protocol | events | tested against a fake server |
//! | GNOME | Shell introspection, or an extension | every 500 ms | not run on GNOME yet |
//! | X11 | `_NET_ACTIVE_WINDOW` | events | run against Xwayland, not X.Org |
//! | Windows | `GetForegroundWindow`, `SetWinEventHook` | events | not run on this OS yet |
//! | macOS | `NSWorkspace`, Accessibility | every 250 ms | not run on this OS yet |
//!
//! GNOME lets only its own programs see windows, so an extension has to help there; the error says
//! which. Other Wayland desktops have no backend and return an `Unsupported` error.

use crate::error::Result;
use deck_core::bus::LossySender;
use flume::{Receiver, RecvError, RecvTimeoutError, TryRecvError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// How many changes wait for a slow reader before the oldest are dropped.
const CAPACITY: usize = 64;

/// The window that gets the keyboard.
#[derive(Debug, Clone, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct FocusedWindow {
    /// What the system calls the application: the Wayland app id or X11 class on Linux, the window
    /// class on Windows, the bundle identifier on macOS. Can be empty.
    pub app_id: String,
    /// The title. Empty when there is none, or on macOS without the Accessibility permission.
    pub title: String,
    /// The process that owns the window.
    pub pid: Option<u32>,
    /// The short name of the process, such as `firefox` or `notepad.exe`.
    pub process: Option<String>,
    /// The program file. Missing when the system does not let this process see it.
    pub executable: Option<PathBuf>,
}

impl FocusedWindow {
    /// Whether this is a window of the application with that name, for rules like "only in
    /// Firefox". It compares with the app id, its last part (`firefox` for `org.mozilla.firefox`),
    /// the process name and the program file. Case and a final `.exe` do not matter.
    pub fn is_app(&self, name: &str) -> bool {
        let normal = |text: &str| {
            let text = text.trim().to_lowercase();
            text.strip_suffix(".exe")
                .map_or(text.clone(), str::to_owned)
        };
        let name = normal(name);
        let file = self.executable.as_deref().and_then(Path::file_name);
        let candidates = [
            Some(self.app_id.clone()),
            self.app_id.rsplit('.').next().map(str::to_owned),
            self.process.clone(),
            file.map(|file| file.to_string_lossy().into_owned()),
            self.executable
                .as_deref()
                .map(|path| path.to_string_lossy().into_owned()),
        ];
        !name.is_empty() && candidates.into_iter().flatten().any(|c| normal(&c) == name)
    }
}

/// Knows which window is focused.
pub trait WindowWatcher: Send + Sync {
    /// The name of the backend, for logs and the settings page.
    fn backend(&self) -> &'static str;

    /// The window that is focused now. `None` when it is the desktop or nothing.
    fn current(&self) -> Result<Option<FocusedWindow>>;

    /// Starts to report changes of the focus and of the focused window's title. The first item is
    /// the window that is focused now.
    fn watch(&self) -> Result<WindowEvents>;
}

/// Opens the watcher for this desktop.
pub fn open() -> Result<Box<dyn WindowWatcher>> {
    #[cfg(target_os = "linux")]
    return linux::open();
    #[cfg(target_os = "windows")]
    return Ok(Box::new(windows::Win32Watcher));
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::WorkspaceWatcher));
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    return Err(crate::InputError::unsupported(
        "finding the focused window",
        "it needs Linux, Windows or macOS",
    ));
}

/// The changes of the focused window. Dropping it stops the watching.
///
/// A slow reader loses the oldest changes, never the newest. The stream ends when the desktop goes
/// away.
pub struct WindowEvents {
    receiver: Receiver<Option<FocusedWindow>>,
    _stop: StopGuard,
}

impl WindowEvents {
    /// Waits for the next change.
    pub fn recv(&self) -> Result<Option<FocusedWindow>, RecvError> {
        self.receiver.recv()
    }

    /// Waits for the next change, but not longer than `timeout`.
    pub fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Option<FocusedWindow>, RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }

    /// Waits for the next change, but not after `deadline`.
    pub fn recv_deadline(
        &self,
        deadline: Instant,
    ) -> Result<Option<FocusedWindow>, RecvTimeoutError> {
        self.receiver.recv_deadline(deadline)
    }

    /// The next change if there is one.
    pub fn try_recv(&self) -> Result<Option<FocusedWindow>, TryRecvError> {
        self.receiver.try_recv()
    }

    /// The channel, for `select` or async code. It ends when `self` is dropped.
    pub fn receiver(&self) -> &Receiver<Option<FocusedWindow>> {
        &self.receiver
    }
}

/// Runs something once when dropped.
struct StopGuard(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Drop for StopGuard {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop();
        }
    }
}

/// The sending side of [`WindowEvents`]. It leaves out repetitions.
struct Publisher {
    sender: LossySender<Option<FocusedWindow>>,
    last: Option<Option<FocusedWindow>>,
}

impl Publisher {
    /// Sends the window if it changed. Returns whether anyone still listens.
    fn publish(&mut self, window: Option<FocusedWindow>) -> bool {
        if self.last.as_ref() == Some(&window) {
            return !self.sender.is_closed();
        }
        self.last = Some(window.clone());
        self.sender.send(window).is_ok()
    }
}

/// A stream, and what feeds it. `stop` runs when the stream is dropped.
fn events(stop: impl FnOnce() + Send + Sync + 'static) -> (Publisher, WindowEvents) {
    let (sender, receiver) = deck_core::bus::lossy_channel(CAPACITY);
    let publisher = Publisher { sender, last: None };
    let events = WindowEvents {
        receiver,
        _stop: StopGuard(Some(Box::new(stop))),
    };
    (publisher, events)
}

/// Watches by asking again and again, for systems that do not say when the focus changes.
#[cfg_attr(target_os = "windows", allow(dead_code))]
fn poll(
    interval: Duration,
    mut current: impl FnMut() -> Result<Option<FocusedWindow>> + Send + 'static,
) -> Result<WindowEvents> {
    // The first answer comes from here, so that a missing permission is an error of `watch`.
    let first = current()?;
    let (stop, stopped) = flume::bounded::<()>(0);
    let (mut publisher, events) = events(move || drop(stop));
    publisher.publish(first);
    std::thread::Builder::new()
        .name("deck-window-watcher".into())
        .spawn(move || {
            while stopped.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
                match current() {
                    Ok(window) => {
                        if !publisher.publish(window) {
                            break;
                        }
                    }
                    Err(error) => log::debug!("could not read the focused window: {error}"),
                }
            }
        })
        .map_err(|error| crate::InputError::os("starting the window watcher", error))?;
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn window(title: &str) -> Option<FocusedWindow> {
        Some(FocusedWindow {
            title: title.into(),
            ..FocusedWindow::default()
        })
    }

    #[test]
    fn applications_match_by_any_name() {
        let firefox = FocusedWindow {
            app_id: "org.mozilla.Firefox".into(),
            process: Some("firefox-bin".into()),
            executable: Some("/usr/lib/firefox/firefox-real".into()),
            ..FocusedWindow::default()
        };
        for name in [
            "org.mozilla.firefox",
            "Firefox",
            "firefox-bin",
            "firefox-real",
            "/usr/lib/firefox/firefox-real",
            "firefox.exe",
        ] {
            assert!(firefox.is_app(name), "{name}");
        }
        for name in ["", "fire", "mozilla"] {
            assert!(!firefox.is_app(name), "{name}");
        }
        assert!(!FocusedWindow::default().is_app(""));
        let notepad = FocusedWindow {
            process: Some("Notepad.exe".into()),
            ..FocusedWindow::default()
        };
        assert!(notepad.is_app("notepad"));
    }

    #[test]
    fn repetitions_are_left_out() {
        let (mut publisher, events) = events(|| {});
        assert!(publisher.publish(None));
        assert!(publisher.publish(None));
        assert!(publisher.publish(window("a")));
        assert!(publisher.publish(window("a")));
        assert_eq!(events.try_recv(), Ok(None));
        assert_eq!(events.try_recv(), Ok(window("a")));
        assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
        drop(events);
        assert!(!publisher.publish(window("a")));
        assert!(!publisher.publish(None));
    }

    #[test]
    fn dropping_the_stream_stops_the_polling() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let events = poll(Duration::from_millis(1), move || {
            let call = counter.fetch_add(1, Ordering::SeqCst);
            Ok(window(&call.to_string()))
        })
        .unwrap();
        assert_eq!(events.recv(), Ok(window("0")));
        assert_eq!(events.recv(), Ok(window("1")));
        drop(events);
        // The thread owns the other half of the counter until it ends.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&calls) > 1 {
            assert!(std::time::Instant::now() < deadline, "still polling");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn polling_fails_early() {
        let result = poll(Duration::from_millis(1), || {
            Err(crate::InputError::service("test", "no"))
        });
        assert!(result.is_err());
    }
}
