//! The folder the media engine dumps into.
//!
//! Raw video is far too much for a disk, so the folder is in memory, and what was read is given
//! back by punching holes. The layout is that of the Discord Call Recorder,
//! `<base>/<pid>-<n>/media`, next to a file that is locked for as long as the process lives.
//!
//! The two plugins also put a folder away in the same way, so that each can go on with what the
//! other one left: `media` is renamed to `abandoned`, and a file takes its place, which keeps the
//! engine from making new files.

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

/// The thread of the Discord Call Recorder that empties its folder. It runs from the moment the
/// recorder is loaded until it has read the last of the folder.
const RECORDER_THREAD: &str = "cr-ingest";

/// Whether a thread of this process has this name.
fn has_thread(name: &str) -> bool {
    let threads = fs::read_dir("/proc/self/task").into_iter().flatten();
    threads.flatten().any(|thread| {
        fs::read_to_string(thread.path().join("comm")).is_ok_and(|n| n.trim_end() == name)
    })
}

/// Whether the Call Recorder is running in this process.
pub fn recorder_runs() -> bool {
    has_thread(RECORDER_THREAD)
}

/// A folder of ours.
#[derive(Debug, Clone)]
pub struct Spool {
    pub media: PathBuf,
    /// Why there cannot be raw video.
    pub no_video: Option<String>,
    /// Whether the Call Recorder is running. It uses our folder if it was turned on when the
    /// engine dumped into that already.
    pub recorder_runs: fn() -> bool,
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
                        recorder_runs,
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
            recorder_runs,
        })
    }

    /// The one the engine of this process already uses, if it is ours.
    pub fn current(home: &Path, media: &Path) -> Option<Self> {
        let ours = media.starts_with(in_memory()) || media.starts_with(on_disk(home));
        (ours && is_live(media)).then(|| Self {
            media: media.to_owned(),
            no_video: None,
            recorder_runs,
        })
    }

    /// Where the files are right now: the recorder puts the folder away when it is turned off.
    pub fn folder(&self) -> Option<PathBuf> {
        folder(&self.media)
    }

    /// Whether the recorder reads this folder and gives its memory back.
    pub fn is_shared(&self) -> bool {
        self.media.is_dir() && (self.recorder_runs)()
    }

    /// Nobody will give memory back any more, but the engine goes on. What it has open goes to
    /// `/dev/null` instead, and new connections find no folder.
    pub fn abandon(&self) {
        if self.media.is_dir() {
            // First, so that nothing new appears while the rest is done.
            let old = self.media.with_file_name(ABANDONED);
            let _ = fs::remove_dir_all(&old);
            if fs::rename(&self.media, old).is_err() {
                sink(&engine_files(&self.media));
                let _ = fs::remove_dir_all(&self.media);
            }
            let _ = File::create(&self.media);
        }
        let Some(folder) = self.folder() else {
            return;
        };
        sink(&engine_files(&folder));
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let _ = fs::remove_file(entry.path());
        }
    }

    /// Undoes [`Spool::abandon`], or the same by the recorder, for new connections. Whether there
    /// was something to undo.
    pub fn resume(&self) -> bool {
        let abandoned = self.media.is_file();
        if abandoned {
            let _ = fs::remove_file(&self.media);
            if fs::rename(self.media.with_file_name(ABANDONED), &self.media).is_err() {
                let _ = private_dir(&self.media);
            }
        }
        abandoned
    }

    /// Throws away the videos the engine is writing, for as long as they are open.
    pub fn drop_videos(&self) {
        let Some(folder) = self.folder() else {
            return;
        };
        let mut videos = engine_files(&folder);
        videos.retain(|file| file.path.extension().is_some_and(|e| e == "y4m"));
        sink(&videos);
        for video in videos {
            let _ = fs::remove_file(video.path);
        }
    }
}

const ABANDONED: &str = "abandoned";

/// Where the files of the folder `media` are, which may have been put away.
pub fn folder(media: &Path) -> Option<PathBuf> {
    if media.is_dir() {
        return Some(media.to_owned());
    }
    Some(media.with_file_name(ABANDONED)).filter(|old| old.is_dir())
}

/// Lets the engine write to `/dev/null` instead.
fn sink(files: &[EngineFile]) {
    let Ok(null) = File::options().write(true).open("/dev/null") else {
        return;
    };
    for file in files {
        // SAFETY: replaces a descriptor of the engine, which was one for a file in our folder a
        // moment ago. The engine only appends to it.
        unsafe { libc::dup3(null.as_raw_fd(), file.fd, libc::O_CLOEXEC) };
    }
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
    path: PathBuf,
}

/// What the engine has open below `dir`.
fn engine_files(dir: &Path) -> Vec<EngineFile> {
    let Ok(fds) = fs::read_dir("/proc/self/fd") else {
        return Vec::new();
    };
    let open = fds.flatten().filter_map(|entry| {
        let link = entry.path();
        let path = fs::read_link(&link).ok()?;
        if !path.starts_with(dir) {
            return None;
        }
        let fd: i32 = entry.file_name().to_str()?.parse().ok()?;
        // SAFETY: asks for the flags of whatever that descriptor is by now.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        let inode = fs::metadata(&link).ok()?.ino();
        (flags >= 0 && flags & OURS == 0).then_some(EngineFile { fd, inode, path })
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
pub mod tests {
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

    pub fn spool(dir: &Path) -> Spool {
        let media = dir.join("media");
        fs::create_dir(&media).unwrap();
        Spool {
            media,
            no_video: None,
            recorder_runs: || false,
        }
    }

    #[test]
    fn an_abandoned_spool_takes_nothing() {
        let dir = folder();
        let spool = spool(dir.path());
        let path = spool.media.join("stream-1-user-2-video-3.y4m");
        for by_recorder in [false, true] {
            let mut engine = File::create(&path).unwrap();
            let ours = open(&path, true).unwrap();
            assert_eq!(engine_files(&spool.media).len(), 1);
            if by_recorder {
                // It leaves the sound of open connections to whoever comes next.
                fs::rename(&spool.media, dir.path().join(ABANDONED)).unwrap();
                File::create(&spool.media).unwrap();
                assert_eq!(spool.folder().unwrap(), dir.path().join(ABANDONED));
            }
            spool.abandon();
            engine.write_all(&[1; 8192]).unwrap();
            assert_eq!(ours.metadata().unwrap().len(), 0);
            assert!(File::create(&path).is_err(), "no folder");
            // This is what the recorder looks for to go on with a folder.
            assert!(spool.media.is_file() && dir.path().join(ABANDONED).is_dir());
            assert!(spool.resume() && spool.media.is_dir());
            assert!(!spool.resume());
            assert_eq!(fs::read_dir(&spool.media).unwrap().count(), 0);
        }
    }

    #[test]
    fn only_videos_are_dropped() {
        let dir = folder();
        let spool = spool(dir.path());
        let names = ["voice-1-user-2.wav", "voice-1-user-2-video-3.y4m"];
        let [mut sound, mut video] =
            names.map(|name| File::create(spool.media.join(name)).unwrap());
        spool.drop_videos();
        for file in [&mut sound, &mut video] {
            file.write_all(&[1; 8192]).unwrap();
        }
        assert_eq!(sound.metadata().unwrap().len(), 8192);
        assert!(!spool.media.join(names[1]).exists());
        use std::os::unix::fs::FileTypeExt;
        assert!(video.metadata().unwrap().file_type().is_char_device());
    }

    #[test]
    fn threads_are_found_by_name() {
        assert!(!has_thread("rd-test-thread"));
        let (stop, wait) = std::sync::mpsc::channel::<()>();
        let (started, ready) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("rd-test-thread".into());
        let thread = thread.spawn(move || {
            started.send(()).unwrap();
            let _ = wait.recv();
        });
        ready.recv().unwrap();
        assert!(has_thread("rd-test-thread"));
        drop(stop);
        thread.unwrap().join().unwrap();
        assert!(RECORDER_THREAD.len() < 16, "longer names are cut");
    }
}
