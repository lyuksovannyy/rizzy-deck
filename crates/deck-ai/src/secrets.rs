//! API keys: where they are kept and how they are looked up.
//!
//! A key is looked for in the environment first, then in `ai-secrets.toml` in the config directory.
//! Keys never go into the settings file, are never logged, and have no readable `Debug` output.
//!
//! On Linux and macOS the file has mode `0600`; a file that others can read is tightened when it is
//! loaded. On Windows there are no modes. The file inherits the access list of the user's
//! `AppData` folder, which grants access to that user, `SYSTEM` and `Administrators` only, so no
//! list of its own is set. That protection is lost if the config directory is moved to a shared
//! folder with `RIZZY_DECK_HOME`.

use deck_core::{
    fs::{FsError, load_toml, save_toml},
    paths::Paths,
};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// An API key. Its `Debug` output does not contain it.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Wrap a key. Surrounding whitespace, a common copy and paste mistake, is removed. `None` if
    /// nothing is left or if it has characters that cannot be sent in an HTTP header.
    pub fn new(key: &str) -> Option<Self> {
        let key = key.trim();
        let valid = !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic() || b == b' ');
        valid.then(|| Self(key.to_owned()))
    }

    /// The key itself. Never log it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Cut the key out of a text, such as an error message that quotes it.
    pub(crate) fn redact(&self, text: &str) -> String {
        text.replace(&self.0, "[API key]")
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

/// Where a key was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// In this environment variable.
    Environment(String),
    /// In the secrets file.
    File,
}

/// The secrets file cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    /// Reading or writing failed. The message never quotes the file's content.
    #[error(transparent)]
    File(#[from] FsError),
    /// The permissions could not be restricted, so the keys were not written.
    #[error("cannot restrict access to {}: {source}", path.display())]
    Permissions {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
    /// The text is not a usable API key.
    #[error("this is not a usable API key: it is empty or has unusual characters")]
    InvalidKey,
}

type Env = dyn Fn(&str) -> Option<String> + Send + Sync;

/// The store of API keys. Clones share it.
#[derive(Clone)]
pub struct Secrets {
    path: PathBuf,
    env: Arc<Env>,
    // Serializes read-modify-write cycles of this process.
    writing: Arc<Mutex<()>>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Secrets {
    /// The name of the file in the config directory.
    pub const FILE: &'static str = "ai-secrets.toml";

    /// The store in the config directory of `paths`, with the process's environment in front.
    pub fn new(paths: &Paths) -> Self {
        Self::with_env(paths, |name| std::env::var(name).ok())
    }

    /// Like [`new`](Self::new), with another source of environment variables.
    pub fn with_env(
        paths: &Paths,
        env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            path: paths.config_dir.join(Self::FILE),
            env: Arc::new(env),
            writing: Arc::default(),
        }
    }

    /// The key in an environment variable.
    pub(crate) fn env_key(&self, name: &str) -> Option<ApiKey> {
        if name.is_empty() {
            return None;
        }
        ApiKey::new(&(self.env)(name)?)
    }

    /// Look up the key of a provider: `env` first, then the file. An empty `env` is skipped.
    pub fn find(
        &self,
        provider: &str,
        env: &str,
    ) -> Result<Option<(ApiKey, KeySource)>, SecretsError> {
        if let Some(key) = self.env_key(env) {
            return Ok(Some((key, KeySource::Environment(env.to_owned()))));
        }
        let stored = self.load()?.remove(provider);
        Ok(stored
            .and_then(|key| ApiKey::new(&key))
            .map(|key| (key, KeySource::File)))
    }

    /// Store the key of a provider in the file.
    pub fn set(&self, provider: &str, key: &str) -> Result<(), SecretsError> {
        let key = ApiKey::new(key).ok_or(SecretsError::InvalidKey)?;
        let _guard = self.writing.lock();
        let mut keys = self.load()?;
        keys.insert(provider.to_owned(), key.0);
        self.save(&keys)
    }

    /// Remove the key of a provider from the file. Returns whether there was one.
    pub fn remove(&self, provider: &str) -> Result<bool, SecretsError> {
        let _guard = self.writing.lock();
        let mut keys = self.load()?;
        let existed = keys.remove(provider).is_some();
        if existed {
            self.save(&keys)?;
        }
        Ok(existed)
    }

    fn load(&self) -> Result<BTreeMap<String, String>, SecretsError> {
        match self.restrict() {
            Ok(()) => {}
            Err(SecretsError::Permissions { path, source }) => log::warn!(
                "cannot restrict access to {}: {source}; other users may be able to read it",
                path.display()
            ),
            Err(error) => return Err(error),
        }
        match load_toml(&self.path) {
            Ok(keys) => Ok(keys),
            Err(error) if error.is_not_found() => Ok(BTreeMap::new()),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, keys: &BTreeMap<String, String>) -> Result<(), SecretsError> {
        // A new file is created with mode 0600, but an existing one keeps its mode.
        self.restrict()?;
        save_toml(&self.path, keys)?;
        Ok(())
    }

    /// Make an existing file readable by its owner only.
    #[cfg(unix)]
    fn restrict(&self) -> Result<(), SecretsError> {
        use std::os::unix::fs::PermissionsExt;
        let result = std::fs::metadata(&self.path).and_then(|meta| {
            if meta.permissions().mode() & 0o077 == 0 {
                return Ok(());
            }
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600))
        });
        match result {
            Err(source) if source.kind() != std::io::ErrorKind::NotFound => {
                Err(SecretsError::Permissions {
                    path: self.path.clone(),
                    source,
                })
            }
            _ => Ok(()),
        }
    }

    /// The access list is inherited, see the module documentation.
    #[cfg(not(unix))]
    fn restrict(&self) -> Result<(), SecretsError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(env: &'static [(&str, &str)]) -> (tempfile::TempDir, Secrets) {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Secrets::with_env(&Paths::with_root(dir.path()), move |name| {
            let found = env.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_owned())
        });
        (dir, secrets)
    }

    #[test]
    fn the_environment_wins() {
        let (_dir, secrets) = store(&[("KEY", " from-env\n"), ("BLANK", "  ")]);
        assert_eq!(secrets.find("p", "OTHER").unwrap(), None);
        secrets.set("p", " from-file ").unwrap();
        let (key, source) = secrets.find("p", "KEY").unwrap().unwrap();
        assert_eq!(key.expose(), "from-env");
        assert_eq!(source, KeySource::Environment("KEY".into()));
        for env in ["", "BLANK", "OTHER"] {
            let (key, source) = secrets.find("p", env).unwrap().unwrap();
            assert_eq!((key.expose(), source), ("from-file", KeySource::File));
        }
        assert!(secrets.remove("p").unwrap());
        assert!(!secrets.remove("p").unwrap());
        assert_eq!(secrets.find("p", "").unwrap(), None);
    }

    #[test]
    fn keys_do_not_leak() {
        let key = ApiKey::new("sk-very-secret").unwrap();
        assert_eq!(format!("{key:?}"), "ApiKey(..)");
        assert_eq!(key.redact("bad key sk-very-secret."), "bad key [API key].");
        assert!(ApiKey::new("a\nb").is_none());
        let (_dir, secrets) = store(&[]);
        std::fs::create_dir_all(secrets.path.parent().unwrap()).unwrap();
        std::fs::write(&secrets.path, "p = sk-very-secret").unwrap();
        let error = secrets.find("p", "").unwrap_err();
        assert!(!error.to_string().contains("very"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, secrets) = store(&[]);
        let mode = || {
            std::fs::metadata(&secrets.path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        secrets.set("p", "k").unwrap();
        assert_eq!(mode(), 0o600);
        let open = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(&secrets.path, open.clone()).unwrap();
        secrets.set("q", "k").unwrap();
        assert_eq!(mode(), 0o600);
        std::fs::set_permissions(&secrets.path, open).unwrap();
        secrets.find("q", "").unwrap();
        assert_eq!(mode(), 0o600);
    }
}
