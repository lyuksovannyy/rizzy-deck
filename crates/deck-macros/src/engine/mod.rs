//! Running macros.
//!
//! # Lifecycle
//!
//! While a macro is active it has one worker thread, which takes it through every phase in order:
//! check the focused app, run the press actions, wait for the release of a held macro, let go of
//! what is still held, run the release actions, let go again. Because one thread does all of it,
//! two runs of a macro never overlap and release actions never start before the press actions are
//! over. A press that arrives in between is counted, and the same thread serves it next.
//!
//! # When a run stops
//!
//! A release, or the second press of a toggle, takes effect at the next *wait*: a delay, a pause
//! between typed characters, a program being waited for, or the start of another round of a repeat.
//! Everything up to the first wait therefore happens however short the press was. Taps held for up
//! to [`ATOMIC_HOLD_MS`] and up to [`ATOMIC_CLICKS`] clicks in a row are not cut short. The release phase is cut short the same way
//! when the shortcut is pressed again: a push to talk that mutes 200 ms after the release stays
//! open when it is pressed within that time. That only happens for a press that counts: when the
//! focused app rules it out, the release actions run again from the start.
//!
//! [`MacroEngine::stop`] and [`MacroEngine::cancel`] take effect at the next action and in the
//! middle of any wait. After a stop the release actions still run, because they are what undoes the
//! press actions. A stop that comes while they are running makes them hurry instead: all of them
//! happen, but nothing waits any more and repeats end with the round they are in. Only a call to the
//! host that does not return can then keep the macro active, and only a cancel ends that.
//!
//! # Held keys
//!
//! Every key and button that went down is on record until it goes up. What a run leaves down is
//! released when its press phase ends and when its release phase ends, also after an error, a panic
//! in the host or the drop of the engine; and once a phase is stopped it cannot press anything more.
//! When two macros hold the same key it goes up with the last of them.
//!
//! A release the [`InputSink`] fails or panics at stays on record as well. It is tried again
//! whenever any macro lets go of its keys and with [`MacroEngine::stop_all`],
//! [`MacroEngine::cancel_all`] and the drop of the engine.
//!
//! # Releases are never filtered
//!
//! Only presses are checked against the [target apps](crate::Macro::target_apps). pushie once
//! checked releases too, and a full-screen game that confused the detection of the focused app for
//! a moment made it miss one. The macro then counted as pressed: the release actions never ran, so
//! the microphone stayed open, and the next press was swallowed as a repeat. A release without a
//! press is recognized without knowing the app, so there is nothing to gain from the check.

mod run;
#[cfg(test)]
mod tests;

use crate::host::{ActionError, Clock, InputSink, MacroHost, SystemClock, Waiter, wait_until};
use crate::model::{Action, ActionPath, Macro, MacroId, Phase, TriggerMode, WhileRunning};
use deck_core::bus::Bus;
use deck_core::flume::Receiver;
use deck_core::keys::{Key, MouseButton};
use parking_lot::{Condvar, Mutex, RwLock};
use run::Runner;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long a tap or click without a duration of its own holds the key or button, in milliseconds.
/// Programs that look at the keyboard once per frame can miss a shorter one.
pub const DEFAULT_TAP_MS: u64 = 12;

/// Taps held for up to this long, in milliseconds, are completed even when the macro is released in
/// the middle.
pub const ATOMIC_HOLD_MS: u64 = 50;

/// So many clicks in a row are completed even when the macro is released in the middle; a longer
/// series ends between two clicks.
pub const ATOMIC_CLICKS: u32 = 3;

/// The shortest round of an endless loop. Keeps a loop without a delay from using up a processor.
pub const MIN_LOOP_PERIOD: Duration = Duration::from_millis(1);

/// How many presses can wait for a macro with [`WhileRunning::Restart`]; more are dropped.
const MAX_PENDING: u64 = 16;

/// How long dropping the engine waits for release actions.
const DROP_TIMEOUT: Duration = Duration::from_secs(2);

/// Something that happened to a macro.
///
/// A `run` numbers the runs of a macro from 1. It starts over when the macro has been inactive.
#[derive(Debug, Clone, PartialEq)]
pub enum MacroEvent {
    /// The press actions begin.
    Started {
        /// Which macro.
        id: MacroId,
        /// Which run of it.
        run: u64,
    },
    /// A press did nothing because of the macro's target apps.
    Skipped {
        /// Which macro.
        id: MacroId,
        /// The process name of the focused app, if known.
        app: Option<String>,
    },
    /// An action begins. After the first few hundred of a run only some are reported, so that a
    /// fast loop does not crowd out other events.
    Step {
        /// Which macro.
        id: MacroId,
        /// Which run of it.
        run: u64,
        /// Which action.
        path: ActionPath,
    },
    /// An action failed; the macro continues. Reported once per action and run.
    Error {
        /// Which macro.
        id: MacroId,
        /// Which run of it.
        run: u64,
        /// Which action; `None` when it was not an action that failed.
        path: Option<ActionPath>,
        /// Why.
        error: ActionError,
    },
    /// The run is over and holds no keys.
    Finished {
        /// Which macro.
        id: MacroId,
        /// Which run of it.
        run: u64,
        /// How it ended.
        outcome: Outcome,
    },
}

impl MacroEvent {
    /// The macro it is about.
    pub fn id(&self) -> &MacroId {
        match self {
            Self::Started { id, .. }
            | Self::Skipped { id, .. }
            | Self::Step { id, .. }
            | Self::Error { id, .. }
            | Self::Finished { id, .. } => id,
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// As the macro and its shortcut wanted it.
    Completed,
    /// Its press actions were cut short, by [`MacroEngine::stop`] or by another press.
    Stopped,
    /// [`MacroEngine::cancel`], the drop of the engine or a panic ended it without release actions.
    Cancelled,
}

/// What an activation did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Activation {
    /// The macro starts, or is [skipped](MacroEvent::Skipped) if the focused app is not for it.
    Started,
    /// It starts as soon as what it is still doing ends.
    Queued,
    /// The press ends the running macro.
    Stopping,
    /// The macro is running and the press means nothing to it.
    Ignored,
}

/// Why a macro was not started.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The engine has no macro with this id.
    #[error("there is no macro {0}")]
    Unknown(MacroId),
    /// The macro is switched off.
    #[error("the macro {0} is disabled")]
    Disabled(MacroId),
    /// The system gave no thread to run it on.
    #[error("the macro could not start: {0}")]
    Thread(#[from] io::Error),
}

/// A macro that is active at the moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMacro {
    /// Which macro.
    pub id: MacroId,
    /// The phase it is in. A held macro stays in [`Phase::Press`] until the release.
    pub phase: Phase,
}

/// Runs macros. Every method can be called from any thread and returns without waiting for a macro,
/// unless its documentation says otherwise.
///
/// Dropping it [stops all macros](Self::stop_all), gives their release actions two seconds and
/// cancels what is left. The [module documentation](self) describes the details.
pub struct MacroEngine {
    inner: Arc<Inner>,
}

struct Inner {
    macros: RwLock<BTreeMap<MacroId, Arc<Macro>>>,
    /// Lock order: `sessions` before a session's `state`; `held` before a session's `state`;
    /// `sessions` and `held` never together. No lock is held during a call to the host.
    sessions: Mutex<BTreeMap<MacroId, Arc<Session>>>,
    idle: Condvar,
    held: Mutex<Vec<Hold>>,
    next_session: AtomicU64,
    sink: Arc<dyn InputSink>,
    host: Arc<dyn MacroHost>,
    clock: Arc<dyn Clock>,
    events: Bus<MacroEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    Key(Key),
    Button(MouseButton),
}

/// An input that a session holds down, in the order they went down.
struct Hold {
    input: Input,
    session: u64,
    /// Nobody wants it down any more, but releasing it has not worked yet. The session may be gone.
    stuck: bool,
}

/// An active macro and its worker.
struct Session {
    number: u64,
    id: MacroId,
    state: Mutex<State>,
    changed: Condvar,
}

/// Runs are numbered from 1, so each field that is a run number also means "and all before it".
#[derive(Default)]
struct State {
    /// The last run that was asked for.
    requested: u64,
    /// The last run whose press phase should end at a wait.
    released: u64,
    /// The last run whose press phase should end at once.
    aborted: u64,
    /// The last run whose release phase should not wait any more.
    hurried: u64,
    /// The run the worker is at, 0 before the first.
    current: u64,
    /// The phase of the current run, `None` between runs.
    phase: Option<Phase>,
    /// Runs started with [`MacroEngine::run`].
    manual: Vec<u64>,
    /// Set when the release phase of the current run was cut short for the next run, which
    /// therefore has to take place: its own release phase makes up for the cut one. The macro is the
    /// one whose release actions are due, even if it was edited or removed meanwhile.
    committed: Option<Arc<Macro>>,
    /// Ends everything at once.
    cancelled: bool,
}

/// What the worker does next.
struct NextRun {
    makro: Arc<Macro>,
    run: u64,
    manual: bool,
    /// Whether the focused app has been checked.
    permitted: bool,
}

impl State {
    /// Whether an activation is in effect that has not been released.
    fn is_on(&self) -> bool {
        self.requested > self.released
    }

    fn is_busy(&self) -> bool {
        self.phase.is_some() || self.requested > self.current
    }

    fn request(&mut self) -> Activation {
        let busy = self.is_busy();
        self.requested += 1;
        if busy {
            Activation::Queued
        } else {
            Activation::Started
        }
    }

    /// Whether `phase` of `run` should end: at once, or with `at_wait` at the next wait.
    fn halted(&self, run: u64, phase: Phase, at_wait: bool) -> bool {
        self.cancelled
            || match phase {
                Phase::Press => self.aborted >= run || (at_wait && self.released >= run),
                Phase::Release => at_wait && self.requested > run,
            }
    }

    /// Whether `phase` of `run` goes on, but without waits.
    fn is_hurried(&self, run: u64, phase: Phase) -> bool {
        phase == Phase::Release && self.hurried >= run
    }
}

/// Lets a [`Clock`] wait for the end of a phase.
struct PhaseWaiter<'a> {
    session: &'a Session,
    run: u64,
    phase: Phase,
    at_wait: bool,
}

impl Waiter for PhaseWaiter<'_> {
    fn wait(&self, timeout: Duration) -> bool {
        wait_until(&self.session.state, &self.session.changed, timeout, |s| {
            s.halted(self.run, self.phase, self.at_wait)
                || (self.at_wait && s.is_hurried(self.run, self.phase))
        })
    }
}

thread_local! {
    static IS_WORKER: Cell<bool> = const { Cell::new(false) };
}

impl MacroEngine {
    /// How many events a subscriber can fall behind before it misses some.
    pub const EVENT_CAPACITY: usize = 4096;

    /// An engine without macros, on the real clock.
    pub fn new(sink: Arc<dyn InputSink>, host: Arc<dyn MacroHost>) -> Self {
        Self::with_clock(sink, host, Arc::new(SystemClock))
    }

    /// An engine with a clock of your own.
    pub fn with_clock(
        sink: Arc<dyn InputSink>,
        host: Arc<dyn MacroHost>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                macros: RwLock::default(),
                sessions: Mutex::default(),
                idle: Condvar::new(),
                held: Mutex::default(),
                next_session: AtomicU64::new(0),
                sink,
                host,
                clock,
                events: Bus::with_capacity(Self::EVENT_CAPACITY),
            }),
        }
    }

    /// Replaces every macro. One that is running is [stopped](Self::stop) if it changed or is gone.
    pub fn set_macros(&self, macros: impl IntoIterator<Item = Macro>) {
        let new: BTreeMap<_, _> = macros
            .into_iter()
            .map(|makro| (makro.id.clone(), Arc::new(makro)))
            .collect();
        let mut macros = self.inner.macros.write();
        let old = std::mem::replace(&mut *macros, new);
        let outdated: Vec<_> = old
            .into_iter()
            .filter(|(id, makro)| macros.get(id) != Some(makro))
            .map(|(id, _)| id)
            .collect();
        drop(macros);
        for id in outdated {
            self.stop(id.as_str());
        }
    }

    /// Adds a macro or replaces the one with its id.
    ///
    /// If that one is running and different it is [stopped](Self::stop), because the release of its
    /// old shortcut may never arrive.
    pub fn insert(&self, makro: Macro) {
        let makro = Arc::new(makro);
        let old = self
            .inner
            .macros
            .write()
            .insert(makro.id.clone(), makro.clone());
        if old.is_some_and(|old| old != makro) {
            self.stop(makro.id.as_str());
        }
    }

    /// Removes a macro, [stopping](Self::stop) it if it runs. Returns whether there was one.
    pub fn remove(&self, id: &str) -> bool {
        let removed = self.inner.macros.write().remove(id).is_some();
        self.stop(id);
        removed
    }

    /// The macro with this id.
    pub fn get(&self, id: &str) -> Option<Arc<Macro>> {
        self.inner.macros.read().get(id).cloned()
    }

    /// Every macro, ordered by id.
    pub fn macros(&self) -> Vec<Arc<Macro>> {
        self.inner.macros.read().values().cloned().collect()
    }

    /// The shortcut of a macro was pressed.
    ///
    /// The focused app is looked up on the macro's own thread, so a macro that turns out not to be
    /// for it is reported as [`Activation::Started`] first and [`MacroEvent::Skipped`] later.
    pub fn activate(&self, id: &str) -> Result<Activation, EngineError> {
        self.start(id, false)
    }

    /// The shortcut of a macro was released. Does nothing unless the macro is being
    /// [held](TriggerMode::Hold), so it is fine to call it for every release. Never depends on the
    /// focused app, see the [module documentation](self).
    pub fn deactivate(&self, id: &str) {
        let holds = self
            .get(id)
            .is_some_and(|makro| matches!(makro.trigger.mode, TriggerMode::Hold { .. }));
        if !holds {
            return;
        }
        if let Some(session) = self.inner.sessions.lock().get(id) {
            let mut state = session.state.lock();
            state.released = state.requested;
            session.changed.notify_all();
        }
    }

    /// Runs a macro by hand, as a "Run" button or command does: whatever the focused app is and even
    /// if it is disabled.
    ///
    /// Nobody holds a key then, so a [held](TriggerMode::Hold) macro runs its press actions once
    /// and its release actions right after. A [toggle](TriggerMode::Toggle) is toggled.
    pub fn run(&self, id: &str) -> Result<Activation, EngineError> {
        self.start(id, true)
    }

    fn start(&self, id: &str, manual: bool) -> Result<Activation, EngineError> {
        let makro = self
            .get(id)
            .ok_or_else(|| EngineError::Unknown(MacroId::new(id)))?;
        if !makro.enabled && !manual {
            return Err(EngineError::Disabled(makro.id.clone()));
        }
        let mut sessions = self.inner.sessions.lock();
        if let Some(session) = sessions.get(id) {
            let mut state = session.state.lock();
            let activation = press(&mut state, makro.trigger.mode);
            if manual && matches!(activation, Activation::Started | Activation::Queued) {
                let run = state.requested;
                state.manual.push(run);
            }
            session.changed.notify_all();
            return Ok(activation);
        }
        let session = Arc::new(Session {
            number: self.inner.next_session.fetch_add(1, Ordering::Relaxed),
            id: makro.id.clone(),
            state: Mutex::new(State {
                requested: 1,
                manual: if manual { vec![1] } else { Vec::new() },
                ..State::default()
            }),
            changed: Condvar::new(),
        });
        let (inner, worker_session) = (self.inner.clone(), session.clone());
        // The worker needs the lock on `sessions` before it does anything, so it finds itself there.
        std::thread::Builder::new()
            .name("macro".into())
            .spawn(move || inner.work(&worker_session))?;
        sessions.insert(makro.id.clone(), session);
        Ok(Activation::Started)
    }

    /// Ends the press phase of a macro at once and lets it run its release actions. A macro that is
    /// in its release phase already does the rest of it without waiting. Returns whether it was
    /// active.
    pub fn stop(&self, id: &str) -> bool {
        let session = self.inner.sessions.lock().get(id).cloned();
        match session {
            Some(session) => {
                self.inner.stop(&session);
                true
            }
            None => false,
        }
    }

    /// [Stops](Self::stop) every macro. Use it before the app exits, followed by
    /// [`wait_idle`](Self::wait_idle), and as a gentle panic button: what the press actions hold is
    /// up when this returns, while the release actions run as usual, so that for example the
    /// microphone gets muted. When they take too long, call it again to make them hurry.
    /// [`cancel_all`](Self::cancel_all) is the button that waits for nothing.
    pub fn stop_all(&self) {
        let sessions: Vec<_> = self.inner.sessions.lock().values().cloned().collect();
        for session in sessions {
            self.inner.stop(&session);
        }
        self.inner.release_stuck();
    }

    /// Ends a macro at once without its release actions. Its keys are up when this returns. Returns
    /// whether it was active.
    pub fn cancel(&self, id: &str) -> bool {
        // Out of the map at once, so that the macro can start again even if the worker hangs in a
        // call to the host.
        let session = self.inner.sessions.lock().remove(id);
        self.inner.idle.notify_all();
        match session {
            Some(session) => {
                self.inner.cancel(&session);
                true
            }
            None => false,
        }
    }

    /// [Cancels](Self::cancel) every macro.
    pub fn cancel_all(&self) {
        let sessions = std::mem::take(&mut *self.inner.sessions.lock());
        self.inner.idle.notify_all();
        for session in sessions.into_values() {
            self.inner.cancel(&session);
        }
        self.inner.release_stuck();
    }

    /// Blocks until no macro is active, or `timeout` of real time has passed. Returns whether none
    /// is. Do not call it from the [host](MacroHost): the macro that is calling would count.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        wait_until(&self.inner.sessions, &self.inner.idle, timeout, |s| {
            s.is_empty()
        })
    }

    /// The macros that are active now, ordered by id.
    pub fn active(&self) -> Vec<ActiveMacro> {
        let sessions = self.inner.sessions.lock();
        sessions
            .values()
            .filter_map(|session| {
                let state = session.state.lock();
                state.is_busy().then(|| ActiveMacro {
                    id: session.id.clone(),
                    phase: state.phase.unwrap_or(Phase::Press),
                })
            })
            .collect()
    }

    /// Whether a macro is active now.
    pub fn is_active(&self, id: &str) -> bool {
        self.active().iter().any(|active| active.id.as_str() == id)
    }

    /// Receives every later event. A subscriber that is [`Self::EVENT_CAPACITY`] events behind
    /// misses some; [`active`](Self::active) always tells the truth.
    pub fn subscribe(&self) -> Receiver<MacroEvent> {
        self.inner.events.subscribe()
    }
}

/// Counts a press of the shortcut of a macro that has a worker.
fn press(state: &mut State, mode: TriggerMode) -> Activation {
    match mode {
        TriggerMode::Once { .. } if !state.is_busy() => state.request(),
        TriggerMode::Once { while_running } => match while_running {
            WhileRunning::Ignore => Activation::Ignored,
            WhileRunning::Stop => {
                state.released = state.requested;
                Activation::Stopping
            }
            WhileRunning::Restart if state.requested - state.current < MAX_PENDING => {
                state.released = state.requested;
                state.request()
            }
            WhileRunning::Restart => Activation::Ignored,
        },
        TriggerMode::Hold { .. } | TriggerMode::Toggle if !state.is_on() => {
            if state.requested - state.current < MAX_PENDING {
                state.request()
            } else {
                Activation::Ignored
            }
        }
        TriggerMode::Hold { .. } => Activation::Ignored,
        TriggerMode::Toggle => {
            state.released = state.requested;
            Activation::Stopping
        }
    }
}

impl Drop for MacroEngine {
    fn drop(&mut self) {
        self.stop_all();
        // The last owner can be a host call made by a macro, which cannot wait for itself.
        if !IS_WORKER.get() && !self.wait_idle(DROP_TIMEOUT) {
            log::warn!("macros still running at shutdown were cancelled");
        }
        self.cancel_all();
    }
}

impl fmt::Debug for MacroEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacroEngine")
            .field("macros", &self.inner.macros.read().len())
            .field("active", &self.active())
            .finish_non_exhaustive()
    }
}

/// Ends a session whose worker dies of a panic nobody caught.
struct Obituary<'a> {
    inner: &'a Inner,
    session: &'a Session,
}

impl Drop for Obituary<'_> {
    fn drop(&mut self) {
        // A worker that ends normally has done this already.
        if std::thread::panicking() {
            self.inner.release_all(self.session, None);
            self.inner
                .remove(&mut self.inner.sessions.lock(), self.session);
        }
    }
}

impl Inner {
    /// The worker thread of a session.
    fn work(&self, session: &Session) {
        IS_WORKER.set(true);
        let _obituary = Obituary {
            inner: self,
            session,
        };
        while let Some(next) = self.next_run(session) {
            let run = next.run;
            let mut runner = Runner::new(self, session, next);
            // A panic in the host must not leave keys down or the macro active forever.
            let result = catch_unwind(AssertUnwindSafe(|| runner.run()));
            if result.is_err() {
                self.release_all(session, None);
                self.events.publish(MacroEvent::Error {
                    id: session.id.clone(),
                    run,
                    path: None,
                    error: ActionError::Failed("the macro crashed".into()),
                });
                self.end_run(session, run);
                self.events.publish(MacroEvent::Finished {
                    id: session.id.clone(),
                    run,
                    outcome: Outcome::Cancelled,
                });
            }
        }
    }

    /// Begins the next run, or ends the session if none is wanted.
    fn next_run(&self, session: &Session) -> Option<NextRun> {
        let makro = self.macros.read().get(&session.id).cloned();
        let mut sessions = self.sessions.lock();
        let mut state = session.state.lock();
        let committed = state.committed.take();
        let permitted = committed.is_some();
        if let Some(makro) = committed.or(makro)
            && !state.cancelled
            && state.current < state.requested
        {
            state.current += 1;
            state.phase = Some(Phase::Press);
            let run = state.current;
            let manual = state.manual.contains(&run);
            state.manual.retain(|later| *later > run);
            return Some(NextRun {
                makro,
                run,
                manual,
                permitted,
            });
        }
        self.remove(&mut sessions, session);
        None
    }

    fn remove(&self, sessions: &mut BTreeMap<MacroId, Arc<Session>>, session: &Session) {
        // A cancelled session is gone already, and another may have its place.
        if sessions
            .get(&session.id)
            .is_some_and(|other| other.number == session.number)
        {
            sessions.remove(&session.id);
        }
        self.idle.notify_all();
    }

    /// Marks a run as over.
    fn end_run(&self, session: &Session, run: u64) {
        let mut state = session.state.lock();
        state.released = state.released.max(run);
        state.phase = None;
    }

    fn stop(&self, session: &Session) {
        let mut state = session.state.lock();
        let run = state.current;
        let last = run + u64::from(state.committed.is_some());
        state.requested = last;
        state.released = last;
        // The numbers of the runs taken back will be given to new ones.
        state.manual.retain(|run| *run <= last);
        let in_press = state.phase == Some(Phase::Press);
        if in_press {
            state.aborted = run;
        } else {
            state.hurried = last;
        }
        session.changed.notify_all();
        drop(state);
        if in_press {
            // Not left to the worker, which may be busy in a call to the host.
            self.release_all(session, Some((run, Phase::Press)));
        }
    }

    fn cancel(&self, session: &Session) {
        session.state.lock().cancelled = true;
        session.changed.notify_all();
        self.release_all(session, None);
    }

    /// Presses an input for a phase of a run, unless that phase should have ended.
    ///
    /// The check and the press are one step with respect to [`Self::release_all`], so nothing can go
    /// down after a stop or cancel has let go of everything.
    fn press(
        &self,
        session: &Session,
        run: u64,
        phase: Phase,
        input: Input,
    ) -> Result<(), run::Fault> {
        let mut held = self.held.lock();
        if session.state.lock().halted(run, phase, false) {
            return Err(run::Fault::Interrupted);
        }
        // The new hold takes over from one whose release failed.
        held.retain(|hold| hold.input != input || !hold.stuck);
        if !held
            .iter()
            .any(|hold| hold.input == input && hold.session == session.number)
        {
            // Recorded first: a press that failed may still have gone through.
            held.push(Hold {
                input,
                session: session.number,
                stuck: false,
            });
        }
        Ok(self.send(input, true)?)
    }

    /// Releases an input, unless another macro still holds it.
    fn release(&self, session: &Session, input: Input) -> Result<(), ActionError> {
        let mut held = self.held.lock();
        for hold in held.iter_mut() {
            hold.stuck |= hold.input == input && hold.session == session.number;
        }
        self.let_go(&mut held, input)
    }

    /// Releases an input unless a session wants it down. It stays on record as stuck if that fails.
    fn let_go(&self, held: &mut Vec<Hold>, input: Input) -> Result<(), ActionError> {
        if !held.iter().any(|hold| hold.input == input && !hold.stuck) {
            self.send(input, false)?;
        }
        held.retain(|hold| hold.input != input || !hold.stuck);
        Ok(())
    }

    /// Releases everything a session holds, last pressed first, and what is stuck. With `only`, does
    /// nothing unless the session is still in that phase. Never panics, whatever the sink does.
    fn release_all(&self, session: &Session, only: Option<(u64, Phase)>) {
        let mut held = self.held.lock();
        if let Some((run, phase)) = only {
            let state = session.state.lock();
            if state.current != run || state.phase != Some(phase) {
                return;
            }
        }
        for hold in held.iter_mut() {
            hold.stuck |= hold.session == session.number;
        }
        self.let_go_of_stuck(&mut held);
    }

    /// Tries again what could not be released before.
    fn release_stuck(&self) {
        self.let_go_of_stuck(&mut self.held.lock());
    }

    fn let_go_of_stuck(&self, held: &mut Vec<Hold>) {
        let stuck = held.iter().rev().filter(|hold| hold.stuck);
        for input in stuck.map(|hold| hold.input).collect::<Vec<_>>() {
            // One input the sink panics at must not keep the others down.
            let result = catch_unwind(AssertUnwindSafe(|| self.let_go(held, input)));
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::error!("{input:?} may be stuck: {error}"),
                Err(_) => log::error!("{input:?} may be stuck: the input backend crashed"),
            }
        }
    }

    fn is_held(&self, session: &Session, input: Input) -> bool {
        self.held
            .lock()
            .iter()
            .any(|hold| hold.input == input && hold.session == session.number && !hold.stuck)
    }

    fn send(&self, input: Input, down: bool) -> Result<(), ActionError> {
        match input {
            Input::Key(key) => self.sink.key(key, down),
            Input::Button(button) => self.sink.button(button, down),
        }
    }
}
