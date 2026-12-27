//! The keyboard layouts that are set up: what their keys give, which one is active, and switching.
//!
//! | System | Layouts | Active | Switching | Status |
//! |---|---|---|---|---|
//! | Linux | the keymap, or the names in the settings | see [`linux`] | KDE, Sway, Hyprland, X11 | see [`linux`] |
//! | Windows | `GetKeyboardLayoutList` | that of the focused window | a request to that window | not run on this OS yet |
//! | macOS | the enabled input sources | the selected one | `TISSelectInputSource` | not run on this OS yet |
//!
//! Nothing here reads what is typed. The feature `testing` has layouts for tests.
//!
//! With the environment variable `RIZZY_DECK_NO_INPUT_DEVICES=1`,
//! [`activate`](LayoutBackend::activate) refuses, so that the app does not switch the layout under
//! somebody who works next to it.

mod dead;
#[cfg(any(test, feature = "testing"))]
mod fake;
#[cfg(target_os = "linux")]
pub mod linux;
mod locales;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(any(test, feature = "testing"))]
pub use fake::FakeLayouts;

use crate::error::{InputError, Result};
use crate::window::StopGuard;
use deck_core::keys::Modifiers;
use deck_core::platform::{NO_INPUT_DEVICES_ENV, input_devices_allowed};
use deck_layout::Layout;
use flume::Receiver;

/// Reads and switches the keyboard layouts of the system. A layout is known by its place in
/// [`list`](Self::list).
///
/// Some desktops keep a layout for each window, so ask and switch only while the window it is about
/// has the focus.
pub trait LayoutBackend: Send + Sync {
    /// The name of the backend, for logs and the settings page.
    fn name(&self) -> &'static str;

    /// The layouts in the order of the system, with their tables. May take some milliseconds.
    fn list(&self) -> Result<Vec<Layout>>;

    /// Which one is active. `None` if the desktop does not tell.
    fn active(&self) -> Result<Option<usize>>;

    /// Switches, and returns only after the system has confirmed it. An error says why it did not
    /// and what the user can do.
    fn activate(&self, index: usize) -> Result<()>;

    /// Starts to report changes. It has no first item: watch first, then ask for
    /// [`active`](Self::active).
    fn watch(&self) -> Result<LayoutEvents>;
}

/// What changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutEvent {
    /// This layout is active now.
    Active(usize),
    /// Layouts were added, removed or moved: read everything again.
    ListChanged,
}

/// The changes of the layouts. Dropping it stops the watching. The stream ends when the desktop goes
/// away.
pub struct LayoutEvents {
    receiver: Receiver<LayoutEvent>,
    _stop: StopGuard,
}

impl LayoutEvents {
    /// The events that a backend sends to the other end. `stop` runs when the stream is dropped.
    pub fn new(
        receiver: Receiver<LayoutEvent>,
        stop: impl FnOnce() + Send + Sync + 'static,
    ) -> Self {
        Self {
            receiver,
            _stop: StopGuard::new(stop),
        }
    }

    /// The channel. It ends when `self` is dropped.
    pub fn receiver(&self) -> &Receiver<LayoutEvent> {
        &self.receiver
    }
}

/// Opens the backend for this session.
///
/// On macOS every call to it is done on the main thread, so the main thread must never wait for a
/// thread that makes one.
///
/// # Errors
///
/// [`InputError::Unsupported`] where there is none, and what the desktop answers when it cannot be
/// asked.
pub fn open() -> Result<Box<dyn LayoutBackend>> {
    #[cfg(target_os = "linux")]
    let backend = linux::open()?;
    #[cfg(target_os = "windows")]
    let backend = Box::new(windows::Windows);
    #[cfg(target_os = "macos")]
    let backend = Box::new(macos::InputSources);
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    return Ok(Box::new(Guarded {
        backend,
        may_switch: input_devices_allowed(),
    }));
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Err(InputError::unsupported(
        "Reading the keyboard layouts",
        "it needs Windows, macOS or Linux with a desktop session",
    ))
}

/// The modifiers that are held on the keyboard now, also those that sticky keys hold. `None` if the
/// system does not tell, as on Wayland desktops other than KDE Plasma 6.
pub fn held_modifiers() -> Result<Option<Modifiers>> {
    #[cfg(target_os = "linux")]
    return linux::held_modifiers();
    #[cfg(target_os = "windows")]
    return Ok(Some(windows::held_modifiers()));
    #[cfg(target_os = "macos")]
    return Ok(Some(macos::held_modifiers()));
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Ok(None)
}

/// Switches only if this process may touch the user's input.
struct Guarded<B: ?Sized> {
    may_switch: bool,
    backend: Box<B>,
}

impl<B: LayoutBackend + ?Sized> LayoutBackend for Guarded<B> {
    fn name(&self) -> &'static str {
        self.backend.name()
    }

    fn list(&self) -> Result<Vec<Layout>> {
        self.backend.list()
    }

    fn active(&self) -> Result<Option<usize>> {
        self.backend.active()
    }

    fn activate(&self, index: usize) -> Result<()> {
        if !self.may_switch {
            return Err(InputError::unsupported(
                "Switching the keyboard layout",
                format!("{NO_INPUT_DEVICES_ENV} is set; start the app without it"),
            ));
        }
        self.backend.activate(index)
    }

    fn watch(&self) -> Result<LayoutEvents> {
        self.backend.watch()
    }
}

/// Watches by asking again and again, for a system that tells nobody in the background.
#[cfg(any(target_os = "windows", test))]
fn poll<L: PartialEq + Send + 'static>(
    interval: std::time::Duration,
    mut read: impl FnMut() -> (L, Option<usize>) + Send + 'static,
) -> Result<LayoutEvents> {
    let (stop, stopped) = flume::bounded::<()>(0);
    let (sender, receiver) = flume::unbounded();
    let mut last = read();
    std::thread::Builder::new()
        .name("deck-layouts".into())
        .spawn(move || {
            while stopped.recv_timeout(interval) == Err(flume::RecvTimeoutError::Timeout) {
                let now = read();
                let list = (now.0 != last.0).then_some(LayoutEvent::ListChanged);
                // While the layout is not known, the last one stands.
                let active = now.1.or(last.1);
                let is_new = list.is_some() || active != last.1;
                let switch = active.filter(|_| is_new).map(LayoutEvent::Active);
                last = (now.0, active);
                let mut events = list.into_iter().chain(switch);
                if events.any(|event| sender.send(event).is_err()) {
                    break;
                }
            }
        })
        .map_err(|error| InputError::os("starting the layout watcher", error))?;
    Ok(LayoutEvents::new(receiver, move || drop(stop)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_layout::testing::{ru, us};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn nothing_is_switched_where_input_is_forbidden() {
        let fake = FakeLayouts::new(vec![us(), ru()]);
        let mut backend = Guarded {
            may_switch: false,
            backend: Box::new(fake.clone()),
        };
        let error = backend.activate(1).unwrap_err();
        assert!(matches!(error, InputError::Unsupported(_)), "{error}");
        assert!(error.to_string().contains(NO_INPUT_DEVICES_ENV), "{error}");
        assert!(fake.switches().is_empty());
        assert_eq!(backend.list().unwrap().len(), 2);
        backend.may_switch = true;
        backend.activate(1).unwrap();
        assert_eq!(fake.switches(), [1]);
    }

    #[test]
    fn polling_reports_what_is_new() {
        let shared = Arc::new(parking_lot::Mutex::new(("us", Some(0))));
        let read = shared.clone();
        let events = poll(Duration::from_millis(1), move || *read.lock()).unwrap();
        let next = || events.receiver().recv_timeout(Duration::from_secs(5));
        *shared.lock() = ("us", Some(1));
        assert_eq!(next(), Ok(LayoutEvent::Active(1)));
        *shared.lock() = ("us", None);
        std::thread::sleep(Duration::from_millis(20));
        *shared.lock() = ("us, ru", Some(1));
        assert_eq!(next(), Ok(LayoutEvent::ListChanged));
        assert_eq!(next(), Ok(LayoutEvent::Active(1)));
        assert!(events.receiver().is_empty());
    }
}
