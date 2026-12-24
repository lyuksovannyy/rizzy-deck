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
//!   and at worst costs a picture or a fraction of a millisecond of sound.
//! - **Own.** Without the recorder the same is done here, with a folder of our own, see
//!   [`hooks`] and [`spool`]. The engine then writes pictures only while rizzy-deck wants them.
//!   Sound, 96 kB/s per person, is always written and given back every few seconds.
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
    ffi::CString,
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

/// The folder the engine of this process was told to dump into, ours or not.
fn dump_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os(hooks::DUMP_DIR)?);
    spool::is_live(&dir).then_some(dir)
}

/// Before Discord starts: turns the dump on, unless the recorder has.
pub fn early(api: Api, home: &Path, config: &Config) {
    if let Some(dir) = dump_dir() {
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
    Own(Spool),
    /// The recorder's folder.
    Shared(PathBuf),
    Nowhere,
}

fn origin(home: &Path) -> (Origin, TapStatus) {
    let status = |state, message: &str| TapStatus {
        state,
        message: message.to_owned(),
    };
    let video = std::env::var_os(hooks::DUMP_VIDEO).is_some();
    let Some(dir) = dump_dir() else {
        let status = match get(&PROBLEM) {
            Some(problem) => status(
                TapState::Unsupported,
                &format!("Sound and pictures cannot be read: {problem}."),
            ),
            None => status(
                TapState::NeedsRestart,
                "Restart Discord to pass sound and pictures through.",
            ),
        };
        return (Origin::Nowhere, status);
    };
    if let Some(spool) = Spool::current(home, &dir) {
        let resumed = spool.resume();
        let status = match get(&NO_VIDEO) {
            Some(why) => status(TapState::AudioOnly, &format!("Only sound: {why}.")),
            None if !video => status(
                TapState::AudioOnly,
                "Only sound: video was off when Discord started. Restart Discord for video.",
            ),
            None if resumed => status(
                TapState::Ready,
                "A call from before the plugin was turned on has to be joined again.",
            ),
            None => status(TapState::Ready, ""),
        };
        return (Origin::Own(spool), status);
    }
    let status = if video {
        status(TapState::Ready, "")
    } else {
        status(
            TapState::AudioOnly,
            "Only sound: the Call Recorder was not set to record video when Discord started. \
             Turn that on and restart Discord.",
        )
    };
    (Origin::Shared(dir), status)
}

/// The running tap.
pub struct Tap {
    core: Arc<Core>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub fn start(api: Api, home: &Path, core: Arc<Core>) -> io::Result<Tap> {
    let (origin, status) = origin(home);
    core.set_tap(status);
    let stop = Arc::new(AtomicBool::new(false));
    let mut follower = Follower::new(api, core.clone(), stop.clone(), origin);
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
    /// Whether a call state ever came.
    told: bool,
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
            told: false,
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
        if let Origin::Own(spool) = &self.origin {
            hooks::decode_into_memory(false);
            // The engine looks at this many times a second, and stays that way without the hook.
            std::thread::sleep(Duration::from_millis(50));
            spool.abandon();
        }
    }

    /// Takes over what the app and the user want.
    fn update(&mut self) {
        self.config = self.core.config();
        self.call = self.core.call();
        self.wanted = self.core.server.wanted();
        let connected = self.core.server.is_connected();
        if let Origin::Own(_) = self.origin {
            hooks::decode_into_memory(
                (connected || self.config.keep_video_ready)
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
        self.told |= self.call != CallState::default();
        let video = std::env::var_os(hooks::DUMP_VIDEO).is_some();
        if self.rearmed || !video || get(&NO_VIDEO).is_some() || self.call.call.is_some() {
            return;
        }
        if hooks::video_armed() {
            self.rearmed = true;
            return;
        }
        // The first state comes right after the plugin has started.
        if !self.told && self.scanned.elapsed() < Duration::from_secs(10) {
            return;
        }
        self.rearmed = true;
        if let Err(e) = hooks::rearm_video(&self.api) {
            log::warn!("no video: {e}");
            self.core.set_tap(TapStatus {
                state: TapState::AudioOnly,
                message: format!("Only sound: {e}. Restart Discord for video."),
            });
        }
    }

    fn update_mic(&mut self) {
        let me = self.call.participants.iter().find(|p| p.is_self);
        let wanted = me.filter(|_| self.call.call.is_some() && self.config.microphone);
        let wanted = wanted.map(|me| (me, source_id(&me.user_id, SourceType::Microphone)));
        let wanted = wanted.filter(|(_, id)| self.wanted.contains(&StreamKey::audio(&**id)));
        let Some((me, id)) = wanted else {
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

    /// Sleeps until something changes. Only a folder of our own needs care meanwhile.
    fn idle(&mut self) {
        self.rest();
        let sleep = match &self.origin {
            Origin::Own(spool) => {
                let files = self.janitor.clean(&spool.media);
                Some(if files || self.call.call.is_some() {
                    IDLE_CLEAN
                } else {
                    IDLE
                })
            }
            Origin::Shared(_) | Origin::Nowhere => None,
        };
        self.core.waker.wait(sleep);
    }

    /// The folder with the files right now.
    fn folder(&self) -> Option<PathBuf> {
        match &self.origin {
            Origin::Own(spool) => {
                if spool.media.is_dir() {
                    return Some(spool.media.clone());
                }
                // The recorder takes over any folder it finds when it is first turned on while
                // Discord runs, and puts it away when it is turned off.
                self.core.set_tap(TapStatus {
                    state: TapState::NeedsRestart,
                    message: "The Call Recorder was turned on and off since Discord started. \
                              Restart Discord."
                        .into(),
                });
                None
            }
            Origin::Shared(dir) => {
                if dir.is_dir() {
                    return Some(dir.clone());
                }
                let old = spool::abandoned_by_recorder(dir)?;
                self.core.set_tap(TapStatus {
                    state: TapState::NeedsRestart,
                    message: "The Call Recorder was turned off, and Discord's media went \
                              through it. Restart Discord."
                        .into(),
                });
                Some(old)
            }
            Origin::Nowhere => None,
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
            if let Origin::Own(spool) = &self.origin
                && self.cleaned.elapsed() >= CLEAN
            {
                self.janitor.clean(&spool.media);
                self.cleaned = Instant::now();
            }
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
        for (path, file) in &mut self.files {
            if let Media::New = file.media {
                file.media = Media::open(path, file.name.video).unwrap_or_else(|e| {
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

    /// Tells which sources are received.
    fn report(&self) {
        let mut received = Received::new();
        for file in self.files.values() {
            if let Some(key) = self.key(&file.name) {
                received.insert(key.source, Health::Good);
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
                    received.insert(key.source, health);
                }
            }
        }
        if let Some(mic) = self.mic.as_ref().filter(|m| m.failed()) {
            received.insert(mic.id().to_owned(), Health::Unreadable);
        }
        self.core.set_received(received);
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
        for (path, file) in &mut files {
            if let Media::New = file.media {
                file.media = Media::open(path, file.name.video).unwrap_or(Media::Other);
            }
            if let Err(e) = self.read_file(file, now) {
                log::warn!("{}: {e}", path.display());
                file.media = Media::Other;
            }
        }
        self.files = files;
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
        match &mut file.media {
            Media::Sound { wav, audible } => {
                let wanted = key.filter(|key| self.wanted.contains(key));
                let allowed = match file.name.stream {
                    true => self.config.streams,
                    false => self.config.voices,
                };
                if !allowed {
                    return Ok(());
                }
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
                let Some(key) = wanted else {
                    video.pause();
                    return Ok(());
                };
                let (width, height) = (video.width, video.height);
                let (format, size) = (Format::I420 { width, height }, video.size);
                video.read(clock::now_ns(), |ts, fill| {
                    server.publish(&key, format, ts, size, fill);
                })?;
            }
            Media::New | Media::Other => {}
        }
        Ok(())
    }
}

impl Media {
    fn open(path: &Path, video: bool) -> io::Result<Self> {
        let file = files::open(path, false)?;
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
            let dir = tempfile::tempdir().unwrap();
            let endpoint = Endpoint::new(dir.path().join("sock"));
            let core = Core::new(endpoint.clone(), Config::default(), call()).unwrap();
            core.set_tap(TapStatus {
                state: TapState::Ready,
                message: String::new(),
            });
            let stop = Arc::new(AtomicBool::new(false));
            let api = Api::fake("/nonexistent");
            let mut follower = Follower::new(api, core.clone(), stop.clone(), origin);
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
        let setup = Setup::new(Origin::Shared(engine.dir.clone()));
        let app = &setup.app;
        let events = app.events();
        let [voice_id, stream_id, camera_id] = ids(ANN);
        until("the voice", || setup.is_live(voice_id.as_str()));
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
        let _alone = hooks::tests::alone();
        let dir = folder();
        let media = dir.path().join("media");
        fs::create_dir(&media).unwrap();
        let engine = Engine { dir: media.clone() };
        let mut voice = engine.sound(&format!("voice-1-user-{BOB}.wav"));
        let setup = Setup::new(Origin::Own(Spool {
            media: media.clone(),
            no_video: None,
        }));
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
        let used = || {
            use std::os::unix::fs::MetadataExt;
            voice.metadata().unwrap().blocks() * 512
        };
        until("the cleaning", || used() < 2 << 20);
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
        // What the recorder does to a folder it has taken over.
        fs::rename(&media, dir.path().join("abandoned")).unwrap();
        File::create(&media).unwrap();
        until("the advice", || {
            setup.app.tap().state == TapState::NeedsRestart
        });
        setup.stop();
        assert!(media.is_file(), "abandoned");
    }

    /// `MIC=<source>`, something that is playing and nobody's microphone, or a null sink's
    /// monitor for silence.
    #[test]
    #[ignore = "needs a sound server"]
    fn records_a_microphone_only_while_wanted() {
        let setup = Setup::new(Origin::Nowhere);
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
