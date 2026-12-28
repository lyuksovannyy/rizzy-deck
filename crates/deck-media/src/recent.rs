//! The files that were opened last, so that they are found again.

use crate::any_path::AnyPath;
use crate::kind::Kind;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::path::{Path, PathBuf};

/// How many are remembered.
pub const MOST: usize = 50;

/// A file that was opened.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentFile {
    /// Where it was then. It may be gone.
    #[serde(serialize_with = "write_path", deserialize_with = "read_path")]
    pub path: PathBuf,
    /// What it was.
    pub kind: Kind,
    /// When it was opened last.
    pub opened_unix_ms: u64,
}

/// Without the path.
impl fmt::Debug for RecentFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecentFile")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

fn write_path<S: Serializer>(path: &Path, to: S) -> Result<S::Ok, S::Error> {
    AnyPath(path.to_owned()).serialize(to)
}

fn read_path<'de, D: Deserializer<'de>>(from: D) -> Result<PathBuf, D::Error> {
    AnyPath::deserialize(from).map(|AnyPath(path)| path)
}

/// Up to [`MOST`] files, each once, the last one first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentFiles {
    files: Vec<RecentFile>,
}

impl RecentFiles {
    /// The files, the last one first.
    pub fn list(&self) -> &[RecentFile] {
        &self.files
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Puts a file at the front.
    pub fn add(&mut self, file: RecentFile) {
        self.files.retain(|other| other.path != file.path);
        self.files.insert(0, file);
        self.files.truncate(MOST);
    }

    /// Adds those that were opened before all of these.
    pub fn add_older(&mut self, older: Self) {
        for file in older.files {
            if self.files.len() >= MOST {
                break;
            }
            if !self.files.iter().any(|known| known.path == file.path) {
                self.files.push(file);
            }
        }
    }

    /// Forgets a file. False if it was not there.
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.files.len();
        self.files.retain(|file| file.path != path);
        self.files.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> RecentFile {
        RecentFile {
            path: Path::new("/pictures").join(name),
            kind: Kind::Picture,
            opened_unix_ms: 7,
        }
    }

    fn names(files: &RecentFiles) -> Vec<String> {
        let names = files.list().iter().map(|file| file.path.file_name());
        let names = names.map(|name| name.unwrap().to_string_lossy().into_owned());
        names.collect()
    }

    #[test]
    fn the_last_one_is_first_and_each_is_there_once() {
        let mut files = RecentFiles::default();
        for name in ["a", "b", "c", "a"] {
            files.add(file(name));
        }
        assert_eq!(names(&files), ["a", "c", "b"]);
        assert!(files.remove(Path::new("/pictures/c")));
        assert!(!files.remove(Path::new("/pictures/c")));
        let mut now = RecentFiles::default();
        now.add(file("b"));
        now.add_older(files);
        assert_eq!(names(&now), ["b", "a"]);
        for number in 0..MOST {
            now.add(file(&number.to_string()));
        }
        assert_eq!(now.list().len(), MOST);
        let first = now.clone();
        now.add_older(RecentFiles {
            files: vec![file("x")],
        });
        assert_eq!(now, first);
    }

    #[test]
    fn every_path_survives_the_file_and_none_shows_in_a_log() {
        let mut files = RecentFiles::default();
        files.add(file("a \u{e4}.png"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let name = std::ffi::OsStr::from_bytes(b"/pictures/\xff.png");
            files.add(RecentFile {
                path: name.into(),
                ..file("")
            });
        }
        let text = serde_json::to_string(&files).unwrap();
        assert_eq!(serde_json::from_str::<RecentFiles>(&text).unwrap(), files);
        assert!(!format!("{files:?}").contains("pictures"));
    }
}
