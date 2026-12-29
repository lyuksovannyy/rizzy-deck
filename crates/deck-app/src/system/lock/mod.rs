//! Hears when the screen is locked, so that nothing of ours is open behind the lock screen, and the clipboard history
//! is not on the screen when it is unlocked.
//!
//! | System | Told by | |
//! |---|---|---|
//! | Linux | the screen saver service of KDE and of GNOME, and logind (`LockedHint`, and its request to lock) | the signals were tried on a private bus; with a real lock screen not yet. A `swaylock` or `hyprlock` that is started without `loginctl lock-session` is told by nobody |
//! | Windows | the notifications of the session | not run on this OS yet |
//! | macOS | `com.apple.screenIsLocked`, which Apple does not document | not run on this OS yet |
//!
//! This is only for closing windows. What is typed is guarded by a stricter look at the lock screen, in `deck-typing`.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "calls macOS")]
mod macos;
#[cfg(windows)]
#[expect(unsafe_code, reason = "calls Windows")]
mod windows;

use std::sync::{Arc, Mutex, PoisonError};

/// Called each time the screen is locked, on any thread, and maybe twice for once.
pub type OnLock = Arc<dyn Fn() + Send + Sync>;

/// Why nobody tells when the screen is locked.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// This system has nothing for it.
    #[error("this system does not tell when the screen is locked: {0}")]
    Unsupported(String),
    /// It should, and does not.
    #[error("the lock screen cannot be followed: {0}")]
    Failed(String),
}

/// Listens until it is dropped.
pub trait LockWatch: Send {
    /// Who tells, for the log.
    fn source(&self) -> &str;
}

/// Starts to listen. It may block for a moment.
pub type OpenLock = Arc<dyn Fn(OnLock) -> Result<Box<dyn LockWatch>, LockError> + Send + Sync>;

/// What this system has.
pub fn open(on_lock: OnLock) -> Result<Box<dyn LockWatch>, LockError> {
    #[cfg(target_os = "linux")]
    return linux::open(on_lock);
    #[cfg(windows)]
    return windows::open(on_lock);
    #[cfg(target_os = "macos")]
    return Ok(macos::open(on_lock));
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        drop(on_lock);
        Err(LockError::Unsupported("nothing is known for it".into()))
    }
}

/// A screen that tests lock.
#[derive(Clone, Default)]
pub struct FakeLock(Arc<Mutex<Option<OnLock>>>);

struct FakeWatch(FakeLock);

impl FakeLock {
    /// What opens it.
    pub fn opener(&self) -> OpenLock {
        let this = self.clone();
        Arc::new(move |on_lock| {
            this.set(Some(on_lock));
            Ok(Box::new(FakeWatch(this.clone())))
        })
    }

    /// Locks the screen. False if nobody listens.
    pub fn lock(&self) -> bool {
        let told = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(on_lock) = told.clone() else {
            return false;
        };
        drop(told);
        on_lock();
        true
    }

    fn set(&self, on_lock: Option<OnLock>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = on_lock;
    }
}

impl LockWatch for FakeWatch {
    fn source(&self) -> &str {
        "a test"
    }
}

impl Drop for FakeWatch {
    fn drop(&mut self) {
        self.0.set(None);
    }
}
