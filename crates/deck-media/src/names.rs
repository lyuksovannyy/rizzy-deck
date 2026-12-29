//! Names for versions and for files that the user renames.

use crate::kind;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

/// Higher numbers in names are not those of versions. "photo v20240131.jpg" has a date.
const HIGHEST: u32 = 9999;

/// "photo v2.jpg" beside "photo.png".
pub fn version_path(original: &Path, number: u32, ending: &str) -> PathBuf {
    let mut name = original.file_stem().unwrap_or_default().to_owned();
    name.push(format!(" v{number}.{ending}"));
    original.with_file_name(name)
}

/// The highest number that a file beside the original has as a version of it, whoever made that.
pub fn highest_version(original: &Path) -> io::Result<Option<u32>> {
    let (Some(folder), Some(stem)) = (original.parent(), original.file_stem()) else {
        return Ok(None);
    };
    let mut start = stem.to_owned();
    start.push(" v");
    let mut highest = None;
    for file in folder.read_dir()? {
        let name = PathBuf::from(file?.file_name());
        let stem = name.file_stem().unwrap_or_default().as_encoded_bytes();
        let number = stem.strip_prefix(start.as_encoded_bytes());
        let number = number.and_then(|number| str::from_utf8(number).ok()?.parse().ok());
        highest = highest.max(number.filter(|number| *number <= HIGHEST));
    }
    Ok(highest)
}

/// Why a file cannot have a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    /// There is nothing in it.
    #[error("the name is empty")]
    Empty,
    /// It has a character that names cannot have here.
    #[error("a name cannot have the character {0:?}")]
    Character(char),
    /// It means something else to the system.
    #[error("the system does not allow this name")]
    Reserved,
}

/// The path of a file with another name. The type stays: without its ending, the name gets the one that it had.
pub fn renamed(file: &Path, name: &str) -> Result<PathBuf, NameError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameError::Reserved);
    }
    let is_bad = |c: char| {
        let is_bad = c == '/' || c == '\0';
        is_bad || (cfg!(windows) && (c.is_control() || r#"<>:"\|?*"#.contains(c)))
    };
    if let Some(bad) = name.chars().find(|c| is_bad(*c)) {
        return Err(NameError::Character(bad));
    }
    if cfg!(windows) && is_device(name) {
        return Err(NameError::Reserved);
    }
    let mut name = OsString::from(name);
    let had = file.extension().filter(|_| kind::by_name(file).is_some());
    let has = kind::by_name(Path::new(&name));
    if let Some(had) = had
        && has.is_none()
    {
        name.push(".");
        name.push(had);
    }
    Ok(file.with_file_name(name))
}

/// The names that Windows has for its devices, with any ending.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    let is_numbered = |start: &str| {
        let number = stem.strip_prefix(start);
        number.is_some_and(|it| matches!(it.as_bytes(), [b'1'..=b'9']))
    };
    matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL")
        || is_numbered("COM")
        || is_numbered("LPT")
        || name.ends_with('.')
}

/// What to call a file for the user.
pub fn shown(file: &Path) -> String {
    let name: &OsStr = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_counted_by_what_is_there() {
        let folder = tempfile::tempdir().unwrap();
        let original = folder.path().join("photo.jpg");
        assert_eq!(highest_version(&original).unwrap(), None);
        for name in [
            "photo.jpg",
            "photo v2.png",
            "photo v7.jpg",
            "photo v20240131.jpg",
            "photo v9b.jpg",
            "photos v12.jpg",
            "photo v7 v30.jpg",
        ] {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        assert_eq!(highest_version(&original).unwrap(), Some(7));
        let next = version_path(&original, 8, "png");
        assert_eq!(next, folder.path().join("photo v8.png"));
        let dotted = version_path(Path::new("/a/b.c.jpg"), 2, "jpg");
        assert_eq!(dotted, Path::new("/a/b.c v2.jpg"));
    }

    #[test]
    fn a_name_keeps_the_type() {
        let file = Path::new("/home/you/a.PNG");
        let to = |name: &str| renamed(file, name).map(|file| shown(&file));
        assert_eq!(to(" lake ").unwrap(), "lake.PNG");
        assert_eq!(to("lake.jpg").unwrap(), "lake.jpg");
        assert_eq!(to("v1.2").unwrap(), "v1.2.PNG");
        assert_eq!(to(" "), Err(NameError::Empty));
        assert_eq!(to(".."), Err(NameError::Reserved));
        assert_eq!(to("a/b"), Err(NameError::Character('/')));
        assert!(is_device("nul.png") && is_device("COM3") && !is_device("COMET.png"));
        let bare = renamed(Path::new("/home/you/photo"), "lake").unwrap();
        assert_eq!(bare, Path::new("/home/you/lake"));
    }
}
