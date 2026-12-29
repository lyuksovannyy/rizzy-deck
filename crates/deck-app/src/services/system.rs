//! The back ends of the running system.

use super::camera::SystemCamera;
use super::clipboard::clipboard_error;
use super::input::input_error;
use super::macros::ThisComputer;
use super::radial::RadialSystem;
use super::{
    CameraBackend, CaptureBackend, Copier, Factory, GlobalKeys, HeldModifiers, InputSettings,
    MacroSystem, PlaybackSystem, PluginKit, ReaderMaker, ServiceError, ServiceId, Services,
    SongBackend,
};
use crate::shell::APP_ID;
use crate::system::lock::OpenLock;
use deck_capture::CaptureError;
use deck_clipboard::backend::Backend as ClipboardBackend;
use deck_core::paths::{HOME_ENV, Paths};
use deck_ext::BuiltIn;
use deck_hotkeys::{BackendKind, DesktopEntry, HotkeyConfig, HotkeyManager};
use deck_input::layouts::LayoutBackend;
use deck_input::{InputSimulator, SimulatorOptions, TextOptions, WindowWatcher};
use deck_media::trash::Trash;
use deck_recorder::{Ffmpeg, RecorderError, RecorderSettings};
use deck_routing::{RouterOptions, RoutingBackend};
use deck_vision::ocr::{Readers, TextReader};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How the desktop knows the application where it wants a name in reverse domain notation.
pub(super) const DESKTOP_ID: &str = "app.rizzydeck.RizzyDeck";

/// Which back ends [`Services::start`] starts, and how it opens them. What is `None` or false stays
/// off. Tests take [`Backends::none`] or `Headless::backends` and change fields.
pub struct Backends {
    /// Virtual audio devices.
    pub routing: Option<Factory<Arc<dyn RoutingBackend>>>,
    /// How long an output with a copy of a sound stays after its last use.
    pub copy_linger: Duration,
    /// The sound library and its player.
    pub soundboard: bool,
    /// The audio devices of the mixer.
    pub audio: Option<Factory<Box<dyn deck_audio::Backend>>>,
    /// Screens, windows and cameras.
    pub capture: Option<Factory<Arc<dyn CaptureBackend>>>,
    /// The receiver of Discord sources.
    pub discord: Option<Factory<deck_sunbird::Receiver>>,
    /// Installs the plugin that Discord sources come from, when the user asks for it.
    pub plugin: Option<PluginKit>,
    /// The recorder.
    pub recorder: bool,
    /// What plays recordings.
    pub playback: Option<PlaybackSystem>,
    /// The trash, for files that are deleted or replaced in the viewer.
    pub trash: Option<Arc<dyn Trash>>,
    /// The virtual camera, which stays off until it is turned on.
    pub camera: Option<Arc<dyn CameraBackend>>,
    /// Simulated keys and mouse.
    pub input: Option<Factory<Box<dyn InputSimulator>>>,
    /// The focused window.
    pub windows: Option<Factory<Box<dyn WindowWatcher>>>,
    /// Copies texts while none of our windows has the focus. Without it, the toolkit does it.
    pub clipboard: Option<Copier>,
    /// The clipboard, for its history.
    pub clipboard_history: Option<Factory<Arc<dyn ClipboardBackend>>>,
    /// The keyboard layouts of the system.
    pub layouts: Option<Factory<Arc<dyn LayoutBackend>>>,
    /// Which modifiers the user holds. Without it nobody knows.
    pub held_modifiers: Option<HeldModifiers>,
    /// The reader of what was just typed. It needs [`Self::windows`], [`Self::input`] and
    /// [`Self::layouts`], and stays off until the user switches it on.
    pub typing: Option<ReaderMaker>,
    /// The macro engine, and what it needs besides simulated keys.
    pub macros: Option<Arc<dyn MacroSystem>>,
    /// Radial menus, and what takes the mouse for them.
    pub radial: Option<RadialSystem>,
    /// What reads text in pictures. Codes are read as well only if it is there.
    pub text_reader: Option<Factory<Arc<dyn TextReader>>>,
    /// What songs are recognized with.
    pub songs: Option<SongBackend>,
    /// Language models.
    pub ai: Option<Factory<deck_ai::Registry>>,
    /// Extensions, with the ones that are part of the application.
    pub extensions: Option<Vec<BuiltIn>>,
    /// Who tells when the screen is locked.
    pub lock: Option<OpenLock>,
    /// Global shortcuts.
    pub shortcuts: Option<Factory<Arc<dyn GlobalKeys>>>,
}

impl Backends {
    /// Nothing at all.
    pub fn none() -> Self {
        Self {
            routing: None,
            copy_linger: RouterOptions::default().linger,
            soundboard: false,
            audio: None,
            capture: None,
            discord: None,
            plugin: None,
            recorder: false,
            playback: None,
            trash: None,
            camera: None,
            input: None,
            windows: None,
            clipboard: None,
            clipboard_history: None,
            layouts: None,
            held_modifiers: None,
            typing: None,
            macros: None,
            radial: None,
            text_reader: None,
            songs: None,
            ai: None,
            extensions: None,
            lock: None,
            shortcuts: None,
        }
    }

    /// What [`Services::start_viewing`] starts, as this system has it.
    pub fn viewing(services: &Services) -> Self {
        let paths = services.paths.clone();
        Self {
            playback: Some(PlaybackSystem::system(services)),
            trash: Some(deck_media::trash::system(deck_core::paths::data_home())),
            text_reader: Some(Arc::new(move || {
                let Paths {
                    data_dir,
                    cache_dir,
                    ..
                } = &paths;
                Ok(Arc::new(Readers::of_this_system(data_dir, cache_dir)))
            })),
            clipboard_history: Some(Arc::new(|| {
                let backend = deck_clipboard::backend::open();
                backend
                    .map(Arc::from)
                    .map_err(|error| clipboard_error(&error))
            })),
            ..Self::none()
        }
    }

    /// Everything, as this system has it.
    pub fn system(services: &Services) -> Self {
        let Self {
            playback,
            trash,
            text_reader,
            clipboard_history,
            ..
        } = Self::viewing(services);
        let paths = services.paths.clone();
        let settings = services.settings.clone();
        let own = services.own_input.clone();
        let input = move || {
            let input: InputSettings = settings.get();
            let options = SimulatorOptions {
                text: TextOptions {
                    allow_portal: input.allow_portal,
                    allow_clipboard: input.allow_clipboard,
                    portal_token_file: Some(paths.state_dir.join("input-portal-token")),
                    ..TextOptions::default()
                },
                ..SimulatorOptions::default()
            };
            deck_input::open_simulator(options, own.clone())
                .map_err(|error| input_error(ServiceId::Input, &error))
        };
        let windows =
            || deck_input::open_watcher().map_err(|error| input_error(ServiceId::Windows, &error));
        let routing = || {
            deck_routing::open_backend(deck_routing::DEFAULT_NAMESPACE)
                .map_err(|error| ServiceError::unavailable(ServiceId::Routing, error))
        };
        let discord = || {
            let name = format!("rizzy-deck {}", env!("CARGO_PKG_VERSION"));
            deck_sunbird::ReceiverConfig::new(name)
                .and_then(deck_sunbird::Receiver::start)
                .map_err(|error| ServiceError::unavailable(ServiceId::Discord, error))
        };
        let state_dir = services.paths.state_dir.clone();
        let own = services.own_input.clone();
        let shortcuts = move || {
            let is_separate = std::env::var_os(HOME_ENV).is_some();
            let config = hotkeys(is_separate, deck_hotkeys::only_the_desktop())?;
            // The same as that of the simulator, or macros would run themselves.
            let config = config.with_own_input(own.clone());
            #[cfg(target_os = "linux")]
            let config = config.with_key_map(key_map);
            let keys: Arc<dyn GlobalKeys> =
                Arc::new(HotkeyManager::new(config.with_state_dir(&state_dir)));
            Ok(keys)
        };
        let (capture_paths, recorder) = (services.paths.clone(), services.settings.clone());
        let capture = move || {
            let recorder = recorder.clone();
            let capture = deck_capture::Capture::new(&capture_paths);
            let capture: Arc<dyn CaptureBackend> =
                Arc::new(capture.with_ffmpeg(move || find_ffmpeg(&recorder.get())));
            Ok(capture)
        };
        let (ai_paths, ai_settings) = (services.paths.clone(), services.settings.clone());
        Self {
            copy_linger: RouterOptions::default().linger,
            routing: Some(Arc::new(routing)),
            soundboard: true,
            audio: Some(Arc::new(|| Ok(Box::new(deck_audio::SystemBackend::new())))),
            capture: Some(Arc::new(capture)),
            discord: Some(Arc::new(discord)),
            plugin: PluginKit::for_system(),
            recorder: true,
            playback,
            trash,
            camera: Some(Arc::new(SystemCamera)),
            input: Some(Arc::new(input)),
            windows: Some(Arc::new(windows)),
            clipboard: Some(Arc::new(deck_input::copy_without_focus)),
            clipboard_history,
            layouts: Some(Arc::new(|| {
                let backend = deck_input::layouts::open();
                (backend.map(Arc::from)).map_err(|error| input_error(ServiceId::Input, &error))
            })),
            held_modifiers: Some(Arc::new(deck_input::layouts::held_modifiers)),
            typing: Some(Arc::new(|layouts, own, shortcuts| {
                deck_typing::Typing::new(Some(layouts), own, shortcuts)
            })),
            macros: Some(Arc::new(ThisComputer)),
            radial: Some(RadialSystem::system()),
            text_reader,
            #[cfg(feature = "shazam")]
            songs: Some(SongBackend::system()),
            #[cfg(not(feature = "shazam"))]
            songs: None,
            ai: Some(Arc::new(move || {
                Ok(deck_ai::Registry::new(&ai_paths, ai_settings.get()))
            })),
            extensions: Some(vec![deck_ext::color_tools::BUILT_IN]),
            lock: Some(Arc::new(crate::system::lock::open)),
            shortcuts: Some(Arc::new(shortcuts)),
        }
    }
}

/// The ffmpeg of the recorder, for the sources that can only be captured with it.
fn find_ffmpeg(settings: &RecorderSettings) -> Result<PathBuf, CaptureError> {
    match Ffmpeg::locate(settings.ffmpeg()) {
        Ok(ffmpeg) => Ok(ffmpeg.path().to_owned()),
        Err(RecorderError::FfmpegMissing { hint }) => Err(CaptureError::MissingProgram {
            program: "ffmpeg".into(),
            hint,
        }),
        Err(error) => Err(CaptureError::Ffmpeg(error.to_string())),
    }
}

/// What the keys type, for a Wayland session without an X server.
#[cfg(target_os = "linux")]
fn key_map() -> Option<Vec<(u16, u32)>> {
    let found = deck_input::layouts::linux::keysyms();
    found
        .inspect_err(|error| log::info!("no key map from the desktop: {error}"))
        .ok()
}

/// How to get global shortcuts. The desktop keeps one list of them per application, and an instance
/// beside the usual one would replace that list. So where they come from the desktop only, a separate
/// instance has none.
fn hotkeys(is_separate: bool, only_the_desktop: bool) -> Result<HotkeyConfig, ServiceError> {
    let config = HotkeyConfig::new(DESKTOP_ID, deck_core::APP_NAME);
    if is_separate {
        if only_the_desktop {
            let problem = format!(
                "this Rizzy Deck runs from a folder of its own ({HOME_ENV}), and the desktop keeps \
                 one list of shortcuts for the usual one"
            );
            let error = ServiceError::unavailable(ServiceId::Shortcuts, problem);
            return Err(error.with_fix(format!(
                "Start Rizzy Deck without {HOME_ENV} to use global shortcuts"
            )));
        }
        return Ok(config.with_backends([
            BackendKind::X11,
            BackendKind::WindowsHotkey,
            BackendKind::WindowsHook,
            BackendKind::MacHotkey,
            BackendKind::MacEventTap,
        ]));
    }
    Ok(match deck_core::executables::own() {
        Ok(path) => config.with_desktop_entry(DesktopEntry {
            program: path,
            icon: APP_ID.to_owned(),
            // The user starts the application by its own entry, if one is installed.
            hidden: true,
        }),
        Err(error) => {
            log::warn!("the desktop cannot be told where this program is: {error}");
            config
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_uses_the_ffmpeg_of_the_settings() {
        let missing = RecorderSettings {
            ffmpeg_path: "/nowhere/ffmpeg".into(),
            ..RecorderSettings::default()
        };
        let Err(CaptureError::MissingProgram { hint, .. }) = find_ffmpeg(&missing) else {
            panic!("it was found");
        };
        assert!(hint.contains("/nowhere/ffmpeg"), "{hint}");
    }

    #[test]
    fn the_desktop_is_told_where_this_program_is() {
        let entry = hotkeys(false, false).unwrap().desktop_entry.unwrap();
        assert_eq!(entry.program, deck_core::executables::own().unwrap());
        assert!(entry.hidden);
    }

    #[test]
    fn a_separate_instance_stays_out_of_the_list_of_the_desktop() {
        assert_eq!(hotkeys(false, true).unwrap().backends, []);
        let beside = hotkeys(true, false).unwrap();
        assert!(!beside.backends.is_empty());
        assert!(!beside.backends.contains(&BackendKind::Portal));
        let Err(ServiceError::Unavailable { problem, fix, .. }) = hotkeys(true, true) else {
            panic!("it would replace the shortcuts of the usual one");
        };
        assert!(problem.contains(HOME_ENV), "{problem}");
        assert!(fix.is_some());
    }
}
