//! Installed extensions on disk.
//!
//! ```text
//! <data>/extensions/<id>/            one extension: manifest.json and its files
//! <data>/extension-data/<id>/        what it keeps: settings.json, and nsh/ for `nsh/storage`
//! <config>/extensions.json           which are enabled, and what the user approved
//! ```
//!
//! An extension that is merely found in the directory does not run: it runs once it is
//! [enabled](Store::enable), which records the capabilities its manifest asks for as approved. An
//! update that asks for more stops running until it is enabled again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use deck_core::fs::{SetAside, load_json_or_set_aside, save_json};
use deck_core::paths::Paths;
use serde::{Deserialize, Serialize};

use crate::capability::Capabilities;
use crate::error::ExtError;
use crate::manifest::{Manifest, is_id};

const MAX_FILES: usize = 4096;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 16;
/// Directories a build leaves in an extension's source folder; they are never copied.
const SKIPPED: [&str; 5] = [".git", ".nsh", "node_modules", "target", ".DS_Store"];

/// Whether an extension runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// It runs.
    Enabled,
    /// The user has not enabled it, or disabled it.
    Disabled,
    /// It was enabled, but its manifest now asks for more than the user approved.
    NeedsApproval,
}

/// An extension found on disk.
#[derive(Debug)]
pub struct Found {
    /// The directory's name; the id, when the manifest is good.
    pub id: String,
    /// Where it is.
    pub dir: PathBuf,
    /// Its manifest, or what is wrong with it.
    pub manifest: Result<Manifest, ExtError>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    extensions: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Entry {
    enabled: bool,
    approved: Capabilities,
}

/// The extension directories and the enabled state.
#[derive(Debug)]
pub struct Store {
    extensions: PathBuf,
    data: PathBuf,
    state_file: PathBuf,
    state: State,
    set_aside: Option<SetAside>,
}

impl Store {
    /// Opens the store below the app's directories, making them if needed.
    ///
    /// A damaged state file is kept under another name, and every extension is off: without a
    /// readable state nothing third-party runs. One that cannot be read at all is an error, because
    /// the next change would replace it.
    pub fn open(paths: &Paths) -> Result<Self, ExtError> {
        let state_file = paths.config_dir.join("extensions.json");
        let (state, set_aside) = load_json_or_set_aside(&state_file)?.or_default();
        let store = Self {
            extensions: paths.data_subdir("extensions")?,
            data: paths.data_subdir("extension-data")?,
            state_file,
            state,
            set_aside,
        };
        store.clear_leftovers();
        Ok(store)
    }

    /// The state file that was there, if it was damaged.
    pub fn set_aside(&self) -> Option<&SetAside> {
        self.set_aside.as_ref()
    }

    /// The directory extensions are installed in.
    pub fn directory(&self) -> &Path {
        &self.extensions
    }

    /// The directory of what extension `id` keeps. It may not exist yet.
    pub fn data_dir(&self, id: &str) -> PathBuf {
        debug_assert!(is_id(id));
        self.data.join(id)
    }

    /// Every directory in [`Store::directory`] with its manifest, ordered by id.
    pub fn discover(&self) -> Result<Vec<Found>, ExtError> {
        let list = ExtError::io("cannot list", &self.extensions);
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&self.extensions).map_err(list)? {
            let entry = entry.map_err(ExtError::io("cannot list", &self.extensions))?;
            let dir = entry.path();
            // Follows links, so a developer can link a working copy here.
            if !dir.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.starts_with('.') {
                continue;
            }
            let manifest = Manifest::load(&dir).and_then(|manifest| {
                if manifest.id == id {
                    Ok(manifest)
                } else {
                    Err(crate::error::ManifestError::field(
                        "id",
                        format!(
                            "\"{}\" is not the name of its directory, \"{id}\"",
                            manifest.id
                        ),
                    )
                    .into())
                }
            });
            found.push(Found { id, dir, manifest });
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    /// Whether the extension with this manifest runs. One built into the app runs until it is
    /// disabled; its capabilities need no approval.
    pub fn status(&self, manifest: &Manifest, builtin: bool) -> Status {
        match self.state.extensions.get(&manifest.id) {
            None if builtin => Status::Enabled,
            Some(entry) if entry.enabled => {
                if builtin || manifest.capabilities.within(&entry.approved) {
                    Status::Enabled
                } else {
                    Status::NeedsApproval
                }
            }
            _ => Status::Disabled,
        }
    }

    /// What the user approved for the extension, unless it is off.
    pub fn approved(&self, id: &str) -> Option<&Capabilities> {
        let entry = self.state.extensions.get(id);
        entry.filter(|e| e.enabled).map(|e| &e.approved)
    }

    /// Lets the extension run, with the capabilities its manifest asks for now.
    pub fn enable(&mut self, manifest: &Manifest) -> Result<(), ExtError> {
        self.set_entry(
            &manifest.id,
            Some(Entry {
                enabled: true,
                approved: manifest.capabilities.clone(),
            }),
        )
    }

    /// Stops the extension from running.
    pub fn disable(&mut self, id: &str) -> Result<(), ExtError> {
        self.set_entry(id, Some(Entry::default()))
    }

    fn set_entry(&mut self, id: &str, entry: Option<Entry>) -> Result<(), ExtError> {
        let old = match entry {
            Some(entry) => self.state.extensions.insert(id.to_owned(), entry),
            None => self.state.extensions.remove(id),
        };
        if let Err(error) = save_json(&self.state_file, &self.state) {
            match old {
                Some(old) => self.state.extensions.insert(id.to_owned(), old),
                None => self.state.extensions.remove(id),
            };
            return Err(error.into());
        }
        Ok(())
    }

    /// Copies the extension in the folder `source` into the store and returns its manifest. It is
    /// not enabled by this; an update keeps the state it had.
    ///
    /// With `replace`, an installed version is replaced; without, it is an error. The copy is
    /// complete and checked before it takes its place, so a failure leaves what was there.
    pub fn install(&mut self, source: &Path, replace: bool) -> Result<Manifest, ExtError> {
        let manifest = Manifest::load(source)?;
        let target = self.extensions.join(&manifest.id);
        let exists = target.symlink_metadata().is_ok();
        if exists && !replace {
            return Err(ExtError::AlreadyInstalled(manifest.id));
        }
        // Installing the installed folder over itself would delete it.
        let source = source
            .canonicalize()
            .map_err(ExtError::io("cannot read", source))?;
        if target.canonicalize().is_ok_and(|t| t == source) {
            return Ok(manifest);
        }

        let staging = self.extensions.join(format!(".new-{}", manifest.id));
        remove(&staging)?;
        let result = Copy::default()
            .directory(&source, &staging, 0)
            // Again from the copy: that is what will run.
            .and_then(|()| Manifest::load(&staging))
            .and_then(|copied| {
                if copied == manifest {
                    Ok(copied)
                } else {
                    Err(ExtError::Manifest(crate::error::ManifestError::Json(
                        "the manifest changed while it was copied".to_owned(),
                    )))
                }
            })
            .and_then(|copied| self.swap(&staging, &target, exists).map(|()| copied));
        if result.is_err() {
            let _ = remove(&staging);
        }
        result
    }

    /// Moves `staging` to `target`, putting an old version back when that fails.
    fn swap(&self, staging: &Path, target: &Path, exists: bool) -> Result<(), ExtError> {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let old = self.extensions.join(format!(".old-{name}"));
        remove(&old)?;
        if exists {
            std::fs::rename(target, &old).map_err(ExtError::io("cannot replace", target))?;
        }
        if let Err(error) = std::fs::rename(staging, target) {
            if exists {
                let _ = std::fs::rename(&old, target);
            }
            return Err(ExtError::io("cannot create", target)(error));
        }
        if let Err(error) = remove(&old) {
            log::warn!("extensions: {error}; it is removed at the next start");
        }
        Ok(())
    }

    /// Removes the extension and its enabled state. What it kept stays.
    pub fn uninstall(&mut self, id: &str) -> Result<(), ExtError> {
        let target = self.extensions.join(id);
        // The id names a path: accept only what discovery could have found.
        if id.starts_with('.') || id.contains(['/', '\\']) || target.symlink_metadata().is_err() {
            return Err(ExtError::NotFound(id.to_owned()));
        }
        // Renamed first: a removal that stops halfway leaves no half extension behind.
        let old = self.extensions.join(format!(".old-{id}"));
        remove(&old)?;
        std::fs::rename(&target, &old).map_err(ExtError::io("cannot remove", &target))?;
        self.set_entry(id, None)?;
        remove(&old)
    }

    /// Removes what extension `id` kept.
    pub fn remove_data(&self, id: &str) -> Result<(), ExtError> {
        // A directory with a name that is no id has no data; the name is a path here.
        if is_id(id) {
            remove(&self.data_dir(id))?;
        }
        Ok(())
    }

    /// Finishes what a crash during an install or a removal left.
    fn clear_leftovers(&self) {
        let Ok(entries) = std::fs::read_dir(&self.extensions) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let result = if let Some(id) = name.strip_prefix(".old-")
                && self.state.extensions.contains_key(id)
                && !self.extensions.join(id).exists()
            {
                // Stopped between the two renames of an update: the old version goes back.
                std::fs::rename(entry.path(), self.extensions.join(id))
                    .map_err(ExtError::io("cannot restore", entry.path()))
            } else if name.starts_with(".old-") || name.starts_with(".new-") {
                remove(&entry.path())
            } else {
                Ok(())
            };
            if let Err(error) = result {
                log::warn!("extensions: {error}");
            }
        }
    }
}

/// Removes a directory, or only the link when it is one. Nothing there is fine.
fn remove(path: &Path) -> Result<(), ExtError> {
    let Ok(meta) = path.symlink_metadata() else {
        return Ok(());
    };
    let result = if meta.file_type().is_symlink() {
        // Windows removes a link to a directory as a directory.
        std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
    } else {
        std::fs::remove_dir_all(path)
    };
    result.map_err(ExtError::io("cannot remove", path))
}

/// A bounded copy of a folder. Links are refused: they could point anywhere.
#[derive(Default)]
struct Copy {
    files: usize,
    bytes: u64,
}

impl Copy {
    fn directory(&mut self, from: &Path, to: &Path, depth: usize) -> Result<(), ExtError> {
        let too_large = |limit: String| ExtError::TooLarge {
            path: from.to_path_buf(),
            limit,
        };
        if depth > MAX_DEPTH {
            return Err(too_large(format!("{MAX_DEPTH} levels of folders")));
        }
        std::fs::create_dir(to).map_err(ExtError::io("cannot create", to))?;
        for entry in std::fs::read_dir(from).map_err(ExtError::io("cannot read", from))? {
            let entry = entry.map_err(ExtError::io("cannot read", from))?;
            let name = entry.file_name();
            if SKIPPED.iter().any(|skipped| name == *skipped) {
                continue;
            }
            let path = entry.path();
            let meta = path
                .symlink_metadata()
                .map_err(ExtError::io("cannot read", &path))?;
            if meta.is_dir() {
                self.directory(&path, &to.join(&name), depth + 1)?;
            } else if meta.is_file() {
                self.files += 1;
                self.bytes += meta.len();
                if self.files > MAX_FILES {
                    return Err(too_large(format!("{MAX_FILES} files")));
                }
                if self.bytes > MAX_BYTES {
                    return Err(too_large(format!("{} MiB", MAX_BYTES / 1024 / 1024)));
                }
                std::fs::copy(&path, to.join(&name)).map_err(ExtError::io("cannot copy", &path))?;
            } else {
                return Err(ExtError::io("cannot copy", &path)(std::io::Error::other(
                    "links and special files are not accepted in an extension",
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::MANIFEST_FILE;
    use crate::manifest::tests::manifest_json;
    use serde_json::{Value, json};

    fn write_extension(dir: &Path, extra: Value) {
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), manifest_json(extra).to_string()).unwrap();
        std::fs::write(dir.join("App.tsx"), "export {};").unwrap();
        std::fs::write(dir.join("lib/data.json"), "{}").unwrap();
    }

    fn store(root: &Path) -> Store {
        Store::open(&Paths::with_root(root)).unwrap()
    }

    #[test]
    fn discovery_reports_good_and_bad_directories() {
        let root = tempfile::tempdir().unwrap();
        let s = store(root.path());
        write_extension(&s.directory().join("demo"), json!({}));
        write_extension(&s.directory().join("renamed"), json!({}));
        write_extension(
            &s.directory().join("broken"),
            json!({"id": "broken", "version": "x"}),
        );
        std::fs::create_dir(s.directory().join("empty")).unwrap();
        std::fs::create_dir(s.directory().join(".hidden")).unwrap();
        std::fs::write(s.directory().join("note.txt"), "").unwrap();

        let found = s.discover().unwrap();
        let ids: Vec<_> = found.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["broken", "demo", "empty", "renamed"]);
        let error = |i: usize| found[i].manifest.as_ref().unwrap_err().to_string();
        assert!(error(0).contains("version: \"x\""), "{}", error(0));
        assert!(found[1].manifest.is_ok());
        assert!(error(2).contains(MANIFEST_FILE), "{}", error(2));
        assert!(
            error(3).contains("not the name of its directory"),
            "{}",
            error(3)
        );
    }

    #[test]
    fn a_damaged_state_is_kept_and_not_written_over() {
        let root = tempfile::tempdir().unwrap();
        let state = Paths::with_root(root.path())
            .config_dir
            .join("extensions.json");
        let damaged = r#"{"extensions": {"demo": {"enabled": true,"#;
        deck_core::fs::write_atomic(&state, damaged).unwrap();
        let mut s = store(root.path());
        let aside = s.set_aside().unwrap().clone();
        assert_eq!(aside.file, state);
        write_extension(&s.directory().join("demo"), json!({}));
        let manifest = Manifest::load(&s.directory().join("demo")).unwrap();
        assert_eq!(s.status(&manifest, false), Status::Disabled);
        s.enable(&manifest).unwrap();
        assert_eq!(std::fs::read_to_string(&aside.kept).unwrap(), damaged);
        assert!(store(root.path()).set_aside().is_none());

        // What cannot be read at all may be fine: nothing is written over it.
        std::fs::remove_file(&state).unwrap();
        std::fs::create_dir(&state).unwrap();
        assert!(Store::open(&Paths::with_root(root.path())).is_err());
    }

    #[test]
    fn nothing_runs_before_it_is_enabled_and_the_state_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_extension(source.path(), json!({"capabilities": {"palette": true}}));
        let mut s = store(root.path());
        let m = s.install(source.path(), false).unwrap();
        assert_eq!(s.status(&m, false), Status::Disabled);
        s.enable(&m).unwrap();

        let mut s = store(root.path());
        assert_eq!(s.status(&m, false), Status::Enabled);
        s.disable("demo").unwrap();
        assert_eq!(store(root.path()).status(&m, false), Status::Disabled);
    }

    #[test]
    fn an_update_that_asks_for_more_waits_for_approval() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_extension(source.path(), json!({}));
        let mut s = store(root.path());
        let m = s.install(source.path(), false).unwrap();
        s.enable(&m).unwrap();
        assert!(matches!(
            s.install(source.path(), false),
            Err(ExtError::AlreadyInstalled(_))
        ));
        write_extension(source.path(), json!({"capabilities": {"clipboard": true}}));
        let updated = s.install(source.path(), true).unwrap();
        assert_eq!(s.status(&updated, false), Status::NeedsApproval);
        s.enable(&updated).unwrap();
        assert_eq!(s.status(&updated, false), Status::Enabled);
    }

    #[test]
    fn a_failed_install_leaves_the_old_version() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_extension(source.path(), json!({}));
        let mut s = store(root.path());
        s.install(source.path(), false).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", source.path().join("link")).unwrap();
            let error = s.install(source.path(), true).unwrap_err().to_string();
            assert!(error.contains("links"), "{error}");
        }
        let found = s.discover().unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].manifest.is_ok());
        assert_eq!(std::fs::read_dir(s.directory()).unwrap().count(), 1);
        // Installing what is installed changes nothing.
        s.install(&found[0].dir, true).unwrap();
        assert!(found[0].dir.join("lib/data.json").exists());
    }

    #[test]
    fn uninstalling_removes_the_directory_and_on_request_the_data() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_extension(source.path(), json!({}));
        let mut s = store(root.path());
        let m = s.install(source.path(), false).unwrap();
        s.enable(&m).unwrap();
        let data = s.data_dir("demo");
        std::fs::create_dir_all(&data).unwrap();
        s.uninstall("demo").unwrap();
        assert!(data.exists());
        assert!(s.discover().unwrap().is_empty());
        assert_eq!(s.status(&m, false), Status::Disabled);
        s.install(source.path(), false).unwrap();
        s.uninstall("demo").unwrap();
        s.remove_data("demo").unwrap();
        assert!(!data.exists());
        for id in ["demo", "../config", ".old-x", ""] {
            assert!(s.uninstall(id).is_err(), "{id}");
        }
        assert!(root.path().exists());
    }

    #[test]
    fn an_interrupted_update_is_undone() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write_extension(source.path(), json!({}));
        let mut s = store(root.path());
        let m = s.install(source.path(), false).unwrap();
        s.enable(&m).unwrap();
        let dir = s.directory().to_path_buf();
        std::fs::rename(dir.join("demo"), dir.join(".old-demo")).unwrap();
        std::fs::create_dir(dir.join(".new-demo")).unwrap();
        let s = store(root.path());
        assert_eq!(s.discover().unwrap()[0].id, "demo");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }
}
