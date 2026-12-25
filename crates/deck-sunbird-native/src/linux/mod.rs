//! The media tap for Discord Phoenix on Linux.
//!
//! Discord's media engine can dump every voice and video it decodes into files, a debugging
//! feature that takes several hooks to turn on in release builds. The Discord Call Recorder lives
//! on that dump, and Sunbird allows only one hook per function. So there are two ways to get at
//! the media, chosen when Discord starts:
//!
//! - **Shared.** The recorder is installed and has turned the dump on: Sunbird starts plugins in
//!   the order of their file names, and `call-recorder` comes before `rizzy-deck-passthrough`.
//!   Then nothing is hooked here. The files in the recorder's folder are followed strictly
//!   read-only, with descriptors the recorder recognizes as not the engine's. It gives back
//!   memory it has read itself, which may be a moment before it was read here; that is noticed,
//!   and at worst costs a picture or a fraction of a millisecond of sound. Whether the recorder
//!   managed to turn the dump on is only known once there are files, so nothing is promised
//!   before that, see [`shared_status`].
//! - **Own.** Without the recorder the same is done here, with a folder of our own, see
//!   [`hooks`] and [`spool`]. The engine then writes pictures only while rizzy-deck wants them,
//!   and their memory is given back as soon as they were read. Sound, 96 kB/s per person, is
//!   always written and given back every few seconds.
//!
//! A recorder that is turned on later finds our folder and uses it. While it runs, the folder is
//! treated as if it were the recorder's: it gets every picture, nothing is given back here, and
//! the folder stays when this plugin goes. When the recorder goes, the folder is taken back.
//!
//! In both cases a file is only read while rizzy-deck is connected. The engine starts dumping
//! only when Discord starts, so a change between the two ways takes a restart, and so does the
//! first installation without the recorder.
//!
//! A thread follows the files. The kernel wakes it when one has grown ([inotify]), it copies
//! what is new into the ring buffer, and sleeps again.
//!
//! [inotify]: https://man7.org/linux/man-pages/man7/inotify.7.html

mod files;
mod hooks;
mod mic;
mod scan;
mod sound;
mod spool;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::{CString, OsString},
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use deck_sunbird::{
    clock,
    protocol::{SourceType, StreamKey, TapState, TapStatus, source_id},
    ring::Format,
};
use files::{MediaName, Wav, Y4m};
use hooks::Untouched;
use mic::Mic;
use sound::{Speech, peak};
use spool::{Janitor, Spool};

use crate::{
    abi::Api,
    call::{CallState, Health, Received},
    config::Config,
    engine::Core,
};

/// Between looks at the folder, the state of the engine and the end of speaking.
const TICK: Duration = Duration::from_millis(100);
/// Pause after a wake-up while media is wanted: lets the engine finish what it writes at once.
const BREATH: Duration = Duration::from_millis(1);
/// The same while only speaking is watched.
const LONG_BREATH: Duration = Duration::from_millis(40);
const RESCAN: Duration = Duration::from_secs(1);
const CLEAN: Duration = Duration::from_secs(2);
/// Between cleanings while rizzy-deck is not connected, with and without files.
const IDLE_CLEAN: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(30);
/// Between looks for videos the engine writes although nothing holds it back.
const DROP_VIDEOS: Duration = Duration::from_millis(250);
/// How long a call with other people may go on without a file until something must be wrong. The
/// engine makes one for everybody it gets a connection to, also for those who are silent.
const NO_FILES: Duration = Duration::from_secs(10);
/// How long the pictures of a stream may take after its sound.
const NO_PICTURES: Duration = Duration::from_secs(5);

/// Why the dump could not be turned on when Discord started.
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);
/// Why it was turned on without video.
static NO_VIDEO: Mutex<Option<String>> = Mutex::new(None);

fn set(slot: &Mutex<Option<String>>, value: Option<String>) {
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = value;
}

fn get(slot: &Mutex<Option<String>>) -> Option<String> {
    slot.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// What the engine of this process was told when it started, by the recorder or by us.
#[derive(Debug, Clone, Default)]
struct Dump {
    /// The folder to dump into, if it is one of this process.
    dir: Option<PathBuf>,
    video: bool,
}

impl Dump {
    fn of_this_process() -> Self {
        let var = std::env::var_os;
        Self::new(var(hooks::DUMP_DIR), var(hooks::DUMP_VIDEO))
    }

    fn new(dir: Option<OsString>, video: Option<OsString>) -> Self {
        Self {
            dir: dir.map(PathBuf::from).filter(|dir| spool::is_live(dir)),
            video: video.is_some(),
        }
    }
}

/// Before Discord starts: turns the dump on, unless the recorder has.
pub fn early(api: Api, home: &Path, config: &Config) {
    if let Some(dir) = Dump::of_this_process().dir {
        log::info!("sharing the media spool in {}", dir.display());
        return;
    }
    let spool = match Spool::create(home) {
        Ok(spool) => spool,
        Err(e) => {
            log::warn!("no folder for media: {e}");
            return set(&PROBLEM, Some(format!("there is no folder for media: {e}")));
        }
    };
    let video = spool.no_video.is_none() && (config.streams || config.cameras);
    // SAFETY: Discord has not started, so there is no other thread.
    unsafe { hooks::set_variables(Some(&spool.media), video) };
    match hooks::arm(&api, video) {
        Ok(armed) => set(&NO_VIDEO, spool.no_video.or(armed.no_video)),
        Err(e) => {
            log::warn!("media cannot be read: {e}");
            // SAFETY: as above.
            unsafe { hooks::set_variables(None, false) };
            spool.abandon();
            set(&PROBLEM, Some(e));
        }
    }
}

/// Sunbird is about to undo the hooks.
pub fn unloaded() {
    hooks::released();
}

/// Where the media comes from.
enum Origin {
    Own(Own),
    Shared(Shared),
    /// Nowhere, and why.
    Nowhere(TapStatus),
}

/// A folder of ours.
struct Own {
    spool: Spool,
    /// The engine writes videos if nothing holds it back.
    video: bool,
    /// Why there are no pictures.
    no_video: Option<String>,
    /// What was open before the folder was taken into use again goes to `/dev/null`.
    resumed: bool,
}

/// The recorder's folder.
struct Shared {
    dir: PathBuf,
    /// The recorder asked the engine for video.
    video: bool,
    untouched: Untouched,
}

fn status(state: TapState, message: impl Into<String>) -> TapStatus {
    TapStatus {
        state,
        message: message.into(),
    }
}

fn origin(home: &Path, dump: Dump, untouched: impl FnOnce() -> Untouched) -> Origin {
    let Some(dir) = dump.dir else {
        return Origin::Nowhere(match get(&PROBLEM) {
            Some(problem) => status(
                TapState::Unsupported,
                format!("Sound and pictures cannot be read: {problem}."),
            ),
            None => status(
                TapState::NeedsRestart,
                "Restart Discord to pass sound and pictures through.",
            ),
        });
    };
    if let Some(spool) = Spool::current(home, &dir) {
        let off = || "video was off when Discord started. Restart Discord for video".to_owned();
        let no_video = get(&NO_VIDEO).or_else(|| (!dump.video).then(off));
        return Origin::Own(Own {
            resumed: spool.resume(),
            spool,
            video: no_video.is_none(),
            no_video,
        });
    }
    Origin::Shared(Shared {
        dir,
        video: dump.video,
        untouched: untouched(),
    })
}

/// What has come of the engine's dump so far.
#[derive(Debug, Clone, Copy, Default)]
struct Seen {
    /// A file with sound or pictures that can be read.
    media: bool,
    pictures: bool,
    /// There should have been a file for a while.
    late: bool,
    /// The same for pictures of a stream.
    pictures_late: bool,
}

/// The variables the recorder sets say that it ran, not that its hooks work. So only what is
/// there counts, and a function that should be hooked and is not.
fn shared_status(shared: &Shared, seen: Seen) -> TapStatus {
    if seen.pictures {
        return status(TapState::Ready, "");
    }
    if seen.media {
        return if !shared.video {
            status(
                TapState::AudioOnly,
                "Only sound: the Call Recorder was not set to record video when Discord started. \
                 Turn that on and restart Discord.",
            )
        } else if shared.untouched.new_video {
            status(
                TapState::AudioOnly,
                "Only sound: the Call Recorder cannot read video in this version of Discord. See \
                 whether there is a newer Call Recorder.",
            )
        } else if seen.pictures_late {
            status(
                TapState::AudioOnly,
                "Only sound: no pictures come from the Call Recorder. Close the stream and open \
                 it again; if that does not help, see whether there is a newer Call Recorder.",
            )
        } else {
            status(TapState::Ready, "")
        };
    }
    if shared.untouched.setter {
        return status(
            TapState::Unsupported,
            "The Call Recorder, which this plugin gets sound and pictures through, does not work \
             with this version of Discord. See whether there is a newer Call Recorder, or turn it \
             off and restart Discord.",
        );
    }
    if seen.late {
        return status(
            TapState::Unsupported,
            "Nothing of this call comes from the Call Recorder, which this plugin gets sound and \
             pictures through. See whether the Call Recorder itself records, or turn it off and \
             restart Discord.",
        );
    }
    status(
        TapState::Starting,
        "Sound and pictures come through the Call Recorder. Whether that works shows in the next \
         call with somebody else.",
    )
}

/// The running tap.
pub struct Tap {
    core: Arc<Core>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub fn start(api: Api, home: &Path, core: Arc<Core>) -> io::Result<Tap> {
    let origin = origin(home, Dump::of_this_process(), hooks::untouched);
    let stop = Arc::new(AtomicBool::new(false));
    let mut follower = Follower::new(api, core.clone(), stop.clone(), origin);
    follower.tell();
    let thread = std::thread::Builder::new()
        .name("rizzy-deck-tap".into())
        .spawn(move || follower.run())?;
    Ok(Tap { core, stop, thread })
}

impl Tap {
    pub fn stop(self) {
        self.stop.store(true, Ordering::Release);
        self.core.waker.wake();
        let _ = self.thread.join();
    }
}

/// Wakes when a file in a folder was written to, made or removed.
struct Watch {
    file: File,
    folder: PathBuf,
}

/// Longer than any event with its name.
const EVENT_ROOM: usize = 16 << 10;

impl Watch {
    fn new(folder: &Path) -> io::Result<Self> {
        // SAFETY: the new descriptor is checked before it is owned.
        let file = unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_fd(fd)
        };
        let name = CString::new(folder.as_os_str().as_bytes())?;
        let events = libc::IN_MODIFY
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_MOVE_SELF
            | libc::IN_ONLYDIR;
        // SAFETY: an open inotify descriptor and a valid path.
        if unsafe { libc::inotify_add_watch(file.as_raw_fd(), name.as_ptr(), events) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            file,
            folder: folder.to_owned(),
        })
    }

    /// Takes what happened. Whether there may be other files than before.
    fn drain(&mut self) -> bool {
        let mut other_files = false;
        let mut buffer = [0; EVENT_ROOM];
        while let Ok(len @ 1..) = self.file.read(&mut buffer) {
            let mut events = &buffer[..len];
            // wd: i32, mask: u32, cookie: u32, len: u32, and `len` bytes of name.
            while let Some((head, rest)) = events.split_first_chunk::<16>() {
                let number = |at: usize| u32::from_ne_bytes([0, 1, 2, 3].map(|i| head[at + i]));
                other_files |= number(4) != libc::IN_MODIFY;
                events = rest.get(number(12) as usize..).unwrap_or_default();
            }
        }
        other_files
    }
}

/// A dumped file that is followed.
struct Followed {
    inode: u64,
    name: MediaName,
    media: Media,
}

enum Media {
    /// The header is not there yet.
    New,
    Sound {
        wav: Wav,
        /// Anything but silence was heard, ever.
        audible: bool,
    },
    Pictures(Y4m),
    /// Not what it should be.
    Other,
}

struct Follower {
    api: Api,
    core: Arc<Core>,
    stop: Arc<AtomicBool>,
    origin: Origin,
    janitor: Janitor,
    cleaned: Instant,
    watch: Option<Watch>,
    files: HashMap<PathBuf, Followed>,
    scanned: Instant,
    speech: BTreeMap<String, Speech>,
    mic: Option<Mic>,
    config: Config,
    call: CallState,
    wanted: BTreeSet<StreamKey>,
    /// Whose stream a connection carries.
    owners: HashMap<String, String>,
    /// Whether the hooks for video were tried again after a reload.
    rearmed: bool,
    started: Instant,
    /// Whether a call state ever came.
    told: bool,
    /// The recorder is running and uses our folder.
    recorder: bool,
    dropped_videos: Instant,
    seen: Seen,
    /// Since when there has been a call with somebody else and no file.
    no_files: Option<Instant>,
    /// Since when a stream has had sound and no pictures, by user.
    no_pictures: HashMap<String, Instant>,
    /// [`NO_FILES`] and [`NO_PICTURES`].
    patience: (Duration, Duration),
}

impl Follower {
    fn new(api: Api, core: Arc<Core>, stop: Arc<AtomicBool>, origin: Origin) -> Self {
        let now = Instant::now();
        Self {
            api,
            core,
            stop,
            origin,
            janitor: Janitor::default(),
            cleaned: now,
            watch: None,
            files: HashMap::new(),
            scanned: now,
            speech: BTreeMap::new(),
            mic: None,
            config: Config::default(),
            call: CallState::default(),
            wanted: BTreeSet::new(),
            owners: HashMap::new(),
            rearmed: false,
            started: now,
            told: false,
            recorder: false,
            dropped_videos: now,
            seen: Seen::default(),
            no_files: None,
            no_pictures: HashMap::new(),
            patience: (NO_FILES, NO_PICTURES),
        }
    }

    fn run(&mut self) {
        while !self.stop.load(Ordering::Acquire) {
            self.update();
            if self.core.server.is_connected() {
                self.follow();
            } else {
                self.idle();
            }
        }
        self.rest();
        self.look_for_recorder();
        if let Origin::Own(own) = &self.origin {
            // Without the hooks, which may go next, the engine stays the way it was told last.
            hooks::decode_into_memory(self.recorder);
            // The engine looks at this many times a second.
            std::thread::sleep(Duration::from_millis(50));
            if self.recorder {
                log::info!("leaving the media spool to the Call Recorder");
            } else {
                own.spool.abandon();
            }
        }
    }

    /// Takes over what the app and the user want.
    fn update(&mut self) {
        self.config = self.core.config();
        self.call = self.core.call();
        self.wanted = self.core.server.wanted();
        self.told |= self.call != CallState::default();
        self.look_for_recorder();
        let connected = self.core.server.is_connected();
        let in_call = self.told && self.call.call.is_some();
        if let Origin::Own(own) = &mut self.origin {
            own.resumed &= in_call || !self.told;
            hooks::decode_into_memory(
                self.recorder
                    || (connected || self.config.keep_video_ready)
                        && (self.config.streams || self.config.cameras),
            );
            let wanted = self.wanted.iter().filter_map(|key| {
                let (user, kind) = deck_sunbird::protocol::parse_source_id(&key.source)?;
                let video = *key == StreamKey::video(&*key.source) && self.allows(kind);
                video.then(|| (kind == SourceType::Stream, user.to_owned()))
            });
            hooks::want_video(wanted.collect());
            self.rearm();
        }
        self.update_mic();
        self.tell();
    }

    /// Finds out whether the recorder came or went, and takes our folder back in that case.
    fn look_for_recorder(&mut self) {
        let Origin::Own(own) = &mut self.origin else {
            return;
        };
        let here = own.spool.is_shared();
        if here != self.recorder {
            self.recorder = here;
            log::info!("the Call Recorder uses this folder: {here}");
        }
        hooks::write_all(here);
        // It leaves its folder first and then reads the rest of it.
        if !here && own.spool.media.is_file() && !(own.spool.recorder_runs)() {
            own.resumed |= own.spool.resume();
        }
    }

    /// The engine writes every picture and nothing stops it: after a reload the hooks are gone.
    fn is_unleashed(&self) -> bool {
        matches!(&self.origin, Origin::Own(own) if own.video)
            && !self.recorder
            && !hooks::video_armed()
    }

    /// The state of the tap for the user and the app.
    fn tell(&self) {
        let gone = "The folder Discord's media goes through is gone. Restart Discord.";
        self.core.set_tap(match &self.origin {
            Origin::Nowhere(status) => status.clone(),
            Origin::Shared(shared) if !shared.dir.is_dir() => status(
                TapState::NeedsRestart,
                match spool::folder(&shared.dir) {
                    Some(_) => {
                        "The Call Recorder was turned off, and Discord's media went through it. \
                         Restart Discord."
                    }
                    None => gone,
                },
            ),
            Origin::Shared(shared) => shared_status(shared, self.seen),
            Origin::Own(own) => {
                let again = if own.resumed {
                    "What was open in Discord before this plugin or the Call Recorder was turned \
                     on or off has to be opened again."
                } else {
                    ""
                };
                if own.spool.folder().is_none() {
                    status(TapState::NeedsRestart, gone)
                } else if self.seen.late && !own.resumed {
                    status(
                        TapState::Unsupported,
                        "Discord writes nothing of this call. Restart Discord; if that does not \
                         help, this version of Discord is not supported.",
                    )
                } else if let Some(why) = &own.no_video {
                    status(
                        TapState::AudioOnly,
                        format!("Only sound: {why}. {again}").trim_end(),
                    )
                } else if self.is_unleashed() {
                    status(
                        TapState::AudioOnly,
                        format!("Only sound until this call has ended. {again}").trim_end(),
                    )
                } else {
                    status(TapState::Ready, again)
                }
            }
        });
    }

    fn allows(&self, kind: SourceType) -> bool {
        match kind {
            SourceType::Voice => self.config.voices,
            SourceType::Microphone => self.config.microphone,
            SourceType::Stream => self.config.streams,
            SourceType::Camera => self.config.cameras,
            SourceType::Unknown => false,
        }
    }

    /// After a reload the hooks are gone, while the engine still dumps. They cannot be put back
    /// while a call runs the code they change, nor before it is known whether there is one.
    fn rearm(&mut self) {
        if self.rearmed || self.recorder || self.call.call.is_some() {
            return;
        }
        let Origin::Own(own) = &mut self.origin else {
            return;
        };
        if own.no_video.is_some() || hooks::video_armed() {
            self.rearmed = true;
            return;
        }
        // The first state comes right after the plugin has started.
        if !self.told && self.started.elapsed() < Duration::from_secs(10) {
            return;
        }
        self.rearmed = true;
        if let Err(e) = hooks::rearm_video(&self.api) {
            log::warn!("no video: {e}");
            own.no_video = Some(format!("{e}. Restart Discord for video"));
        }
    }

    /// Records the microphone if the app wants it, and also if not to tell when the user speaks.
    fn update_mic(&mut self) {
        let me = self.call.participants.iter().find(|p| p.is_self);
        let me = me.filter(|_| self.call.call.is_some() && self.config.microphone);
        let me = me.map(|me| (me, source_id(&me.user_id, SourceType::Microphone)));
        let connected = self.core.server.is_connected();
        let me = me.filter(|(me, id)| {
            self.wanted.contains(&StreamKey::audio(&**id))
                || (connected && !me.muted && !me.deafened)
        });
        let Some((me, id)) = me else {
            self.mic = None;
            return;
        };
        let source = self.config.microphone_source.trim();
        if !self.mic.as_ref().is_some_and(|mic| mic.is_for(&id, source)) {
            // The old one first, which may be for the same device.
            self.mic = None;
            let (core, user) = (self.core.clone(), me.user_id.clone());
            match Mic::start(core, user, id, source.to_owned()) {
                Ok(mic) => self.mic = Some(mic),
                Err(e) => log::warn!("microphone: {e}"),
            }
        }
        if let Some(mic) = &self.mic {
            mic.set_muted(me.muted || me.deafened);
        }
    }

    /// Forgets everything about the media.
    fn rest(&mut self) {
        self.watch = None;
        self.files.clear();
        self.owners.clear();
        self.mic = None;
        for user in std::mem::take(&mut self.speech).into_keys() {
            self.core.server.set_speaking(&user, false);
        }
        self.core.set_received(Received::new());
        if let Origin::Own(_) = self.origin {
            hooks::want_video(Vec::new());
        }
    }

    /// Sleeps until something changes. A folder of our own needs care meanwhile, and one of the
    /// recorder a look at whether it works, once.
    fn idle(&mut self) {
        self.rest();
        self.look_for_files();
        let in_call = self.call.call.is_some();
        let mut sleep = match &self.origin {
            Origin::Own(_) if self.is_unleashed() && (in_call || !self.told) => {
                self.drop_videos();
                Some(DROP_VIDEOS)
            }
            Origin::Own(_) if self.recorder => Some(IDLE_CLEAN),
            Origin::Own(own) => {
                let folder = own.spool.folder();
                let files = folder.is_some_and(|folder| self.janitor.clean(&folder));
                Some(if files || in_call { IDLE_CLEAN } else { IDLE })
            }
            Origin::Shared(_) | Origin::Nowhere(_) => None,
        };
        if self.no_files.is_some() {
            let pause = if self.seen.late { IDLE } else { RESCAN };
            sleep = Some(sleep.map_or(pause, |sleep| sleep.min(pause)));
        }
        self.core.waker.wait(sleep);
    }

    /// Checks without the app whether a call leaves files, until one has.
    fn look_for_files(&mut self) {
        if !self.seen.media && self.has_company() {
            self.scan();
            self.rest();
        } else if self.no_files.take().is_some() {
            self.seen.late = false;
            self.tell();
        }
    }

    /// Whether somebody else is in the call, whose voice the engine would dump.
    fn has_company(&self) -> bool {
        !matches!(self.origin, Origin::Nowhere(_))
            && self.call.call.is_some()
            && self.call.participants.iter().any(|p| !p.is_self)
    }

    /// The folder with the files right now.
    fn folder(&self) -> Option<PathBuf> {
        match &self.origin {
            Origin::Own(own) => own.spool.folder(),
            Origin::Shared(shared) => spool::folder(&shared.dir),
            Origin::Nowhere(_) => None,
        }
    }

    fn drop_videos(&mut self) {
        self.dropped_videos = Instant::now();
        if let Origin::Own(own) = &self.origin {
            own.spool.drop_videos();
        }
    }

    /// Keeps a folder of ours small while files are read.
    fn clean(&mut self) {
        let Origin::Own(own) = &self.origin else {
            return;
        };
        if self.recorder {
            return;
        }
        if self.cleaned.elapsed() >= CLEAN {
            if let Some(folder) = own.spool.folder() {
                self.janitor.clean(&folder);
            }
            self.cleaned = Instant::now();
        }
        if self.is_unleashed() && self.dropped_videos.elapsed() >= DROP_VIDEOS {
            self.drop_videos();
        }
    }

    /// Passes media on while rizzy-deck is connected, until something else changes.
    fn follow(&mut self) {
        self.scan();
        loop {
            self.read();
            if self.scanned.elapsed() >= RESCAN {
                self.scan();
            }
            self.clean();
            let waker = self.core.waker.as_fd().as_raw_fd();
            let watch = self.watch.as_ref().map_or(-1, |w| w.file.as_raw_fd());
            let mut fds = [waker, watch].map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            // SAFETY: an array of two; negative descriptors are skipped.
            unsafe { libc::poll(fds.as_mut_ptr(), 2, TICK.as_millis() as i32) };
            if fds[0].revents != 0 {
                self.core.waker.clear();
                return;
            }
            if self.stop.load(Ordering::Acquire) || !self.core.server.is_connected() {
                return;
            }
            if fds[1].revents != 0 {
                std::thread::sleep(if self.wanted.is_empty() {
                    LONG_BREATH
                } else {
                    BREATH
                });
                if self.watch.as_mut().is_some_and(Watch::drain) {
                    self.scan();
                }
            }
        }
    }

    /// Looks which files there are and what they mean.
    fn scan(&mut self) {
        self.scanned = Instant::now();
        self.look_for_recorder();
        let Some(folder) = self.folder() else {
            self.files.clear();
            self.watch = None;
            return self.report();
        };
        if self.watch.as_ref().is_none_or(|w| w.folder != folder) {
            // Before the files are listed, so that none is missed.
            self.watch = Watch::new(&folder)
                .inspect_err(|e| log::warn!("cannot watch {}: {e}", folder.display()))
                .ok();
        }
        let mut found = HashMap::new();
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = MediaName::parse(&entry.file_name().to_string_lossy());
            let (Some(name), Ok(meta)) = (name, entry.metadata()) else {
                continue;
            };
            let path = entry.path();
            let known = self.files.remove(&path);
            let followed = known.filter(|f| f.inode == meta.ino());
            let followed = followed.unwrap_or(Followed {
                inode: meta.ino(),
                name,
                media: Media::New,
            });
            found.insert(path, followed);
        }
        self.files = found;
        let ours = matches!(self.origin, Origin::Own(_));
        for (path, file) in &mut self.files {
            if let Media::New = file.media {
                file.media = Media::open(path, file.name.video, ours).unwrap_or_else(|e| {
                    if e.kind() != io::ErrorKind::NotFound {
                        log::warn!("{}: {e}", path.display());
                    }
                    Media::Other
                });
            }
        }
        self.find_owners();
        self.report();
    }

    /// Everybody on the connection of a stream has a sound file there, silent but for the one
    /// who streams.
    fn find_owners(&mut self) {
        let mut people: HashMap<&str, Vec<&Followed>> = HashMap::new();
        for file in self.files.values().filter(|f| f.name.stream) {
            people.entry(&file.name.connection).or_default().push(file);
        }
        let dumped = match self.origin {
            Origin::Own(_) => hooks::dumped(),
            _ => Vec::new(),
        };
        let mut owners = HashMap::new();
        for (connection, files) in people {
            let with_video = files.iter().find(|f| f.name.video).map(|f| &f.name);
            let with_video = with_video.or_else(|| {
                let mut dumped = dumped.iter().map(|d| &d.name);
                dumped.find(|n| n.stream && n.connection == connection)
            });
            let audible = |f: &&&Followed| matches!(f.media, Media::Sound { audible: true, .. });
            let streams = |user: &str| {
                let mut people = self.call.participants.iter();
                people.any(|p| p.user_id == user && p.streaming && !p.is_self)
            };
            let mut streaming: Vec<_> = files.iter().filter(|f| streams(&f.name.user)).collect();
            if streaming.iter().any(audible) {
                streaming.retain(audible);
            }
            let owner = with_video.or(match streaming[..] {
                [only] => Some(&only.name),
                _ => None,
            });
            // Once known it does not change.
            let owner = self.owners.get(connection).or(owner.map(|n| &n.user));
            if let Some(owner) = owner {
                owners.insert(connection.to_owned(), owner.clone());
            }
        }
        self.owners = owners;
    }

    /// Tells what is received, and what can be.
    fn report(&mut self) {
        let mut received = Received::new();
        for file in self.files.values() {
            let pictures = matches!(file.media, Media::Pictures(_));
            if !pictures && !matches!(file.media, Media::Sound { .. }) {
                continue;
            }
            self.seen.media = true;
            self.seen.pictures |= pictures;
            if let Some(key) = self.key(&file.name) {
                received.insert(key, Health::Good);
            }
        }
        if let Origin::Own(_) = self.origin {
            // Its files exist only once pictures were wanted.
            for video in hooks::dumped() {
                let health = match video.unreadable {
                    true => Health::Unreadable,
                    false => Health::Good,
                };
                if let Some(key) = self.key(&video.name) {
                    received.insert(key, health);
                }
            }
        }
        self.look_for_pictures(&mut received);
        if let Some(mic) = self.mic.as_ref().filter(|m| m.failed()) {
            received.insert(mic.stream().clone(), Health::Unreadable);
        }

        if self.seen.media || !self.has_company() {
            self.no_files = None;
            self.seen.late = false;
        } else {
            let since = *self.no_files.get_or_insert_with(Instant::now);
            self.seen.late = since.elapsed() >= self.patience.0;
        }
        self.tell();
        self.core.set_received(received);
    }

    /// Notices streams whose sound comes and whose pictures do not.
    fn look_for_pictures(&mut self, received: &mut Received) {
        let mut waiting = HashMap::new();
        for person in &self.call.participants {
            let id = source_id(&person.user_id, SourceType::Stream);
            let (sound, pictures) = (StreamKey::audio(&*id), StreamKey::video(&*id));
            if !person.streaming
                || !received.contains_key(&sound)
                || received.contains_key(&pictures)
            {
                continue;
            }
            let since = self.no_pictures.get(&person.user_id).copied();
            let since = since.unwrap_or_else(Instant::now);
            if since.elapsed() >= self.patience.1 {
                received.insert(pictures, Health::Missing);
            }
            waiting.insert(person.user_id.clone(), since);
        }
        self.no_pictures = waiting;
        self.seen.pictures_late = received.values().any(|h| *h == Health::Missing);
    }

    /// The stream a file belongs to, if it is anybody's.
    fn key(&self, name: &MediaName) -> Option<StreamKey> {
        let kind = match (name.stream, name.video) {
            (true, _) => SourceType::Stream,
            (false, true) => SourceType::Camera,
            (false, false) => SourceType::Voice,
        };
        if kind == SourceType::Stream
            && !name.video
            && self.owners.get(&name.connection) != Some(&name.user)
        {
            return None;
        }
        let id = source_id(&name.user, kind);
        Some(if name.video {
            StreamKey::video(id)
        } else {
            StreamKey::audio(id)
        })
    }

    /// Passes on what is new in the files.
    fn read(&mut self) {
        let now = Instant::now();
        let mut files = std::mem::take(&mut self.files);
        let mut news = false;
        let ours = matches!(self.origin, Origin::Own(_));
        for (path, file) in &mut files {
            if let Media::New = file.media {
                file.media = Media::open(path, file.name.video, ours).unwrap_or(Media::Other);
                news |= !matches!(file.media, Media::New);
            }
            if let Err(e) = self.read_file(file, now) {
                log::warn!("{}: {e}", path.display());
                file.media = Media::Other;
            }
        }
        self.files = files;
        if news {
            self.report();
        }
        self.speech.retain(|user, speech| {
            let speaks = speech.speaks(now);
            if !speaks {
                self.core.server.set_speaking(user, false);
            }
            speaks
        });
    }

    fn read_file(&mut self, file: &mut Followed, now: Instant) -> io::Result<()> {
        let key = self.key(&file.name);
        let server = &self.core.server;
        let is_voice = !file.name.stream && !file.name.video;
        // Otherwise the recorder does that.
        let release = matches!(self.origin, Origin::Own(_)) && !self.recorder;
        match &mut file.media {
            Media::Sound { wav, audible } => {
                let allowed = match file.name.stream {
                    true => self.config.streams,
                    false => self.config.voices,
                };
                // Who speaks is told anyway.
                if !allowed && !is_voice {
                    return Ok(());
                }
                let wanted = key.filter(|key| allowed && self.wanted.contains(key));
                let format = Format::PcmI16 {
                    rate: wav.rate,
                    channels: wav.channels,
                };
                let mut loudest = 0;
                wav.read(clock::now_ns(), |ts, piece| {
                    loudest = loudest.max(peak(piece));
                    if let Some(key) = &wanted {
                        server.publish(key, format, ts, piece.len(), |slot| {
                            slot.copy_from_slice(piece);
                            true
                        });
                    }
                })?;
                *audible |= loudest > 0;
                if is_voice && loudest > 0 {
                    let user = &file.name.user;
                    let speech = self.speech.entry(user.clone()).or_default();
                    if speech.hear(loudest, now) {
                        server.set_speaking(user, true);
                    }
                }
            }
            Media::Pictures(video) => {
                let allowed = match file.name.stream {
                    true => self.config.streams,
                    false => self.config.cameras,
                };
                let wanted = key.filter(|key| allowed && self.wanted.contains(key));
                if let Some(key) = wanted {
                    let (width, height) = (video.width, video.height);
                    let (format, size) = (Format::I420 { width, height }, video.size);
                    video.read(clock::now_ns(), |ts, fill| {
                        server.publish(&key, format, ts, size, fill);
                    })?;
                } else {
                    video.pause();
                }
                if release {
                    video.release()?;
                }
            }
            Media::New | Media::Other => {}
        }
        Ok(())
    }
}

impl Media {
    /// `ours`: in a folder of ours, where the memory of pictures is given back.
    fn open(path: &Path, video: bool, ours: bool) -> io::Result<Self> {
        let file = files::open(path, video && ours)?;
        let media = if video {
            Y4m::new(file)?.map(Self::Pictures)
        } else {
            Wav::new(file)?.map(|wav| Self::Sound {
                wav,
                audible: false,
            })
        };
        Ok(media.unwrap_or(Self::New))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use deck_core::media::SourceId;
    use deck_sunbird::{Endpoint, Event, Receiver, ReceiverConfig, protocol::Call};

    use super::{
        files::{
            punch,
            tests::{folder, wav_header},
        },
        spool::tests::spool,
        *,
    };
    use crate::call::Person;

    const ME: &str = "100000000000000001";
    const ANN: &str = "200000000000000002";
    const BOB: &str = "300000000000000003";
    const SOON: Duration = Duration::from_secs(10);

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < SOON, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn call() -> CallState {
        let person = |id: &str, name: &str, on: bool| Person {
            user_id: id.into(),
            name: name.into(),
            is_self: id == ME,
            streaming: on,
            camera: on,
            ..Person::default()
        };
        CallState {
            call: Some(Call {
                channel_id: "5".into(),
                channel_name: "Nest".into(),
                ..Call::default()
            }),
            participants: vec![
                person(ME, "me", false),
                person(ANN, "Ann", true),
                // Streams as well, and watches Ann's.
                person(BOB, "Bob", true),
            ],
        }
    }

    struct Setup {
        core: Arc<Core>,
        app: Receiver,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
        _dir: tempfile::TempDir,
    }

    impl Setup {
        fn new(origin: Origin) -> Self {
            Self::with(origin, Config::default(), (NO_FILES, NO_PICTURES))
        }

        fn with(origin: Origin, config: Config, patience: (Duration, Duration)) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let endpoint = Endpoint::new(dir.path().join("sock"));
            let core = Core::new(endpoint.clone(), config, call()).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let api = Api::fake("/nonexistent");
            let mut follower = Follower::new(api, core.clone(), stop.clone(), origin);
            follower.patience = patience;
            let app = Receiver::start(ReceiverConfig {
                endpoint,
                client: "test".into(),
                retry: Duration::from_millis(20),
            })
            .unwrap();
            Self {
                core,
                app,
                stop,
                thread: Some(std::thread::spawn(move || follower.run())),
                _dir: dir,
            }
        }

        fn is_live(&self, id: &str) -> bool {
            self.app
                .sources()
                .iter()
                .any(|s| s.info.id.as_str() == id && s.live)
        }

        fn stop(mut self) {
            self.stop.store(true, Ordering::Release);
            self.core.waker.wake();
            self.thread.take().unwrap().join().unwrap();
        }
    }

    fn shared(dir: &Path) -> Shared {
        Shared {
            dir: dir.to_owned(),
            video: true,
            untouched: Untouched::default(),
        }
    }

    fn own(spool: &Spool) -> Origin {
        Origin::Own(Own {
            spool: spool.clone(),
            video: true,
            no_video: None,
            resumed: false,
        })
    }

    fn used(file: &File) -> u64 {
        file.metadata().unwrap().blocks() * 512
    }

    /// The engine: 10 ms of sound at a time, silence filled in.
    struct Engine {
        dir: PathBuf,
    }

    impl Engine {
        fn sound(&self, name: &str) -> File {
            let mut file = File::create(self.dir.join(name)).unwrap();
            file.write_all(&wav_header(48_000, 1)).unwrap();
            file
        }

        fn video(&self, name: &str, width: usize, height: usize) -> File {
            let mut file = File::create(self.dir.join(name)).unwrap();
            writeln!(file, "YUV4MPEG2 W{width} H{height} F30:1 Ip A1:1 C420jpeg").unwrap();
            file
        }
    }

    fn speak(file: &mut File, level: i16) {
        file.write_all(&level.to_le_bytes().repeat(480)).unwrap();
    }

    fn show(file: &mut File, size: usize, value: u8) {
        file.write_all(b"FRAME\n").unwrap();
        // In two writes, as the real one does.
        file.write_all(&vec![value; size / 2]).unwrap();
        file.write_all(&vec![value; size - size / 2]).unwrap();
    }

    fn ids(user: &str) -> [SourceId; 3] {
        [SourceType::Voice, SourceType::Stream, SourceType::Camera]
            .map(|kind| source_id(user, kind).into())
    }

    #[test]
    fn follows_the_recorders_folder_without_touching_it() {
        let dir = folder();
        let engine = Engine {
            dir: dir.path().join("media"),
        };
        fs::create_dir(&engine.dir).unwrap();
        let voice_name = format!("voice-1-user-{ANN}.wav");
        let mut voice = engine.sound(&voice_name);
        let setup = Setup::new(Origin::Shared(shared(&engine.dir)));
        let app = &setup.app;
        let events = app.events();
        let [voice_id, stream_id, camera_id] = ids(ANN);
        until("the voice", || setup.is_live(voice_id.as_str()));
        assert_eq!(app.tap().state, TapState::Ready);
        assert!(!setup.is_live(stream_id.as_str()));
        let heard = app.open_audio(&voice_id).unwrap();
        until("the wish", || setup.core.server.wanted().len() == 1);

        // The recorder empties the file as it reads it.
        let recorder = files::open(&engine.dir.join(&voice_name), true).unwrap();
        let mut punched = 4096;
        let samples = std::cell::Cell::new(0);
        let (mut last, mut wrong) = (Duration::ZERO, 0);
        let mut take = |chunk: deck_core::media::AudioChunk| {
            assert!(chunk.pts() >= last, "times go forward");
            last = chunk.pts();
            samples.set(samples.get() + chunk.frames());
            let level = 8192.0 / 32768.0;
            wrong += chunk
                .samples()
                .iter()
                .filter(|s| (**s - level).abs() > 0.01)
                .count();
        };
        for i in 0..200 {
            speak(&mut voice, 8192);
            if i % 8 == 0 {
                punched = punch(&recorder, punched, recorder.metadata().unwrap().len());
            }
            std::thread::sleep(Duration::from_millis(10));
            heard.drain().for_each(&mut take);
        }
        until("the rest", || {
            heard.drain().for_each(&mut take);
            samples.get() >= 95_000
        });
        let samples = samples.get();
        println!("{samples} samples, {wrong} lost to the recorder");
        assert!(wrong < samples / 50);
        let speaks = |on| move |e: Event| matches!(e, Event::Speaking { user_id, speaking, .. } if user_id == ANN && speaking == on);
        assert!(events.drain().any(speaks(true)));
        until("the end of speaking", || app.speaking().is_empty());

        // Ann's stream, which Bob and the user watch.
        let mut quiet = [ME, BOB].map(|user| engine.sound(&format!("stream-2-user-{user}.wav")));
        let mut sound = engine.sound(&format!("stream-2-user-{ANN}.wav"));
        let stream_sound = app.open_audio(&stream_id).unwrap();
        let bobs_sound = app.open_audio(&ids(BOB)[1]).unwrap();
        let pictures = app.open_video(&stream_id).unwrap();
        until("three more wishes", || {
            setup.core.server.wanted().len() == 4
        });
        let start = Instant::now();
        let chunk = loop {
            assert!(start.elapsed() < SOON);
            quiet.iter_mut().for_each(|file| speak(file, 0));
            speak(&mut sound, -16384);
            if let Ok(chunk) = stream_sound.recv_timeout(Duration::from_millis(10)) {
                break chunk;
            }
        };
        assert!(chunk.samples().iter().all(|s| *s == -0.5));
        assert!(bobs_sound.is_empty());

        let name = format!("stream-2-user-{ANN}-video-77.y4m");
        let mut video = engine.video(&name, 1920, 1082);
        let size = 1920 * 1082 * 3 / 2;
        show(&mut video, size, 40);
        let frame = pictures.recv_timeout(SOON).unwrap();
        assert_eq!((frame.width(), frame.height()), (1920, 1082));
        assert!(frame.data().iter().all(|b| *b == 40));
        assert!(setup.is_live(stream_id.as_str()));
        // The recorder's hook continues a stream of another size in a new file.
        fs::rename(
            engine.dir.join(&name),
            engine
                .dir
                .join(format!("stream-2-user-{ANN}-video-77~0.y4m")),
        )
        .unwrap();
        let mut video = engine.video(&name, 640, 360);
        show(&mut video, 640 * 360 * 3 / 2, 50);
        let frame = pictures.recv_timeout(SOON).unwrap();
        assert_eq!((frame.width(), frame.data()[0]), (640, 50));

        let mut camera = engine.video(&format!("voice-1-user-{ANN}-video-9.y4m"), 64, 64);
        show(&mut camera, 64 * 64 * 3 / 2, 60);
        until("the camera", || setup.is_live(camera_id.as_str()));
        let pictures = app.open_video(&camera_id).unwrap();
        let frame = pictures.recv_timeout(SOON).unwrap();
        assert_eq!(frame.data()[0], 60, "the last picture, although it is old");

        // The recorder is unloaded.
        fs::rename(&engine.dir, dir.path().join("abandoned")).unwrap();
        File::create(&engine.dir).unwrap();
        until("the advice", || app.tap().state == TapState::NeedsRestart);
        let files = fs::read_dir(dir.path().join("abandoned")).unwrap().count();
        setup.stop();
        assert_eq!(files, 7, "nothing was removed");
    }

    #[test]
    fn keeps_a_folder_of_its_own_small() {
        let _alone = Armed::new();
        let dir = folder();
        let spool = spool(dir.path());
        let engine = Engine {
            dir: spool.media.clone(),
        };
        let mut voice = engine.sound(&format!("voice-1-user-{BOB}.wav"));
        let setup = Setup::new(own(&spool));
        let [voice_id, ..] = ids(BOB);
        let heard = setup.app.open_audio(&voice_id).unwrap();
        until("the wish", || !setup.core.server.wanted().is_empty());
        let start = Instant::now();
        while heard.is_empty() {
            assert!(start.elapsed() < SOON);
            speak(&mut voice, 1000);
            std::thread::sleep(Duration::from_millis(10));
        }
        voice.write_all(&[0; 4_000_000]).unwrap();
        until("the cleaning", || used(&voice) < 2 << 20);
        // Turning voices off ends reception at once, whatever the app wants.
        setup.core.set_config(Config {
            voices: false,
            ..Config::default()
        });
        until("no voices", || {
            !setup
                .app
                .sources()
                .iter()
                .any(|s| s.kind == SourceType::Voice)
        });
        std::thread::sleep(Duration::from_millis(200));
        heard.drain();
        speak(&mut voice, 1000);
        assert!(heard.recv_timeout(Duration::from_millis(300)).is_err());
        setup.stop();
        assert!(spool.media.is_file(), "abandoned");
        voice.write_all(&[1; 8192]).unwrap();
        assert!(!voice.metadata().unwrap().is_file(), "to /dev/null");
    }

    /// As if the hooks were installed, with the lock for them.
    struct Armed(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl Armed {
        fn new() -> Self {
            let alone = hooks::tests::alone();
            hooks::tests::pretend_armed(true);
            Self(alone)
        }
    }

    impl Drop for Armed {
        fn drop(&mut self) {
            hooks::tests::pretend_armed(false);
        }
    }

    #[test]
    fn pictures_take_little_memory() {
        let _alone = Armed::new();
        let dir = folder();
        let spool = spool(dir.path());
        let engine = Engine {
            dir: spool.media.clone(),
        };
        let setup = Setup::new(own(&spool));
        let (width, height) = (1920, 1082);
        let size = width * height * 3 / 2;
        let mut video = engine.video(&format!("stream-2-user-{ANN}-video-77.y4m"), width, height);
        let [_, stream, _] = ids(ANN);
        for wanted in [true, false] {
            let pictures = wanted.then(|| setup.app.open_video(&stream).unwrap());
            until("the wish", || {
                setup.core.server.wanted().is_empty() != wanted
            });
            // 310 MB, of which the newest picture and a few pages may stay.
            for batch in 0..10u8 {
                for _ in 0..10 {
                    show(&mut video, size, batch);
                }
                let written = Instant::now();
                until("the memory", || used(&video) < size as u64 * 3 / 2);
                assert!(written.elapsed() < SOON / 2);
            }
            if let Some(pictures) = pictures {
                assert!(pictures.recv_timeout(SOON).is_ok());
            }
        }
        assert!(video.metadata().unwrap().len() > 600_000_000);
        setup.stop();
    }

    #[test]
    fn shares_its_folder_with_a_recorder_that_comes_later() {
        static RECORDER: AtomicBool = AtomicBool::new(false);
        let _alone = Armed::new();
        let dir = folder();
        let spool = Spool {
            recorder_runs: || RECORDER.load(Ordering::Acquire),
            ..spool(dir.path())
        };
        let old = dir.path().join("abandoned");
        let engine = Engine {
            dir: spool.media.clone(),
        };
        let mut voice = engine.sound(&format!("voice-1-user-{BOB}.wav"));
        let name = format!("voice-1-user-{BOB}-video-9.y4m");
        let mut video = engine.video(&name, 640, 360);
        let size = 640 * 360 * 3 / 2;

        // The recorder comes, and goes first.
        RECORDER.store(true, Ordering::Release);
        let setup = Setup::new(own(&spool));
        let [voice_id, ..] = ids(BOB);
        let heard = setup.app.open_audio(&voice_id).unwrap();
        until("the voice", || setup.is_live(voice_id.as_str()));
        voice.write_all(&[1; 3_000_000]).unwrap();
        for _ in 0..20 {
            show(&mut video, size, 1);
        }
        std::thread::sleep(CLEAN + Duration::from_millis(300));
        assert!(
            used(&voice) >= 3_000_000,
            "the recorder may not have read it"
        );
        assert!(used(&video) >= 20 * size as u64);
        fs::rename(&spool.media, &old).unwrap();
        File::create(&spool.media).unwrap();
        // It still finishes a recording. Nobody else keeps the folder small now.
        until("the cleaning", || used(&voice) < 2 << 20);
        assert!(old.is_dir());
        RECORDER.store(false, Ordering::Release);
        until("the folder is back", || spool.media.is_dir());
        heard.drain();
        let start = Instant::now();
        while heard.is_empty() {
            assert!(start.elapsed() < SOON, "sound goes on");
            speak(&mut voice, 1000);
            std::thread::sleep(Duration::from_millis(10));
        }
        until("the advice", || {
            let tap = setup.app.tap();
            tap.state == TapState::Ready && tap.message.contains("opened again")
        });

        // It comes back, and this plugin goes first.
        RECORDER.store(true, Ordering::Release);
        std::thread::sleep(RESCAN + Duration::from_millis(300));
        let before = voice.metadata().unwrap().len();
        setup.stop();
        speak(&mut voice, 1000);
        assert_eq!(voice.metadata().unwrap().len(), before + 960);
        assert!(
            spool
                .media
                .join(format!("voice-1-user-{BOB}.wav"))
                .is_file()
        );
        assert!(File::create(spool.media.join("voice-2-user-1.wav")).is_ok());
        assert!(!spool.resume(), "nothing was put away");
        RECORDER.store(false, Ordering::Release);
        hooks::write_all(false);
    }

    #[test]
    fn videos_without_hooks_take_no_memory() {
        let _alone = hooks::tests::alone();
        hooks::tests::pretend_armed(false);
        let dir = folder();
        let spool = spool(dir.path());
        let engine = Engine {
            dir: spool.media.clone(),
        };
        let setup = Setup::new(own(&spool));
        until("the state", || setup.app.tap().state == TapState::AudioOnly);
        assert!(
            setup
                .app
                .tap()
                .message
                .contains("until this call has ended")
        );
        let mut voice = engine.sound(&format!("voice-1-user-{BOB}.wav"));
        let [voice_id, ..] = ids(BOB);
        until("the voice", || setup.is_live(voice_id.as_str()));
        let size = 640 * 360 * 3 / 2;
        let write = |what| {
            let mut video = engine.video(&format!("voice-1-user-{BOB}-video-{what}.y4m"), 640, 360);
            until("nothing is written", || {
                show(&mut video, size, 1);
                !video.metadata().unwrap().is_file()
            });
        };
        write(1);
        speak(&mut voice, 1000);
        assert!(voice.metadata().unwrap().is_file(), "sound goes on");
        // The same while the app is not connected. The fake Sunbird allows no hooks.
        let Setup {
            core,
            app,
            stop,
            thread,
            _dir,
        } = setup;
        drop(app);
        until("the app is gone", || !core.server.is_connected());
        write(2);
        core.set_call(CallState::default());
        until("the failure", || {
            core.tap().message.contains("Restart Discord for video")
        });
        core.set_call(call());
        write(3);
        stop.store(true, Ordering::Release);
        core.waker.wake();
        thread.unwrap().join().unwrap();
    }

    #[test]
    fn tells_who_speaks_without_passing_voices_on() {
        let dir = folder();
        let engine = Engine {
            dir: dir.path().to_owned(),
        };
        let mut voice = engine.sound(&format!("voice-1-user-{BOB}.wav"));
        let config = Config {
            voices: false,
            // Noise, for the user's own voice.
            microphone_source: "sh:while head -c 3840 /dev/urandom; do sleep 0.04; done".into(),
            ..Config::default()
        };
        let patience = (NO_FILES, NO_PICTURES);
        let setup = Setup::with(
            Origin::Shared(shared(&engine.dir)),
            config.clone(),
            patience,
        );
        let speaks = |user: &str| setup.app.speaking().contains(user);
        until("both speak", || {
            speak(&mut voice, 8192);
            speaks(BOB) && speaks(ME)
        });
        assert!(setup.core.server.wanted().is_empty());
        let [voice_id, ..] = ids(BOB);
        let heard = setup.app.open_audio(&voice_id).unwrap();
        until("the wish", || !setup.core.server.wanted().is_empty());
        for _ in 0..20 {
            speak(&mut voice, 8192);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(heard.is_empty(), "voices are off");
        until("Bob is done", || !speaks(BOB));

        let mut muted = call();
        muted.participants[0].muted = true;
        setup.core.set_call(muted);
        until("the user is muted", || !speaks(ME));
        setup.core.set_call(call());
        until("the user speaks again", || speaks(ME));
        setup.core.set_config(Config {
            microphone: false,
            ..config
        });
        until("the microphone is left alone", || !speaks(ME));
        setup.stop();
    }

    #[test]
    fn a_stream_with_sound_only_says_so() {
        let dir = folder();
        let engine = Engine {
            dir: dir.path().to_owned(),
        };
        let mut sound = engine.sound(&format!("stream-2-user-{ANN}.wav"));
        speak(&mut sound, 8192);
        let patience = (NO_FILES, Duration::from_millis(300));
        let origin = Origin::Shared(shared(&engine.dir));
        let setup = Setup::with(origin, Config::default(), patience);
        let [_, stream, _] = ids(ANN);
        let state = || {
            let sources = setup.app.sources();
            let found = sources.iter().find(|s| s.info.id == stream);
            found.map(|s| (s.live, s.audio_live, s.video_live, !s.note.is_empty()))
        };
        until("sound", || state() == Some((true, true, false, false)));
        until("the note", || state() == Some((true, true, false, true)));
        until("the state", || setup.app.tap().state == TapState::AudioOnly);
        let mut video = engine.video(&format!("stream-2-user-{ANN}-video-77.y4m"), 64, 64);
        show(&mut video, 64 * 64 * 3 / 2, 1);
        until("both", || state() == Some((true, true, true, false)));
        until("the state", || setup.app.tap().state == TapState::Ready);
        setup.stop();
    }

    #[test]
    fn the_recorders_dump_has_to_prove_itself() {
        let dir = folder();
        let run = |call: CallState| {
            let endpoint = Endpoint::new(dir.path().join("sock"));
            let core = Core::new(endpoint, Config::default(), call).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let origin = Origin::Shared(shared(dir.path()));
            let api = Api::fake("/nonexistent");
            let mut follower = Follower::new(api, core.clone(), stop.clone(), origin);
            follower.patience.0 = Duration::from_millis(300);
            (core, stop, std::thread::spawn(move || follower.run()))
        };
        // Nobody else is there, and rizzy-deck is not connected.
        let mut lonely = call();
        lonely.participants.truncate(1);
        let (core, stop, thread) = run(lonely.clone());
        until("the state", || core.tap().state == TapState::Starting);
        until("a message", || !core.tap().message.is_empty());
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(core.tap().state, TapState::Starting);
        core.set_call(call());
        until("the verdict", || core.tap().state == TapState::Unsupported);
        assert!(core.tap().message.contains("Call Recorder"));
        core.set_call(lonely);
        until("a new chance", || core.tap().state == TapState::Starting);
        core.set_call(call());
        let engine = Engine {
            dir: dir.path().to_owned(),
        };
        let _voice = engine.sound(&format!("voice-1-user-{BOB}.wav"));
        until("the proof", || core.tap().state == TapState::Ready);
        core.set_call(CallState::default());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(core.tap().state, TapState::Ready, "it is still true");
        stop.store(true, Ordering::Release);
        core.waker.wake();
        thread.join().unwrap();
    }

    #[test]
    fn the_state_of_the_recorder_follows_from_what_it_did() {
        let seen = |media, pictures, late, pictures_late| Seen {
            media,
            pictures,
            late,
            pictures_late,
        };
        let state = |shared: &Shared, seen| shared_status(shared, seen).state;
        let good = shared(Path::new("/"));
        let sound = seen(true, false, false, false);
        assert_eq!(state(&good, Seen::default()), TapState::Starting);
        assert_eq!(state(&good, sound), TapState::Ready);
        assert_eq!(
            state(&good, seen(false, false, true, false)),
            TapState::Unsupported
        );
        assert_eq!(
            state(&good, seen(true, false, false, true)),
            TapState::AudioOnly
        );
        let untouched = |setter, new_video| Shared {
            untouched: Untouched { setter, new_video },
            ..shared(Path::new("/"))
        };
        assert_eq!(
            state(&untouched(true, true), Seen::default()),
            TapState::Unsupported,
            "known before any call"
        );
        assert_eq!(state(&untouched(false, true), sound), TapState::AudioOnly);
        let all = seen(true, true, false, false);
        assert_eq!(state(&untouched(true, true), all), TapState::Ready, "facts");
        let no_video = Shared {
            video: false,
            ..shared(Path::new("/"))
        };
        assert_eq!(state(&no_video, sound), TapState::AudioOnly);
    }

    #[test]
    fn the_origin_is_chosen_by_the_folder_in_use() {
        let home = tempfile::tempdir().unwrap();
        // Makes `<base>/<pid>-0/media`, with the lock a plugin of that process would hold.
        let claim = |base: &str, pid: u32| {
            let own = home.path().join(base).join(format!("{pid}-0"));
            fs::create_dir_all(own.join("media")).unwrap();
            let lock = File::create(own.join("lock")).unwrap();
            // SAFETY: an open descriptor.
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            (own.join("media"), lock)
        };
        let pid = std::process::id();
        let (theirs, _lock) = claim("call-recorder/spool", pid);
        let (ours, _lock) = claim("rizzy-deck/spool", pid);
        let (stale, _lock) = claim("call-recorder/spool", pid + 1);
        let on = || Some(OsString::from("1"));
        let choose = |dir: Option<&Path>, video| {
            let dump = Dump::new(dir.map(|d| d.as_os_str().to_owned()), video);
            origin(home.path(), dump, || Untouched {
                setter: true,
                new_video: false,
            })
        };

        let Origin::Shared(shared) = choose(Some(&theirs), on()) else {
            panic!("the recorder's folder is shared");
        };
        assert!(shared.dir == theirs && shared.video && shared.untouched.setter);
        assert_eq!(
            shared_status(&shared, Seen::default()).state,
            TapState::Unsupported
        );
        let Origin::Own(own) = choose(Some(&ours), on()) else {
            panic!("our folder is ours");
        };
        assert!(own.video && own.no_video.is_none() && !own.resumed);
        own.spool.abandon();
        let Origin::Own(own) = choose(Some(&ours), None) else {
            panic!("also after it was put away");
        };
        assert!(!own.video && own.no_video.is_some() && own.resumed);
        // Left over in the environment, or not there at all: `early` makes a folder of our own
        // then, and without it the engine is running and does not dump.
        for dir in [None, Some(&*stale), Some(home.path())] {
            assert!(
                Dump::new(dir.map(|d| d.as_os_str().to_owned()), on())
                    .dir
                    .is_none()
            );
            let Origin::Nowhere(status) = choose(dir, on()) else {
                panic!("there is no folder");
            };
            assert_eq!(status.state, TapState::NeedsRestart);
        }
    }

    /// `MIC=<source>`, something that is playing and nobody's microphone, or a null sink's
    /// monitor for silence.
    #[test]
    #[ignore = "needs a sound server"]
    fn records_a_microphone_only_while_wanted() {
        let setup = Setup::new(Origin::Nowhere(TapStatus::default()));
        let id = source_id(ME, SourceType::Microphone);
        setup.core.set_config(Config {
            microphone_source: std::env::var("MIC").unwrap(),
            ..Config::default()
        });
        let sound = setup.app.open_audio(&id.as_str().into()).unwrap();
        let first = sound.recv_timeout(SOON).unwrap();
        let mut frames = 0;
        while frames < 48_000 {
            frames += sound.recv_timeout(SOON).unwrap().frames();
        }
        let last = sound.recv_timeout(SOON).unwrap();
        let passed = last.pts() - first.pts();
        println!("a second of sound took {passed:?}");
        assert!(passed.abs_diff(Duration::from_secs(1)) < Duration::from_millis(150));
        setup.stop();
    }
}
