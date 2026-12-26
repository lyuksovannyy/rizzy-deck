//! The state shared by the manager and the threads of the backends.

use crate::matcher::{CaptureFilter, CaptureStep};
use crate::router::{BackendState, Binding, Router};
use crate::types::{
    BackendStatus, BindingStatus, CaptureProgress, HotkeyEvent, HotkeyState, KeyUse,
};
use crate::{BackendKind, CaptureOptions, HotkeyError, RawEvent};
use deck_core::bus::Bus;
use deck_core::injected::{Keys, OwnInput};
use deck_core::keys::Modifiers;
use deck_core::shortcut::{Shortcut, Trigger};
use flume::{Receiver, Sender};
use parking_lot::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How many events a subscriber may fall behind before it misses some. Losing a release would
/// leave a push-to-talk key stuck, so this is far more than anyone can type.
const EVENT_QUEUE: usize = 1 << 16;
/// Backends that hear of a press from another process can report it after the recording that
/// ended with it.
const QUIET_AFTER_CAPTURE: Duration = Duration::from_millis(300);

/// What a backend passes on besides its bindings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Observe {
    /// Every key and button, through [`Hub::observed`].
    pub all: bool,
    /// Keep them from other programs.
    pub exclusive: bool,
}

/// One way to get shortcuts.
///
/// The hub calls these with its lock held: they must return at once and never call the hub. The
/// work belongs on a thread of the backend. Dropping a backend ends it and waits for its thread.
pub(crate) trait Backend: Send {
    fn kind(&self) -> BackendKind;

    /// Whether it could serve this shortcut at all.
    fn supports(&self, shortcut: Shortcut) -> bool;

    /// The bindings it is to serve from now on. It reports on each of them.
    ///
    /// With `prune` these are all there will be, and leftovers of earlier runs can go.
    ///
    /// An error, a sentence for the user, means that nobody is there to serve or report on them.
    fn apply(&mut self, bindings: Vec<Binding>, prune: bool) -> Result<(), String>;

    /// Whether it can be used on this system.
    fn status(&self) -> BackendStatus;

    /// Whether it can see every key and button right now.
    fn can_observe(&self) -> Result<(), HotkeyError>;

    /// Asks the user for the permission that [`Self::can_observe`] lacks, if that is possible.
    fn ask_to_observe(&self) {}

    /// Starts or stops passing on everything. The error is as for [`Self::apply`].
    fn observe(&mut self, _observe: Observe) -> Result<(), String> {
        Ok(())
    }

    /// The name by which the desktop knows the binding with this id. `None` if no desktop does.
    fn desktop_id(&self, _id: &str) -> Option<String> {
        None
    }

    /// Opens the desktop's settings for these shortcuts. `None` if it has none.
    fn open_settings(&mut self) -> Option<Receiver<Result<(), HotkeyError>>> {
        None
    }
}

struct Capture {
    /// Tells it from the next one.
    number: u64,
    backend: BackendKind,
    filter: CaptureFilter,
    exclusive: bool,
    progress: Sender<CaptureProgress>,
}

#[derive(Default)]
struct Inner {
    router: Router,
    /// Best first.
    backends: Vec<Box<dyn Backend>>,
    capture: Option<Capture>,
    captures: u64,
    quiet_until: Option<Instant>,
    /// The backend that feeds the raw events, and what it was last told.
    raw_backend: Option<BackendKind>,
    observing: Vec<(BackendKind, Observe)>,
    prune: bool,
    closed: bool,
}

pub(crate) struct Hub {
    inner: Mutex<Inner>,
    settled: Condvar,
    events: Bus<HotkeyEvent>,
    raw: Bus<RawEvent>,
    changes: Bus<BindingStatus>,
    /// Tells the keys that the deck presses.
    own: OwnInput,
}

impl Hub {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_own_input(OwnInput::default())
    }

    pub fn with_own_input(own: OwnInput) -> Self {
        Self {
            own,
            inner: Mutex::new(Inner::default()),
            settled: Condvar::new(),
            events: Bus::with_capacity(EVENT_QUEUE),
            raw: Bus::with_capacity(EVENT_QUEUE),
            changes: Bus::with_capacity(1024),
        }
    }

    /// The keys that the deck presses. For the backends, which say what is in force and lift it.
    pub fn own_input(&self) -> &OwnInput {
        &self.own
    }

    pub fn set_backends(&self, backends: Vec<Box<dyn Backend>>) {
        self.inner.lock().backends = backends;
    }

    pub fn events(&self) -> Receiver<HotkeyEvent> {
        self.events.subscribe()
    }

    pub fn changes(&self) -> Receiver<BindingStatus> {
        self.changes.subscribe()
    }

    /// Runs `change` and passes on what it caused. `prune` is for [`Backend::apply`].
    pub fn update<R>(
        &self,
        prune: bool,
        change: impl FnOnce(&mut Router, &[Box<dyn Backend>]) -> R,
    ) -> Result<R, HotkeyError> {
        let mut inner = self.inner.lock();
        if inner.closed {
            return Err(HotkeyError::Closed);
        }
        let Inner {
            router, backends, ..
        } = &mut *inner;
        let result = change(router, backends);
        inner.prune = prune;
        self.settle(inner);
        Ok(result)
    }

    pub fn status(&self) -> (Vec<BindingStatus>, Vec<BackendStatus>, Option<HotkeyError>) {
        let inner = self.inner.lock();
        let backends = inner.backends.iter().map(|backend| backend.status());
        (
            inner.router.status(),
            backends.collect(),
            observer(&inner).err(),
        )
    }

    /// See [`HotkeyManager::uses_of`](crate::HotkeyManager::uses_of).
    pub fn uses_of(&self, shortcut: Shortcut) -> Vec<KeyUse> {
        let bindings = self.inner.lock().router.tokens();
        let use_of = |(id, token, keys): (String, u64, Vec<Shortcut>)| {
            let known = match self.own.keys_of(token) {
                Some(Keys::Known(known)) => known,
                Some(Keys::Unknown) => return None,
                // Watched rather than registered.
                None => keys,
            };
            if !known.iter().any(|it| it.trigger == shortcut.trigger) {
                return None;
            }
            Some(KeyUse {
                id,
                effect: self.own.effect(Some(token))?,
                is_exact: known.contains(&shortcut),
            })
        };
        bindings.into_iter().filter_map(use_of).collect()
    }

    /// See [`HotkeyManager::desktop_id`](crate::HotkeyManager::desktop_id).
    pub fn desktop_id(&self, id: &str) -> Option<String> {
        let inner = self.inner.lock();
        (inner.backends.iter()).find_map(|backend| backend.desktop_id(id))
    }

    #[cfg(test)]
    pub fn status_of_bindings(&self) -> Vec<BindingStatus> {
        self.inner.lock().router.status()
    }

    /// Waits until no backend is still starting. False when that takes longer than `timeout`.
    pub fn wait_settled(&self, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        let mut inner = self.inner.lock();
        while !inner.router.is_settled() {
            match deadline {
                Some(deadline) => {
                    if self.settled.wait_until(&mut inner, deadline).timed_out() {
                        return inner.router.is_settled();
                    }
                }
                // Further away than the clock can tell.
                None => self.settled.wait(&mut inner),
            }
        }
        true
    }

    pub fn open_settings(&self) -> Result<(), HotkeyError> {
        let answer = (self.inner.lock().backends)
            .iter_mut()
            .find_map(|backend| backend.open_settings());
        let Some(answer) = answer else {
            return Err(deck_core::platform::PlatformError::unsupported(
                "Changing shortcuts in the desktop's settings",
                "change them in this app instead",
            )
            .into());
        };
        answer.recv().unwrap_or(Err(HotkeyError::Closed))
    }

    // For the backends.

    /// Moves bindings to another backend, see [`Router::prefer`], and waits until it serves them all.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub fn move_to(&self, kind: BackendKind, tokens: &[u64], timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.lock();
        for token in tokens {
            inner.router.prefer(*token, kind);
        }
        self.pass_on(&mut inner);
        while !inner.router.is_settled() {
            if self.settled.wait_until(&mut inner, deadline).timed_out() {
                break;
            }
        }
        let mut tokens = tokens.iter();
        tokens.all(|token| inner.router.serving(*token) == Some(kind))
    }

    pub fn report(&self, kind: BackendKind, token: u64, state: BackendState) {
        let mut inner = self.inner.lock();
        inner.router.report(kind, token, state);
        self.settle(inner);
    }

    /// A binding went down or up.
    pub fn input(&self, kind: BackendKind, token: u64, down: bool, at: Instant) {
        self.reported(kind, token, down, at, None);
    }

    /// [`Self::input`] with the time that the system gives, by its own clock. The press of a key that
    /// the deck itself sent ends here, also while the shortcuts are muted. A release always counts:
    /// without a press before it, it does nothing. False if it was one of our own.
    pub fn reported(
        &self,
        kind: BackendKind,
        token: u64,
        down: bool,
        at: Instant,
        time: Option<u32>,
    ) -> bool {
        if !down {
            self.own.released(token);
        } else if self.own.is_echo(token, time) {
            log::debug!("a key of our own came back from {kind}");
            return false;
        }
        let mut inner = self.inner.lock();
        let quiet = inner.quiet_until.is_some_and(|until| at < until);
        let muted = inner.capture.is_some() || quiet || inner.closed;
        inner.router.input(kind, token, down, at, muted);
        self.settle(inner);
        true
    }

    /// The backend cannot pass on everything after all. `why` is a sentence for the user.
    pub fn cannot_observe(&self, kind: BackendKind, why: &str) {
        let mut inner = self.inner.lock();
        stop_observing(&mut inner, kind, why);
        self.settle(inner);
    }

    /// The backend starts over and may miss releases.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn release_backend(&self, kind: BackendKind) {
        let mut inner = self.inner.lock();
        inner.router.release_backend(kind);
        self.settle(inner);
    }

    /// Any key or button, from a backend that was asked to observe. `modifiers` are those held
    /// besides it. True if a recording wants it for itself: then it must not run a shortcut.
    pub fn observed(
        &self,
        kind: BackendKind,
        input: Trigger,
        down: bool,
        at: Instant,
        modifiers: Modifiers,
    ) -> bool {
        let mut inner = self.inner.lock();
        if inner.raw_backend == Some(kind) {
            self.raw.publish(RawEvent {
                input,
                state: HotkeyState::from_down(down),
                at,
            });
        }
        let mut taken = false;
        if let Some(capture) = &mut inner.capture
            && capture.backend == kind
        {
            taken = true;
            let result = match capture.filter.input(input, down, modifiers) {
                CaptureStep::Ignore => None,
                CaptureStep::Held(held) => {
                    let _ = capture.progress.send(CaptureProgress::Held(held));
                    None
                }
                CaptureStep::Cancel => Some(Err(HotkeyError::Cancelled)),
                CaptureStep::Done(shortcut) => Some(Ok(shortcut)),
            };
            if let Some(result) = result {
                end_capture(&mut inner, result);
            }
        }
        self.settle(inner);
        taken
    }

    // Recording.

    /// Records a shortcut on the calling thread. `on_held` hears of the modifiers held so far.
    pub fn capture(
        &self,
        options: CaptureOptions,
        mut on_held: impl FnMut(Modifiers),
    ) -> Result<Shortcut, HotkeyError> {
        let (progress, updates) = flume::unbounded();
        // `None` is further away than the clock can tell.
        let deadline = Instant::now().checked_add(options.timeout);
        let number = {
            let mut inner = self.inner.lock();
            if inner.closed {
                return Err(HotkeyError::Closed);
            }
            if inner.capture.is_some() {
                return Err(HotkeyError::CaptureBusy);
            }
            let backend = observer(&inner).inspect_err(|_| ask_to_observe(&inner))?;
            // Someone is about to press other keys, so nothing stays held.
            inner.router.release_all();
            inner.captures += 1;
            let number = inner.captures;
            inner.capture = Some(Capture {
                number,
                backend,
                filter: CaptureFilter::new(options.modifier_keys),
                exclusive: options.exclusive,
                progress,
            });
            self.settle(inner);
            number
        };
        // `on_held` may panic, and a recording mutes every shortcut.
        let _guard = CaptureGuard { hub: self, number };
        loop {
            let update = match deadline {
                Some(deadline) => updates.recv_deadline(deadline),
                None => (updates.recv()).map_err(|_| flume::RecvTimeoutError::Disconnected),
            };
            match update {
                Ok(CaptureProgress::Held(held)) => on_held(held),
                Ok(CaptureProgress::Done(result)) => return result,
                Err(flume::RecvTimeoutError::Disconnected) => return Err(HotkeyError::Closed),
                Err(flume::RecvTimeoutError::Timeout) => {
                    self.end_capture(number, HotkeyError::TimedOut);
                    // Now there is a result, perhaps one that came in at the last moment.
                }
            }
        }
    }

    /// Ends the recording with this number, if it is still running.
    fn end_capture(&self, number: u64, why: HotkeyError) {
        let mut inner = self.inner.lock();
        if (inner.capture.as_ref()).is_some_and(|capture| capture.number == number) {
            end_capture(&mut inner, Err(why));
            self.settle(inner);
        }
    }

    pub fn cancel_capture(&self) {
        let mut inner = self.inner.lock();
        end_capture(&mut inner, Err(HotkeyError::Cancelled));
        self.settle(inner);
    }

    pub fn raw_events(&self) -> Result<Receiver<RawEvent>, HotkeyError> {
        let mut inner = self.inner.lock();
        if inner.closed {
            return Err(HotkeyError::Closed);
        }
        let backend = observer(&inner).inspect_err(|_| ask_to_observe(&inner))?;
        let receiver = self.raw.subscribe();
        inner.raw_backend = Some(backend);
        match self.pass_on(&mut inner) {
            Some(problem) if inner.raw_backend.is_none() => Err(problem),
            _ => Ok(receiver),
        }
    }

    /// Ends everything: releases what is held and stops the backends.
    pub fn close(&self) {
        let backends = {
            let mut inner = self.inner.lock();
            inner.closed = true;
            inner.router.release_all();
            end_capture(&mut inner, Err(HotkeyError::Closed));
            for event in inner.router.take_events() {
                self.events.publish(event);
            }
            std::mem::take(&mut inner.backends)
        };
        // Without the lock: their threads may be waiting for it.
        drop(backends);
    }

    /// Passes on what the last change caused, in order, and lets go of the lock.
    fn settle(&self, mut guard: MutexGuard<'_, Inner>) {
        self.pass_on(&mut guard);
    }

    /// Returns why a backend that was asked to observe cannot do so.
    fn pass_on(&self, inner: &mut Inner) -> Option<HotkeyError> {
        let mut prune = std::mem::take(&mut inner.prune);
        loop {
            for event in inner.router.take_events() {
                self.events.publish(event);
            }
            let dirty = inner.router.take_dirty();
            if dirty.is_empty() && !prune {
                break;
            }
            for backend in &mut inner.backends {
                let kind = backend.kind();
                if !prune && !dirty.contains(&kind) {
                    continue;
                }
                let bindings = inner.router.bindings_of(kind);
                let tokens: Vec<u64> = bindings.iter().map(|binding| binding.token).collect();
                if let Err(why) = backend.apply(bindings, prune) {
                    log::error!("{kind}: {why}");
                    // That can make it the turn of another backend.
                    for token in tokens {
                        let state = BackendState::Failed(why.clone());
                        inner.router.report(kind, token, state);
                    }
                }
            }
            prune = false;
        }
        if inner.raw_backend.is_some() && self.raw.subscriber_count() == 0 {
            inner.raw_backend = None;
        }
        let problem = update_observers(inner);
        for status in inner.router.take_changed() {
            self.changes.publish(status);
        }
        if inner.router.is_settled() {
            self.settled.notify_all();
        }
        problem
    }
}

/// Ends the recording when the thread that waits for it leaves, however it does.
struct CaptureGuard<'a> {
    hub: &'a Hub,
    number: u64,
}

impl Drop for CaptureGuard<'_> {
    fn drop(&mut self) {
        self.hub.end_capture(self.number, HotkeyError::Cancelled);
    }
}

/// The backend that can see everything, or why there is none.
fn observer(inner: &Inner) -> Result<BackendKind, HotkeyError> {
    let mut problem = None;
    for backend in &inner.backends {
        match backend.can_observe() {
            Ok(()) => return Ok(backend.kind()),
            // Something the user can fix is worth more than a plain no.
            Err(error @ HotkeyError::Permission { .. }) => problem = Some(error),
            Err(error) => problem = problem.or(Some(error)),
        }
    }
    Err(problem.unwrap_or_else(|| {
        deck_core::platform::PlatformError::unsupported(
            "Watching the keyboard",
            "no backend for this system",
        )
        .into()
    }))
}

/// Only when the user wants something watched, not when the status is read.
fn ask_to_observe(inner: &Inner) {
    for backend in &inner.backends {
        backend.ask_to_observe();
    }
}

fn end_capture(inner: &mut Inner, result: Result<Shortcut, HotkeyError>) {
    if let Some(capture) = inner.capture.take() {
        inner.quiet_until = Some(Instant::now() + QUIET_AFTER_CAPTURE);
        let _ = capture.progress.send(CaptureProgress::Done(result));
    }
}

/// Ends what needs this backend to see everything.
fn stop_observing(inner: &mut Inner, kind: BackendKind, why: &str) -> HotkeyError {
    let error = HotkeyError::System(why.trim_end_matches('.').to_owned());
    if (inner.capture.as_ref()).is_some_and(|capture| capture.backend == kind) {
        end_capture(inner, Err(error.clone()));
    }
    if inner.raw_backend == Some(kind) {
        log::warn!("no more raw events: {why}");
        inner.raw_backend = None;
    }
    error
}

fn update_observers(inner: &mut Inner) -> Option<HotkeyError> {
    let mut failed = Vec::new();
    for backend in &mut inner.backends {
        let kind = backend.kind();
        let capture = (inner.capture.as_ref()).filter(|capture| capture.backend == kind);
        let wanted = Observe {
            all: capture.is_some() || inner.raw_backend == Some(kind),
            exclusive: capture.is_some_and(|capture| capture.exclusive),
        };
        let known = inner.observing.iter().position(|(known, _)| *known == kind);
        let known = known.unwrap_or_else(|| {
            inner.observing.push((kind, Observe::default()));
            inner.observing.len() - 1
        });
        let told = &mut inner.observing[known].1;
        if *told == wanted {
            continue;
        }
        *told = wanted;
        if let Err(why) = backend.observe(wanted) {
            *told = Observe::default();
            failed.push((kind, why));
        }
    }
    let errors = failed
        .into_iter()
        .map(|(kind, why)| stop_observing(inner, kind, &why));
    errors.last()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HotkeySpec;
    use deck_core::keys::Key;
    use std::sync::Arc;

    /// Records what the hub tells it.
    struct Fake {
        kind: BackendKind,
        told: Sender<String>,
        blind: bool,
        /// Why it does nothing at all.
        broken: Option<String>,
    }

    impl Fake {
        fn result(&self) -> Result<(), String> {
            self.broken.clone().map_or(Ok(()), Err)
        }
    }

    impl Backend for Fake {
        fn kind(&self) -> BackendKind {
            self.kind
        }
        fn supports(&self, _: Shortcut) -> bool {
            true
        }
        fn apply(&mut self, bindings: Vec<Binding>, prune: bool) -> Result<(), String> {
            let ids: Vec<_> = bindings
                .iter()
                .map(|b| format!("{}{}", b.id, b.token))
                .collect();
            let prune = if prune { " prune" } else { "" };
            let _ = self.told.send(format!("apply {}{prune}", ids.join(",")));
            self.result()
        }
        fn status(&self) -> BackendStatus {
            BackendStatus {
                backend: self.kind,
                available: true,
                message: String::new(),
            }
        }
        fn can_observe(&self) -> Result<(), HotkeyError> {
            if self.blind {
                Err(HotkeyError::Permission {
                    problem: "Blind".into(),
                    fix: "Open your eyes.".into(),
                })
            } else {
                Ok(())
            }
        }
        fn observe(&mut self, observe: Observe) -> Result<(), String> {
            let _ = self
                .told
                .send(format!("observe {} {}", observe.all, observe.exclusive));
            self.result()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.told.send("drop".into());
        }
    }

    const KIND: BackendKind = BackendKind::X11;

    fn hub(blind: bool) -> (Arc<Hub>, Receiver<String>) {
        let (told, rx) = flume::unbounded();
        let hub = Arc::new(Hub::new());
        hub.set_backends(vec![Box::new(Fake {
            kind: KIND,
            told,
            blind,
            broken: None,
        })]);
        (hub, rx)
    }

    fn insert(hub: &Hub, id: &str, keys: &str) {
        let spec = HotkeySpec::new(id, keys.parse().unwrap(), "");
        hub.update(false, |router, _| router.insert(spec, vec![KIND]))
            .unwrap();
    }

    fn options(millis: u64) -> CaptureOptions {
        CaptureOptions::new(Duration::from_millis(millis))
    }

    fn press(hub: &Hub, key: Key, down: bool, modifiers: Modifiers) -> bool {
        hub.observed(KIND, key.into(), down, Instant::now(), modifiers)
    }

    #[test]
    fn closing_releases_what_is_held_and_drops_the_backends() {
        let (hub, told) = hub(false);
        let events = hub.events();
        insert(&hub, "a", "F9");
        assert!(!hub.wait_settled(Duration::from_millis(1)));
        hub.report(KIND, 1, BackendState::Active(None));
        assert!(hub.wait_settled(Duration::ZERO));
        hub.input(KIND, 1, true, Instant::now());
        hub.close();
        hub.input(KIND, 1, true, Instant::now());
        let states: Vec<_> = events.drain().map(|event| event.state).collect();
        assert_eq!(states, [HotkeyState::Pressed, HotkeyState::Released]);
        assert_eq!(told.drain().collect::<Vec<_>>(), ["apply a1", "drop"]);
        assert!(matches!(
            hub.update(false, |_, _| ()),
            Err(HotkeyError::Closed)
        ));
        assert_eq!(hub.capture(options(1), |_| ()), Err(HotkeyError::Closed));
    }

    #[test]
    fn moving_a_binding_waits_for_the_other_backend_and_keeps_it_held() {
        let (hub, _told) = hub(false);
        let events = hub.events();
        let (one, other) = (BackendKind::MacHotkey, BackendKind::MacEventTap);
        let spec = HotkeySpec::new("a", "F13".parse().unwrap(), "");
        hub.update(false, |router, _| router.insert(spec, vec![one, other]))
            .unwrap();
        hub.report(one, 1, BackendState::Active(None));
        hub.input(one, 1, true, Instant::now());
        assert!(!hub.move_to(other, &[1], Duration::ZERO), "not yet");
        let backend = Arc::clone(&hub);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            backend.report(other, 1, BackendState::Active(None));
        });
        assert!(hub.move_to(other, &[1], Duration::from_secs(10)));
        thread.join().unwrap();
        hub.input(other, 1, false, Instant::now());
        let states: Vec<_> = events.drain().map(|event| event.state).collect();
        assert_eq!(states, [HotkeyState::Pressed, HotkeyState::Released]);
        // One that is gone cannot be moved.
        assert!(!hub.move_to(other, &[7], Duration::ZERO));
    }

    #[test]
    fn records_a_shortcut_without_running_it() {
        let (hub, told) = hub(false);
        let events = hub.events();
        insert(&hub, "a", "Ctrl+F9");
        hub.report(KIND, 1, BackendState::Active(None));
        let other = Arc::clone(&hub);
        let thread = std::thread::spawn(move || {
            let mut held = Vec::new();
            let result = other.capture(options(5000), |now| held.push(now));
            (result, held)
        });
        while told.recv().unwrap() != "observe true false" {}
        assert_eq!(
            hub.capture(options(1), |_| ()),
            Err(HotkeyError::CaptureBusy)
        );
        assert!(press(&hub, Key::ControlLeft, true, Modifiers::NONE));
        assert!(press(&hub, Key::F9, true, Modifiers::CTRL));
        // The binding itself hears of the press only now.
        hub.input(KIND, 1, true, Instant::now());
        let (result, held) = thread.join().unwrap();
        assert_eq!(result, Ok("Ctrl+F9".parse().unwrap()));
        assert_eq!(held, [Modifiers::CTRL]);
        assert_eq!(told.recv().unwrap(), "observe false false");
        assert!(events.is_empty());
        assert!(!press(&hub, Key::F9, false, Modifiers::CTRL));
    }

    #[test]
    fn a_recording_ends_by_itself_or_when_cancelled() {
        let (hub, told) = hub(false);
        assert_eq!(hub.capture(options(5), |_| ()), Err(HotkeyError::TimedOut));
        told.drain();
        let other = Arc::clone(&hub);
        let thread = std::thread::spawn(move || other.capture(options(5000), |_| ()));
        told.recv().unwrap();
        hub.cancel_capture();
        assert_eq!(thread.join().unwrap(), Err(HotkeyError::Cancelled));
    }

    #[test]
    fn raw_events_flow_while_someone_listens() {
        let (hub, told) = hub(false);
        let raw = hub.raw_events().unwrap();
        assert_eq!(told.recv().unwrap(), "observe true false");
        assert!(!press(&hub, Key::A, true, Modifiers::NONE));
        assert_eq!(raw.recv().unwrap().input, Trigger::Key(Key::A));
        drop(raw);
        press(&hub, Key::A, false, Modifiers::NONE);
        assert_eq!(told.recv().unwrap(), "observe false false");
    }

    #[test]
    fn says_what_is_missing_to_record() {
        let (hub, _told) = hub(true);
        let error = hub.capture(options(1), |_| ()).unwrap_err();
        assert_eq!(error.to_string(), "Blind. Open your eyes.");
        assert!(hub.raw_events().is_err());
        assert_eq!(hub.status().2, Some(error));
    }

    #[test]
    fn replacing_everything_prunes_even_without_changes() {
        let (hub, told) = hub(false);
        insert(&hub, "a", "F9");
        hub.update(true, |_, _| ()).unwrap();
        hub.update(false, |_, _| ()).unwrap();
        let told: Vec<_> = told.drain().collect();
        assert_eq!(told, ["apply a1", "apply a1 prune"]);
    }

    #[test]
    fn a_backend_that_cannot_start_hands_over_to_the_next() {
        let (told, _rx) = flume::unbounded();
        let hub = Hub::new();
        let fake = |kind, broken: Option<&str>| -> Box<dyn Backend> {
            Box::new(Fake {
                kind,
                told: told.clone(),
                blind: false,
                broken: broken.map(str::to_owned),
            })
        };
        let (first, second) = (BackendKind::Portal, BackendKind::X11);
        hub.set_backends(vec![fake(first, Some("No thread.")), fake(second, None)]);
        let spec = HotkeySpec::new("a", "F9".parse().unwrap(), "");
        hub.update(false, |router, _| router.insert(spec, vec![first, second]))
            .unwrap();
        hub.report(second, 1, BackendState::Active(None));
        assert!(hub.wait_settled(Duration::MAX));
        let status = &hub.status_of_bindings()[0];
        assert_eq!(status.backend, Some(second));
        assert!(status.reason.starts_with("No thread."), "{status:?}");

        let error = HotkeyError::System("No thread".into());
        assert_eq!(hub.capture(options(5000), |_| ()), Err(error.clone()));
        assert_eq!(hub.raw_events().err(), Some(error));
    }

    #[test]
    fn a_recording_can_wait_forever() {
        let (hub, told) = hub(false);
        let other = Arc::clone(&hub);
        let options = CaptureOptions::new(Duration::MAX);
        let thread = std::thread::spawn(move || other.capture(options, |_| ()));
        while told.recv().unwrap() != "observe true false" {}
        press(&hub, Key::F9, true, Modifiers::NONE);
        assert_eq!(thread.join().unwrap(), Ok("F9".parse().unwrap()));
        assert!(hub.wait_settled(Duration::MAX));
    }

    #[test]
    fn a_panic_while_recording_does_not_mute_the_shortcuts() {
        let (hub, told) = hub(false);
        let events = hub.events();
        insert(&hub, "a", "F9");
        hub.report(KIND, 1, BackendState::Active(None));
        let other = Arc::clone(&hub);
        let thread = std::thread::spawn(move || other.capture(options(5000), |_| panic!("test")));
        while told.recv().unwrap() != "observe true false" {}
        press(&hub, Key::ControlLeft, true, Modifiers::NONE);
        assert!(thread.join().is_err());
        assert_eq!(told.recv().unwrap(), "observe false false");
        hub.input(KIND, 1, true, Instant::now() + QUIET_AFTER_CAPTURE);
        assert_eq!(events.len(), 1);
        assert_eq!(hub.capture(options(1), |_| ()), Err(HotkeyError::TimedOut));
    }
}
