//! The app's side of the link.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use deck_core::{
    bus::{Bus, LossySender, lossy_channel},
    flume,
    media::{
        AUDIO_CAPACITY, AudioChunk, AudioFormat, AudioRx, MediaClock, PixelFormat, SourceId,
        VIDEO_CAPACITY, VideoFrame, VideoRx,
    },
};

use crate::{
    clock,
    endpoint::Endpoint,
    events::{self, DiscordSource, Event},
    protocol::{
        self, Call, ClientMessage, Decoder, MAGIC, Media, Participant, ProtocolError, RefuseReason,
        ServerMessage, Snapshot, StreamKey, TapStatus, VERSIONS, parse_source_id,
    },
    ring::{Format, Item, RingReader},
    sys::{DoorbellWaiter, Handles, Received, Stream, Waker},
};

/// The plugin answers within this time.
const HANDSHAKE: Duration = Duration::from_secs(3);
/// How often dropped channels are noticed.
const TICK: Duration = Duration::from_secs(1);
/// Longest time the media thread sleeps while there are rings.
const MEDIA_TICK: Duration = Duration::from_millis(100);
/// Events a subscriber can be behind.
const EVENT_CAPACITY: usize = 1024;

/// How a [`Receiver`] is set up.
#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// Where the plugin listens.
    pub endpoint: Endpoint,
    /// Name and version of this app, shown on the plugin's settings page.
    pub client: String,
    /// Between attempts to connect.
    pub retry: Duration,
}

impl ReceiverConfig {
    /// The usual address.
    pub fn new(client: impl Into<String>) -> io::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::resolve()?,
            client: client.into(),
            retry: Duration::from_secs(1),
        })
    }
}

/// How the connection to the plugin is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Nobody answers, or another app is connected to the plugin. Trying again until that
    /// changes.
    Searching {
        /// Why the last attempt failed.
        reason: String,
    },
    /// The plugin is there, but speaks another version of the protocol.
    Incompatible {
        /// What to do, for the user.
        message: String,
    },
    /// Connected.
    Connected {
        /// Version of the plugin.
        plugin: String,
        /// Discord's process id.
        pid: u32,
    },
}

/// Why a source cannot be opened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    /// The id does not belong to this crate.
    #[error("{0} is not a Discord source")]
    NotDiscord(SourceId),
    /// Asked for the pictures of a voice.
    #[error("{0} has no picture")]
    NoVideo(SourceId),
    /// Asked for the sound of a camera.
    #[error("{0} has no sound")]
    NoAudio(SourceId),
}

/// What has gone through since the start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Pictures received.
    pub frames: u64,
    /// Pieces of sound received.
    pub chunks: u64,
    /// Items the plugin dropped because this side was too slow.
    pub dropped: u64,
    /// Items that made no sense.
    pub invalid: u64,
}

#[derive(Default)]
struct Counters {
    frames: AtomicU64,
    chunks: AtomicU64,
    dropped: AtomicU64,
    invalid: AtomicU64,
}

#[derive(Default)]
struct Subscribers {
    video: BTreeMap<String, Vec<LossySender<VideoFrame>>>,
    audio: BTreeMap<String, Vec<LossySender<AudioChunk>>>,
}

impl Subscribers {
    /// Forgets the channels nobody listens to any more.
    fn prune(&mut self) {
        self.video.retain(|_, list| {
            list.retain(|tx| !tx.is_closed());
            !list.is_empty()
        });
        self.audio.retain(|_, list| {
            list.retain(|tx| !tx.is_closed());
            !list.is_empty()
        });
    }

    fn wanted(&self) -> BTreeSet<StreamKey> {
        let video = self.video.keys().map(StreamKey::video);
        video
            .chain(self.audio.keys().map(StreamKey::audio))
            .collect()
    }
}

struct State {
    status: Status,
    snapshot: Snapshot,
    speaking: BTreeSet<String>,
}

struct Shared {
    config: ReceiverConfig,
    state: Mutex<State>,
    subscribers: Mutex<Subscribers>,
    counters: Counters,
    events: Bus<Event>,
    waker: Waker,
    stop: AtomicBool,
}

/// Finds the plugin, follows the call and receives its media. Works through restarts of Discord
/// and before Discord has started.
///
/// Dropping it ends its threads and every channel it gave out.
pub struct Receiver {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Receiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Receiver")
            .field("config", &self.shared.config)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Receiver {
    /// Starts looking for the plugin.
    pub fn start(config: ReceiverConfig) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            config,
            state: Mutex::new(State {
                status: Status::Searching {
                    reason: "not tried yet".into(),
                },
                snapshot: Snapshot::default(),
                speaking: BTreeSet::new(),
            }),
            subscribers: Mutex::default(),
            counters: Counters::default(),
            events: Bus::with_capacity(EVENT_CAPACITY),
            waker: Waker::new()?,
            stop: AtomicBool::new(false),
        });
        let thread = std::thread::Builder::new()
            .name("sunbird-link".into())
            .spawn({
                let shared = shared.clone();
                move || shared.run()
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Everything that happens from now on. To not miss anything, subscribe first and read the
    /// current state afterwards.
    pub fn events(&self) -> flume::Receiver<Event> {
        self.shared.events.subscribe()
    }

    /// How the connection is doing.
    pub fn status(&self) -> Status {
        self.shared.state().status.clone()
    }

    /// Whether the plugin can read Discord's media.
    pub fn tap(&self) -> TapStatus {
        self.shared.state().snapshot.tap.clone()
    }

    /// The call the user is in.
    pub fn call(&self) -> Option<Call> {
        self.shared.state().snapshot.call.clone()
    }

    /// Everybody in the call, the user included.
    pub fn participants(&self) -> Vec<Participant> {
        self.shared.state().snapshot.participants.clone()
    }

    /// Ids of those who speak right now.
    pub fn speaking(&self) -> BTreeSet<String> {
        self.shared.state().speaking.clone()
    }

    /// What can be captured right now.
    pub fn sources(&self) -> Vec<DiscordSource> {
        events::sources(&self.shared.state().snapshot)
    }

    /// The pictures of a stream or camera, stamped with `MediaClock` times.
    ///
    /// The source does not have to exist yet: pictures come whenever it does, across calls and
    /// restarts of Discord. When the reader is slow the oldest are dropped. Drop the channel to
    /// stop.
    pub fn open_video(&self, id: &SourceId) -> Result<VideoRx, OpenError> {
        let (_, kind) =
            parse_source_id(id.as_str()).ok_or_else(|| OpenError::NotDiscord(id.clone()))?;
        if !kind.has_video() {
            return Err(OpenError::NoVideo(id.clone()));
        }
        let (tx, rx) = lossy_channel(VIDEO_CAPACITY);
        let mut subscribers = lock(&self.shared.subscribers);
        let list = subscribers.video.entry(id.as_str().to_owned());
        list.or_default().push(tx);
        drop(subscribers);
        self.shared.waker.wake();
        Ok(rx)
    }

    /// The sound of a voice, the microphone or a stream. A stream's sound has the id of the
    /// stream. Otherwise like [`Receiver::open_video`].
    pub fn open_audio(&self, id: &SourceId) -> Result<AudioRx, OpenError> {
        let (_, kind) =
            parse_source_id(id.as_str()).ok_or_else(|| OpenError::NotDiscord(id.clone()))?;
        if !kind.has_audio() {
            return Err(OpenError::NoAudio(id.clone()));
        }
        let (tx, rx) = lossy_channel(AUDIO_CAPACITY);
        let mut subscribers = lock(&self.shared.subscribers);
        let list = subscribers.audio.entry(id.as_str().to_owned());
        list.or_default().push(tx);
        drop(subscribers);
        self.shared.waker.wake();
        Ok(rx)
    }

    /// What has gone through since the start.
    pub fn stats(&self) -> Stats {
        let counters = &self.shared.counters;
        Stats {
            frames: counters.frames.load(Ordering::Relaxed),
            chunks: counters.chunks.load(Ordering::Relaxed),
            dropped: counters.dropped.load(Ordering::Relaxed),
            invalid: counters.invalid.load(Ordering::Relaxed),
        }
    }

    /// Disconnects and waits until the threads have ended, as dropping does.
    pub fn shutdown(self) {}
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        *lock(&self.shared.subscribers) = Subscribers::default();
    }
}

/// Why there is no connection.
#[derive(Debug, thiserror::Error)]
enum SessionError {
    #[error("Discord with the Rizzy Deck Passthrough plugin is not running ({0})")]
    Connect(io::Error),
    #[error("the connection broke: {0}")]
    Io(#[from] io::Error),
    #[error("the plugin sent something wrong: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("the plugin does not answer")]
    Silent,
    #[error("{0}")]
    Busy(String),
    #[error("{0}")]
    Refused(String),
    #[error("the plugin hung up")]
    Closed,
    #[error("a ring buffer of the plugin is damaged")]
    Ring,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn set_status(&self, status: Status) {
        let mut state = self.state();
        if state.status == status {
            return;
        }
        state.status = status.clone();
        drop(state);
        self.events.publish(Event::Status(status));
    }

    fn set_snapshot(&self, snapshot: Snapshot) {
        let mut state = self.state();
        let events = events::diff(&state.snapshot, &snapshot);
        let here = |id: &String| snapshot.participants.iter().any(|p| p.user_id == *id);
        // Whoever leaves in the middle of a word has stopped speaking.
        let (speaking, silenced) = std::mem::take(&mut state.speaking)
            .into_iter()
            .partition::<BTreeSet<_>, _>(here);
        state.speaking = speaking;
        state.snapshot = snapshot;
        drop(state);
        let at = MediaClock::now();
        for user_id in silenced {
            self.events.publish(Event::Speaking {
                user_id,
                speaking: false,
                at,
            });
        }
        for event in events {
            self.events.publish(event);
        }
    }

    fn run(&self) {
        while !self.stopping() {
            let Err(error) = self.session() else {
                break;
            };
            self.set_snapshot(Snapshot::default());
            let mut pause = self.config.retry;
            match &error {
                SessionError::Refused(message) => {
                    // Until one of the two is updated, which takes a while.
                    pause *= 10;
                    self.set_status(Status::Incompatible {
                        message: message.clone(),
                    });
                }
                error => {
                    log::debug!("{error}");
                    self.set_status(Status::Searching {
                        reason: error.to_string(),
                    });
                }
            }
            let until = Instant::now() + pause;
            while !self.stopping() {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                // Also woken by new subscriptions, which can wait.
                self.waker.wait(Some(left));
            }
            lock(&self.subscribers).prune();
        }
    }

    /// One connection, until it ends or the receiver stops.
    fn session(&self) -> Result<(), SessionError> {
        let mut stream = Stream::connect(&self.config.endpoint).map_err(|e| match e.kind() {
            io::ErrorKind::WouldBlock => {
                SessionError::Busy("too many apps are waiting for the plugin".into())
            }
            _ => SessionError::Connect(e),
        })?;
        let hello = ClientMessage::Hello {
            magic: MAGIC.into(),
            versions: VERSIONS,
            client: self.config.client.clone(),
        };
        stream.send(&protocol::encode(&hello)?, &[])?;
        let mut decoder = Decoder::default();
        let mut handles = Handles::new();
        let until = Instant::now() + HANDSHAKE;
        let doorbell = loop {
            if self.stopping() {
                return Ok(());
            }
            match decoder.message::<ServerMessage>()? {
                Some(ServerMessage::Welcome {
                    plugin,
                    pid,
                    doorbell,
                    ..
                }) => {
                    let doorbell = DoorbellWaiter::open(&doorbell, &mut handles)
                        .map_err(|_| ProtocolError::MissingHandle("doorbell"))?;
                    self.set_status(Status::Connected { plugin, pid });
                    break doorbell;
                }
                Some(ServerMessage::Refuse {
                    message, reason, ..
                }) => {
                    return Err(match reason {
                        RefuseReason::Busy => SessionError::Busy(message),
                        _ => SessionError::Refused(message),
                    });
                }
                Some(_) => continue,
                None => {}
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(SessionError::Silent);
            }
            let got = stream.receive(decoder.buffer(), &mut handles, &self.waker, Some(left))?;
            if got == Received::Closed {
                return Err(SessionError::Closed);
            }
        };

        // Both clocks run at the same speed, so the distance is good for the whole session.
        let offset = i128::try_from(MediaClock::now().as_nanos()).unwrap_or(i128::MAX)
            - i128::from(clock::now_ns());
        let (rings, commands) = flume::unbounded();
        let broken = AtomicBool::new(false);
        std::thread::scope(|scope| {
            // Ends when `rings` is dropped, at the latest one tick later.
            std::thread::Builder::new()
                .name("sunbird-media".into())
                .spawn_scoped(scope, || {
                    self.receive_media(&doorbell, &commands, offset, &broken);
                })?;
            self.follow(stream, decoder, handles, rings, offset, &broken)
        })
    }

    /// Reads the control channel.
    fn follow(
        &self,
        mut stream: Stream,
        mut decoder: Decoder,
        mut handles: Handles,
        rings: flume::Sender<RingNews>,
        offset: i128,
        broken: &AtomicBool,
    ) -> Result<(), SessionError> {
        let mut told = BTreeSet::new();
        while !self.stopping() {
            if broken.load(Ordering::Acquire) {
                return Err(SessionError::Ring);
            }
            let wanted = {
                let mut subscribers = lock(&self.subscribers);
                subscribers.prune();
                subscribers.wanted()
            };
            if wanted != told {
                let streams = wanted.iter().cloned().collect();
                stream.send(&protocol::encode(&ClientMessage::Want { streams })?, &[])?;
                told = wanted;
            }
            while let Some(message) = decoder.message::<ServerMessage>()? {
                match message {
                    ServerMessage::State(snapshot) => self.set_snapshot(snapshot),
                    ServerMessage::Speaking {
                        user_id,
                        speaking,
                        at_ns,
                    } => self.speaking(user_id, speaking, to_media_time(at_ns, offset)),
                    ServerMessage::RingOpen {
                        ring,
                        stream,
                        layout,
                        memory,
                    } => {
                        let reader = RingReader::open(&memory, &mut handles, layout);
                        let reader = reader.map_err(|e| {
                            log::warn!("{e}");
                            SessionError::Ring
                        })?;
                        let _ = rings.send(RingNews::Open(OpenRing {
                            id: ring,
                            stream,
                            reader,
                            dropped: 0,
                        }));
                    }
                    ServerMessage::RingClose { ring } => {
                        let _ = rings.send(RingNews::Close(ring));
                    }
                    ServerMessage::Welcome { .. }
                    | ServerMessage::Refuse { .. }
                    | ServerMessage::Unknown => {}
                }
            }
            let got = stream.receive(decoder.buffer(), &mut handles, &self.waker, Some(TICK))?;
            if got == Received::Closed {
                return Err(SessionError::Closed);
            }
        }
        Ok(())
    }

    fn speaking(&self, user_id: String, speaking: bool, at: Duration) {
        let mut state = self.state();
        let changed = if speaking {
            state.speaking.insert(user_id.clone())
        } else {
            state.speaking.remove(&user_id)
        };
        drop(state);
        if changed {
            self.events.publish(Event::Speaking {
                user_id,
                speaking,
                at,
            });
        }
    }

    /// Empties the rings into the channels, until the control thread is done.
    fn receive_media(
        &self,
        doorbell: &DoorbellWaiter,
        news: &flume::Receiver<RingNews>,
        offset: i128,
        broken: &AtomicBool,
    ) {
        let mut rings: Vec<OpenRing> = Vec::new();
        loop {
            let next = if rings.is_empty() {
                news.recv().map_err(|_| flume::TryRecvError::Disconnected)
            } else {
                news.try_recv()
            };
            match next {
                Ok(RingNews::Open(ring)) => {
                    // Whatever is left in the ring this one replaces comes first.
                    if let Some(i) = rings.iter().position(|r| r.stream == ring.stream) {
                        let _ = self.empty(&mut rings.swap_remove(i), offset);
                    }
                    rings.push(ring);
                    continue;
                }
                Ok(RingNews::Close(id)) => {
                    if let Some(i) = rings.iter().position(|r| r.id == id) {
                        let _ = self.empty(&mut rings.swap_remove(i), offset);
                    }
                    continue;
                }
                Err(flume::TryRecvError::Disconnected) => return,
                Err(flume::TryRecvError::Empty) => {}
            }
            for ring in &mut rings {
                if let Err(e) = self.empty(ring, offset) {
                    log::warn!("{}: {e}", ring.stream.source);
                    broken.store(true, Ordering::Release);
                    self.waker.wake();
                    return;
                }
            }
            doorbell.wait(MEDIA_TICK);
        }
    }

    fn empty(&self, ring: &mut OpenRing, offset: i128) -> Result<(), crate::ring::RingError> {
        while let Some(item) = ring.reader.pop()? {
            self.deliver(&ring.stream, item, offset);
        }
        let dropped = ring.reader.dropped();
        let more = dropped.saturating_sub(ring.dropped);
        self.counters.dropped.fetch_add(more, Ordering::Relaxed);
        ring.dropped = dropped;
        Ok(())
    }

    fn deliver(&self, stream: &StreamKey, item: Item, offset: i128) {
        let pts = to_media_time(item.ts_ns, offset);
        let counter = match stream.media {
            Media::Video => {
                let Some(frame) = to_frame(item, pts) else {
                    self.counters.invalid.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                let subscribers = lock(&self.subscribers);
                for tx in subscribers.video.get(&stream.source).into_iter().flatten() {
                    // Closed ones are cleaned up by the control thread.
                    let _ = tx.send(frame.clone());
                }
                &self.counters.frames
            }
            Media::Audio => {
                let Some(chunk) = to_chunk(&item, pts) else {
                    self.counters.invalid.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                let subscribers = lock(&self.subscribers);
                for tx in subscribers.audio.get(&stream.source).into_iter().flatten() {
                    let _ = tx.send(chunk.clone());
                }
                &self.counters.chunks
            }
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

struct OpenRing {
    id: u32,
    stream: StreamKey,
    reader: RingReader,
    /// Drops already counted.
    dropped: u64,
}

enum RingNews {
    Open(OpenRing),
    Close(u32),
}

fn to_media_time(ts_ns: u64, offset: i128) -> Duration {
    let ns = i128::from(ts_ns).saturating_add(offset).max(0);
    Duration::from_nanos(u64::try_from(ns).unwrap_or(u64::MAX))
}

fn to_frame(item: Item, pts: Duration) -> Option<VideoFrame> {
    let Format::I420 { width, height } = item.format else {
        return None;
    };
    if item.format.unit() != Some(item.data.len()) {
        return None;
    }
    VideoFrame::packed(width, height, PixelFormat::I420, item.data, pts).ok()
}

fn to_chunk(item: &Item, pts: Duration) -> Option<AudioChunk> {
    let unit = item.format.unit()?;
    if item.data.is_empty() || !item.data.len().is_multiple_of(unit) {
        return None;
    }
    let (rate, channels, samples): (_, _, Arc<[f32]>) = match item.format {
        Format::I420 { .. } => return None,
        Format::PcmI16 { rate, channels } => {
            let (samples, _) = item.data.as_chunks::<2>();
            let samples = samples.iter().map(|s| f32::from(i16::from_le_bytes(*s)));
            (rate, channels, samples.map(|s| s / 32768.0).collect())
        }
        Format::PcmF32 { rate, channels } => {
            let (samples, _) = item.data.as_chunks::<4>();
            let samples = samples.iter().map(|s| f32::from_le_bytes(*s));
            let finite = samples.map(|s| if s.is_finite() { s } else { 0.0 });
            (rate, channels, finite.collect())
        }
    };
    let format = AudioFormat::new(rate, u16::try_from(channels).ok()?);
    AudioChunk::new(format, samples, pts).ok()
}
