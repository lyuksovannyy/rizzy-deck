//! When a password may be typed: on the lock screen, and in password fields as far as the system tells.
//!
//! | System | Lock screen | Password fields |
//! |---|---|---|
//! | Linux | KDE only, see `linux.rs` | not told |
//! | Windows | the session's notifications | `ES_PASSWORD`, UI Automation; not run on this OS yet |
//! | macOS | the session's dictionary, secure input | secure input, Accessibility; not run on this OS yet |
//!
//! No reader without its guard: where [`Guard::access`] fails, the source is never started.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "calls macOS")]
mod macos;
#[cfg(windows)]
#[expect(unsafe_code, reason = "calls Windows")]
mod windows;

use crate::Setup;
use crate::Shared;
use std::sync::Weak;

/// Watches what the window watcher cannot know. It reports to the [`Reporter`]; until its first report
/// nothing is read.
pub(crate) trait Guard: Send {
    /// Whether this desktop is known to tell when the screen is locked.
    fn access(&self) -> Result<(), Setup>;
    /// Whether it tells password fields. If not, [`Self::ask_field`] is never called.
    fn tells_fields(&self) -> bool {
        false
    }
    fn start(&mut self, reporter: Reporter) -> Result<(), Setup>;
    /// Asks the system anew about the lock screen, and has reported it when it returns. Called every
    /// few seconds and before a fix, so it has to be quick.
    fn refresh(&mut self);
    /// Asks what has the keyboard now. The answer comes to [`Reporter::field`] with the ticket.
    fn ask_field(&mut self, _ticket: u64) {}
    fn stop(&mut self);
}

/// Takes what a [`Guard`] finds out.
#[derive(Clone)]
pub(crate) struct Reporter {
    shared: Weak<Shared>,
    generation: u64,
}

impl Reporter {
    pub(crate) fn new(shared: Weak<Shared>, generation: u64) -> Self {
        Self { shared, generation }
    }

    /// Whether the screen is locked, the computer goes to sleep or another session is in front. `None`
    /// if that is not known any more.
    pub(crate) fn locked(&self, locked: Option<bool>) {
        if let Some(shared) = self.shared.upgrade() {
            let now = shared.clock.now();
            shared.core.lock().locked(self.generation, locked, now);
        }
    }

    /// Whether a password field has the keyboard, or something protects it. `None` if the app did not
    /// answer.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn field(&self, ticket: u64, is_protected: Option<bool>) {
        if let Some(shared) = self.shared.upgrade() {
            let now = shared.clock.now();
            let mut core = shared.core.lock();
            core.field(self.generation, ticket, is_protected, now);
        }
    }
}

/// The guard of this system.
pub(crate) fn open() -> Box<dyn Guard> {
    #[cfg(target_os = "linux")]
    return Box::new(linux::LockScreen::default());
    #[cfg(windows)]
    return Box::new(windows::SessionLock::default());
    #[cfg(target_os = "macos")]
    return Box::new(macos::SessionLock::default());
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Box::new(Missing)
}

/// Where nothing tells when the screen is locked.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
struct Missing;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl Guard for Missing {
    fn access(&self) -> Result<(), Setup> {
        Err(Setup::LockUnknown)
    }

    fn start(&mut self, _reporter: Reporter) -> Result<(), Setup> {
        self.access()
    }

    fn refresh(&mut self) {}

    fn stop(&mut self) {}
}
