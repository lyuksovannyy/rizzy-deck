//! What the whole application shares: the settings, the commands, and every back end.
//!
//! [`Services`] is a GPUI global whose fields are handles. A handle is cheap to clone, may be used
//! from any thread, and exists from the start, whether or not its back end runs: calls then return
//! a [`ServiceError`] that says what is missing. Pages keep state of their own, never a back end.
//!
//! They start in two parts, both in the background. [`Services::start_viewing`] starts what the viewer needs when
//! it runs alone: [`Playback`], [`Recent`] and [`Scan`], which touch no device before the user plays something.
//! [`Services::start_rest`] starts everything else, now or once it is wanted, in this order. [`Services::start`]
//! does both. [`Services::shutdown`] stops all of them, the last one first:
//!
//! 1. [`Emoji`], which needs nothing, then [`Routing`]: the virtual devices, which the mixer plays into,
//! 2. [`Soundboard`], whose player is a source of the mixer, then [`Audio`] and [`Routes`]. The
//!    [`VoiceChanger`], which works in the effects of the mixer, is there before all of them,
//! 3. [`Media`]: the screens, and Discord if [`ExperimentalSettings`] say so, then [`Recorder`], then
//!    [`VirtualCamera`]. [`Exports`] have nothing to start,
//! 4. [`Input`], then [`Macros`], which press keys through it,
//! 5. [`Typing`], which follows the focused window, and [`Clipboard`], which pastes through
//!    [`Input`], too,
//! 6. [`Ai`], [`Extensions`] and [`Songs`], then [`Radial`],
//! 7. [`Shortcuts`], last, because the desktop is told of all of them at once.
//!
//! A back end that cannot start adds a [`Diagnostic`] to [`Services::diagnostics`] and nothing else
//! stops. The module `headless` has back ends for tests, which touch no device.

mod ai;
mod audio;
mod camera;
mod clipboard;
mod copying;
mod deliver;
mod diagnostics;
mod discord_channels;
mod edits;
mod emoji;
mod experimental;
mod exports;
mod extensions;
mod finder;
mod fix_layout;
#[cfg(any(test, feature = "test-support"))]
pub mod headless;
pub(crate) mod input;
mod keybindings;
mod layouts;
mod lifecycle;
mod macros;
mod media;
mod money;
mod nothing;
pub(crate) mod notices;
mod notify;
mod overview;
mod playback;
pub mod radial;
mod rates;
mod recent;
mod recorder;
mod renamed;
mod routes;
mod routing;
mod saving;
mod scan;
mod screen_lock;
mod shortcuts;
pub(crate) mod songs;
mod soundboard;
mod state;
mod system;
mod typing;
pub mod viewer;
mod voice;

pub use ai::{Ai, AiNews, AiServiceError, Prompt};
pub use audio::{
    Audio, AudioNews, AudioServiceError, AudioSettings, ChainTarget, DESKTOP, DiscordPlace,
    MixMicrophone, Spectrum, TapStream, tap_id,
};
pub use camera::{
    CameraBackend, CameraError, CameraOutput, CameraScene, CameraSettings, CameraSink,
    VirtualCamera,
};
pub use clipboard::{
    CATEGORY as CLIPBOARD_CATEGORY, Clipboard, ClipboardSettings, ForgetAfter, Form, OPEN_HISTORY,
    PAUSES, deliver_entries, deliver_place, describe_pause, history_shortcut,
};
pub use copying::Copying;
pub(crate) use copying::copy_text;
pub(crate) use deck_core::text::sentence;
pub(crate) use deliver::deliver_fixed;
pub use deliver::{Delivery, deliver};
pub use diagnostics::{Diagnostic, Diagnostics, Severity};
pub use discord_channels::DiscordChannels;
pub use edits::{
    Busy, EditTarget, Edits, Known, KnownVersion, NotSaved, RenameError, SaveJob, SaveTo, Saved,
    Undo,
};
pub use emoji::{Emoji, EmojiSettings, StyleRows};
pub use experimental::ExperimentalSettings;
pub use exports::{Export, ExportId, ExportState, ExportWork, Exports};
pub use extensions::Extensions;
pub(crate) use extensions::{Chosen, ROW_PREFIX};
pub use finder::{Calculator, CalculatorSettings, Finder, Money, MoneyAmount, MoneyResult};
pub use fix_layout::TextToFix;
pub(crate) use fix_layout::{Origin, fix_layout, replace_selection};
pub use input::{Copier, HeldModifiers, Input, InputServiceError, InputSettings};
pub use keybindings::{Binding, Bindings, Keybindings};
pub use layouts::{FIX, FIX_TEXT, LayoutSettings, Layouts, LayoutsError, NotSwitched};
pub(crate) use layouts::{shortcut_setting, unreadable_languages};
pub use lifecycle::Stopped;
pub(crate) use lifecycle::{Lifecycle, STOP_LIMIT};
pub use macros::{MacroServiceError, MacroSystem, Macros, Trial, raw_input};
pub use media::{
    CaptureBackend, CaptureSettings, DeckSources, Discord, Media, MediaError, MediaSource,
    PluginError, PluginKit, PluginLibrary, PluginState, Sharing, Stream, Subscription, VideoSource,
    person, sources_of,
};
pub use money::CurrencySettings;
pub(crate) use money::{CURRENCIES, DOWNLOAD_RATES};
pub use notify::{Level, Notice, Notifier};
pub use overview::{Condition, ServiceReport};
pub use playback::{
    ClipEnd, ClipJob, ClipTo, EngineOutput, ExportChoice, Loaded, MediaMaker, Playback,
    PlaybackError, PlaybackSettings, PlaybackSystem, PreviewTask, SavingClip, SilentOutput,
    StillFailed, StillMaker, WriterMaker,
};
pub use radial::Radial;
pub use rates::{FetchNow, RateCredit, RatesReport, SourceReport, rate_credits};
pub use recent::{REMEMBER_FILES, Recent, ViewerSettings};
pub(crate) use recent::{folder_of, kind_icon, kind_name, name_of};
pub use recorder::{Recorder, Use, ffmpeg_command, is_matched, pictures_of, split_source};
pub use routes::{EFFECTS_DELAY_MS, RouteError, RouteHealth, RouteInfo, RouteMeters, Routes};
pub use routing::{PlayingApp, Routing, RoutingServiceError};
pub use scan::{
    Download, Reading, SCAN_THREAD, Scan, ScanError, ScanJob, ScanSettings, ScanSource,
};
pub(crate) use scan::{can_mark_secrets, deliver_read, deliver_secret, line_count, names_of};
pub(crate) use shortcuts::shortcut_names;
pub use shortcuts::{
    BindError, BindingFailure, BindingHealth, BindingId, BindingInfo, Capture, CaptureError,
    CaptureUpdate, Combinations, GlobalKeys, KeyUse, OnConflict, OwnedShortcut, ShortcutEvent,
    ShortcutOwner, Shortcuts,
};
pub use songs::{
    Began, Cover, CoverSize, FetchPicture, Listen, RECOGNIZE, RECOGNIZE_QUIETLY, STOP_LISTENING,
    SongBackend, SongJob, SongNews, SongState, Songs,
};
pub use soundboard::Soundboard;
pub use state::{ServiceError, ServiceId};
pub use system::Backends;
pub(crate) use typing::Typed;
pub use typing::{OwnWindow, ReaderMaker, Recording, Typing};
pub use voice::{ChannelVoice, VoiceChanger, VoiceError};

use crate::cli::RemoteCommand;
use crate::emoji::EmojiStart;
use crate::system::associations::{self, Associations, NoAssociations, SystemAssociations};
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandError, CommandRegistry, Invocation, category};
use deck_core::flume::{self, Receiver, Sender};
use deck_core::injected::OwnInput;
use deck_core::paths::Paths;
use deck_core::settings::{Section, SettingDescriptor, SettingsStore};
use deck_math::SystemClock;
use deck_palette::PaletteDeps;
use deck_palette::providers::HttpFetch;
use finder::RatesFrom;
use gpui_kit::{App, Global};
use state::lock;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the start waits for one service before it goes on with the next.
const START_LIMIT: Duration = Duration::from_secs(20);

/// Opens a back end. It may be called again, to open it anew.
pub type Factory<T> = Arc<dyn Fn() -> Result<T, ServiceError> + Send + Sync>;

/// Something for the main thread to do.
///
/// Command handlers run on whatever thread invoked them (a hotkey hook, a macro, a tray menu), so
/// they send one of these instead of touching GPUI.
#[derive(Debug)]
pub enum Request {
    /// The screen was locked: close what is above the other windows.
    ScreenLocked,
    /// Open the palette, or close it.
    TogglePalette,
    /// Open the palette.
    ShowPalette,
    /// Close the palette.
    HidePalette,
    /// Open the clipboard history above the other windows, or close it.
    ToggleClipboard,
    /// Deliver the entry of the clipboard history at this place, counted from 1.
    PasteEntry(usize),
    /// Open the emoji picker, or close it if it is open and nothing special was asked for.
    ToggleEmoji(EmojiStart),
    /// Open the palette with the view that fixes the keyboard layout of a text, and this text in it.
    FixText(TextToFix),
    /// Fix what was just typed in the focused window, or the text that is selected there, which was
    /// typed in the wrong keyboard layout.
    FixLayout,
    /// A window of ours is closed and the focus is back. This comes behind what was asked for in that
    /// window.
    GiveBack(OwnWindow),
    /// Something is over that went on for the user without a window. This comes behind what it asked for.
    UnseenIsDone,
    /// Open the main window or bring it to the front.
    ShowWindow,
    /// Close every window and keep running.
    HideAll,
    /// Open the main window at a page, by [`crate::pages::Page::ID`].
    OpenPage(String),
    /// The same, at a part of the page, as [`crate::pages::Page::go_to`] of the page knows it. A part
    /// that the page does not know opens the page alone.
    OpenAt {
        /// [`crate::pages::Page::ID`]
        page: String,
        /// Such as "channel/3/effects".
        part: String,
    },
    /// Open the settings, at a setting if one is given.
    OpenSetting(Option<String>),
    /// Show pictures in a window of their own.
    View(viewer::ViewJob),
    /// Let the user choose files, and show them in such a window.
    OpenFile,
    /// Read a text or a code, on the screen or in another picture.
    Scan(ScanJob),
    /// Recognize a song that plays.
    RecognizeSong(SongJob),
    /// Ask the user whether songs may be recognized.
    AskAboutSongs,
    /// Show a panel of an extension in the palette.
    ShowPanel(deck_ext::Target),
    /// Invoke a command, and tell the user if it fails.
    Invoke(Invocation),
    /// Start what was picked from a radial menu at this time.
    Picked(Invocation, Instant),
    /// Tell the user something. [`Notifier`] sends these.
    Notify(Notice),
    /// Put a text on the clipboard.
    Copy(String),
    /// End the process, after asking about what is not saved.
    Quit,
    /// End the process without a question: the session ends, and nobody may be there to answer.
    End,
    /// End the process and start it again, for a service that can only start with it.
    Restart,
    /// Carry out a command of another process and tell it how it went.
    Remote(RemoteCommand, Sender<Result<(), String>>),
}

/// The services every part of the application uses, installed as a GPUI global. Clones share the
/// same state, and all of it may be used from any thread. The [crate documentation](crate) has an
/// overview.
#[derive(Clone)]
pub struct Services {
    /// Where files go.
    pub paths: Paths,
    /// The settings. Changes are saved on their own shortly after they are made.
    pub settings: SettingsStore,
    /// Everything that can be triggered.
    pub commands: CommandRegistry,
    /// What does not work, and what the user can do about it.
    pub diagnostics: Diagnostics,
    /// Tells the user something.
    pub notify: Notifier,
    /// Global shortcuts: of commands, and of features.
    pub shortcuts: Shortcuts,
    /// Virtual devices, routing of applications, the microphone switch.
    pub routing: Routing,
    /// The mixer.
    pub audio: Audio,
    /// The voice changer, which works in the effects of the channels of the mixer.
    pub voice: VoiceChanger,
    /// Sounds that are sent from one application or device to another.
    pub routes: Routes,
    /// The sound library.
    pub soundboard: Soundboard,
    /// Live pictures and sounds.
    pub media: Media,
    /// Scenes and recordings.
    pub recorder: Recorder,
    /// Playing recordings.
    pub playback: Playback,
    /// What is being saved in the background.
    pub exports: Exports,
    /// The virtual camera.
    pub camera: VirtualCamera,
    /// Simulated keys, the focused window, the clipboard.
    pub input: Input,
    /// The clipboard history.
    pub clipboard: Clipboard,
    /// What is copied in the viewer.
    pub copying: Copying,
    /// The keyboard layouts.
    pub layouts: Layouts,
    /// Fixing what was just typed.
    pub typing: Typing,
    /// Macros.
    pub macros: Macros,
    /// Radial menus.
    pub radial: Radial,
    /// Language models.
    pub ai: Ai,
    /// The emojis that were picked.
    pub emoji: Emoji,
    /// The files that were opened in the viewer.
    pub recent: Recent,
    /// The trash, and what is kept about files that were edited.
    pub edits: Edits,
    /// Which program the system opens files with.
    pub associations: Arc<dyn Associations>,
    /// Extensions.
    pub extensions: Extensions,
    /// Reading text and codes in pictures.
    pub scan: Scan,
    /// Recognizing songs.
    pub songs: Songs,
    /// The search engine of the palette.
    pub finder: Finder,
    /// The keys that the deck itself presses. Whoever presses keys goes through it, and whoever
    /// watches them asks it.
    pub own_input: OwnInput,
    /// The same sections as [`Self::settings`], never changed.
    defaults: SettingsStore,
    requests: Sender<Request>,
    states: Bus<ServiceId>,
    lifecycle: Lifecycle,
    starting: Arc<Mutex<Starting>>,
}

/// How far the start is. Each receiver is disconnected once its part is through, and there is none before its part
/// has begun.
#[derive(Clone, Default)]
struct Starting {
    viewing: Option<Receiver<()>>,
    rest: Option<Receiver<()>>,
}

impl Global for Services {}

/// The settings that are kept elsewhere than in the store. The settings page and the palette show them with the others.
pub(crate) fn other_settings() -> Vec<SettingDescriptor> {
    vec![shortcut_setting(), associations::setting()]
}

impl Services {
    /// Services over `settings` with every back end off, and the requests to carry out
    /// ([`crate::shell::install`]). The palette finds no programs and starts none. This is what
    /// tests of the user interface use, with [`Self::start`] for the back ends they need, and the window
    /// that says why the application cannot start.
    pub fn new(paths: Paths, settings: SettingsStore) -> (Self, Receiver<Request>) {
        Self::build(paths, settings, |settings, commands, paths| {
            let rates = RatesFrom {
                fetch: None,
                clock: Arc::new(SystemClock),
            };
            (nothing::palette(settings, commands, paths), rates)
        })
    }

    /// Services for a real run. [`Self::start`] starts them.
    pub fn for_system(paths: Paths, settings: SettingsStore) -> (Self, Receiver<Request>) {
        let (mut services, requests) = Self::build(paths, settings, |settings, commands, paths| {
            let palette = PaletteDeps::system(settings, commands, paths);
            let rates = RatesFrom {
                // Without a version, a system or anything of the user. The name is honest, so that who runs a
                // free source can see what asks it.
                fetch: Some(Arc::new(HttpFetch::with_user_agent("rizzy-deck"))),
                clock: Arc::new(SystemClock),
            };
            (palette, rates)
        });
        services.associations = Arc::new(SystemAssociations);
        (services, requests)
    }

    fn build(
        paths: Paths,
        settings: SettingsStore,
        palette: impl FnOnce(SettingsStore, CommandRegistry, &Paths) -> (PaletteDeps, RatesFrom),
    ) -> (Self, Receiver<Request>) {
        let (requests, receiver) = flume::unbounded();
        let commands = CommandRegistry::new();
        let states = Bus::with_capacity(256);
        let diagnostics = Diagnostics::default();
        if let Some(file) = settings.set_aside() {
            let lost = "Rizzy Deck started with the default settings, because the file with yours \
                        is damaged";
            diagnostics.report(Diagnostic::set_aside(ServiceId::Settings, file, lost));
        }
        let defaults = SettingsStore::in_memory();
        register_sections(&settings, &defaults);
        renamed::bring_up_to_date(&settings);
        keybindings::adopt_soundboard_shortcuts(&settings);

        let own_input = deck_input::own_input();
        let shortcuts = Shortcuts::new(
            &settings,
            &commands,
            requests.clone(),
            &diagnostics,
            &states,
            &own_input,
        );
        let routing = Routing::new(&settings, &diagnostics, &states);
        let audio = Audio::new(&paths, &settings, &diagnostics, &routing, &states);
        let notify = Notifier::new(requests.clone());
        let voice = VoiceChanger::new(&paths, &audio, &diagnostics, &notify);
        let routes = Routes::new(&settings, &routing, &audio, &diagnostics);
        let recorder = Recorder::new(&settings, &diagnostics, &states);
        let extensions = Extensions::new(&diagnostics, requests.clone(), &states);
        // Registers the section "palette", with the engines and browsers there are.
        let (palette, rates) = palette(settings.clone(), commands.clone(), &paths);
        let edits = Edits::new(&paths, &diagnostics);
        let recent = Recent::new(&settings, &diagnostics, &states);
        let finder = Finder::new(palette, rates, &extensions, &recent, &paths);
        let media = Media::new(&settings, &diagnostics, &audio, &states);
        let reader = typing::ReaderSlot::default();
        let input = Input::new(
            &settings,
            &diagnostics,
            requests.clone(),
            &states,
            &own_input,
            &reader,
        );
        let layouts = Layouts::new(&settings, &diagnostics);
        let clipboard = Clipboard::new(&settings, &diagnostics, &states);
        let recording = recorder.clone();
        let exports = Exports::new(&notify, move || {
            recording
                .handle()
                .is_ok_and(|recorder| recorder.is_recording())
        });
        let playback = Playback::new(&paths, &settings, &recorder, &exports, &notify);
        let services = Self {
            notify,
            soundboard: Soundboard::new(&settings, &diagnostics, &states),
            camera: VirtualCamera::new(&settings, &diagnostics, &recorder, &media, &states),
            media,
            typing: Typing::new(
                reader,
                &settings,
                &input,
                &layouts,
                &own_input,
                &diagnostics,
                &states,
            ),
            input,
            copying: Copying::new(&clipboard),
            clipboard,
            layouts,
            macros: Macros::new(&diagnostics, &states),
            radial: Radial::new(&settings, &diagnostics, requests.clone(), &states),
            emoji: Emoji::new(&settings, &diagnostics, &states),
            recent,
            edits,
            associations: Arc::new(NoAssociations),
            scan: Scan::new(&settings, &states),
            songs: Songs::new(&settings, &audio, &diagnostics, &states),
            ai: Ai::new(&paths, &settings, &diagnostics, requests.clone(), &states),
            shortcuts,
            routing,
            audio,
            voice,
            routes,
            recorder,
            playback,
            exports,
            extensions,
            finder,
            own_input,
            paths,
            settings,
            commands,
            diagnostics,
            defaults,
            requests,
            states,
            lifecycle: Lifecycle::default(),
            starting: Arc::default(),
        };
        (services, receiver)
    }

    /// The installed services.
    ///
    /// # Panics
    ///
    /// Before [`Self::install`], which the application calls first.
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// The services, or `None` where the application is not set up, as in tests of a part alone.
    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }

    /// Makes these the services of the application and starts saving the settings.
    pub fn install(self, cx: &mut App) {
        saving::follow(&self, cx);
        self.layouts.follow_settings(cx);
        self.recent.follow_settings(cx);
        cx.set_global(self);
    }

    /// Starts the back ends in the background and returns at once: [`Self::start_viewing`] and
    /// [`Self::start_rest`].
    pub fn start(&self, mut backends: Backends) {
        self.start_viewing(&mut backends);
        self.start_rest(backends);
    }

    /// Starts those of the back ends that the viewer needs, in the background, and returns at once. It takes them,
    /// but leaves the clipboard, which the others need as well.
    /// Only the first call does something.
    pub fn start_viewing(&self, backends: &mut Backends) {
        let Some(done) = self.begin(|starting| &mut starting.viewing) else {
            return;
        };
        // Nothing is opened before a recording is watched, so there is nothing to wait for.
        if let Some(system) = backends.playback.take() {
            self.playback.set(system);
            let (playback, exports) = (self.playback.clone(), self.exports.clone());
            (self.lifecycle).on_stop(ServiceId::Recorder, STOP_LIMIT, move || {
                if !exports.finish(STOP_LIMIT / 2) {
                    log::warn!("a recording was still being saved when the application quit");
                }
                playback.finish(STOP_LIMIT);
            });
        }
        self.edits.start(backends.trash.take(), &self.lifecycle);
        // The rest opens one of its own, for the history.
        if let Some(open) = &backends.clipboard_history {
            self.copying.set(open.clone());
        }
        let text_reader = backends.text_reader.take();
        self.in_background(done, move |all| {
            all.step(ServiceId::Files, |all| {
                all.recent.start(&all.paths, &all.lifecycle);
            });
            if let Some(open) = text_reader {
                all.step(ServiceId::Scan, move |all| {
                    (all.scan).start(&open, &all.diagnostics, &all.lifecycle);
                });
            }
        });
    }

    /// Starts the other back ends in the background, and returns at once. Call it after every page was
    /// [installed](crate::pages::Page::install), so that the shortcuts they own are there when the
    /// desktop is told of them. Only the first call does something.
    pub fn start_rest(&self, backends: Backends) {
        let Some(done) = self.begin(|starting| &mut starting.rest) else {
            return;
        };
        register_microphone(self);
        self.voice.start(&self.commands, &self.lifecycle);
        if self.settings.get::<ExperimentalSettings>().discord {
            self.media.discord().offer();
            self.register_section::<deck_sunbird::SunbirdSettings>();
        }
        self.in_background(done, move |all| all.run_rest(backends));
    }

    /// Notes that a part of the start begins. It is through when the result is dropped. `None` if it was begun
    /// before.
    fn begin(&self, part: fn(&mut Starting) -> &mut Option<Receiver<()>>) -> Option<Sender<()>> {
        let (done, running) = flume::bounded::<()>(0);
        let mut starting = lock(&self.starting);
        let part = part(&mut starting);
        if part.is_some() {
            log::warn!("the services were started twice");
            return None;
        }
        *part = Some(running);
        Some(done)
    }

    fn in_background(&self, done: Sender<()>, start: impl FnOnce(&Self) + Send + 'static) {
        let this = self.clone();
        let spawned = spawn("services", move || {
            let _done = done;
            start(&this);
        });
        if let Err(error) = spawned {
            log::error!("services could not be started: {error}");
        }
    }

    fn run_rest(&self, backends: Backends) {
        let Backends {
            routing,
            copy_linger,
            soundboard,
            audio,
            capture,
            discord,
            plugin,
            recorder,
            playback: _,
            trash: _,
            camera,
            input,
            windows,
            clipboard,
            clipboard_history,
            layouts,
            held_modifiers,
            typing,
            macros,
            radial,
            text_reader: _,
            songs,
            ai,
            extensions,
            lock,
            shortcuts,
        } = backends;
        if let Some(open) = lock {
            screen_lock::follow(self, open);
        }
        let has_discord = self.media.discord().is_offered();
        let (discord, plugin) = (
            discord.filter(|_| has_discord),
            plugin.filter(|_| has_discord),
        );
        if let Some(copier) = clipboard {
            self.input.set_copier(copier);
        }
        if let Some(held) = held_modifiers {
            self.input.set_held_modifiers(held);
        }
        // Opened with the first use.
        if let Some(open) = layouts {
            self.layouts.set(open);
        }
        // Their devices are those of the mixer.
        let carrier = audio.clone();
        let has_routing = routing.is_some();
        self.step(ServiceId::Emoji, |all| {
            all.emoji.start(&all.paths, &all.lifecycle);
        });
        if let Some(open) = routing {
            self.step(ServiceId::Routing, move |all| {
                let options = deck_routing::RouterOptions {
                    linger: copy_linger,
                    ..deck_routing::RouterOptions::for_app(&all.paths)
                };
                // The router makes the routes before the mixer runs, and a muted one must not be heard
                // until then.
                let master = all.audio.saved_route_master();
                all.routing.set_route_master(|| master);
                all.routing.start(&open, options, &all.lifecycle);
            });
        }
        if soundboard {
            self.step(ServiceId::Soundboard, |all| {
                all.soundboard.start(
                    &all.paths,
                    &all.audio,
                    &all.shortcuts,
                    &all.commands,
                    &all.notify,
                    &all.lifecycle,
                );
            });
        }
        if let Some(open) = audio {
            self.step(ServiceId::Audio, move |all| {
                (all.audio).start(&open, &all.commands, &all.notify, &all.lifecycle);
            });
        }
        if has_routing {
            self.step(ServiceId::Routing, move |all| {
                (all.routes).start(carrier, &all.commands, &all.notify, &all.lifecycle);
            });
        }
        if let Some(kit) = plugin {
            self.media.set_plugin(kit);
        }
        if let Some(open) = discord {
            self.step(ServiceId::Discord, move |all| {
                all.media.discord().start(&open, &all.lifecycle);
                DiscordChannels::start(&all.audio, &all.media, &all.lifecycle);
            });
        }
        if let Some(open) = capture {
            self.step(ServiceId::Capture, move |all| {
                all.media.start_capture(&open, &all.lifecycle);
            });
        }
        if recorder {
            self.step(ServiceId::Recorder, |all| {
                all.recorder.start(
                    &all.paths,
                    &all.media,
                    &all.commands,
                    &all.notify,
                    &all.lifecycle,
                );
            });
        }
        if let Some(backend) = camera {
            self.step(ServiceId::VirtualCamera, move |all| {
                (all.camera).launch(backend, &all.commands, &all.notify, &all.lifecycle);
            });
        }
        if let Some(open) = input {
            self.step(ServiceId::Input, move |all| {
                all.input.start_simulator(&open, &all.lifecycle);
            });
        }
        if let Some(open) = windows {
            self.step(ServiceId::Windows, move |all| {
                all.input.start_watcher(&open, &all.lifecycle);
            });
        }
        if let Some(make) = typing {
            self.step(ServiceId::Typing, move |all| {
                all.typing.start(&make, &all.shortcuts, &all.lifecycle);
            });
        }
        if let Some(system) = macros {
            self.step(ServiceId::Macros, move |all| {
                all.macros.start(
                    &system,
                    &all.paths,
                    &all.input,
                    all.finder.opener().clone(),
                    &all.routing,
                    &all.shortcuts,
                    &all.commands,
                    &all.notify,
                    &all.lifecycle,
                );
            });
        }
        if let Some(open) = clipboard_history {
            self.step(ServiceId::Clipboard, move |all| {
                all.clipboard.start(&open, all);
            });
        }
        if let Some(open) = ai {
            self.step(ServiceId::Ai, move |all| match open() {
                Ok(registry) => all.ai.start(registry, &all.lifecycle),
                Err(error) => all.diagnostics.report_failure(&error),
            });
        }
        if let Some(builtins) = extensions {
            self.step(ServiceId::Extensions, move |all| {
                all.extensions.start(
                    &all.paths,
                    &all.commands,
                    &builtins,
                    &all.input,
                    all.finder.opener().clone(),
                    &all.notify,
                    &all.lifecycle,
                );
            });
        }
        if let Some(backend) = songs {
            self.step(ServiceId::Songs, move |all| {
                (all.songs).start(
                    backend,
                    &all.paths,
                    &all.commands,
                    &all.requests,
                    &all.lifecycle,
                );
            });
        }
        if let Some(system) = radial {
            self.step(ServiceId::Radial, move |all| {
                (all.radial).start(
                    system,
                    &all.paths,
                    &all.shortcuts,
                    &all.commands,
                    &all.lifecycle,
                );
            });
        }
        if let Some(open) = shortcuts {
            self.step(ServiceId::Shortcuts, move |all| {
                all.shortcuts.start(&open, &all.lifecycle);
            });
        }
    }

    /// Starts one service on a thread of its own, so that one that hangs does not keep the others
    /// from starting, and one that panics does not either.
    fn step(&self, service: ServiceId, start: impl FnOnce(&Self) + Send + 'static) {
        if self.lifecycle.is_stopping() {
            return;
        }
        let begun = std::time::Instant::now();
        let (done, ended) = flume::bounded::<()>(1);
        let this = self.clone();
        let spawned = spawn("service start", move || {
            start(&this);
            let _ = done.send(());
        });
        let problem = match spawned {
            Err(error) => error.to_string(),
            Ok(()) => match ended.recv_timeout(START_LIMIT) {
                Ok(()) => {
                    log::info!("{service} started in {} ms", begun.elapsed().as_millis());
                    self.diagnostics.clear(service, "slow");
                    return;
                }
                Err(flume::RecvTimeoutError::Timeout) => "it does not finish starting".to_owned(),
                Err(flume::RecvTimeoutError::Disconnected) => {
                    "it failed in a way it should not; the log says more".to_owned()
                }
            },
        };
        log::error!("{service}: {problem}");
        let problem = format!("{service} did not start: {problem}");
        self.diagnostics.report(
            Diagnostic::warning(service, "slow", problem).with_fix("Start Rizzy Deck again."),
        );
    }

    /// Waits until everything that was begun has started or failed. False if that takes longer than `limit`.
    pub fn wait_started(&self, limit: Duration) -> bool {
        let until = std::time::Instant::now() + limit;
        let Starting { viewing, rest } = lock(&self.starting).clone();
        viewing.into_iter().chain(rest).all(|part| {
            !matches!(
                part.recv_deadline(until),
                Err(flume::RecvTimeoutError::Timeout)
            )
        })
    }

    /// Stops every back end: recordings are completed, devices released, virtual devices removed,
    /// child processes ended and held keys released. Blocks until that is done, or until a service
    /// has used up its time. Another call finds nothing to do.
    pub fn shutdown(&self) -> Vec<Stopped> {
        // First of all: otherwise it would be heard until the recorder has completed its files.
        self.playback.end();
        self.exports.end();
        let stopped = self.lifecycle.stop();
        // What was starting undoes itself as soon as it has started.
        if !self.wait_started(STOP_LIMIT) {
            log::warn!("a service was still starting when the application quit");
        }
        stopped
    }

    /// Writes changed settings now instead of shortly after.
    pub fn save_settings(&self) {
        saving::save(self);
    }

    /// The service whose state changed, that is, whether its handle works. Read the handle again
    /// then.
    pub fn changes(&self) -> Receiver<ServiceId> {
        self.states.subscribe()
    }

    /// Adds a section to the settings: its values, and its page in the settings screen. Prefer this
    /// to registering it with the store directly, which would leave the settings screen without the
    /// section's default values.
    pub fn register_section<T: Section>(&self) {
        self.settings.register::<T>();
        self.defaults.register::<T>();
    }

    /// Whether the setting has its default value; `None` when the default is not known.
    pub fn is_default(&self, id: &str) -> Option<bool> {
        let default = self.defaults.get_value(id)?;
        Some(
            self.settings
                .get_value(id)
                .is_none_or(|value| value == default),
        )
    }

    /// Asks the main thread to do something. May be called from any thread.
    pub fn request(&self, request: Request) {
        if self.requests.send(request).is_err() {
            log::warn!("a request came after the application had quit");
        }
    }

    /// A handle for [`Self::request`] alone, for command handlers and threads.
    pub fn requests(&self) -> Sender<Request> {
        self.requests.clone()
    }
}

/// The settings of every back end, in the order of the settings screen.
fn register_sections(settings: &SettingsStore, defaults: &SettingsStore) {
    for store in [settings, defaults] {
        store.register::<Keybindings>();
        store.register::<CalculatorSettings>();
        store.register::<CurrencySettings>();
        store.register::<AudioSettings>();
        store.register::<deck_routing::RoutingConfig>();
        store.register::<deck_soundboard::SoundboardSettings>();
        store.register::<CaptureSettings>();
        store.register::<deck_recorder::RecorderSettings>();
        store.register::<PlaybackSettings>();
        store.register::<ViewerSettings>();
        store.register::<CameraSettings>();
        store.register::<InputSettings>();
        store.register::<ClipboardSettings>();
        store.register::<LayoutSettings>();
        store.register::<deck_radial::RadialSettings>();
        store.register::<deck_ai::AiSettings>();
        store.register::<EmojiSettings>();
        store.register::<ScanSettings>();
        songs::register(store);
    }
    // The palette adds its own to the real store, with the choices of this system.
    deck_palette::settings::register(defaults, &deck_palette::engines::builtin(), &[]);
}

/// Invokes a command, and tells the user if it fails.
pub(crate) fn invoke(services: &Services, invocation: &Invocation) {
    if let Err(error) = services.commands.invoke(invocation) {
        let command = services.commands.get(invocation.command.as_str());
        let title = command.map_or(invocation.command.to_string(), |command| command.title);
        services.notify.error(title, error);
    }
}

/// Runs `job` on a thread of its own, for work that a command starts but must not wait for.
pub(crate) fn spawn(name: &str, job: impl FnOnce() + Send + 'static) -> Result<(), CommandError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(job)
        .map(drop)
        .map_err(CommandError::failed)
}

/// How far one press of a volume shortcut moves the microphone's level.
const MICROPHONE_STEP: f32 = 0.05;

/// The commands for the microphone, which act in the system and so for every program.
fn register_microphone(services: &Services) {
    type Act = fn(&Routing) -> Result<String, RoutingServiceError>;
    let register = |id: &str, title: &str, icon: &str, act: Act| {
        let command = Command::new(id, title)
            .with_category(category::MIXER)
            .with_subtitle("For every application")
            .with_icon(icon)
            .with_keywords(["mic", "microphone", "mute", "silence", "volume", "level"]);
        let (routing, notifier) = (services.routing.clone(), services.notify.clone());
        let handler = move |_: &_| {
            let (routing, notifier) = (routing.clone(), notifier.clone());
            spawn("microphone switch", move || {
                let notice = match act(&routing) {
                    Ok(news) => Notice::new(Level::Info, news, ""),
                    Err(error) => Notice::new(
                        Level::Error,
                        "The microphone could not be changed",
                        error.to_string(),
                    ),
                };
                notifier.show(notice.with_tag("microphone"));
            })
        };
        services.commands.register(command, Arc::new(handler));
    };
    fn mute(routing: &Routing, muted: Option<bool>) -> Result<String, RoutingServiceError> {
        let is_muted = routing.mute_microphone(muted)?;
        Ok(if is_muted {
            "Microphone muted"
        } else {
            "Microphone on"
        }
        .to_owned())
    }
    fn adjust(routing: &Routing, delta: f32) -> Result<String, RoutingServiceError> {
        let level = routing.adjust_microphone(delta)?;
        Ok(format!("Microphone at {:.0} %", level * 100.0))
    }
    register(
        "microphone.toggle_mute",
        "Toggle Microphone",
        "mic",
        |all| mute(all, None),
    );
    register("microphone.mute", "Mute Microphone", "mic-off", |all| {
        mute(all, Some(true))
    });
    register("microphone.unmute", "Unmute Microphone", "mic", |all| {
        mute(all, Some(false))
    });
    register("microphone.volume_up", "Turn Microphone Up", "mic", |all| {
        adjust(all, MICROPHONE_STEP)
    });
    register(
        "microphone.volume_down",
        "Turn Microphone Down",
        "mic",
        |all| adjust(all, -MICROPHONE_STEP),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_defaults() {
        let (services, _requests) =
            Services::new(Paths::with_root("/nowhere"), SettingsStore::in_memory());
        assert_eq!(services.is_default("appearance.glass"), Some(true));
        services
            .settings
            .set_value("appearance.glass", false)
            .unwrap();
        assert_eq!(services.is_default("appearance.glass"), Some(false));
        assert_eq!(services.is_default("nothing.here"), None);
    }
}
