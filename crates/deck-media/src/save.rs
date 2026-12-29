//! Putting finished files into their places: as a version beside the original, or in place of a file.
//!
//! Every new file is written beside its place first and flushed to the disk, and only gets its name when it is whole.
//! So whenever the computer stops, the old file or the new one is there.

use crate::any_path::AnyPath;
use crate::doc::{ContentId, EditDoc, FileEdit, FileVersion, now_unix_ms};
use crate::names::{highest_version, version_path};
use crate::store::{EditStore, StoreError, real_path};
use crate::trash::{Trash, TrashError, Trashed};
use deck_core::fs::sync_folder;
use std::fs::{File, Permissions};
use std::io;
use std::path::{Path, PathBuf};
use tempfile::TempPath;

/// A finished file without a name, which is gone if nobody gives it one.
pub type NewFile = TempPath;

/// Why something was not saved. What was there is still there.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// Nothing can be written into the folder.
    #[error("this folder is read-only")]
    ReadOnlyFolder,
    /// Somebody else has changed the file that is to be replaced.
    #[error("the file was changed by another program")]
    Changed,
    /// The file that is to be replaced would be gone for good, and nobody has agreed to that.
    #[error("this drive has no trash")]
    NoTrash,
    /// The old file is in the trash, and neither got back nor was replaced.
    #[error("the old file is in the trash, and the new one was not saved: {0}")]
    OnlyInTrash(io::Error),
    /// Something else.
    #[error("{0}")]
    Io(#[from] io::Error),
}

impl From<TrashError> for SaveError {
    fn from(error: TrashError) -> Self {
        match error {
            TrashError::NoTrash => Self::NoTrash,
            TrashError::Io(error) => Self::Io(error),
            error => Self::Io(io::Error::other(error.to_string())),
        }
    }
}

fn read_only(error: io::Error) -> SaveError {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            SaveError::ReadOnlyFolder
        }
        _ => SaveError::Io(error),
    }
}

fn folder_of(file: &Path) -> &Path {
    match file.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    }
}

/// Writes a file beside `target` that has no name of its own yet, and is gone if nobody gives it one. `check` looks
/// whether it is what it should be.
pub fn write_beside(
    target: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    check: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<TempPath, SaveError> {
    let mut builder = tempfile::Builder::new();
    // Hidden, so that a viewer does not show it meanwhile.
    let file = builder
        .prefix(".rizzy-deck-")
        .suffix(".tmp")
        .tempfile_in(folder_of(target));
    // Its words would name the folder, which is nobody's business in a log.
    let without_path = |error: io::Error| read_only(error.kind().into());
    let mut file = file.map_err(without_path)?;
    write(file.as_file_mut())?;
    file.as_file().sync_all()?;
    let file = file.into_temp_path();
    check(&file)?;
    Ok(file)
}

/// An empty file beside `target` for somebody who writes files by their names, such as another program. It has this
/// ending, and is gone if nobody gives it a name.
pub fn empty_beside(target: &Path, ending: &str) -> Result<TempPath, SaveError> {
    let file = tempfile::Builder::new()
        .prefix(".rizzy-deck-")
        .suffix(&format!(".{ending}"))
        .tempfile_in(folder_of(target));
    let without_path = |error: io::Error| read_only(error.kind().into());
    Ok(file.map_err(without_path)?.into_temp_path())
}

/// Lets those read and write a new file who may do that with this one.
fn permit_as(new: &Path, like: &Path) -> io::Result<()> {
    let permissions: Permissions = like.metadata()?.permissions();
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt as _;
        // Not to run it as somebody else.
        Permissions::from_mode(permissions.mode() & 0o777)
    };
    std::fs::set_permissions(new, permissions)
}

/// A version that was saved.
#[derive(Debug)]
pub struct SavedVersion {
    /// Its number.
    pub number: u32,
    /// Where it is.
    pub file: PathBuf,
    /// What is known about the original now, or why that was not written. The file is there in any case.
    pub doc: Result<EditDoc, StoreError>,
}

/// Gives a finished file the name of the next version of `original`, which is a [real](real_path) path. No file that
/// is there is replaced, whoever made it. The draft becomes the edit of the version.
pub fn save_version(
    store: &EditStore,
    original: &Path,
    content: &ContentId,
    mut new: TempPath,
    ending: &str,
    edit: &FileEdit,
) -> Result<SavedVersion, SaveError> {
    permit_as(&new, original)?;
    // What is wrong with the document is said later. The number is only a wish until the file has its name.
    let known = store.get(original).ok().flatten();
    let known = known.map_or(EditDoc::FIRST, |doc| doc.next_version);
    let there = highest_version(original)?.map_or(0, |it| it + 1);
    let mut number = known.max(there).max(EditDoc::FIRST);
    let file = loop {
        let file = version_path(original, number, ending);
        match new.persist_noclobber(&file) {
            Ok(()) => break file,
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                new = error.path;
                number += 1;
            }
            Err(error) => return Err(read_only(error.error)),
        }
    };
    sync_folder(folder_of(&file));
    let version = ContentId::whole(&file).map(|content| FileVersion {
        number,
        path: AnyPath(file.clone()),
        content,
        created_unix_ms: now_unix_ms(),
        edit: Some(edit.clone()),
    });
    let doc = version.map_err(StoreError::File).and_then(|version| {
        store.update(original, |doc| {
            doc.count_from(content);
            // What was changed since then is a draft still, and goes on from the version.
            if doc.draft.as_ref() == Some(edit) {
                doc.draft = None;
            }
            doc.base = Some(number);
            doc.next_version = doc.next_version.max(number + 1);
            doc.versions.push(version);
        })
    });
    Ok(SavedVersion { number, file, doc })
}

/// Where replacing a file has got to, for tests that stop it there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Before the old file goes into the trash.
    Keep,
    /// Before the new file gets the name of the old one.
    Place,
}

/// Stops at a step, if it returns an error.
pub type Stop<'a> = &'a dyn Fn(Step) -> io::Result<()>;

/// How a file is to be replaced.
pub struct Replacing<'a> {
    /// The file. If it is a link, that stays one, and what it leads to is replaced.
    pub target: &'a Path,
    /// What it has to be like still, unless the user has agreed to replace anything.
    pub expected: Option<&'a ContentId>,
    /// Where the old file goes.
    pub trash: &'a dyn Trash,
    /// Whether the user has agreed that the old file is gone for good where there is no trash.
    pub may_lose: bool,
}

/// A file that was replaced, with the way back.
#[derive(Debug, Clone)]
pub struct Replaced {
    /// Where it is, without links.
    pub target: PathBuf,
    /// The old file, unless there was no trash for it.
    pub old: Option<Trashed>,
    /// What the new one is like.
    pub content: ContentId,
}

impl Replacing<'_> {
    /// Puts the new file there. After an error the old one is there, or in the trash, if the error says so.
    pub fn with(&self, new: TempPath) -> Result<Replaced, SaveError> {
        self.with_stops(new, &|_| Ok(()))
    }

    /// The same, but it ends at a step if `stop` says so.
    pub fn with_stops(&self, new: TempPath, stop: Stop<'_>) -> Result<Replaced, SaveError> {
        self.prepare(&new, stop)?.finish(new, stop)
    }

    /// The same as [`Self::with`], but if it is refused before anything has changed, the new file comes back with the
    /// error.
    pub fn with_or_keep(&self, new: TempPath) -> Result<Replaced, (SaveError, Option<TempPath>)> {
        let stop: Stop<'_> = &|_| Ok(());
        match self.prepare(&new, stop) {
            Ok(prepared) => prepared.finish(new, stop).map_err(|error| (error, None)),
            Err(error) => Err((error, Some(new))),
        }
    }

    /// Everything up to the point where the new file gets the name of the old one. If that is refused, the new file is
    /// still there, and the user can be asked.
    pub fn prepare(&self, new: &Path, stop: Stop<'_>) -> Result<Prepared, SaveError> {
        let target = std::fs::canonicalize(self.target)?;
        permit_as(new, &target)?;
        let content = ContentId::whole(new)?;
        // As late as possible, since writing took a while.
        if let Some(expected) = self.expected
            && !expected.is_still(&target)?
        {
            return Err(SaveError::Changed);
        }
        stop(Step::Keep)?;
        let old = match self.trash.keep(&target) {
            Ok(old) => Some(old),
            Err(TrashError::NoTrash) if self.may_lose => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Prepared {
            target,
            old,
            content,
        })
    }
}

/// A file whose old content is safe, or may go.
#[derive(Debug)]
pub struct Prepared {
    target: PathBuf,
    old: Option<Trashed>,
    content: ContentId,
}

impl Prepared {
    /// Gives the new file the name of the old one.
    pub fn finish(self, new: TempPath, stop: Stop<'_>) -> Result<Replaced, SaveError> {
        let Self {
            target,
            old,
            content,
        } = self;
        let placed = stop(Step::Place).and_then(|()| {
            let placed = new.persist(&target);
            placed.map_err(|error| error.error)
        });
        if let Err(error) = placed {
            let is_gone = target.symlink_metadata().is_err();
            if let (true, Some(old)) = (is_gone, &old)
                && let Err(why) = old.restore()
            {
                log::error!("the old file did not come back from the trash: {why}");
                return Err(SaveError::OnlyInTrash(error));
            }
            return Err(read_only(error));
        }
        sync_folder(folder_of(&target));
        Ok(Replaced {
            target,
            old,
            content,
        })
    }
}

impl Replaced {
    /// Brings the old file back. The new one is gone then, but if another program has [changed](SaveError::Changed)
    /// it, that needs `anyway`, and the changed one goes into the trash.
    pub fn undo(&self, trash: &dyn Trash, anyway: bool) -> Result<(), SaveError> {
        let old = self.old.as_ref().ok_or(TrashError::NotInTrash)?;
        let is_ours = match self.content.is_still(&self.target) {
            Ok(is_ours) => is_ours,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(old.restore()?);
            }
            Err(error) => return Err(error.into()),
        };
        if !is_ours {
            if !anyway {
                return Err(SaveError::Changed);
            }
            // Never without a look at the old one first.
            if old.file.symlink_metadata().is_err() {
                return Err(TrashError::NotInTrash.into());
            }
            trash.keep(&self.target)?;
        }
        Ok(old.restore_over()?)
    }
}

/// Puts a finished file where the user wants it, which may be read by those who may read `like`, or by the user
/// alone. If another file is there, it is replaced, and goes into the trash. `Ok(None)` if there was none.
pub fn save_elsewhere(
    new: TempPath,
    target: &Path,
    like: Option<&Path>,
    trash: &dyn Trash,
    may_lose: bool,
) -> Result<Option<Replaced>, SaveError> {
    save_elsewhere_or_keep(new, target, like, trash, may_lose).map_err(|(error, _)| error)
}

/// The same, but if it is refused before anything has changed, the new file comes back with the error. It may have taken
/// long to make, and the user may agree to something.
pub fn save_elsewhere_or_keep(
    new: TempPath,
    target: &Path,
    like: Option<&Path>,
    trash: &dyn Trash,
    may_lose: bool,
) -> Result<Option<Replaced>, (SaveError, Option<TempPath>)> {
    if target.symlink_metadata().is_ok() {
        let replacing = Replacing {
            target,
            expected: None,
            trash,
            may_lose,
        };
        return replacing.with_or_keep(new).map(Some);
    }
    let permitted = match like.map_or(Ok(()), |like| permit_as(&new, like)) {
        // Without the original the picture can still be saved, for the user alone.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    };
    if let Err(error) = permitted {
        return Err((error.into(), Some(new)));
    }
    // Another one may have come just now.
    match new.persist_noclobber(target) {
        Ok(()) => {}
        Err(error) => return Err((read_only(error.error), Some(error.path))),
    }
    sync_folder(folder_of(target));
    Ok(None)
}

/// Notes that the original or a version of it was replaced, and returns what was known before, for
/// [`unnote_replaced`].
pub fn note_replaced(
    store: &EditStore,
    original: &Path,
    version: Option<u32>,
    content: &ContentId,
    edit: &FileEdit,
) -> Result<EditDoc, StoreError> {
    let mut before = None;
    store.update(original, |doc| {
        before = Some(doc.clone());
        match version {
            None => doc.replaced(content.clone()),
            Some(number) => {
                let mut versions = doc.versions.iter_mut();
                if let Some(version) = versions.find(|it| it.number == number) {
                    version.content = content.clone();
                    version.edit = Some(edit.clone());
                }
                if doc.draft.as_ref() == Some(edit) {
                    doc.draft = None;
                }
            }
        }
    })?;
    // It was called, or the update would have failed.
    before.ok_or_else(|| StoreError::Kept(io::Error::other("nothing was noted")))
}

/// The old file is back, and so is what was known about it. Versions that were saved since then stay, but the pixels
/// that they were made of are gone.
pub fn unnote_replaced(store: &EditStore, before: &EditDoc) -> Result<EditDoc, StoreError> {
    let mut doc = before.clone();
    if let Some(now) = store.get(&before.path.0)? {
        doc.next_version = doc.next_version.max(now.next_version);
        for version in now.versions {
            if doc.version(version.number).is_none() {
                doc.versions.push(FileVersion {
                    edit: None,
                    ..version
                });
            }
        }
    }
    store.put(&doc)?;
    Ok(doc)
}

/// Whether both paths lead to one file.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    match (real_path(a), real_path(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Look, PictureEdit};
    use crate::trash::NoTrash;
    use std::cell::RefCell;
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A folder for a trash that moves files, as Windows and macOS do.
    struct Moves(PathBuf, AtomicU32);

    impl Trash for Moves {
        fn put(&self, file: &Path) -> Result<Trashed, TrashError> {
            let number = self.1.fetch_add(1, Ordering::Relaxed);
            let place = self.0.join(number.to_string());
            std::fs::create_dir_all(&self.0)?;
            std::fs::rename(file, &place)?;
            Ok(Trashed {
                original: file.to_owned(),
                file: place,
                note: None,
            })
        }
    }

    struct Desk {
        root: tempfile::TempDir,
        store: EditStore,
        moves: Moves,
    }

    fn desk() -> Desk {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("photos")).unwrap();
        Desk {
            store: EditStore::new(root.path().join("edits"), |_| panic!("nothing is damaged")),
            moves: Moves(root.path().join("bin"), AtomicU32::new(0)),
            root,
        }
    }

    impl Desk {
        fn at(&self, name: &str) -> PathBuf {
            real_path(&self.root.path().join("photos").join(name)).unwrap()
        }

        fn file(&self, name: &str, text: &str) -> PathBuf {
            let file = self.at(name);
            std::fs::write(&file, text).unwrap();
            file
        }

        fn written(&self, text: &str) -> TempPath {
            let target = self.at("photo.jpg");
            let write = |file: &mut File| file.write_all(text.as_bytes());
            write_beside(&target, write, |_| Ok(())).unwrap()
        }

        fn names(&self) -> Vec<String> {
            let files = self.root.path().join("photos").read_dir().unwrap();
            let mut names: Vec<_> = files
                .map(|file| file.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    fn read(file: &Path) -> String {
        std::fs::read_to_string(file).unwrap()
    }

    fn edit(brightness: f32) -> FileEdit {
        FileEdit::Picture(PictureEdit {
            look: Look {
                brightness,
                ..Look::default()
            },
            ..PictureEdit::default()
        })
    }

    #[cfg(unix)]
    fn mode(file: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        file.metadata().unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    fn set_mode(file: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(file, Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn versions_are_numbered_and_replace_nothing() {
        let desk = desk();
        let file = desk.file("photo.jpg", "one");
        let content = ContentId::whole(&file).unwrap();
        let save = |text: &str, edit: &FileEdit| {
            let new = desk.written(text);
            save_version(&desk.store, &file, &content, new, "jpg", edit).unwrap()
        };
        (desk.store)
            .update(&file, |doc| doc.draft = Some(edit(0.1)))
            .unwrap();
        let second = save("two", &edit(0.1));
        assert_eq!((second.number, &second.file), (2, &desk.at("photo v2.jpg")));
        let doc = second.doc.unwrap();
        assert_eq!((doc.draft, doc.base, doc.next_version), (None, Some(2), 3));
        // One of somebody else, and one that was deleted.
        desk.file("photo v3.png", "theirs");
        desk.file("photo v4.jpg", "theirs");
        let fifth = save("five", &edit(0.2));
        assert_eq!(fifth.number, 5);
        std::fs::remove_file(&fifth.file).unwrap();
        assert_eq!(save("six", &edit(0.3)).number, 6);
        for (name, text) in [
            ("photo.jpg", "one"),
            ("photo v2.jpg", "two"),
            ("photo v3.png", "theirs"),
            ("photo v4.jpg", "theirs"),
            ("photo v6.jpg", "six"),
        ] {
            assert_eq!(read(&desk.at(name)), text);
        }
        assert_eq!(desk.names().len(), 5);
        let doc = desk.store.get(&file).unwrap().unwrap();
        assert_eq!(doc.versions.len(), 3);
        // What was changed while it was saved is not lost.
        (desk.store)
            .update(&file, |doc| doc.draft = Some(edit(0.9)))
            .unwrap();
        let doc = save("seven", &edit(0.4)).doc.unwrap();
        assert_eq!((doc.draft, doc.base), (Some(edit(0.9)), Some(7)));
    }

    #[cfg(unix)]
    #[test]
    fn whoever_reads_the_original_reads_its_versions() {
        let desk = desk();
        let file = desk.file("photo.jpg", "one");
        let content = ContentId::whole(&file).unwrap();
        set_mode(&file, 0o4664);
        let new = desk.written("two");
        let saved = save_version(&desk.store, &file, &content, new, "jpg", &edit(0.1)).unwrap();
        assert_eq!(mode(&saved.file), 0o664);
        let new = desk.written("three");
        let replacing = Replacing {
            target: &file,
            expected: Some(&content),
            trash: &desk.moves,
            may_lose: false,
        };
        replacing.with(new).unwrap();
        assert_eq!(mode(&file), 0o664);
        // Root may write everywhere.
        let folder = desk.root.path().join("photos");
        set_mode(&folder, 0o555);
        let is_root = File::create(folder.join("probe")).is_ok();
        let written = write_beside(&file, |_| Ok(()), |_| Ok(()));
        assert!(is_root || matches!(written, Err(SaveError::ReadOnlyFolder)));
        set_mode(&folder, 0o755);
    }

    #[test]
    fn what_is_not_as_it_should_be_gets_no_name() {
        let desk = desk();
        let target = desk.file("photo.jpg", "one");
        let bad = |_: &Path| Err(io::Error::other("half of it"));
        assert!(write_beside(&target, |_| Ok(()), bad).is_err());
        let full = |_: &mut File| Err(io::ErrorKind::StorageFull.into());
        assert!(write_beside(&target, full, |_| Ok(())).is_err());
        assert_eq!(desk.names(), ["photo.jpg"]);
    }

    /// Every trash that a system can have.
    fn trashes(desk: &Desk) -> Vec<Box<dyn Trash>> {
        let moves = Moves(desk.root.path().join("bin"), AtomicU32::new(100));
        #[allow(unused_mut)]
        let mut all: Vec<Box<dyn Trash>> = vec![Box::new(moves)];
        #[cfg(all(unix, not(target_os = "macos")))]
        all.push(Box::new(crate::trash::FolderTrash::with_drives(
            desk.root.path().join("home/Trash"),
            |_| None,
        )));
        all
    }

    fn all_files(folder: &Path, found: &mut Vec<String>) {
        for file in folder.read_dir().unwrap() {
            let file = file.unwrap().path();
            match file.is_dir() {
                true => all_files(&file, found),
                false => found.push(read(&file)),
            }
        }
    }

    #[test]
    fn a_stop_after_each_step_leaves_the_old_file_or_the_new_one() {
        for index in 0..trashes(&desk()).len() {
            let desk = desk();
            let trash = &trashes(&desk)[index];
            let target = desk.file("photo.jpg", "old");
            let content = ContentId::whole(&target).unwrap();
            let replacing = Replacing {
                target: &target,
                expected: Some(&content),
                trash: &**trash,
                may_lose: false,
            };
            // What a computer without power would leave at each step.
            let seen = RefCell::new(Vec::new());
            let look = |step: Step| {
                let mut files = Vec::new();
                all_files(desk.root.path(), &mut files);
                assert!(files.iter().any(|text| text == "old"), "{step:?}");
                assert!(files.iter().any(|text| text == "new"), "{step:?}");
                let there = std::fs::read_to_string(&target).ok();
                seen.borrow_mut().push((step, there));
                Ok(())
            };
            for stopped in [Step::Keep, Step::Place] {
                let stop = |step: Step| match step == stopped {
                    true => Err(io::Error::other("stopped")),
                    false => Ok(()),
                };
                let new = desk.written("new");
                assert!(replacing.with_stops(new, &stop).is_err());
                assert_eq!(read(&target), "old", "{stopped:?}");
                assert_eq!(desk.names(), ["photo.jpg"], "nothing is left behind");
                assert!(content.is_still(&target).unwrap());
            }
            let replaced = replacing.with_stops(desk.written("new"), &look).unwrap();
            assert_eq!(read(&target), "new");
            assert_eq!(read(&replaced.old.as_ref().unwrap().file), "old");
            let seen = seen.into_inner();
            assert_eq!(seen[0], (Step::Keep, Some("old".into())));
            // On Linux there is never nothing with the name.
            let there = (index == 1).then(|| "old".to_owned());
            assert_eq!(seen[1], (Step::Place, there));
            assert!(replaced.content.is_still(&target).unwrap());

            replaced.undo(&**trash, false).unwrap();
            assert_eq!(read(&target), "old");
            assert!(replaced.undo(&**trash, true).is_err());
            assert_eq!(read(&target), "old");
        }
    }

    #[test]
    fn a_file_of_another_program_is_asked_about() {
        let desk = desk();
        let target = desk.file("photo.jpg", "old");
        let content = ContentId::whole(&target).unwrap();
        desk.file("photo.jpg", "theirs");
        let mut replacing = Replacing {
            target: &target,
            expected: Some(&content),
            trash: &desk.moves,
            may_lose: false,
        };
        let refused = replacing.with(desk.written("new"));
        assert!(matches!(refused, Err(SaveError::Changed)));
        assert_eq!(read(&target), "theirs");
        replacing.expected = None;
        let replaced = replacing.with(desk.written("new")).unwrap();
        assert_eq!(read(&replaced.old.as_ref().unwrap().file), "theirs");
        // And again before the way back.
        desk.file("photo.jpg", "newer");
        let refused = replaced.undo(&desk.moves, false);
        assert!(matches!(refused, Err(SaveError::Changed)));
        assert_eq!(read(&target), "newer");
        replaced.undo(&desk.moves, true).unwrap();
        assert_eq!(read(&target), "theirs");
        let mut files = Vec::new();
        all_files(desk.root.path(), &mut files);
        assert!(files.contains(&"newer".to_owned()), "it is in the trash");
    }

    #[test]
    fn without_a_trash_it_needs_a_word_of_the_user() {
        let desk = desk();
        let target = desk.file("photo.jpg", "old");
        let mut replacing = Replacing {
            target: &target,
            expected: None,
            trash: &NoTrash,
            may_lose: false,
        };
        let refused = replacing.with(desk.written("new"));
        assert!(matches!(refused, Err(SaveError::NoTrash)));
        assert_eq!((read(&target), desk.names().len()), ("old".into(), 1));
        replacing.may_lose = true;
        let replaced = replacing.with(desk.written("new")).unwrap();
        assert_eq!(read(&target), "new");
        assert!(replaced.undo(&NoTrash, true).is_err());
        assert_eq!(read(&target), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link() {
        let desk = desk();
        let target = desk.file("photo.jpg", "old");
        let link = desk.root.path().join("photos/link.jpg");
        std::os::unix::fs::symlink("photo.jpg", &link).unwrap();
        assert!(is_same_file(&link, &target));
        let replacing = Replacing {
            target: &link,
            expected: None,
            trash: &desk.moves,
            may_lose: false,
        };
        let replaced = replacing.with(desk.written("new")).unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!((read(&target), &replaced.target), ("new".into(), &target));
    }

    #[test]
    fn a_second_save_does_not_apply_the_changes_twice() {
        let desk = desk();
        let file = desk.file("photo.jpg", "old");
        let content = ContentId::whole(&file).unwrap();
        let new = desk.written("two");
        save_version(&desk.store, &file, &content, new, "jpg", &edit(0.1)).unwrap();
        (desk.store)
            .update(&file, |doc| doc.draft = Some(edit(0.2)))
            .unwrap();
        let replacing = Replacing {
            target: &file,
            expected: Some(&content),
            trash: &desk.moves,
            may_lose: false,
        };
        let replaced = replacing.with(desk.written("new")).unwrap();
        // Without this, as after a crash, the changes are not for the file that is there.
        let doc = desk.store.get(&file).unwrap().unwrap();
        assert!(!doc.content.is_still(&file).unwrap());
        let before =
            note_replaced(&desk.store, &file, None, &replaced.content, &edit(0.2)).unwrap();
        let doc = desk.store.get(&file).unwrap().unwrap();
        assert_eq!((&doc.draft, &doc.versions[0].edit), (&None, &None));
        assert!(doc.content.is_still(&file).unwrap());
        // One more, and then all the way back.
        let new = desk.written("three");
        save_version(&desk.store, &file, &doc.content, new, "jpg", &edit(0.3)).unwrap();
        replaced.undo(&desk.moves, false).unwrap();
        let doc = unnote_replaced(&desk.store, &before).unwrap();
        assert_eq!(doc.draft, Some(edit(0.2)));
        assert_eq!(doc.versions[0].edit, Some(edit(0.1)));
        assert_eq!((doc.versions[1].number, &doc.versions[1].edit), (3, &None));
        assert_eq!(doc.next_version, 4);
        assert!(doc.content.is_still(&file).unwrap());

        // A version in place of itself leaves the original alone.
        let second = desk.at("photo v2.jpg");
        let replacing = Replacing {
            target: &second,
            expected: None,
            ..replacing
        };
        let replaced = replacing.with(desk.written("better")).unwrap();
        note_replaced(&desk.store, &file, Some(2), &replaced.content, &edit(0.2)).unwrap();
        let (doc, _) = desk.store.owner_of(&second).unwrap().unwrap();
        assert_eq!((doc.draft, &doc.versions[0].edit), (None, &Some(edit(0.2))));
        assert_eq!(read(&file), "old");
    }

    #[test]
    fn a_file_that_is_in_the_way_goes_into_the_trash() {
        let desk = desk();
        let at = |name: &str| desk.root.path().join("photos").join(name);
        std::fs::write(at("a.png"), "photo").unwrap();
        let save = |trash: &dyn Trash, words: &str, may_lose| {
            let write = |file: &mut File| file.write_all(words.as_bytes());
            let new = write_beside(&at("b.png"), write, |_| Ok(())).unwrap();
            save_elsewhere(new, &at("b.png"), Some(&at("a.png")), trash, may_lose)
        };
        let read = || std::fs::read_to_string(at("b.png")).unwrap();
        assert!(save(&desk.moves, "one", false).unwrap().is_none());
        assert_eq!(read(), "one");
        let replaced = save(&desk.moves, "two", false).unwrap().unwrap();
        assert_eq!(read(), "two");
        replaced.undo(&desk.moves, false).unwrap();
        assert_eq!(read(), "one");
        let refused = save(&NoTrash, "three", false);
        assert!(matches!(refused, Err(SaveError::NoTrash)));
        assert_eq!(read(), "one");
        assert!(
            save(&NoTrash, "three", true)
                .unwrap()
                .unwrap()
                .old
                .is_none()
        );
        assert_eq!(read(), "three");
        // The original need not be there any more.
        std::fs::remove_file(at("a.png")).unwrap();
        std::fs::remove_file(at("b.png")).unwrap();
        assert!(save(&desk.moves, "four", false).unwrap().is_none());
        assert_eq!(read(), "four");
        assert_eq!(
            at("").read_dir().unwrap().count(),
            1,
            "nothing is left over"
        );
    }

    #[test]
    fn what_took_long_to_make_comes_back_when_it_is_refused() {
        let desk = desk();
        let file = desk.file("film.mkv", "old");
        let made = |text: &str| {
            let new = empty_beside(&file, "mkv").unwrap();
            assert_eq!(new.extension(), Some("mkv".as_ref()));
            std::fs::write(&new, text).unwrap();
            new
        };
        // There is no trash, and the user has not agreed to lose the old one.
        let refused = save_elsewhere_or_keep(made("new"), &file, None, &NoTrash, false);
        let (error, new) = refused.unwrap_err();
        assert!(matches!(error, SaveError::NoTrash), "{error}");
        assert_eq!(read(&file), "old");
        let new = new.expect("the new one comes back");
        assert_eq!(read(&new), "new");
        save_elsewhere_or_keep(new, &file, None, &NoTrash, true).unwrap();
        assert_eq!(read(&file), "new");
        let other = desk.at("other.mkv");
        save_elsewhere_or_keep(made("two"), &other, Some(&file), &NoTrash, false).unwrap();
        drop(made("given up"));
        assert_eq!(desk.names(), ["film.mkv", "other.mkv"]);
    }
}
