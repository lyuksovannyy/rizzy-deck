//! Which input the deck itself sends, so that it never counts as the user's.
//!
//! What a macro presses must not run the user's shortcuts, must not end up in a recording, and must
//! still reach the app in front. Every key the deck presses therefore goes through one shared object,
//! [`OwnInput`]:
//!
//! 1. If the key belongs to a shortcut of ours that is in force, the [`Gate`] of the system takes that
//!    shortcut away for the moment of the press. The app gets the key and nothing is triggered.
//! 2. Where that is not possible, the key is noted, and the activation that comes back is dropped
//!    ([`OwnInput::is_echo`]): by the time of the key where the system reports a usable one, by
//!    counting otherwise.
//!
//! No keyboard is read for any of this. Whoever does watch keys (a recording, a field, a reader of
//! what is typed) asks [`OwnInput::is_busy`] and [`OwnInput::epoch`]. On Windows and macOS the
//! simulator also marks its events with [`MARKER`], which the hook and the event tap skip.
//!
//! | System | Lifted by | Otherwise dropped by |
//! |---|---|---|
//! | KDE | KDE's own shortcut service | count: its portal reports no time |
//! | GNOME | nothing | time |
//! | Hyprland | nothing | count: whole seconds are no use |
//! | X11 | giving the grab back | time |
//! | Windows | `UnregisterHotKey` | time |
//! | macOS | moving the shortcut to the event tap | count: Carbon reports no time |
//!
//! # Locks
//!
//! The lock of [`OwnInput`] is never held while a gate is called or a key is written, and this module
//! never calls the shortcuts. So the shortcuts may ask with a lock of their own held.

use crate::keys::{Key, Modifiers};
use crate::shortcut::Shortcut;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

/// The mark of the deck's events: `dwExtraInfo` of `SendInput` on Windows, and
/// `kCGEventSourceUserData` of an event on macOS.
pub const MARKER: usize = 0x727a_646b;

/// What the names of the deck's virtual input devices on Linux start with. Whoever reads devices or
/// hears of them skips these.
pub const DEVICE_NAME_PREFIX: &str = "rizzy-deck virtual";

/// How long a key is remembered, in milliseconds.
const KEEP: u32 = 10_000;
/// More notes than anything presses in that time.
const MOST_NOTES: usize = 8192;
/// How long an activation may take when its key is not known, in milliseconds. Any key could be its
/// own then, so this is short: a real press in this time is lost.
const UNKNOWN_WINDOW: u32 = 250;

/// Which part of the system reports a shortcut. It decides how an echo is recognized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The desktop portal on Linux. Whether its times are of use shows with its first report.
    Portal,
    /// Grabs of an X11 server, which reports the times of keys.
    X11,
    /// `RegisterHotKey`, which reports the time of the key.
    WindowsHotkey,
    /// `RegisterEventHotKey`, which reports nothing about the key.
    MacHotkey,
}

impl Source {
    /// Whether the source reports times: `None` if that is to be found out.
    const fn has_times(self) -> Option<bool> {
        match self {
            Self::Portal => None,
            Self::X11 | Self::WindowsHotkey => Some(true),
            Self::MacHotkey => Some(false),
        }
    }

    /// How much earlier and later than the write the reported time may be, in milliseconds.
    const fn slack(self, lifted: bool) -> (u32, u32) {
        match self {
            // The kernel stamps the key while it is written.
            Self::Portal | Self::MacHotkey => (2, 2),
            // The server reads a coarse clock. A key written to the kernel is stamped when it is read.
            Self::X11 => (4, if lifted { 4 } else { 50 }),
            // Ticks come in steps of up to 16 ms.
            Self::WindowsHotkey => (16, if lifted { 16 } else { 100 }),
        }
    }

    /// How long an activation without a time may take after its key, in milliseconds.
    const fn window(self) -> u32 {
        match self {
            Self::MacHotkey => 250,
            _ => 1000,
        }
    }
}

/// The keys of a shortcut that is in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keys {
    /// Any of these.
    Known(Vec<Shortcut>),
    /// The desktop words them in a way that cannot be read. Any key but a modifier may be meant.
    Unknown,
}

/// A shortcut that the system runs right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InForce {
    /// Names it in [`OwnInput::is_echo`] and [`Gate::lift`].
    pub token: u64,
    /// Its keys.
    pub keys: Keys,
}

/// What becomes of a key that the deck presses while it belongs to a shortcut of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEffect {
    /// The app in front gets it.
    Passes,
    /// The app in front gets it, but a shortcut that the user holds with the same key counts as let go.
    EndsHold,
    /// The desktop keeps it.
    Kept,
}

/// Writes one key, for [`OwnInput::press`] and [`OwnInput::release`].
pub trait Out<E> {
    /// Writes in the usual way, which may return before the system has handled the key.
    fn write(&mut self, down: bool) -> Result<(), E>;

    /// Whether [`Self::write_exact`] works now. Asked before a shortcut is lifted. It waits for keys
    /// that were written in the usual way, so that the order stays.
    fn has_exact(&mut self) -> bool {
        false
    }

    /// Writes and returns once the system has handled the key.
    fn write_exact(&mut self, down: bool) -> Result<(), E> {
        self.write(down)
    }
}

/// Takes shortcuts of ours away for a moment. One per system.
pub trait Gate: Send + Sync {
    /// Called before every key, for a system that does not tell when the keys of a shortcut change.
    fn refresh(&self) {}

    /// Takes these shortcuts away, all of which `key` would run. Returns once the system has done it.
    fn lift(&self, key: Key, tokens: &[u64]) -> Lift;

    /// What becomes of the keys that go through it.
    fn effect(&self) -> KeyEffect;
}

/// What a [`Gate`] did.
pub enum Lift {
    /// The shortcuts are away.
    Lifted(Box<dyn Lifted>),
    /// They are where they were.
    Kept,
}

/// Shortcuts that are away. Dropping this gives everything back, whatever happened meanwhile.
pub trait Lifted: Send {
    /// The system has handled the press. The shortcuts may come back now if the key that is still
    /// down does not run them.
    fn pressed(&mut self) {}
}

/// The keys that the deck presses, and the shortcuts that they must not run. Clones share it.
#[derive(Clone, Default)]
pub struct OwnInput(Arc<Inner>);

struct Inner {
    /// The system's clock in milliseconds, which wraps around.
    clock: Box<dyn Fn() -> u32 + Send + Sync>,
    gate: Mutex<Option<Weak<dyn Gate>>>,
    state: Mutex<State>,
}

impl Default for Inner {
    fn default() -> Self {
        let start = Instant::now();
        // Cut off on purpose: it wraps around like the clocks of the systems.
        Self::new(move || start.elapsed().as_millis() as u32)
    }
}

impl Inner {
    fn new(clock: impl Fn() -> u32 + Send + Sync + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            gate: Mutex::new(None),
            state: Mutex::default(),
        }
    }
}

#[derive(Default)]
struct State {
    bindings: Vec<Binding>,
    /// Oldest first.
    notes: VecDeque<Sent>,
    next_note: u64,
    held: Vec<Held>,
    /// Whether the portal reports times of use, once it has reported something.
    portal_times: Option<bool>,
    /// How many [`Sending`] there are.
    sending: usize,
    /// When the last of them ended.
    ended: Option<u32>,
    epoch: u64,
}

struct Binding {
    source: Source,
    token: u64,
    keys: Keys,
    /// How long an echo may take, if one came later than expected.
    window: Option<u32>,
    /// The echo of a press that has not been released.
    echo_down: bool,
}

impl Binding {
    /// Whether `key` could run it while the deck holds `held`. The user may hold the rest.
    fn could_run(&self, key: Key, held: Modifiers) -> bool {
        let is_modifier = key.as_modifier().is_some();
        match &self.keys {
            Keys::Unknown => !is_modifier,
            Keys::Known(shortcuts) => shortcuts.iter().any(|shortcut| {
                shortcut.key() == Some(key) && (is_modifier || shortcut.modifiers.contains(held))
            }),
        }
    }

    /// How old a key may be whose activation has just come.
    fn window(&self) -> u32 {
        let usual = match self.keys {
            Keys::Known(_) => self.source.window(),
            Keys::Unknown => UNKNOWN_WINDOW,
        };
        self.window.unwrap_or(usual)
    }
}

/// A key that the deck pressed.
struct Sent {
    id: u64,
    key: Key,
    /// The modifiers that the deck held.
    held: Modifiers,
    from: u32,
    /// `None` while it is being written.
    to: Option<u32>,
    lifted: bool,
    /// Whether it could run a shortcut when it was pressed.
    is_awaited: bool,
    /// Its activation has come.
    is_used: bool,
}

struct Held {
    key: Key,
    /// Whether it went out through [`Out::write_exact`], so that its release has to as well.
    exact: bool,
    lifted: Option<Box<dyn Lifted>>,
}

/// While this exists, the deck is pressing keys. See [`OwnInput::sending`].
#[must_use = "it ends when dropped"]
pub struct Sending(OwnInput);

impl Drop for Sending {
    fn drop(&mut self) {
        let now = self.0.now();
        let mut state = self.0.state();
        state.sending = state.sending.saturating_sub(1);
        state.ended = Some(now);
    }
}

/// Forgets a note unless its key was written, however the writing ended.
struct Writing<'a> {
    own: &'a OwnInput,
    note: u64,
}

impl Writing<'_> {
    fn done(self) {
        let now = self.own.now();
        let mut state = self.own.state();
        if let Some(note) = state.notes.iter_mut().rev().find(|it| it.id == self.note) {
            note.to = Some(now);
        }
        drop(state);
        std::mem::forget(self);
    }
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.own.state().notes.retain(|it| it.id != self.note);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long ago `then` was. Clocks of two threads may be read in the wrong order: that is no time.
fn since(then: u32, now: u32) -> u32 {
    let age = now.wrapping_sub(then);
    if age > u32::MAX / 2 { 0 } else { age }
}

impl OwnInput {
    /// With the clock that the system stamps keys with, in milliseconds. [`Self::default`] has one of
    /// its own, for systems that report no times.
    pub fn with_clock(clock: impl Fn() -> u32 + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner::new(clock)))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    /// The time by the clock that keys are stamped with.
    pub fn now(&self) -> u32 {
        (self.0.clock)()
    }

    // For whoever presses keys.

    /// Says that the deck is about to press something, until the result is dropped. Hold it around
    /// everything that belongs together, and for as long as a key is held.
    pub fn sending(&self) -> Sending {
        let mut state = self.state();
        state.sending += 1;
        state.epoch += 1;
        drop(state);
        Sending(self.clone())
    }

    /// Whether this key, with what the deck holds, could run a shortcut that is in force.
    pub fn could_run(&self, key: Key) -> bool {
        !self.state().runs(key).is_empty()
    }

    /// Presses a key so that the app in front gets it and none of our shortcuts runs.
    pub fn press<E>(&self, key: Key, out: &mut dyn Out<E>) -> Result<(), E> {
        let gate = self.gate();
        if let Some(gate) = &gate {
            gate.refresh();
        }
        let tokens = self.state().runs(key);
        if !tokens.is_empty()
            && let Some(gate) = gate
            && out.has_exact()
            && let Lift::Lifted(mut lifted) = gate.lift(key, &tokens)
        {
            // From here on every way out drops `lifted`, or hands it to the held key.
            let note = self.note(key, true, true);
            out.write_exact(true)?;
            note.done();
            lifted.pressed();
            self.hold(key, true, Some(lifted));
            return Ok(());
        }
        let note = self.note(key, false, !tokens.is_empty());
        out.write(true)?;
        note.done();
        self.hold(key, false, None);
        Ok(())
    }

    /// Lets go of a key, in the way it was pressed.
    pub fn release<E>(&self, key: Key, out: &mut dyn Out<E>) -> Result<(), E> {
        let (exact, lifted) = {
            let mut state = self.state();
            let held = state.held.iter_mut().find(|held| held.key == key);
            held.map_or((false, None), |held| (held.exact, held.lifted.take()))
        };
        let result = if exact {
            out.write_exact(false)
        } else {
            out.write(false)
        };
        if result.is_ok() {
            self.state().held.retain(|held| held.key != key);
        }
        // Only now, and in any case.
        drop(lifted);
        result
    }

    fn gate(&self) -> Option<Arc<dyn Gate>> {
        lock(&self.0.gate).as_ref().and_then(Weak::upgrade)
    }

    fn note(&self, key: Key, lifted: bool, is_awaited: bool) -> Writing<'_> {
        let from = self.now();
        let mut state = self.state();
        state.forget_old(from);
        state.next_note += 1;
        let sent = Sent {
            id: state.next_note,
            key,
            held: state.modifiers(),
            from,
            to: None,
            lifted,
            is_awaited,
            is_used: false,
        };
        let note = sent.id;
        state.notes.push_back(sent);
        Writing { own: self, note }
    }

    fn hold(&self, key: Key, exact: bool, lifted: Option<Box<dyn Lifted>>) {
        let mut state = self.state();
        let old = state.held.iter().position(|held| held.key == key);
        let old = old.map(|index| state.held.swap_remove(index));
        state.held.push(Held { key, exact, lifted });
        drop(state);
        // It may call the system.
        drop(old);
    }

    // For the shortcuts.

    /// Replaces the shortcuts of a source that are in force.
    pub fn set_in_force(&self, source: Source, bindings: Vec<InForce>) {
        let mut state = self.state();
        if source == Source::Portal && bindings.is_empty() {
            // The next session may be with another desktop.
            state.portal_times = None;
        }
        let (old, mut all): (Vec<_>, Vec<_>) = std::mem::take(&mut state.bindings)
            .into_iter()
            .partition(|binding| binding.source == source);
        all.extend(bindings.into_iter().map(|InForce { token, keys }| {
            let old = old.iter().find(|old| old.token == token);
            Binding {
                source,
                token,
                keys,
                window: old.and_then(|old| old.window),
                echo_down: old.is_some_and(|old| old.echo_down),
            }
        }));
        state.bindings = all;
    }

    /// Sets what lifts shortcuts. It may be gone by the time it is needed.
    pub fn set_gate(&self, gate: Weak<dyn Gate>) {
        *lock(&self.0.gate) = Some(gate);
    }

    /// What becomes of a key of a shortcut when the deck presses it. `None` while no shortcuts are
    /// registered with the system at all.
    pub fn effect(&self) -> Option<KeyEffect> {
        self.gate().map(|gate| gate.effect())
    }

    /// Whether a press of this shortcut, which the system has just reported, is one of ours.
    /// `reported` is the time that came with it, by the clock given to [`Self::with_clock`].
    pub fn is_echo(&self, token: u64, reported: Option<u32>) -> bool {
        let now = self.now();
        self.state().is_echo(token, reported, now)
    }

    /// The system reported that the shortcut was let go. That always counts.
    pub fn released(&self, token: u64) {
        let mut state = self.state();
        if let Some(binding) = state.bindings.iter_mut().find(|it| it.token == token) {
            binding.echo_down = false;
        }
    }

    // For whoever watches keys.

    /// Whether the deck pressed this key at a time that the system reports for it. For events that do
    /// not say which device they are from.
    pub fn was_sent(&self, key: Key, reported: u32) -> bool {
        let now = self.now();
        let state = self.state();
        (state.notes.iter().rev()).any(|note| note.key == key && note.is_at(reported, (4, 4), now))
    }

    /// Whether the deck holds this key.
    pub fn holds(&self, key: Key) -> bool {
        self.state().held.iter().any(|held| held.key == key)
    }

    /// Whether the deck is pressing keys, or was less than `after` ago.
    pub fn is_busy(&self, after: Duration) -> bool {
        let now = self.now();
        let state = self.state();
        let after = u32::try_from(after.as_millis()).unwrap_or(u32::MAX);
        state.sending > 0 || state.ended.is_some_and(|at| since(at, now) < after)
    }

    /// Grows with every [`Self::sending`], so that a reader notices what it missed.
    pub fn epoch(&self) -> u64 {
        self.state().epoch
    }
}

impl fmt::Debug for OwnInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnInput").finish_non_exhaustive()
    }
}

impl Sent {
    /// Whether the system may have stamped it with this time.
    fn is_at(&self, reported: u32, (before, after): (u32, u32), now: u32) -> bool {
        let start = self.from.wrapping_sub(before);
        let length = since(self.from, self.to.unwrap_or(now));
        let span = length.saturating_add(before).saturating_add(after);
        reported.wrapping_sub(start) <= span
    }

    /// How long ago it was pressed.
    fn age(&self, now: u32) -> u32 {
        self.to.map_or(0, |to| since(to, now))
    }
}

impl State {
    fn modifiers(&self) -> Modifiers {
        self.held.iter().map(|held| held.key).collect()
    }

    /// The shortcuts that the key could run now.
    fn runs(&self, key: Key) -> Vec<u64> {
        let held = self.modifiers();
        let bindings = self.bindings.iter();
        let run = bindings.filter(|binding| binding.could_run(key, held));
        run.map(|binding| binding.token).collect()
    }

    fn forget_old(&mut self, now: u32) {
        while (self.notes.front()).is_some_and(|note| note.age(now) > KEEP)
            || self.notes.len() >= MOST_NOTES
        {
            self.notes.pop_front();
        }
    }

    fn is_echo(&mut self, token: u64, reported: Option<u32>, now: u32) -> bool {
        self.forget_old(now);
        let Some(index) = self.bindings.iter().position(|it| it.token == token) else {
            return false;
        };
        let binding = &self.bindings[index];
        // A key that the deck holds repeats.
        let is_repeat =
            binding.echo_down && (self.held.iter()).any(|held| could_repeat(binding, held.key));
        let has_times = match binding.source.has_times() {
            Some(has_times) => has_times,
            None => *self
                .portal_times
                .get_or_insert_with(|| is_usable(reported, now)),
        };
        let is_echo = is_repeat
            || if has_times {
                reported.is_some_and(|at| self.is_echo_by_time(index, at, now))
            } else {
                self.is_echo_by_count(index, now)
            };
        self.bindings[index].echo_down = is_echo;
        is_echo
    }

    fn is_echo_by_time(&self, index: usize, reported: u32, now: u32) -> bool {
        let binding = &self.bindings[index];
        self.notes.iter().any(|note| {
            let is_its_key =
                binding.keys == Keys::Unknown || binding.could_run(note.key, note.held);
            is_its_key && note.is_at(reported, binding.source.slack(note.lifted), now)
        })
    }

    /// Uses up the oldest key that is still waited for.
    fn is_echo_by_count(&mut self, index: usize, now: u32) -> bool {
        let binding = &mut self.bindings[index];
        let window = binding.window();
        let mut waiting = self.notes.iter_mut().filter(|note| {
            !note.lifted
                && !note.is_used
                && note.is_awaited
                && binding.could_run(note.key, note.held)
        });
        let mut late: Option<&mut Sent> = None;
        for note in &mut waiting {
            if note.age(now) <= window {
                note.is_used = true;
                return true;
            }
            late.get_or_insert(note);
        }
        if let Some(note) = late {
            // Perhaps the user after all, so it counts. But if this desktop is that slow, the next
            // echo must not count too, or a macro would run itself for ever.
            note.is_used = true;
            binding.window = Some(match binding.keys {
                Keys::Known(_) => KEEP,
                // Any key at all would hide a press of the user for that long.
                Keys::Unknown => 1000,
            });
        }
        false
    }
}

fn could_repeat(binding: &Binding, key: Key) -> bool {
    match &binding.keys {
        Keys::Unknown => key.as_modifier().is_none(),
        Keys::Known(shortcuts) => shortcuts.iter().any(|it| it.key() == Some(key)),
    }
}

/// Whether the time that came with an activation is of the clock that we can read. KDE sends 0, and
/// Hyprland whole seconds.
fn is_usable(reported: Option<u32>, now: u32) -> bool {
    // A time a little ahead comes from a clock that is read in coarser steps.
    reported.is_some_and(|at| at != 0 && now.wrapping_add(20).wrapping_sub(at) <= KEEP + 20)
}

// The lists that Windows and macOS used before `OwnInput`.

/// How long after a simulated key its shortcut can arrive, in milliseconds. A person who presses the
/// same key right after the macro did is taken for the macro.
const ECHO: u32 = 100;
/// Ticks come in steps of up to 16 ms, so a time may look a little older than it is.
const SLACK: u32 = 16;
/// How long a shortcut without a time may take to arrive after its key. It comes through the main
/// thread, which may be busy.
const DELAY: Duration = Duration::from_millis(250);

static PRESSED: Mutex<Vec<(Key, u32)>> = Mutex::new(Vec::new());
static HELD: Mutex<Vec<HeldKey>> = Mutex::new(Vec::new());

struct HeldKey {
    key: Key,
    /// When it was let go; `None` while it is down.
    released: Option<Instant>,
}

/// Notes that `key` is about to be simulated at `tick`, the milliseconds of the system's own clock
/// (`GetTickCount`), which wraps around.
pub fn press(key: Key, tick: u32) {
    let mut pressed = PRESSED.lock().unwrap_or_else(PoisonError::into_inner);
    pressed.retain(|&(old, at)| old != key && is_near(at, tick));
    pressed.push((key, tick));
}

/// Whether the press of `key` that the system reports for `tick` was simulated.
pub fn is_echo(key: Key, tick: u32) -> bool {
    let pressed = PRESSED.lock().unwrap_or_else(PoisonError::into_inner);
    (pressed.iter()).any(|&(simulated, at)| simulated == key && is_near(at, tick))
}

fn is_near(simulated: u32, reported: u32) -> bool {
    reported.wrapping_add(SLACK).wrapping_sub(simulated) <= ECHO + SLACK
}

/// Notes that this process presses a key or lets it go. Call it before the event is sent.
pub fn note_key(key: Key, down: bool) {
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    note(&mut held, key, down, Instant::now());
}

/// Whether this process holds the key, or did a moment ago.
pub fn was_key_simulated(key: Key) -> bool {
    let held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    is_recent(&held, key, Instant::now())
}

fn note(keys: &mut Vec<HeldKey>, key: Key, down: bool, now: Instant) {
    keys.retain(|it| it.key != key && is_current(it, now));
    let released = (!down).then_some(now);
    keys.push(HeldKey { key, released });
}

fn is_recent(keys: &[HeldKey], key: Key, now: Instant) -> bool {
    keys.iter().any(|it| it.key == key && is_current(it, now))
}

fn is_current(held: &HeldKey, now: Instant) -> bool {
    let released = held.released;
    released.is_none_or(|at| now.saturating_duration_since(at) < DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Key::{A, ControlLeft, F13, F14};
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    /// A clock that a test moves, a gate and a keyboard in one. It writes down what is done.
    #[derive(Clone)]
    struct Desk {
        clock: Arc<AtomicU32>,
        own: OwnInput,
        log: Arc<Mutex<Vec<String>>>,
        lifts: bool,
        exact: bool,
        fails: bool,
        panics: bool,
    }

    impl Desk {
        fn new() -> Self {
            Self::starting_at(1_000_000)
        }

        fn starting_at(time: u32) -> Self {
            let clock = Arc::new(AtomicU32::new(time));
            let read = Arc::clone(&clock);
            Self {
                clock,
                own: OwnInput::with_clock(move || read.load(SeqCst)),
                log: Arc::default(),
                lifts: true,
                exact: true,
                fails: false,
                panics: false,
            }
        }

        fn say(&self, what: impl Into<String>) {
            // It would hang if the lock were held.
            let _ = self.own.is_busy(Duration::ZERO);
            lock(&self.log).push(what.into());
        }

        fn log(&self) -> String {
            std::mem::take(&mut *lock(&self.log)).join(" ")
        }

        fn wait(&self, millis: u32) {
            self.clock.fetch_add(millis, SeqCst);
        }

        fn now(&self) -> u32 {
            self.clock.load(SeqCst)
        }

        fn press(&self, key: Key) {
            self.own.press(key, &mut self.clone()).unwrap();
        }

        fn release(&self, key: Key) {
            self.own.release(key, &mut self.clone()).unwrap();
        }

        fn tap(&self, key: Key) {
            self.press(key);
            self.release(key);
        }

        fn bind(&self, source: Source, bindings: &[(u64, &str)]) {
            let bindings = bindings.iter().map(|(token, keys)| InForce {
                token: *token,
                keys: match *keys {
                    "?" => Keys::Unknown,
                    keys => Keys::Known(keys.split(' ').map(|it| it.parse().unwrap()).collect()),
                },
            });
            self.own.set_in_force(source, bindings.collect());
        }

        /// Whether a press that is reported without a time is taken for ours.
        fn echoes(&self, token: u64) -> bool {
            self.own.is_echo(token, Some(0))
        }
    }

    impl Out<()> for Desk {
        fn write(&mut self, down: bool) -> Result<(), ()> {
            self.say(if down { "down" } else { "up" });
            if self.fails { Err(()) } else { Ok(()) }
        }
        fn has_exact(&mut self) -> bool {
            self.exact
        }
        fn write_exact(&mut self, down: bool) -> Result<(), ()> {
            assert!(!self.panics, "on purpose");
            self.say(if down { "DOWN" } else { "UP" });
            if self.fails { Err(()) } else { Ok(()) }
        }
    }

    impl Gate for Desk {
        fn lift(&self, _: Key, tokens: &[u64]) -> Lift {
            if !self.lifts {
                return Lift::Kept;
            }
            self.say(format!("lift{tokens:?}"));
            Lift::Lifted(Box::new(Away(self.clone())))
        }
        fn effect(&self) -> KeyEffect {
            KeyEffect::Passes
        }
    }

    struct Away(Desk);

    impl Lifted for Away {
        fn pressed(&mut self) {
            self.0.say("pressed");
        }
    }

    impl Drop for Away {
        fn drop(&mut self) {
            self.0.say("back");
        }
    }

    /// The gate has to be kept by the caller.
    fn gate(desk: &Desk) -> Arc<dyn Gate> {
        let gate: Arc<dyn Gate> = Arc::new(desk.clone());
        desk.own.set_gate(Arc::downgrade(&gate));
        gate
    }

    #[test]
    fn a_shortcut_is_away_for_the_moment_of_the_press() {
        let desk = Desk::new();
        let _gate = gate(&desk);
        desk.bind(Source::Portal, &[(1, "F13"), (2, "Ctrl+F13"), (3, "F14")]);
        desk.tap(A);
        assert_eq!(desk.log(), "down up", "nobody's key goes the usual way");
        desk.press(F13);
        assert_eq!(desk.log(), "lift[1, 2] DOWN pressed");
        assert!(!desk.echoes(1), "nothing comes back, so this is the user");
        desk.release(F13);
        assert_eq!(desk.log(), "UP back");
    }

    #[test]
    fn everything_comes_back_whatever_goes_wrong() {
        let desk = Desk::new();
        desk.bind(Source::Portal, &[(1, "F13")]);
        let failing = Desk {
            fails: true,
            ..desk.clone()
        };
        let _gate = gate(&failing);
        assert_eq!(desk.own.press(F13, &mut failing.clone()), Err(()));
        assert_eq!(desk.log(), "lift[1] DOWN back");
        assert!(desk.own.state().notes.is_empty() && desk.own.state().held.is_empty());

        let mut panicking = Desk {
            panics: true,
            ..desk.clone()
        };
        let own = desk.own.clone();
        let press = std::panic::AssertUnwindSafe(|| own.press(F13, &mut panicking));
        assert!(std::panic::catch_unwind(press).is_err());
        assert_eq!(desk.log(), "lift[1] back");

        // A release that fails gives the shortcut back, and can be tried again in the same way.
        desk.press(F13);
        assert_eq!(desk.own.release(F13, &mut failing.clone()), Err(()));
        assert_eq!(desk.log(), "lift[1] DOWN pressed UP back");
        desk.release(F13);
        assert_eq!(desk.log(), "UP");
    }

    #[test]
    fn without_an_exact_way_nothing_is_lifted() {
        let desk = Desk {
            exact: false,
            ..Desk::new()
        };
        let _gate = gate(&desk);
        desk.bind(Source::Portal, &[(1, "F13")]);
        desk.tap(F13);
        assert_eq!(desk.log(), "down up");
        assert!(desk.echoes(1));
        // The gate went with its owner.
        drop(_gate);
        desk.tap(F13);
        assert!(desk.echoes(1));
        assert_eq!(desk.own.effect(), None);
    }

    #[test]
    fn the_deck_holds_no_more_modifiers_than_the_shortcut_has() {
        let desk = Desk::new();
        desk.bind(
            Source::Portal,
            &[(1, "F13"), (2, "Ctrl+F13 Ctrl+F14"), (3, "?")],
        );
        assert_eq!(
            desk.own.state().runs(F13),
            [1, 2, 3],
            "the user may hold Ctrl"
        );
        desk.press(ControlLeft);
        assert_eq!(desk.own.state().runs(F13), [2, 3]);
        assert_eq!(desk.own.state().runs(F14), [2, 3], "it has two keys");
        assert!(!desk.own.could_run(ControlLeft), "a modifier is no key");
        desk.release(ControlLeft);
        desk.bind(Source::Portal, &[(1, "ControlLeft")]);
        assert!(desk.own.could_run(ControlLeft));
    }

    #[test]
    fn echoes_are_counted_where_no_time_is_reported() {
        let desk = Desk::new();
        desk.bind(Source::Portal, &[(1, "F13"), (2, "F14")]);
        desk.tap(F13);
        desk.tap(F13);
        desk.wait(100);
        assert!(!desk.echoes(2), "another key");
        assert!(desk.echoes(1) && desk.echoes(1));
        assert!(!desk.echoes(1), "the third press is the user's");
        // One press runs one shortcut.
        desk.bind(Source::Portal, &[(1, "F13"), (2, "Ctrl+F13")]);
        desk.tap(F13);
        assert!(desk.echoes(2) && !desk.echoes(1));
    }

    #[test]
    fn a_held_key_repeats() {
        let desk = Desk::new();
        desk.bind(Source::Portal, &[(1, "F13")]);
        desk.press(F13);
        assert!(desk.own.holds(F13) && !desk.own.holds(F14));
        assert!(desk.echoes(1) && desk.echoes(1) && desk.echoes(1));
        // The desktop says "released" before it reports a second keyboard.
        desk.own.released(1);
        assert!(!desk.echoes(1), "the user");
        desk.release(F13);
    }

    #[test]
    fn a_late_echo_runs_once_and_then_no_more() {
        let desk = Desk::new();
        desk.bind(Source::Portal, &[(1, "F13")]);
        for expected in [false, true, true] {
            desk.tap(F13);
            desk.wait(1200);
            assert_eq!(desk.echoes(1), expected);
            // The same shortcut, whatever else is registered.
            desk.bind(Source::Portal, &[(1, "F13"), (2, "F14")]);
        }
        // An echo that never came is forgotten.
        desk.tap(F13);
        desk.wait(KEEP + 1);
        assert!(!desk.echoes(1));
        assert!(desk.own.state().notes.is_empty());
    }

    #[test]
    fn unknown_keys_are_waited_for_a_short_time() {
        let desk = Desk::new();
        desk.bind(Source::Portal, &[(1, "?")]);
        desk.tap(A);
        desk.wait(200);
        assert!(desk.echoes(1));
        desk.tap(A);
        desk.wait(300);
        assert!(!desk.echoes(1));
        // Slower than that, but a press of the user is not lost for ten seconds.
        desk.tap(A);
        desk.wait(900);
        assert!(desk.echoes(1));
        desk.tap(A);
        desk.wait(1500);
        assert!(!desk.echoes(1));
    }

    #[test]
    fn echoes_are_told_by_their_time_where_there_is_one() {
        let desk = Desk::starting_at(u32::MAX - 5);
        desk.bind(Source::Portal, &[(1, "F13"), (2, "?")]);
        let first = desk.now();
        desk.tap(F13);
        desk.wait(10);
        let second = desk.now();
        assert!(second < first, "the clock started again");
        desk.tap(F13);
        desk.wait(3000);
        let is_echo = |token, time: u32| desk.own.is_echo(token, Some(time));
        assert!(is_echo(1, second) && is_echo(1, first.wrapping_add(1)));
        assert!(
            !is_echo(1, first.wrapping_add(5)),
            "between the two: the user"
        );
        assert!(!is_echo(1, 0), "a time that happens to be 0 is one here");
        assert!(is_echo(2, first), "whatever its key is");
        desk.tap(A);
        assert!(!is_echo(1, desk.now()) && is_echo(2, desk.now()));
    }

    #[test]
    fn whether_times_are_of_use_is_found_out_once() {
        let desk = Desk::new();
        let first = |reported: u32| {
            desk.bind(Source::Portal, &[]);
            desk.bind(Source::Portal, &[(1, "F13")]);
            desk.own.is_echo(1, Some(reported));
            desk.own.state().portal_times
        };
        assert_eq!(first(desk.now() - 9000), Some(true));
        assert_eq!(first(0), Some(false));
        assert_eq!(first(desk.now() / 1000 * 1000 - 60_000), Some(false));
        assert_eq!(first(desk.now() + 5000), Some(false));
        // X11 always has them, and a grab that is away still counts.
        desk.bind(Source::X11, &[(5, "F13")]);
        let _gate = gate(&desk);
        desk.tap(F13);
        assert!(desk.own.is_echo(5, Some(desk.now())));
        assert!(!desk.own.is_echo(5, Some(desk.now() + 30)));
        assert!(!desk.own.is_echo(5, None));
        assert!(!desk.own.is_echo(77, Some(desk.now())), "not ours");
    }

    #[test]
    fn watchers_know_what_was_sent_and_when() {
        let desk = Desk::new();
        assert!(!desk.own.is_busy(Duration::from_secs(1)));
        let before = desk.own.epoch();
        let outer = desk.own.sending();
        drop(desk.own.sending());
        assert!(desk.own.is_busy(Duration::ZERO), "the outer one goes on");
        desk.tap(A);
        drop(outer);
        assert_eq!(desk.own.epoch(), before + 2);
        assert!(!desk.own.is_busy(Duration::ZERO));
        desk.wait(200);
        assert!(desk.own.is_busy(Duration::from_millis(250)));
        assert!(!desk.own.is_busy(Duration::from_millis(200)));
        assert!(desk.own.was_sent(A, desk.now() - 200));
        assert!(!desk.own.was_sent(A, desk.now()) && !desk.own.was_sent(F13, desk.now() - 200));
    }
}
