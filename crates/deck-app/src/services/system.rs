//! The back ends of the running system.

use super::camera::SystemCamera;
use super::input::input_error;
use super::macros::ThisComputer;
use super::radial::RadialSystem;
use super::{
    CameraBackend, CaptureBackend, Copier, Factory, GlobalKeys, InputSettings, MacroSystem,
    ServiceError, ServiceId, Services,
};
use crate::shell::APP_ID;
use deck_core::paths::HOME_ENV;
use deck_ext::BuiltIn;
use deck_hotkeys::{BackendKind, DesktopEntry, HotkeyConfig, HotkeyManager};
use deck_input::{InputSimulator, SimulatorOptions, TextOptions, WindowWatcher};
use deck_routing::RoutingBackend;
use std::sync::Arc;

/// How the desktop knows the application where it wants a name in reverse domain notation.
const DESKTOP_ID: &str = "app.rizzydeck.RizzyDeck";

/// Which back ends [`Services::start`] starts, and how it opens them. What is `None` or false stays
/// off. Tests take [`Backends::none`] or [`Headless::backends`](super::headless::Headless::backends) and change fields.
pub struct Backends {
    /// Virtual audio devices.
    pub routing: Option<Factory<Arc<dyn RoutingBackend>>>,
    /// The sound library and its player.
    pub soundpad: bool,
    /// The audio devices of the mixer.
    pub audio: Option<Factory<Box<dyn deck_audio::Backend>>>,
    /// Screens, windows and cameras.
    pub capture: Option<Factory<Arc<dyn CaptureBackend>>>,
    /// The receiver of Discord sources.
    pub discord: Option<Factory<deck_sunbird::Receiver>>,
    /// The recorder.
    pub recorder: bool,
    /// The virtual camera, which stays off until it is turned on.
    pub camera: Option<Arc<dyn CameraBackend>>,
    /// Simulated keys and mouse.
    pub input: Option<Factory<Box<dyn InputSimulator>>>,
    /// The focused window.
    pub windows: Option<Factory<Box<dyn WindowWatcher>>>,
    /// Copies texts while none of our windows has the focus. Without it, the toolkit does it.
    pub clipboard: Option<Copier>,
    /// The macro engine, and what it needs besides simulated keys.
    pub macros: Option<Arc<dyn MacroSystem>>,
    /// Radial menus, and what takes the mouse for them.
    pub radial: Option<RadialSystem>,
    /// Language models.
    pub ai: Option<Factory<deck_ai::Registry>>,
    /// Extensions, with the ones that are part of the application.
    pub extensions: Option<Vec<BuiltIn>>,
    /// Global shortcuts.
    pub shortcuts: Option<Factory<Arc<dyn GlobalKeys>>>,
}

impl Backends {
    /// Nothing at all.
    pub fn none() -> Self {
        Self {
            routing: None,
            soundpad: false,
            audio: None,
            capture: None,
            discord: None,
            recorder: false,
            camera: None,
            input: None,
            windows: None,
            clipboard: None,
            macros: None,
            radial: None,
            ai: None,
            extensions: None,
            shortcuts: None,
        }
    }

    /// Everything, as this system has it.
    pub fn system(services: &Services) -> Self {
        let paths = services.paths.clone();
        let settings = services.settings.clone();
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
            deck_input::open_simulator(options)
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
        let shortcuts = move || {
            let keys: Arc<dyn GlobalKeys> =
                Arc::new(HotkeyManager::new(hotkeys().with_state_dir(&state_dir)));
            Ok(keys)
        };
        let capture_paths = services.paths.clone();
        let (ai_paths, ai_settings) = (services.paths.clone(), services.settings.clone());
        Self {
            routing: Some(Arc::new(routing)),
            soundpad: true,
            audio: Some(Arc::new(|| Ok(Box::new(deck_audio::SystemBackend::new())))),
            capture: Some(Arc::new(move || {
                Ok(Arc::new(deck_capture::Capture::new(&capture_paths)))
            })),
            discord: Some(Arc::new(discord)),
            recorder: true,
            camera: Some(Arc::new(SystemCamera)),
            input: Some(Arc::new(input)),
            windows: Some(Arc::new(windows)),
            clipboard: Some(Arc::new(deck_input::copy_without_focus)),
            macros: Some(Arc::new(ThisComputer)),
            radial: Some(RadialSystem::system()),
            ai: Some(Arc::new(move || {
                Ok(deck_ai::Registry::new(&ai_paths, ai_settings.get()))
            })),
            extensions: Some(vec![deck_ext::color_tools::BUILT_IN]),
            shortcuts: Some(Arc::new(shortcuts)),
        }
    }
}

fn hotkeys() -> HotkeyConfig {
    let config = HotkeyConfig::new(DESKTOP_ID, deck_core::APP_NAME);
    if std::env::var_os(HOME_ENV).is_some() {
        // The desktop keeps one list of shortcuts per application. A separate instance would
        // replace the list of the usual one.
        log::info!(
            "not using the desktop's shortcuts, because {HOME_ENV} makes this a separate instance"
        );
        return config.with_backends([
            BackendKind::Evdev,
            BackendKind::X11,
            BackendKind::WindowsHotkey,
            BackendKind::WindowsHook,
            BackendKind::MacHotkey,
            BackendKind::MacEventTap,
        ]);
    }
    match std::env::current_exe() {
        Ok(path) => config.with_desktop_entry(DesktopEntry {
            exec: path.display().to_string(),
            icon: APP_ID.to_owned(),
            // The user starts the application by its own entry, if one is installed.
            hidden: true,
        }),
        Err(error) => {
            log::warn!("the desktop cannot be told where this program is: {error}");
            config
        }
    }
}
