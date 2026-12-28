//! Radial menus: their library, their shortcuts and commands, the pointer, and the open menu.
//!
//! One thread owns the [`RadialController`], and with it the mouse while a menu is open. It never
//! waits for the main thread or for the desktop, so the mouse comes back even when the overlay
//! hangs. What the overlay should show goes out as [`RadialNews`], and what the overlay sees (the
//! pointer over it, where it could be placed) comes back through [`Radial::report`].
//!
//! The mouse is taken and picking works from the moment the shortcut goes down. The overlay
//! follows as soon as the desktop has said where the pointer is, which takes it some milliseconds,
//! or after [`LOCATE_LIMIT`]. A flick that ends before then picks without a picture.
//!
//! Taking the mouse blocks this thread, for longer than a flick on a bad day. So everything that
//! happens carries its time, and is dealt with in the order it happened: letting go right after a
//! flick must not overtake the flick, and waiting for the mouse is not holding the shortcut.
//!
//! Giving the mouse back blocks it as well. What was picked is on its way by then, and the ring gone:
//! see [`start_picked`].

use super::deliver::LET_GO;
use super::diagnostics::{Diagnostic, Diagnostics};
use super::fix_layout::{BLIND_PAUSE, wait_for_modifiers};
use super::shortcuts::{OwnedShortcut, ShortcutEvent, ShortcutOwner};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Lifecycle, Request, STOP_LIMIT, Services, Shortcuts, sentence};
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandError, CommandId, CommandRegistry, Invocation, category};
use deck_core::flume::{self, Receiver, Selector, Sender};
use deck_core::keys::Key;
use deck_core::paths::Paths;
use deck_core::settings::{Appearance, Section as _, SettingsStore};
use deck_core::shortcut::Trigger;
use deck_hotkeys::{HotkeyState, RawEvent};
use deck_radial::capture::{NoCapture, PointerCapture, TimedEvent};
use deck_radial::{
    Activation, CaptureLevel, CaptureMode, CaptureOptions, CaptureReport, CloseReason, Effect,
    Located, MenuId, OpenAt, PageId, Point, PointerLocator, RadialController, RadialLibrary,
    RadialMenu, RadialSession, RadialSettings, RadialStore, Screen, SessionEvent,
};
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The name of the shortcuts' owner.
pub const OWNER: &str = "radial";
/// The command that opens a menu, and what the commands of the single menus begin with.
pub const OPEN: &str = "radial.open";
/// How long a menu waits for the position of the pointer before it opens without one.
const LOCATE_LIMIT: Duration = Duration::from_millis(300);
/// The key of the diagnostic about the mouse.
const CAPTURE: &str = "capture";
/// How many news the overlay may be behind. The closing of a menu must not get lost, or it would
/// stay on the screen, and a mouse cannot report as much as this in the minute a menu may last.
const NEWS: usize = 1 << 20;

/// What radial menus need from the system.
#[derive(Clone)]
pub struct RadialSystem {
    /// Opens the capture of the pointer. Called again when its options change.
    pub capture: Arc<dyn Fn(CaptureOptions) -> Box<dyn PointerCapture> + Send + Sync>,
    /// Makes the function that finds the pointer. Both are called on a thread of their own.
    pub locator: Arc<dyn Fn() -> Locate + Send + Sync>,
}

/// Finds the pointer.
pub type Locate = Box<dyn FnMut() -> Option<Located>>;

impl RadialSystem {
    /// This computer.
    pub fn system() -> Self {
        Self {
            capture: Arc::new(deck_radial::capture::open),
            locator: Arc::new(|| {
                let mut locator = PointerLocator::new();
                Box::new(move || locator.locate())
            }),
        }
    }
}

/// Where a menu should appear.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Placement {
    /// The middle of the ring, in the coordinates of the desktop. `None` is the middle of the
    /// screen.
    pub center: Option<Point>,
    /// The screen, if the desktop names it.
    pub screen: Option<Screen>,
    /// Whether the pointer was at `center` when the menu opened.
    pub is_at_pointer: bool,
}

/// A menu that should appear.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenMenu {
    /// Tells it apart from the menus before and after it.
    pub session: u64,
    /// The menu, with the size to draw it in. Items without a command behind them are disabled.
    pub menu: Arc<RadialMenu>,
    /// The page to show.
    pub page: usize,
    /// What is pointed at.
    pub aimed: Aimed,
    /// Whether to show a cursor.
    pub shows_cursor: bool,
    /// Where.
    pub placement: Placement,
    /// Whether the overlay has to report the pointer. Otherwise the mouse is captured, and the
    /// overlay should let everything through.
    pub needs_pointer: bool,
}

/// What the pointer of the open menu means.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Aimed {
    /// The [menu](OpenMenu::session).
    pub session: u64,
    /// The page that it means something on.
    pub page: usize,
    /// The slot that would be picked now.
    pub highlighted: Option<usize>,
    /// From the middle of the ring to the pointer. What is highlighted follows from this.
    pub pointer: Point,
    /// Whether the pointer is on a slot that cannot be picked.
    pub is_blocked: bool,
}

/// The latest [`Aimed`], and whether somebody was told to look since.
type Latest = Arc<Mutex<(Aimed, bool)>>;

/// What the overlay should show. A menu that ends before it was to appear is never mentioned.
#[derive(Debug, Clone, PartialEq)]
pub enum RadialNews {
    /// A menu opened.
    Opened(Box<OpenMenu>),
    /// This slot of the open menu is highlighted, or none.
    Highlight(Option<usize>),
    /// The open menu shows another page.
    Page {
        /// Its place in the menu.
        index: usize,
        /// 1 for the next page, -1 for the previous one.
        direction: i8,
    },
    /// The pointer moved: see [`Radial::aimed`]. Said once until somebody has looked, as a mouse
    /// can move several thousand times in a second.
    Moved,
    /// The open menu closed.
    Closed(CloseReason),
}

/// Something for the thread to do.
enum Order {
    Open {
        menu: Option<String>,
        page: Option<PageId>,
    },
    /// Turns to the next page, or the previous one.
    Turn(bool),
    Cancel,
    Overlay(u64, SessionEvent),
}

#[derive(Clone)]
struct Parts {
    store: RadialStore,
    orders: Sender<(Order, Instant)>,
}

/// The radial menus. Clones share them; any thread may use them.
#[derive(Clone)]
pub struct Radial {
    slot: Slot<Parts>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    requests: Sender<Request>,
    news: Bus<RadialNews>,
    latest: Latest,
}

impl Radial {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        requests: Sender<Request>,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self {
            slot: Slot::new(ServiceId::Radial, states.clone()),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            requests,
            news: Bus::with_capacity(NEWS),
            latest: Latest::default(),
        }
    }

    /// Opens the library and waits for shortcuts.
    pub(super) fn start(
        &self,
        system: RadialSystem,
        paths: &Paths,
        shortcuts: &Shortcuts,
        commands: &CommandRegistry,
        lifecycle: &Lifecycle,
    ) {
        self.slot.starting();
        let fail = |error| {
            self.diagnostics.report_failure(&error);
            self.slot.failed(error);
        };
        let store = match RadialStore::open(paths) {
            Ok(store) => store,
            Err(error) => return fail(ServiceError::unavailable(ServiceId::Radial, error)),
        };
        let (orders, inbox) = flume::unbounded();
        let (questions, asked) = flume::unbounded::<u64>();
        let (answer, answers) = flume::unbounded();
        let locator = system.locator;
        let locating = std::thread::Builder::new()
            .name("radial pointer".into())
            .spawn(move || {
                let mut locate = locator();
                for session in asked {
                    let _ = answer.send((session, locate()));
                }
            });
        let locating = match locating {
            Ok(thread) => thread,
            Err(error) => return fail(ServiceError::unavailable(ServiceId::Radial, error)),
        };
        // Not on the thread with the mouse: the system may take a moment to start watching the
        // keyboard.
        let (listen, menus) = flume::unbounded::<u64>();
        let (heard, keyboards) = flume::unbounded();
        let keys = shortcuts.clone();
        let listening = std::thread::Builder::new()
            .name("radial keys".into())
            .spawn(move || {
                for session in &menus {
                    // Only the menu that is open now matters.
                    let session = menus.try_iter().last().unwrap_or(session);
                    match keys.raw_events() {
                        Ok(keyboard) => {
                            let _ = heard.send((session, keyboard));
                        }
                        Err(error) => {
                            log::debug!("Escape does not close the radial menu: {error}");
                        }
                    }
                }
            });
        let listening = match listening {
            Ok(thread) => thread,
            Err(error) => return fail(ServiceError::unavailable(ServiceId::Radial, error)),
        };
        register_commands(self, &store, commands);
        let (quit, ended) = flume::bounded::<()>(0);
        let mut worker = Worker {
            settings: RadialSettings::default(),
            capture_options: None,
            controller: RadialController::new(Box::new(NoCapture), Default::default()),
            owner: shortcuts.owner(OWNER),
            this: self.clone(),
            store: store.clone(),
            open_capture: system.capture,
            commands: commands.clone(),
            questions,
            listen,
            session: 0,
            is_shown: false,
            waiting: None,
            last: None,
            keyboard: None,
            pending: VecDeque::new(),
        };
        let library_changes = store.subscribe();
        let settings_changes = self.settings.subscribe();
        worker.follow_settings();
        worker.follow_library();
        let sources = Sources {
            ended,
            orders: inbox,
            answers,
            keyboards,
            settings: settings_changes,
            library: library_changes,
        };
        let spawned = std::thread::Builder::new()
            .name("radial menus".into())
            .spawn(move || worker.run(&sources));
        let worker = match spawned {
            Ok(worker) => worker,
            Err(error) => return fail(ServiceError::unavailable(ServiceId::Radial, error)),
        };
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Radial, STOP_LIMIT, move || {
            this.slot.stop();
            drop(quit);
            // The mouse is free as soon as this thread has ended.
            if worker.join().is_err() {
                log::error!("the thread of the radial menus panicked");
            }
            if locating.join().is_err() {
                log::error!("the thread that finds the pointer panicked");
            }
            if listening.join().is_err() {
                log::error!("the thread that listens for Escape panicked");
            }
        });
        let _ = self.slot.ready(Parts { store, orders });
    }

    /// The menus: read, change, follow. Shortcuts and commands follow every change by themselves.
    pub fn store(&self) -> Result<RadialStore, ServiceError> {
        Ok(self.slot.get()?.store)
    }

    /// The menus as they are now; none if the service does not run.
    pub fn library(&self) -> Arc<RadialLibrary> {
        self.store()
            .map(|store| store.snapshot())
            .unwrap_or_default()
    }

    /// Opens a menu as if its shortcut had been tapped: it stays open until something is picked.
    /// Without `page`, it opens with its initial page.
    pub fn open(&self, menu: &MenuId, page: Option<PageId>) -> Result<(), ServiceError> {
        self.order(Order::Open {
            menu: Some(menu.to_string()),
            page,
        })
    }

    /// Turns the open menu to the next page, or the previous one.
    pub fn turn(&self, forward: bool) -> Result<(), ServiceError> {
        self.order(Order::Turn(forward))
    }

    /// Closes the open menu without picking.
    pub fn cancel(&self) -> Result<(), ServiceError> {
        self.order(Order::Cancel)
    }

    /// Something the overlay saw. Ignored if another menu is open by now.
    pub fn report(&self, session: u64, event: SessionEvent) {
        // Fails when the application quits, and the overlay goes with it.
        let _ = self.order(Order::Overlay(session, event));
    }

    /// What the overlay should show, from now on.
    pub fn news(&self) -> Receiver<RadialNews> {
        self.news.subscribe()
    }

    /// What the pointer means right now: never older than the news that led here.
    pub fn aimed(&self) -> Aimed {
        let mut latest = lock(&self.latest);
        latest.1 = false;
        latest.0
    }

    fn order(&self, order: Order) -> Result<(), ServiceError> {
        (self.slot.get()?.orders)
            .send((order, Instant::now()))
            .map_err(|_| ServiceError::Stopped(ServiceId::Radial))
    }
}

struct Sources {
    ended: Receiver<()>,
    orders: Receiver<(Order, Instant)>,
    answers: Receiver<(u64, Option<Located>)>,
    keyboards: Receiver<(u64, Receiver<RawEvent>)>,
    settings: Receiver<deck_core::settings::SettingsChange>,
    library: Receiver<deck_radial::LibraryChange>,
}

enum Next {
    Shortcut(ShortcutEvent),
    Pointer(TimedEvent),
    Key(RawEvent),
    Order(Order, Instant),
    Located(u64, Option<Located>),
    Keyboard(u64, Receiver<RawEvent>),
    Settings(String),
    Library,
    /// A source other than ours is gone, or the time is up.
    Time,
    End,
}

impl Next {
    /// When it happened, if that matters.
    fn at(&self) -> Option<Instant> {
        match self {
            Self::Shortcut(event) => Some(event.at),
            Self::Pointer(event) => Some(event.at),
            Self::Key(event) => Some(event.at),
            Self::Order(_, at) => Some(*at),
            _ => None,
        }
    }
}

struct Worker {
    settings: RadialSettings,
    /// What the capture was opened with. `None` while there is nothing to capture for.
    capture_options: Option<CaptureOptions>,
    controller: RadialController,
    owner: ShortcutOwner,
    this: Radial,
    store: RadialStore,
    open_capture: Arc<dyn Fn(CaptureOptions) -> Box<dyn PointerCapture> + Send + Sync>,
    commands: CommandRegistry,
    /// Asks where the pointer is, for this menu.
    questions: Sender<u64>,
    /// Asks for the keyboard, for this menu.
    listen: Sender<u64>,
    /// Counts the menus that were opened.
    session: u64,
    /// Whether the overlay knows of the open menu.
    is_shown: bool,
    /// Until when the open menu waits for the position of the pointer.
    waiting: Option<Instant>,
    /// Where the last menu was.
    last: Option<Located>,
    /// Every key, while a menu is open. For Escape.
    keyboard: Option<Receiver<RawEvent>>,
    /// What has happened and is still to be dealt with, the oldest first.
    pending: VecDeque<Next>,
}

impl Worker {
    fn run(mut self, sources: &Sources) {
        // Stand in for a channel that is closed, which would always be ready.
        let (_no_key, no_keys) = flume::unbounded();
        let (_no_motion, no_motions) = flume::unbounded();
        loop {
            let pointer = Some(self.controller.pointer_events()).filter(is_open);
            let pointer = pointer.unwrap_or_else(|| no_motions.clone());
            let keys = self.keyboard.clone().filter(is_open);
            let keys = keys.unwrap_or_else(|| no_keys.clone());
            let deadline = [self.waiting, self.controller.deadline()];
            let deadline = deadline.into_iter().flatten().min();
            let is_idle = self.pending.is_empty();
            if is_idle {
                let selector = Selector::new()
                    .recv(&sources.ended, |_| Next::End)
                    .recv(self.owner.events(), |event| {
                        event.map_or(Next::End, Next::Shortcut)
                    })
                    .recv(&sources.orders, |order| {
                        order.map_or(Next::End, |(order, at)| Next::Order(order, at))
                    })
                    .recv(&sources.answers, |answer| {
                        answer.map_or(Next::End, |(session, found)| Next::Located(session, found))
                    })
                    .recv(&sources.keyboards, |answer| {
                        answer.map_or(Next::End, |(session, keys)| Next::Keyboard(session, keys))
                    })
                    .recv(&sources.settings, |change| {
                        change.map_or(Next::End, |change| Next::Settings(change.section))
                    })
                    .recv(&sources.library, |change| {
                        change.map_or(Next::End, |_| Next::Library)
                    })
                    .recv(&pointer, |event| event.map_or(Next::Time, Next::Pointer))
                    .recv(&keys, |event| event.map_or(Next::Time, Next::Key));
                self.pending.push_back(match deadline {
                    Some(deadline) => selector.wait_deadline(deadline).unwrap_or(Next::Time),
                    None => selector.wait(),
                });
            }
            // The selector takes any that is ready, and more may have come since.
            (self.pending).extend(self.owner.events().try_iter().map(Next::Shortcut));
            self.pending.extend(pointer.try_iter().map(Next::Pointer));
            self.pending.extend(keys.try_iter().map(Next::Key));
            let orders = sources.orders.try_iter();
            (self.pending).extend(orders.map(|(order, at)| Next::Order(order, at)));
            // What has no time goes first.
            self.pending.make_contiguous().sort_by_key(Next::at);
            let is_over = sources.ended.is_disconnected();
            match self.pending.pop_front() {
                None | Some(Next::End) => break,
                Some(_) if is_over => break,
                Some(next) => self.carry_out(next, sources),
            }
            // Behind the action and the end of the ring, which must not wait for it.
            let start = Instant::now();
            if self.controller.let_go() {
                log::debug!("the mouse was given back in {:?}", start.elapsed());
            }
        }
        let effects = self.controller.close();
        self.apply(effects, Instant::now());
        // Dropping the controller lets go of every device.
    }

    fn carry_out(&mut self, next: Next, sources: &Sources) {
        let now = Instant::now();
        // Neither clock can be ahead, but then a menu would seem held for longer.
        let at = next.at().map_or(now, |at| at.min(now));
        match next {
            Next::Shortcut(event) => {
                let id = MenuId::new(event.id);
                if !event.pressed {
                    let effects = self.controller.release(&id, at);
                    self.apply(effects, at);
                } else if let Some(menu) = self.store.snapshot().menu(&id) {
                    self.open(menu, at);
                }
            }
            Next::Pointer(event) => {
                let effects = self.controller.pointer(event.event, at);
                self.apply(effects, at);
            }
            Next::Key(event) => {
                if event.input == Trigger::Key(Key::Escape) && event.state == HotkeyState::Pressed {
                    let effects = self.controller.handle(SessionEvent::Escape, at);
                    self.apply(effects, at);
                }
            }
            Next::Order(order, _) => self.obey(order, at),
            Next::Located(session, found) => {
                if session == self.session && self.waiting.is_some() {
                    self.show(found);
                }
            }
            Next::Keyboard(session, keyboard) => {
                if session == self.session && self.controller.session().is_some() {
                    self.keyboard = Some(keyboard);
                }
            }
            Next::Settings(section) => {
                if section == RadialSettings::NAME {
                    self.follow_settings();
                    self.follow_library();
                }
            }
            Next::Library => {
                for _ in sources.library.try_iter() {}
                self.follow_library();
            }
            Next::Time => {
                if self.waiting.is_some_and(|until| until <= now) {
                    log::debug!("the desktop did not say in time where the pointer is");
                    self.show(None);
                }
                if self.controller.deadline().is_some_and(|until| until <= now) {
                    let effects = self.controller.tick(now);
                    self.apply(effects, now);
                }
            }
            Next::End => {}
        }
    }

    fn obey(&mut self, order: Order, now: Instant) {
        match order {
            Order::Open { menu, page } => {
                let library = self.store.snapshot();
                let Some(menu) = find(&library, menu.as_deref()) else {
                    // Removed since it was asked for.
                    return;
                };
                let mut menu = menu.clone();
                // Nobody holds a key.
                menu.activation = Activation::Tap;
                if let Some(page) = page {
                    menu.initial_page = page;
                }
                self.open(&menu, now);
            }
            Order::Turn(forward) => {
                let notch = if forward { 1.0 } else { -1.0 };
                let effects = self.controller.handle(SessionEvent::Scrolled(notch), now);
                self.apply(effects, now);
            }
            Order::Cancel => {
                let effects = self.controller.close();
                self.apply(effects, now);
            }
            Order::Overlay(session, event) => {
                if session == self.session && self.is_shown {
                    let effects = self.controller.handle(event, now);
                    self.apply(effects, now);
                }
            }
        }
    }

    /// Opens a menu, or tells it that it was opened again. `at` is when somebody asked for it.
    fn open(&mut self, menu: &RadialMenu, at: Instant) {
        let current = self.controller.session().map(|session| session.menu_id());
        if current == Some(&menu.id) {
            let effects = self.controller.press(menu, None, at);
            self.apply(effects, at);
            return;
        }
        let effects = self.controller.close();
        self.apply(effects, at);

        let scale = self.this.settings.get::<Appearance>().ui_scale;
        let mut menu = self.settings.prepare(menu, scale);
        for page in &mut menu.pages {
            for item in page.slots.items_mut() {
                // Keeps its place, and does not pretend to do something.
                item.enabled &= self.commands.get(item.action.command.as_str()).is_some();
            }
        }
        self.session += 1;
        // The overlay reports positions relative to the middle of the ring, wherever that is.
        let effects = self.controller.press(&menu, Some(Point::ZERO), at);
        // The end of another capture says nothing about this one.
        self.pending
            .retain(|next| !matches!(next, Next::Pointer(_)));
        let now = Instant::now();
        self.waiting = Some(now + LOCATE_LIMIT);
        if self.questions.send(self.session).is_err() {
            self.waiting = Some(now);
        }
        // Fails when the application quits.
        let _ = self.listen.send(self.session);
        self.tell_about_capture();
        self.apply(effects, at);
    }

    /// Lets the overlay appear.
    fn show(&mut self, found: Option<Located>) {
        self.waiting = None;
        let Some(session) = self.controller.session() else {
            return;
        };
        let place = match self.settings.open_at(session.menu()) {
            OpenAt::Pointer => found.clone(),
            OpenAt::LastPosition => self.last.clone().or(found.clone()),
            OpenAt::ScreenCenter => None,
        };
        let is_at_pointer = (place.as_ref().zip(found.as_ref()))
            .is_some_and(|(place, found)| place.pointer == found.pointer);
        let placement = Placement {
            is_at_pointer,
            center: place.as_ref().map(|place| place.pointer),
            screen: match &place {
                Some(place) => place.screen.clone(),
                None => found.and_then(|found| found.screen),
            },
        };
        let opened = OpenMenu {
            session: self.session,
            menu: Arc::new(session.menu().clone()),
            page: session.page_index(),
            aimed: aimed_of(self.session, session),
            shows_cursor: self.settings.show_cursor,
            placement,
            needs_pointer: self.controller.needs_overlay_pointer(),
        };
        if place.is_some() {
            self.last = place;
        }
        self.is_shown = true;
        *lock(&self.this.latest) = (opened.aimed, false);
        self.this.news.publish(RadialNews::Opened(Box::new(opened)));
    }

    /// Passes on what follows from something that happened `at` that time.
    fn apply(&mut self, effects: Vec<Effect>, at: Instant) {
        // Before the news, so that whoever follows one finds nothing older than it.
        self.tell_where();
        for effect in effects {
            let news = match effect {
                Effect::Highlight(slot) => RadialNews::Highlight(slot),
                Effect::PageChanged {
                    index, direction, ..
                } => RadialNews::Page { index, direction },
                Effect::Invoke(invocation) => {
                    // The main thread tells the user when it fails.
                    let _ = self.this.requests.send(Request::Picked(invocation, at));
                    continue;
                }
                Effect::Close(reason) => {
                    log::debug!("the radial menu closed: {reason:?}");
                    self.waiting = None;
                    self.keyboard = None;
                    if std::mem::take(&mut self.is_shown) {
                        self.this.news.publish(RadialNews::Closed(reason));
                    }
                    continue;
                }
            };
            if self.is_shown {
                self.this.news.publish(news);
            }
        }
    }

    /// Tells the overlay where the pointer is, if it moved.
    fn tell_where(&self) {
        let Some(session) = self.controller.session().filter(|_| self.is_shown) else {
            return;
        };
        let aimed = aimed_of(self.session, session);
        let mut latest = lock(&self.this.latest);
        let (known, is_told) = *latest;
        if known != aimed {
            *latest = (aimed, true);
            drop(latest);
            if !is_told {
                self.this.news.publish(RadialNews::Moved);
            }
        }
    }

    /// Says what keeps the mouse from being captured, or that nothing does.
    fn tell_about_capture(&self) {
        let diagnostics = &self.this.diagnostics;
        let note = self.controller.report().and_then(|report| {
            let CaptureReport { level, note, .. } = report;
            let note = note
                .as_ref()
                .filter(|_| self.settings.capture != CaptureMode::Off)?;
            Some((*level, sentence(note)))
        });
        match note {
            None => diagnostics.clear(ServiceId::Radial, CAPTURE),
            Some((CaptureLevel::Exclusive, note)) => {
                diagnostics.report(Diagnostic::warning(ServiceId::Radial, CAPTURE, note));
            }
            Some((CaptureLevel::OverlayOnly, note)) => {
                let fix = "Radial menus work without this, but a game may still turn its camera \
                           while one is open.";
                let diagnostic = Diagnostic::warning(ServiceId::Radial, CAPTURE, note);
                diagnostics.report(diagnostic.with_fix(fix));
            }
        }
    }

    fn follow_settings(&mut self) {
        self.settings = self.this.settings.get();
        self.controller.set_options(self.settings.session_options());
    }

    fn follow_library(&mut self) {
        let library = self.store.snapshot();
        // Without menus no device has to be opened.
        let is_needed = self.settings.enabled && !library.menus.is_empty();
        let options = is_needed.then(|| self.settings.capture_options());
        if options != self.capture_options {
            let capture: Box<dyn PointerCapture> = match options {
                Some(options) => (self.open_capture)(options),
                None => Box::new(NoCapture),
            };
            let effects = self.controller.set_capture(capture);
            self.apply(effects, Instant::now());
            self.capture_options = options;
            if self.settings.capture == CaptureMode::Off || !is_needed {
                (self.this.diagnostics).clear(ServiceId::Radial, CAPTURE);
            }
        }
        let wanted = if self.settings.enabled {
            shortcuts_of(&library)
        } else {
            Vec::new()
        };
        self.owner.replace_all(wanted);
        register_menus(&self.this, &library, &self.commands);
    }
}

/// Starts what was picked from a menu `at` that time.
///
/// At once, but for a macro that presses keys or buttons: the release of the shortcut is reported when the
/// first of its keys goes up, and a modifier that is still down would make something else of every key of
/// the macro. That waits, off the main thread, until the system says that none is held, and for no longer
/// than [`LET_GO`]. What pastes or fixes a text waits by itself, where it presses the keys.
pub fn start_picked(services: &Services, invocation: Invocation, at: Instant) {
    let run = move |services: &Services, invocation: &Invocation| {
        let after = at.elapsed().as_millis();
        log::info!("radial: the action started {after} ms after it was picked");
        super::invoke(services, invocation);
    };
    if !services.macros.presses_keys(&invocation) {
        return run(services, &invocation);
    }
    let theirs = (services.clone(), invocation.clone());
    let spawned = super::spawn("radial action", move || {
        let (services, invocation) = theirs;
        if !wait_for_modifiers(&services.input, LET_GO, BLIND_PAUSE) {
            log::debug!("a macro runs although a modifier is still held");
        }
        run(&services, &invocation);
    });
    if let Err(error) = spawned {
        log::warn!("a macro does not wait for the keys of the shortcut: {error}");
        run(services, &invocation);
    }
}

fn aimed_of(session: u64, menu: &RadialSession) -> Aimed {
    Aimed {
        session,
        page: menu.page_index(),
        highlighted: menu.highlighted(),
        pointer: menu.pointer(),
        is_blocked: menu.is_blocked(),
    }
}

fn is_open<T>(channel: &Receiver<T>) -> bool {
    !channel.is_disconnected() || !channel.is_empty()
}

fn shortcuts_of(library: &RadialLibrary) -> Vec<OwnedShortcut> {
    let menus = library.menus.iter();
    menus
        .filter_map(|menu| {
            Some(OwnedShortcut {
                id: menu.id.to_string(),
                shortcut: menu.shortcut?,
                more_modifiers: menu.more_modifiers,
                description: format!("Radial menu: {}", menu.name),
            })
        })
        .collect()
}

/// A menu by its id or, for people who write commands by hand, by its name. Without either, the
/// first one.
fn find<'a>(library: &'a RadialLibrary, wanted: Option<&str>) -> Option<&'a RadialMenu> {
    let Some(wanted) = wanted else {
        return library.menus.first();
    };
    let by_name = |menu: &&RadialMenu| menu.name.to_lowercase() == wanted.to_lowercase();
    (library.menu(&MenuId::new(wanted))).or_else(|| library.menus.iter().find(by_name))
}

/// The arguments of [`OPEN`].
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Open {
    menu: Option<String>,
    page: Option<String>,
}

fn register_commands(radial: &Radial, store: &RadialStore, commands: &CommandRegistry) {
    let command = |id: &str, title: &str, icon: &str| {
        Command::new(id, title)
            .with_category(category::RADIAL)
            .with_icon(icon)
            .with_keywords(["radial", "pie", "ring", "wheel"])
    };
    let (this, store) = (radial.clone(), store.clone());
    commands.register(
        command(OPEN, "Open Radial Menu", "aperture").with_subtitle(
            "The first one, or {\"menu\": \"name or id\", \"page\": \"name or id\"}",
        ),
        Arc::new(move |invocation: &Invocation| {
            let open: Open = if invocation.args.is_null() {
                Open::default()
            } else {
                invocation.parse_args()?
            };
            let library = store.snapshot();
            let menu = find(&library, open.menu.as_deref()).ok_or_else(|| {
                CommandError::failed(match &open.menu {
                    Some(menu) => format!("there is no radial menu \"{menu}\""),
                    None => "there are no radial menus yet".to_owned(),
                })
            })?;
            let page = match &open.page {
                None => None,
                Some(wanted) => {
                    let is_it = |page: &&deck_radial::RadialPage| {
                        page.id.as_str() == wanted
                            || page.name.to_lowercase() == wanted.to_lowercase()
                    };
                    let page = menu.pages.iter().find(is_it).ok_or_else(|| {
                        CommandError::failed(format!("\"{}\" has no page \"{wanted}\"", menu.name))
                    })?;
                    Some(page.id.clone())
                }
            };
            this.open(&menu.id, page).map_err(CommandError::failed)
        }),
    );
    let simple =
        |id: &str, title: &str, icon: &str, run: fn(&Radial) -> Result<(), ServiceError>| {
            let this = radial.clone();
            commands.register(
                command(id, title, icon),
                Arc::new(move |_: &Invocation| run(&this).map_err(CommandError::failed)),
            );
        };
    simple(
        "radial.next_page",
        "Next Page of the Radial Menu",
        "redo",
        |radial| radial.turn(true),
    );
    simple(
        "radial.previous_page",
        "Previous Page of the Radial Menu",
        "undo",
        |radial| radial.turn(false),
    );
    simple(
        "radial.cancel",
        "Close the Radial Menu",
        "circle-x",
        Radial::cancel,
    );
}

/// The commands that open single menus follow the library.
fn register_menus(radial: &Radial, library: &RadialLibrary, commands: &CommandRegistry) {
    let menus: Vec<_> = (library.menus.iter())
        .map(|menu| (CommandId::new(format!("{OPEN}.{}", menu.id)), menu))
        // A file that somebody edited can have any text as an id.
        .filter(|(id, _)| id.is_well_formed())
        .collect();
    for command in commands.list() {
        let id = &command.id;
        let is_ours = id.as_str() != OPEN && id.is_under(OPEN);
        if is_ours && !menus.iter().any(|(wanted, _)| wanted == id) {
            commands.unregister(id.as_str());
        }
    }
    for (id, menu) in menus {
        let entry = Command::new(id.clone(), format!("Radial Menu: {}", menu.name))
            .with_category(category::RADIAL)
            .with_icon("aperture")
            .with_keywords(["radial", "pie", "ring", "wheel", "open"]);
        if commands.get(id.as_str()).as_ref() == Some(&entry) {
            continue;
        }
        let (radial, menu) = (radial.clone(), menu.id.clone());
        let run = move |_: &Invocation| radial.open(&menu, None).map_err(CommandError::failed);
        commands.register(entry, Arc::new(run));
    }
}
