//! Stands in for a backend that the user forbade with [`NO_INPUT_DEVICES_ENV`].

use crate::hub::{Backend, Observe};
use crate::router::Binding;
use crate::types::BackendStatus;
use crate::{BackendKind, HotkeyError};
use deck_core::platform::{NO_INPUT_DEVICES_ENV, PlatformError};
use deck_core::shortcut::Shortcut;

/// Whether a backend reads input devices, installs hooks or takes keys from other programs. The
/// portal does not: the desktop has the keys there, and asks the user.
pub(crate) const fn touches_input(kind: BackendKind) -> bool {
    !matches!(kind, BackendKind::Portal)
}

/// Replaces the backends that [touch the input](touches_input). They do nothing before their first
/// binding, so making them did no harm.
pub(crate) fn block(backends: Vec<Box<dyn Backend>>) -> Vec<Box<dyn Backend>> {
    let block = |backend: Box<dyn Backend>| -> Box<dyn Backend> {
        if touches_input(backend.kind()) {
            Box::new(Blocked(backend))
        } else {
            backend
        }
    };
    backends.into_iter().map(block).collect()
}

/// Knows what the backend could do, and refuses to do it.
struct Blocked(Box<dyn Backend>);

fn error() -> HotkeyError {
    PlatformError::unsupported(
        "Watching the keyboard and mouse",
        format!("{NO_INPUT_DEVICES_ENV} is set; start the app without it"),
    )
    .into()
}

/// The error for the user, as a sentence.
fn message() -> String {
    format!("{}.", error())
}

impl Backend for Blocked {
    fn kind(&self) -> BackendKind {
        self.0.kind()
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        self.0.supports(shortcut)
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) -> Result<(), String> {
        if bindings.is_empty() {
            Ok(())
        } else {
            Err(message())
        }
    }

    fn status(&self) -> BackendStatus {
        BackendStatus {
            backend: self.kind(),
            available: false,
            message: message(),
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        Err(error())
    }

    fn observe(&mut self, observe: Observe) -> Result<(), String> {
        if observe.all { Err(message()) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Hub;
    use crate::{BindingState, CaptureOptions, HotkeySpec};
    use std::sync::Arc;
    use std::time::Duration;

    /// A backend that must not be used.
    struct Untouched(BackendKind);

    impl Backend for Untouched {
        fn kind(&self) -> BackendKind {
            self.0
        }
        fn supports(&self, _: Shortcut) -> bool {
            true
        }
        fn apply(&mut self, _: Vec<Binding>, _: bool) -> Result<(), String> {
            panic!("{} was given shortcuts", self.0)
        }
        fn status(&self) -> BackendStatus {
            panic!("{} was asked", self.0)
        }
        fn can_observe(&self) -> Result<(), HotkeyError> {
            panic!("{} was asked", self.0)
        }
        fn observe(&mut self, _: Observe) -> Result<(), String> {
            panic!("{} was told to watch", self.0)
        }
    }

    #[test]
    fn no_backend_that_touches_the_input_is_used() {
        use BackendKind::{Evdev, MacEventTap, MacHotkey, WindowsHook, WindowsHotkey, X11};
        for kind in [
            Evdev,
            X11,
            WindowsHotkey,
            WindowsHook,
            MacHotkey,
            MacEventTap,
        ] {
            let hub = Arc::new(Hub::new());
            hub.set_backends(block(vec![Box::new(Untouched(kind))]));
            let spec = HotkeySpec::new("a", "Ctrl+F9".parse().unwrap(), "test");
            hub.update(false, |router, _| router.insert(spec, vec![kind]))
                .unwrap();
            assert!(hub.wait_settled(Duration::from_secs(5)));
            let (bindings, backends, problem) = hub.status();
            assert_eq!(bindings[0].state, BindingState::Failed);
            assert!(bindings[0].reason.contains(NO_INPUT_DEVICES_ENV));
            assert!(!backends[0].available);
            assert_eq!(problem, Some(error()));
            assert_eq!(hub.raw_events().err(), Some(error()));
            let options = CaptureOptions::new(Duration::ZERO);
            assert_eq!(hub.capture(options, |_| ()), Err(error()));
            hub.close();
        }
    }

    #[test]
    fn the_portal_stays() {
        assert!(!touches_input(BackendKind::Portal));
        let kept = block(vec![Box::new(Untouched(BackendKind::Portal))]);
        assert!(kept[0].supports("Ctrl+F9".parse().unwrap()));
        let panics = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| kept[0].status()));
        assert!(panics.is_err(), "it was replaced");
    }
}
