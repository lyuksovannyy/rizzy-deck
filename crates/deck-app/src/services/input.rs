//! Simulated keys and mouse, the focused window, and the clipboard.

use super::diagnostics::Diagnostics;
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::typing::ReaderSlot;
use super::{Factory, Lifecycle, Request, STOP_LIMIT};
use crate::shell::APP_ID;
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Selector, Sender};
use deck_core::injected::OwnInput;
use deck_core::keys::Modifiers;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_input::{
    ActiveScreen, DisplaySelector, FocusedWindow, InputError, InputSimulator, WindowWatcher,
};
use deck_macos::{Access, Permission};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often to look whether the user has given the permission that is missing.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// How long [`Input::recent_windows`] remembers a window.
const RECENT: Duration = Duration::from_secs(5);

/// The section "input" of the settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputSettings {
    /// Type text through the desktop portal where nothing else can.
    pub allow_portal: bool,
    /// Type text by pasting it where nothing else can.
    pub allow_clipboard: bool,
}

impl Section for InputSettings {
    const NAME: &'static str = "input";

    fn descriptors() -> Vec<SettingDescriptor> {
        if !cfg!(target_os = "linux") {
            return Vec::new();
        }
        let toggle =
            |key, title| SettingDescriptor::new(Self::NAME, key, title, SettingKind::Toggle);
        vec![
            toggle("allow_portal", "Type through the desktop portal")
                .with_description(
                    "For characters that your keyboard layout does not have. The desktop asks for \
                     permission the first time.",
                )
                .with_keywords(["macros", "text"]),
            toggle("allow_clipboard", "Type through the clipboard")
                .with_description(
                    "The last resort for typing text: paste it, then put the old content back.",
                )
                .with_keywords(["macros", "text", "paste"]),
        ]
    }
}

/// Why a key was not pressed.
#[derive(Debug, thiserror::Error)]
pub enum InputServiceError {
    /// The service does not run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The system refused.
    #[error(transparent)]
    Input(#[from] InputError),
}

/// Copies a text without a focused window. [`InputError::Unsupported`] leaves it to the toolkit.
pub type Copier = Arc<dyn Fn(&str) -> Result<(), InputError> + Send + Sync>;

/// Tells which modifiers are held on the keyboard; `None` if the system does not say.
pub type HeldModifiers = Arc<dyn Fn() -> Result<Option<Modifiers>, InputError> + Send + Sync>;

/// How long the desktop gets to give the focus to another window after one of ours has closed, at
/// least. Not all watchers notice our windows without a frame, so the window that had the focus before
/// may be the focused one all the time. That it has the keyboard again takes a moment even so.
pub const HAND_OVER: Duration = Duration::from_millis(60);
/// How often to look after that whether it has, and how many times.
pub const LOOK: Duration = Duration::from_millis(20);
pub const LOOKS: usize = 25;

/// Whose window has the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Keys go to this application.
    Ours,
    /// They go to another one.
    Another,
    /// No window has the focus.
    Nobody,
    /// This system does not tell.
    Unknown,
}

impl Focus {
    fn of(window: Result<Option<FocusedWindow>, ServiceError>) -> Self {
        match window {
            Ok(Some(window)) => {
                match window.pid == Some(std::process::id()) || window.app_id == APP_ID {
                    true => Self::Ours,
                    false => Self::Another,
                }
            }
            Ok(None) => Self::Nobody,
            Err(_) => Self::Unknown,
        }
    }

    /// Whether waiting for another window is over.
    pub fn is_settled(self) -> bool {
        matches!(self, Self::Another | Self::Unknown)
    }
}

type Act = Box<dyn FnOnce(&mut dyn InputSimulator) + Send>;

struct Job {
    act: Act,
    /// It types again what the user has typed, and tells the reader of that itself.
    is_fix: bool,
}

/// The input service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Input {
    simulator: Slot<Sender<Job>>,
    watcher: Slot<Arc<dyn WindowWatcher>>,
    focused: Arc<Mutex<Option<FocusedWindow>>>,
    /// The windows that had the focus a moment ago, and when they lost it.
    recent: Arc<Mutex<VecDeque<(Instant, FocusedWindow)>>>,
    /// Whether the watcher has said which window has the focus.
    is_reported: Arc<AtomicBool>,
    focus_changes: Bus<Option<FocusedWindow>>,
    /// Set once the watcher has no more news. It can still list the windows.
    went_silent: Arc<Mutex<Option<ServiceError>>>,
    copier: Arc<Mutex<Option<Copier>>>,
    held: Arc<Mutex<Option<HeldModifiers>>>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    requests: Sender<Request>,
    /// Whether the user was asked for the permission in this run.
    asked: Arc<AtomicBool>,
    /// Hears when keys are pressed.
    own: OwnInput,
    /// Reads what the user types, and must not take our keys for that.
    reader: ReaderSlot,
}

/// The permission without which a service does not run, if that is why.
fn missing_permission(error: &ServiceError) -> Option<Permission> {
    match error {
        ServiceError::Unavailable { fix: Some(fix), .. } => Permission::mentioned_in(fix),
        _ => None,
    }
}

impl Input {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        requests: Sender<Request>,
        states: &Bus<ServiceId>,
        own: &OwnInput,
        reader: &ReaderSlot,
    ) -> Self {
        Self {
            simulator: Slot::new(ServiceId::Input, states.clone()),
            watcher: Slot::new(ServiceId::Windows, states.clone()),
            focused: Arc::default(),
            recent: Arc::default(),
            is_reported: Arc::default(),
            focus_changes: Bus::new(),
            went_silent: Arc::default(),
            copier: Arc::default(),
            held: Arc::default(),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            requests,
            asked: Arc::default(),
            own: own.clone(),
            reader: reader.clone(),
        }
    }

    /// Sets how [`Self::copy`] works.
    pub(super) fn set_copier(&self, copier: Copier) {
        *lock(&self.copier) = Some(copier);
    }

    /// Sets how [`Self::held_modifiers`] finds out.
    pub(super) fn set_held_modifiers(&self, held: HeldModifiers) {
        *lock(&self.held) = Some(held);
    }

    /// The modifiers that are held on the keyboard now; `None` if the system does not tell. May ask
    /// the desktop, so not on the main thread.
    pub fn held_modifiers(&self) -> Result<Option<Modifiers>, InputError> {
        let held = lock(&self.held).clone();
        held.map_or(Ok(None), |held| held())
    }

    /// Opens the simulator on the thread that uses it. Opening takes a moment, so this returns
    /// before.
    pub(super) fn start_simulator(
        &self,
        open: &Factory<Box<dyn InputSimulator>>,
        lifecycle: &Lifecycle,
    ) {
        self.simulator.starting();
        let changes = self.settings.subscribe();
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let open = open.clone();
        let worker = std::thread::Builder::new()
            .name("input".into())
            .spawn(move || {
                enum Next {
                    Job(Job),
                    Settings(String),
                    Check,
                    End,
                }
                let (sender, mut jobs) = flume::unbounded::<Job>();
                let mut simulator = this.open_simulator(&open, sender);
                // Whether it worked before, so that it may do so again without the user.
                let mut is_lost = false;
                // Kept while a key is held between two jobs.
                let mut holding = None;
                loop {
                    let mut selector = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(&changes, |change| {
                            change.map_or(Next::End, |change| Next::Settings(change.section))
                        });
                    if simulator.is_some() {
                        selector = selector.recv(&jobs, |job| job.map_or(Next::End, Next::Job));
                    }
                    let missing = (this.simulator.get().err())
                        .as_ref()
                        .and_then(missing_permission);
                    is_lost &= simulator.is_none();
                    let next = match missing.is_some() || is_lost {
                        true => selector.wait_timeout(CHECK_EVERY).unwrap_or(Next::Check),
                        false => selector.wait(),
                    };
                    match next {
                        // The user has given it meanwhile, so nobody has to start the program again.
                        Next::Check if is_lost => {
                            if let Ok(again) = open() {
                                let (sender, receiver) = flume::unbounded::<Job>();
                                jobs = receiver;
                                simulator = this.opened(Ok(again), sender);
                            }
                        }
                        Next::Check => {
                            if missing.is_some_and(|it| it.access() == Access::Granted) {
                                let (sender, receiver) = flume::unbounded::<Job>();
                                jobs = receiver;
                                simulator = this.open_simulator(&open, sender);
                            }
                        }
                        Next::Job(job) => {
                            if let Some(simulator) = &mut simulator {
                                let unread = match job.is_fix {
                                    true => None,
                                    false => this.reader.deck_types(),
                                };
                                let sending = this.own.sending();
                                (job.act)(&mut **simulator);
                                let is_holding = !simulator.held_keys().is_empty();
                                holding = is_holding.then_some((sending, unread));
                            }
                            // The status has to say so, and why. Often it was only for a moment, such
                            // as while another user had the screen.
                            if simulator.as_ref().is_some_and(|it| it.is_broken()) {
                                drop(simulator.take());
                                holding = None;
                                let (sender, receiver) = flume::unbounded::<Job>();
                                jobs = receiver;
                                simulator = this.open_simulator(&open, sender);
                                is_lost = true;
                            }
                        }
                        Next::Settings(section) if section == InputSettings::NAME => {
                            // Releases what is held, and removes the devices of the old one.
                            drop(simulator.take());
                            holding = None;
                            let (sender, receiver) = flume::unbounded::<Job>();
                            jobs = receiver;
                            simulator = this.open_simulator(&open, sender);
                        }
                        Next::Settings(_) => {}
                        Next::End => break,
                    }
                }
                if let Some(mut simulator) = simulator
                    && let Err(error) = simulator.release_all()
                {
                    log::error!("a simulated key may still be held: {error}");
                }
                drop(holding);
            });
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Input, STOP_LIMIT, move || {
            this.simulator.stop();
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the input thread panicked");
            }
        });
    }

    fn open_simulator(
        &self,
        open: &Factory<Box<dyn InputSimulator>>,
        jobs: Sender<Job>,
    ) -> Option<Box<dyn InputSimulator>> {
        self.simulator.starting();
        self.opened(open(), jobs)
    }

    fn opened(
        &self,
        simulator: Result<Box<dyn InputSimulator>, ServiceError>,
        jobs: Sender<Job>,
    ) -> Option<Box<dyn InputSimulator>> {
        match simulator {
            Ok(simulator) => {
                log::info!("keys are simulated with {}", simulator.backend());
                self.diagnostics.clear_failure(ServiceId::Input);
                self.simulator.ready(jobs).then_some(simulator)
            }
            Err(error) => {
                self.diagnostics.report_failure(&error);
                self.simulator.failed(error);
                None
            }
        }
    }

    pub(super) fn start_watcher(
        &self,
        open: &Factory<Box<dyn WindowWatcher>>,
        lifecycle: &Lifecycle,
    ) {
        self.watcher.starting();
        let watching = open().and_then(|watcher| {
            let events = watcher.watch();
            let events = events.map_err(|error| input_error(ServiceId::Windows, &error))?;
            log::info!("the focused window comes from {}", watcher.backend());
            Ok((watcher, events))
        });
        let (watcher, events) = match watching {
            Ok(watching) => watching,
            Err(error) => {
                self.diagnostics.report_failure(&error);
                self.watcher.failed(error);
                return;
            }
        };
        if !self.watcher.ready(Arc::from(watcher)) {
            return;
        }
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("focused window".into())
            .spawn(move || {
                loop {
                    // `None` is the end, `Some(None)` that no window has the focus.
                    let next = Selector::new()
                        .recv(&ended, |_| None)
                        .recv(events.receiver(), |window| Some(window.ok()))
                        .wait();
                    let Some(window) = next else { break };
                    let Some(window) = window else {
                        // What was in front last must not be taken for what is in front now.
                        this.stopped_watching();
                        break;
                    };
                    let before = std::mem::replace(&mut *lock(&this.focused), window.clone());
                    this.remember(before);
                    this.is_reported.store(true, Ordering::Release);
                    this.focus_changes.publish(window);
                }
            });
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Windows, STOP_LIMIT, move || {
            this.watcher.stop();
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the window watcher panicked");
            }
        });
    }

    /// The desktop tells nothing any more.
    fn stopped_watching(&self) {
        let problem = "the desktop has stopped telling which app is in front";
        let error = ServiceError::unavailable(ServiceId::Windows, problem)
            .with_fix("Start Rizzy Deck again");
        self.diagnostics.report_failure(&error);
        *lock(&self.went_silent) = Some(error);
        *lock(&self.focused) = None;
        self.focus_changes.publish(None);
    }

    /// Whether keys can be simulated, and if not, why.
    pub fn status(&self) -> Result<(), ServiceError> {
        self.simulator.get().map(|_| ())
    }

    /// Lets `action` press keys and buttons and waits for its result. Actions run one after the
    /// other, on a thread of their own. Blocks, so not on the main thread; see [`Self::send`].
    pub fn simulate<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut dyn InputSimulator) -> Result<T, InputError> + Send + 'static,
    ) -> Result<T, InputServiceError> {
        Ok(self.wait_for(false, action)??)
    }

    /// [`Self::simulate`] for a fix of what the user has just typed. It must press nothing else, as the
    /// reader is not told of it here.
    pub(super) fn simulate_fix<T: Send + 'static>(
        &self,
        fix: impl FnOnce(&mut dyn InputSimulator) -> T + Send + 'static,
    ) -> Result<T, ServiceError> {
        self.wait_for(true, fix)
    }

    fn wait_for<T: Send + 'static>(
        &self,
        is_fix: bool,
        action: impl FnOnce(&mut dyn InputSimulator) -> T + Send + 'static,
    ) -> Result<T, ServiceError> {
        let (reply, result) = flume::bounded(1);
        let act = Box::new(move |simulator: &mut dyn InputSimulator| {
            // Fails when the caller is gone.
            let _ = reply.send(action(simulator));
        });
        self.queue(Job { act, is_fix })?;
        let result = result.recv();
        result.map_err(|_| ServiceError::Stopped(ServiceId::Input))
    }

    /// [`Self::simulate`] without waiting. What goes wrong is in the log.
    pub fn send(
        &self,
        action: impl FnOnce(&mut dyn InputSimulator) -> Result<(), InputError> + Send + 'static,
    ) -> Result<(), ServiceError> {
        let act = Box::new(move |simulator: &mut dyn InputSimulator| {
            if let Err(error) = action(simulator) {
                log::error!("a key or button could not be simulated: {error}");
            }
        });
        self.queue(Job { act, is_fix: false })
    }

    fn queue(&self, job: Job) -> Result<(), ServiceError> {
        let jobs = self.simulator.get().inspect_err(|error| {
            // Now the user can see what it is for. Whoever wanted the key tells them how it went.
            if let Some(permission) = missing_permission(error)
                && !self.asked.swap(true, Ordering::Relaxed)
                && let Err(why) = permission.request()
            {
                log::warn!("macOS was not asked for the permission: {why}");
            }
        })?;
        jobs.send(job)
            .map_err(|_| ServiceError::Stopped(ServiceId::Input))
    }

    /// The window that has the focus; `None` if none has it. Cheap.
    pub fn focused_window(&self) -> Result<Option<FocusedWindow>, ServiceError> {
        self.watcher_status()?;
        Ok(lock(&self.focused).clone())
    }

    /// The screen that the user is at, if the desktop tells. Cheap.
    pub fn active_screen(&self) -> Option<ActiveScreen> {
        self.watcher.get().ok()?.active_screen().ok()
    }

    /// Whose window has the focus. Cheap.
    pub fn focus(&self) -> Focus {
        Focus::of(self.focused_window())
    }

    fn remember(&self, window: Option<FocusedWindow>) {
        let now = Instant::now();
        let mut recent = lock(&self.recent);
        recent.retain(|(at, _)| now.duration_since(*at) < RECENT);
        recent.extend(window.map(|window| (now, window)));
    }

    /// The windows that lost the focus not longer than `within` ago, the last one first. For what
    /// happens in a window that closes itself at once.
    pub fn recent_windows(&self, within: Duration) -> Vec<FocusedWindow> {
        let recent = lock(&self.recent);
        let recent = recent.iter().rev();
        let recent = recent.take_while(|(at, _)| at.elapsed() < within);
        recent.map(|(_, window)| window.clone()).collect()
    }

    /// Whether [`Self::focused_window`] works here, and if not, why.
    pub fn watcher_status(&self) -> Result<(), ServiceError> {
        self.watcher.get()?;
        lock(&self.went_silent).clone().map_or(Ok(()), Err)
    }

    /// Whether this desktop leaves it to a guess if a window is full screen. Cheap.
    pub fn guesses_fullscreen(&self) -> bool {
        (self.watcher.get()).is_ok_and(|watcher| watcher.guesses_fullscreen())
    }

    /// Waits until it is known which window has the focus, unless it never will be, but not longer
    /// than `timeout`.
    pub(super) fn wait_for_window(&self, timeout: Duration) {
        let until = Instant::now() + timeout;
        while !self.is_reported.load(Ordering::Acquire)
            && matches!(
                self.watcher_status(),
                Ok(()) | Err(ServiceError::Starting(_))
            )
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The focused window after every change.
    pub fn subscribe_focus(&self) -> Receiver<Option<FocusedWindow>> {
        self.focus_changes.subscribe()
    }

    /// The windows that are open, to choose an application from. [`InputError::Unsupported`] where
    /// the desktop does not tell. Blocks for a moment, so not on the main thread.
    pub fn windows(&self) -> Result<Vec<FocusedWindow>, InputServiceError> {
        Ok(self.watcher.get()?.windows()?)
    }

    /// Where the pointer is, in the pixels of the main display that macros count in. Blocks for a
    /// moment, so not on the main thread.
    pub fn pointer(&self) -> Result<(i32, i32), InputServiceError> {
        let point = self.simulate(|input| input.pointer(&DisplaySelector::Primary))?;
        Ok((point.x.floor() as i32, point.y.floor() as i32))
    }

    /// Copies text, also while none of our windows has the focus. May block for a moment, so not
    /// on the main thread, which has `cx.write_to_clipboard`.
    pub fn copy(&self, text: &str) -> Result<(), ServiceError> {
        // Wayland gives the clipboard only to the focused window, except through data control.
        let copier = lock(&self.copier).clone();
        match copier.map(|copy| copy(text)) {
            Some(Ok(())) => return Ok(()),
            None | Some(Err(InputError::Unsupported(_))) => {}
            Some(Err(error)) => log::warn!("copying without a window did not work: {error}"),
        }
        self.requests
            .send(Request::Copy(text.to_owned()))
            .map_err(|_| ServiceError::Stopped(ServiceId::Input))
    }
}

/// An error of `deck-input` as the reason that a service is not available.
pub(super) fn input_error(service: ServiceId, error: &InputError) -> ServiceError {
    match error {
        InputError::Permission { what, fix } => {
            ServiceError::unavailable(service, format!("no permission for {what}")).with_fix(fix)
        }
        other => ServiceError::unavailable(service, other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_window_has_the_focus() {
        let window = |app_id: &str, pid| {
            Ok(Some(FocusedWindow {
                app_id: app_id.into(),
                pid,
                ..FocusedWindow::default()
            }))
        };
        let me = std::process::id();
        assert_eq!(Focus::of(window("kate", Some(me))), Focus::Ours);
        assert_eq!(Focus::of(window(APP_ID, None)), Focus::Ours);
        assert_eq!(Focus::of(window("kate", None)), Focus::Another);
        assert_eq!(Focus::of(Ok(None)), Focus::Nobody);
        let unknown = Focus::of(Err(ServiceError::Stopped(ServiceId::Input)));
        assert_eq!(unknown, Focus::Unknown);
        let settled = [Focus::Another, Focus::Unknown];
        assert!(settled.iter().all(|focus| focus.is_settled()));
        assert!(![Focus::Ours, Focus::Nobody].iter().any(|f| f.is_settled()));
    }
}
