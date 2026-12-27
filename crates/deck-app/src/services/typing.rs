//! Fixing what was just typed in the wrong keyboard layout: when `deck-typing` may read, what it is
//! told about the desktop, and what is missing before it can.
//!
//! No key and no text comes through here. The reader has them, and gives out nothing but a [`Fix`] that
//! can be run or dropped.
//!
//! While the option is off, which it is at first, the reader has no thread and nothing open. The thread
//! here only follows the settings and the focused window.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::fix_layout::is_left_alone;
use super::layouts::LayoutsError;
use super::state::lock;
use super::{
    ClipboardSettings, Input, LayoutSettings, Layouts, Lifecycle, STOP_LIMIT, ServiceError,
    ServiceId, Shortcuts,
};
use crate::shell::APP_ID;
use deck_core::bus::Bus;
use deck_core::flume::{self, Selector};
use deck_core::injected::OwnInput;
use deck_core::settings::{Section as _, SettingsStore};
use deck_input::layouts::{LayoutBackend, LayoutEvents};
use deck_input::{FocusedWindow, InputError, WindowKey};
use deck_layout::Layout;
use deck_typing::{
    DeckTypes, Fix, NoFix, Origin, Pause, Request, Setup, Situation, Status, Typing as Reader,
    Window,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// How often to look how the reader is doing, for Diagnostics.
const LOOK: Duration = Duration::from_secs(2);
/// The same while it starts.
const LOOK_AT_START: Duration = Duration::from_millis(50);
/// How long after a shortcut a fix is taken for what it asked for.
const JUST_PRESSED: Duration = Duration::from_secs(1);
/// How the keys of the diagnostics start.
const SETUP: &str = "setup:";

/// Makes the reader. It opens nothing before it is switched on.
pub type ReaderMaker =
    Arc<dyn Fn(Arc<dyn LayoutBackend>, OwnInput, deck_typing::Shortcuts) -> Reader + Send + Sync>;

/// The place of the reader, which is empty before the start and after the end.
#[derive(Clone, Default)]
pub(super) struct ReaderSlot(Arc<Mutex<Option<Reader>>>);

impl ReaderSlot {
    fn get(&self) -> Option<Reader> {
        lock(&self.0).clone()
    }

    /// Hold it while the deck presses keys, pastes or clicks: then nothing is read, and what was typed
    /// before is forgotten.
    pub fn deck_types(&self) -> Option<DeckTypes> {
        Some(self.get()?.deck_types())
    }
}

/// What a fix can start with.
pub(crate) enum Typed {
    /// There is something. It has to be run soon.
    Fix {
        fix: Box<Fix>,
        /// Where it was typed.
        window: WindowKey,
        /// A window of ours was open above that one.
        is_from_popup: bool,
    },
    /// Nothing was typed that can be fixed.
    Nothing,
    /// The option is off.
    Off,
    /// The option is on, and a step is missing.
    NeedsSetup(Option<Setup>),
    /// Another fix is on its way.
    Busy,
}

/// The windows of ours that are open above the application the user is in.
#[derive(Default)]
struct Popups {
    count: usize,
    /// The window that had the keyboard when the first of them opened.
    below: Option<WindowKey>,
}

/// What keeps the reader still for a window of ours. Empty while there is no reader.
type Pausing = Arc<Mutex<Option<deck_typing::OwnWindow>>>;

struct Shared {
    reader: ReaderSlot,
    /// The windows that were opened before there was a reader. It is held while the reader comes, so that
    /// no window is missed.
    early: Mutex<Vec<Weak<Mutex<Option<deck_typing::OwnWindow>>>>>,
    settings: SettingsStore,
    input: Input,
    layouts: Layouts,
    own: OwnInput,
    diagnostics: Diagnostics,
    states: Bus<ServiceId>,
    /// How many shortcuts and macros are being recorded.
    recordings: AtomicUsize,
    /// Held from looking at the desktop until the reader knows it, so that no older news comes last.
    telling: Mutex<()>,
    popups: Mutex<Popups>,
    /// The group that the user is still in after switching the option off in this run.
    left_over: Mutex<Option<String>>,
}

/// Fixing what was just typed. Clones share it.
#[derive(Clone)]
pub struct Typing(Arc<Shared>);

impl Typing {
    pub(super) fn new(
        reader: ReaderSlot,
        settings: &SettingsStore,
        input: &Input,
        layouts: &Layouts,
        own: &OwnInput,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Shared {
            reader,
            early: Mutex::default(),
            settings: settings.clone(),
            input: input.clone(),
            layouts: layouts.clone(),
            own: own.clone(),
            diagnostics: diagnostics.clone(),
            states: states.clone(),
            recordings: AtomicUsize::new(0),
            telling: Mutex::default(),
            popups: Mutex::default(),
            left_over: Mutex::default(),
        }))
    }

    /// Makes the reader and follows the settings and the focused window from now on.
    pub(super) fn start(&self, make: &ReaderMaker, shortcuts: &Shortcuts, lifecycle: &Lifecycle) {
        let shared = &self.0;
        // First the changes, so that none is missed.
        let focus = shared.input.subscribe_focus();
        let changes = shared.settings.subscribe();
        let states = shared.states.subscribe();
        // The backend of the fixes, opened when the reader needs it.
        let layouts = Arc::new(shared.layouts.clone());
        let shortcuts = shortcuts.clone();
        let all_keys = Arc::new(move || shortcuts.all_keys());
        let reader = make(layouts, shared.own.clone(), all_keys);
        {
            let mut early = lock(&shared.early);
            for window in early.drain(..).filter_map(|window| window.upgrade()) {
                let paused = reader.own_window();
                paused.has_keyboard();
                *lock(&window) = Some(paused);
            }
            *lock(&shared.reader.0) = Some(reader);
        }
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("typed text".into())
            .spawn(move || {
                enum Next {
                    Focus,
                    Settings(String),
                    State(ServiceId),
                    End,
                }
                this.tell();
                this.follow_the_switch(true);
                let mut last = Status::Off;
                loop {
                    let status = this.status();
                    // Which app pauses it is no news for the other pages.
                    let is_news = match (&status, &last) {
                        (Status::Paused(Pause::Starting), _) => false,
                        (Status::Reading | Status::Paused(_), Status::Paused(Pause::Starting)) => {
                            true
                        }
                        (
                            Status::Reading | Status::Paused(_),
                            Status::Reading | Status::Paused(_),
                        ) => false,
                        (now, before) => now != before,
                    };
                    if is_news {
                        this.report(&status);
                        this.0.states.publish(ServiceId::Typing);
                    }
                    let selector = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(&focus, |news| news.map_or(Next::End, |_| Next::Focus))
                        .recv(&changes, |change| {
                            change.map_or(Next::End, |change| Next::Settings(change.section))
                        })
                        .recv(&states, |state| state.map_or(Next::End, Next::State));
                    let next = match &status {
                        Status::Off => Some(selector.wait()),
                        Status::Paused(Pause::Starting) => {
                            selector.wait_timeout(LOOK_AT_START).ok()
                        }
                        _ => selector.wait_timeout(LOOK).ok(),
                    };
                    last = status;
                    match next {
                        Some(Next::Focus | Next::State(ServiceId::Windows)) => this.tell(),
                        Some(Next::Settings(section)) if section == ClipboardSettings::NAME => {
                            this.tell();
                        }
                        Some(Next::Settings(section)) if section == LayoutSettings::NAME => {
                            this.tell();
                            this.follow_the_switch(false);
                        }
                        Some(Next::Settings(_) | Next::State(_)) | None => {}
                        Some(Next::End) => break,
                    }
                }
            });
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Typing, STOP_LIMIT, move || {
            // What was typed is gone when this returns. With the last handle the thread ends.
            if let Some(reader) = lock(&this.0.reader.0).take() {
                reader.set_enabled(false);
            }
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the thread that follows the focus for typed text panicked");
            }
        });
    }

    /// Switches the reader as the settings say. `is_start` is for a switch that the user has not just
    /// touched.
    fn follow_the_switch(&self, is_start: bool) {
        let Some(reader) = self.0.reader.get() else {
            return;
        };
        let wanted = self.0.settings.get::<LayoutSettings>().fix_typed;
        if wanted == (reader.status() != Status::Off) {
            return;
        }
        reader.set_enabled(wanted);
        if is_start {
            return;
        }
        let left_over = match wanted {
            // The only moment at which the dialog of macOS does not come out of the blue.
            true => {
                reader.request_access();
                None
            }
            false => reader.group(),
        };
        *lock(&self.0.left_over) = left_over;
    }

    /// Tells the reader who has the keyboard and what may be read, as it is now.
    fn tell(&self) {
        let _alone = lock(&self.0.telling);
        if let Some(reader) = self.0.reader.get() {
            reader.set_situation(self.situation());
        }
    }

    fn situation(&self) -> Situation {
        let shared = &self.0;
        let settings: LayoutSettings = shared.settings.get();
        let (window, unwatched) = match shared.input.focused_window() {
            Ok(window) => (window, false),
            Err(ServiceError::Starting(_)) => (None, false),
            Err(_) => (None, true),
        };
        let window = window.and_then(|focused| {
            let mut window = Window::new(&focused, name_of(&focused))?;
            window.own |= is_ours(&focused);
            let ignored = shared.settings.get::<ClipboardSettings>().ignored_apps;
            window.listed = is_left_alone(&focused, &settings.ignored_apps, &ignored);
            Some(window)
        });
        Situation {
            window,
            skip_fullscreen: settings.skip_fullscreen,
            recording: shared.recordings.load(Ordering::Acquire) > 0,
            unwatched,
        }
    }

    /// Lists what is missing, and only while the option is on.
    fn report(&self, status: &Status) {
        let missing = match status {
            Status::NeedsSetup(missing) => missing.as_slice(),
            // It is known in a moment.
            Status::Paused(Pause::Starting) => return,
            Status::Off | Status::Reading | Status::Paused(_) => &[],
        };
        let problems = missing.iter().enumerate().map(|(index, setup)| {
            Diagnostic::warning(
                ServiceId::Typing,
                format!("{SETUP}{index}"),
                format!("What you type is not fixed. {}", setup.heading()),
            )
            .with_fix(advice(setup))
        });
        (self.0.diagnostics).replace(ServiceId::Typing, SETUP, problems.collect());
    }

    /// Whether it reads, and if not, why.
    pub fn status(&self) -> Status {
        self.0.reader.get().map_or(Status::Off, |it| it.status())
    }

    /// Looks at the setup again at once.
    pub fn check_again(&self) {
        if let Some(reader) = self.0.reader.get() {
            reader.check_again();
        }
    }

    /// The group that still lets every program of the user read the keyboard, after they have switched
    /// the option off in this run.
    pub fn left_over_group(&self) -> Option<String> {
        lock(&self.0.left_over).clone()
    }

    /// Pauses the reader for a window that opens above the application the user is in and takes the
    /// keyboard, such as the palette. Take it when the window is asked for, tell it when the window
    /// [has the keyboard](OwnWindow::has_keyboard) and when it is
    /// [about to close](OwnWindow::gives_back), and drop it when the focus is back. Until then
    /// [`Self::begin`] is about the window below.
    pub fn popup(&self) -> OwnWindow {
        self.above(Reader::own_window)
    }

    /// The same for a window that never gets the keyboard, such as a radial menu.
    pub fn overlay(&self) -> OwnWindow {
        self.above(Reader::window_above)
    }

    fn above(&self, pause: fn(&Reader) -> deck_typing::OwnWindow) -> OwnWindow {
        let window = self.0.input.focused_window().ok().flatten();
        {
            let mut popups = lock(&self.0.popups);
            if popups.count == 0 {
                popups.below = window.filter(|it| !is_ours(it)).and_then(|it| it.key());
            }
            popups.count += 1;
        }
        OwnWindow {
            is_popup_of: Some(self.0.clone()),
            paused: self.pause(pause),
        }
    }

    fn pause(&self, pause: fn(&Reader) -> deck_typing::OwnWindow) -> Pausing {
        let mut early = lock(&self.0.early);
        let reader = self.0.reader.get();
        let paused = Arc::new(Mutex::new(reader.as_ref().map(pause)));
        if reader.is_none() {
            early.retain(|window| window.strong_count() > 0);
            early.push(Arc::downgrade(&paused));
        }
        paused
    }

    /// Pauses the reader while the main window has the keyboard. A fix that is asked for there is about
    /// no other window.
    pub fn main_window(&self) -> OwnWindow {
        let window = OwnWindow {
            is_popup_of: None,
            paused: self.pause(Reader::own_window),
        };
        window.has_keyboard();
        window
    }

    /// Pauses the reader while a shortcut or a macro is recorded, until the result is dropped.
    pub fn recording(&self) -> Recording {
        self.0.recordings.fetch_add(1, Ordering::AcqRel);
        self.tell();
        Recording(self.clone())
    }

    /// Waits until the reader has seen everything that a test has done so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settle(&self) {
        self.tell();
        if let Some(reader) = self.0.reader.get() {
            reader.settle();
        }
    }

    /// Takes what was just typed out of the reader. Call it before anything of ours presses a key or
    /// closes its window. Takes 50 ms at most.
    pub(crate) fn begin(&self, shortcuts: &Shortcuts) -> Typed {
        let Some(reader) = self.0.reader.get() else {
            return Typed::Off;
        };
        match reader.status() {
            Status::Off => return Typed::Off,
            Status::NeedsSetup(missing) => return Typed::NeedsSetup(missing.into_iter().next()),
            Status::Reading | Status::Paused(_) => {}
        }
        let (window, from) = {
            let popups = lock(&self.0.popups);
            match popups.count {
                0 => {
                    let window = self.0.input.focused_window().ok().flatten();
                    let window = window.filter(|it| !is_ours(it));
                    (window.and_then(|it| it.key()), Origin::OtherApp)
                }
                _ => (popups.below.clone(), Origin::OwnWindow),
            }
        };
        let Some(window) = window else {
            return Typed::Nothing;
        };
        let mut request = Request::new(window.clone(), from);
        request.triggers = shortcuts.just_pressed(JUST_PRESSED);
        match reader.begin(request) {
            Ok(fix) => Typed::Fix {
                fix: Box::new(fix),
                window,
                is_from_popup: from == Origin::OwnWindow,
            },
            Err(NoFix::Nothing) => Typed::Nothing,
            Err(NoFix::Off) => Typed::Off,
            Err(NoFix::NeedsSetup) => Typed::NeedsSetup(None),
            Err(NoFix::Busy) => Typed::Busy,
        }
    }
}

/// A window of ours is open; see [`Typing::popup`].
#[must_use = "it only pauses until it is dropped"]
pub struct OwnWindow {
    is_popup_of: Option<Arc<Shared>>,
    paused: Pausing,
}

impl OwnWindow {
    /// The window has the keyboard now, so what is typed is no longer for the application below. Takes 50 ms
    /// at most.
    pub fn has_keyboard(&self) {
        if let Some(paused) = &*lock(&self.paused) {
            paused.has_keyboard();
        }
    }

    /// Another window has taken the keyboard, so this one closes.
    pub fn lost_keyboard(&self) {
        if let Some(paused) = &*lock(&self.paused) {
            paused.lost_keyboard();
        }
    }

    /// The window is about to close. Call it before it goes: what is typed after that may be for the
    /// application below. Takes 50 ms at most.
    pub fn gives_back(&self) {
        if let Some(paused) = &*lock(&self.paused) {
            paused.gives_back();
        }
    }
}

impl std::fmt::Debug for OwnWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OwnWindow")
    }
}

impl Drop for OwnWindow {
    fn drop(&mut self) {
        if let Some(shared) = &self.is_popup_of {
            let mut popups = lock(&shared.popups);
            popups.count = popups.count.saturating_sub(1);
            if popups.count == 0 {
                popups.below = None;
            }
        }
    }
}

/// Something is being recorded; see [`Typing::recording`].
#[must_use = "it only pauses until it is dropped"]
pub struct Recording(Typing);

impl Drop for Recording {
    fn drop(&mut self) {
        self.0.0.recordings.fetch_sub(1, Ordering::AcqRel);
        self.0.tell();
    }
}

fn is_ours(window: &FocusedWindow) -> bool {
    window.pid == Some(std::process::id()) || window.app_id == APP_ID
}

/// What to call the application on the screen.
fn name_of(window: &FocusedWindow) -> String {
    let last = window.app_id.rsplit('.').next().unwrap_or_default();
    match (last, &window.process) {
        ("", Some(process)) => process.clone(),
        (last, _) => last.to_owned(),
    }
}

/// What to do about a missing step. The commands stand on indented lines, where the pages find them.
fn advice(setup: &Setup) -> String {
    let mut advice = setup.text();
    if let Some(command) = setup.command() {
        advice.push_str(&format!("\n    {command}"));
    }
    if let Some(command) = setup.undo_command() {
        advice.push_str(&format!("\nTo undo it:\n    {command}"));
    }
    if let Some(permission) = setup.permission() {
        advice.push_str(&format!(" To do so, {}.", permission.advice()));
    }
    advice
}

/// For the reader: the backend that the fixes switch with. It is opened with the first question, and
/// tried again with the next one if that fails.
impl LayoutBackend for Layouts {
    fn name(&self) -> &'static str {
        "the keyboard layouts of the app"
    }

    fn list(&self) -> deck_input::Result<Vec<Layout>> {
        self.backend().map_err(input_error)?.list()
    }

    fn active(&self) -> deck_input::Result<Option<usize>> {
        self.backend().map_err(input_error)?.active()
    }

    fn activate(&self, index: usize) -> deck_input::Result<()> {
        self.backend().map_err(input_error)?.activate(index)
    }

    fn watch(&self) -> deck_input::Result<LayoutEvents> {
        self.backend().map_err(input_error)?.watch()
    }
}

fn input_error(error: LayoutsError) -> InputError {
    match error {
        LayoutsError::Input(error) => error,
        other => InputError::Service {
            service: "the keyboard layouts",
            message: other.to_string(),
        },
    }
}
