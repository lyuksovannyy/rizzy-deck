//! The sound server of Linux desktops, through PulseAudio's protocol, which PipeWire answers too.
//!
//! It shows every node by its stable name, virtual sinks and microphones included. Written for this
//! engine rather than taken from cpal, whose client keeps a connection and a thread for ever when a
//! stream is closed, calls the audio callback under a mutex, and cannot pause:
//!
//! - One connection lists the devices. Each stream has a connection and a thread of its own, and both
//!   are gone when the stream is dropped.
//! - The recording of what another device plays (a monitor source) is *passive*: it does not keep that
//!   device awake. While no application plays into it, nothing arrives and nothing has to be done.
//!   PipeWire answers the request for a stream only when it runs for the first time, and drops the
//!   stream without a word when that takes longer than 35 seconds. So the device is woken for a moment
//!   while a passive recording is opened, and no stream counts as open before the server said so. The
//!   thread of the recording waits for that, so that a server that links nothing yet holds up neither
//!   the other streams nor the end of the mixer.
//! - An output that had nothing but silence for ten seconds is paused, and the next sound starts it.
//!
//! Run on PipeWire.

mod connection;
mod stream;
mod sys;

use crate::device::{
    Backend, CaptureSink, DeviceId, DeviceInfo, DeviceList, Direction, OpenStream, PlaybackFeed,
    StreamRequest,
};
use crate::error::AudioError;
use connection::Connection;
use deck_core::media::AudioFormat;
use pulseaudio::protocol::{
    self, ChannelMap, Command, Prop, Props, SampleFormat, SampleSpec, stream::BufferAttr,
    stream::StreamFlags,
};
use std::ffi::{CStr, CString};

/// What the ids of its devices start with.
pub const HOST: &str = "pulseaudio:";
/// The most audio the server keeps of a recording, in seconds, should this program be late.
const RECORD_BUFFER: f64 = 0.5;

/// What opening a stream needs to know of a device beyond what [`DeviceInfo`] tells.
struct Known {
    id: DeviceId,
    direction: Direction,
    format: AudioFormat,
    map: ChannelMap,
    is_loopback: bool,
    /// It is an input that delivers audio to whoever records it, as of the last listing.
    is_running: bool,
}

/// The devices of the sound server.
#[derive(Default)]
pub struct PulseBackend {
    /// Asks for the devices. Closed after an error, and opened again by the next question.
    connection: Option<Connection>,
    known: Vec<Known>,
    /// The server is PipeWire, as opposed to PulseAudio itself.
    is_pipewire: bool,
}

impl PulseBackend {
    /// Whether this backend is meant by an id.
    pub fn owns(id: &DeviceId) -> bool {
        id.as_str().starts_with(HOST)
    }

    fn list(&mut self) -> Result<DeviceList, AudioError> {
        let connection = match &mut self.connection {
            Some(connection) => connection,
            empty => empty.insert(Connection::open()?),
        };
        let server: protocol::ServerInfo = connection.ask(&Command::GetServerInfo)?;
        let sinks: protocol::SinkInfoList = connection.ask(&Command::GetSinkInfoList)?;
        let sources: protocol::SourceInfoList = connection.ask(&Command::GetSourceInfoList)?;
        let name = server.server_name.as_deref().map(CStr::to_string_lossy);
        self.is_pipewire = name.is_some_and(|name| name.contains("PipeWire"));
        self.known.clear();
        let mut list = Vec::new();
        let mut add = |name: &CStr,
                       description: Option<&CStr>,
                       spec: SampleSpec,
                       map: ChannelMap,
                       direction,
                       is_loopback,
                       is_running| {
            let id = DeviceId::new(format!("{HOST}{}", name.to_string_lossy()));
            let format = AudioFormat::new(spec.sample_rate, u16::from(spec.channels));
            let default = match direction {
                Direction::Input => &server.default_source_name,
                Direction::Output => &server.default_sink_name,
            };
            list.push(DeviceInfo {
                name: description.unwrap_or(name).to_string_lossy().into_owned(),
                is_default: default.as_deref() == Some(name),
                is_loopback,
                id: id.clone(),
                direction,
                format: Some(format),
            });
            self.known.push(Known {
                id,
                direction,
                format,
                map,
                is_loopback,
                is_running,
            });
        };
        for sink in &sinks {
            let (spec, map) = (sink.sample_spec, sink.channel_map);
            let description = sink.description.as_deref();
            add(
                &sink.name,
                description,
                spec,
                map,
                Direction::Output,
                false,
                false,
            );
        }
        for source in &sources {
            let (spec, map) = (source.sample_spec, source.channel_map);
            let description = source.description.as_deref();
            let is_loopback = source.monitor_of_sink_index.is_some();
            add(
                &source.name,
                description,
                spec,
                map,
                Direction::Input,
                is_loopback,
                source.state == protocol::SourceState::Running,
            );
        }
        Ok(DeviceList(list))
    }

    fn known(&self, id: &DeviceId, direction: Direction) -> Result<&Known, AudioError> {
        let mut known = self.known.iter();
        known
            .find(|known| known.id == *id && known.direction == direction)
            .ok_or_else(|| AudioError::DeviceNotFound(id.clone()))
    }
}

/// Bytes of this many frames.
fn bytes(frames: usize, format: AudioFormat) -> u32 {
    let bytes = frames * usize::from(format.channels) * size_of::<f32>();
    bytes.min(protocol::MAX_MEMBLOCKQ_LENGTH) as u32
}

fn spec(format: AudioFormat) -> SampleSpec {
    SampleSpec {
        format: SampleFormat::Float32Le,
        // More would have been refused by the ring.
        channels: format.channels.min(32) as u8,
        sample_rate: format.sample_rate,
    }
}

fn node_name(id: &DeviceId) -> Result<CString, AudioError> {
    CString::new(id.name()).map_err(|_| AudioError::DeviceNotFound(id.clone()))
}

fn properties(media: &CStr) -> Props {
    let mut props = Props::new();
    props.set(Prop::MediaName, media);
    props
}

/// The frames of a period: what was asked for, or 20 ms.
fn period(request: &StreamRequest) -> usize {
    let default = request.format.sample_rate / 50;
    request.buffer_frames.unwrap_or(default).max(1) as usize
}

impl Backend for PulseBackend {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        let result = self.list();
        if result.is_err() {
            self.connection = None;
            for known in &mut self.known {
                known.is_running = false;
            }
        }
        result
    }

    fn is_delivering(&self, id: &DeviceId) -> bool {
        self.known(id, Direction::Input)
            .is_ok_and(|known| known.is_running)
    }

    fn format(&mut self, id: &DeviceId, direction: Direction) -> Result<AudioFormat, AudioError> {
        Ok(self.known(id, direction)?.format)
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        let known = self.known(id, Direction::Input)?;
        let (format, passive) = (request.format, known.is_loopback);
        let mut props = properties(c"Mixer input");
        if passive {
            // For PipeWire. The flag below, which is PulseAudio's word for it, does the same there today.
            props.set_bytes(c"node.passive", c"true".to_bytes_with_nul());
            sink.health().set_pausing();
        }
        let params = protocol::RecordStreamParams {
            sample_spec: spec(format),
            channel_map: known.map,
            source_name: Some(node_name(id)?),
            buffer_attr: BufferAttr {
                // A source may deliver blocks longer than a period, and they must fit.
                max_length: bytes(
                    (f64::from(format.sample_rate) * RECORD_BUFFER) as usize,
                    format,
                ),
                fragment_size: bytes(period(&request), format),
                ..BufferAttr::default()
            },
            flags: StreamFlags {
                adjust_latency: true,
                no_move: true,
                no_inhibit_auto_suspend: passive,
                ..StreamFlags::default()
            },
            props,
            ..Default::default()
        };
        // PipeWire answers once the stream runs, which a passive one does only when the device does.
        let waker = (passive && self.is_pipewire).then(|| protocol::RecordStreamParams {
            flags: StreamFlags {
                no_inhibit_auto_suspend: false,
                ..params.flags
            },
            props: properties(c"Waking a device"),
            ..params.clone()
        });
        let mut connection = Connection::open()?;
        let creation = connection.send(&Command::CreateRecordStream(params))?;
        let version = connection.version;
        let (channel, opening) = if passive {
            let waker = match waker {
                Some(params) => {
                    let mut waker = Connection::open()?;
                    waker.send(&Command::CreateRecordStream(params))?;
                    Some(waker)
                }
                None => None,
            };
            sink.health().set_opening();
            let opening = stream::Opening::new(creation, waker.map(|waker| waker.socket));
            (connection::CONTROL, Some(opening))
        } else {
            let reply: protocol::CreateRecordStreamReply = connection.answer(creation)?;
            (reply.channel, None)
        };
        let stream = stream::Stream {
            channel,
            format,
            version,
            requested: 0,
        };
        Ok(OpenStream::new(stream::record(
            connection.socket,
            stream,
            opening,
            sink,
        )?))
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        let known = self.known(id, Direction::Output)?;
        let format = request.format;
        let period = period(&request);
        let params = protocol::PlaybackStreamParams {
            sample_spec: spec(format),
            channel_map: known.map,
            sink_name: Some(node_name(id)?),
            buffer_attr: BufferAttr {
                max_length: bytes(4 * period, format),
                target_length: bytes(2 * period, format),
                pre_buffering: 0,
                minimum_request_length: bytes(period, format),
                ..BufferAttr::default()
            },
            flags: StreamFlags {
                adjust_latency: true,
                no_move: true,
                ..StreamFlags::default()
            },
            props: properties(c"Mixer output"),
            ..Default::default()
        };
        let mut connection = Connection::open()?;
        let reply: protocol::CreatePlaybackStreamReply =
            connection.ask(&Command::CreatePlaybackStream(params))?;
        let stream = stream::Stream {
            channel: reply.channel,
            format,
            version: connection.version,
            requested: reply.requested_bytes,
        };
        Ok(OpenStream::new(stream::play(
            connection.socket,
            stream,
            feed,
        )?))
    }
}
