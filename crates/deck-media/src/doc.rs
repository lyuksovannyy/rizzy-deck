//! What the application keeps about a file that was edited: the changes that are not saved yet, and the versions.

use crate::any_path::AnyPath;
use crate::edit::PictureEdit;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::fs::File;
use std::io::{self, Read as _};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What a file was like, to know it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentId {
    /// How long it is.
    pub bytes: u64,
    /// When it was written, in nanoseconds since 1970, if the system says that.
    #[serde(default)]
    pub modified: Option<u64>,
    /// The hash of all of it, once somebody had the time to make it.
    #[serde(default)]
    pub sha256: Option<String>,
}

impl ContentId {
    /// Without the hash, which takes long.
    pub fn quick(file: &Path) -> io::Result<Self> {
        let about = file.metadata()?;
        let modified = about.modified().ok();
        let since = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Ok(Self {
            bytes: about.len(),
            modified: since.and_then(|since| since.as_nanos().try_into().ok()),
            sha256: None,
        })
    }

    /// With the hash. Reads all of the file.
    pub fn whole(file: &Path) -> io::Result<Self> {
        let before = Self::quick(file)?;
        let mut contents = File::open(file)?;
        let mut hasher = Sha256::new();
        let mut part = vec![0; 1 << 16];
        loop {
            match contents.read(&mut part) {
                Ok(0) => break,
                Ok(length) => hasher.update(&part[..length]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        if Self::quick(file)? != before {
            return Err(io::Error::other("the file changed while it was read"));
        }
        let hash = hasher.finalize();
        Ok(Self {
            sha256: Some(hash.iter().map(|byte| format!("{byte:02x}")).collect()),
            ..before
        })
    }

    /// Whether both are about the same content, as far as they say. Another date alone is no other content.
    pub fn is_same(&self, other: &Self) -> bool {
        self.bytes == other.bytes
            && match (&self.sha256, &other.sha256) {
                (Some(own), Some(other)) => own == other,
                _ => self.modified.is_some() && self.modified == other.modified,
            }
    }

    /// Whether the file still has the content that this is about. It is read only if its date is another one. Without
    /// a hash to compare with, another date means another content.
    pub fn is_still(&self, file: &Path) -> io::Result<bool> {
        let now = Self::quick(file)?;
        if now.bytes != self.bytes {
            return Ok(false);
        }
        if now.modified.is_some() && now.modified == self.modified {
            return Ok(true);
        }
        match &self.sha256 {
            Some(hash) => Ok(Self::whole(file)?.sha256.as_ref() == Some(hash)),
            None => Ok(false),
        }
    }
}

/// What was changed about a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileEdit {
    /// About a picture.
    Picture(PictureEdit),
    /// About a film, a song or a picture that moves.
    Timed(deck_recorder::takes::Edit),
}

impl From<PictureEdit> for FileEdit {
    fn from(edit: PictureEdit) -> Self {
        Self::Picture(edit)
    }
}

impl From<deck_recorder::takes::Edit> for FileEdit {
    fn from(edit: deck_recorder::takes::Edit) -> Self {
        Self::Timed(edit)
    }
}

impl FileEdit {
    /// Whether nothing is changed.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Picture(edit) => edit.is_empty(),
            Self::Timed(edit) => edit.is_empty(),
        }
    }

    /// The oldest form of a document in which this can be. A program that does not know covers would leave them out,
    /// and show what is below.
    fn schema(&self) -> u32 {
        match self {
            // One that does not know fills would draw without them, and leave them out.
            Self::Picture(edit) if edit.marks.iter().any(|mark| mark.fill.is_some()) => 3,
            Self::Picture(edit) if edit.covers.is_empty() && edit.marks.is_empty() => 1,
            Self::Timed(edit) if !edit.marks.is_empty() => 3,
            Self::Picture(_) | Self::Timed(_) => 2,
        }
    }
}

/// A changed copy beside the original.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileVersion {
    /// 2 for the first one, as the original is the first.
    pub number: u32,
    /// Where it is.
    pub path: AnyPath,
    /// What it was like when it was saved.
    pub content: ContentId,
    /// When it was saved, in milliseconds since 1970.
    pub created_unix_ms: u64,
    /// What was changed for it, counted from the original. `None` if the original was replaced since.
    #[serde(default)]
    pub edit: Option<FileEdit>,
}

/// Everything about one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditDoc {
    /// The form of this file. One with a newer form is only read by a program that knows it.
    pub schema: u32,
    /// The original.
    pub path: AnyPath,
    /// What the original was like when it was edited.
    pub content: ContentId,
    /// The number of the next version. None is given twice, also after a version was deleted.
    pub next_version: u32,
    /// What is changed and not saved.
    #[serde(default)]
    pub draft: Option<FileEdit>,
    /// The version that the draft began with.
    #[serde(default)]
    pub base: Option<u32>,
    /// The oldest one first.
    #[serde(default)]
    pub versions: Vec<FileVersion>,
}

impl EditDoc {
    /// The newest form that this program knows.
    pub const SCHEMA: u32 = 3;
    /// The number of the first version.
    pub const FIRST: u32 = 2;

    /// For a file about which there was nothing.
    pub fn new(path: &Path, content: ContentId) -> Self {
        Self {
            schema: 1,
            path: AnyPath(path.to_owned()),
            content,
            next_version: Self::FIRST,
            draft: None,
            base: None,
            versions: Vec::new(),
        }
    }

    /// Whether there is nothing in it that is worth a file.
    pub fn is_empty(&self) -> bool {
        self.versions.is_empty() && self.draft.is_none() && self.next_version <= Self::FIRST
    }

    /// The oldest form that has everything in it, so that an older program can read it if there is nothing new.
    pub(crate) fn form(&self) -> u32 {
        let edits = self.versions.iter().filter_map(|it| it.edit.as_ref());
        let forms = edits.chain(&self.draft).map(FileEdit::schema);
        forms.max().unwrap_or(1)
    }

    /// The version with this number.
    pub fn version(&self, number: u32) -> Option<&FileVersion> {
        self.versions.iter().find(|it| it.number == number)
    }

    /// The version that is in this file.
    pub fn version_at(&self, file: &Path) -> Option<&FileVersion> {
        self.versions.iter().find(|it| it.path.0 == file)
    }

    /// Edits count from this content from now on. If it is another one, those that are there count from pixels that
    /// are gone.
    pub fn count_from(&mut self, content: &ContentId) {
        if !self.content.is_same(content) {
            self.replaced(content.clone());
        }
        self.content = content.clone();
    }

    /// What is not saved is this from now on, counted from this content and begun with this version.
    pub fn set_draft(&mut self, content: &ContentId, base: Option<u32>, edit: &FileEdit) {
        self.count_from(content);
        self.base = base.filter(|number| self.version(*number).is_some());
        let saved = self
            .base
            .and_then(|number| self.version(number)?.edit.as_ref());
        let is_saved = saved.map_or(edit.is_empty(), |saved| saved == edit);
        self.draft = (!is_saved).then(|| edit.clone());
    }

    /// The original was replaced: every edit counts from pixels that are gone.
    pub fn replaced(&mut self, content: ContentId) {
        self.content = content;
        self.draft = None;
        self.base = None;
        for version in &mut self.versions {
            version.edit = None;
        }
    }
}

/// Now, in milliseconds since 1970.
pub fn now_unix_ms() -> u64 {
    let since: Duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    since.as_millis().try_into().unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_time(file: &Path, seconds: u64) {
        let file = File::options().write(true).open(file).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    #[test]
    fn a_file_is_known_again_by_its_content() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a");
        let mut content = vec![7; 3 << 20];
        std::fs::write(&file, &content).unwrap();
        set_time(&file, 1000);
        let (quick, whole) = (
            ContentId::quick(&file).unwrap(),
            ContentId::whole(&file).unwrap(),
        );
        assert!(quick.is_still(&file).unwrap() && whole.is_still(&file).unwrap());
        // Only copied, or touched.
        set_time(&file, 2000);
        assert!(whole.is_still(&file).unwrap());
        assert!(!quick.is_still(&file).unwrap(), "nobody can know");
        // The same length, and another byte in the middle.
        content[1 << 20] = 8;
        std::fs::write(&file, &content).unwrap();
        set_time(&file, 3000);
        assert!(!whole.is_still(&file).unwrap());
        content.pop();
        std::fs::write(&file, &content).unwrap();
        set_time(&file, 1000);
        assert!(!whole.is_still(&file).unwrap() && !quick.is_still(&file).unwrap());
        std::fs::remove_file(&file).unwrap();
        assert!(whole.is_still(&file).is_err());
    }

    fn brighter(brightness: f32) -> FileEdit {
        let mut edit = PictureEdit::default();
        edit.look.brightness = brightness;
        FileEdit::Picture(edit)
    }

    #[test]
    fn edits_count_only_from_the_pixels_they_were_made_of() {
        let id = |hash: &str, modified| ContentId {
            bytes: 9,
            modified: Some(modified),
            sha256: Some(hash.to_owned()),
        };
        let mut doc = EditDoc::new(Path::new("/a.png"), id("one", 1));
        doc.versions.push(FileVersion {
            number: 2,
            path: AnyPath("/a v2.png".into()),
            content: id("two", 5),
            created_unix_ms: 0,
            edit: Some(brighter(0.5)),
        });
        doc.set_draft(&id("one", 1), Some(2), &brighter(0.1));
        assert_eq!((&doc.draft, doc.base), (&Some(brighter(0.1)), Some(2)));
        // Back at what was saved, nothing is unsaved.
        doc.set_draft(&id("one", 1), Some(2), &brighter(0.5));
        assert_eq!((&doc.draft, doc.base), (&None, Some(2)));
        let nothing = FileEdit::Picture(PictureEdit::default());
        doc.set_draft(&id("one", 1), None, &nothing);
        assert_eq!((&doc.draft, doc.base), (&None, None));
        // The original again is something else than the version.
        doc.set_draft(&id("one", 1), Some(2), &nothing);
        assert!(doc.draft.is_some());
        // Only touched.
        doc.set_draft(&id("one", 7), None, &brighter(0.1));
        assert!(doc.versions[0].edit.is_some());
        doc.set_draft(&id("other", 7), Some(2), &brighter(0.1));
        assert!(doc.versions[0].edit.is_none());
        assert_eq!(doc.draft, Some(brighter(0.1)));
        assert_eq!(doc.content, id("other", 7));
    }

    #[test]
    fn an_edit_of_a_film_is_read_as_it_was_written() {
        let edit = deck_recorder::takes::Edit {
            start_ms: 1500,
            end_ms: Some(4000),
            ..Default::default()
        };
        let content = ContentId {
            bytes: 9,
            modified: None,
            sha256: Some("one".to_owned()),
        };
        let mut doc = EditDoc::new(Path::new("/a.mkv"), content.clone());
        doc.set_draft(&content, None, &edit.clone().into());
        // A program that knows only pictures leaves it alone.
        assert_eq!(doc.draft.as_ref().map(FileEdit::schema), Some(2));
        let text = serde_json::to_string(&doc).unwrap();
        let read: EditDoc = serde_json::from_str(&text).unwrap();
        assert_eq!(read, doc);
        assert_eq!(read.draft, Some(FileEdit::Timed(edit)));
    }

    #[test]
    fn a_fill_is_only_read_by_who_knows_it() {
        use crate::edit::{Fill, Frame, Mark, Shape};
        // As it was written before there were fills.
        let old = r##"{ "shape": { "rectangle": { "center": [5.0, 5.0], "size": [4.0, 4.0] } },
            "color": "#ff0000", "width": 2.0 }"##;
        let mut mark: Mark = serde_json::from_str(old).unwrap();
        let frame = Frame {
            center: (5.0, 5.0),
            size: (4.0, 4.0),
            tilt: 0.0,
        };
        assert_eq!((&mark.shape, mark.fill), (&Shape::Rectangle(frame), None));
        assert!(!serde_json::to_string(&mark).unwrap().contains("fill"));
        let form = |mark: &Mark| {
            let edit = PictureEdit {
                marks: vec![mark.clone()],
                ..PictureEdit::default()
            };
            FileEdit::Picture(edit).schema()
        };
        assert_eq!(form(&mark), 2);
        mark.fill = Some(Fill {
            color: mark.color,
            opacity: 0.5,
        });
        assert_eq!(form(&mark), 3);
        let text = serde_json::to_string(&mark).unwrap();
        assert_eq!(serde_json::from_str::<Mark>(&text).unwrap(), mark);
    }
}
