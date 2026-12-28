//! The clipboard history as a whole; see [`Engine`].

use crate::archive;
use crate::backend::{Backend, Offer, Received, Selection, Sink};
use crate::blobs::{Blobs, hash_of};
use crate::content::{
    self, Content, HTML, KDE_SECRET, Keep, TEXT, URIS, Want, choose, decode_text, uris_of,
};
use crate::error::{ClipboardError, Result, Skipped};
use crate::history::{
    Entry, EntryId, History, INLINE_TEXT, Limits, Picture, Removed, Secret, StoredFormat,
};
use crate::ignore::{Focus, is_ignored, is_ignored_for_secrets, password_managers};
use crate::kind::{Kind, parse_color};
use crate::role::Role;
use crate::search::start_of;
use crate::store::Store;
use deck_core::bus::Bus;
use deck_core::fs::SetAside;
use flume::{Receiver, RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long after a change the history is saved, so that a burst of them is saved once.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// How often old entries are looked for when nothing else happens.
const AGE_CHECK: Duration = Duration::from_secs(60);

/// How long after a copy that was [skipped](Engine::skip_next) another one belongs to it: some
/// applications fill the clipboard in several steps.
const SAME_COPY: Duration = Duration::from_millis(100);

/// How long a time without recording is remembered after its end. A slow application holds up the
/// news of later copies for a few seconds.
const LATE_NEWS: Duration = Duration::from_secs(60);

/// The longer side of a thumbnail in pixels: enough for the preview on a dense display.
const THUMBNAIL: u32 = 640;

/// What becomes of a text that its application marked as a secret, as password managers do.
///
/// However it is kept, it is never searched, and shown only when the user asks for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Passwords {
    /// It is not even read.
    Never,
    /// It is in the history until the engine stops, and never on the disk.
    #[default]
    UntilQuit,
    /// It is saved like everything else, and is not encrypted there.
    Always,
}

/// What is kept, for how long, and from where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The kinds and the sizes.
    pub keep: Keep,
    /// How much stays.
    pub limits: Limits,
    /// Whether the selection of the middle mouse button is watched too.
    pub primary: bool,
    /// Applications whose copies are not kept; see [`is_ignored`].
    pub ignored: Vec<String>,
    /// What becomes of secrets.
    pub passwords: Passwords,
    /// Whether nothing is written to disk. Everything is gone when the engine stops then.
    pub in_memory: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            keep: Keep::default(),
            limits: Limits::default(),
            primary: false,
            ignored: password_managers(),
            passwords: Passwords::default(),
            in_memory: false,
        }
    }
}

/// Recording is paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    /// When it goes on by itself, in seconds since 1970.
    pub until: Option<u64>,
}

/// What an [`Engine`] is made of.
pub struct Options {
    /// The directory of the history, which is created. Only the engine writes there.
    pub dir: PathBuf,
    /// What is kept.
    pub config: Config,
    /// Tells which application the user is in, for copies whose owner the system does not name.
    /// Called on a thread of the backend for every copy, so it must not take long.
    pub focused: Box<dyn Fn() -> Focus + Send + Sync>,
    /// The time in seconds since 1970.
    pub clock: Box<dyn Fn() -> u64 + Send + Sync>,
}

impl Options {
    /// The usual clock, and no knowledge of applications.
    pub fn new(dir: impl Into<PathBuf>, config: Config) -> Self {
        Self {
            dir: dir.into(),
            config,
            focused: Box::new(Focus::default),
            clock: Box::new(|| {
                let time = SystemTime::now().duration_since(UNIX_EPOCH);
                time.map_or(0, |time| time.as_secs())
            }),
        }
    }
}

/// What subscribers of an [`Engine`] are told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The history changed; take a new [`Snapshot`].
    Changed,
    /// The [`Status`] changed.
    Status,
    /// The history could not be saved. It is still in memory, and is saved with the next change.
    NotSaved(String),
    /// It is saved again.
    Saved,
    /// The clipboard is not watched any longer.
    Lost(String),
}

/// How things are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Whether recording is paused.
    pub paused: Option<Pause>,
    /// What watches the clipboard, if anything does.
    pub backend: Option<&'static str>,
    /// Whether the clipboard has a primary selection.
    pub has_primary: bool,
    /// The last copy that was not kept, and when that was. Not set for secrets: that there was one
    /// is nobody's business.
    pub skipped: Option<(Skipped, u64)>,
    /// What everything takes, in bytes.
    pub size: u64,
}

/// The history at one moment. Cheap: the entries are shared.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// The pinned entries, in the order that the user gave them.
    pub pinned: Vec<Arc<Entry>>,
    /// The others, the newest first.
    pub entries: Vec<Arc<Entry>>,
    /// Counts the changes.
    pub revision: u64,
}

impl Snapshot {
    /// The pinned entries, then the others.
    pub fn all(&self) -> impl Iterator<Item = &Arc<Entry>> {
        self.pinned.iter().chain(&self.entries)
    }

    /// How many entries there are.
    pub fn len(&self) -> usize {
        self.pinned.len() + self.entries.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// An entry.
    pub fn entry(&self, id: EntryId) -> Option<&Arc<Entry>> {
        self.all().find(|entry| entry.id == id)
    }
}

/// A decoded image.
#[derive(Clone, PartialEq, Eq)]
pub struct Pixels {
    /// The width in pixels.
    pub width: u32,
    /// The height in pixels.
    pub height: u32,
    /// Red, green, blue and opacity of each pixel, the rows from the top.
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pixels({} x {})", self.width, self.height)
    }
}

struct State {
    history: History,
    config: Config,
    paused: Option<Pause>,
    skipped: Option<(Skipped, u64)>,
    revision: u64,
    /// The revision that is on disk.
    saved: u64,
    save_failed: bool,
    /// What everything takes, in bytes.
    size: u64,
    /// Counts how often something was [cleared](Engine::clear).
    era: u64,
    /// The times in which a copy is not kept, the oldest first.
    unrecorded: Vec<Unrecorded>,
}

/// A time in which the next copy is not kept; see [`Engine::skip_next`].
struct Unrecorded {
    since: Instant,
    until: Instant,
    /// When the copy that this is for was made.
    copied: Option<Instant>,
}

impl Unrecorded {
    /// Whether this is for something that was copied or selected then.
    fn covers(&mut self, selection: Selection, at: Instant) -> bool {
        if at < self.since || at > self.until {
            return false;
        }
        match selection {
            Selection::Primary => true,
            Selection::Clipboard => at <= *self.copied.get_or_insert(at) + SAME_COPY,
        }
    }
}

/// Ends what [`Engine::skip_next`] began, when it is dropped.
#[must_use = "copies are kept again as soon as this is dropped"]
pub struct SkipNext {
    shared: std::sync::Weak<Shared>,
    since: Instant,
}

impl Drop for SkipNext {
    fn drop(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let now = Instant::now();
        let mut state = shared.state.lock();
        let mut times = state.unrecorded.iter_mut();
        if let Some(time) = times.find(|time| time.since == self.since) {
            // What was copied until now stays out, also if the news of it comes later.
            time.until = time.until.min(now);
        }
    }
}

enum Wake {
    Changed,
    Stop,
}

struct Shared {
    state: Mutex<State>,
    /// Held while the files change as a whole, so that a save and a change of
    /// [`Config::in_memory`] do not mix.
    files: Mutex<()>,
    /// Held for reading while an entry is made of content and added, because its files belong to
    /// nothing until then. Whoever deletes the files that belong to nothing holds it for writing.
    adding: RwLock<()>,
    store: Store,
    blobs: Blobs,
    bus: Bus<Event>,
    backend: Mutex<Option<Arc<dyn Backend>>>,
    focused: Box<dyn Fn() -> Focus + Send + Sync>,
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
    wake: Sender<Wake>,
}

/// Records what is copied and keeps it.
///
/// Every method may be called from any thread. The ones that read or write content touch the disk;
/// [`Engine::snapshot`] and [`Engine::status`] do not. Changes are saved a moment later by a thread
/// of the engine, and at the latest when it is dropped.
pub struct Engine {
    shared: Arc<Shared>,
    saver: Mutex<Option<JoinHandle<()>>>,
}

impl Engine {
    /// Loads the history. It records nothing until [`Engine::attach`].
    ///
    /// Also returns what became of a damaged index, for telling the user.
    pub fn open(options: Options) -> Result<(Self, Option<SetAside>)> {
        let Options {
            dir,
            config,
            focused,
            clock,
        } = options;
        let store = Store::new(dir);
        store.create()?;
        let blobs = Blobs::new(Some(store.blobs()));
        let (history, mut aside) = store.load()?;
        let mut history = history.unwrap_or_default();
        // They were to be saved then, and are not now.
        let had_secrets = config.passwords != Passwords::Always && history.drop_secrets();
        let mut lost = 0_usize;
        history.retain_mut(|entry| {
            for blob in entry.blobs_mut() {
                match blobs.adopt(blob) {
                    Some(known) => *blob = known,
                    None => {
                        lost += 1;
                        return false;
                    }
                }
            }
            true
        });
        if lost > 0 {
            log::warn!("{lost} entries of the clipboard history have lost their files");
        }
        if config.passwords != Passwords::Always
            && let Err(error) = store.delete_unfinished()
        {
            log::warn!("a file that a crash left may have passwords in it: {error}");
        }
        // The files of an index that was set aside may still be wanted.
        if aside.is_none() && !store.has_set_aside() {
            blobs.delete_strays();
        }
        let paused = store.load_pause();
        let (wake, woken) = flume::unbounded();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                size: history.size(),
                era: 0,
                unrecorded: Vec::new(),
                history,
                config: Config {
                    in_memory: false,
                    ..config.clone()
                },
                paused,
                skipped: None,
                revision: 1,
                saved: 1,
                save_failed: false,
            }),
            files: Mutex::default(),
            adding: RwLock::default(),
            store,
            blobs,
            bus: Bus::new(),
            backend: Mutex::default(),
            focused,
            clock,
            wake,
        });
        shared.end_pause();
        let engine = Self {
            saver: Mutex::default(),
            shared: shared.clone(),
        };
        if config.in_memory {
            // Then nothing is kept on the disk, not even a damaged file.
            aside = None;
        }
        // Moves everything into memory if that is wanted now.
        engine.apply(config)?;
        shared.trim_unless_joined();
        if had_secrets {
            shared.state.lock().saved = 0;
            shared.save();
        }
        let thread = std::thread::Builder::new()
            .name("deck-clipboard-save".to_owned())
            .spawn(move || shared.keep_saving(&woken))
            .map_err(|error| ClipboardError::os("starting a thread", error))?;
        *engine.saver.lock() = Some(thread);
        Ok((engine, aside))
    }

    /// Starts recording what this backend reports.
    pub fn attach(&self, backend: Arc<dyn Backend>) -> Result<()> {
        *self.shared.backend.lock() = Some(backend.clone());
        let sink = Arc::new(Recorder {
            shared: Arc::downgrade(&self.shared),
        });
        let watching = backend.watch(sink);
        if watching.is_err() {
            *self.shared.backend.lock() = None;
        }
        self.shared.bus.publish(Event::Status);
        watching
    }

    /// Stops recording and saves. The history can still be read afterwards.
    pub fn stop(&self) {
        let backend = self.shared.backend.lock().take();
        if let Some(backend) = backend {
            backend.stop();
        }
        // The saver is gone already the second time.
        let _ = self.shared.wake.send(Wake::Stop);
        let saver = self.saver.lock().take();
        if let Some(saver) = saver
            && saver.join().is_err()
        {
            log::error!("the thread that saves the clipboard history panicked");
        }
        self.shared.save();
    }

    /// Every change from now on.
    pub fn subscribe(&self) -> Receiver<Event> {
        self.shared.bus.subscribe()
    }

    /// The clipboard, while there is one.
    pub fn backend(&self) -> Option<Arc<dyn Backend>> {
        self.shared.backend.lock().clone()
    }

    /// The history as it is now.
    pub fn snapshot(&self) -> Snapshot {
        let state = self.shared.state.lock();
        Snapshot {
            pinned: state.history.pinned().to_vec(),
            entries: state.history.entries().to_vec(),
            revision: state.revision,
        }
    }

    /// How things are.
    pub fn status(&self) -> Status {
        let backend = self.backend();
        let state = self.shared.state.lock();
        Status {
            paused: state.paused,
            backend: backend.as_ref().map(|backend| backend.name()),
            has_primary: backend.is_some_and(|backend| backend.has_primary()),
            skipped: state.skipped,
            size: state.size,
        }
    }

    /// What is kept.
    pub fn config(&self) -> Config {
        self.shared.state.lock().config.clone()
    }

    /// Changes what is kept, and drops what does not fit any more: with [`Passwords::Never`] also
    /// the secrets that are there, even pinned ones. Without [`Passwords::Always`] none is in the
    /// index any longer when this returns, nor in what a crash left of one. A [damaged
    /// index](Engine::has_damaged_index) of the time before stays, and may have some.
    ///
    /// Turning [`Config::in_memory`] on deletes the files, also what is left of a damaged index; the
    /// history stays in memory until the
    /// engine stops. After an error everything but that setting has changed.
    pub fn configure(&self, config: Config) -> Result<()> {
        let applied = self.apply(config);
        let now = (self.shared.clock)();
        self.shared.change(|history, config| {
            let was_joined = history.end_joined();
            history.trim(&config.limits, now) > 0 || was_joined
        });
        applied
    }

    /// [`Engine::configure`] without the limits.
    fn apply(&self, config: Config) -> Result<()> {
        let shared = &self.shared;
        let passwords = config.passwords;
        let is_other = shared.state.lock().config.passwords != passwords;
        let (moved, deleted) = {
            let _adding = shared.adding.write();
            let _files = shared.files.lock();
            let was = shared.state.lock().config.in_memory;
            let moved = match (was, config.in_memory) {
                (false, true) => {
                    shared.blobs.to_memory();
                    let deleted = shared.store.delete_set_aside();
                    shared.store.delete_index().and(deleted)
                }
                (true, false) => shared.blobs.to_disk(&shared.store.blobs()),
                _ => Ok(()),
            };
            // It may have passwords in it, which were to be saved before.
            let deleted = match is_other && passwords != Passwords::Always {
                true => shared.store.delete_unfinished(),
                false => Ok(()),
            };
            let mut state = shared.state.lock();
            let in_memory = match moved {
                Ok(()) => config.in_memory,
                Err(_) => was,
            };
            state.config = Config {
                in_memory,
                ..config
            };
            if was != in_memory || is_other {
                // Not on disk yet, or not any more.
                state.saved = 0;
            }
            (moved, deleted)
        };
        if passwords == Passwords::Never {
            shared.change(|history, _| history.drop_secrets());
        }
        if is_other {
            shared.save();
        }
        moved.and(deleted)
    }

    /// Stops keeping what is copied, for a while or until [`Engine::resume`]. This outlives a
    /// restart.
    pub fn pause(&self, time: Option<Duration>) -> Result<()> {
        let until = time.map(|time| (self.shared.clock)() + time.as_secs());
        self.shared.set_pause(Some(Pause { until }))
    }

    /// Keeps what is copied from now on.
    pub fn resume(&self) -> Result<()> {
        self.shared.set_pause(None)
    }

    /// Keeps the next copy of another application out of the history: one that this program asks
    /// for by pressing the copy shortcut, to read a selection. That is over after `within`, or when
    /// the result is dropped; what the user copies after that is kept as usual.
    ///
    /// Until then nothing of the primary selection is kept either. What was copied before this was
    /// called is, also if a slow application hands it over later. Nobody is told of what was skipped.
    ///
    /// Not [`Engine::pause`], which outlives the program and shows.
    pub fn skip_next(&self, within: Duration) -> SkipNext {
        let mut state = self.shared.state.lock();
        // Under the lock, so that no two are the same: a time is known by its start.
        let mut since = Instant::now();
        if let Some(last) = state.unrecorded.last() {
            since = since.max(last.since + Duration::from_nanos(1));
        }
        (state.unrecorded).retain(|time| time.until + LATE_NEWS > since);
        state.unrecorded.push(Unrecorded {
            since,
            until: since + within,
            copied: None,
        });
        SkipNext {
            shared: Arc::downgrade(&self.shared),
            since,
        }
    }

    /// Everything of an entry, ready for the clipboard.
    pub fn content(&self, id: EntryId) -> Result<Content> {
        self.content_of(&*self.entry(id)?)
    }

    /// Everything of an entry of a [`Snapshot`]. A secret has its mark, so that whoever puts it on the
    /// clipboard marks it again.
    pub fn content_of(&self, entry: &Entry) -> Result<Content> {
        if let Some(secret) = &entry.secret {
            return Ok(secret_content(secret.text()));
        }
        let mut content = Content::new();
        for format in &entry.formats {
            let data = match &format.blob {
                Some(blob) => self.shared.blobs.read(blob)?,
                None => entry.text.as_bytes().into(),
            };
            content.set(format.mime.clone(), data);
        }
        if entry.kind == Kind::Files {
            content.set(TEXT, entry.text.as_bytes());
        }
        Ok(content)
    }

    /// The whole text of an entry; the paths of files; nothing for an image. Also that of a secret,
    /// so what is to be shown goes through [`Entry::masked`] unless the user asked for it.
    pub fn text_of(&self, entry: &Entry) -> Result<String> {
        if let Some(secret) = &entry.secret {
            return Ok(secret.text().to_owned());
        }
        if entry.is_whole() {
            return Ok(entry.text.clone());
        }
        let text = entry.formats.iter().find(|format| format.mime == TEXT);
        match text.and_then(|format| format.blob.as_ref()) {
            Some(blob) => Ok(decode_text(&self.shared.blobs.read(blob)?)),
            None => Ok(entry.text.clone()),
        }
    }

    /// The thumbnail of an entry as PNG.
    pub fn thumbnail(&self, entry: &Entry) -> Result<Option<Arc<[u8]>>> {
        let picture = entry.picture.as_ref();
        picture
            .map(|picture| self.shared.blobs.read(&picture.thumbnail))
            .transpose()
    }

    /// The file of an image, if the history is on disk.
    pub fn image_file(&self, entry: &Entry) -> Option<PathBuf> {
        let image = (entry.formats.iter()).find(|format| format.mime.starts_with("image/"))?;
        self.shared.blobs.file(image.blob.as_ref()?)
    }

    /// The data of an image as it was copied.
    pub fn image(&self, entry: &Entry) -> Result<Option<Arc<[u8]>>> {
        let image = (entry.formats.iter()).find(|format| format.mime.starts_with("image/"));
        let blob = image.and_then(|format| format.blob.as_ref());
        blob.map(|blob| self.shared.blobs.read(blob)).transpose()
    }

    /// Decodes an image and makes it this large. `None` for an entry without one.
    pub fn scaled_image(&self, entry: &Entry, width: u32, height: u32) -> Result<Option<Pixels>> {
        let Some(data) = self.image(entry)? else {
            return Ok(None);
        };
        let image = upright(&data)
            .map_err(|error| ClipboardError::Content(std::io::Error::other(error)))?;
        let image = match (image.width(), image.height()) == (width, height) {
            true => image,
            false => image.thumbnail_exact(width.max(1), height.max(1)),
        };
        let image = image.into_rgba8();
        Ok(Some(Pixels {
            width: image.width(),
            height: image.height(),
            rgba: image.into_raw(),
        }))
    }

    fn entry(&self, id: EntryId) -> Result<Arc<Entry>> {
        let state = self.shared.state.lock();
        let entry = state.history.entry(id).cloned();
        entry.ok_or(ClipboardError::NoSuchEntry)
    }

    /// Notes that an entry was used, which moves it to the top.
    pub fn used(&self, id: EntryId) {
        let now = (self.shared.clock)();
        self.shared.change(|history, _| {
            history.used(id, now);
            true
        });
    }

    /// Adds content by hand, whatever is paused or turned off. Content with [`KDE_SECRET`] is a
    /// secret, which [`Passwords::Never`] refuses.
    pub fn add(&self, content: Content, app: Option<String>) -> Result<EntryId> {
        let is_secret = content.get(KDE_SECRET).is_some();
        if is_secret && self.config().passwords == Passwords::Never {
            return Err(ClipboardError::NotKept(Skipped::Sensitive));
        }
        let _adding = self.shared.adding.read();
        let entry = self.shared.entry_of(content, app)?;
        let entry = entry.ok_or(match is_secret {
            // An image, for example.
            true => ClipboardError::NotKept(Skipped::Sensitive),
            false => ClipboardError::Empty,
        })?;
        Ok(self.shared.add(entry))
    }

    /// Adds what is on the clipboard now, even while recording is paused. A secret is one here, too.
    pub fn capture(&self) -> Result<EntryId> {
        let backend = self.backend().ok_or(ClipboardError::Stopped)?;
        let current = backend.current()?;
        let config = self.config();
        if current.sensitive && config.passwords == Passwords::Never {
            return Err(ClipboardError::NotKept(Skipped::Sensitive));
        }
        if current.content.is_empty() {
            return Err(ClipboardError::Empty);
        }
        let types: Vec<String> = (current.content.formats().iter())
            .map(|format| format.mime.clone())
            .collect();
        let keep = Keep {
            text: true,
            images: true,
            files: true,
            ..config.keep
        };
        let mut content = Content::new();
        for want in choose(&types, &keep) {
            match current.content.get(&want.offered) {
                Some(data) if data.len() <= want.limit => content.set(want.mime, data.clone()),
                Some(_) if want.essential => {
                    return Err(ClipboardError::NotKept(Skipped::TooLarge));
                }
                _ => {}
            }
        }
        if current.sensitive {
            content.set(KDE_SECRET, *b"secret");
        }
        self.add(content, None)
    }

    /// Pins entries or unpins them.
    pub fn set_pinned(&self, ids: &[EntryId], pinned: bool) {
        self.shared.change(|history, _| {
            history.set_pinned(ids, pinned);
            true
        });
    }

    /// Moves a pinned entry by this many places.
    pub fn move_pin(&self, id: EntryId, by: isize) -> bool {
        self.shared.change(|history, _| history.move_pin(id, by))
    }

    /// Removes entries. Their files stay until the result is dropped, for [`Engine::restore`].
    pub fn remove(&self, ids: &[EntryId]) -> Removed {
        let mut removed = Removed::default();
        self.shared.change(|history, _| {
            removed = history.remove(ids);
            !removed.is_empty()
        });
        removed.era = self.shared.state.lock().era;
        removed
    }

    /// Puts removed entries back, unless something was [cleared](Engine::clear) since: that is for
    /// good.
    pub fn restore(&self, removed: Removed) {
        let era = self.shared.state.lock().era;
        if removed.era != era {
            return;
        }
        self.shared.change(|history, _| {
            history.restore(removed);
            true
        });
    }

    /// Whether a damaged index of an earlier run is still there, for repairing it by hand. It holds
    /// the texts of its entries.
    pub fn has_damaged_index(&self) -> bool {
        self.shared.store.has_set_aside()
    }

    /// Deletes the [damaged index](Engine::has_damaged_index) and the files that only it needs. This
    /// cannot be undone.
    pub fn delete_damaged_index(&self) -> Result<()> {
        let shared = &self.shared;
        let _adding = shared.adding.write();
        let _files = shared.files.lock();
        shared.store.delete_set_aside()?;
        shared.blobs.delete_strays();
        Ok(())
    }

    /// Removes everything, and keeps the pinned entries unless they are to go too. This cannot be undone: before this returns, every file is deleted that no entry
    /// needs, and with them a [damaged index](Engine::has_damaged_index).
    pub fn clear(&self, pinned: bool) -> Result<()> {
        let shared = &self.shared;
        let _adding = shared.adding.write();
        let mut live = HashSet::new();
        shared.change(|history, _| {
            drop(history.clear(pinned));
            live = (history.all())
                .flat_map(|entry| entry.blobs().map(|blob| blob.hash().to_owned()))
                .collect();
            true
        });
        {
            let mut state = shared.state.lock();
            state.skipped = None;
            state.era += 1;
        }
        shared.save();
        let deleted = {
            let _files = shared.files.lock();
            // A view may still hold the entries, which must not keep the files.
            shared.blobs.keep_only(&live);
            shared.store.delete_set_aside()
        };
        shared.bus.publish(Event::Status);
        deleted
    }

    /// Replaces the text of an entry. Its formatted versions go, because they have the old text.
    pub fn edit(&self, id: EntryId, text: &str) -> Result<()> {
        if !self.entry(id)?.is_editable() {
            return Err(ClipboardError::NoText(
                "only the text of an entry can be edited",
            ));
        }
        let _adding = self.shared.adding.read();
        let new = self.shared.entry_of(Content::text(text), None)?;
        let new = new.ok_or(ClipboardError::NoText("the text cannot be empty"))?;
        let mut found = Ok(());
        self.shared.change(|history, _| {
            // The text may be one that is there already.
            let mut twins = history.entries().iter();
            let twin = twins.find(|entry| entry.id != id && entry.digest == new.digest);
            let twin = twin.map(|entry| entry.id);
            found = history.change(id, |entry| {
                entry.kind = new.kind;
                entry.text = new.text;
                entry.text_size = new.text_size;
                entry.formats = new.formats;
                entry.digest = new.digest;
                entry.color = new.color;
            });
            if found.is_ok()
                && let Some(twin) = twin
            {
                drop(history.remove(&[twin]));
            }
            found.is_ok()
        });
        found
    }

    /// Sets the note of an entry.
    pub fn set_note(&self, id: EntryId, note: &str) -> Result<()> {
        let mut found = Ok(());
        self.shared.change(|history, _| {
            found = history.change(id, |entry| entry.note = note.trim().to_owned());
            found.is_ok()
        });
        found
    }

    /// Several entries as one content, in this order: their texts with `separator` between them, or
    /// one list of files if all are files. It is a secret if one of them is.
    pub fn merged(&self, ids: &[EntryId], separator: &str) -> Result<Content> {
        let entries = self.shared.state.lock().history.by_ids(ids);
        let texts = entries.iter().filter(|entry| entry.has_text());
        let texts = texts.map(|entry| self.text_of(entry));
        let texts = texts.collect::<Result<Vec<_>>>()?;
        if texts.len() < 2 {
            return Err(ClipboardError::NoText(
                "merging takes two or more entries with text",
            ));
        }
        if !entries.iter().all(|entry| entry.kind == Kind::Files) {
            let text = texts.join(separator);
            return Ok(match entries.iter().any(|entry| entry.is_secret()) {
                true => secret_content(&text),
                false => Content::text(text),
            });
        }
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in &entries {
            for file in self.content_of(entry)?.files().unwrap_or_default() {
                if !files.contains(&file) {
                    files.push(file);
                }
            }
        }
        Ok(Content::new().with(URIS, uris_of(&files).into_bytes()))
    }

    /// Makes one entry of several; see [`Engine::merged`]. The originals stay.
    pub fn merge(&self, ids: &[EntryId], separator: &str) -> Result<EntryId> {
        self.add(self.merged(ids, separator)?, None)
    }

    /// Writes entries into one file that [`Engine::import`] reads, with everything they have.
    /// Secrets are left out: the file is for others. Returns how many it wrote.
    pub fn export(&self, file: &Path, ids: &[EntryId]) -> Result<usize> {
        let entries = self.shared.state.lock().history.by_ids(ids);
        let entries = entries.into_iter().filter(|entry| !entry.is_secret());
        let entries = entries.map(|entry| {
            let content = self.content_of(&entry)?;
            Ok((entry, content))
        });
        let entries = entries.collect::<Result<Vec<_>>>()?;
        archive::write(file, &entries)?;
        Ok(entries.len())
    }

    /// Adds the entries of a file to the pinned ones, without those that are there already. Returns how many it added.
    pub fn import(&self, file: &Path) -> Result<usize> {
        let items = archive::read(file)?;
        let _adding = self.shared.adding.read();
        let mut new = Vec::new();
        for item in items {
            if let Some(mut entry) = self.shared.entry_of(item.content, item.app)? {
                entry.note = item.note;
                entry.copied = item.copied.min((self.shared.clock)());
                new.push(entry);
            }
        }
        let mut added = 0;
        self.shared.change(|history, _| {
            added = history.add_pinned(new);
            added > 0
        });
        Ok(added)
    }

    /// Saves now what was changed. For tests, and before something that may not return.
    pub fn flush(&self) {
        self.shared.save();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    /// Changes the history and tells everybody, if `change` says that it did.
    fn change(&self, change: impl FnOnce(&mut History, &Config) -> bool) -> bool {
        let changed = {
            let mut state = self.state.lock();
            let State {
                history, config, ..
            } = &mut *state;
            let changed = change(history, config);
            if changed {
                state.revision += 1;
                state.size = state.history.size();
            }
            changed
        };
        if changed {
            self.bus.publish(Event::Changed);
            // Without the saver, stopping saves.
            let _ = self.wake.send(Wake::Changed);
        }
        changed
    }

    /// Drops what the limits do not allow.
    fn trim(&self) {
        let now = (self.clock)();
        self.change(|history, config| history.trim(&config.limits, now) > 0);
    }

    /// [`Self::trim`], if the limits hold already; see [`History::is_joined`].
    fn trim_unless_joined(&self) {
        if !self.state.lock().history.is_joined() {
            self.trim();
        }
    }

    fn add(&self, entry: Entry) -> EntryId {
        let mut id = EntryId::default();
        let now = (self.clock)();
        self.change(|history, config| {
            id = history.add(entry);
            history.end_joined();
            history.trim(&config.limits, now);
            true
        });
        id
    }

    fn set_pause(&self, paused: Option<Pause>) -> Result<()> {
        self.state.lock().paused = paused;
        self.bus.publish(Event::Status);
        // The saver waits for the end of it.
        let _ = self.wake.send(Wake::Changed);
        let _files = self.files.lock();
        self.store.save_pause(paused)
    }

    /// Goes on if the time of a pause is over.
    fn end_pause(&self) {
        let now = (self.clock)();
        let paused = self.state.lock().paused;
        let is_over = paused
            .and_then(|pause| pause.until)
            .is_some_and(|at| at <= now);
        if is_over && let Err(error) = self.set_pause(None) {
            log::warn!("cannot save that the clipboard history goes on: {error}");
        }
    }

    fn skip(&self, why: Skipped) {
        // A log or a screen that says when a password was copied says too much.
        if why != Skipped::Sensitive && why != Skipped::IgnoredApp {
            self.state.lock().skipped = Some((why, (self.clock)()));
            self.bus.publish(Event::Status);
        }
    }

    fn keep_saving(&self, woken: &Receiver<Wake>) {
        let mut save_at: Option<Instant> = None;
        loop {
            let now = Instant::now();
            let pause = self.state.lock().paused.and_then(|pause| pause.until);
            let pause = pause.map(|at| {
                let left = at.saturating_sub((self.clock)()).max(1);
                now + Duration::from_secs(left).min(AGE_CHECK)
            });
            let next = [save_at, pause, Some(now + AGE_CHECK)];
            let next = next.into_iter().flatten().min().unwrap_or(now + AGE_CHECK);
            match woken.recv_deadline(next) {
                Ok(Wake::Changed) => {
                    save_at.get_or_insert(now + SAVE_AFTER);
                    continue;
                }
                Ok(Wake::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.end_pause();
            if save_at.is_some_and(|at| at <= Instant::now()) {
                save_at = None;
                self.save();
            } else {
                self.trim_unless_joined();
                // What a view held during the last save may be free now.
                if save_at.is_none() {
                    self.blobs.sweep();
                }
            }
        }
    }

    /// Saves if there is something new, then deletes the files that nothing needs any more.
    fn save(&self) {
        let _files = self.files.lock();
        let (mut history, revision, in_memory, passwords) = {
            let state = self.state.lock();
            if state.saved == state.revision {
                return;
            }
            let Config {
                in_memory,
                passwords,
                ..
            } = state.config;
            (state.history.clone(), state.revision, in_memory, passwords)
        };
        if passwords != Passwords::Always {
            history.drop_secrets();
        }
        let saved = match in_memory {
            true => Ok(()),
            false => self.store.save(&history),
        };
        drop(history);
        let was_failing = {
            let mut state = self.state.lock();
            if saved.is_ok() {
                state.saved = revision;
            }
            std::mem::replace(&mut state.save_failed, saved.is_err())
        };
        match saved {
            Ok(()) => {
                self.blobs.sweep();
                if was_failing {
                    self.bus.publish(Event::Saved);
                }
            }
            Err(error) if !was_failing => {
                log::warn!("cannot save the clipboard history: {error}");
                self.bus.publish(Event::NotSaved(error.to_string()));
            }
            Err(_) => {}
        }
    }

    /// Makes an entry of content. `None` if there is nothing in it that anybody would paste.
    fn entry_of(&self, content: Content, app: Option<String>) -> Result<Option<Entry>> {
        let is_secret = content.get(KDE_SECRET).is_some();
        let mut content = content.without_notes();
        if content.get(TEXT).is_none()
            && content.image().is_none()
            && content.get(URIS).is_none()
            && let Some(html) = content.get(HTML)
        {
            let text = content::text_of_html(&decode_text(html));
            content.set(TEXT, text.into_bytes());
        }
        if is_secret {
            return Ok(self.secret_of(&content, app));
        }
        let files = content.files();
        if files.is_none() && content.get(URIS).is_some() {
            // Links; the text has them as well, or gets them here.
            if content
                .plain_text()
                .is_none_or(|text| text.trim().is_empty())
                && let Some(uris) = content.get(URIS)
            {
                let uris = decode_text(uris).trim().replace("\r\n", "\n");
                content.set(TEXT, uris.into_bytes());
            }
            content.remove(URIS);
        }
        let kind = Kind::of(&content);
        let text = match (&files, kind) {
            (Some(files), _) => {
                content.remove(TEXT);
                let paths = files.iter().map(|file| file.to_string_lossy());
                paths.collect::<Vec<_>>().join("\n")
            }
            (None, Kind::Image) => {
                content.remove(TEXT);
                String::new()
            }
            (None, _) => content.plain_text().unwrap_or_default(),
        };
        if kind != Kind::Image && text.trim().is_empty() {
            return Ok(None);
        }
        let digest = match (kind, content.image()) {
            (Kind::Image, Some(image)) => hash_of(&image.data),
            (Kind::Files, _) => hash_of(format!("files\n{text}").as_bytes()),
            _ => hash_of(text.as_bytes()),
        };
        let mut formats = Vec::new();
        for format in content.formats() {
            // A short text is in the index, once.
            let blob = if format.mime == TEXT && text.len() <= INLINE_TEXT {
                None
            } else if format.mime == TEXT {
                Some(self.blobs.put(&text.as_bytes().into())?)
            } else {
                Some(self.blobs.put(&format.data)?)
            };
            let mime = format.mime.clone();
            formats.push(StoredFormat { mime, blob });
        }
        let picture = match (kind, content.image()) {
            (Kind::Image, Some(image)) => self.picture(&image.data)?,
            _ => None,
        };
        let start = match &files {
            // The paths are only here, so they are here whole.
            Some(_) => text.as_str(),
            None => start_of(&text, INLINE_TEXT),
        };
        Ok(Some(Entry {
            id: EntryId::default(),
            kind,
            text: start.to_owned(),
            text_size: text.len() as u64,
            formats,
            digest,
            app,
            note: String::new(),
            copied: (self.clock)(),
            copies: 1,
            picture,
            color: (kind == Kind::Color).then(|| parse_color(&text)).flatten(),
            secret: None,
        }))
    }

    /// Makes an entry of a secret, whose text is nowhere but in [`Entry::secret`]: not in a file of
    /// its own either. Only texts are kept, without their formatting. Of the text there is a digest
    /// that is the one of the same text without a mark, so that copying it once more shows nothing.
    fn secret_of(&self, content: &Content, app: Option<String>) -> Option<Entry> {
        let text = content.plain_text()?;
        if text.trim().is_empty() {
            return None;
        }
        Some(Entry {
            id: EntryId::default(),
            kind: Kind::Text,
            text: String::new(),
            text_size: 0,
            formats: Vec::new(),
            digest: hash_of(text.as_bytes()),
            app,
            note: String::new(),
            copied: (self.clock)(),
            copies: 1,
            picture: None,
            color: None,
            secret: Some(Secret::new(&text)),
        })
    }

    /// Measures an image and makes its thumbnail. `None` if it is of a kind that cannot be decoded
    /// here, or damaged; it can be pasted all the same.
    fn picture(&self, data: &[u8]) -> Result<Option<Picture>> {
        let image = match upright(data) {
            Ok(image) => image,
            Err(error) => {
                log::debug!("an image on the clipboard cannot be shown: {error}");
                return Ok(None);
            }
        };
        let (width, height) = (image.width(), image.height());
        let small = if width.max(height) > THUMBNAIL {
            image.thumbnail(THUMBNAIL, THUMBNAIL)
        } else {
            image
        };
        let small = match small.color().has_alpha() {
            true => image::DynamicImage::ImageRgba8(small.into_rgba8()),
            false => image::DynamicImage::ImageRgb8(small.into_rgb8()),
        };
        let mut png = std::io::Cursor::new(Vec::new());
        if let Err(error) = small.write_to(&mut png, image::ImageFormat::Png) {
            log::warn!("cannot make a thumbnail: {error}");
            return Ok(None);
        }
        let thumbnail = self.blobs.put(&png.into_inner().into())?;
        Ok(Some(Picture {
            width,
            height,
            thumbnail,
        }))
    }
}

/// Decodes an image and turns it as it says, which photos from a phone do.
fn upright(data: &[u8]) -> image::ImageResult<image::DynamicImage> {
    use image::ImageDecoder as _;
    let reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    // Only `ImageReader::decode` looks at this itself.
    image::Limits::default().reserve(decoder.total_bytes())?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// A text with the mark of a secret.
fn secret_content(text: &str) -> Content {
    Content::text(text).with(KDE_SECRET, *b"secret")
}

/// The rules about what is kept, applied to what the backend reports.
struct Recorder {
    /// The backend holds this, and the engine holds the backend.
    shared: std::sync::Weak<Shared>,
}

impl Recorder {
    fn has(offer: &Offer, role: Role) -> bool {
        offer.types.iter().any(|mime| Role::of(mime) == role)
    }

    fn is_secret(offer: &Offer) -> bool {
        offer.sensitive || Self::has(offer, Role::Secret)
    }

    fn wants(shared: &Shared, offer: &Offer) -> Result<Vec<Want>, Skipped> {
        // Nobody copied anything. What the user did copy was reported when it happened, and kept or
        // not: something that was removed, or came from an ignored application, stays away.
        if offer.is_reoffer() {
            return Ok(Vec::new());
        }
        let is_skipped = {
            let mut state = shared.state.lock();
            let mut times = state.unrecorded.iter_mut();
            times.any(|time| time.covers(offer.selection, offer.at))
        };
        if is_skipped {
            return Ok(Vec::new());
        }
        shared.end_pause();
        let is_secret = Self::is_secret(offer);
        let (mut keep, ignored) = {
            let state = shared.state.lock();
            if offer.selection == Selection::Primary && !state.config.primary {
                return Ok(Vec::new());
            }
            // Whatever the reason, nobody is told that there was a secret.
            if is_secret && (state.paused.is_some() || state.config.passwords == Passwords::Never) {
                return Err(Skipped::Sensitive);
            }
            if state.paused.is_some() {
                return Err(Skipped::Paused);
            }
            (state.config.keep.clone(), state.config.ignored.clone())
        };
        let Focus { app, before } = &offer.source;
        let is_ignored = match is_secret {
            true => is_ignored_for_secrets,
            false => is_ignored,
        };
        if (app.iter().chain(before)).any(|app| is_ignored(&ignored, app)) {
            return Err(Skipped::IgnoredApp);
        }
        if is_secret {
            // A password is a text, and how it looks does not matter.
            (keep.formatted, keep.images, keep.files) = (false, false, false);
            return Ok(choose(&offer.types, &keep));
        }
        let wants = choose(&offer.types, &keep);
        if wants.is_empty() && !offer.types.is_empty() {
            return Err(Skipped::Kind);
        }
        Ok(wants)
    }
}

impl Sink for Recorder {
    fn focus(&self) -> Focus {
        let shared = self.shared.upgrade();
        shared.map(|shared| (shared.focused)()).unwrap_or_default()
    }

    fn offered(&self, offer: &Offer) -> Vec<Want> {
        let Some(shared) = self.shared.upgrade() else {
            return Vec::new();
        };
        Self::wants(&shared, offer).unwrap_or_else(|why| {
            shared.skip(why);
            Vec::new()
        })
    }

    fn received(&self, offer: &Offer, received: Vec<Received>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let is_secret = Self::is_secret(offer);
        let keep = {
            // It may have been paused while a slow application handed it over.
            let state = shared.state.lock();
            if state.paused.is_some() || (is_secret && state.config.passwords == Passwords::Never) {
                return;
            }
            state.config.keep.clone()
        };
        let mut content = Content::new();
        for Received { want, data } in received {
            match data {
                Ok(data) => content.set(want.mime, data),
                Err(unread) if want.essential => {
                    if unread == crate::backend::Unread::TooLarge && !is_secret {
                        shared.skip(Skipped::TooLarge);
                    }
                    return;
                }
                Err(_) => {}
            }
        }
        // What only the content tells: a list of links is text, not files.
        let is_files = content.files().is_some();
        let is_kept = match Kind::of(&content) {
            Kind::Files => keep.files,
            Kind::Image => keep.images,
            _ if is_files => keep.files,
            _ => keep.text,
        };
        if is_secret {
            content.set(KDE_SECRET, *b"secret");
        } else if !is_kept {
            return shared.skip(Skipped::Kind);
        }
        let app = offer.source.app.as_ref().map(|app| app.name.clone());
        let _adding = shared.adding.read();
        match shared.entry_of(content, app.filter(|name| !name.is_empty())) {
            Ok(Some(entry)) => {
                shared.add(entry);
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("cannot keep what was copied: {error}");
                shared.bus.publish(Event::NotSaved(error.to_string()));
            }
        }
    }

    fn lost(&self, error: ClipboardError) {
        if let Some(shared) = self.shared.upgrade() {
            log::warn!("the clipboard is not watched any longer: {error}");
            shared.backend.lock().take();
            shared.bus.publish(Event::Lost(error.to_string()));
            shared.bus.publish(Event::Status);
        }
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
