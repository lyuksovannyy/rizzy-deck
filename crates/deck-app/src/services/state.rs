//! What every service has in common: its name, its errors, and a place for its back end.

use deck_core::bus::Bus;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The services, as diagnostics and errors name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ServiceId {
    /// The file with the settings.
    Settings,
    /// Global shortcuts.
    Shortcuts,
    /// The mixer engine.
    Audio,
    /// Virtual audio devices and the routing of applications.
    Routing,
    /// The sound library and its player.
    Soundpad,
    /// Screens, windows and cameras.
    Capture,
    /// Calls, voices and streams from Discord.
    Discord,
    /// The virtual camera.
    VirtualCamera,
    /// Scenes and recordings.
    Recorder,
    /// Simulated keys and mouse.
    Input,
    /// The focused window.
    Windows,
    /// The macro engine and its library.
    Macros,
    /// Radial menus.
    Radial,
    /// Language models and conversations.
    Ai,
    /// Native Shell extensions.
    Extensions,
}

impl ServiceId {
    /// All of them, in the order of the Diagnostics page.
    pub const ALL: [Self; 15] = [
        Self::Recorder,
        Self::Capture,
        Self::VirtualCamera,
        Self::Audio,
        Self::Routing,
        Self::Soundpad,
        Self::Macros,
        Self::Radial,
        Self::Input,
        Self::Windows,
        Self::Shortcuts,
        Self::Ai,
        Self::Discord,
        Self::Extensions,
        Self::Settings,
    ];

    /// What it is called in front of the user.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Shortcuts => "Global shortcuts",
            Self::Audio => "Audio mixer",
            Self::Routing => "Virtual audio devices",
            Self::Soundpad => "Soundpad",
            Self::Capture => "Screen capture",
            Self::Discord => "Discord sources",
            Self::VirtualCamera => "Virtual camera",
            Self::Recorder => "Recorder",
            Self::Input => "Simulated input",
            Self::Windows => "Focused window",
            Self::Macros => "Macros",
            Self::Radial => "Radial menus",
            Self::Ai => "AI",
            Self::Extensions => "Extensions",
        }
    }
}

impl fmt::Display for ServiceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.title())
    }
}

/// Why a service cannot do what was asked. The text is for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    /// It is not part of this run: switched off in the settings, or a test without back ends.
    #[error("{0} is switched off")]
    Off(ServiceId),
    /// It is still starting. Try again after a [`super::Services::changes`] message.
    #[error("{0} is still starting")]
    Starting(ServiceId),
    /// The application is quitting.
    #[error("{0} has stopped")]
    Stopped(ServiceId),
    /// Something it needs is missing.
    #[error("{problem}{}", fix.as_ref().map(|fix| format!(" {fix}")).unwrap_or_default())]
    Unavailable {
        /// Which service.
        service: ServiceId,
        /// What is missing.
        problem: String,
        /// What the user can do about it.
        fix: Option<String>,
    },
}

impl ServiceError {
    /// A back end's own error as the reason a service is not available.
    pub fn unavailable(service: ServiceId, error: impl fmt::Display) -> Self {
        Self::Unavailable {
            service,
            problem: sentence(&error.to_string()),
            fix: None,
        }
    }

    /// Says what the user can do about it.
    pub fn with_fix(mut self, text: impl Into<String>) -> Self {
        if let Self::Unavailable { fix, .. } = &mut self {
            *fix = Some(sentence(&text.into()));
        }
        self
    }

    /// The service that has the problem.
    pub fn service(&self) -> ServiceId {
        match self {
            Self::Off(id) | Self::Starting(id) | Self::Stopped(id) => *id,
            Self::Unavailable { service, .. } => *service,
        }
    }
}

/// `text` with a capital and a full stop.
pub(crate) fn sentence(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    // Names that are written small stay so.
    let mut result: String = if ["ffmpeg", "rizzy-deck"]
        .iter()
        .any(|name| text.starts_with(name))
    {
        text.to_owned()
    } else {
        first.to_uppercase().chain(chars).collect()
    };
    if !result.ends_with(['.', '!', '?', '\u{2026}']) {
        result.push('.');
    }
    result
}

/// Locks even when another thread panicked while it held the lock: the state behind the locks of
/// this module is replaced as a whole, so it is never half changed.
pub(crate) fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum State<T> {
    Off,
    Starting,
    Ready(T),
    Failed(ServiceError),
    Stopped,
}

/// The place of a back end that is started in the background and may be missing.
///
/// Clones share it. Every change is announced on the bus given to [`Self::new`].
pub(crate) struct Slot<T> {
    service: ServiceId,
    inner: Arc<Mutex<State<T>>>,
    changes: Bus<ServiceId>,
}

impl<T> Clone for Slot<T> {
    fn clone(&self) -> Self {
        Self {
            service: self.service,
            inner: self.inner.clone(),
            changes: self.changes.clone(),
        }
    }
}

impl<T: Clone> Slot<T> {
    pub fn new(service: ServiceId, changes: Bus<ServiceId>) -> Self {
        Self {
            service,
            inner: Arc::new(Mutex::new(State::Off)),
            changes,
        }
    }

    /// The back end, if it runs.
    pub fn get(&self) -> Result<T, ServiceError> {
        self.read(&lock(&self.inner))
    }

    fn read(&self, state: &State<T>) -> Result<T, ServiceError> {
        match state {
            State::Off => Err(ServiceError::Off(self.service)),
            State::Starting => Err(ServiceError::Starting(self.service)),
            State::Ready(value) => Ok(value.clone()),
            State::Failed(error) => Err(error.clone()),
            State::Stopped => Err(ServiceError::Stopped(self.service)),
        }
    }

    /// Changes the state, unless the service has been stopped for good. Returns what was there.
    fn change(&self, next: State<T>) -> Option<State<T>> {
        let old = {
            let mut state = lock(&self.inner);
            if matches!(*state, State::Stopped) {
                return None;
            }
            std::mem::replace(&mut *state, next)
        };
        self.changes.publish(self.service);
        Some(old)
    }

    pub fn starting(&self) {
        self.change(State::Starting);
    }

    /// False if the service was stopped meanwhile, and then the caller has to undo what it started.
    #[must_use]
    pub fn ready(&self, value: T) -> bool {
        self.change(State::Ready(value)).is_some()
    }

    pub fn failed(&self, error: ServiceError) {
        self.change(State::Failed(error));
    }

    pub fn off(&self) {
        self.change(State::Off);
    }

    /// Ends the service for good and hands out its back end, to be shut down.
    pub fn stop(&self) -> Option<T> {
        match self.change(State::Stopped)? {
            State::Ready(value) => Some(value),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_tells_its_state_and_announces_changes() {
        let bus = Bus::new();
        let changes = bus.subscribe();
        let slot = Slot::new(ServiceId::Audio, bus);
        assert_eq!(
            slot.get(),
            Err::<u32, _>(ServiceError::Off(ServiceId::Audio))
        );
        slot.starting();
        assert_eq!(slot.get(), Err(ServiceError::Starting(ServiceId::Audio)));
        assert!(slot.ready(7));
        assert_eq!(slot.get(), Ok(7));
        assert_eq!(changes.try_iter().count(), 2);
        assert_eq!(slot.stop(), Some(7));
        assert!(!slot.ready(8), "stopped is for good");
        assert_eq!(slot.get(), Err(ServiceError::Stopped(ServiceId::Audio)));
    }

    #[test]
    fn errors_read_as_sentences() {
        let error = ServiceError::unavailable(ServiceId::Input, "no permission for /dev/uinput")
            .with_fix("add a udev rule");
        assert_eq!(
            error.to_string(),
            "No permission for /dev/uinput. Add a udev rule."
        );
        assert_eq!(error.service(), ServiceId::Input);
    }
}
