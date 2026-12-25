//! What one extension keeps on disk while it, or an engine of it, runs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use deck_core::fs::{FsError, SetAside, save_json};
use nsh_core::storage::{StorageBackend, StorageChange};
use nsh_engine::FileStorage;

use crate::extension::lock;
use crate::settings::Values;

enum Entries {
    Unopened,
    Open(Arc<FileStorage>),
    /// The user removed the extension with its data: nothing is kept any more.
    Discarded,
}

/// The settings and the `nsh/storage` entries of one extension.
///
/// It is the storage backend of all the extension's engines. They stop in their own time, some
/// after the extension was uninstalled, so what they write has to end here: none of them has the
/// file storage itself.
pub(crate) struct ExtensionData {
    storage_dir: PathBuf,
    values: Mutex<Values>,
    /// Held while the settings are written, which `values` is not: whoever draws them must not
    /// wait for a disk.
    writing: Mutex<()>,
    entries: Mutex<Entries>,
}

impl ExtensionData {
    /// Also returns the settings file that was there, if it was damaged.
    pub(crate) fn open(dir: PathBuf) -> (Self, Option<SetAside>) {
        let (values, set_aside) = Values::open(dir.join("settings.json"));
        let data = Self {
            storage_dir: dir.join("nsh"),
            values: Mutex::new(values),
            writing: Mutex::default(),
            entries: Mutex::new(Entries::Unopened),
        };
        (data, set_aside)
    }

    /// The directory Native Shell is told to keep the app's data in.
    pub(crate) fn storage_dir(&self) -> PathBuf {
        self.storage_dir.clone()
    }

    pub(crate) fn values(&self) -> MutexGuard<'_, Values> {
        lock(&self.values)
    }

    /// Writes the settings if they changed since the last time. Blocks.
    pub(crate) fn save_settings(&self) -> Result<(), FsError> {
        let _writing = lock(&self.writing);
        // Not in the condition below, where the guard would live on.
        let unsaved = self.values().take_unsaved();
        if let Some((path, values)) = unsaved {
            save_json(path, &values).inspect_err(|_| self.values().not_saved())?;
        }
        Ok(())
    }

    /// From now on nothing is written. Returns once writes under way are done, so the directory
    /// can be removed and stays so.
    pub(crate) fn discard(&self) {
        let _writing = lock(&self.writing);
        self.values().detach();
        // Dropping the file storage waits for its writer.
        *lock(&self.entries) = Entries::Discarded;
    }

    fn with_storage<T>(
        &self,
        f: impl FnOnce(&FileStorage) -> Result<T, String>,
    ) -> Result<T, String> {
        // Held during `f`: a write either ends before `discard` or does not happen.
        let mut entries = lock(&self.entries);
        if matches!(*entries, Entries::Unopened) {
            *entries = Entries::Open(FileStorage::open(self.storage_dir.clone()));
        }
        match &*entries {
            Entries::Open(storage) => f(storage),
            _ => Err("the extension and its data were removed".to_owned()),
        }
    }
}

impl StorageBackend for ExtensionData {
    fn load(&self) -> Result<BTreeMap<String, String>, String> {
        self.with_storage(|storage| storage.load())
    }

    fn write(&self, change: StorageChange) -> Result<(), String> {
        self.with_storage(|storage| storage.write(change))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::manifest_json;
    use serde_json::json;

    #[test]
    fn nothing_is_written_once_it_is_discarded() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("demo");
        let settings = json!({"settings": [{"key": "on", "title": "On", "type": "toggle"}]});
        let manifest = crate::Manifest::parse(&manifest_json(settings).to_string()).unwrap();
        let set = |key: &str| StorageChange::Set(key.to_owned(), "secret".to_owned());

        let (data, _) = ExtensionData::open(dir.clone());
        data.write(set("a")).unwrap();
        data.values()
            .set(&manifest.settings, "on", Some(json!(true)))
            .unwrap();
        data.save_settings().unwrap();
        assert!(dir.join("settings.json").exists());
        assert_eq!(data.load().unwrap()["a"], "secret");
        data.discard();
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(data.write(set("b")).is_err());
        assert!(data.load().is_err());
        data.values()
            .set(&manifest.settings, "on", Some(json!(false)))
            .unwrap();
        data.save_settings().unwrap();
        drop(data);
        assert!(!dir.exists());
    }
}
