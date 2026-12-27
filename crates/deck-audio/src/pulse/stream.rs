//! One audio stream: a connection and a thread of its own.
//!
//! The thread is the only one that touches the ring, the socket and the buffers, so nothing in its
//! loop is behind a lock, and all memory is taken before the loop starts.

use super::connection::{CONTROL, TAG_ERROR, TAG_REPLY, peek};
use super::sys::{self, Event};
use crate::device::{CaptureSink, PlaybackFeed, StreamFault, StreamHealth};
use crate::ring::is_silent;
use deck_core::media::{AudioFormat, MediaClock};
use pulseaudio::protocol::{
    self, Command, CorkStreamParams, Descriptor, DescriptorFlags, LatencyParams, PlaybackLatency,
    RecordLatency,
};
use std::io::{self, Cursor, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

const SAMPLE: usize = size_of::<f32>();
/// The largest message that can arrive, and the most audio on its way out.
const BUFFER: usize = 1024 * 1024;
/// Frames made at a time. A message has no more than this many.
const CHUNK: usize = 2_048;
/// How often the server is asked for its delay.
const DELAY_INTERVAL: Duration = Duration::from_millis(500);
/// How long an output plays silence before it is paused.
const SLEEP_AFTER: Duration = Duration::from_secs(10);
/// How often a stream that has nothing to do asks whether the server still has it.
const IDLE_INTERVAL: Duration = Duration::from_secs(10);

/// What the server said about a new stream.
#[derive(Debug, Clone, Copy)]
pub struct Stream {
    /// The number of its channel in the protocol.
    pub channel: u32,
    pub format: AudioFormat,
    pub version: u16,
    /// Bytes the server wants at once.
    pub requested: u32,
}

/// Ends the thread of a stream when it is dropped, and with it the connection.
pub struct StreamGuard {
    stop: Arc<AtomicBool>,
    event: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.event.raise();
        // The loop blocks nowhere but where the event wakes it.
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("a stream thread panicked");
        }
    }
}

/// Starts the thread of a playing stream.
pub fn play(socket: UnixStream, stream: Stream, feed: PlaybackFeed) -> io::Result<StreamGuard> {
    let event = Arc::new(Event::new()?);
    let alarm = event.clone();
    feed.stats().set_alarm(move || alarm.raise());
    let health = feed.health().clone();
    let player = Player {
        link: Link::new(socket, stream)?,
        silence: 0,
        due: stream.requested as usize,
        asleep: false,
        delay: Delay::default(),
        samples: vec![0.0; CHUNK * usize::from(stream.format.channels)],
        feed,
    };
    start("audio-output", event, health, player)
}

/// Starts the thread of a recording stream.
pub fn record(socket: UnixStream, stream: Stream, sink: CaptureSink) -> io::Result<StreamGuard> {
    let health = sink.health().clone();
    let recorder = Recorder {
        link: Link::new(socket, stream)?,
        delay: Delay::default(),
        sink,
    };
    start("audio-input", Arc::new(Event::new()?), health, recorder)
}

/// What a stream thread does whenever it is awake.
trait Worker: Send + 'static {
    fn link(&mut self) -> &mut Link;
    /// Does what is due and says how long it may be until the next time.
    fn work(&mut self) -> Result<Duration, StreamFault>;
    /// The event was raised.
    fn wake(&mut self);
    /// Handles one message.
    fn message(&mut self, at: Message) -> Result<(), StreamFault>;
}

fn start(
    name: &str,
    event: Arc<Event>,
    health: Arc<StreamHealth>,
    mut worker: impl Worker,
) -> io::Result<StreamGuard> {
    let stop = Arc::new(AtomicBool::new(false));
    let mut guard = StreamGuard {
        stop: stop.clone(),
        event: event.clone(),
        thread: None,
    };
    let run = move || {
        while !stop.load(Ordering::Acquire) {
            if let Err(fault) = round(&mut worker, &event) {
                health.report_fault(fault);
                return;
            }
        }
    };
    guard.thread = Some(std::thread::Builder::new().name(name.into()).spawn(run)?);
    Ok(guard)
}

fn round(worker: &mut impl Worker, event: &Event) -> Result<(), StreamFault> {
    let limit = worker.work()?;
    let link = worker.link();
    let blocked = link.flush()?;
    let ready = sys::wait(link.socket.as_raw_fd(), blocked, event, limit).map_err(fault)?;
    if ready.event {
        event.clear();
        worker.wake();
    }
    if ready.readable {
        worker.link().fill()?;
        while let Some(message) = worker.link().next()? {
            worker.message(message)?;
        }
        worker.link().compact();
    }
    Ok(())
}

fn fault(_: io::Error) -> StreamFault {
    StreamFault::Error
}

/// Where a message lies in the buffer of the [`Link`].
#[derive(Debug, Clone, Copy)]
struct Message {
    channel: u32,
    start: usize,
    end: usize,
}

/// The socket with its buffers, of which none ever grows.
struct Link {
    socket: UnixStream,
    stream: Stream,
    input: Vec<u8>,
    /// What of `input` was received and not handled yet.
    received: std::ops::Range<usize>,
    output: Vec<u8>,
    sent: usize,
    seq: u32,
}

impl Link {
    fn new(socket: UnixStream, stream: Stream) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            stream,
            input: vec![0; BUFFER],
            received: 0..0,
            output: Vec::with_capacity(BUFFER),
            sent: 0,
            // Far from the numbers the connection used before.
            seq: 1 << 16,
        })
    }

    /// Receives what has arrived.
    fn fill(&mut self) -> Result<(), StreamFault> {
        while self.received.end < self.input.len() {
            match self.socket.read(&mut self.input[self.received.end..]) {
                Ok(0) => return Err(StreamFault::Error),
                Ok(length) => self.received.end += length,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(fault(error)),
            }
        }
        Ok(())
    }

    /// Takes the next complete message out of what has arrived.
    fn next(&mut self) -> Result<Option<Message>, StreamFault> {
        let waiting = &self.input[self.received.clone()];
        let Some(mut head) = waiting.get(..protocol::DESCRIPTOR_SIZE) else {
            return Ok(None);
        };
        let head = protocol::read_descriptor(&mut head).map_err(|_| StreamFault::Error)?;
        let length = protocol::DESCRIPTOR_SIZE + head.length as usize;
        if length > self.input.len() {
            return Err(StreamFault::Error);
        }
        if waiting.len() < length {
            return Ok(None);
        }
        let start = self.received.start;
        self.received.start += length;
        Ok(Some(Message {
            channel: head.channel,
            start: start + protocol::DESCRIPTOR_SIZE,
            end: start + length,
        }))
    }

    /// Moves an incomplete message to the start of the buffer.
    fn compact(&mut self) {
        let length = self.received.len();
        self.input.copy_within(self.received.clone(), 0);
        self.received = 0..length;
    }

    /// Queues a command and returns its number. The commands of a running stream hold no strings and
    /// no lists, so writing them into the buffer allocates nothing.
    fn command(&mut self, command: &Command) -> Result<u32, StreamFault> {
        self.seq = self.seq.wrapping_add(1);
        let mut buffer = [0u8; 128];
        let length = protocol::encode_command_message(
            &mut buffer[..],
            self.seq,
            command,
            self.stream.version,
        )
        .map_err(|_| StreamFault::Error)?;
        self.queue(&buffer[..length])?;
        Ok(self.seq)
    }

    fn queue(&mut self, bytes: &[u8]) -> Result<(), StreamFault> {
        if self.output.len() + bytes.len() > self.output.capacity() {
            // The server asks for no more than fits, unless it does not read at all.
            return Err(StreamFault::Error);
        }
        self.output.extend_from_slice(bytes);
        Ok(())
    }

    /// Sends what is queued, and returns whether some of it has to wait.
    fn flush(&mut self) -> Result<bool, StreamFault> {
        while self.sent < self.output.len() {
            match self.socket.write(&self.output[self.sent..]) {
                Ok(0) => return Err(StreamFault::Error),
                Ok(length) => self.sent += length,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.output.drain(..self.sent);
                    self.sent = 0;
                    return Ok(true);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(fault(error)),
            }
        }
        self.output.clear();
        self.sent = 0;
        Ok(false)
    }
}

/// The delay between this program and the device, asked for now and then and reckoned in between.
#[derive(Default)]
struct Delay {
    asked: Option<(u32, Instant)>,
    /// The delay at a moment.
    known: Option<(Duration, Instant)>,
    /// Whether audio has moved since the last question.
    moved: bool,
    /// Whether it had moved before that question. If not, the answer tells nothing but that the
    /// stream is there.
    tells: bool,
}

impl Delay {
    /// How long until the next question; zero means now.
    fn due(&self, now: Instant) -> Duration {
        let interval = match self.moved {
            true => DELAY_INTERVAL,
            false => IDLE_INTERVAL,
        };
        match self.asked {
            Some((_, at)) => interval.saturating_sub(now.duration_since(at)),
            None => Duration::ZERO,
        }
    }

    /// Asks if it is time to, and says how long it may be until the next time.
    fn tend(&mut self, link: &mut Link, now: Instant, play: bool) -> Result<Duration, StreamFault> {
        let due = self.due(now);
        if !due.is_zero() {
            return Ok(due);
        }
        self.ask(link, now, play)?;
        Ok(DELAY_INTERVAL)
    }

    fn ask(&mut self, link: &mut Link, now: Instant, play: bool) -> Result<(), StreamFault> {
        let params = LatencyParams {
            channel: link.stream.channel,
            now: SystemTime::now(),
        };
        let seq = link.command(&match play {
            true => Command::GetPlaybackLatency(params),
            false => Command::GetRecordLatency(params),
        })?;
        self.asked = Some((seq, now));
        self.tells = self.moved;
        self.moved = false;
        Ok(())
    }

    /// Whether this answers the last question. A refusal means that the server has no such stream any
    /// more, which it does not always tell by itself.
    fn is_answer(&self, body: &[u8]) -> Result<bool, StreamFault> {
        let asked = self.asked.map(|(seq, _)| seq);
        match peek(body) {
            Some((TAG_ERROR, seq)) if Some(seq) == asked => Err(StreamFault::Error),
            Some((TAG_REPLY, seq)) => Ok(Some(seq) == asked),
            _ => Ok(false),
        }
    }
}

/// How long `bytes` last; negative counts as none.
fn time_of(bytes: i64, format: AudioFormat) -> Duration {
    let frame = SAMPLE * usize::from(format.channels);
    format.duration_of(usize::try_from(bytes).unwrap_or(0) / frame)
}

struct Player {
    link: Link,
    feed: PlaybackFeed,
    /// Bytes the server waits for.
    due: usize,
    /// Frames of silence played in a row.
    silence: usize,
    asleep: bool,
    delay: Delay,
    samples: Vec<f32>,
}

impl Player {
    fn cork(&mut self, cork: bool) -> Result<(), StreamFault> {
        let channel = self.link.stream.channel;
        let params = CorkStreamParams { channel, cork };
        self.link.command(&Command::CorkPlaybackStream(params))?;
        Ok(())
    }

    /// How long after now the next frame is heard.
    fn latency(&self, now: Instant) -> Duration {
        self.delay.known.map_or(Duration::ZERO, |(delay, at)| {
            delay.saturating_sub(now.duration_since(at))
        })
    }

    /// Makes and queues what the server waits for.
    fn play(&mut self, now: Instant) -> Result<(), StreamFault> {
        let format = self.link.stream.format;
        let width = usize::from(format.channels);
        let time = MediaClock::now();
        while self.due >= width * SAMPLE {
            let frames = (self.due / (width * SAMPLE)).min(CHUNK);
            self.due -= frames * width * SAMPLE;
            let latency = self.latency(now);
            let samples = &mut self.samples[..frames * width];
            self.feed.fill(samples, time, latency);
            self.silence = match is_silent(samples) {
                true => self.silence + frames,
                false => 0,
            };
            let mut head = [0; protocol::DESCRIPTOR_SIZE];
            let descriptor = Descriptor {
                length: (frames * width * SAMPLE) as u32,
                channel: self.link.stream.channel,
                offset: 0,
                flags: DescriptorFlags::empty(),
            };
            protocol::encode_descriptor(&mut head, &descriptor);
            self.link.queue(&head)?;
            for sample in samples {
                self.link.queue(&sample.to_le_bytes())?;
            }
            if let Some((delay, _)) = &mut self.delay.known {
                *delay += format.duration_of(frames);
            }
            self.delay.moved = true;
        }
        Ok(())
    }
}

impl Worker for Player {
    fn link(&mut self) -> &mut Link {
        &mut self.link
    }

    fn work(&mut self) -> Result<Duration, StreamFault> {
        if self.asleep {
            if self.feed.stats().is_asleep() {
                return self.delay.tend(&mut self.link, Instant::now(), true);
            }
            self.asleep = false;
            self.silence = 0;
            self.delay.known = None;
            self.cork(false)?;
        }
        let now = Instant::now();
        self.play(now)?;
        if self.link.stream.format.duration_of(self.silence) > SLEEP_AFTER && self.feed.sleep() {
            self.asleep = true;
            self.cork(true)?;
        }
        self.delay.tend(&mut self.link, now, true)
    }

    fn wake(&mut self) {
        if self.asleep {
            self.feed.wake();
        }
    }

    fn message(&mut self, at: Message) -> Result<(), StreamFault> {
        let version = self.link.stream.version;
        let body = &self.link.input[at.start..at.end];
        if at.channel != CONTROL {
            return Ok(());
        }
        if self.delay.is_answer(body)? {
            let message = &self.link.input[at.start - protocol::DESCRIPTOR_SIZE..at.end];
            let reply =
                protocol::read_reply_message::<PlaybackLatency>(&mut Cursor::new(message), version);
            if let Ok((_, reply)) = reply
                && self.delay.tells
            {
                let waiting = time_of(
                    reply.write_offset.saturating_sub(reply.read_offset),
                    self.link.stream.format,
                );
                let delay = Duration::from_micros(reply.sink_usec) + waiting;
                self.delay.known = Some((delay, Instant::now()));
            }
            return Ok(());
        }
        match event(body, version)? {
            Some(Command::Request(request)) => self.due += request.length as usize,
            Some(Command::Underflow(_)) => {
                // Between two sounds the server runs dry by design; the ring counts real dropouts.
                if !self.asleep {
                    self.feed.health().report_xrun();
                }
            }
            _ => {}
        }
        Ok(())
    }
}

struct Recorder {
    link: Link,
    sink: CaptureSink,
    delay: Delay,
}

impl Worker for Recorder {
    fn link(&mut self) -> &mut Link {
        &mut self.link
    }

    fn work(&mut self) -> Result<Duration, StreamFault> {
        self.delay.tend(&mut self.link, Instant::now(), false)
    }

    fn wake(&mut self) {}

    fn message(&mut self, at: Message) -> Result<(), StreamFault> {
        let format = self.link.stream.format;
        let body = &self.link.input[at.start..at.end];
        let version = self.link.stream.version;
        if at.channel == self.link.stream.channel && at.channel != CONTROL {
            let (samples, _) = body.as_chunks::<SAMPLE>();
            let samples = &samples[..samples.len() - samples.len() % usize::from(format.channels)];
            // The delay hardly moves while a recording runs, as opposed to the length of a message.
            let behind = self.delay.known.map_or(Duration::ZERO, |(delay, _)| delay);
            let latency = behind + time_of(body.len() as i64, format);
            self.sink
                .write(samples, MediaClock::now(), latency, f32::from_le_bytes);
            self.delay.moved = true;
            return Ok(());
        }
        if at.channel != CONTROL {
            return Ok(());
        }
        if self.delay.is_answer(body)? {
            let message = &self.link.input[at.start - protocol::DESCRIPTOR_SIZE..at.end];
            let reply =
                protocol::read_reply_message::<RecordLatency>(&mut Cursor::new(message), version);
            if let Ok((_, reply)) = reply
                && self.delay.tells
            {
                let device = reply.source_usec;
                self.delay.known = Some((Duration::from_micros(device), Instant::now()));
            }
            return Ok(());
        }
        if let Some(Command::Overflow(_)) = event(body, version)? {
            self.sink.health().report_xrun();
        }
        Ok(())
    }
}

/// Reads an event. Answers to commands say nothing that matters, except for a refusal; what this
/// version of the protocol crate does not know is passed over.
fn event(body: &[u8], version: u16) -> Result<Option<Command>, StreamFault> {
    if peek(body).is_none_or(|(tag, _)| tag == TAG_REPLY) {
        return Ok(None);
    }
    let Ok((_, command)) = Command::read_tag_prefixed(&mut Cursor::new(body), version) else {
        return Ok(None);
    };
    match command {
        Command::PlaybackStreamKilled(_) | Command::RecordStreamKilled(_) => {
            Err(StreamFault::DeviceLost)
        }
        command => Ok(Some(command)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::StreamHealth;
    use crate::ring::{Pace, RingSpec, ring};

    const FORMAT: AudioFormat = AudioFormat::STEREO_48K;

    /// A recording, and the end of its connection that the server has.
    fn recording() -> (StreamGuard, Arc<StreamHealth>, UnixStream) {
        let (socket, server) = UnixStream::pair().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (writer, _) = ring(RingSpec {
            input: FORMAT,
            output: FORMAT,
            pace: Pace::Live,
            margin: Duration::from_millis(5),
            adaptive: true,
            capacity: Duration::from_secs(1),
        })
        .unwrap();
        let sink = CaptureSink::new(writer);
        let health = sink.health().clone();
        let stream = Stream {
            channel: 0,
            format: FORMAT,
            version: protocol::MAX_VERSION,
            requested: 0,
        };
        (record(socket, stream, sink).unwrap(), health, server)
    }

    /// The question of an idle recording, and its number.
    fn question(server: &mut UnixStream) -> u32 {
        let mut server = io::BufReader::new(server);
        let read = protocol::read_command_message(&mut server, protocol::MAX_VERSION);
        let (seq, command) = read.unwrap();
        assert!(
            matches!(command, Command::GetRecordLatency(_)),
            "{command:?}"
        );
        seq
    }

    #[test]
    fn a_recording_that_the_server_has_dropped_says_so_though_nothing_plays() {
        let (_guard, health, mut server) = recording();
        let seq = question(&mut server);
        assert_eq!(health.fault(), None);
        let refusal = Command::Error(protocol::PulseError::NoEntity);
        protocol::write_command_message(&mut server, seq, &refusal, protocol::MAX_VERSION).unwrap();
        let start = Instant::now();
        while health.fault().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(health.fault(), Some(StreamFault::Error));
    }

    #[test]
    fn a_server_that_is_slow_to_answer_has_not_dropped_it() {
        let (_guard, health, mut server) = recording();
        let seq = question(&mut server);
        // The refusal of something else.
        let refusal = Command::Error(protocol::PulseError::NoEntity);
        let other = seq + 7;
        protocol::write_command_message(&mut server, other, &refusal, protocol::MAX_VERSION)
            .unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(health.fault(), None);
    }

    #[test]
    fn an_idle_stream_asks_seldom_and_a_moving_one_often() {
        let start = Instant::now();
        let mut delay = Delay::default();
        assert_eq!(delay.due(start), Duration::ZERO);
        delay.asked = Some((1, start));
        let later = start + Duration::from_secs(1);
        assert_eq!(delay.due(later), IDLE_INTERVAL - Duration::from_secs(1));
        delay.moved = true;
        assert_eq!(delay.due(later), Duration::ZERO);
    }
}
