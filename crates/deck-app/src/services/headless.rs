//! Back ends for tests, which touch no device, no desktop and no network.
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use rizzy_deck::services::headless::Headless;
//!
//! let folder = std::env::temp_dir().join("a-test");
//! let app = Headless::start(&folder)?;
//! app.keys.press("command:recorder.toggle");
//! # Ok(())
//! # }
//! ```
//!
//! A test of the user interface installs the services in place of the real ones:
//!
//! ```ignore
//! let app = Headless::start(folder.path())?;
//! cx.update(|cx| rizzy_deck::app::install(app.services.clone(), app.requests.clone(), cx));
//! ```
//!
//! What has no back end here (virtual devices, screens, Discord, the virtual camera, the focused
//! window) is off, and its handles return [`ServiceError::Off`](super::ServiceError::Off).

use super::state::lock;
use super::{Backends, GlobalKeys, Request, Services};
use deck_core::bus::Bus;
use deck_core::command::CommandRegistry;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::keys::Modifiers;
use deck_core::paths::{Paths, PathsError};
use deck_core::settings::{SettingsError, SettingsStore};
use deck_core::shortcut::{Shortcut, Trigger};
use deck_hotkeys::{
    BindingState, BindingStatus, CaptureOptions, HotkeyError, HotkeyEvent, HotkeySpec, HotkeyState,
    HotkeyStatus, RawEvent,
};
use deck_input::Simulator;
use deck_palette::PaletteDeps;
use deck_palette::cache::Catalog;
use deck_palette::open::{CommandLine, OpenError, Opener};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the start may take in a test.
const PATIENCE: Duration = Duration::from_secs(60);

/// Why [`Headless::start`] failed.
#[derive(Debug, thiserror::Error)]
pub enum HeadlessError {
    /// The folder cannot be used.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// The settings in the folder cannot be read.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// A service hung.
    #[error("the services did not start in time")]
    Slow,
}

/// Running services without devices, and the levers of what stands in for them. Dropping it shuts
/// the services down.
pub struct Headless {
    /// The services.
    pub services: Services,
    /// What the main thread is asked to do. Give it to [`crate::app::install`], or read it.
    pub requests: Receiver<Request>,
    /// The global shortcuts.
    pub keys: FakeKeys,
    /// What was typed, clicked and moved.
    pub typed: deck_input::Recorder,
    /// Addresses, files and programs that were opened.
    pub opened: Opened,
}

impl Headless {
    /// Starts everything that works without devices, with all files below `folder`, and waits for
    /// it.
    pub fn start(folder: &Path) -> Result<Self, HeadlessError> {
        let mut app = Self::prepare(folder)?;
        let backends = app.backends();
        app.run(backends)?;
        Ok(app)
    }

    /// The services before their start, for a test that changes the back ends first.
    pub fn prepare(folder: &Path) -> Result<Self, HeadlessError> {
        let paths = Paths::with_root(folder);
        paths.create_all()?;
        let settings = SettingsStore::open(&paths)?;
        let opened = Opened::default();
        let opener = opened.clone();
        let (services, requests) =
            Services::build(paths, settings, |settings, commands, paths| PaletteDeps {
                opener: Arc::new(opener),
                ..palette(settings, commands, paths)
            });
        Ok(Self {
            services,
            requests,
            keys: FakeKeys::default(),
            typed: deck_input::Recorder::new(),
            opened,
        })
    }

    /// The back ends that stand in for the real ones.
    pub fn backends(&self) -> Backends {
        let keys = self.keys.clone();
        let typed = self.typed.clone();
        let paths = self.services.paths.clone();
        let settings = self.services.settings.clone();
        Backends {
            soundpad: true,
            audio: Some(Arc::new(|| Ok(Box::new(deck_audio::NullBackend)))),
            recorder: true,
            input: Some(Arc::new(move || {
                Ok(Box::new(Simulator::new(typed.clone(), Duration::ZERO)))
            })),
            macros: true,
            ai: Some(Arc::new(move || {
                // No environment, so no keys, and no folders, so no command line tools.
                let secrets = deck_ai::Secrets::with_env(&paths, |_| None);
                let detector = deck_ai::Detector::with_dirs([]);
                Ok(deck_ai::Registry::with_parts(
                    &paths,
                    settings.get(),
                    secrets,
                    detector,
                ))
            })),
            extensions: Some(vec![deck_ext::color_tools::BUILT_IN]),
            shortcuts: Some(Arc::new(move || Ok(Arc::new(keys.clone())))),
            ..Backends::none()
        }
    }

    /// Starts these back ends and waits for them.
    pub fn run(&mut self, backends: Backends) -> Result<(), HeadlessError> {
        self.services.start(backends);
        if self.services.wait_started(PATIENCE) {
            Ok(())
        } else {
            Err(HeadlessError::Slow)
        }
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        self.services.shutdown();
    }
}

/// What the palette searches without a system: commands and settings, no programs and no network.
pub(super) fn palette(
    settings: SettingsStore,
    commands: CommandRegistry,
    _: &Paths,
) -> PaletteDeps {
    PaletteDeps {
        settings,
        commands,
        shortcut_of: None,
        calculator: None,
        fetch: None,
        opener: Arc::new(Opened::default()),
        apps: Catalog::fixed(Vec::new()),
        browsers: Catalog::fixed(Vec::new()),
        usage_file: None,
    }
}

/// An [`Opener`] that writes down what it was asked to open. Clones share the list.
#[derive(Debug, Clone, Default)]
pub struct Opened(Arc<Mutex<Vec<String>>>);

impl Opened {
    /// What was opened so far.
    pub fn list(&self) -> Vec<String> {
        lock(&self.0).clone()
    }

    fn add(&self, what: impl Into<String>) -> Result<(), OpenError> {
        lock(&self.0).push(what.into());
        Ok(())
    }
}

impl Opener for Opened {
    fn open_url(&self, url: &str) -> Result<(), OpenError> {
        self.add(url)
    }

    fn open_path(&self, path: &Path) -> Result<(), OpenError> {
        self.add(path.display().to_string())
    }

    fn reveal_path(&self, path: &Path) -> Result<(), OpenError> {
        self.add(path.display().to_string())
    }

    fn run(&self, command: &CommandLine) -> Result<(), OpenError> {
        self.add(command.program.clone())
    }
}

#[derive(Default)]
struct Keys {
    bound: Vec<HotkeySpec>,
    refused: Vec<Shortcut>,
    capture: Option<Sender<Result<Shortcut, HotkeyError>>>,
}

/// Global shortcuts that a test presses. Clones share them.
#[derive(Clone, Default)]
pub struct FakeKeys {
    keys: Arc<Mutex<Keys>>,
    events: Bus<HotkeyEvent>,
    statuses: Bus<BindingStatus>,
    raw: Bus<RawEvent>,
}

impl FakeKeys {
    /// The shortcuts registered now. Ids are "command:&lt;id&gt;" and "&lt;owner&gt;:&lt;id&gt;".
    pub fn bound(&self) -> Vec<HotkeySpec> {
        lock(&self.keys).bound.clone()
    }

    /// Waits until the registered shortcuts are as `wanted` says, because they follow changes of
    /// the settings and the commands after a moment. False after ten seconds.
    pub fn wait_for(&self, wanted: impl Fn(&[HotkeySpec]) -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while !wanted(&lock(&self.keys).bound) {
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// Makes the system refuse a shortcut from now on.
    pub fn refuse(&self, shortcut: Shortcut) {
        lock(&self.keys).refused.push(shortcut);
    }

    /// Presses the keys of this shortcut.
    pub fn press(&self, id: &str) {
        self.send(id, HotkeyState::Pressed);
    }

    /// Lets go of the keys of this shortcut.
    pub fn release(&self, id: &str) {
        self.send(id, HotkeyState::Released);
    }

    fn send(&self, id: &str, state: HotkeyState) {
        self.events.publish(HotkeyEvent {
            id: id.to_owned(),
            state,
            at: Instant::now(),
        });
    }

    /// Presses or releases a key or button while somebody records.
    pub fn raw(&self, input: Trigger, down: bool) {
        self.raw.publish(RawEvent {
            input,
            state: if down {
                HotkeyState::Pressed
            } else {
                HotkeyState::Released
            },
            at: Instant::now(),
        });
    }

    /// Ends the recording of a shortcut with this result. False if nobody records one.
    pub fn finish_capture(&self, result: Result<Shortcut, HotkeyError>) -> bool {
        let capture = lock(&self.keys).capture.take();
        capture.is_some_and(|capture| capture.send(result).is_ok())
    }
}

impl GlobalKeys for FakeKeys {
    fn replace_all(&self, specs: Vec<HotkeySpec>) -> Vec<(HotkeySpec, HotkeyError)> {
        let mut keys = lock(&self.keys);
        let (refused, bound) = specs
            .into_iter()
            .partition(|spec: &HotkeySpec| keys.refused.contains(&spec.shortcut));
        keys.bound = bound;
        let refuse = |spec: HotkeySpec| {
            let error = HotkeyError::System("the test refuses these keys".into());
            (spec, error)
        };
        Vec::into_iter(refused).map(refuse).collect()
    }

    fn events(&self) -> Receiver<HotkeyEvent> {
        self.events.subscribe()
    }

    fn status(&self) -> HotkeyStatus {
        let bindings = lock(&self.keys)
            .bound
            .iter()
            .map(|spec| BindingStatus {
                id: spec.id.clone(),
                description: spec.description.clone(),
                shortcut: spec.shortcut,
                effective_text: None,
                effective: Some(spec.shortcut),
                state: BindingState::Active,
                backend: None,
                consumed: true,
                reason: String::new(),
                attempts: Vec::new(),
            })
            .collect();
        HotkeyStatus {
            bindings,
            backends: Vec::new(),
            capture_problem: None,
        }
    }

    fn status_changes(&self) -> Receiver<BindingStatus> {
        self.statuses.subscribe()
    }

    fn capture(
        &self,
        options: CaptureOptions,
        _: &mut dyn FnMut(Modifiers),
    ) -> Result<Shortcut, HotkeyError> {
        let (sender, result) = flume::bounded(1);
        lock(&self.keys).capture = Some(sender);
        match result.recv_timeout(options.timeout) {
            Ok(result) => result,
            Err(flume::RecvTimeoutError::Timeout) => Err(HotkeyError::TimedOut),
            Err(flume::RecvTimeoutError::Disconnected) => Err(HotkeyError::Cancelled),
        }
    }

    fn cancel_capture(&self) {
        lock(&self.keys).capture = None;
    }

    fn raw_events(&self) -> Result<Receiver<RawEvent>, HotkeyError> {
        Ok(self.raw.subscribe())
    }

    fn open_desktop_settings(&self) -> Result<(), HotkeyError> {
        Ok(())
    }
}
