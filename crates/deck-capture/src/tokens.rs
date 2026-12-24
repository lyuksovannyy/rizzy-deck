//! Remembers what the user chose in the portal's picker, so that it opens only the first time.
//!
//! A restore token works once: every successful start gives a new one, which replaces it.

use crate::error::CaptureError;
use deck_core::fs::{load_json, save_json};
use deck_core::paths::Paths;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

const FILE: &str = "capture-tokens.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Tokens {
    #[serde(default)]
    tokens: BTreeMap<String, String>,
}

/// The tokens on disk. Clones share the lock, and the file is read anew every time.
#[derive(Debug, Clone)]
pub(crate) struct TokenStore {
    path: Arc<Mutex<PathBuf>>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl TokenStore {
    pub(crate) fn new(paths: &Paths) -> Self {
        Self {
            path: Arc::new(Mutex::new(paths.state_dir.join(FILE))),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<String> {
        read(&self.path.lock()).tokens.remove(key)
    }

    /// Stores a token, or forgets the key with `None`.
    pub(crate) fn set(&self, key: &str, token: Option<&str>) -> Result<(), CaptureError> {
        let path = self.path.lock();
        let mut tokens = read(&path);
        let changed = match token {
            Some(token) => tokens.tokens.insert(key.into(), token.into()).as_deref() != Some(token),
            None => tokens.tokens.remove(key).is_some(),
        };
        if !changed {
            return Ok(());
        }
        save_json(&*path, &tokens)
            .map_err(|error| CaptureError::backend("cannot remember the chosen source", error))
    }
}

/// A missing or damaged file only means that the picker opens once more.
fn read(path: &PathBuf) -> Tokens {
    load_json(path).unwrap_or_else(|error| {
        if !error.is_not_found() {
            log::warn!("starting over with source permissions: {error}");
        }
        Tokens::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_kept_per_source() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        let store = TokenStore::new(&paths);
        assert_eq!(store.get("a"), None);
        store.set("a", None).unwrap();
        store.set("a", Some("1")).unwrap();
        store.set("b", Some("2")).unwrap();
        store.set("a", Some("3")).unwrap();
        let again = TokenStore::new(&paths);
        assert_eq!(again.get("a").as_deref(), Some("3"));
        assert_eq!(again.get("b").as_deref(), Some("2"));
        again.set("a", None).unwrap();
        assert_eq!(store.get("a"), None);
        std::fs::write(paths.state_dir.join(FILE), "{ nonsense").unwrap();
        assert_eq!(store.get("b"), None);
        store.set("b", Some("4")).unwrap();
        assert_eq!(store.get("b").as_deref(), Some("4"));
    }
}
