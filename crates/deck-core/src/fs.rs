//! Reading and writing the application's files.
//!
//! Writes are atomic: a crash or a full disk leaves either the old file or the new one, never half
//! of it. Every error names the file it is about.

use serde::{Serialize, de::DeserializeOwned};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// A file that could not be loaded or saved.
#[derive(Debug, thiserror::Error)]
pub enum FsError {
    /// Reading failed. See [`FsError::is_not_found`].
    #[error("cannot read {}: {source}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// Writing failed; the previous content is untouched.
    #[error("cannot write {}: {source}", path.display())]
    Write {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// The file is not valid JSON, or not the JSON that was expected.
    #[error("{} is not valid: {source}", path.display())]
    ParseJson {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: serde_json::Error,
    },
    /// The file is not valid TOML, or not the TOML that was expected.
    #[error("{} is not valid: {source}", path.display())]
    ParseToml {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: Box<toml::de::Error>,
    },
    /// The value cannot be written as JSON.
    #[error("cannot encode {} as JSON: {source}", path.display())]
    EncodeJson {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: serde_json::Error,
    },
    /// The value cannot be written as TOML.
    #[error("cannot encode {} as TOML: {source}", path.display())]
    EncodeToml {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: toml::ser::Error,
    },
}

impl FsError {
    /// The file the error is about.
    pub fn path(&self) -> &Path {
        match self {
            Self::Read { path, .. }
            | Self::Write { path, .. }
            | Self::ParseJson { path, .. }
            | Self::ParseToml { path, .. }
            | Self::EncodeJson { path, .. }
            | Self::EncodeToml { path, .. } => path,
        }
    }

    /// Whether the file simply does not exist yet.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Read { source, .. } if source.kind() == io::ErrorKind::NotFound)
    }
}

/// Replaces `path` with `contents`, creating its directory if needed.
///
/// The bytes go to a temporary file in the same directory, are flushed to disk, and are then
/// renamed over `path`. A symlink is followed, so a file managed from a dotfiles repository stays
/// a link. An existing file keeps its permissions; on Unix a new one is readable by its owner only.
pub fn write_atomic(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<(), FsError> {
    let path = path.as_ref();
    replace(path, contents.as_ref()).map_err(|source| FsError::Write {
        path: path.to_owned(),
        source,
    })
}

fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    let target = std::fs::canonicalize(path).or_else(|error| match error.kind() {
        io::ErrorKind::NotFound => Ok(path.to_owned()),
        _ => Err(error),
    })?;
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".rizzy-deck-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    temp.write_all(contents)?;
    if let Ok(existing) = std::fs::metadata(&target) {
        temp.as_file().set_permissions(existing.permissions())?;
    }
    temp.as_file().sync_all()?;
    temp.persist(&target).map_err(|error| error.error)?;
    // The rename itself is durable only once the directory is flushed. The file is already in
    // place, so failing here would be a lie; some file systems refuse to sync a directory.
    #[cfg(unix)]
    if let Err(error) = std::fs::File::open(dir).and_then(|dir| dir.sync_all()) {
        log::debug!("cannot sync {}: {error}", dir.display());
    }
    Ok(())
}

fn read(path: &Path) -> Result<String, FsError> {
    std::fs::read_to_string(path).map_err(|source| FsError::Read {
        path: path.to_owned(),
        source,
    })
}

/// Reads a JSON file.
pub fn load_json<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T, FsError> {
    let path = path.as_ref();
    serde_json::from_str(&read(path)?).map_err(|source| FsError::ParseJson {
        path: path.to_owned(),
        source,
    })
}

/// Writes `value` as indented JSON, atomically.
pub fn save_json<T: Serialize + ?Sized>(path: impl AsRef<Path>, value: &T) -> Result<(), FsError> {
    let path = path.as_ref();
    let mut text = serde_json::to_vec_pretty(value).map_err(|source| FsError::EncodeJson {
        path: path.to_owned(),
        source,
    })?;
    text.push(b'\n');
    write_atomic(path, text)
}

/// Reads a TOML file.
pub fn load_toml<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T, FsError> {
    let path = path.as_ref();
    toml::from_str(&read(path)?).map_err(|source| FsError::ParseToml {
        path: path.to_owned(),
        source: Box::new(source),
    })
}

/// Writes `value` as TOML, atomically.
pub fn save_toml<T: Serialize + ?Sized>(path: impl AsRef<Path>, value: &T) -> Result<(), FsError> {
    let path = path.as_ref();
    let text = toml::to_string_pretty(value).map_err(|source| FsError::EncodeToml {
        path: path.to_owned(),
        source,
    })?;
    write_atomic(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    type Map = BTreeMap<String, i64>;

    fn sample() -> Map {
        Map::from([("a".into(), 1), ("b".into(), -2)])
    }

    #[test]
    fn json_and_toml_round_trip_through_new_directories() {
        let root = tempfile::tempdir().unwrap();
        let json = root.path().join("deep/er/x.json");
        save_json(&json, &sample()).unwrap();
        assert_eq!(load_json::<Map>(&json).unwrap(), sample());
        let toml = root.path().join("x.toml");
        save_toml(&toml, &sample()).unwrap();
        assert_eq!(load_toml::<Map>(&toml).unwrap(), sample());
    }

    #[test]
    fn overwriting_leaves_no_temporary_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("x");
        write_atomic(&path, "a much longer first version").unwrap();
        write_atomic(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_write_keeps_the_target_and_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        // A non-empty directory cannot be replaced by a file.
        let path = root.path().join("dir");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("keep"), "x").unwrap();
        let error = write_atomic(&path, "y").unwrap_err();
        assert!(matches!(error, FsError::Write { .. }));
        assert_eq!(error.path(), path);
        assert!(path.join("keep").exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn errors_are_typed_and_name_the_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("missing.json");
        let error = load_json::<Map>(&path).unwrap_err();
        assert!(error.is_not_found());
        assert!(error.to_string().contains("missing.json"));

        std::fs::write(&path, "{").unwrap();
        let error = load_json::<Map>(&path).unwrap_err();
        assert!(matches!(error, FsError::ParseJson { .. }) && !error.is_not_found());
        assert!(matches!(
            load_toml::<Map>(&path),
            Err(FsError::ParseToml { .. })
        ));
        // TOML documents are tables, so a bare number cannot be one.
        let error = save_toml(&path, &5).unwrap_err();
        assert!(matches!(error, FsError::EncodeToml { .. }));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
    }

    #[cfg(unix)]
    #[test]
    fn permissions_and_symlinks_survive() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        let link = root.path().join("link");
        write_atomic(&real, "1").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&real), 0o600);
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink("real", &link).unwrap();
        write_atomic(&link, "2").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "2");
        assert_eq!(mode(&real), 0o644);
    }
}
