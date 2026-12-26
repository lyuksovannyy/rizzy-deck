//! The public entry point.

use crate::hub::Hub;
use crate::types::{BindingStatus, HotkeyEvent, HotkeyStatus, KeyUse, RawEvent, is_observed_only};
use crate::{BackendKind, CaptureOptions, HotkeyConfig, HotkeyError, HotkeySpec, MoreModifiers};
use deck_core::keys::Modifiers;
use deck_core::platform::{NO_INPUT_DEVICES_ENV, PlatformError, input_devices_allowed};
use deck_core::shortcut::Shortcut;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Registers system-wide shortcuts and reports when they are pressed and released.
///
/// All methods take `&self` and can be called from any thread; put the manager in an [`Arc`] to
/// share it. Dropping it releases what is held and gives every shortcut back.
pub struct HotkeyManager {
    hub: Arc<Hub>,
    config: HotkeyConfig,
    /// See [`Self::more_modifiers`].
    pub(crate) how_more: MoreModifiers,
}

impl HotkeyManager {
    /// Starts the backends of this system.
    ///
    /// This does not fail: what is missing shows in [`Self::status`], and may still turn up (a
    /// permission granted later, a portal that starts).
    pub fn new(config: HotkeyConfig) -> Self {
        Self::with_backends(config, |hub, config| {
            let backends = crate::platform::backends(hub, config);
            if input_devices_allowed() {
                return backends;
            }
            log::info!("shortcuts only come from the desktop: {NO_INPUT_DEVICES_ENV} is set");
            crate::blocked::block(backends)
        })
    }

    pub(crate) fn with_backends(
        config: HotkeyConfig,
        open: impl FnOnce(&Arc<Hub>, &HotkeyConfig) -> Vec<Box<dyn crate::hub::Backend>>,
    ) -> Self {
        let hub = Arc::new(Hub::with_own_input(config.own_input.clone()));
        let backends = open(&hub, &config);
        hub.set_backends(backends);
        Self {
            hub,
            config,
            how_more: crate::more_modifiers(),
        }
    }

    /// Registers a shortcut, or changes the one with this id.
    ///
    /// It returns before the system has answered; see [`Self::status`],
    /// [`Self::status_changes`] and [`Self::wait_settled`]. An error means that the shortcut can
    /// never work, and an earlier one with this id stays as it is.
    ///
    /// Shortcuts registered in quick succession reach the desktop together, so the user is asked
    /// about them once.
    pub fn register(
        &self,
        id: impl Into<String>,
        shortcut: Shortcut,
        description: impl Into<String>,
    ) -> Result<(), HotkeyError> {
        let spec = HotkeySpec::new(id, shortcut, description);
        self.hub.update(false, |router, backends| {
            router.check(&spec, self.config.allow_any_shortcut)?;
            let candidates = candidates(backends, &spec)?;
            router.insert(spec, candidates);
            Ok(())
        })?
    }

    /// Removes a shortcut, also from the desktop's list. False if there is none with this id.
    ///
    /// If it is held, [`HotkeyState::Released`](crate::HotkeyState::Released) follows.
    pub fn unregister(&self, id: &str) -> bool {
        self.hub
            .update(false, |router, _| router.remove(id))
            .unwrap_or(false)
    }

    /// Makes these the only shortcuts and forgets every other one, also those the desktop still
    /// lists from earlier runs. Unchanged ones are not interrupted.
    ///
    /// Returns the ones that could not be registered and why.
    pub fn replace_all(
        &self,
        specs: impl IntoIterator<Item = HotkeySpec>,
    ) -> Vec<(HotkeySpec, HotkeyError)> {
        let specs: Vec<HotkeySpec> = specs.into_iter().collect();
        let update = self.hub.update(true, |router, backends| {
            // Changed ones go first, so that two bindings can trade their shortcuts.
            let unchanged = |status: &BindingStatus| {
                (specs.iter()).any(|spec| {
                    spec.id == status.id
                        && spec.shortcut == status.shortcut
                        && spec.also == status.also
                })
            };
            let statuses = router.status();
            let keep = statuses.into_iter().filter(unchanged);
            let mut keep: BTreeSet<String> = keep.map(|status| status.id).collect();
            router.retain(&keep);
            let mut refused = Vec::new();
            for spec in specs.iter().cloned() {
                let result = router
                    .check(&spec, self.config.allow_any_shortcut)
                    .and_then(|()| candidates(backends, &spec));
                match result {
                    Ok(candidates) => {
                        keep.insert(spec.id.clone());
                        router.insert(spec, candidates);
                    }
                    Err(error) => refused.push((spec, error)),
                }
            }
            refused
        });
        update.unwrap_or_else(|error| {
            let all = specs.iter().cloned();
            all.map(|spec| (spec, error.clone())).collect()
        })
    }

    /// Presses and releases from now on. Every receiver gets all of them.
    pub fn events(&self) -> flume::Receiver<HotkeyEvent> {
        self.hub.events()
    }

    /// How every binding and backend is doing. It may look at the system, so do not call it for
    /// every frame.
    pub fn status(&self) -> HotkeyStatus {
        let (bindings, backends, problem) = self.hub.status();
        HotkeyStatus {
            bindings,
            backends,
            capture_problem: problem.map(|problem| problem.to_string()),
        }
    }

    /// The bindings that belong to these keys, for when the deck itself presses them: with the keys that
    /// the system really has for each, as far as they are known. Also those that only have the same key
    /// with other modifiers. It does not ask the system.
    pub fn uses_of(&self, shortcut: Shortcut) -> Vec<KeyUse> {
        self.hub.uses_of(shortcut)
    }

    /// The name by which the desktop knows the binding with this id, for the configuration of a desktop
    /// where the user assigns the keys there. It is the former one for a binding that was renamed since
    /// it was registered first. `None` where no desktop has a say. Cheap.
    pub fn desktop_id(&self, id: &str) -> Option<String> {
        self.hub.desktop_id(id)
    }

    /// The new status of each binding that changes, such as when the user edits its keys in the
    /// desktop's settings.
    pub fn status_changes(&self) -> flume::Receiver<BindingStatus> {
        self.hub.changes()
    }

    /// Waits until the system has answered for every binding. False when that takes longer than
    /// `timeout`. A question to the user counts as an answer.
    pub fn wait_settled(&self, timeout: Duration) -> bool {
        self.hub.wait_settled(timeout)
    }

    /// Waits for the user to press a new shortcut and returns it. It blocks, so call it on a
    /// thread of its own.
    ///
    /// Esc cancels. Plain left and right clicks are ignored, so that the user can reach a cancel
    /// button. No registered shortcut runs meanwhile. The result may be one that
    /// [`Self::register`] refuses; ask [`Shortcut::is_valid_global`].
    ///
    /// # Errors
    ///
    /// Besides [`HotkeyError::Cancelled`] and [`HotkeyError::TimedOut`], an error that says what
    /// is missing where the keyboard cannot be watched, such as on Wayland. The app's own window
    /// can then record the keys while it has the focus.
    pub fn capture_next(&self, timeout: Duration) -> Result<Shortcut, HotkeyError> {
        self.hub.capture(CaptureOptions::new(timeout), |_| ())
    }

    /// [`Self::capture_next`] with options. `on_held` is called on this thread with the modifiers
    /// held so far, to show them.
    pub fn capture_with(
        &self,
        options: CaptureOptions,
        on_held: impl FnMut(Modifiers),
    ) -> Result<Shortcut, HotkeyError> {
        self.hub.capture(options, on_held)
    }

    /// Ends a running [`Self::capture_next`] with [`HotkeyError::Cancelled`].
    pub fn cancel_capture(&self) {
        self.hub.cancel_capture();
    }

    /// Every key and mouse button from now on, for a macro recorder.
    ///
    /// The backend reads all input only while a receiver exists; the rest of the time it asks the
    /// system for no more than the shortcuts need, where the system lets it. It notices a dropped
    /// receiver at the next key.
    pub fn raw_events(&self) -> Result<flume::Receiver<RawEvent>, HotkeyError> {
        self.hub.raw_events()
    }

    /// Opens the desktop's own settings for the shortcuts registered with it. Only some Linux
    /// desktops have that (portal version 2).
    pub fn open_desktop_settings(&self) -> Result<(), HotkeyError> {
        self.hub.open_settings()
    }

    /// How shortcuts get [further keys](HotkeySpec::also) here.
    pub fn more_modifiers(&self) -> MoreModifiers {
        self.how_more
    }

    /// The configuration it was made with.
    pub fn config(&self) -> &HotkeyConfig {
        &self.config
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.hub.close();
    }
}

impl fmt::Debug for HotkeyManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HotkeyManager")
            .field("app_id", &self.config.app_id)
            .finish_non_exhaustive()
    }
}

fn candidates(
    backends: &[Box<dyn crate::hub::Backend>],
    spec: &HotkeySpec,
) -> Result<Vec<BackendKind>, HotkeyError> {
    let shortcut = spec.shortcut;
    let mut kinds: Vec<BackendKind> = backends
        .iter()
        .filter(|backend| backend.supports(shortcut))
        .map(|backend| backend.kind())
        .collect();
    if kinds.is_empty() {
        return Err(not_supported(backends.iter().map(|it| it.kind()), shortcut));
    }
    prefer(&mut kinds, spec);
    Ok(kinds)
}

/// Why none of the backends of this system can serve a shortcut.
fn not_supported(
    mut backends: impl Iterator<Item = BackendKind>,
    shortcut: Shortcut,
) -> HotkeyError {
    if is_observed_only(shortcut) && backends.any(|kind| kind == BackendKind::Portal) {
        return HotkeyError::KeysOnly { shortcut };
    }
    PlatformError::unsupported(
        format!("The shortcut {shortcut}"),
        "no way to register it here; choose another key",
    )
    .into()
}

/// Puts the backends that leave the keys to the focused program first, if that is wanted.
fn prefer(kinds: &mut [BackendKind], spec: &HotkeySpec) {
    if spec.pass_through {
        // A stable sort: among equals the order stays.
        kinds.sort_by_key(|kind| kind.consumes(spec.shortcut, true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_to_pass_on_go_to_a_backend_that_only_watches() {
        use BackendKind::{Portal, WindowsHook, X11};
        let order = |pass_through| {
            let spec = HotkeySpec::new("a", "Ctrl+F9".parse().unwrap(), "test");
            // Never together on one system; what counts here is only their order.
            let mut kinds = [Portal, X11, WindowsHook];
            prefer(&mut kinds, &spec.with_pass_through(pass_through));
            kinds
        };
        assert_eq!(order(false), [Portal, X11, WindowsHook]);
        assert_eq!(order(true), [X11, WindowsHook, Portal]);
    }

    #[test]
    fn says_what_the_desktop_does_not_take() {
        let why = |kind, keys: &str| {
            not_supported(std::iter::once(kind), keys.parse().unwrap()).to_string()
        };
        let mouse = why(BackendKind::Portal, "Mouse4");
        assert!(mouse.starts_with("Mouse buttons do not work"), "{mouse}");
        let modifier = why(BackendKind::Portal, "ControlRight");
        assert!(
            modifier.starts_with("Modifier keys alone do not"),
            "{modifier}"
        );
        for text in [mouse, modifier] {
            assert!(text.contains("only the desktop"), "{text}");
        }
        // There the button itself is the problem.
        assert!(why(BackendKind::X11, "Mouse5").contains("Mouse5"));
    }
}
