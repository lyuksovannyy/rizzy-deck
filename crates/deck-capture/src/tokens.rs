//! Remembers what the user chose in the portal's picker, so that it opens only the first time.
//!
//! A restore token works once: every successful start gives a new one, which replaces it. Beside the
//! tokens is what the user does not want to share, so that a restart does not ask for it again.

use crate::error::CaptureError;
use crate::source::NotShared;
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
    #[serde(default)]
    not_shared: BTreeMap<String, NotShared>,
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
        self.change(|tokens| match token {
            Some(token) => tokens.tokens.insert(key.into(), token.into()).as_deref() != Some(token),
            None => tokens.tokens.remove(key).is_some(),
        })
    }

    /// The keys that have a token.
    pub(crate) fn keys(&self) -> Vec<String> {
        read(&self.path.lock()).tokens.into_keys().collect()
    }

    pub(crate) fn not_shared(&self) -> BTreeMap<String, NotShared> {
        read(&self.path.lock()).not_shared
    }

    /// Stores why a source is not shared, or forgets it with `None`.
    pub(crate) fn set_not_shared(
        &self,
        key: &str,
        why: Option<NotShared>,
    ) -> Result<(), CaptureError> {
        self.change(|tokens| match why {
            Some(why) => tokens.not_shared.insert(key.into(), why) != Some(why),
            None => tokens.not_shared.remove(key).is_some(),
        })
    }

    /// Saves the change if there was one, which `change` says.
    fn change(&self, change: impl FnOnce(&mut Tokens) -> bool) -> Result<(), CaptureError> {
        let path = self.path.lock();
        let mut tokens = read(&path);
        if !change(&mut tokens) {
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

    #[test]
    fn what_is_not_shared_is_kept_beside_the_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        let file = paths.state_dir.join(FILE);
        std::fs::create_dir_all(&paths.state_dir).unwrap();
        // As older versions have written it.
        std::fs::write(&file, r#"{ "tokens": { "a": "1", "b": "2" } }"#).unwrap();
        let store = TokenStore::new(&paths);
        assert_eq!(store.keys(), ["a", "b"]);
        assert!(store.not_shared().is_empty());
        store.set_not_shared("a", Some(NotShared::Skipped)).unwrap();
        store
            .set_not_shared("c", Some(NotShared::Declined))
            .unwrap();
        store.set("b", None).unwrap();
        let again = TokenStore::new(&paths);
        assert_eq!(again.get("a").as_deref(), Some("1"));
        assert_eq!(
            again.not_shared().into_iter().collect::<Vec<_>>(),
            [
                ("a".into(), NotShared::Skipped),
                ("c".into(), NotShared::Declined)
            ]
        );
        again.set_not_shared("a", None).unwrap();
        again.set_not_shared("c", None).unwrap();
        assert!(store.not_shared().is_empty());
    }
}
