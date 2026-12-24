//! The state shared by the manager and the threads of the backends.

use crate::matcher::{CaptureFilter, CaptureStep};
use crate::router::{BackendState, Binding, Router};
use crate::types::{BackendStatus, BindingStatus, CaptureProgress, HotkeyEvent, HotkeyState};
use crate::{BackendKind, CaptureOptions, HotkeyError, RawEvent};
use deck_core::bus::Bus;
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
    fn apply(&mut self, bindings: Vec<Binding>, prune: bool);

    /// Whether it can be used on this system.
    fn status(&self) -> BackendStatus;

    /// Whether it can see every key and button right now.
    fn can_observe(&self) -> Result<(), HotkeyError>;

    /// Asks the user for the permission that [`Self::can_observe`] lacks, if that is possible.
    fn ask_to_observe(&self) {}

    /// Starts or stops passing on everything.
    fn observe(&mut self, _observe: Observe) {}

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
}

impl Hub {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            settled: Condvar::new(),
            events: Bus::with_capacity(EVENT_QUEUE),
            raw: Bus::with_capacity(EVENT_QUEUE),
            changes: Bus::with_capacity(1024),
        }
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

    /// Waits until no backend is still starting. False when that takes longer than `timeout`.
    pub fn wait_settled(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.lock();
        while !inner.router.is_settled() {
            if self.settled.wait_until(&mut inner, deadline).timed_out() {
                return inner.router.is_settled();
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

    pub fn report(&self, kind: BackendKind, token: u64, state: BackendState) {
        let mut inner = self.inner.lock();
        inner.router.report(kind, token, state);
        self.settle(inner);
    }

    /// A binding went down or up.
    pub fn input(&self, kind: BackendKind, token: u64, down: bool, at: Instant) {
        let mut inner = self.inner.lock();
        let quiet = inner.quiet_until.is_some_and(|until| at < until);
        let muted = inner.capture.is_some() || quiet || inner.closed;
        inner.router.input(kind, token, down, at, muted);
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
        let deadline = Instant::now() + options.timeout;
        loop {
            match updates.recv_deadline(deadline) {
                Ok(CaptureProgress::Held(held)) => on_held(held),
                Ok(CaptureProgress::Done(result)) => return result,
                Err(flume::RecvTimeoutError::Disconnected) => return Err(HotkeyError::Closed),
                Err(flume::RecvTimeoutError::Timeout) => {
                    let mut inner = self.inner.lock();
                    if (inner.capture.as_ref()).is_some_and(|capture| capture.number == number) {
                        end_capture(&mut inner, Err(HotkeyError::TimedOut));
                    }
                    self.settle(inner);
                    // Now there is a result, perhaps one that came in at the last moment.
                }
            }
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
        self.settle(inner);
        Ok(receiver)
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
        let inner = &mut *guard;
        for event in inner.router.take_events() {
            self.events.publish(event);
        }
        let prune = std::mem::take(&mut inner.prune);
        let dirty = inner.router.take_dirty();
        for backend in &mut inner.backends {
            if prune || dirty.contains(&backend.kind()) {
                let bindings = inner.router.bindings_of(backend.kind());
                backend.apply(bindings, prune);
            }
        }
        if inner.raw_backend.is_some() && self.raw.subscriber_count() == 0 {
            inner.raw_backend = None;
        }
        update_observers(inner);
        for status in inner.router.take_changed() {
            self.changes.publish(status);
        }
        if inner.router.is_settled() {
            self.settled.notify_all();
        }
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

fn update_observers(inner: &mut Inner) {
    for backend in &mut inner.backends {
        let kind = backend.kind();
        let capture = (inner.capture.as_ref()).filter(|capture| capture.backend == kind);
        let wanted = Observe {
            all: capture.is_some() || inner.raw_backend == Some(kind),
            exclusive: capture.is_some_and(|capture| capture.exclusive),
        };
        let known = inner.observing.iter_mut().find(|(known, _)| *known == kind);
        match known {
            Some((_, told)) if *told == wanted => {}
            Some((_, told)) => {
                *told = wanted;
                backend.observe(wanted);
            }
            None if wanted == Observe::default() => {}
            None => {
                inner.observing.push((kind, wanted));
                backend.observe(wanted);
            }
        }
    }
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
    }

    impl Backend for Fake {
        fn kind(&self) -> BackendKind {
            self.kind
        }
        fn supports(&self, _: Shortcut) -> bool {
            true
        }
        fn apply(&mut self, bindings: Vec<Binding>, prune: bool) {
            let ids: Vec<_> = bindings
                .iter()
                .map(|b| format!("{}{}", b.id, b.token))
                .collect();
            let prune = if prune { " prune" } else { "" };
            let _ = self.told.send(format!("apply {}{prune}", ids.join(",")));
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
        fn observe(&mut self, observe: Observe) {
            let _ = self
                .told
                .send(format!("observe {} {}", observe.all, observe.exclusive));
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.told.send("drop".into());
        }
    }

    const KIND: BackendKind = BackendKind::Evdev;

    fn hub(blind: bool) -> (Arc<Hub>, Receiver<String>) {
        let (told, rx) = flume::unbounded();
        let hub = Arc::new(Hub::new());
        hub.set_backends(vec![Box::new(Fake {
            kind: KIND,
            told,
            blind,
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
}
