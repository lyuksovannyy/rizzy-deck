//! Reading and writing the application's files.
//!
//! Writes are atomic: a crash or a full disk leaves either the old file or the new one, never half
//! of it. Every error names the file it is about.
//!
//! A program that starts with defaults because its file is damaged would write them over the file
//! with its next change. So load such a file with [`load_json_or_set_aside`] or
//! [`load_toml_or_set_aside`], which keep the damaged one under another name, and tell the user.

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
    ///
    /// The text of this error gives the line number but not the line, which may hold a password or
    /// an API key. The text of `source` does quote the line, so do not log that.
    #[error("{} is not valid{}: {}", path.display(), at_line(*line), source.message())]
    ParseToml {
        /// The file.
        path: PathBuf,
        /// The line of the problem, counted from 1, if known.
        line: Option<usize>,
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
    /// The content is damaged, and the file could not be renamed to keep it. It is where it was,
    /// unchanged.
    #[error("{damage}. It cannot be set aside: {source}")]
    SetAside {
        /// What is wrong with the file, and which file it is.
        damage: Box<FsError>,
        /// Why it cannot be renamed.
        source: io::Error,
    },
}

fn at_line(line: Option<usize>) -> String {
    line.map(|line| format!(" (line {line})"))
        .unwrap_or_default()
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
            Self::SetAside { damage, .. } => damage.path(),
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
/// renamed over `path`. A symlink is followed, even if its target does not exist yet, so a file
/// managed from a dotfiles repository stays a link. An existing file keeps its permissions; on Unix a new one is readable by its owner only.
pub fn write_atomic(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<(), FsError> {
    let path = path.as_ref();
    replace(path, contents.as_ref()).map_err(|source| FsError::Write {
        path: path.to_owned(),
        source,
    })
}

/// The directory `path` is in, "." for a bare name.
fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Follows symlinks to the file to replace, which may not exist, and creates its directory.
///
/// The result is canonical. On Windows that means a `\\?\` path, without which the final rename
/// fails for paths over 260 characters.
fn resolve_target(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_owned();
    // As many links as Linux follows. A cycle is already an error of `canonicalize`.
    for _ in 0..40 {
        match std::fs::canonicalize(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => return result,
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) {
            // `canonicalize` fails for a dangling link, so take one step by hand.
            path = parent(&path).join(std::fs::read_link(&path)?);
            continue;
        }
        let Some(name) = path.file_name() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "no file name"));
        };
        let dir = parent(&path);
        std::fs::create_dir_all(dir)?;
        // Some Windows file systems cannot canonicalize; the plain path mostly works there.
        let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
        return Ok(dir.join(name));
    }
    Err(io::Error::other("too many symbolic links"))
}

fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    let target = resolve_target(path)?;
    let dir = parent(&target);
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
    // The rename itself is durable only once the directory is flushed.
    sync_folder(dir);
    Ok(())
}

/// Gives a finished file another name in the same file system, and never takes the name of something that is there:
/// then the error is [`io::ErrorKind::AlreadyExists`]. After any error the file is where it was.
///
/// Where the system cannot do that in one step, the file has both names for a moment. On a drive that can do neither,
/// this fails.
pub fn place_new(file: &Path, target: &Path) -> io::Result<()> {
    // Windows and macOS rename a file to its own name without an error.
    if file == target {
        std::fs::symlink_metadata(file)?;
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    // Not a temporary file, whatever the type says: nothing here may delete it.
    let mut file_now = tempfile::TempPath::try_from_path(file)?;
    file_now.disable_cleanup(true);
    let taken = match file_now.persist_noclobber(target) {
        Ok(()) => {
            sync_folder(parent(target));
            return Ok(());
        }
        Err(error) => error.error,
    };
    // "a.PNG" for "a.png", where the system takes both for one name.
    let is_itself = taken.kind() == io::ErrorKind::AlreadyExists
        && !std::fs::symlink_metadata(target)?.is_symlink()
        && !std::fs::symlink_metadata(file)?.is_symlink()
        && std::fs::canonicalize(file)? == std::fs::canonicalize(target)?;
    match is_itself {
        true => std::fs::rename(file, target),
        false => Err(taken),
    }
}

/// Makes a change of names in a folder last. Failing would be a lie, as the change is there already; some file systems
/// refuse to sync a folder.
pub fn sync_folder(folder: &Path) {
    #[cfg(unix)]
    if let Err(error) = std::fs::File::open(folder).and_then(|dir| dir.sync_all()) {
        log::debug!("a folder cannot be synced: {error}");
    }
    #[cfg(not(unix))]
    let _ = folder;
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
    let text = read(path)?;
    toml::from_str(&text).map_err(|source| FsError::ParseToml {
        path: path.to_owned(),
        line: source.span().and_then(|span| {
            let before = text.as_bytes().get(..span.start)?;
            Some(before.iter().filter(|byte| **byte == b'\n').count() + 1)
        }),
        source: Box::new(source),
    })
}

/// A file whose content could not be used, and where it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAside {
    /// Where the file was, and where the next save makes a new one.
    pub file: PathBuf,
    /// Where the old content is now.
    pub kept: PathBuf,
    /// What is wrong with the content, naming the file. It never quotes a TOML file, which may hold
    /// a password.
    pub reason: String,
}

/// What became of loading a file that may be missing or damaged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded<T> {
    /// Its content.
    Read(T),
    /// There is no such file yet.
    Missing,
    /// The content is no use, and is kept under another name.
    SetAside(SetAside),
}

impl<T: Default> Loaded<T> {
    /// The content, or else the default, and what was set aside.
    pub fn or_default(self) -> (T, Option<SetAside>) {
        match self {
            Self::Read(value) => (value, None),
            Self::Missing => (T::default(), None),
            Self::SetAside(aside) => (T::default(), Some(aside)),
        }
    }
}

/// Reads a JSON file, or moves it to a name of its own if its content is damaged.
///
/// An error means that the file is still in its place: it could not be read at all, which may be
/// over in a moment, or it could not be moved. Then do not save over it.
pub fn load_json_or_set_aside<T: DeserializeOwned>(
    path: impl AsRef<Path>,
) -> Result<Loaded<T>, FsError> {
    let path = path.as_ref();
    or_set_aside(path, load_json(path))
}

/// [`load_json_or_set_aside`] for TOML.
pub fn load_toml_or_set_aside<T: DeserializeOwned>(
    path: impl AsRef<Path>,
) -> Result<Loaded<T>, FsError> {
    let path = path.as_ref();
    or_set_aside(path, load_toml(path))
}

fn or_set_aside<T>(path: &Path, read: Result<T, FsError>) -> Result<Loaded<T>, FsError> {
    let error = match read {
        Ok(value) => return Ok(Loaded::Read(value)),
        Err(error) if error.is_not_found() => return Ok(Loaded::Missing),
        Err(error) => error,
    };
    let is_damaged = match &error {
        FsError::ParseJson { .. } | FsError::ParseToml { .. } => true,
        // Not text.
        FsError::Read { source, .. } => source.kind() == io::ErrorKind::InvalidData,
        _ => false,
    };
    if !is_damaged {
        return Err(error);
    }
    match set_aside(path, &error) {
        Ok(aside) => Ok(Loaded::SetAside(aside)),
        Err(source) => {
            let damage = Box::new(error);
            Err(FsError::SetAside { damage, source })
        }
    }
}

/// Keeps a file under another name because its content is no use, for a reason that only its owner
/// can see, such as a newer version. If the file itself is damaged, [`load_json_or_set_aside`] does
/// this.
///
/// After an error the file is still in its place. Then do not save over it.
pub fn set_aside(path: impl AsRef<Path>, reason: impl std::fmt::Display) -> io::Result<SetAside> {
    let path = path.as_ref();
    let kept = keep(path)?;
    log::warn!("{reason}; the file is now {}", kept.display());
    Ok(SetAside {
        file: path.to_owned(),
        kept,
        reason: reason.to_string(),
    })
}

/// Renames a file to "name.broken-<seconds>.ext", or with a number after it if that is taken.
fn keep(path: &Path) -> io::Result<PathBuf> {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    let extension = extension.unwrap_or_default();
    for number in 1..1000 {
        let number = match number {
            1 => String::new(),
            number => format!("-{number}"),
        };
        let kept = path.with_file_name(format!("{stem}.broken-{seconds}{number}{extension}"));
        if std::fs::symlink_metadata(&kept).is_ok() {
            continue;
        }
        std::fs::rename(path, &kept)?;
        return Ok(kept);
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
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
    fn a_name_that_is_taken_is_never_taken_over() {
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        std::fs::write(at("a"), "a").unwrap();
        std::fs::write(at("b"), "b").unwrap();
        for (file, target) in [("a", "b"), ("a", "a")] {
            let error = place_new(&at(file), &at(target)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        }
        assert!(place_new(&at("a"), &at("nowhere/a")).is_err());
        assert!(place_new(&at("c"), &at("d")).is_err());
        let read = |name: &str| std::fs::read_to_string(at(name)).unwrap();
        assert_eq!((read("a"), read("b")), ("a".into(), "b".into()));
        place_new(&at("a"), &at("c")).unwrap();
        assert_eq!(read("c"), "a");
        assert!(!at("a").exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_with_the_name_stays_as_well() {
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        std::fs::write(at("a"), "a").unwrap();
        std::os::unix::fs::symlink("a", at("link")).unwrap();
        std::os::unix::fs::symlink("gone", at("dangling")).unwrap();
        for target in ["link", "dangling"] {
            assert!(place_new(&at("a"), &at(target)).is_err());
            assert!(at(target).symlink_metadata().unwrap().is_symlink());
        }
        assert_eq!(std::fs::read_to_string(at("a")).unwrap(), "a");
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

    #[test]
    fn a_damaged_file_is_kept_each_time_under_another_name() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state.json");
        let load = || load_json_or_set_aside::<Map>(&path);
        assert_eq!(load().unwrap(), Loaded::Missing);

        let mut kept = Vec::new();
        for content in [&b"{"[..], b"[1]", b"\xff\xfe"] {
            std::fs::write(&path, content).unwrap();
            let Loaded::SetAside(aside) = load().unwrap() else {
                panic!("{content:?} is not a map");
            };
            assert_eq!(aside.file, path);
            assert!(aside.reason.contains("state.json"), "{aside:?}");
            assert_eq!(std::fs::read(&aside.kept).unwrap(), content);
            let name = aside.kept.file_name().unwrap().to_string_lossy();
            assert!(name.starts_with("state.broken-") && name.ends_with(".json"));
            assert!(!path.exists() && !kept.contains(&aside.kept));
            kept.push(aside.kept);
        }

        save_json(&path, &sample()).unwrap();
        assert_eq!(load().unwrap(), Loaded::Read(sample()));
    }

    #[test]
    fn a_file_that_cannot_be_read_now_stays_in_its_place() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state.toml");
        // Reading a directory fails, but not because of its content.
        std::fs::create_dir(&path).unwrap();
        let error = load_toml_or_set_aside::<Map>(&path).unwrap_err();
        assert!(matches!(error, FsError::Read { .. }), "{error}");
        assert!(path.exists());
    }

    #[test]
    fn toml_errors_give_the_line_but_not_its_content() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("x.toml");
        for (content, line) in [
            ("[ai]\napi_key = \"sk-SECRET", "(line 2)"),
            ("a = 1\n\nsk-SECRET\n", "(line 3)"),
            ("a = sk-SECRET", "(line 1)"),
        ] {
            std::fs::write(&path, content).unwrap();
            let text = load_toml::<toml::Table>(&path).unwrap_err().to_string();
            assert!(!text.contains("SECRET"), "{text}");
            assert!(text.contains(line) && text.contains("x.toml"), "{text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_gets_its_target_created() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        symlink("second", at("first")).unwrap();
        symlink("dotfiles/real.toml", at("second")).unwrap();
        write_atomic(at("first"), "x").unwrap();
        for link in ["first", "second"] {
            assert!(std::fs::symlink_metadata(at(link)).unwrap().is_symlink());
        }
        let real = std::fs::symlink_metadata(at("dotfiles/real.toml")).unwrap();
        assert!(real.is_file());
        assert_eq!(std::fs::read_to_string(at("first")).unwrap(), "x");

        symlink("loop", at("loop")).unwrap();
        assert!(write_atomic(at("loop"), "x").is_err());
        assert!(std::fs::symlink_metadata(at("loop")).unwrap().is_symlink());
    }

    #[cfg(windows)]
    #[test]
    fn new_files_can_have_long_paths() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("d".repeat(200)).join("f".repeat(200));
        write_atomic(&path, "1").unwrap();
        write_atomic(&path, "2").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "2");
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
