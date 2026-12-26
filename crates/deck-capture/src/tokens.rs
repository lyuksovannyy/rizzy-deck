//! Remembers what the user chose in the portal's picker, so that it opens only the first time.
//!
//! A restore token works once: every successful start gives a new one, which replaces it. Beside the
//! tokens is what the user does not want to share, so that a restart does not ask for it again.

use crate::error::CaptureError;
use crate::source::NotShared;
use deck_core::fs::{FsError, SetAside, load_json, load_json_or_set_aside, save_json};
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

    /// Keeps the file under another name if it is damaged. After an error it is in its place, and nothing
    /// is saved over it.
    pub(crate) fn set_damaged_aside(&self) -> Result<Option<SetAside>, FsError> {
        let path = self.path.lock();
        Ok(load_json_or_set_aside::<Tokens>(&*path)?.or_default().1)
    }

    /// Saves the change if there was one, which `change` says.
    fn change(&self, change: impl FnOnce(&mut Tokens) -> bool) -> Result<(), CaptureError> {
        let path = self.path.lock();
        let failed = |error| CaptureError::backend("cannot remember the chosen source", error);
        // Not `read`: what this cannot read must not be replaced.
        let loaded = load_json_or_set_aside::<Tokens>(&*path).map_err(failed)?;
        let (mut tokens, _) = loaded.or_default();
        if !change(&mut tokens) {
            return Ok(());
        }
        save_json(&*path, &tokens).map_err(failed)
    }
}

/// Of a missing or damaged file nothing is remembered: every source has to be chosen again.
fn read(path: &PathBuf) -> Tokens {
    load_json(path).unwrap_or_else(|error| {
        if !error.is_not_found() {
            log::warn!("no choice of a source is remembered: {error}");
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
    }

    #[test]
    fn a_damaged_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        std::fs::create_dir_all(&paths.state_dir).unwrap();
        let file = paths.state_dir.join(FILE);
        let store = TokenStore::new(&paths);
        let kept = || {
            let files = std::fs::read_dir(&paths.state_dir).unwrap();
            let files = files.map(|file| file.unwrap().path());
            let other = files.filter(|other| *other != file);
            let texts = other.map(|other| std::fs::read_to_string(other).unwrap());
            texts.collect::<Vec<_>>()
        };
        assert_eq!(store.set_damaged_aside().unwrap(), None);
        std::fs::write(&file, "{ nonsense").unwrap();
        // Looking changes nothing.
        assert_eq!(store.get("b"), None);
        assert!(store.not_shared().is_empty() && kept().is_empty());
        store.set("b", Some("4")).unwrap();
        assert_eq!(store.get("b").as_deref(), Some("4"));
        assert_eq!(kept(), ["{ nonsense"]);

        std::fs::write(&file, "5").unwrap();
        let aside = store.set_damaged_aside().unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(aside.kept).unwrap(), "5");
        assert!(!file.exists());
        assert_eq!(kept().len(), 2);
    }

    #[test]
    fn a_reason_of_a_later_version_is_a_no_and_costs_no_token() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        std::fs::create_dir_all(&paths.state_dir).unwrap();
        let text = r#"{ "tokens": { "a": "1" }, "not_shared": { "b": "asleep", "c": "stopped" } }"#;
        std::fs::write(paths.state_dir.join(FILE), text).unwrap();
        let store = TokenStore::new(&paths);
        assert_eq!(store.set_damaged_aside().unwrap(), None);
        assert_eq!(store.get("a").as_deref(), Some("1"));
        let known = store.not_shared();
        assert_eq!(known["b"], NotShared::Declined);
        assert_eq!(known["c"], NotShared::Stopped);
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
