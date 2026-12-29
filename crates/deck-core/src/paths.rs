//! Where rizzy-deck keeps its files.
//!
//! | | Linux | Windows | macOS |
//! |---|---|---|---|
//! | config | `$XDG_CONFIG_HOME/rizzy-deck` | `%APPDATA%\rizzy-deck` | `~/Library/Application Support/rizzy-deck` |
//! | data | `$XDG_DATA_HOME/rizzy-deck` | `%LOCALAPPDATA%\rizzy-deck\data` | `~/Library/Application Support/rizzy-deck/data` |
//! | cache | `$XDG_CACHE_HOME/rizzy-deck` | `%LOCALAPPDATA%\rizzy-deck\cache` | `~/Library/Caches/rizzy-deck` |
//! | state | `$XDG_STATE_HOME/rizzy-deck` | `%LOCALAPPDATA%\rizzy-deck\state` | `~/Library/Application Support/rizzy-deck/state` |
//!
//! Setting the `RIZZY_DECK_HOME` environment variable puts all four under that directory instead.

use crate::platform::Platform;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The directory name used under every OS location.
pub const APP_DIR: &str = "rizzy-deck";
/// The environment variable that moves every directory under one root.
pub const HOME_ENV: &str = "RIZZY_DECK_HOME";

/// Why a path could not be provided.
#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    /// The OS did not say where the user's directories are.
    #[error("cannot find the user's home directory; set {HOME_ENV} to a directory to use")]
    NoHome,
    /// `RIZZY_DECK_HOME` could not be made absolute.
    #[error("cannot use {HOME_ENV}={}: {source}", path.display())]
    BadHome {
        /// The value of the variable.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// A subdirectory name was absolute, empty, or left its parent with `..`.
    #[error("{} is not a valid subdirectory name", .0.display())]
    BadSubdirectory(PathBuf),
    /// A directory could not be created.
    #[error("cannot create {}: {source}", path.display())]
    Create {
        /// The directory.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
}

/// Where the applications of the user keep their data: `$XDG_DATA_HOME`, or what stands for it on this system. It is not
/// ours, and `RIZZY_DECK_HOME` does not change it.
pub fn data_home() -> Option<PathBuf> {
    dirs::data_local_dir()
}

/// The application's directories. They are not created until something needs them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Settings and other files a person might edit or back up.
    pub config_dir: PathBuf,
    /// The user's content: sounds, scenes, macros.
    pub data_dir: PathBuf,
    /// Files that can be deleted at any time and are rebuilt.
    pub cache_dir: PathBuf,
    /// Logs, history and window state.
    pub state_dir: PathBuf,
}

impl Paths {
    /// The directories for the current user, honoring `RIZZY_DECK_HOME`.
    pub fn resolve() -> Result<Self, PathsError> {
        if let Some(root) = home_override(std::env::var_os(HOME_ENV))? {
            return Ok(Self::with_root(root));
        }
        let local = dirs::data_local_dir();
        Self::layout(
            Platform::current(),
            dirs::config_dir(),
            local,
            dirs::cache_dir(),
            dirs::state_dir(),
        )
        .ok_or(PathsError::NoHome)
    }

    /// All four directories under `root`. Tests use this with a temporary directory.
    pub fn with_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            state_dir: root.join("state"),
        }
    }

    /// Applies the per-OS table above to the OS base directories.
    fn layout(
        platform: Platform,
        config: Option<PathBuf>,
        data: Option<PathBuf>,
        cache: Option<PathBuf>,
        state: Option<PathBuf>,
    ) -> Option<Self> {
        let config_dir = config?.join(APP_DIR);
        let data = data?.join(APP_DIR);
        Some(match platform {
            Platform::Linux => Self {
                config_dir,
                data_dir: data,
                cache_dir: cache?.join(APP_DIR),
                state_dir: state?.join(APP_DIR),
            },
            // Local AppData is one base for three kinds of files, so each gets its own directory.
            Platform::Windows => Self {
                config_dir,
                data_dir: data.join("data"),
                cache_dir: data.join("cache"),
                state_dir: data.join("state"),
            },
            Platform::MacOs => Self {
                config_dir,
                data_dir: data.join("data"),
                cache_dir: cache?.join(APP_DIR),
                state_dir: data.join("state"),
            },
        })
    }

    /// The settings file: `settings.toml` in the config directory.
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }

    /// The log file: `rizzy-deck.log` in the state directory.
    pub fn log_file(&self) -> PathBuf {
        self.state_dir.join("rizzy-deck.log")
    }

    /// Creates the four directories.
    pub fn create_all(&self) -> Result<(), PathsError> {
        [
            &self.config_dir,
            &self.data_dir,
            &self.cache_dir,
            &self.state_dir,
        ]
        .into_iter()
        .try_for_each(|dir| create(dir))
    }

    /// A directory inside the config directory, created if missing. `name` may be nested ("a/b").
    pub fn config_subdir(&self, name: impl AsRef<Path>) -> Result<PathBuf, PathsError> {
        subdir(&self.config_dir, name.as_ref())
    }

    /// A directory inside the data directory, created if missing.
    pub fn data_subdir(&self, name: impl AsRef<Path>) -> Result<PathBuf, PathsError> {
        subdir(&self.data_dir, name.as_ref())
    }

    /// A directory inside the cache directory, created if missing.
    pub fn cache_subdir(&self, name: impl AsRef<Path>) -> Result<PathBuf, PathsError> {
        subdir(&self.cache_dir, name.as_ref())
    }

    /// A directory inside the state directory, created if missing.
    pub fn state_subdir(&self, name: impl AsRef<Path>) -> Result<PathBuf, PathsError> {
        subdir(&self.state_dir, name.as_ref())
    }
}

fn home_override(value: Option<OsString>) -> Result<Option<PathBuf>, PathsError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(value);
    // Absolute, so that a later change of the working directory does not move the files.
    match std::path::absolute(&path) {
        Ok(path) => Ok(Some(path)),
        Err(source) => Err(PathsError::BadHome { path, source }),
    }
}

fn subdir(base: &Path, name: &Path) -> Result<PathBuf, PathsError> {
    let stays_inside = name.components().all(|c| matches!(c, Component::Normal(_)));
    if !stays_inside || name.as_os_str().is_empty() {
        return Err(PathsError::BadSubdirectory(name.to_owned()));
    }
    let dir = base.join(name);
    create(&dir)?;
    Ok(dir)
}

fn create(dir: &Path) -> Result<(), PathsError> {
    std::fs::create_dir_all(dir).map_err(|source| PathsError::Create {
        path: dir.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(name: &str) -> Option<PathBuf> {
        Some(PathBuf::from(name))
    }

    #[test]
    fn every_platform_gets_four_distinct_directories() {
        for platform in [Platform::Linux, Platform::Windows, Platform::MacOs] {
            // On macOS config and data share a base; on Windows cache and data do.
            let paths =
                Paths::layout(platform, base("c"), base("c"), base("k"), base("s")).unwrap();
            let all = [
                &paths.config_dir,
                &paths.data_dir,
                &paths.cache_dir,
                &paths.state_dir,
            ];
            if platform == Platform::Linux {
                assert_eq!(paths.config_dir, Path::new("c").join(APP_DIR));
                continue;
            }
            for (i, a) in all.iter().enumerate() {
                assert!(all[i + 1..].iter().all(|b| a != b), "{platform}: {all:?}");
            }
        }
    }

    #[test]
    fn a_missing_state_dir_only_matters_on_linux() {
        let layout = |p| Paths::layout(p, base("c"), base("d"), base("k"), None);
        assert!(layout(Platform::Linux).is_none());
        assert!(layout(Platform::Windows).is_some());
        assert!(layout(Platform::MacOs).is_some());
    }

    #[test]
    fn the_override_is_made_absolute_and_empty_means_unset() {
        assert!(home_override(None).unwrap().is_none());
        assert!(home_override(Some("".into())).unwrap().is_none());
        let path = home_override(Some("portable".into())).unwrap().unwrap();
        assert!(path.is_absolute() && path.ends_with("portable"));
    }

    #[test]
    fn subdirectories_are_created_on_demand_and_cannot_escape() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(root.path());
        assert!(!paths.data_dir.exists());
        let sounds = paths.data_subdir("sounds/packs").unwrap();
        assert!(sounds.is_dir() && sounds.starts_with(&paths.data_dir));
        assert_eq!(paths.data_subdir("sounds/packs").unwrap(), sounds);
        for bad in ["", "..", "../x", "a/../../x", "/etc"] {
            assert!(
                matches!(paths.data_subdir(bad), Err(PathsError::BadSubdirectory(_))),
                "{bad:?}"
            );
        }
        paths.create_all().unwrap();
        assert!(paths.state_dir.is_dir() && paths.config_dir.is_dir());
    }

    #[test]
    fn creation_errors_name_the_directory() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("cache"), "a file in the way").unwrap();
        let error = Paths::with_root(root.path()).cache_subdir("x").unwrap_err();
        assert!(error.to_string().contains("cache"), "{error}");
    }
}
