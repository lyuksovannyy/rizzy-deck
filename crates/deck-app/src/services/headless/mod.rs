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
//! # Testing a page
//!
//! All of this needs the feature `test-support`, which the tests of this crate have on by its own
//! dev-dependency on itself. Tests are written with [`gpui_kit::test`]:
//!
//! ```ignore
//! use rizzy_deck::pages::mixer::MixerPage;
//! use rizzy_deck::services::headless::{Headless, settle};
//!
//! #[gpui_kit::test]
//! fn a_channel_can_be_muted(cx: &mut gpui_kit::TestAppContext) {
//!     let folder = tempfile::tempdir().unwrap();
//!     let app = Headless::start(folder.path()).unwrap();
//!     app.install(cx);
//!     let (page, window) = app.open_page::<MixerPage>(cx);
//!     // ... click something in `window` ...
//!     settle(cx, "muting", |cx| page.read_with(cx, |page, _| page.is_muted()));
//! }
//! ```
//!
//! `Headless::install` calls `cx.executor().allow_parking()`. A test that sets up its own window
//! has to do that as well: the test executor takes a task that waits for a thread, as every bridged
//! channel does, for a deadlock, and panics. `settle` waits for what such a thread brings about.
//!
//! # What stands in for what
//!
//! | Back end | Stand-in |
//! |---|---|
//! | Global shortcuts | [`FakeKeys`] |
//! | Simulated keys and mouse | [`Headless::typed`] |
//! | The clipboard, for texts copied by [`Input::copy`](super::Input::copy) | [`Headless::copied`] |
//! | The clipboard, for its history and for pasting | [`Headless::clipboard`] |
//! | The keyboard layouts | [`Headless::layouts`], none until a test sets them up |
//! | The modifiers that the user holds | [`Headless::held`], none |
//! | The keyboard that is read to fix what was just typed | `Headless::keyboard`, with its own clock, lock screen and password fields |
//! | The focused window | Off, or [`Headless::desktop`] |
//! | An application that copies and pastes | [`FakeEditor`] |
//! | Opening addresses, files and programs, also from macros | [`Headless::opened`] |
//! | The installed programs | None, or those of [`Headless::install_apps`] |
//! | Screens, windows and cameras | [`FakeScreens`]: one of each, with a test pattern |
//! | A picture of the screen, to select an area in | [`FakeScreens::put_still`], of 640x360 pixels at first |
//! | Reading text in pictures | [`FakeReader`], not installed until a test does it. Codes are really read |
//! | Shazam, what plays while a song is recognized, and the covers | [`FakeSongs`], which knows no song at first |
//! | The virtual camera | [`FakeCamera`] |
//! | The mouse of radial menus, and where it is | [`FakeRadial`] |
//! | Audio devices | None: the mixer runs without any |
//! | Recordings | Go to "recordings" in the folder of the test. They need ffmpeg |
//! | Playing recordings | [`Headless::media`], files that the test makes up, and [`Headless::speaker`], whose time it moves. Neither ffmpeg nor a device |
//! | Pictures that need ffmpeg | [`FakeStills`]: each is 60 x 40 pixels, until a test says what is wrong |
//! | The trash | [`Headless::trash`], a folder of the test, which is missing if the test says so |
//! | Saving edited recordings | [`Headless::writer`]. The folders, manifests and names are the real ones |
//! | Sources of exchange rates | [`Headless::rates`], with made-up rates and a clock of their own |
//! | Language models | No keys and no programs, so none is available |
//!
//! The virtual audio devices, Discord and the focused window are off, and their handles return
//! [`ServiceError::Off`](super::ServiceError::Off). For the first there is [`FakeSound`]. For a
//! Discord call, switch Discord sources on with [`Headless::offer_discord`], let
//! [`deck_sunbird::sender::Server`] listen at an address in the folder of the test, and give
//! [`Backends::discord`] a [`deck_sunbird::Receiver`] whose
//! [`ReceiverConfig::endpoint`](deck_sunbird::ReceiverConfig::endpoint) is that address.

mod editor;
mod fakes;
mod radial;
mod reader;
mod songs;
mod window;

pub use editor::{FakeDesktop, FakeEditor};
pub use fakes::{Answer, FakeCamera, FakeScreens, FakeSound, FakeStills, FakeTrash};
pub use radial::FakeRadial;
pub use reader::FakeReader;
pub use songs::FakeSongs;
pub use window::settle;

pub use super::rates::fake::{TestClock as RateClock, World as FakeRates};

use super::finder::RatesFrom;
use super::nothing::palette;
use super::state::lock;
use super::{
    Backends, ExperimentalSettings, GlobalKeys, PlaybackSystem, PluginKit, ReaderMaker, Request,
    Services,
};
use crate::system::lock::FakeLock;
use deck_clipboard::backend::fake::Fake as FakeClipboard;
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::keys::Modifiers;
use deck_core::paths::{Paths, PathsError};
use deck_core::platform::PlatformError;
use deck_core::settings::{SettingsError, SettingsStore};
use deck_core::shortcut::{Shortcut, Trigger};
use deck_hotkeys::{
    BindingState, BindingStatus, CaptureOptions, HotkeyError, HotkeyEvent, HotkeySpec, HotkeyState,
    HotkeyStatus, MoreModifiers, RawEvent,
};
use deck_input::Simulator;
use deck_input::layouts::FakeLayouts;
use deck_palette::PaletteDeps;
use deck_palette::apps::App;
use deck_palette::cache::Catalog;
use deck_palette::open::{CommandLine, OpenError, Opener};
use deck_recorder::RecorderSettings;
use deck_recorder::takes::{
    self,
    fake::{FakeMedia, FakeWriter},
};
use deck_routing::RoutingConfig;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// The lock screen.
    pub lock: FakeLock,
    /// What was typed, clicked and moved.
    pub typed: deck_input::Recorder,
    /// Addresses, files and programs that were opened, also by macros.
    pub opened: Opened,
    /// Texts that were copied without a window.
    pub copied: Copied,
    /// The clipboard.
    pub clipboard: FakeClipboard,
    /// The keyboard layouts. None is set up until a test does it.
    pub layouts: FakeLayouts,
    /// The modifiers that the user holds; `None` for a system that does not tell.
    pub held: Arc<Mutex<Option<Modifiers>>>,
    /// The keyboard that the user types on, for fixing what was just typed.
    pub keyboard: deck_typing::FakeSource,
    /// The focused window, for [`Backends::windows`], which is off otherwise.
    pub desktop: FakeDesktop,
    /// The screens, windows and cameras.
    pub screens: FakeScreens,
    /// The files of recordings, as the player reads them.
    pub media: FakeMedia,
    /// Writes edited recordings: small files with a text in them.
    pub writer: FakeWriter,
    /// What the player of recordings plays into.
    pub speaker: takes::fake::FakeSound,
    /// Where deleted files go.
    pub trash: FakeTrash,
    /// Reads HEIC, AVIF and JPEG XL.
    pub stills: FakeStills,
    /// The virtual camera.
    pub camera: FakeCamera,
    /// The mouse, as radial menus take it.
    pub radial: FakeRadial,
    /// What reads text in pictures.
    pub reader: FakeReader,
    /// Who knows songs, and what plays.
    pub songs: FakeSongs,
    /// The sources of exchange rates, which are asked once the settings allow it.
    pub rates: Arc<FakeRates>,
    /// The time by which the rates get old: 27 December 2026, 17:00, until a test moves it.
    pub rate_clock: Arc<RateClock>,
    installed: Arc<Mutex<Vec<App>>>,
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
        settings.register::<RecorderSettings>();
        settings.update::<RecorderSettings>(|recorder| {
            // Empty means the user's own folder for videos.
            if recorder.output_dir.trim().is_empty() {
                recorder.output_dir = folder.join("recordings").display().to_string();
            }
        })?;
        let screens = FakeScreens::new(&paths);
        let opened = Opened::default();
        let opener = opened.clone();
        let installed: Arc<Mutex<Vec<App>>> = Arc::default();
        let (rates, clock) = (Arc::new(FakeRates::default()), RateClock::new());
        let from = RatesFrom {
            fetch: Some(rates.clone()),
            clock: clock.clone(),
        };
        let apps = installed.clone();
        let (services, requests) = Services::build(paths, settings, |settings, commands, paths| {
            let deps = PaletteDeps {
                opener: Arc::new(opener),
                apps: Catalog::new(None, move || lock(&apps).clone()),
                ..palette(settings, commands, paths)
            };
            (deps, from)
        });
        // The same answers on every desktop that runs the tests.
        services.media.set_desktop("");
        let media = FakeMedia::default();
        Ok(Self {
            services,
            requests,
            keys: FakeKeys::default(),
            lock: FakeLock::default(),
            typed: deck_input::Recorder::new(),
            opened,
            copied: Copied::default(),
            clipboard: FakeClipboard::new(),
            layouts: FakeLayouts::new(Vec::new()),
            held: Arc::new(Mutex::new(Some(Modifiers::NONE))),
            keyboard: deck_typing::FakeSource::new(),
            desktop: FakeDesktop::default(),
            screens,
            writer: FakeWriter::new(&media),
            media,
            speaker: takes::fake::FakeSound::default(),
            trash: FakeTrash::new(folder.join("trash")),
            stills: FakeStills::default(),
            camera: FakeCamera::default(),
            radial: FakeRadial::default(),
            reader: FakeReader::default(),
            songs: FakeSongs::default(),
            rates,
            rate_clock: clock,
            installed,
        })
    }

    /// Installs these programs, in place of those there were.
    pub fn install_apps(&self, apps: Vec<App>) {
        *lock(&self.installed) = apps;
        self.services.finder.engine().apps().refresh();
    }

    /// Switches Discord sources on, which are off for the user so far. Before [`Self::run`].
    pub fn offer_discord(&self) -> Result<(), HeadlessError> {
        let settings = &self.services.settings;
        settings.update::<ExperimentalSettings>(|experimental| experimental.discord = true)?;
        Ok(())
    }

    /// Leaves the rules that come with the program off, which a new installation has on, so that made-up
    /// applications play where the test or the system puts them. Before [`Self::run`].
    pub fn without_default_rules(&self) -> Result<(), HeadlessError> {
        let settings = &self.services.settings;
        settings.update::<RoutingConfig>(|config| config.default_rules.enabled = Some(false))?;
        Ok(())
    }

    /// The back ends that stand in for the real ones.
    pub fn backends(&self) -> Backends {
        let keys = self.keys.clone();
        let typed = self.typed.clone();
        let paths = self.services.paths.clone();
        let settings = self.services.settings.clone();
        let clipboard = self.clipboard.clone();
        let layouts = self.layouts.clone();
        let held = self.held.clone();
        let (copied, screens) = (self.copied.clone(), self.screens.clone());
        let (media, writer) = (self.media.clone(), self.writer.clone());
        let reader = self.reader.clone();
        Backends {
            soundboard: true,
            audio: Some(Arc::new(|| Ok(Box::new(deck_audio::NullBackend)))),
            capture: Some(Arc::new(move || Ok(Arc::new(screens.clone())))),
            // Never the Sunbird of the user.
            plugin: Some(PluginKit {
                home: self.services.paths.data_dir.join("sunbird"),
                library: None,
            }),
            recorder: true,
            playback: Some(PlaybackSystem {
                media: Arc::new(move || Ok(Arc::new(media.clone()))),
                writer: Arc::new(move || Ok(Arc::new(writer.clone()))),
                sound: self.speaker.maker(),
                still: self.stills.maker(),
            }),
            trash: Some(Arc::new(self.trash.clone())),
            camera: Some(Arc::new(self.camera.clone())),
            input: Some(Arc::new(move || {
                Ok(Box::new(Simulator::new(typed.clone(), Duration::ZERO)))
            })),
            clipboard: Some(Arc::new(move |text| {
                copied.write_down(text);
                Ok(())
            })),
            clipboard_history: Some(Arc::new(move || Ok(Arc::new(clipboard.clone())))),
            layouts: Some(Arc::new(move || Ok(Arc::new(layouts.clone())))),
            held_modifiers: Some(Arc::new(move || Ok(*lock(&held)))),
            typing: self.typing_reader(),
            macros: Some(Arc::new(fakes::FakeComputer(self.opened.clone()))),
            radial: Some(self.radial.system()),
            text_reader: Some(Arc::new(move || Ok(Arc::new(reader.clone())))),
            songs: Some(self.songs.backend()),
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
            lock: Some(self.lock.opener()),
            shortcuts: Some(Arc::new(move || Ok(Arc::new(keys.clone())))),
            ..Backends::none()
        }
    }

    /// Never the real one: a test does not read the keyboard of whoever runs it.
    fn typing_reader(&self) -> Option<ReaderMaker> {
        let keyboard = self.keyboard.clone();
        Some(Arc::new(move |layouts, own, shortcuts| {
            deck_typing::Typing::with_fake(keyboard.clone(), Some(layouts), own, shortcuts)
        }))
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

/// An [`Opener`] that writes down what it was asked to open. Clones share the list.
#[derive(Debug, Clone, Default)]
pub struct Opened(Arc<Mutex<Vec<String>>>, Arc<AtomicBool>);

impl Opened {
    /// What was opened so far.
    pub fn list(&self) -> Vec<String> {
        lock(&self.0).clone()
    }

    /// From now on no address is opened, as if the system refused.
    pub fn refuse(&self) {
        self.1.store(true, Ordering::Relaxed);
    }

    fn write_down(&self, what: impl Into<String>) {
        lock(&self.0).push(what.into());
    }

    fn add(&self, what: impl Into<String>) -> Result<(), OpenError> {
        self.write_down(what);
        Ok(())
    }
}

/// The texts that were copied without a window. Clones share the list.
#[derive(Debug, Clone, Default)]
pub struct Copied(Arc<Mutex<Vec<String>>>);

impl Copied {
    /// The texts so far.
    pub fn list(&self) -> Vec<String> {
        lock(&self.0).clone()
    }

    fn write_down(&self, text: &str) {
        lock(&self.0).push(text.to_owned());
    }
}

impl Opener for Opened {
    fn open_url(&self, url: &str) -> Result<(), OpenError> {
        if self.1.load(Ordering::Relaxed) {
            return Err(OpenError::Refused {
                target: url.to_owned(),
                reason: "nothing opens it".to_owned(),
            });
        }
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
    /// The ids whose keys are down.
    held: BTreeSet<String>,
    change: Option<StatusChange>,
    /// Why nobody can watch the keyboard, if so.
    blind: Option<HotkeyError>,
    settings_opened: usize,
    /// How shortcuts get more modifiers, if not by themselves.
    more_modifiers: Option<MoreModifiers>,
    /// The names by which the desktop knows some shortcuts.
    names: std::collections::BTreeMap<String, String>,
}

type StatusChange = Box<dyn Fn(&mut HotkeyStatus) + Send>;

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

    /// Lets the system report nothing but its shortcuts from now on, as a Wayland desktop does.
    pub fn hide_keyboard(&self) {
        let why = PlatformError::unsupported("Watching the keyboard", "the test hides it");
        lock(&self.keys).blind = Some(why.into());
        self.report(|_| {});
    }

    /// Lets the system report something else than that all is well: `change` edits the status
    /// from now on.
    pub fn report(&self, change: impl Fn(&mut HotkeyStatus) + Send + 'static) {
        lock(&self.keys).change = Some(Box::new(change));
        // Which binding it names does not matter: whoever hears it asks for the whole status.
        let any = Shortcut::new(Modifiers::NONE, deck_core::keys::Key::F13);
        self.statuses
            .publish(active(&HotkeySpec::new("any", any, "")));
    }

    /// Lets more modifiers work in this way. Say it before anything is registered.
    pub fn set_more_modifiers(&self, how: MoreModifiers) {
        lock(&self.keys).more_modifiers = Some(how);
    }

    /// Lets the desktop know a shortcut by another name.
    pub fn rename(&self, id: &str, name: &str) {
        let names = &mut lock(&self.keys).names;
        names.insert(id.to_owned(), name.to_owned());
    }

    /// How often the desktop's settings were opened.
    pub fn settings_opened(&self) -> usize {
        lock(&self.keys).settings_opened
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
        {
            let held = &mut lock(&self.keys).held;
            match state {
                HotkeyState::Pressed => held.insert(id.to_owned()),
                HotkeyState::Released => held.remove(id),
            };
        }
        self.publish(id, state);
    }

    fn publish(&self, id: &str, state: HotkeyState) {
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
        let old = std::mem::replace(&mut keys.bound, bound);
        // As the real one does it: a binding that goes away, or gets other keys, is let go of.
        let gone: Vec<HotkeySpec> = old
            .into_iter()
            .filter(|old| {
                let mut bound = keys.bound.iter();
                !bound.any(|new| {
                    (&new.id, new.shortcut, &new.also) == (&old.id, old.shortcut, &old.also)
                })
            })
            .collect();
        for spec in gone {
            if keys.held.remove(&spec.id) {
                self.publish(&spec.id, HotkeyState::Released);
            }
        }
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
        let keys = lock(&self.keys);
        let mut status = HotkeyStatus {
            bindings: (keys.bound.iter())
                .map(|spec| {
                    let mut status = active(spec);
                    status.keys.retain(|it| !keys.refused.contains(it));
                    let gone = spec.also.iter().filter(|it| keys.refused.contains(it));
                    let why = "another program has it";
                    status.missing = gone.map(|it| (*it, why.to_owned())).collect();
                    status
                })
                .collect(),
            backends: Vec::new(),
            capture_problem: keys.blind.as_ref().map(ToString::to_string),
        };
        if let Some(change) = &keys.change {
            change(&mut status);
        }
        status
    }

    fn desktop_id(&self, id: &str) -> Option<String> {
        lock(&self.keys).names.get(id).cloned()
    }

    fn more_modifiers(&self) -> MoreModifiers {
        lock(&self.keys)
            .more_modifiers
            .unwrap_or(MoreModifiers::Quiet)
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
        match &lock(&self.keys).blind {
            Some(why) => Err(why.clone()),
            None => Ok(self.raw.subscribe()),
        }
    }

    fn open_desktop_settings(&self) -> Result<(), HotkeyError> {
        lock(&self.keys).settings_opened += 1;
        Ok(())
    }
}

/// A shortcut that works.
fn active(spec: &HotkeySpec) -> BindingStatus {
    BindingStatus {
        id: spec.id.clone(),
        description: spec.description.clone(),
        shortcut: spec.shortcut,
        also: spec.also.clone(),
        effective_text: None,
        keys: std::iter::once(spec.shortcut)
            .chain(spec.also.iter().copied())
            .collect(),
        missing: Vec::new(),
        state: BindingState::Active,
        backend: None,
        consumed: true,
        reason: String::new(),
        attempts: Vec::new(),
    }
}
