//! The plugin's side of the link: a server for one app at a time.
//!
//! A thread waits for apps, and one more talks to the app that is connected. While nobody is
//! connected there is only the first, it sleeps in the system, and [`Server::publish`] is one
//! atomic load. Whoever connects while an app is there is told so at once. No function here waits
//! for the app: state and events are handed to its thread, media goes into shared memory or is
//! dropped.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use crate::{
    clock,
    endpoint::Endpoint,
    protocol::{
        self, ClientMessage, Decoder, MAGIC, Media, ProtocolError, RefuseReason, RingLayout,
        ServerMessage, Snapshot, StreamKey, VERSIONS,
    },
    ring::{Format, Push, RingError, RingWriter},
    sys::{Doorbell, Handles, Listener, Received, SendHandle, SharedMemory, Stream, Waker},
};

/// Pictures a ring holds. The app takes them out within a fraction of a frame's time.
const VIDEO_SLOTS: u32 = 4;
/// Pieces of sound a ring holds, more than half a second in usual sizes.
const AUDIO_SLOTS: u32 = 64;
/// Smallest slot for sound: 85 ms of 48 kHz mono in 16 bit.
const AUDIO_SLOT: usize = 8 << 10;
/// The app has to introduce itself within this time.
const HANDSHAKE: Duration = Duration::from_secs(3);
/// Between attempts to listen while the address is taken, by a second Discord for example.
const RETRY: Duration = Duration::from_secs(5);

/// How a [`Server`] is set up.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Where to listen.
    pub endpoint: Endpoint,
    /// Version of the plugin, for the app.
    pub plugin: String,
}

/// What became of a piece of media.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    /// On its way to the app.
    Sent,
    /// The app is too slow; dropped.
    Dropped,
    /// Nobody asked for this stream.
    NotWanted,
    /// The producer called it off.
    Nothing,
    /// There is no shared memory for it. Logged once per connection.
    Failed,
}

/// How the link is doing, for the settings page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkStatus {
    /// Name of the connected app.
    pub client: Option<String>,
    /// Why nobody can connect.
    pub error: Option<String>,
}

struct Ring {
    id: u32,
    slot_size: usize,
    writer: Arc<Mutex<RingWriter>>,
}

enum Announcement {
    Open {
        id: u32,
        stream: StreamKey,
        layout: RingLayout,
        memory: Arc<SharedMemory>,
    },
    Close {
        id: u32,
    },
}

#[derive(Default)]
struct Inner {
    snapshot: Arc<Snapshot>,
    snapshot_changed: bool,
    speaking: BTreeSet<String>,
    speaking_news: Vec<ServerMessage>,
    wanted: BTreeSet<StreamKey>,
    rings: BTreeMap<StreamKey, Ring>,
    ring_news: VecDeque<Announcement>,
    last_ring: u32,
    doorbell: Option<Arc<Doorbell>>,
    complained: bool,
    /// Logged already.
    last_refusal: Option<String>,
    status: LinkStatus,
}

/// A connected app.
struct Session {
    stream: Stream,
    decoder: Decoder,
    handles: Handles,
}

struct Shared {
    config: ServerConfig,
    inner: Mutex<Inner>,
    connected: AtomicBool,
    stop: AtomicBool,
    /// Wakes the thread that talks to the app.
    waker: Waker,
    /// Wakes the thread that waits for apps.
    door: Waker,
    on_change: Box<dyn Fn() + Send + Sync>,
}

/// Offers sources to the app. Dropping it disconnects and stops the threads.
pub struct Server {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("config", &self.shared.config)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Starts listening. An address that is taken is tried again every few seconds; see
    /// [`Server::status`]. `on_change` runs on the server's thread whenever the app came, left
    /// or changed what it wants, and should only pass that on.
    pub fn start(
        config: ServerConfig,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            config,
            inner: Mutex::default(),
            connected: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            waker: Waker::new()?,
            door: Waker::new()?,
            on_change: Box::new(on_change),
        });
        let thread = std::thread::Builder::new()
            .name("rizzy-deck-link".into())
            .spawn({
                let shared = shared.clone();
                move || shared.run()
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Whether an app is connected.
    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::Acquire)
    }

    /// How the link is doing.
    pub fn status(&self) -> LinkStatus {
        self.shared.lock().status.clone()
    }

    /// The media the app wants; empty while there is none.
    pub fn wanted(&self) -> BTreeSet<StreamKey> {
        if self.is_connected() {
            self.shared.lock().wanted.clone()
        } else {
            BTreeSet::new()
        }
    }

    /// Replaces the state. The app is told if it differs from the last one.
    pub fn set_state(&self, snapshot: Snapshot) {
        let mut inner = self.shared.lock();
        if *inner.snapshot == snapshot {
            return;
        }
        inner.snapshot = Arc::new(snapshot);
        inner.snapshot_changed = true;
        drop(inner);
        self.wake_if_connected();
    }

    /// Tells that somebody began or stopped speaking. Repetitions are ignored.
    pub fn set_speaking(&self, user_id: &str, speaking: bool) {
        let mut inner = self.shared.lock();
        let changed = if speaking {
            inner.speaking.insert(user_id.to_owned())
        } else {
            inner.speaking.remove(user_id)
        };
        if !changed || !self.is_connected() {
            return;
        }
        inner.speaking_news.push(ServerMessage::Speaking {
            user_id: user_id.to_owned(),
            speaking,
            at_ns: clock::now_ns(),
        });
        drop(inner);
        self.shared.waker.wake();
    }

    /// Offers `len` bytes of media, captured at `ts_ns` by [`crate::clock`]. If the app wants
    /// them and keeps up, `fill` puts them right into the shared memory; it may find old data
    /// there, and returns `false` to call it off. Never waits for the app.
    ///
    /// Calls for the same stream must not overlap, or their order is lost.
    pub fn publish(
        &self,
        stream: &StreamKey,
        format: Format,
        ts_ns: u64,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> bool,
    ) -> Published {
        if !self.is_connected() {
            return Published::NotWanted;
        }
        let (writer, doorbell) = {
            let mut inner = self.shared.lock();
            let Some(doorbell) = inner.doorbell.clone() else {
                return Published::NotWanted;
            };
            if !inner.wanted.contains(stream) {
                return Published::NotWanted;
            }
            let fits = |ring: &&Ring| ring.slot_size >= len;
            let writer = match inner.rings.get(stream).filter(fits) {
                Some(ring) => ring.writer.clone(),
                None => match inner.open_ring(stream, len) {
                    Ok(writer) => {
                        self.shared.waker.wake();
                        writer
                    }
                    Err(e) => {
                        if !std::mem::replace(&mut inner.complained, true) {
                            log::warn!("no room to pass {} through: {e}", stream.source);
                        }
                        return Published::Failed;
                    }
                },
            };
            (writer, doorbell)
        };
        let push = lock(&writer).push(format, ts_ns, len, fill);
        match push {
            Push::Written => {
                doorbell.ring();
                Published::Sent
            }
            Push::Full => Published::Dropped,
            Push::Nothing => Published::Nothing,
            Push::TooLarge => Published::Failed,
        }
    }

    fn wake_if_connected(&self) {
        if self.is_connected() {
            self.shared.waker.wake();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.waker.wake();
        self.shared.door.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    fn open_ring(
        &mut self,
        stream: &StreamKey,
        len: usize,
    ) -> Result<Arc<Mutex<RingWriter>>, RingError> {
        let (slots, size) = match stream.media {
            Media::Video => (VIDEO_SLOTS, len),
            Media::Audio => (AUDIO_SLOTS, len.max(AUDIO_SLOT)),
        };
        let layout = RingLayout {
            slots,
            slot_size: u32::try_from(size).unwrap_or(u32::MAX),
        };
        let writer = RingWriter::create(layout)?;
        self.last_ring += 1;
        let id = self.last_ring;
        // `RingOpen` replaces the previous ring of the stream.
        self.ring_news.push_back(Announcement::Open {
            id,
            stream: stream.clone(),
            layout,
            memory: writer.memory(),
        });
        let writer = Arc::new(Mutex::new(writer));
        let ring = Ring {
            id,
            slot_size: size,
            writer: writer.clone(),
        };
        self.rings.insert(stream.clone(), ring);
        Ok(writer)
    }

    fn want(&mut self, streams: Vec<StreamKey>) {
        self.wanted = streams.into_iter().collect();
        let (wanted, news) = (&self.wanted, &mut self.ring_news);
        self.rings.retain(|stream, ring| {
            let keep = wanted.contains(stream);
            if !keep {
                news.push_back(Announcement::Close { id: ring.id });
            }
            keep
        });
    }

    fn disconnect(&mut self) {
        self.wanted.clear();
        self.rings.clear();
        self.ring_news.clear();
        self.speaking_news.clear();
        self.doorbell = None;
        self.complained = false;
        self.status.client = None;
    }
}

/// Why a connection ended.
#[derive(Debug, thiserror::Error)]
enum LinkError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error("{0}")]
    Refused(String),
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn set_error(&self, error: Option<String>) {
        let mut inner = self.lock();
        if inner.status.error == error {
            return;
        }
        if let Some(error) = &error {
            log::warn!("{error}");
        }
        inner.status.error = error;
        drop(inner);
        (self.on_change)();
    }

    /// Lets apps in. The threads that talk to them end before this returns.
    fn run(&self) {
        std::thread::scope(|scope| {
            while !self.stopping() {
                let listener = match Listener::bind(&self.config.endpoint) {
                    Ok(listener) => listener,
                    Err(e) => {
                        let address = self.config.endpoint.address().display();
                        self.set_error(Some(match e.kind() {
                            io::ErrorKind::AddrInUse => {
                                format!("another Discord already listens on {address}")
                            }
                            _ => format!("cannot listen on {address}: {e}"),
                        }));
                        self.door.wait(Some(RETRY));
                        continue;
                    }
                };
                self.set_error(None);
                while !self.stopping() {
                    match listener.accept(&self.door, None) {
                        Ok(Some(stream)) => match self.admit(stream) {
                            Ok(Some(session)) => {
                                let spawned = std::thread::Builder::new()
                                    .name("rizzy-deck-app".into())
                                    .spawn_scoped(scope, move || self.serve(session));
                                if let Err(e) = spawned {
                                    log::warn!("cannot start a thread for rizzy-deck: {e}");
                                    self.disconnect();
                                }
                            }
                            Ok(None) => {}
                            Err(LinkError::Refused(message)) => self.log_refusal(message),
                            // Somebody who left again, which happens.
                            Err(e) => log::debug!("connection ended early: {e}"),
                        },
                        Ok(None) => {}
                        Err(e) => {
                            self.set_error(Some(format!("cannot accept connections: {e}")));
                            self.door.wait(Some(RETRY));
                            break;
                        }
                    }
                }
            }
        });
    }

    /// An app that is refused comes again and again.
    fn log_refusal(&self, message: String) {
        let mut inner = self.lock();
        if inner.last_refusal.as_ref() != Some(&message) {
            log::warn!("connection turned down: {message}");
            inner.last_refusal = Some(message);
        }
    }

    /// Talks to somebody new until it is clear who that is. `None` if they left again or there is
    /// an app already.
    fn admit(&self, mut stream: Stream) -> Result<Option<Session>, LinkError> {
        let mut decoder = Decoder::default();
        let mut handles = Handles::new();
        let Some((version, client)) = self.greet(&mut stream, &mut decoder, &mut handles)? else {
            return Ok(None);
        };
        if self.connected.load(Ordering::Acquire) {
            let other = self.lock().status.client.clone().unwrap_or_default();
            let message = format!("another app is connected to the plugin: {other}");
            log::debug!("{client} was turned down, {message}");
            self.refuse(&mut stream, message, RefuseReason::Busy)?;
            return Ok(None);
        }
        let doorbell = Arc::new(Doorbell::new()?);
        let (name, handle) = doorbell.handle();
        let welcome = protocol::encode(&ServerMessage::Welcome {
            version,
            plugin: self.config.plugin.clone(),
            pid: std::process::id(),
            doorbell: name,
        })?;
        stream.send(&welcome, &handle.into_iter().collect::<Vec<_>>())?;
        log::info!("{client} connected");
        let mut inner = self.lock();
        inner.status.client = Some(client);
        inner.last_refusal = None;
        inner.doorbell = Some(doorbell);
        inner.snapshot_changed = true;
        let at_ns = clock::now_ns();
        inner.speaking_news = inner
            .speaking
            .iter()
            .map(|user_id| ServerMessage::Speaking {
                user_id: user_id.clone(),
                speaking: true,
                at_ns,
            })
            .collect();
        self.connected.store(true, Ordering::Release);
        Ok(Some(Session {
            stream,
            decoder,
            handles,
        }))
    }

    /// The thread of the connected app.
    fn serve(&self, session: Session) {
        (self.on_change)();
        let result = self.talk(session);
        self.disconnect();
        if let Err(e) = result {
            log::warn!("connection ended: {e}");
        }
    }

    fn disconnect(&self) {
        let mut inner = self.lock();
        inner.disconnect();
        // Under the lock: the next app may be let in as soon as this is known.
        self.connected.store(false, Ordering::Release);
        drop(inner);
        log::info!("rizzy-deck disconnected");
        (self.on_change)();
    }

    fn talk(&self, session: Session) -> Result<(), LinkError> {
        let Session {
            mut stream,
            mut decoder,
            mut handles,
        } = session;
        while !self.stopping() {
            self.send_news(&mut stream)?;
            // The app has no reason to send any.
            handles.clear();
            while let Some(message) = decoder.message::<ClientMessage>()? {
                if let ClientMessage::Want { streams } = message {
                    self.lock().want(streams);
                    (self.on_change)();
                }
            }
            let got = stream.receive(decoder.buffer(), &mut handles, &self.waker, None)?;
            if got == Received::Closed {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Waits for the introduction. `None` if the app left again.
    fn greet(
        &self,
        stream: &mut Stream,
        decoder: &mut Decoder,
        handles: &mut Handles,
    ) -> Result<Option<(u16, String)>, LinkError> {
        let until = Instant::now() + HANDSHAKE;
        let hello = loop {
            if let Some(message) = decoder.message::<ClientMessage>()? {
                break message;
            }
            let left = until.saturating_duration_since(Instant::now());
            if self.stopping() || left.is_zero() {
                return Ok(None);
            }
            let got = stream.receive(decoder.buffer(), handles, &self.door, Some(left))?;
            if got == Received::Closed {
                return Ok(None);
            }
        };
        let ClientMessage::Hello {
            magic,
            versions,
            client,
        } = hello
        else {
            return Err(LinkError::Refused("a client did not say hello".into()));
        };
        if magic != MAGIC {
            return Err(LinkError::Refused("a client speaks something else".into()));
        }
        if let Some(version) = VERSIONS.common(versions) {
            return Ok(Some((version, client)));
        }
        let message = format!(
            "{client} speaks versions {} to {} of the protocol, the plugin {} to {}; update the \
             older one",
            versions.min, versions.max, VERSIONS.min, VERSIONS.max
        );
        self.refuse(stream, message.clone(), RefuseReason::Version)?;
        Err(LinkError::Refused(message))
    }

    fn refuse(
        &self,
        stream: &mut Stream,
        message: String,
        reason: RefuseReason,
    ) -> Result<(), LinkError> {
        let refusal = protocol::encode(&ServerMessage::Refuse {
            message,
            versions: VERSIONS,
            reason,
        })?;
        stream.send(&refusal, &[])?;
        // Hanging up first would throw the message away on Windows.
        let until = Instant::now() + Duration::from_secs(1);
        while !self.stopping() {
            let left = until.saturating_duration_since(Instant::now());
            let mut ignored = Vec::new();
            if left.is_zero()
                || stream.receive(&mut ignored, &mut Handles::new(), &self.door, Some(left))?
                    == Received::Closed
            {
                break;
            }
        }
        Ok(())
    }

    fn send_news(&self, stream: &mut Stream) -> Result<(), LinkError> {
        let (snapshot, speaking, rings) = {
            let mut inner = self.lock();
            let changed = std::mem::take(&mut inner.snapshot_changed);
            (
                changed.then(|| inner.snapshot.clone()),
                std::mem::take(&mut inner.speaking_news),
                std::mem::take(&mut inner.ring_news),
            )
        };
        if let Some(snapshot) = snapshot {
            let message = ServerMessage::State(Snapshot::clone(&snapshot));
            stream.send(&protocol::encode(&message)?, &[])?;
        }
        for message in speaking {
            stream.send(&protocol::encode(&message)?, &[])?;
        }
        for news in rings {
            match news {
                Announcement::Open {
                    id,
                    stream: key,
                    layout,
                    memory,
                } => {
                    let (name, handle) = memory.handle();
                    let message = protocol::encode(&ServerMessage::RingOpen {
                        ring: id,
                        stream: key,
                        layout,
                        memory: name,
                    })?;
                    let handles: Vec<SendHandle<'_>> = handle.into_iter().collect();
                    stream.send(&message, &handles)?;
                }
                Announcement::Close { id } => {
                    let message = protocol::encode(&ServerMessage::RingClose { ring: id })?;
                    stream.send(&message, &[])?;
                }
            }
        }
        Ok(())
    }
}
