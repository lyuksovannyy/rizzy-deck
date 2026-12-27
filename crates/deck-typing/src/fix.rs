//! One fix: what the app asks for, what it can do with it, and how it went.

use crate::Shared;
use crate::buffer::Again;
use crate::core::{Confirmed, End, Halt, Kind, News, Started};
use crate::replay::{self, BACKSPACE, decide, runs_shortcut, write_strokes};
use crate::vault::{Job, Protected};
use deck_core::keys::Key;
use deck_core::platform::PlatformError;
use deck_core::shortcut::Shortcut;
use deck_input::{InputError, InputSimulator, LayoutBackend, StrokesEnd, window::WindowKey};
use deck_layout::{Context, Layout, LayoutId};
use std::fmt;
use std::sync::Arc;

/// How long the user may take to let go of all keys before the first one is pressed.
const LET_GO: u64 = 1_500;
/// How long another key may be held in the middle of the fix.
const HELD: u64 = 1_000;
/// How long a window of the deck may take to give the keyboard back.
const COME_BACK: u64 = 1_000;
/// How long the desktop may still be busy with the keys of the last fix. A switch of the layout can
/// overtake keys.
const SETTLED: u64 = 150;
/// How long the desktop may take to switch the layout after the user has let go of the keys for it.
const SWITCH: u64 = 50;
/// How often something is looked at again.
const LOOK: u64 = 5;

/// What the command knows when it asks for a fix.
#[derive(Debug, Clone)]
pub struct Request {
    /// The window to fix the text in.
    pub window: WindowKey,
    /// The keys that run the shortcut that ran the command, if it was one. It may have several, such as
    /// those with more modifiers held, and the system does not tell which of them were pressed.
    pub triggers: Vec<Shortcut>,
    /// Where the command was run.
    pub from: Origin,
}

impl Request {
    /// A request without a shortcut.
    pub fn new(window: WindowKey, from: Origin) -> Self {
        Self {
            window,
            triggers: Vec::new(),
            from,
        }
    }
}

/// Where the command was run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// In the app with the text, by a shortcut, a macro or `rizzy-deck invoke`.
    OtherApp,
    /// In a window of the deck, such as the palette, that was opened over the app with the text.
    OwnWindow,
}

/// Why there is nothing to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoFix {
    /// A fix is running or waiting. Drop the request without a message.
    Busy,
    /// The option is off. Fix the selection.
    Off,
    /// The reader is not set up. Fix the selection.
    NeedsSetup,
    /// Nothing was typed that can be fixed. Fix the selection.
    Nothing,
}

/// Something to fix. It can only be run or dropped, which forgets it.
pub struct Fix {
    work: Work,
    /// The keys, for the moments in which it needs them. Otherwise the reader has them, and forgets them
    /// if it has to.
    memory: Option<Protected<Job>>,
    /// What the reader is told when this is dropped, however that comes about.
    end: End,
}

struct Work {
    shared: Arc<Shared>,
    request: Request,
    context: Context,
    started: Started,
}

/// Says nothing about the content.
impl fmt::Debug for Fix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fix")
    }
}

/// Which keys to press, and what the next press of the shortcut does.
struct Plan {
    /// How many Backspaces.
    erase: usize,
    /// How many strokes, with those.
    count: usize,
    target: usize,
    /// The state of Caps Lock that it is made for.
    caps_lock: bool,
    again: Option<Again>,
}

/// Why it stopped in the middle.
enum Stop {
    Window,
    Moved,
    Layout,
    KeyHeld,
}

impl Fix {
    pub(crate) fn new(shared: Arc<Shared>, request: Request, started: Started) -> Self {
        Self {
            work: Work {
                shared,
                request,
                context: Context::default(),
                started,
            },
            memory: None,
            end: End::Nothing,
        }
    }

    /// Sets the user's settings for the layouts, and the last target. [`Context::active`] is ignored:
    /// the reader asks the system itself.
    pub fn with_context(mut self, context: Context) -> Self {
        self.work.context = context;
        self
    }

    /// Switches the layout, deletes the text with Backspace and presses the same keys again. Takes up
    /// to a few seconds, as it waits until the user has let go of all keys. Not for the main thread.
    ///
    /// `same_window` tells whether the window of the [`Request`] still has the keyboard, may be read
    /// and is not full screen; it is asked before each key, and also while it waits. In a build for users
    /// `input` can only be a simulator of `deck-input`, which hands the keys to the system.
    ///
    /// Do not hold a [`DeckTypes`](crate::DeckTypes) meanwhile: it would count as something typed. Nor
    /// press anything between [`begin`](crate::Typing::begin) and this.
    pub fn run(
        mut self,
        input: &mut dyn InputSimulator,
        same_window: &mut dyn FnMut() -> bool,
    ) -> Outcome {
        let shared = &self.work.shared;
        shared.core.lock().run_begins(shared.own.epoch());
        let (outcome, end) = self.work.fix(&mut self.memory, input, same_window);
        // Nothing was touched, and the user may simply try again.
        self.end = match (&outcome, &self.work.started.kind) {
            (Outcome::Unchanged(Unchanged::KeysHeld | Unchanged::NotSwitched(_)), Kind::Typed) => {
                End::Kept(None)
            }
            (
                Outcome::Unchanged(Unchanged::KeysHeld | Unchanged::NotSwitched(_)),
                Kind::Again(again),
            ) => End::Kept(Some(again.clone())),
            _ => end,
        };
        outcome
    }
}

impl Work {
    fn fix(
        &self,
        memory: &mut Option<Protected<Job>>,
        input: &mut dyn InputSimulator,
        same_window: &mut dyn FnMut() -> bool,
    ) -> (Outcome, End) {
        let nothing = |why| (Outcome::Unchanged(why), End::Nothing);
        let Some(layouts) = self.shared.layouts.as_deref() else {
            return nothing(Unchanged::Meanwhile);
        };
        let active = match self.active(layouts) {
            Ok(active) => active,
            Err(why) => return nothing(why),
        };
        let (caps_lock, job) = {
            let mut core = self.shared.core.lock();
            (core.caps_lock(), core.lend_job())
        };
        let Some(mut job) = job else {
            return nothing(Unchanged::Meanwhile);
        };
        let plan = self.plan(&mut job, active, caps_lock);
        // Whatever it has to wait for now can take a while.
        self.shared.core.lock().take_job_back(job);
        let plan = match plan {
            Ok(plan) => plan,
            Err(why) => return nothing(why),
        };
        // A new virtual keyboard takes a moment, and some desktops keep a layout for each keyboard.
        if let Err(error) = input.prepare(Shortcut::new(Default::default(), BACKSPACE.key)) {
            return nothing(Unchanged::KeysRefused(error));
        }
        if let Err(why) = self.wait_until_let_go(same_window) {
            return nothing(why);
        }
        let Some(layout) = self.started.layouts.get(plan.target) else {
            return nothing(Unchanged::Meanwhile);
        };
        let is_switched = plan.target != active;
        if is_switched {
            self.wait_until_settled();
            if let Err(error) = layouts.activate(plan.target) {
                return nothing(Unchanged::NotSwitched(error));
            }
        }
        // The user may have switched it meanwhile, perhaps with the keys that they have just let go of.
        let is_target = || matches!(layouts.active(), Ok(Some(active)) if active == plan.target);
        let undo_switch = || {
            if is_switched && is_target() {
                // Nothing was changed, so the layout should not be either. If it does not work, the
                // desktop shows the layout as ever.
                let _ = layouts.activate(active);
            }
        };
        if !same_window() || !is_target() || !self.is_confirmed(&plan) {
            undo_switch();
            return nothing(Unchanged::Meanwhile);
        }
        *memory = self.shared.core.lock().lend_job();
        let Some(job) = memory else {
            undo_switch();
            return nothing(Unchanged::Meanwhile);
        };

        let mut stopped = None;
        let mut keys = job.strokes[..plan.count].iter().map(|stroke| stroke.key);
        let strokes = input.strokes(&job.strokes[..plan.count], &mut || match self.may_go_on(
            keys.next(),
            &is_target,
            same_window,
        ) {
            Ok(()) => true,
            Err(stop) => {
                stopped = Some(stop);
                false
            }
        });
        let pressed = strokes.pressed.min(plan.count);
        let fixed = |end| {
            let layout = layout.id.clone();
            (Outcome::Fixed { layout }, end)
        };
        if pressed == plan.count {
            return fixed(plan.again.map_or(End::Done, End::Again));
        }
        let why = match (strokes.end, stopped) {
            (StrokesEnd::Failed(error), _) => Partly::KeysRefused(error),
            (_, Some(Stop::KeyHeld)) => Partly::KeyHeld,
            (_, Some(Stop::Moved)) => Partly::Moved,
            (_, Some(Stop::Layout)) => Partly::LayoutSwitched,
            _ => Partly::OtherWindow,
        };
        if pressed == 0 && plan.erase > 0 {
            undo_switch();
            return nothing(match why {
                Partly::KeysRefused(error) => Unchanged::KeysRefused(error),
                Partly::KeyHeld => Unchanged::KeysHeld,
                Partly::Moved | Partly::OtherWindow | Partly::LayoutSwitched => {
                    Unchanged::Meanwhile
                }
            });
        }
        let Job { keys, strokes, .. } = &mut **job;
        let strokes = &strokes[..plan.count];
        replay::unfinished(strokes, plan.erase, pressed, plan.caps_lock, keys);
        (Outcome::Partly(why), End::Rest(plan.target))
    }

    /// Which layout is active, asked now: with a window of the deck in front it may have been another.
    fn active(&self, layouts: &dyn LayoutBackend) -> Result<usize, Unchanged> {
        let active = layouts.active().map_err(Unchanged::NotSwitched)?;
        active.ok_or_else(|| {
            let error = PlatformError::unsupported(
                "Switching the keyboard layout",
                "the system does not tell which layout is active in this window",
            );
            Unchanged::NotSwitched(error.into())
        })
    }

    /// Writes the strokes down.
    fn plan(&self, job: &mut Job, active: usize, caps_lock: bool) -> Result<Plan, Unchanged> {
        let started = &self.started;
        let (target, again, is_rest) = match &started.kind {
            Kind::Typed => {
                let plan = decide(job, &started.layouts, active, &self.context)?;
                let len = job.keys.as_slice().len();
                job.keys.drop_first(len - plan.last);
                let again = plan.cycle.map(|cycle| Again { cycle });
                (plan.target, again, false)
            }
            Kind::Again(again) => {
                let mut again = again.clone();
                (*again.cycle.advance(), Some(again), false)
            }
            Kind::Rest(target) => (*target, None, true),
        };
        let table = started.layouts.get(target).and_then(Layout::table);
        let table = table.ok_or(Unchanged::Meanwhile)?;
        let erase = if is_rest {
            0
        } else {
            job.keys.as_slice().len()
        };
        let (count, is_plain) = write_strokes(job, erase, table, caps_lock);
        if runs_shortcut(&job.strokes[..count], &(self.shared.shortcuts)()) {
            return Err(Unchanged::RunsShortcut);
        }
        Ok(Plan {
            erase,
            count,
            target,
            caps_lock,
            // With a dead key nobody knows how many characters there are to delete.
            again: again.filter(|_| is_plain),
        })
    }

    /// The deck's own keys do not count.
    fn is_key_down(&self) -> bool {
        // Not to be known is as bad.
        self.shared.source.lock().any_key_down().unwrap_or(true)
    }

    fn wait_until_let_go(&self, same_window: &mut dyn FnMut() -> bool) -> Result<(), Unchanged> {
        let until = self.shared.clock.now() + LET_GO;
        if !self.is_key_down() {
            return Ok(());
        }
        while self.is_key_down() {
            if self.request.from == Origin::OtherApp && !same_window() {
                return Err(Unchanged::Meanwhile);
            }
            if self.shared.clock.now() >= until {
                return Err(Unchanged::KeysHeld);
            }
            self.shared.clock.sleep(LOOK);
        }
        // They may have been the ones that switch the layout.
        self.shared.clock.sleep(SWITCH);
        Ok(())
    }

    /// Waits until the desktop is done with the keys of the last fix.
    fn wait_until_settled(&self) {
        let replayed = self.shared.core.lock().replayed();
        if let Some(at) = replayed {
            let left = (at + SETTLED).saturating_sub(self.shared.clock.now());
            if left > 0 {
                self.shared.clock.sleep(left);
            }
        }
    }

    /// Whether nothing was typed or clicked since the fix was asked for. After this the reader knows that
    /// it is running.
    fn is_confirmed(&self, plan: &Plan) -> bool {
        let until = self.shared.clock.now() + COME_BACK;
        loop {
            let (reply, answer) = flume::bounded(1);
            (self.shared.core.lock()).tell(News::Confirm(plan.caps_lock, plan.target, reply));
            let patience = self.shared.clock.patience(COME_BACK);
            match answer.recv_timeout(patience) {
                Ok(Confirmed::Yes) => return true,
                Ok(Confirmed::NotYet) if self.shared.clock.now() < until => {
                    self.shared.clock.sleep(LOOK);
                }
                _ => return false,
            }
        }
    }

    /// Asked before each key, which is `next`. Waits while the user holds another one, which would change
    /// what ours do. `is_target` tells whether the layout is still the right one.
    fn may_go_on(
        &self,
        next: Option<Key>,
        is_target: &dyn Fn() -> bool,
        same_window: &mut dyn FnMut() -> bool,
    ) -> Result<(), Stop> {
        let until = self.shared.clock.now() + HELD;
        let mut has_waited = false;
        loop {
            if !same_window() {
                return Err(Stop::Window);
            }
            match self.shared.core.lock().may_go_on() {
                Ok(()) => {}
                Err(Halt::Moved) => return Err(Stop::Moved),
                Err(Halt::Layout) => return Err(Stop::Layout),
                Err(Halt::Closed) => return Err(Stop::Window),
            }
            if !self.is_key_down() {
                if std::mem::take(&mut has_waited) {
                    // The keys may have switched the layout. That comes a moment after them.
                    self.shared.clock.sleep(SWITCH);
                    if !is_target() {
                        return Err(Stop::Layout);
                    }
                    continue;
                }
                if let Some(key) = next {
                    let now = self.shared.clock.now();
                    self.shared.core.lock().presses(key, now);
                }
                return Ok(());
            }
            has_waited = true;
            if self.shared.clock.now() >= until {
                return Err(Stop::KeyHeld);
            }
            self.shared.clock.sleep(LOOK);
        }
    }
}

impl Drop for Fix {
    fn drop(&mut self) {
        let shared = &self.work.shared;
        // Whatever happened, the reader starts anew from here.
        let (epoch, now) = (shared.own.epoch(), shared.clock.now());
        let end = std::mem::replace(&mut self.end, End::Nothing);
        let memory = self.memory.take();
        shared.core.lock().end(memory, end, epoch, now);
    }
}

/// How a fix went. Errors in it name the reason of the system, never a key.
#[derive(Debug)]
pub enum Outcome {
    /// The text was typed again, and this layout is active now: the next
    /// [`Context::last_target`].
    Fixed {
        /// The layout.
        layout: LayoutId,
    },
    /// Nothing was deleted or typed. After [`Unchanged::KeysHeld`] and [`Unchanged::NotSwitched`] the
    /// next [`begin`](crate::Typing::begin) can try the same again, if nothing was typed since.
    Unchanged(Unchanged),
    /// Something was deleted and not all of it typed again. The next [`begin`](crate::Typing::begin)
    /// in this window within a minute types the rest.
    Partly(Partly),
}

/// Why nothing was changed.
#[derive(Debug)]
pub enum Unchanged {
    /// The text is the same in all layouts.
    SameInAllLayouts,
    /// There is no other layout to type it in.
    OnlyOneLayout,
    /// The user did not let go of all keys in time.
    KeysHeld,
    /// Something was typed or clicked, or another window got the keyboard.
    Meanwhile,
    /// The layouts could not be read or switched. [`InputError::Unsupported`] where no app can do it,
    /// as on GNOME.
    NotSwitched(InputError),
    /// Typing it again would run a shortcut of the deck.
    RunsShortcut,
    /// Keys cannot be pressed.
    KeysRefused(InputError),
}

/// Why a fix stopped half way.
#[derive(Debug)]
pub enum Partly {
    /// Another window took the keyboard.
    OtherWindow,
    /// The user held a key.
    KeyHeld,
    /// The user clicked, or pressed a key that can move the cursor or edit.
    Moved,
    /// The user switched the layout.
    LayoutSwitched,
    /// The keys could not be pressed any more.
    KeysRefused(InputError),
}
