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
use std::time::{Duration, Instant};

/// How long a system may be kept from sleeping. Linux and macOS wait for longer.
const FORGETS: Duration = Duration::from_secs(1);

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
    /// Whether it tells input methods that the layouts do not have. If not, [`Self::composes`] is never
    /// asked.
    fn tells_input_methods(&self) -> bool {
        false
    }
    /// Whether an input method composes what is typed now. `None` if one runs and does not say.
    fn composes(&mut self) -> Option<bool> {
        Some(false)
    }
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

    /// Waits until a fix that was pressing keys when they had to be forgotten has given them back, which it
    /// does before its next key. For a guard that lets the computer sleep after this.
    pub(crate) fn wait_until_forgotten(&self) {
        let until = Instant::now() + FORGETS;
        let is_forgetting = || {
            let shared = self.shared.upgrade();
            shared.is_some_and(|shared| shared.core.lock().is_forgetting())
        };
        while is_forgetting() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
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

/// What an app says about the field that has the keyboard.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Password(bool),
    /// The app has no such information.
    NoSuchThing,
    /// The field went away while it was asked, as when a page puts another one in its place.
    Gone,
    NoAnswer,
}

/// Whether it is a password field. One that has gone says nothing about the one that came after it, so that
/// is asked for a few times, with `pause` in between. `None` if it does not become known.
#[cfg(any(windows, test))]
fn is_password_field(mut ask: impl FnMut() -> Field, mut pause: impl FnMut()) -> Option<bool> {
    const TRIES: usize = 5;
    for try_number in 1..=TRIES {
        match ask() {
            Field::Password(is_password) => return Some(is_password),
            Field::NoSuchThing => return Some(false),
            Field::NoAnswer => return None,
            Field::Gone if try_number < TRIES => pause(),
            Field::Gone => {}
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_that_has_gone_says_nothing_about_the_next() {
        let look = |answers: &[Field]| {
            let mut answers = answers.iter().copied();
            let mut pauses = 0;
            let ask = || answers.next().unwrap_or(Field::Gone);
            let is_password = is_password_field(ask, || pauses += 1);
            (is_password, pauses)
        };
        assert_eq!(look(&[Field::Password(true)]), (Some(true), 0));
        assert_eq!(look(&[Field::NoSuchThing]), (Some(false), 0));
        assert_eq!(look(&[Field::NoAnswer]), (None, 0));
        assert_eq!(look(&[Field::Gone, Field::Password(true)]), (Some(true), 1));
        assert_eq!(
            look(&[Field::Gone, Field::Gone, Field::Password(false)]),
            (Some(false), 2)
        );
        assert_eq!(look(&[]), (None, 4), "never that it is none");
    }
}
