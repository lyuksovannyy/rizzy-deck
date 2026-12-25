//! What the whole application shares.

use crate::bridge;
use crate::cli::RemoteCommand;
use deck_core::command::CommandRegistry;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::paths::Paths;
use deck_core::settings::{Section, SettingsStore};
use gpui_kit::{App, AppContext as _, Global, Task};
use std::time::Duration;

/// How long the settings must rest before they are written, so that dragging a slider writes once.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// Something for the main thread to do to the windows.
///
/// Command handlers run on whatever thread invoked them (a hotkey hook, a macro, a tray menu), so
/// they send one of these instead of touching GPUI.
#[derive(Debug)]
pub enum Request {
    /// Open the palette, or close it.
    TogglePalette,
    /// Open the palette.
    ShowPalette,
    /// Close the palette.
    HidePalette,
    /// Open the main window or bring it to the front.
    ShowWindow,
    /// Close every window and keep running.
    HideAll,
    /// Open the main window at a page, by [`crate::pages::Page::ID`].
    OpenPage(String),
    /// Open the settings, at a setting if one is given.
    OpenSetting(Option<String>),
    /// End the process.
    Quit,
    /// Carry out a command of another process and tell it how it went.
    Remote(RemoteCommand, Sender<Result<(), String>>),
}

/// The services every part of the application uses, installed as a GPUI global. Clones share the
/// same state, and all of it may be used from any thread.
///
/// Back ends do not belong here: each page [installs](crate::pages::Page::install) its own, in a
/// global of its own, so that features stay independent.
#[derive(Clone)]
pub struct Services {
    /// Where files go.
    pub paths: Paths,
    /// The settings. Changes are saved on their own shortly after they are made.
    pub settings: SettingsStore,
    /// Everything that can be triggered.
    pub commands: CommandRegistry,
    /// The same sections as [`Self::settings`], never changed.
    defaults: SettingsStore,
    requests: Sender<Request>,
}

impl Global for Services {}

impl Services {
    /// Services over `settings`, and the requests to carry out ([`crate::shell::install`]).
    pub fn new(paths: Paths, settings: SettingsStore) -> (Self, Receiver<Request>) {
        let (requests, receiver) = flume::unbounded();
        let services = Self {
            paths,
            settings,
            commands: CommandRegistry::new(),
            defaults: SettingsStore::in_memory(),
            requests,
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

    /// Makes these the services of the application and starts saving the settings.
    pub fn install(self, cx: &mut App) {
        save_when_settled(&self.settings, cx);
        cx.set_global(self);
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

/// The pending write, restarted by every change.
struct Saver {
    _pending: Option<Task<()>>,
}

fn save_when_settled(settings: &SettingsStore, cx: &mut App) {
    let changes = settings.subscribe();
    let store = settings.clone();
    let saver = cx.new(|cx| {
        bridge::deliver(changes, cx, move |saver: &mut Saver, _, cx| {
            let store = store.clone();
            let timer = cx.background_executor().timer(SAVE_DELAY);
            saver._pending = Some(cx.background_spawn(async move {
                timer.await;
                save(&store);
            }));
        })
        .detach();
        Saver { _pending: None }
    });
    let store = settings.clone();
    cx.on_app_quit(move |_| {
        // Also keeps the entity alive for as long as the application.
        let _ = &saver;
        save(&store);
        async {}
    })
    .detach();
}

fn save(store: &SettingsStore) {
    if store.is_dirty()
        && let Err(error) = store.save()
    {
        log::error!("the settings could not be saved: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::settings::General;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn settings_are_saved_once_they_settle(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        paths.create_all().unwrap();
        let store = SettingsStore::open(&paths).unwrap();
        let (services, _requests) = Services::new(paths, store.clone());
        cx.update(|cx| services.install(cx));

        store
            .update::<General>(|general| general.close_to_tray = !general.close_to_tray)
            .unwrap();
        cx.run_until_parked();
        assert!(store.is_dirty());
        cx.executor().advance_clock(SAVE_DELAY / 2);
        store
            .update::<General>(|general| general.start_minimized = !general.start_minimized)
            .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(SAVE_DELAY * 3 / 4);
        cx.run_until_parked();
        assert!(store.is_dirty(), "a change restarts the delay");
        cx.executor().advance_clock(SAVE_DELAY);
        cx.run_until_parked();
        assert!(!store.is_dirty());
    }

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
