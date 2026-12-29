//! The trash as freedesktop.org describes it: a folder with `files`, and with `info`, where a small text about each of
//! them says where it was.

use super::{Trash, TrashError, Trashed};
use deck_core::fs::{place_new, sync_folder};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};

/// The longest name of a file, in bytes. A longer one is cut, so that the note about it can have one, too.
const LONGEST: usize = 255;
/// The end of the names of the notes.
const NOTE: &str = ".trashinfo";
/// How many names are tried for one file.
const TRIES: u32 = 10_000;

type TopOf = Box<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>;

/// The trash of the user, and those of other drives.
pub struct FolderTrash {
    home: PathBuf,
    /// The folder at which the drive of this folder begins, if that is not the drive of the trash of the user.
    top_of: TopOf,
}

impl FolderTrash {
    /// `home` is the folder of the trash of the user, which need not be there.
    pub fn new(home: PathBuf) -> Self {
        let own = home.clone();
        Self::with_drives(home, move |folder| other_drive(&own, folder))
    }

    /// The same with an answer of its own to where the drive of a folder begins, for tests.
    pub fn with_drives(
        home: PathBuf,
        top_of: impl Fn(&Path) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        Self {
            home,
            top_of: Box::new(top_of),
        }
    }

    /// Has the file in the trash with `take`, which gets it and its place there.
    fn with(
        &self,
        file: &Path,
        take: impl Fn(&Path, &Path) -> io::Result<()>,
    ) -> Result<Trashed, TrashError> {
        // The folder without links, so that its drive is the one that counts. The file itself may be one.
        let name = file.file_name().ok_or(TrashError::Gone)?;
        let folder = match file.parent() {
            Some(folder) if !folder.as_os_str().is_empty() => folder,
            _ => Path::new("."),
        };
        let folder = fs::canonicalize(folder).map_err(gone)?;
        let file = folder.join(name);
        file.symlink_metadata().map_err(gone)?;
        let Some(top) = (self.top_of)(&folder) else {
            make_private(&self.home, true)?;
            return in_folder(&self.home, None, &file, name, take).map_err(TrashError::Io);
        };
        let mut problem = None;
        for trash in [shared(&top), own(&top)].into_iter().flatten() {
            match in_folder(&trash, Some(&top), &file, name, &take) {
                Ok(trashed) => return Ok(trashed),
                Err(error) => problem = Some(error),
            }
        }
        match problem {
            // Such as for a drive that cannot be written to at all.
            Some(error) if !cannot(&error) => Err(error.into()),
            _ => Err(TrashError::NoTrash),
        }
    }
}

impl Trash for FolderTrash {
    fn put(&self, file: &Path) -> Result<Trashed, TrashError> {
        self.with(file, place_new)
    }

    fn keep(&self, file: &Path) -> Result<Trashed, TrashError> {
        self.with(file, |file, place| {
            // The link in the trash keeps the content when another file gets the name.
            fs::hard_link(file, place).or_else(|_| copy(file, place))
        })
    }
}

fn gone(error: io::Error) -> TrashError {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => TrashError::Gone,
        _ => TrashError::Io(error),
    }
}

/// Whether this is how a drive refuses that has no trash, and will not have one.
fn cannot(error: &io::Error) -> bool {
    use io::ErrorKind::{CrossesDevices, PermissionDenied, ReadOnlyFilesystem, Unsupported};
    matches!(
        error.kind(),
        CrossesDevices | PermissionDenied | ReadOnlyFilesystem | Unsupported
    )
}

/// Where the drive of a folder begins, unless the trash of the user is on the same one.
fn other_drive(home: &Path, folder: &Path) -> Option<PathBuf> {
    let drive = |path: &Path| path.metadata().ok().map(|about| about.dev());
    // The folder may be made only later.
    let of_home = home.ancestors().find_map(drive);
    let of_file = drive(folder);
    if of_file.is_none() || of_file == of_home {
        return None;
    }
    let same = folder.ancestors().take_while(|it| drive(it) == of_file);
    same.last().map(Path::to_owned)
}

fn user() -> u32 {
    rustix::process::getuid().as_raw()
}

/// The trash that somebody set up for everybody on a drive, if it is as the specification wants it.
fn shared(top: &Path) -> Option<PathBuf> {
    const STICKY: u32 = 0o1000;
    let all = top.join(".Trash");
    let about = all.symlink_metadata().ok()?;
    if !about.is_dir() || about.mode() & STICKY == 0 {
        log::warn!(
            "the folder .Trash of a drive is not used, as it is a link or lacks the sticky bit"
        );
        return None;
    }
    let own = all.join(user().to_string());
    make_private(&own, false).ok()?;
    Some(own)
}

/// The trash of this user alone on a drive.
fn own(top: &Path) -> Option<PathBuf> {
    let own = top.join(format!(".Trash-{}", user()));
    make_private(&own, false).ok()?;
    Some(own)
}

/// Makes a folder that only the user can look into. One that is there has to be the user's own, or others could read
/// what is put there.
fn make_private(folder: &Path, with_parents: bool) -> io::Result<()> {
    if with_parents && let Some(parent) = folder.parent() {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        done => return done,
    }
    // The user may have made a link of the one at home.
    let about = if with_parents {
        folder.metadata()?
    } else {
        folder.symlink_metadata()?
    };
    match about.is_dir() && about.uid() == user() {
        true => Ok(()),
        false => Err(io::ErrorKind::PermissionDenied.into()),
    }
}

/// `top` is the folder from which the note names the file, and none where it names it from the root.
fn in_folder(
    trash: &Path,
    top: Option<&Path>,
    file: &Path,
    name: &OsStr,
    take: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<Trashed> {
    let (files, notes) = (trash.join("files"), trash.join("info"));
    make_private(&files, false)?;
    make_private(&notes, false)?;
    let from = top.and_then(|top| file.strip_prefix(top).ok());
    let text = note(from.unwrap_or(file));
    for number in 1..=TRIES {
        let name = name_in_trash(name, number);
        let mut note_name = name.clone();
        note_name.push(NOTE);
        let (place, note) = (files.join(&name), notes.join(&note_name));
        // The note comes first: whoever makes it has the name.
        let made = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&note);
        let mut made = match made {
            Ok(made) => made,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let taken = made
            .write_all(text.as_bytes())
            .and_then(|()| made.sync_all())
            // One without a note may have the name.
            .and_then(|()| take(file, &place));
        match taken {
            Ok(()) => {
                sync_folder(&files);
                sync_folder(&notes);
                return Ok(Trashed {
                    original: file.to_owned(),
                    file: place,
                    note: Some(note),
                });
            }
            Err(error) => {
                // It is about nothing.
                let _ = fs::remove_file(&note);
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// "photo.jpg", "photo.2.jpg" and so on, short enough for a note.
fn name_in_trash(name: &OsStr, number: u32) -> OsString {
    let whole = Path::new(name);
    let number = match number {
        1 => String::new(),
        number => format!(".{number}"),
    };
    let ending = whole.extension().map(|it| [b".", it.as_bytes()].concat());
    let room = LONGEST - NOTE.len() - number.len();
    // An ending that long is none.
    let ending = ending.filter(|ending| ending.len() < room / 2);
    let stem = match &ending {
        Some(_) => whole.file_stem().unwrap_or(name),
        None => name,
    };
    let ending = ending.unwrap_or_default();
    let stem = stem.as_bytes();
    let mut end = stem.len().min(room - ending.len());
    // Not within a letter.
    while end < stem.len() && end > 0 && stem[end] & 0xc0 == 0x80 {
        end -= 1;
    }
    OsString::from_vec([&stem[..end], number.as_bytes(), &ending].concat())
}

fn note(path: &Path) -> String {
    let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H:%M:%S");
    let mut from = String::new();
    for part in path.components() {
        match part {
            Component::RootDir => {}
            part => {
                if path.is_absolute() || !from.is_empty() {
                    from.push('/');
                }
                escape(part.as_os_str().as_bytes(), &mut from);
            }
        }
    }
    format!("[Trash Info]\nPath={from}\nDeletionDate={now}\n")
}

/// Writes bytes as they are in an address.
fn escape(bytes: &[u8], to: &mut String) {
    use std::fmt::Write as _;
    for byte in bytes {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                to.push(char::from(*byte));
            }
            // Writing to a text does not fail.
            byte => drop(write!(to, "%{byte:02X}")),
        }
    }
}

/// A copy with the times and rights of the file. Whatever has the name already stays.
fn copy(file: &Path, to: &Path) -> io::Result<()> {
    let mut from = File::open(file)?;
    let about: Metadata = from.metadata()?;
    let mut copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)?;
    let done = io::copy(&mut from, &mut copy).and_then(|length| {
        if length != about.len() {
            // Somebody writes to it right now.
            return Err(io::Error::other("the file changed while it was copied"));
        }
        copy.set_permissions(about.permissions())?;
        if let Ok(modified) = about.modified() {
            copy.set_modified(modified)?;
        }
        copy.sync_all()
    });
    if done.is_err() {
        // Half of a copy is of no use.
        let _ = fs::remove_file(to);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    struct Drive {
        root: tempfile::TempDir,
        trash: FolderTrash,
    }

    impl Drive {
        /// One drive for everything, or a second one, which is the folder "drive".
        fn new(is_other: bool) -> Self {
            let root = tempfile::tempdir().unwrap();
            let top = fs::canonicalize(root.path()).unwrap().join("drive");
            fs::create_dir_all(top.join("a folder")).unwrap();
            let home = root.path().join("home/Trash");
            let trash = FolderTrash::with_drives(home, move |folder| {
                (is_other && folder.starts_with(&top)).then(|| top.clone())
            });
            Self { root, trash }
        }

        fn at(&self, name: &str) -> PathBuf {
            let root = fs::canonicalize(self.root.path()).unwrap();
            root.join("drive").join(name)
        }

        fn file(&self, name: &str, text: &str) -> PathBuf {
            let file = self.at(name);
            fs::write(&file, text).unwrap();
            file
        }
    }

    fn read(file: &Path) -> String {
        fs::read_to_string(file).unwrap()
    }

    fn note_of(trashed: &Trashed) -> String {
        read(trashed.note.as_ref().unwrap())
    }

    #[test]
    fn it_goes_and_comes_back_with_its_note() {
        let drive = Drive::new(false);
        let file = drive.file("a folder/ö 100%.jpg", "one");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let trashed = drive.trash.put(&file).unwrap();
        assert!(!file.exists());
        let trash = drive.root.path().join("home/Trash");
        assert_eq!(trashed.file, trash.join("files/ö 100%.jpg"));
        assert_eq!(
            trashed.note.as_deref(),
            Some(&*trash.join("info/ö 100%.jpg.trashinfo"))
        );
        let note = note_of(&trashed);
        let lines: Vec<&str> = note.lines().collect();
        let folder = drive.at("a folder").display().to_string();
        let folder = folder.replace(' ', "%20");
        assert_eq!(lines[0], "[Trash Info]");
        assert_eq!(lines[1], format!("Path={folder}/%C3%B6%20100%25.jpg"));
        let date = lines[2].strip_prefix("DeletionDate=").unwrap();
        assert!(date.parse::<jiff::civil::DateTime>().is_ok() && date.len() == 19);
        for folder in ["", "files", "info"] {
            let mode = trash.join(folder).metadata().unwrap().mode();
            assert_eq!(mode & 0o777, 0o700, "{folder}");
        }
        trashed.restore().unwrap();
        assert_eq!(read(&file), "one");
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o640);
        assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 0);
        assert!(matches!(trashed.restore(), Err(TrashError::NotInTrash)));
        assert_eq!(read(&file), "one");
    }

    #[test]
    fn the_same_name_twice_is_two_files() {
        let drive = Drive::new(false);
        let first = drive.trash.put(&drive.file("a.jpg", "one")).unwrap();
        let second = drive.trash.put(&drive.file("a.jpg", "two")).unwrap();
        // Somebody left one without a note.
        let stray = drive.root.path().join("home/Trash/files/a.3.jpg");
        fs::write(&stray, "stray").unwrap();
        let third = drive.trash.put(&drive.file("a.jpg", "three")).unwrap();
        assert!(second.file.ends_with("a.2.jpg") && third.file.ends_with("a.4.jpg"));
        assert_eq!(read(&stray), "stray");
        second.restore().unwrap();
        assert_eq!(read(&drive.at("a.jpg")), "two");
        assert!(matches!(first.restore(), Err(TrashError::NameTaken)));
        assert_eq!(
            (read(&first.file), read(&drive.at("a.jpg"))),
            ("one".into(), "two".into())
        );
        assert!(note_of(&first).contains("a.jpg"));
        first.restore_over().unwrap();
        assert_eq!(read(&drive.at("a.jpg")), "one");
    }

    #[test]
    fn another_drive_has_a_trash_of_its_own() {
        let drive = Drive::new(true);
        let own = drive.at(&format!(".Trash-{}", user()));
        let file = drive.file("a folder/a b.jpg", "one");
        let trashed = drive.trash.put(&file).unwrap();
        assert_eq!(trashed.file, own.join("files/a b.jpg"));
        assert_eq!(own.metadata().unwrap().mode() & 0o777, 0o700);
        // From where the drive is, wherever that is the next time.
        assert!(note_of(&trashed).contains("\nPath=a%20folder/a%20b.jpg\n"));
        assert!(!drive.root.path().join("home").exists());
        trashed.restore().unwrap();
        assert_eq!(read(&file), "one");

        // One for all users, but only as the specification wants it.
        let shared = drive.at(".Trash");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(drive.trash.put(&file).unwrap().file.starts_with(&own));
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        let file = drive.file("b.jpg", "two");
        let place = drive.trash.put(&file).unwrap().file;
        assert_eq!(place, shared.join(user().to_string()).join("files/b.jpg"));
        fs::rename(&shared, drive.at("elsewhere")).unwrap();
        symlink(drive.at("elsewhere"), &shared).unwrap();
        let file = drive.file("c.jpg", "three");
        assert!(drive.trash.put(&file).unwrap().file.starts_with(&own));
    }

    #[test]
    fn without_a_trash_nothing_happens() {
        let drive = Drive::new(true);
        let file = drive.file("a.jpg", "one");
        // Somebody else could read what is put there.
        let elsewhere = drive.at("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, drive.at(&format!(".Trash-{}", user()))).unwrap();
        for trash in [&drive.trash as &dyn Trash, &super::super::NoTrash] {
            assert!(matches!(trash.put(&file), Err(TrashError::NoTrash)));
            assert!(matches!(trash.keep(&file), Err(TrashError::NoTrash)));
        }
        assert_eq!(read(&file), "one");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        let gone = drive.at("gone.jpg");
        assert!(matches!(drive.trash.put(&gone), Err(TrashError::Gone)));
        assert!(!drive.root.path().join("home").exists());
    }

    #[test]
    fn what_is_kept_is_there_twice() {
        let drive = Drive::new(false);
        let file = drive.file("a.jpg", "one");
        let trashed = drive.trash.keep(&file).unwrap();
        assert_eq!(
            (read(&file), read(&trashed.file)),
            ("one".into(), "one".into())
        );
        // Another file with the name does not change it.
        let new = drive.file("new", "two");
        fs::rename(&new, &file).unwrap();
        assert_eq!(read(&trashed.file), "one");
        trashed.restore_over().unwrap();
        assert_eq!(read(&file), "one");

        // Where there are no links.
        let to = drive.at("copy.jpg");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        copy(&file, &to).unwrap();
        let (a, b) = (file.metadata().unwrap(), to.metadata().unwrap());
        assert_eq!((read(&to).as_str(), b.mode()), ("one", a.mode()));
        assert_eq!(a.modified().unwrap(), b.modified().unwrap());
        assert!(copy(&new_text(&drive), &to).is_err());
        assert_eq!(read(&to), "one");
    }

    fn new_text(drive: &Drive) -> PathBuf {
        drive.file("other", "two")
    }

    #[test]
    fn a_link_goes_itself() {
        let drive = Drive::new(false);
        let file = drive.file("a.jpg", "one");
        let link = drive.at("link.jpg");
        symlink("a.jpg", &link).unwrap();
        let trashed = drive.trash.put(&link).unwrap();
        assert_eq!(read(&file), "one");
        assert!(link.symlink_metadata().is_err());
        trashed.restore().unwrap();
        assert_eq!(read(&link), "one");
    }

    #[test]
    fn long_names_leave_room_for_the_note() {
        let drive = Drive::new(false);
        let name = format!("{}.jpg", "ä".repeat(125));
        for number in 1..=2 {
            let trashed = drive.trash.put(&drive.file(&name, "one")).unwrap();
            let kept = trashed.file.file_name().unwrap();
            assert!(kept.len() <= LONGEST - NOTE.len(), "{number}");
            assert!(kept.to_str().unwrap().ends_with(".jpg"));
            assert_eq!(trashed.original, drive.at(&name));
        }
        let odd = name_in_trash(OsStr::from_bytes(b"\xff.\xfe"), 2);
        assert_eq!(odd.as_bytes(), b"\xff.2.\xfe");
        let odd = name_in_trash(OsStr::new(&format!("a.{}", "b".repeat(250))), 1);
        assert_eq!(odd.len(), LONGEST - NOTE.len());
    }

    #[test]
    fn the_drive_of_a_folder_is_found() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("not/there/yet");
        assert_eq!(other_drive(&home, root.path()), None);
        // Every Linux has this one, and nothing is written to it.
        let proc = Path::new("/proc/self/fd");
        if proc.is_dir() {
            assert_eq!(other_drive(&home, proc), Some("/proc".into()));
        }
    }
}
