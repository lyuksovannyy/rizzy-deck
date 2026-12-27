//! The thread that reads. There is one while the option is on, and none otherwise.
//!
//! It looks at the setup first, every two seconds until nothing is missing. Then it starts the guard and
//! the source, brings the keys to the [core](crate::core), stops the source while the gate is closed,
//! and forgets what is too old on time. It holds the lock of the core only for moments, so that the main
//! thread never waits for the system.

use crate::Setup;
use crate::Shared;
use crate::core::{Confirmed, Mode, News, Tells};
use crate::guard::Reporter;
use crate::levels::Levels;
use crate::source::Input;
use crate::vault::{Protected, RingReader, ring};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_input::{LayoutBackend, LayoutEvent, LayoutEvents};
use deck_layout::Layout;
use flume::Sender;
use std::sync::Arc;
use std::time::Duration;

/// How often a missing step of the setup is looked for.
const SETUP: u64 = 2_000;
/// How often the source and the lock screen are asked whether everything is still fine.
const CHECK: u64 = 5_000;
/// How often the guard is asked about the field that has the keyboard.
const FIELD: u64 = 1_000;
/// How long after a key of the deck another one may be its echo.
const ECHO: Duration = Duration::from_millis(100);

/// Why the reading ended.
enum Leave {
    /// The option is off, or another worker is there.
    Off,
    /// Look at the setup again.
    Again,
    Missing(Vec<Setup>),
}

/// The thread of this generation.
pub(crate) fn run(shared: &Arc<Shared>, generation: u64) {
    // The one before it has to close everything first.
    let _alone = shared.running.lock();
    shared.clock.wake_me();
    while shared.core.lock().is_current(generation) {
        let missing = match prepare(shared, generation) {
            Ok(mut worker) => {
                let leave = worker.read();
                drop(worker);
                match leave {
                    Leave::Off => return,
                    Leave::Again => continue,
                    Leave::Missing(missing) => missing,
                }
            }
            Err(missing) => missing,
        };
        {
            let mut core = shared.core.lock();
            if !core.is_current(generation) {
                return;
            }
            core.miss(missing);
        }
        wait_for_a_change(shared, generation);
    }
}

/// Waits until it is time to look at the setup again.
fn wait_for_a_change(shared: &Shared, generation: u64) {
    let until = shared.clock.now() + SETUP;
    loop {
        let mut core = shared.core.lock();
        if !core.is_current(generation) {
            return;
        }
        let mut is_asked = false;
        for news in std::mem::take(&mut core.news) {
            match news {
                News::CheckAgain => is_asked = true,
                News::CaughtUp(reply) => drop(reply.send(())),
                News::Confirm(_, _, reply) => drop(reply.send(Confirmed::No)),
                News::Layout(_) => {}
                #[cfg(any(test, feature = "testing"))]
                News::Idle(reply) => core.waiting.push(reply),
            }
        }
        let left = until.saturating_sub(shared.clock.now());
        if is_asked || left == 0 {
            return;
        }
        #[cfg(any(test, feature = "testing"))]
        core.is_idle();
        drop(core);
        shared.clock.park(Some(left));
    }
}

struct Worker<'a> {
    shared: &'a Arc<Shared>,
    generation: u64,
    backend: Arc<dyn LayoutBackend>,
    layouts: Arc<[Layout]>,
    levels: Box<dyn Levels>,
    ring: RingReader,
    /// Its end stops the thread that brings the changes.
    _layout_events: (LayoutEvents, Sender<Ask>),
    /// The modifiers that are down.
    held: Vec<Key>,
    /// The source delivers.
    is_open: bool,
    checked: u64,
    asked: u64,
    /// When the guard was asked about input methods.
    engine_asked: u64,
}

/// Makes everything ready, with the source paused. Reads no key.
fn prepare(shared: &Arc<Shared>, generation: u64) -> Result<Worker<'_>, Vec<Setup>> {
    let mut missing = Vec::new();
    let access = shared.source.lock().access();
    if let Err(setup @ (Setup::Forbidden | Setup::Unsupported)) = access {
        return Err(vec![setup]);
    }
    // First what the desktop cannot do. The user can do nothing about it, and must not be told to let
    // every program read their keyboard for something that will not work all the same.
    shared.guard.lock().access().map_err(|setup| vec![setup])?;
    if shared.core.lock().unwatched() {
        return Err(vec![Setup::AppUnknown]);
    }
    let layouts = shared.layouts.clone();
    let layouts = layouts.filter(|backend| read_layouts(&**backend).is_some());
    let Some(backend) = layouts else {
        return Err(vec![Setup::LayoutUnknown]);
    };
    missing.extend(access.err());
    missing.extend(shared.source.lock().can_press().err());
    if !missing.is_empty() {
        return Err(missing);
    }
    let unknown = || vec![Setup::LayoutUnknown];
    // First the changes, so that none is missed.
    let events = backend.watch().map_err(|_| unknown())?;
    let layouts = read_layouts(&*backend).ok_or_else(unknown)?;
    let refused = |_| vec![Setup::NoProtectedMemory];
    let memory = Protected::new().map_err(refused)?;
    let spare = Protected::new().map_err(refused)?;
    let (writer, reader) = ring(std::thread::current()).map_err(refused)?;

    let mut source = shared.source.lock();
    let levels = source.levels(&layouts).map_err(|setup| vec![setup])?;
    let events = forward(shared, generation, events).map_err(|setup| vec![setup])?;
    let tells = {
        let guard = shared.guard.lock();
        Tells {
            fields: guard.tells_fields(),
            input_methods: guard.tells_input_methods(),
        }
    };
    {
        let mut core = shared.core.lock();
        if core.is_current(generation) {
            let repeats = source.counts_repeats();
            core.start(memory, spare, layouts.clone(), tells, repeats);
            #[cfg(any(test, feature = "testing"))]
            {
                core.layout_events = Some(events.1.clone());
            }
        }
    }
    let reporter = Reporter::new(Arc::downgrade(shared), generation);
    let mut guard = shared.guard.lock();
    let started = guard.start(reporter).and_then(|()| source.start(writer));
    if let Err(setup) = started {
        source.stop();
        guard.stop();
        return Err(vec![setup]);
    }
    drop(guard);
    drop(source);
    let now = shared.clock.now();
    Ok(Worker {
        shared,
        generation,
        backend,
        layouts,
        levels,
        ring: reader,
        _layout_events: events,
        held: Vec::new(),
        is_open: false,
        checked: now,
        asked: now,
        engine_asked: now,
    })
}

/// How long after the last question the guard has to be asked again about input methods. A fix asks as
/// well, so this is not to miss when one is switched off.
fn engine_pause(core: &crate::core::Core) -> Option<u64> {
    let is_closed_by_it = core.asks_input_method()?;
    Some(if is_closed_by_it { FIELD } else { CHECK })
}

/// The layouts, if the system tells which one is active.
fn read_layouts(backend: &dyn LayoutBackend) -> Option<Arc<[Layout]>> {
    // On Linux this is about the desktop. On Windows it depends on the window.
    let is_told = !cfg!(target_os = "linux") || backend.active().ok()?.is_some();
    is_told.then(|| backend.list().ok().map(Into::into))?
}

/// Is answered when all changes until then have been brought.
pub(crate) type Ask = Sender<()>;

enum Next {
    Event(Result<LayoutEvent, flume::RecvError>),
    /// The other end is gone when the worker has ended.
    Ask(Result<Ask, flume::RecvError>),
}

/// Brings the changes of the layouts to the worker, which waits for keys at the same time.
fn forward(
    shared: &Arc<Shared>,
    generation: u64,
    events: LayoutEvents,
) -> Result<(LayoutEvents, Sender<Ask>), Setup> {
    let (asks, asked) = flume::unbounded::<Ask>();
    let receiver = events.receiver().clone();
    let shared = Arc::downgrade(shared);
    let thread = std::thread::Builder::new().name("typing-layouts".into());
    let thread = thread.spawn(move || {
        let tell = |news| {
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            let mut core = shared.core.lock();
            let is_current = core.is_current(generation);
            if is_current {
                core.tell(news);
            }
            is_current
        };
        loop {
            let next = flume::Selector::new()
                .recv(&receiver, Next::Event)
                .recv(&asked, Next::Ask)
                .wait();
            let goes_on = match next {
                Next::Event(Ok(event)) => tell(News::Layout(event)),
                Next::Event(Err(_)) => {
                    // The desktop tells nothing any more.
                    tell(News::CheckAgain);
                    false
                }
                Next::Ask(Ok(reply)) => {
                    let mut events = receiver.try_iter();
                    let goes_on = events.all(|event| tell(News::Layout(event)));
                    let _ = reply.send(());
                    goes_on
                }
                Next::Ask(Err(_)) => false,
            };
            if !goes_on {
                return;
            }
        }
    });
    match thread {
        Ok(_) => Ok((events, asks)),
        Err(error) => Err(Setup::from_error(&error)),
    }
}

/// However the thread ends, even in a panic, nothing is read after it and nothing is kept.
impl Drop for Worker<'_> {
    fn drop(&mut self) {
        self.shared.core.lock().restart(self.generation);
        let mut source = self.shared.source.lock();
        source.pause();
        source.stop();
        drop(source);
        self.ring.clear();
        self.shared.guard.lock().stop();
    }
}

impl Worker<'_> {
    fn read(&mut self) -> Leave {
        loop {
            if !self.shared.core.lock().is_current(self.generation) {
                return Leave::Off;
            }
            #[cfg(test)]
            {
                self.shared.core.lock().rounds += 1;
            }
            self.take_keys();
            if let Some(leave) = self.take_news() {
                return leave;
            }
            let now = self.shared.clock.now();
            self.shared.core.lock().tick(now);
            if let Err(setup) = self.follow_the_gate() {
                return Leave::Missing(vec![setup]);
            }
            let news = self.shared.core.lock().take_news_of_pause();
            if let Some(pause) = news {
                crate::log_pause(pause.as_ref());
            }
            if let Err(setup) = self.check(now) {
                return Leave::Missing(vec![setup]);
            }
            let wait = {
                let core = self.shared.core.lock();
                let has_work = !core.news.is_empty()
                    || !core.is_current(self.generation)
                    || self.is_open != (core.mode() != Mode::Closed)
                    || core.mode() != core.wanted(now);
                let mut next = core.deadline().unwrap_or(u64::MAX);
                next = next.min(self.checked + CHECK);
                if core.ticket().is_some() {
                    next = next.min(self.asked + FIELD);
                }
                if let Some(pause) = engine_pause(&core) {
                    next = next.min(self.engine_asked + pause);
                }
                if has_work { now } else { next }
            };
            let left = wait.saturating_sub(self.shared.clock.now());
            #[cfg(any(test, feature = "testing"))]
            if left > 0 {
                self.shared.core.lock().is_idle();
            }
            // A key that comes in between wakes it as well.
            self.shared.clock.park(Some(left));
        }
    }

    /// Everything that has come from the source.
    fn take_keys(&mut self) {
        while let Some(input) = self.ring.pop() {
            // Whatever closes the gate counts for the keys that are still waiting, too.
            if self.is_open && self.shared.core.lock().mode() != Mode::Closed {
                self.input(input);
            }
        }
    }

    fn input(&mut self, input: Input) {
        let shared = self.shared;
        let now = shared.clock.now();
        let modifiers: Modifiers = self.held.iter().copied().collect();
        let is_ours = shared.own.is_busy(ECHO);
        let epoch = shared.own.epoch();
        match input {
            Input::Lost => shared.core.lock().lost(),
            Input::Click => shared.core.lock().text_changed(true, now),
            Input::Side(number) => {
                if let Some(button) = MouseButton::from_number(number) {
                    let mut core = shared.core.lock();
                    core.look_at_own(epoch);
                    core.side_button(button, modifiers, now);
                }
            }
            Input::CapsLock(on) => {
                self.levels.set_caps_lock(on);
                shared.core.lock().set_caps_lock(self.levels.caps_lock());
            }
            Input::Key { foreign: true, .. } => shared.core.lock().text_changed(false, now),
            Input::Key {
                code, down, repeat, ..
            } => {
                let Some(key) = code.key() else {
                    // Nobody knows what it did.
                    shared.core.lock().text_changed(false, now);
                    return;
                };
                if repeat {
                    shared.core.lock().key_repeated(key, now);
                } else if down {
                    let press = self.levels.press(key);
                    if key.as_modifier().is_some() && !self.held.contains(&key) {
                        self.held.push(key);
                    }
                    let mut core = shared.core.lock();
                    core.look_at_own(epoch);
                    core.key_down(key, press, modifiers, is_ours, now);
                    core.set_caps_lock(self.levels.caps_lock());
                } else {
                    self.levels.release(key);
                    self.held.retain(|held| *held != key);
                    let mut core = shared.core.lock();
                    core.key_up(key, now);
                    core.set_caps_lock(self.levels.caps_lock());
                }
            }
        }
    }

    fn take_news(&mut self) -> Option<Leave> {
        loop {
            let news = self.shared.core.lock().news.pop_front();
            match news? {
                News::CheckAgain | News::Layout(LayoutEvent::ListChanged) => {
                    return Some(Leave::Again);
                }
                News::Layout(LayoutEvent::Active(layout)) => {
                    // The news can be older than the switch of a fix, which must not stop for it.
                    let is_replaying = self.shared.core.lock().is_replaying();
                    if is_replaying {
                        self.follow_the_layout();
                    } else {
                        self.levels.set_layout(layout);
                        let now = self.shared.clock.now();
                        self.shared.core.lock().set_layout(Some(layout), now);
                    }
                }
                News::Confirm(caps_lock, target, reply) => {
                    let _ = reply.send(self.confirm(caps_lock, target));
                }
                #[cfg(any(test, feature = "testing"))]
                News::Idle(reply) => {
                    self.take_keys();
                    self.shared.core.lock().waiting.push(reply);
                }
                News::CaughtUp(reply) => {
                    if self.follow_the_gate().is_ok() && self.is_open {
                        self.catch_up();
                    }
                    let now = self.shared.clock.now();
                    self.shared.core.lock().tick(now);
                    // An error shows again in the next round.
                    let _ = self.follow_the_gate();
                    let _ = reply.send(());
                }
            }
        }
    }

    /// Looks at everything that has come so far and says whether a fix may start to press keys.
    fn confirm(&mut self, caps_lock: bool, target: usize) -> Confirmed {
        // The window of the deck may just have closed.
        if self.follow_the_gate().is_err() {
            return Confirmed::No;
        }
        self.shared.guard.lock().refresh();
        self.ask_input_method();
        self.catch_up();
        let mut core = self.shared.core.lock();
        core.tick(self.shared.clock.now());
        core.confirm(caps_lock, target)
    }

    /// Looks at everything that the system has so far, and at Caps Lock itself.
    fn catch_up(&mut self) {
        let caps_lock = {
            let mut source = self.shared.source.lock();
            source.catch_up();
            source.caps_lock()
        };
        self.take_keys();
        let caps_lock = caps_lock.unwrap_or(self.levels.caps_lock());
        self.shared.core.lock().set_caps_lock(caps_lock);
    }

    /// Lets the source deliver while the gate is open, and only then.
    fn follow_the_gate(&mut self) -> Result<(), Setup> {
        let now = self.shared.clock.now();
        if self.is_open && self.shared.core.lock().mode() == Mode::Closed {
            self.shared.source.lock().pause();
            self.ring.clear();
            self.is_open = false;
            self.held.clear();
        }
        if self.shared.source.lock().has_given_up() {
            self.shared.core.lock().has_given_up(now);
        }
        if !self.shared.core.lock().knows_layout() {
            // Asked before anything is read. If it is still not known, it is asked again later.
            self.ask_layout();
        }
        if self.shared.core.lock().misses_input_method() {
            self.ask_input_method();
        }
        let (wanted, mode, closings) = {
            let core = self.shared.core.lock();
            (core.wanted(now), core.mode(), core.closings())
        };
        if self.is_open {
            if (mode, wanted) == (Mode::Watching, Mode::Reading) {
                // The window of the deck is gone. The other one can have another layout.
                self.follow_the_layout();
                self.shared.core.lock().goes_on_reading(now);
            }
            return Ok(());
        }
        if wanted == Mode::Closed {
            return Ok(());
        }
        let held = self.shared.source.lock().resume()?;
        self.is_open = true;
        // Only now, as another window can have another layout, and a key may come any time. The keys wait
        // in the ring until this is known.
        let layout = self.ask_layout();
        let caps_lock = held.caps_lock.unwrap_or(false);
        self.levels
            .resume(&held, caps_lock, layout.unwrap_or_default());
        self.held = held.modifiers;
        let epoch = self.shared.own.epoch();
        let mut core = self.shared.core.lock();
        core.opened(caps_lock, epoch, closings, self.shared.clock.now());
        Ok(())
    }

    /// Asks which layout is active, for the keys from now on.
    fn follow_the_layout(&mut self) {
        if let Some(layout) = self.ask_layout() {
            self.levels.set_layout(layout);
        }
    }

    fn ask_input_method(&mut self) {
        let composes = self.shared.guard.lock().composes();
        let now = self.shared.clock.now();
        self.engine_asked = now;
        self.shared.core.lock().set_input_method(composes, now);
    }

    fn ask_layout(&self) -> Option<usize> {
        let active = self.backend.active().ok().flatten();
        let active = active.filter(|active| *active < self.layouts.len());
        let now = self.shared.clock.now();
        self.shared.core.lock().set_layout(active, now);
        active
    }

    /// What has to be looked at now and then.
    fn check(&mut self, now: u64) -> Result<(), Setup> {
        if now >= self.checked + CHECK {
            self.checked = now;
            self.shared.source.lock().check()?;
            self.shared.guard.lock().refresh();
        }
        let question = self.shared.core.lock().take_question();
        let is_due = now >= self.asked + FIELD;
        let again = || self.shared.core.lock().ticket().filter(|_| is_due);
        if let Some(ticket) = question.or_else(again) {
            self.asked = now;
            self.shared.guard.lock().ask_field(ticket);
        }
        let pause = engine_pause(&self.shared.core.lock());
        if pause.is_some_and(|pause| now >= self.engine_asked + pause) {
            self.ask_input_method();
        }
        Ok(())
    }
}
