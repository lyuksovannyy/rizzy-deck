//! Everything that is known, behind one lock that is only held for moments: never while the system or
//! another crate is asked for something.
//!
//! The [worker](crate::worker) brings the keys, the app the window, the [guards](crate::guard) the lock
//! screen and password fields. Whatever closes the [gate] forgets what was typed at once,
//! in the call that brings the news; the worker then stops the source.

use crate::buffer::{Again, Buffer, IDLE, OLDEST, Pressed, may_run};
use crate::fix::{NoFix, Origin, Request};
use crate::gate::{self, ActiveLayout, Known, Situation};
use crate::levels::Press;
use crate::vault::{Job, Keys, Protected, Slot, Typed};
use crate::{Pause, Setup, Status};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::Shortcut;
use deck_input::{LayoutEvent, WindowKey};
use deck_layout::{Layout, Level};
use flume::Sender;
use std::collections::VecDeque;
use std::mem::{Discriminant, discriminant};
use std::sync::Arc;
use std::thread::Thread;

/// How long what is missing of an unfinished fix is kept.
const REST: u64 = 60_000;
/// How long after the lock screen the reading starts again.
const UNLOCKED: u64 = 500;
/// How long the reader stays closed after the deck has typed.
const DECK_TYPED: u64 = 100;
/// How long a window of the deck may take to get the keyboard. After that nobody knows who has it.
const OPENS: u64 = 2_000;
/// How long after a key of a fix a program that gives our keys another name may repeat it.
const ECHO: u64 = 100;

/// Where the reader is.
#[derive(Default)]
pub(crate) enum Phase {
    #[default]
    Off,
    /// The worker has not looked at the setup yet.
    Starting,
    Missing(Vec<Setup>),
    Running,
}

/// What the source is open for.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Closed,
    /// Only for noticing that a key or a click came, which is not kept. While a window of the deck opens
    /// or closes, the keyboard belongs to the app below for a moment, and what was typed there before
    /// must not be deleted if there is more of it now.
    Watching,
    /// What is typed is kept.
    Reading,
}

/// How far a window of the deck is with the keyboard.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// It was asked for. The app below still has the keyboard.
    Opening,
    HasKeyboard,
    /// It is above the app and takes the clicks, but never the keyboard.
    Above,
    /// It is about to give the keyboard back.
    Closing,
}

/// How many windows of the deck there are in each [`Stage`].
#[derive(Default)]
struct OwnWindows {
    opening: usize,
    has_keyboard: usize,
    above: usize,
    closing: usize,
}

impl OwnWindows {
    fn of(&mut self, stage: Stage) -> &mut usize {
        match stage {
            Stage::Opening => &mut self.opening,
            Stage::HasKeyboard => &mut self.has_keyboard,
            Stage::Above => &mut self.above,
            Stage::Closing => &mut self.closing,
        }
    }

    fn is_empty(&self) -> bool {
        self.opening + self.has_keyboard + self.above + self.closing == 0
    }

    /// Whether clicks go to a window that is above the app.
    fn take_clicks(&self) -> bool {
        self.above > 0 && self.opening + self.closing == 0
    }
}

/// Something for the worker.
pub(crate) enum News {
    Layout(LayoutEvent),
    CheckAgain,
    /// A fix is about to press its first key. It was planned with this state of Caps Lock, for this
    /// layout.
    Confirm(bool, usize, Sender<Confirmed>),
    /// Everything that came before this has been worked on.
    CaughtUp(Sender<()>),
    /// The same, and the worker has nothing to do until time passes.
    #[cfg(any(test, feature = "testing"))]
    Idle(Sender<()>),
}

/// The answer to [`News::Confirm`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirmed {
    /// Nothing has happened since the fix was asked for. From now on the reader knows that keys are
    /// pressed.
    Yes,
    /// Something has. Do not press anything.
    No,
    /// The window of the deck is still open. Ask again.
    NotYet,
}

#[derive(Default)]
pub(crate) struct Core {
    pub(crate) phase: Phase,
    /// Which worker is the right one.
    pub(crate) generation: u64,
    pub(crate) worker: Option<Thread>,
    pub(crate) news: VecDeque<News>,
    situation: Situation,
    known: Known,
    /// When the screen was unlocked, for as long as that is too short ago.
    unlocked: Option<u64>,
    /// The guard has said something about the lock screen.
    was_told: bool,
    tells_fields: bool,
    /// Which question about the field the next answer has to be for.
    ticket: u64,
    /// The worker has to ask.
    asks_field: bool,
    /// The guard says whether an input method composes the text.
    tells_input_methods: bool,
    own_windows: OwnWindows,
    /// When the last window of the deck was asked for.
    opening: Option<u64>,
    deck_types: usize,
    deck_typed: Option<u64>,
    /// What the gate said last.
    pause: Option<Pause>,
    /// The source delivers, and this is what it is for.
    mode: Mode,
    /// Counts the times that nothing could be read, so that the worker notices one while it opens the
    /// source.
    closings: u64,
    memory: Option<Protected<Typed>>,
    /// For the next fix.
    spare: Option<Protected<Job>>,
    /// The rules for [`Typed::live`] and [`Typed::aside`].
    live: Buffer,
    aside: Buffer,
    aside_of: Option<WindowKey>,
    rest: Option<Rest>,
    job: Option<Running>,
    counts_repeats: bool,
    layouts: Arc<[Layout]>,
    active: Option<usize>,
    caps_lock: bool,
    /// [`OwnInput::epoch`](deck_core::injected::OwnInput::epoch) when the reader looked last.
    epoch: u64,
    /// When the last fix has pressed its last key.
    replayed: Option<u64>,
    /// What the log was told last.
    logged: Option<Discriminant<Pause>>,
    /// Lets a test wait for the changes of the layouts.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) layout_events: Option<Sender<crate::worker::Ask>>,
    /// How often the worker has looked at everything.
    #[cfg(test)]
    pub(crate) rounds: usize,
    /// Tests that wait for [`Self::is_idle`].
    #[cfg(any(test, feature = "testing"))]
    pub(crate) waiting: Vec<Sender<()>>,
}

/// About [`Typed::rest`].
#[derive(Clone)]
struct Rest {
    window: WindowKey,
    target: usize,
    at: u64,
}

/// A fix that was begun.
struct Running {
    window: WindowKey,
    from: Origin,
    triggers: Vec<Shortcut>,
    /// Something was typed, clicked or closed the gate, so that the text may be another one.
    is_disturbed: bool,
    /// Not even the next key may be pressed, for this reason.
    halt: Option<Halt>,
    is_replaying: bool,
    epoch: u64,
    /// The keys, which stay here until the fix needs them, so that everything that forgets what was
    /// typed gets hold of them.
    memory: Option<Protected<Job>>,
    /// The fix has the memory.
    is_out: bool,
    /// What was typed had to be forgotten. If the fix has the memory, it gives it back in a moment.
    is_forgotten: bool,
    /// When the keys are too old. Not while they are pressed.
    forget_at: u64,
    /// The layout that they are pressed in.
    target: Option<usize>,
    /// Alt was pressed, and nothing since.
    lone_alt: bool,
}

impl Running {
    fn stop(&mut self, why: Halt) {
        self.is_disturbed = true;
        self.halt.get_or_insert(why);
    }
}

/// What a fix starts with. The keys stay in the core.
pub(crate) struct Started {
    pub(crate) kind: Kind,
    pub(crate) layouts: Arc<[Layout]>,
}

pub(crate) enum Kind {
    Typed,
    /// It takes back what the last one has typed.
    Again(Again),
    /// It types what is missing, in this layout.
    Rest(usize),
}

/// Why a fix may not press another key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Halt {
    /// Another window has the keyboard, or the gate has closed.
    Closed,
    /// The user has clicked, or pressed a key that can move the cursor or edit.
    Moved,
    /// The user has switched the layout.
    Layout,
}

/// What is left of a fix that is over.
pub(crate) enum End {
    /// Nothing was changed.
    Nothing,
    /// Nothing was changed either, and the keys in the memory are still what stands before the cursor.
    /// With what the next press goes on with, if a fix has typed them.
    Kept(Option<Again>),
    /// All of the keys in the memory were typed, and can be taken back.
    Again(Again),
    /// The same, but it is not known how.
    Done,
    /// The rest of the text, which was put into [`Job::keys`], for this layout.
    Rest(usize),
}

impl Core {
    // The worker.

    pub(crate) fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.unpark();
        }
    }

    pub(crate) fn tell(&mut self, news: News) {
        self.news.push_back(news);
        self.wake();
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn is_idle(&mut self) {
        for waiting in self.waiting.drain(..) {
            let _ = waiting.send(());
        }
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.generation == generation && !matches!(self.phase, Phase::Off)
    }

    /// Forgets everything at once, and lets the worker end.
    pub(crate) fn switch(&mut self, on: bool) {
        self.close();
        self.generation += 1;
        self.phase = if on { Phase::Starting } else { Phase::Off };
        self.end_run();
        self.news.clear();
        #[cfg(any(test, feature = "testing"))]
        self.waiting.clear();
        self.wake();
    }

    fn end_run(&mut self) {
        self.close();
        self.stop_watching();
        self.forget_job();
        // Both are overwritten when they are dropped.
        self.memory = None;
        self.spare = None;
        self.live = Buffer::default();
        self.aside = Buffer::default();
        self.aside_of = None;
        self.rest = None;
        self.known = Known::default();
        self.unlocked = None;
        self.was_told = false;
        self.active = None;
        self.layouts = [].into();
        #[cfg(any(test, feature = "testing"))]
        {
            self.layout_events = None;
        }
        self.pause = None;
    }

    /// The worker begins again from the setup.
    pub(crate) fn restart(&mut self, generation: u64) {
        if self.is_current(generation) {
            self.end_run();
            self.phase = Phase::Starting;
        }
    }

    /// The setup is not complete.
    pub(crate) fn miss(&mut self, missing: Vec<Setup>) {
        self.end_run();
        self.phase = Phase::Missing(missing);
    }

    pub(crate) fn start(
        &mut self,
        memory: Protected<Typed>,
        spare: Protected<Job>,
        layouts: Arc<[Layout]>,
        tells: Tells,
        counts_repeats: bool,
    ) {
        self.end_run();
        self.memory = Some(memory);
        self.spare = Some(spare);
        self.layouts = layouts;
        self.tells_fields = tells.fields;
        self.tells_input_methods = tells.input_methods;
        self.counts_repeats = counts_repeats;
        self.phase = Phase::Running;
        self.forget_field();
    }

    /// What the source should be open for.
    pub(crate) fn wanted(&self, now: u64) -> Mode {
        if !matches!(self.phase, Phase::Running) || self.deck_is_typing(now) {
            Mode::Closed
        } else if self.pause.is_none() {
            Mode::Reading
        } else if self.has_to_watch() && gate::may_watch(&self.situation, &self.known) {
            Mode::Watching
        } else {
            Mode::Closed
        }
    }

    /// Whether something is kept for the app below a window of the deck that can still change.
    fn has_to_watch(&self) -> bool {
        self.own_windows.has_keyboard == 0
            && match &self.job {
                Some(job) => {
                    job.from == Origin::OwnWindow && !job.is_replaying && !job.is_disturbed
                }
                None => {
                    let memory = self.memory.as_ref();
                    !self.own_windows.is_empty() && memory.is_some_and(|it| !it.aside.is_empty())
                }
            }
    }

    /// What it is open for.
    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    /// For [`Self::opened`], before the source is asked to deliver.
    pub(crate) fn closings(&self) -> u64 {
        self.closings
    }

    /// The source delivers from now on. `closings` is from before it was asked to. If nothing could be
    /// read at any time since, what it has delivered may be from another window: then it stays closed,
    /// and the worker begins again.
    pub(crate) fn opened(&mut self, caps_lock: bool, epoch: u64, closings: u64, now: u64) {
        self.caps_lock = caps_lock;
        self.epoch = epoch;
        self.regate(now);
        if self.closings == closings {
            self.mode = self.wanted(now);
        }
    }

    /// The app below has the keyboard again, and the worker knows its layout. Only for a fix that waits
    /// for this: without one the source begins anew.
    pub(crate) fn goes_on_reading(&mut self, now: u64) {
        if self.mode == Mode::Watching && self.job.is_some() && self.wanted(now) == Mode::Reading {
            self.mode = Mode::Reading;
        }
    }

    pub(crate) fn unwatched(&self) -> bool {
        self.situation.unwatched
    }

    /// The question that the guard has to be asked, if there is a new one.
    pub(crate) fn take_question(&mut self) -> Option<u64> {
        std::mem::take(&mut self.asks_field).then_some(self.ticket)
    }

    /// The question that has to be asked again now and then, unless something else keeps the gate closed.
    pub(crate) fn ticket(&self) -> Option<u64> {
        let matters = matches!(self.pause, None | Some(Pause::Protected));
        (self.tells_fields && matters).then_some(self.ticket)
    }

    /// When [`Self::tick`] has something to do.
    pub(crate) fn deadline(&self) -> Option<u64> {
        let memory = self.memory.as_ref();
        let live = memory.and_then(|it| self.live.deadline(&it.live, self.counts_repeats));
        let aside = memory.and_then(|it| self.aside.deadline(&it.aside, true));
        [
            live,
            aside,
            self.rest.as_ref().map(|rest| rest.at + REST),
            self.unlocked.map(|at| at + UNLOCKED),
            self.deck_typed.map(|at| at + DECK_TYPED),
            self.opening.map(|at| at + OPENS),
            self.job.as_ref().and_then(Running::deadline),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Forgets what is too old, and lets the gate open again.
    pub(crate) fn tick(&mut self, now: u64) {
        let is_over = |at: Option<u64>, limit| at.is_some_and(|at| now.saturating_sub(at) >= limit);
        if is_over(self.unlocked, UNLOCKED) {
            self.unlocked = None;
        }
        if is_over(self.deck_typed, DECK_TYPED) {
            self.deck_typed = None;
        }
        if is_over(self.rest.as_ref().map(|rest| rest.at), REST) {
            self.forget_rest();
        }
        if is_over(self.opening, OPENS) {
            self.opening = None;
            if self.own_windows.opening > 0 {
                // It never said that it has the keyboard, so somebody else may.
                self.forget_aside();
            }
        }
        if (self.job.as_ref().and_then(Running::deadline)).is_some_and(|at| now >= at) {
            self.forget_job();
        }
        if let Some(memory) = &mut self.memory {
            self.live.tick(&mut memory.live, self.counts_repeats, now);
            self.aside.tick(&mut memory.aside, true, now);
        }
        self.regate(now);
    }

    /// What to write into the log: a new reason for not reading, or that there is none any more. A
    /// password field is no news, as that would tell when somebody presses Tab or Enter.
    pub(crate) fn take_news_of_pause(&mut self) -> Option<Option<Pause>> {
        if !matches!(self.phase, Phase::Running) {
            return None;
        }
        let pause = self.pause.clone().filter(|it| *it != Pause::Protected);
        let now = pause.as_ref().map(discriminant);
        (std::mem::replace(&mut self.logged, now) != now).then_some(pause)
    }

    // What the app and the guards tell.

    pub(crate) fn status(&self) -> Status {
        match &self.phase {
            Phase::Off => Status::Off,
            Phase::Starting => Status::Paused(Pause::Starting),
            Phase::Missing(missing) => Status::NeedsSetup(missing.clone()),
            Phase::Running => match &self.pause {
                Some(pause) => Status::Paused(pause.clone()),
                None => Status::Reading,
            },
        }
    }

    pub(crate) fn set_situation(&mut self, situation: Situation, now: u64) {
        let was_own = self.is_own();
        let before = self.window();
        let was_unwatched = std::mem::replace(&mut self.situation, situation).unwatched;
        self.focus_changed(was_own, before, now);
        if was_unwatched != self.situation.unwatched {
            self.tell(News::CheckAgain);
        }
    }

    /// A window of the deck gets from one stage to another. It is new without `from`, and gone
    /// without `to`. `is_complete` says that the worker has looked at every key until now.
    pub(crate) fn own_window(
        &mut self,
        from: Option<Stage>,
        to: Option<Stage>,
        is_complete: bool,
        now: u64,
    ) {
        let (was_own, before) = (self.is_own(), self.window());
        // Nobody has looked in between, or not all of it has been looked at.
        let is_gap = self.mode == Mode::Closed && self.own_windows.has_keyboard == 0;
        if from.is_none() && (is_gap || !is_complete) {
            self.forget_aside();
            self.forget_live();
        }
        if let Some(from) = from {
            let count = self.own_windows.of(from);
            *count = count.saturating_sub(1);
        }
        if let Some(to) = to {
            *self.own_windows.of(to) += 1;
        }
        match to {
            Some(Stage::Opening) => self.opening = Some(now),
            // What is typed from now on is typed in the window.
            Some(Stage::HasKeyboard) if self.mode == Mode::Watching => self.mode = Mode::Closed,
            // It did not say that it would close, so nobody knows since when the app has the keyboard.
            None if from == Some(Stage::HasKeyboard) => self.miss_something(),
            _ => {}
        }
        self.focus_changed(was_own, before, now);
    }

    /// Whether [`Self::is_watched`] matters.
    pub(crate) fn needs_a_watch(&self) -> bool {
        self.has_to_watch()
    }

    /// The worker had time to open the source for a window that closes. If it did not, keys may have been
    /// missed.
    pub(crate) fn is_watched(&mut self, is_complete: bool) {
        if self.has_to_watch() && (!is_complete || self.mode == Mode::Closed) {
            self.miss_something();
        }
    }

    pub(crate) fn deck_types(&mut self, is_typing: bool, now: u64) {
        if is_typing {
            self.deck_types += 1;
            // Also what is kept aside: it is about to be pasted over, or the like.
            self.forget_aside();
        } else {
            self.deck_types = self.deck_types.saturating_sub(1);
            self.deck_typed = Some(now);
        }
        self.close();
        self.stop_watching();
        self.wake();
    }

    pub(crate) fn locked(&mut self, generation: u64, locked: Option<bool>, now: u64) {
        if generation != self.generation || locked == self.known.locked {
            return;
        }
        let is_first = !std::mem::replace(&mut self.was_told, true);
        self.known.locked = locked;
        if locked == Some(false) {
            self.unlocked = (!is_first).then_some(now);
        } else {
            self.forget_all();
        }
        self.regate(now);
    }

    pub(crate) fn field(
        &mut self,
        generation: u64,
        ticket: u64,
        is_protected: Option<bool>,
        now: u64,
    ) {
        if generation == self.generation && ticket == self.ticket && self.tells_fields {
            self.known.protected = is_protected;
            self.regate(now);
        }
    }

    pub(crate) fn has_given_up(&mut self, now: u64) {
        self.known.stopped = true;
        self.regate(now);
    }

    /// Whether an input method composes what is typed. `None` if it does not say.
    pub(crate) fn set_input_method(&mut self, composes: Option<bool>, now: u64) {
        self.known.composes = composes;
        self.regate(now);
    }

    /// Whether the guard has to be asked about input methods, and whether that is all that keeps it
    /// closed.
    pub(crate) fn asks_input_method(&self) -> Option<bool> {
        let is_closed_by_it = matches!(self.pause, Some(Pause::InputMethod));
        let matters = self.pause.is_none() || is_closed_by_it;
        (self.tells_input_methods && matters).then_some(is_closed_by_it)
    }

    /// Whether nobody has asked since the focus changed.
    pub(crate) fn misses_input_method(&self) -> bool {
        self.asks_input_method() == Some(true) && self.known.composes.is_none()
    }

    pub(crate) fn is_replaying(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.is_replaying)
    }

    /// Another layout is active, or it is not known which.
    pub(crate) fn set_layout(&mut self, active: Option<usize>, now: u64) {
        let was = std::mem::replace(&mut self.active, active);
        if let Some(job) = &mut self.job
            && job.is_replaying
            && active.is_some()
            && active != job.target
        {
            job.stop(Halt::Layout);
        }
        let layout = active.and_then(|active| self.layouts.get(active));
        let tables = self.layouts.iter().filter(|it| it.table().is_some());
        self.known.layout = match layout.map(Layout::table) {
            None => ActiveLayout::Unknown,
            Some(None) => ActiveLayout::InputMethod,
            Some(Some(_)) if tables.count() < 2 => ActiveLayout::Alone,
            Some(Some(_)) => ActiveLayout::Table,
        };
        if was != active
            && self.job.is_none()
            && let Some(memory) = &mut self.memory
        {
            self.live.layout_changed(&mut memory.live, now);
        }
        self.regate(now);
    }

    pub(crate) fn knows_layout(&self) -> bool {
        self.known.layout != ActiveLayout::Unknown
    }

    // Keys and clicks. They only count while it is reading.

    /// A key went down. `is_ours` says that the deck was pressing keys at this moment, so that this may
    /// be one of them on a way that hides it.
    pub(crate) fn key_down(
        &mut self,
        key: Key,
        press: Press,
        modifiers: Modifiers,
        is_ours: bool,
        now: u64,
    ) {
        if self.mode == Mode::Closed {
            return;
        }
        let is_modifier = key.as_modifier().is_some();
        if self.job.is_some() {
            let is_echo = !press.is_command && self.is_echo(key, now);
            if let Some(job) = &mut self.job {
                // Not with more modifiers held, unlike a mouse button: that is often another command of the
                // app, which may have changed the text that would be deleted.
                let is_trigger = job.triggers.contains(&Shortcut::new(modifiers, key));
                let is_alt = matches!(key, Key::AltLeft | Key::AltRight);
                job.lone_alt = is_alt && modifiers.is_empty() && !is_trigger;
                // A modifier changes no text. While one is held, no key is pressed.
                if is_modifier || is_trigger {
                    return;
                }
                job.is_disturbed = true;
                // Ctrl with a letter can select everything, and the next Backspace would delete it.
                if !is_echo && (press.is_command || !key.is_typing()) {
                    job.stop(Halt::Moved);
                }
            }
            return;
        }
        if self.mode == Mode::Watching {
            if !is_modifier {
                self.miss_something();
            }
            return;
        }
        if is_ours && !is_modifier {
            self.forget_live();
            return;
        }
        if let Some(memory) = &mut self.memory {
            let layout = self.active.unwrap_or_default();
            let it = Pressed {
                key,
                press,
                modifiers,
                table: self.layouts.get(layout).and_then(Layout::table),
                layout: u8::try_from(layout).unwrap_or(u8::MAX),
                now,
            };
            self.live.pressed(&mut memory.live, it);
        }
        if matches!(key, Key::Tab | Key::Enter | Key::NumpadEnter) {
            self.forget_field();
            self.regate(now);
        }
    }

    pub(crate) fn key_repeated(&mut self, key: Key, now: u64) {
        // The key that closed a window of the deck may go on in the app below.
        let is_below = self.own_windows.opening + self.own_windows.above == 0;
        match (&mut self.job, self.mode) {
            (_, Mode::Closed) => {}
            (Some(job), _) => {
                let waits = job.from == Origin::OwnWindow && !job.is_replaying;
                job.is_disturbed |= waits && is_below && key.as_modifier().is_none();
            }
            (None, Mode::Watching) => {
                if is_below && key.as_modifier().is_none() {
                    self.miss_something();
                }
            }
            (None, Mode::Reading) => {
                if let Some(memory) = &mut self.memory {
                    self.live
                        .repeated(&mut memory.live, key, self.counts_repeats, now);
                }
            }
        }
    }

    pub(crate) fn key_up(&mut self, key: Key, now: u64) {
        if self.mode == Mode::Closed {
            return;
        }
        if let Some(job) = &mut self.job
            && matches!(key, Key::AltLeft | Key::AltRight)
            && std::mem::take(&mut job.lone_alt)
        {
            // It opens the menu of many apps, and the next keys would go there.
            job.stop(Halt::Moved);
        }
        if let Some(memory) = &mut self.memory {
            self.live
                .released(&mut memory.live, key, self.counts_repeats, now);
        }
    }

    /// Whether this is a key that the fix has just pressed, on a way that hides it.
    fn is_echo(&mut self, key: Key, now: u64) -> bool {
        let Some(memory) = self.memory.as_mut().filter(|_| {
            let job = self.job.as_ref();
            job.is_some_and(|job| job.is_replaying)
        }) else {
            return false;
        };
        memory.pressed.drop_older_than(now.saturating_sub(ECHO));
        let mut keys = memory.pressed.as_slice().iter();
        let place = keys.position(|slot| slot.is(key));
        place.is_some_and(|place| {
            memory.pressed.drop_first(place + 1);
            true
        })
    }

    pub(crate) fn side_button(&mut self, button: MouseButton, modifiers: Modifiers, now: u64) {
        if self.mode == Mode::Closed || self.takes_click() {
            return;
        }
        if let Some(job) = &mut self.job {
            job.is_disturbed |= !may_run(&job.triggers, Shortcut::new(modifiers, button));
        } else if self.mode == Mode::Watching {
            self.miss_something();
        } else if let Some(memory) = &mut self.memory {
            self.live
                .side_button(&mut memory.live, button, modifiers, now);
        }
    }

    /// The mouse was clicked, or another program has typed.
    pub(crate) fn text_changed(&mut self, by_click: bool, now: u64) {
        if self.mode == Mode::Closed || by_click && self.takes_click() {
            return;
        }
        self.disturb();
        self.forget_live();
        if self.mode == Mode::Watching {
            self.miss_something();
        }
        if let Some(job) = self.job.as_mut().filter(|_| by_click) {
            job.stop(Halt::Moved);
        }
        if by_click {
            self.forget_field();
            self.regate(now);
        }
    }

    /// Events are missing: nothing that is kept can be trusted, nor what is held.
    pub(crate) fn lost(&mut self) {
        self.close();
        self.stop_watching();
    }

    /// Whether a click goes to a window of the deck that is above the app.
    fn takes_click(&self) -> bool {
        self.mode == Mode::Watching && self.own_windows.take_clicks()
    }

    pub(crate) fn set_caps_lock(&mut self, on: bool) {
        self.caps_lock = on;
    }

    /// Notices that the deck has pressed keys since the last look.
    pub(crate) fn look_at_own(&mut self, epoch: u64) {
        if self.job.is_none() && std::mem::replace(&mut self.epoch, epoch) != epoch {
            self.forget_live();
            self.forget_aside();
        }
    }

    // The fixes.

    pub(crate) fn begin(
        &mut self,
        request: &Request,
        epoch: u64,
        now: u64,
    ) -> Result<Started, NoFix> {
        match self.phase {
            Phase::Off => return Err(NoFix::Off),
            Phase::Missing(_) => return Err(NoFix::NeedsSetup),
            _ if self.job.is_some() => return Err(NoFix::Busy),
            Phase::Starting => return Err(NoFix::Nothing),
            Phase::Running => {}
        }
        self.tick(now);
        self.look_at_own(epoch);
        let is_here = match request.from {
            Origin::OtherApp => {
                self.mode == Mode::Reading && self.window().as_ref() == Some(&request.window)
            }
            Origin::OwnWindow => !self.own_windows.is_empty(),
        };
        let Some(memory) = self.memory.as_mut().filter(|_| is_here) else {
            return Err(NoFix::Nothing);
        };
        let rest = self.rest.clone();
        let rest = rest.filter(|rest| rest.window == request.window);
        let Typed {
            live,
            aside,
            rest: unfinished,
            ..
        } = &mut **memory;
        let (keys, rules): (&mut Keys, &mut Buffer) = match request.from {
            Origin::OtherApp => (live, &mut self.live),
            Origin::OwnWindow => (aside, &mut self.aside),
        };
        let is_of_window = match request.from {
            Origin::OtherApp => true,
            Origin::OwnWindow => self.aside_of.as_ref() == Some(&request.window),
        };
        // Whoever opened a window of the deck has been looked at when the keys were put aside.
        let triggers = match request.from {
            Origin::OtherApp => request.triggers.clone(),
            Origin::OwnWindow => Vec::new(),
        };
        let is_usable = rest.is_some()
            || (is_of_window && !keys.is_empty() && rules.seen(&triggers, false).is_some());
        if !is_usable {
            rules.clear(keys);
            return Err(NoFix::Nothing);
        }
        let Some(mut job) = self.spare.take().or_else(|| Protected::new().ok()) else {
            return Err(NoFix::Nothing);
        };
        let again = rules.again().cloned();
        let forget_at = match (&rest, keys.as_slice().first()) {
            (Some(rest), _) => rest.at + REST,
            (None, first) => first.map_or(now, |it| it.at + OLDEST).min(now + IDLE),
        };
        let lone_alt = request.from == Origin::OtherApp && rules.has_lone_alt();
        let kind = if let Some(rest) = rest {
            job.keys.extend(unfinished.as_slice());
            Kind::Rest(rest.target)
        } else {
            job.keys.extend(keys.as_slice());
            again.map_or(Kind::Typed, Kind::Again)
        };
        // What is unfinished stays until it was typed.
        rules.clear(keys);
        self.job = Some(Running {
            window: request.window.clone(),
            from: request.from,
            triggers,
            is_disturbed: false,
            halt: None,
            is_replaying: false,
            epoch,
            memory: Some(job),
            is_out: false,
            is_forgotten: false,
            forget_at,
            target: None,
            lone_alt,
        });
        self.wake();
        Ok(Started {
            kind,
            layouts: self.layouts.clone(),
        })
    }

    /// Lends the keys to the fix, which gives them back in a moment. `None` if they had to be
    /// forgotten.
    pub(crate) fn lend_job(&mut self) -> Option<Protected<Job>> {
        let job = self.job.as_mut()?;
        let memory = job.memory.take()?;
        job.is_out = true;
        Some(memory)
    }

    pub(crate) fn take_job_back(&mut self, mut memory: Protected<Job>) {
        let is_running = matches!(self.phase, Phase::Running);
        let Some(job) = &mut self.job else { return };
        job.is_out = false;
        if job.is_forgotten {
            memory.wipe();
            self.spare = is_running.then_some(memory);
        } else {
            job.memory = Some(memory);
        }
    }

    /// Whether a fix still has keys that had to be forgotten.
    pub(crate) fn is_forgetting(&self) -> bool {
        (self.job.as_ref()).is_some_and(|job| job.is_out && job.is_forgotten)
    }

    /// The fix is about to work. It is itself one of those who press keys, but there may have been
    /// another one.
    pub(crate) fn run_begins(&mut self, epoch: u64) {
        if let Some(job) = &mut self.job {
            job.is_disturbed |= epoch.saturating_sub(job.epoch) > 1;
        }
    }

    pub(crate) fn caps_lock(&self) -> bool {
        self.caps_lock
    }

    pub(crate) fn replayed(&self) -> Option<u64> {
        self.replayed
    }

    /// Whether the text is still the one that the fix was planned for.
    pub(crate) fn confirm(&mut self, caps_lock: bool, target: usize) -> Confirmed {
        let (is_own, window) = (self.is_own(), self.window());
        let is_same = self.caps_lock == caps_lock && matches!(self.phase, Phase::Running);
        let Some(job) = self.job.as_mut().filter(|job| !job.is_disturbed && is_same) else {
            return Confirmed::No;
        };
        let is_there = window.as_ref() == Some(&job.window) && !is_own;
        if is_there && self.mode == Mode::Reading {
            job.is_replaying = true;
            job.target = Some(target);
            Confirmed::Yes
        } else if job.from == Origin::OwnWindow {
            Confirmed::NotYet
        } else {
            Confirmed::No
        }
    }

    /// Whether the fix may press its next key. An error says why not.
    pub(crate) fn may_go_on(&self) -> Result<(), Halt> {
        let job = self.job.as_ref().filter(|_| self.mode == Mode::Reading);
        let window = self.situation.window.as_ref().map(|it| &it.key);
        match job.filter(|job| window == Some(&job.window)) {
            None => Err(Halt::Closed),
            Some(job) => job.halt.map_or(Ok(()), Err),
        }
    }

    /// The fix presses this key now. See [`Self::is_echo`].
    pub(crate) fn presses(&mut self, key: Key, now: u64) {
        if let Some(memory) = &mut self.memory {
            memory.pressed.drop_older_than(now.saturating_sub(ECHO));
            let slot = Slot::new(key, Level::Plain, false, 0, now);
            memory.pressed.push(slot);
        }
    }

    /// The fix is over, however it went.
    pub(crate) fn end(&mut self, memory: Option<Protected<Job>>, end: End, epoch: u64, now: u64) {
        let Some(mut job) = self.job.take() else {
            return;
        };
        // Overwritten when it is dropped, whatever happens here.
        let memory = memory.or(job.memory.take());
        if let Some(typed) = &mut self.memory {
            typed.pressed.clear();
        }
        self.epoch = epoch;
        if job.is_replaying {
            self.replayed = Some(now);
        }
        let is_running = matches!(self.phase, Phase::Running);
        let is_reading = self.mode == Mode::Reading;
        if let Some(typed) = self.memory.as_mut().filter(|_| is_running)
            && let Some(mut memory) = memory
        {
            match end {
                _ if job.is_forgotten => {}
                End::Nothing => {}
                End::Kept(again) => {
                    if is_reading && !job.is_disturbed {
                        typed.live.clear();
                        typed.live.extend(memory.keys.as_slice());
                        self.live.kept(&typed.live, again, self.replayed);
                    }
                }
                End::Done => {
                    typed.rest.clear();
                    self.rest = None;
                }
                End::Again(again) => {
                    typed.rest.clear();
                    self.rest = None;
                    if is_reading && !job.is_disturbed {
                        typed.live.clear();
                        typed.live.extend(memory.keys.as_slice());
                        self.live.fixed(again, now);
                    }
                }
                End::Rest(target) if self.known.locked == Some(false) => {
                    typed.rest.clear();
                    typed.rest.extend(memory.keys.as_slice());
                    self.rest = Some(Rest {
                        window: job.window,
                        target,
                        at: now,
                    });
                }
                End::Rest(_) => {}
            }
            memory.wipe();
            self.spare = Some(memory);
        }
        self.regate(now);
        self.wake();
    }

    // Inside.

    fn window(&self) -> Option<WindowKey> {
        Some(self.situation.window.as_ref()?.key.clone())
    }

    fn is_own(&self) -> bool {
        !self.own_windows.is_empty() || self.situation.window.as_ref().is_some_and(|it| it.own)
    }

    fn deck_is_typing(&self, now: u64) -> bool {
        self.deck_types > 0
            || (self.deck_typed).is_some_and(|at| now.saturating_sub(at) < DECK_TYPED)
    }

    fn focus_changed(&mut self, was_own: bool, before: Option<WindowKey>, now: u64) {
        let is_own = self.is_own();
        // If it is only the window watcher that says so, keys may have been missed.
        if is_own && !was_own && !self.own_windows.is_empty() {
            self.put_aside(before.clone(), now);
        }
        if was_own && !is_own {
            self.forget_aside();
        }
        if is_own != was_own || (!is_own && self.window() != before) {
            let is_reading = self.mode == Mode::Reading;
            self.close();
            if is_reading && self.has_to_watch() && self.wanted(now) != Mode::Closed {
                // Without a moment in which nobody looks.
                self.mode = Mode::Watching;
            }
            self.forget_field();
            self.known.composes = None;
        }
        self.regate(now);
        self.wake();
    }

    fn put_aside(&mut self, window: Option<WindowKey>, now: u64) {
        let Some(memory) = &mut self.memory else {
            return;
        };
        self.live.tick(&mut memory.live, self.counts_repeats, now);
        let is_reading = self.mode == Mode::Reading;
        if is_reading && self.job.is_none() && self.live.seen(&[], true).is_some() {
            let Typed { live, aside, .. } = &mut **memory;
            live.move_to(aside);
            self.aside = self.live.set_aside();
            self.aside_of = window;
        }
    }

    /// Asks the gate again, and closes at once if it says so.
    fn regate(&mut self, now: u64) {
        let mut known = self.known;
        known.own_window = self.is_own();
        if self.unlocked.is_some() {
            known.locked = Some(true);
        }
        if !self.tells_fields {
            known.protected = Some(false);
        }
        if !self.tells_input_methods {
            known.composes = Some(false);
        }
        self.pause = gate::pause(&self.situation, &known);
        let wanted = self.wanted(now);
        if wanted == Mode::Closed {
            self.closings += 1;
        }
        match (self.mode, wanted) {
            (Mode::Reading, Mode::Closed | Mode::Watching) => self.close(),
            (Mode::Watching, Mode::Closed) => self.stop_watching(),
            // What it has delivered so far was not for reading. Only a fix cannot have a gap.
            (Mode::Watching, Mode::Reading) if self.job.is_none() => self.mode = Mode::Closed,
            _ => {}
        }
        // Not always, as the worker itself comes here each time it is awake.
        if self.mode != wanted || self.asks_field {
            self.wake();
        }
    }

    /// Nothing that comes from the source counts any more, until the worker has stopped it and started it
    /// again.
    fn close(&mut self) {
        self.closings += 1;
        if self.mode == Mode::Reading {
            self.mode = Mode::Closed;
            self.disturb();
        }
        self.forget_live();
    }

    fn stop_watching(&mut self) {
        if self.mode == Mode::Watching {
            self.mode = Mode::Closed;
            self.closings += 1;
            self.miss_something();
        }
    }

    /// Something was or may have been typed or clicked in the app below a window of the deck.
    pub(crate) fn miss_something(&mut self) {
        self.forget_aside();
        if let Some(job) = &mut self.job {
            job.is_disturbed |= job.from == Origin::OwnWindow;
        }
    }

    fn disturb(&mut self) {
        if let Some(job) = &mut self.job {
            job.is_disturbed = true;
        }
    }

    /// Another field may have the keyboard now.
    fn forget_field(&mut self) {
        if self.tells_fields {
            self.ticket += 1;
            self.known.protected = None;
            self.asks_field = true;
        }
    }

    fn forget_live(&mut self) {
        if let Some(memory) = &mut self.memory {
            self.live.clear(&mut memory.live);
        }
    }

    fn forget_aside(&mut self) {
        if let Some(memory) = &mut self.memory {
            self.aside.clear(&mut memory.aside);
        }
        self.aside_of = None;
    }

    fn forget_rest(&mut self) {
        if let Some(memory) = &mut self.memory {
            memory.rest.clear();
        }
        self.rest = None;
    }

    /// The keys of a fix. One that is pressing them stops before the next.
    fn forget_job(&mut self) {
        if let Some(job) = &mut self.job {
            job.is_disturbed = true;
            job.is_forgotten = true;
            job.halt.get_or_insert(Halt::Closed);
            if let Some(mut memory) = job.memory.take() {
                memory.wipe();
                self.spare = Some(memory);
            }
        }
        if let Some(memory) = &mut self.memory {
            memory.pressed.clear();
        }
    }

    fn forget_all(&mut self) {
        self.close();
        self.stop_watching();
        self.forget_job();
        self.forget_aside();
        self.forget_rest();
    }

    /// Whether there is no byte of anything that was typed.
    #[cfg(test)]
    pub(crate) fn is_blank(&mut self) -> bool {
        let is_blank = self.memory.as_mut().is_none_or(Protected::is_blank);
        let job = self.job.as_mut().and_then(|job| job.memory.as_mut());
        is_blank
            && job.is_none_or(Protected::is_blank)
            && self.spare.as_mut().is_none_or(Protected::is_blank)
    }
}

impl Running {
    /// When the keys are to be forgotten. A fix that has them is about to end.
    fn deadline(&self) -> Option<u64> {
        self.memory.as_ref().map(|_| self.forget_at)
    }
}

/// What the guard can tell.
#[derive(Clone, Copy)]
pub(crate) struct Tells {
    pub(crate) fields: bool,
    pub(crate) input_methods: bool,
}
