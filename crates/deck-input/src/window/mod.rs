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
//! All of them tell whether the window is full screen; GNOME guesses, unless a recent version of the
//! extension "Window Calls" says so.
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
    /// The system's own id of the window, which stays while it is open. `None` where the desktop
    /// does not tell, and on macOS.
    pub id: Option<String>,
    /// Whether it covers the whole screen, like most games, also those that are only a window without a
    /// frame. `None` where the desktop does not tell, and in most [lists](WindowWatcher::windows).
    pub fullscreen: Option<bool>,
}

/// Which window it is, to find out later whether it is still the same one. Two are equal if the
/// system's ids and the applications are; without ids, all windows of a process are one. A new title
/// makes no difference.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WindowKey {
    id: Option<String>,
    pid: Option<u32>,
    app_id: String,
}

/// Without the application, so that a log does not tell what somebody uses.
impl std::fmt::Debug for WindowKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowKey")
    }
}

impl FocusedWindow {
    /// Which window it is. `None` if nothing tells what application it belongs to.
    pub fn key(&self) -> Option<WindowKey> {
        let has_process = self.process.as_deref().is_some_and(|name| !name.is_empty());
        (has_process || !self.app_id.is_empty()).then(|| WindowKey {
            id: self.id.clone(),
            pid: self.pid,
            app_id: self.app_id.clone(),
        })
    }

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

/// The screen that the user is at: the one on which the desktop would open the next window.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveScreen {
    /// The name of the output, such as "DP-1".
    pub name: String,
    /// What it shows of the desktop: left, top, width and height, in the desktop's logical pixels.
    pub area: (f64, f64, f64, f64),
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

    /// Whether [`FocusedWindow::fullscreen`] is a guess from the size of the window. Then a maximized
    /// window can count as full screen where there is no panel.
    fn guesses_fullscreen(&self) -> bool {
        false
    }

    /// The screen that the user is at. Cheap: it is known before anybody asks. A desktop that does not tell returns
    /// [`InputError::Unsupported`](crate::InputError::Unsupported).
    fn active_screen(&self) -> Result<ActiveScreen> {
        Err(crate::InputError::unsupported(
            format!("finding the active screen with {}", self.backend()),
            "this desktop only tells which window is focused",
        ))
    }

    /// The windows that are open now, for a list to choose a program from. On macOS these are the
    /// applications with an icon in the Dock, without titles. A desktop that does not tell returns
    /// [`InputError::Unsupported`](crate::InputError::Unsupported).
    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        Err(crate::InputError::unsupported(
            format!("listing the open windows with {}", self.backend()),
            "this desktop only tells which window is focused",
        ))
    }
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
    /// The events of a watcher of another kind, such as one for tests. The sender ends them.
    pub fn from_receiver(receiver: Receiver<Option<FocusedWindow>>) -> Self {
        Self {
            receiver,
            _stop: StopGuard(None),
        }
    }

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
pub(crate) struct StopGuard(Option<Box<dyn FnOnce() + Send + Sync>>);

impl StopGuard {
    pub(crate) fn new(stop: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(stop)))
    }
}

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
        _stop: StopGuard::new(stop),
    };
    (publisher, events)
}

/// Watches from a thread. `run` sends to its second argument once: what `stop` needs to end it, or
/// why it cannot watch. `stop` runs when the stream is dropped, and only if `run` got that far.
#[cfg(any(target_os = "windows", test))]
fn watch_thread<T: Send + Sync + 'static>(
    run: impl FnOnce(Publisher, flume::Sender<Result<T>>) + Send + 'static,
    stop: impl FnOnce(T) + Send + Sync + 'static,
) -> Result<WindowEvents> {
    let (ready, is_ready) = flume::bounded(1);
    let (publisher, mut events) = events(|| {});
    std::thread::Builder::new()
        .name("deck-window-watcher".into())
        .spawn(move || run(publisher, ready))
        .map_err(|error| crate::InputError::os("starting the window watcher", error))?;
    let handle = is_ready
        .recv()
        .map_err(|_| crate::InputError::service("the window watcher", "it ended"))??;
    events._stop = StopGuard::new(move || stop(handle));
    Ok(events)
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
    fn a_window_stays_the_same_with_a_new_title() {
        let window = FocusedWindow {
            app_id: "org.kde.kate".into(),
            title: "a".into(),
            pid: Some(1),
            id: Some("{1}".into()),
            ..FocusedWindow::default()
        };
        let key = |change: fn(&mut FocusedWindow)| {
            let mut other = window.clone();
            change(&mut other);
            other.key()
        };
        assert_eq!(key(|it| it.title = "b".into()), window.key());
        assert_eq!(key(|it| it.fullscreen = Some(true)), window.key());
        assert_ne!(key(|it| it.id = Some("{2}".into())), window.key());
        assert_ne!(key(|it| it.pid = Some(2)), window.key());
        assert_eq!(
            key(|it| it.app_id.clear()),
            None,
            "nobody knows whose it is"
        );
        assert_eq!(format!("{:?}", window.key()), "Some(WindowKey)");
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

    /// Runs `watch_thread` elsewhere, because the mistake to find is that it never returns.
    fn watch_in_time(
        run: impl FnOnce(Publisher, flume::Sender<Result<u32>>) + Send + 'static,
        stopped: flume::Sender<u32>,
    ) -> Result<WindowEvents> {
        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(watch_thread(run, move |handle| {
                let _ = stopped.send(handle);
            }));
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("watch() hangs")
    }

    #[test]
    fn threads_that_cannot_watch_return_the_error() {
        let (stopped, stops) = flume::unbounded();
        let result = watch_in_time(
            |_, ready| {
                let _ = ready.send(Err(crate::InputError::service("test", "no hook")));
            },
            stopped.clone(),
        );
        assert!(result.is_err_and(|error| error.to_string().contains("no hook")));
        // A thread that ends without a word is an error too.
        assert!(watch_in_time(|_, _| {}, stopped).is_err());
        assert!(stops.try_recv().is_err(), "there was nothing to stop");
    }

    #[test]
    fn threads_are_stopped_with_the_stream() {
        let (stopped, stops) = flume::unbounded();
        let events = watch_in_time(
            |mut publisher, ready| {
                let _ = ready.send(Ok(7));
                publisher.publish(None);
            },
            stopped,
        )
        .unwrap();
        assert_eq!(events.recv(), Ok(None));
        assert!(stops.try_recv().is_err());
        drop(events);
        assert_eq!(stops.try_recv(), Ok(7));
    }

    #[test]
    fn polling_fails_early() {
        let result = poll(Duration::from_millis(1), || {
            Err(crate::InputError::service("test", "no"))
        });
        assert!(result.is_err());
    }
}
