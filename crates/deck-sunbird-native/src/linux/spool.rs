//! The folder the media engine dumps into.
//!
//! Raw video is far too much for a disk, so the folder is in memory, and what was read is given
//! back by punching holes. The layout is that of the Discord Call Recorder,
//! `<base>/<pid>-<n>/media`, next to a file that is locked for as long as the process lives.

use std::{
    collections::HashMap,
    ffi::CString,
    fs::{self, DirBuilder, File},
    io,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use super::files::{MediaName, OURS, open, punch};

/// Room in memory that raw video needs.
const MIN_TOTAL: u64 = 1 << 30;
const MIN_FREE: u64 = 512 << 20;
/// Sound that stays readable, ten seconds of it.
const KEEP_SOUND: u64 = 1 << 20;
/// Pictures that stay readable, at least two.
const KEEP_PICTURES: u64 = 32 << 20;
/// Memory is given back in steps.
const STEP: u64 = 256 << 10;

fn uid() -> u32 {
    // SAFETY: has no preconditions.
    unsafe { libc::geteuid() }
}

fn in_memory() -> PathBuf {
    PathBuf::from(format!("/dev/shm/rizzy-deck-{}", uid()))
}

fn on_disk(home: &Path) -> PathBuf {
    home.join("rizzy-deck").join("spool")
}

/// Whether `media` is in use by this process: a folder of an earlier one can be left over in the
/// environment after a restart.
pub fn is_live(media: &Path) -> bool {
    let Some(own) = media.parent() else {
        return false;
    };
    let name = own.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with(&format!("{}-", std::process::id()))
        && File::open(own.join("lock")).is_ok_and(|lock| !try_lock(&lock))
}

/// A folder of ours.
#[derive(Debug, Clone)]
pub struct Spool {
    pub media: PathBuf,
    /// Why there cannot be raw video.
    pub no_video: Option<String>,
}

impl Spool {
    /// Makes one for this process and removes those of dead ones.
    pub fn create(home: &Path) -> io::Result<Self> {
        Self::create_in(&in_memory(), &on_disk(home))
    }

    fn create_in(memory: &Path, disk: &Path) -> io::Result<Self> {
        let room = match memory.parent().map(room) {
            Some(Ok(())) => Ok(()),
            Some(Err(why)) => Err(why),
            None => Err("there is no shared memory".into()),
        };
        let problem = match room {
            Ok(()) => match claim(memory) {
                Ok(media) if can_punch(&media) => {
                    return Ok(Self {
                        media,
                        no_video: None,
                    });
                }
                Ok(_) => "memory cannot be given back".to_owned(),
                Err(e) => format!("{}: {e}", memory.display()),
            },
            Err(why) => why,
        };
        Ok(Self {
            media: claim(disk)?,
            no_video: Some(problem),
        })
    }

    /// The one the engine of this process already uses, if it is ours.
    pub fn current(home: &Path, media: &Path) -> Option<Self> {
        let ours = media.starts_with(in_memory()) || media.starts_with(on_disk(home));
        (ours && is_live(media)).then(|| Self {
            media: media.to_owned(),
            no_video: None,
        })
    }

    /// Nobody will give memory back any more, but the engine goes on. What it has open goes to
    /// `/dev/null` instead, and new connections find no folder.
    pub fn abandon(&self) {
        if let Ok(null) = File::options().write(true).open("/dev/null") {
            for file in engine_files(&self.media) {
                // SAFETY: replaces a descriptor of the engine, which was one for a file in our
                // folder a moment ago. The engine only appends to it.
                unsafe { libc::dup3(null.as_raw_fd(), file.fd, libc::O_CLOEXEC) };
            }
        }
        let _ = fs::remove_dir_all(&self.media);
        let _ = File::create(&self.media);
    }

    /// Undoes [`Spool::abandon`] for new connections. Whether it was abandoned.
    pub fn resume(&self) -> bool {
        let abandoned = self.media.is_file();
        if abandoned {
            let _ = fs::remove_file(&self.media);
            let _ = private_dir(&self.media);
        }
        abandoned
    }
}

/// Where the recorder moves its folder when it is unloaded.
pub fn abandoned_by_recorder(media: &Path) -> Option<PathBuf> {
    let old = media.with_file_name("abandoned");
    (!media.is_dir() && old.is_dir()).then_some(old)
}

fn room(path: &Path) -> Result<(), String> {
    let describe = |what: &str| format!("{} {what}", path.display());
    let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| describe("is no path"))?;
    // SAFETY: all zeros is a valid statfs, which the call fills in.
    let stat = unsafe {
        let mut stat: libc::statfs = std::mem::zeroed();
        if libc::statfs(name.as_ptr(), &raw mut stat) != 0 {
            return Err(describe("cannot be used"));
        }
        stat
    };
    if stat.f_type != libc::TMPFS_MAGIC {
        return Err(describe("is not in memory"));
    }
    let block = stat.f_bsize as u64;
    if stat.f_blocks * block < MIN_TOTAL || stat.f_bavail * block < MIN_FREE {
        return Err(describe("has too little room for video"));
    }
    Ok(())
}

fn can_punch(dir: &Path) -> bool {
    let path = dir.join("test.tmp");
    let blocks = fs::write(&path, [1; 64 << 10]).and_then(|()| {
        let file = open(&path, true)?;
        punch(&file, 0, 64 << 10);
        Ok(file.metadata()?.blocks())
    });
    let _ = fs::remove_file(&path);
    blocks.is_ok_and(|blocks| blocks == 0)
}

/// Makes `path` a folder only we can use. Something else in its place is removed only if it is
/// ours.
fn private_dir(path: &Path) -> io::Result<()> {
    for _ in 0..2 {
        match DirBuilder::new().mode(0o700).create(path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            result => return result,
        }
        let meta = fs::symlink_metadata(path)?;
        if meta.uid() != uid() {
            let why = "it belongs to another user";
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
        }
        if meta.is_dir() {
            if meta.mode() & 0o077 != 0 {
                fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            }
            return Ok(());
        }
        fs::remove_file(path)?;
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn try_lock(file: &File) -> bool {
    // SAFETY: an open descriptor.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

fn lock_file(path: &Path) -> io::Result<File> {
    File::options().create(true).append(true).open(path)
}

/// Makes `<base>/<pid>-<n>/media`.
fn claim(base: &Path) -> io::Result<PathBuf> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if let Some(parent) = base.parent() {
        fs::create_dir_all(parent)?;
    }
    private_dir(base)?;
    // Without this lock a folder that another Discord is just making would look like a leftover.
    let guard = lock_file(&base.join("lock"))?;
    let guarded = (0..50).any(|i| {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        try_lock(&guard)
    });
    if guarded {
        for entry in fs::read_dir(base)?.flatten() {
            let path = entry.path();
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && File::open(path.join("lock")).map_or(true, |lock| try_lock(&lock)) {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let own = base.join(format!("{}-{n}", std::process::id()));
    private_dir(&own)?;
    let lock = lock_file(&own.join("lock"))?;
    try_lock(&lock);
    // Held until the process ends, also when this library is unloaded.
    std::mem::forget(lock);
    let media = own.join("media");
    private_dir(&media)?;
    Ok(media)
}

struct EngineFile {
    fd: i32,
    inode: u64,
}

/// What the engine has open below `dir`.
fn engine_files(dir: &Path) -> Vec<EngineFile> {
    let Ok(fds) = fs::read_dir("/proc/self/fd") else {
        return Vec::new();
    };
    let open = fds.flatten().filter_map(|entry| {
        let link = entry.path();
        if !fs::read_link(&link).ok()?.starts_with(dir) {
            return None;
        }
        let fd: i32 = entry.file_name().to_str()?.parse().ok()?;
        // SAFETY: asks for the flags of whatever that descriptor is by now.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        let inode = fs::metadata(&link).ok()?.ino();
        (flags >= 0 && flags & OURS == 0).then_some(EngineFile { fd, inode })
    });
    open.collect()
}

/// Keeps a folder of ours small. Not needed for the recorder's, which does so itself.
#[derive(Debug, Default)]
pub struct Janitor {
    /// By inode, up to where memory was given back.
    punched: HashMap<u64, u64>,
}

impl Janitor {
    /// Gives back what is old and deletes what the engine has closed. Returns whether there are
    /// files.
    pub fn clean(&mut self, media: &Path) -> bool {
        let Ok(entries) = fs::read_dir(media) else {
            return false;
        };
        let open_files = engine_files(media);
        let mut left = HashMap::new();
        for entry in entries.flatten() {
            let (path, Ok(meta)) = (entry.path(), entry.metadata()) else {
                continue;
            };
            let age = meta.modified().ok().and_then(|t| t.elapsed().ok());
            let quiet = age.is_some_and(|age| age > Duration::from_secs(2));
            if quiet && !open_files.iter().any(|f| f.inode == meta.ino()) {
                let _ = fs::remove_file(&path);
                continue;
            }
            let name = entry.file_name();
            let sound = MediaName::parse(&name.to_string_lossy()).is_some_and(|n| !n.video);
            let keep = if sound { KEEP_SOUND } else { KEEP_PICTURES };
            // The first page has the header.
            let done = self.punched.get(&meta.ino()).copied().unwrap_or(4096);
            let to = meta.len().saturating_sub(keep);
            let done = if to >= done + STEP {
                open(&path, true).map_or(done, |file| punch(&file, done, to))
            } else {
                done
            };
            left.insert(meta.ino(), done);
        }
        self.punched = left;
        !self.punched.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{super::files::tests::folder, *};

    #[test]
    fn is_private_and_leaves_live_neighbours_alone() {
        let root = folder();
        let base = root.path().join("base");
        // A leftover of a crash and a live instance.
        fs::create_dir_all(base.join("1-0/media")).unwrap();
        fs::write(base.join("1-0/lock"), "").unwrap();
        fs::create_dir_all(base.join("2-0")).unwrap();
        let live = lock_file(&base.join("2-0/lock")).unwrap();
        assert!(try_lock(&live));
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();

        let disk = root.path().join("disk");
        let a = Spool::create_in(&base, &disk).unwrap();
        assert!(a.no_video.is_none(), "{a:?}");
        assert_eq!(fs::metadata(&base).unwrap().mode() & 0o777, 0o700);
        assert!(!base.join("1-0").exists() && base.join("2-0").exists());
        let b = Spool::create_in(&base, &disk).unwrap();
        assert!(a.media != b.media && is_live(&a.media) && is_live(&b.media));
        assert!(!is_live(&base.join("2-0/media")), "of another process");

        let c = Spool::create_in(Path::new("/proc/self/spool"), &disk).unwrap();
        assert!(c.no_video.is_some() && c.media.starts_with(&disk));
    }

    #[test]
    fn never_follows_a_link() {
        let root = folder();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "x").unwrap();
        let base = root.path().join("base");
        std::os::unix::fs::symlink(&target, &base).unwrap();
        Spool::create_in(&base, &root.path().join("disk")).unwrap();
        assert!(fs::symlink_metadata(&base).unwrap().is_dir());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
        assert!(private_dir(Path::new("/proc/1")).is_err());
    }

    #[test]
    fn memory_is_given_back() {
        let dir = folder();
        let path = dir.path().join("voice-1-user-2.wav");
        let mut engine = File::create(&path).unwrap();
        let mut janitor = Janitor::default();
        for _ in 0..40 {
            engine.write_all(&[1; 100_000]).unwrap();
            assert!(janitor.clean(dir.path()));
        }
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.len(), 4_000_000);
        let used = meta.blocks() * 512;
        assert!(
            (KEEP_SOUND..KEEP_SOUND + 2 * STEP).contains(&used),
            "{used}"
        );
        let bytes = fs::read(&path).unwrap();
        assert_eq!((bytes[0], bytes[2_000_000], bytes[3_999_999]), (1, 0, 1));
        // Closed files are deleted once they are quiet.
        let old = std::time::SystemTime::now() - Duration::from_secs(9);
        engine.set_modified(old).unwrap();
        assert!(janitor.clean(dir.path()), "still open");
        drop(engine);
        assert!(!janitor.clean(dir.path()));
        assert!(!path.exists());
    }

    #[test]
    fn an_abandoned_spool_takes_nothing() {
        let dir = folder();
        let spool = Spool {
            media: dir.path().join("media"),
            no_video: None,
        };
        fs::create_dir(&spool.media).unwrap();
        let path = spool.media.join("stream-1-user-2-video-3.y4m");
        let mut engine = File::create(&path).unwrap();
        let ours = open(&path, true).unwrap();
        assert_eq!(engine_files(&spool.media).len(), 1);
        spool.abandon();
        engine.write_all(&[1; 8192]).unwrap();
        assert_eq!(ours.metadata().unwrap().len(), 0);
        assert!(File::create(&path).is_err(), "no folder");
        assert!(spool.resume() && spool.media.is_dir());
        assert!(!spool.resume());
    }
}
