//! Installed programs.
//!
//! | OS | Found in | Started with | Status |
//! |---|---|---|---|
//! | Linux | desktop entries in the `applications` directory of every XDG data directory | the `Exec` line | runs here |
//! | Windows | shortcuts in both Start Menu directories, and packaged (UWP, MSIX) apps in `shell:AppsFolder` | the shell | listing shortcuts is tested here; the shell calls are not run on this OS yet |
//! | macOS | bundles in the standard `Applications` directories | `open` | reading bundles is tested here; not run on this OS yet |

use crate::cache::Catalog;
use crate::item::Icon;
use crate::open::{CommandLine, OpenError, Opener};
use deck_core::paths::Paths;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg(any(target_os = "macos", test))]
pub mod bundles;
#[cfg(not(any(windows, target_os = "macos")))]
pub mod icons;
#[cfg(any(windows, test))]
pub mod start_menu;
#[cfg(not(any(windows, target_os = "macos")))]
pub mod xdg;

/// How a program is started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Launch {
    /// By a command.
    Command(CommandLine),
    /// By opening a file: a bundle, a shortcut or a `shell:AppsFolder` path.
    Open(PathBuf),
}

impl Launch {
    /// Starts it.
    pub fn start(&self, opener: &dyn Opener) -> Result<(), OpenError> {
        match self {
            Self::Command(command) => opener.run(command),
            Self::Open(path) => opener.open_path(path),
        }
    }
}

/// Something else a program offers, such as a new private window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppAction {
    /// Identifies it within the program.
    pub id: String,
    /// The name shown.
    pub name: String,
    /// Its icon, if it has its own.
    pub icon: Option<Icon>,
    /// How to do it.
    pub launch: Launch,
}

/// An installed program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    /// Identifies it on this machine: the desktop file id, the bundle id, the shortcut's path below
    /// the Start Menu or the application user model id.
    pub id: String,
    /// The name shown.
    pub name: String,
    /// What kind of program it is, such as "Web Browser"; may be empty.
    pub description: String,
    /// Other words to find it by.
    pub keywords: Vec<String>,
    /// Its icon.
    pub icon: Option<Icon>,
    /// The file that describes it: the desktop file, the bundle or the shortcut.
    pub path: Option<PathBuf>,
    /// How to start it.
    pub launch: Launch,
    /// What else it offers.
    pub actions: Vec<AppAction>,
}

/// The installed programs, sorted by name.
pub type AppCatalog = Catalog<Vec<App>>;

/// The programs of this machine, remembered in the cache directory between runs.
pub fn system_catalog(paths: &Paths) -> AppCatalog {
    Catalog::new(Some(paths.cache_dir.join("palette/apps.json")), scan)
}

/// Finds the programs of this machine. Takes up to a second or so.
pub fn scan() -> Vec<App> {
    #[cfg(windows)]
    let apps = {
        let packaged = crate::windows_shell::apps_folder()
            .into_iter()
            .map(|app| (app.name, app.aumid));
        start_menu::with_packaged(start_menu::scan(&start_menu::system_dirs()), packaged)
    };
    #[cfg(target_os = "macos")]
    let apps = bundles::scan(&bundles::system_dirs());
    #[cfg(not(any(windows, target_os = "macos")))]
    let apps = xdg::scan(&xdg::XdgEnv::from_env());
    sorted(apps)
}

fn sorted(mut apps: Vec<App>) -> Vec<App> {
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.id.clone()));
    apps
}

/// Starts a program of the catalog, or one of its actions.
pub(crate) fn launch(
    apps: &[App],
    id: &str,
    action: Option<&str>,
    opener: &dyn Opener,
) -> Result<(), OpenError> {
    let app = apps
        .iter()
        .find(|app| app.id == id)
        .ok_or_else(|| OpenError::UnknownApp(id.to_owned()))?;
    let launch = match action {
        None => &app.launch,
        Some(action) => {
            let found = app.actions.iter().find(|a| a.id == action);
            &found
                .ok_or_else(|| OpenError::UnknownAppAction {
                    app: app.name.clone(),
                    action: action.to_owned(),
                })?
                .launch
        }
    };
    launch.start(opener)
}
