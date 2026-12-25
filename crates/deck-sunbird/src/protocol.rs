//! What the plugin and the app say to each other.
//!
//! The control channel carries length-prefixed JSON: four bytes with the length in little-endian
//! order, then one [`ClientMessage`] (app to plugin) or [`ServerMessage`] (plugin to app). Media
//! never goes through it, see [`crate::ring`].
//!
//! The app speaks first and names every version it understands; the plugin picks the highest
//! common one or refuses. Within a version messages may gain fields and new messages may appear:
//! missing fields have defaults, unknown ones are ignored, and an unknown message reads as
//! `Unknown`.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Names the protocol in the first message, so that a stranger on the socket is noticed.
pub const MAGIC: &str = "rizzy-deck-sunbird";
/// The versions this build speaks.
pub const VERSIONS: VersionRange = VersionRange { min: 1, max: 1 };
/// Longest message accepted. A call of a thousand people needs about 300 kB.
pub const MAX_MESSAGE: usize = 4 << 20;

/// An inclusive range of protocol versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionRange {
    /// The oldest one understood.
    pub min: u16,
    /// The newest one understood.
    pub max: u16,
}

impl VersionRange {
    /// The newest version both sides understand.
    pub fn common(self, other: Self) -> Option<u16> {
        let max = self.max.min(other.max);
        (max >= self.min.max(other.min)).then_some(max)
    }

    /// As a range of the standard library.
    pub fn range(self) -> RangeInclusive<u16> {
        self.min..=self.max
    }
}

/// What a message of the app says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// The first message of a connection.
    Hello {
        /// [`MAGIC`].
        magic: String,
        /// What the app understands.
        versions: VersionRange,
        /// Name and version of the app, for the plugin's settings page.
        #[serde(default)]
        client: String,
    },
    /// All the media the app wants from now on. Replaces the previous request.
    Want {
        /// Streams that do not exist yet start when they do.
        streams: Vec<StreamKey>,
    },
    /// From a newer app; to be ignored.
    #[serde(other)]
    Unknown,
}

/// What a message of the plugin says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Accepts the connection.
    Welcome {
        /// The version spoken from here on.
        version: u16,
        /// Version of the plugin.
        #[serde(default)]
        plugin: String,
        /// Discord's process id.
        #[serde(default)]
        pid: u32,
        /// Rings whenever a ring buffer got something new.
        doorbell: HandleRef,
    },
    /// Turns the connection down; the plugin hangs up after it.
    Refuse {
        /// Why, in words.
        message: String,
        /// What the plugin understands.
        versions: VersionRange,
        /// Whether trying again soon makes sense.
        #[serde(default)]
        reason: RefuseReason,
    },
    /// The whole state, sent after `Welcome` and after every change.
    State(Snapshot),
    /// Somebody began or stopped speaking.
    Speaking {
        /// Who.
        user_id: String,
        /// Whether they speak now.
        speaking: bool,
        /// When, by [`crate::clock`].
        at_ns: u64,
    },
    /// New shared memory for a stream. Replaces the ring the stream had.
    RingOpen {
        /// Number of the ring, never reused within a connection.
        ring: u32,
        /// What goes through it.
        stream: StreamKey,
        /// Its shape.
        layout: RingLayout,
        /// The memory.
        memory: HandleRef,
    },
    /// Nothing more comes through this ring.
    RingClose {
        /// Its number.
        ring: u32,
    },
    /// From a newer plugin; to be ignored.
    #[serde(other)]
    Unknown,
}

/// Why the plugin turns a connection down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefuseReason {
    /// There is no common version of the protocol.
    #[default]
    Version,
    /// Another app is connected. Nothing is wrong with this one.
    Busy,
    /// From a newer plugin.
    #[serde(other)]
    Unknown,
}

/// How the other side gets hold of a system object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandleRef {
    /// The next file descriptor that arrives on the socket (Unix).
    Fd,
    /// A kernel object of this name (Windows).
    Name(String),
}

/// Sound or picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Media {
    /// Sound.
    Audio,
    /// Pictures.
    Video,
}

/// One stream of media: the sound or the pictures of a source.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StreamKey {
    /// [`Source::id`].
    pub source: String,
    /// Which half of it.
    pub media: Media,
}

impl StreamKey {
    /// The sound of `source`.
    pub fn audio(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            media: Media::Audio,
        }
    }

    /// The pictures of `source`.
    pub fn video(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            media: Media::Video,
        }
    }
}

/// Shape of a ring buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingLayout {
    /// Number of slots.
    pub slots: u32,
    /// Payload bytes a slot has room for.
    pub slot_size: u32,
}

/// Everything about the current call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    /// The call the user is in.
    pub call: Option<Call>,
    /// Everybody in it, sorted by id.
    pub participants: Vec<Participant>,
    /// What can be passed through, sorted by id.
    pub sources: Vec<Source>,
    /// Whether Discord's media can be read.
    pub tap: TapStatus,
}

/// What kind of channel a call is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallKind {
    /// A voice channel of a server.
    #[default]
    Server,
    /// A direct message.
    Dm,
    /// A group.
    DmGroup,
}

/// Where a call takes place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Call {
    /// Kind of channel.
    pub kind: CallKind,
    /// Server id.
    pub guild_id: Option<String>,
    /// Server name; empty outside servers.
    pub guild_name: String,
    /// Channel id.
    pub channel_id: String,
    /// Name of the channel, the group or the other person.
    pub channel_name: String,
}

/// Somebody in the call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Participant {
    /// Discord user id.
    pub user_id: String,
    /// Display name.
    pub name: String,
    /// Picture on Discord's CDN.
    pub avatar_url: String,
    /// The user of this Discord.
    pub is_self: bool,
    /// Muted, by themselves or by the server.
    pub muted: bool,
    /// Deafened, by themselves or by the server.
    pub deafened: bool,
    /// Has a Go Live stream.
    pub streaming: bool,
    /// Has the camera on.
    pub camera: bool,
}

/// What a source is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    /// The voice of a participant.
    Voice,
    /// The user's own microphone.
    Microphone,
    /// A Go Live stream, with sound.
    Stream,
    /// A camera.
    Camera,
    /// From a newer plugin.
    #[serde(other)]
    Unknown,
}

impl SourceType {
    /// Whether it has sound.
    pub const fn has_audio(self) -> bool {
        matches!(self, Self::Voice | Self::Microphone | Self::Stream)
    }

    /// Whether it has pictures.
    pub const fn has_video(self) -> bool {
        matches!(self, Self::Stream | Self::Camera)
    }

    const fn tag(self) -> &'static str {
        match self {
            Self::Voice => "voice",
            Self::Microphone => "microphone",
            Self::Stream => "stream",
            Self::Camera => "camera",
            Self::Unknown => "unknown",
        }
    }
}

/// Something that can be passed through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// See [`source_id`].
    pub id: String,
    /// What it is.
    pub kind: SourceType,
    /// Whose it is.
    pub user_id: String,
    /// Whether anything of it can be received right now: its sound, its pictures or both. A
    /// stream nobody opened in Discord is not live.
    #[serde(default)]
    pub live: bool,
    /// Whether its sound can be received.
    #[serde(default)]
    pub audio_live: bool,
    /// Whether its pictures can be received.
    #[serde(default)]
    pub video_live: bool,
    /// Why it is not live, or why only one half of it is, for the user; or empty.
    #[serde(default)]
    pub note: String,
}

/// The id of a source. It stays the same in every call, so a scene can refer to it.
///
/// ```
/// use deck_sunbird::protocol::{SourceType, parse_source_id, source_id};
/// let id = source_id("80351110224678912", SourceType::Stream);
/// assert_eq!(id, "discord:80351110224678912:stream");
/// assert_eq!(parse_source_id(&id), Some(("80351110224678912", SourceType::Stream)));
/// ```
pub fn source_id(user_id: &str, kind: SourceType) -> String {
    format!("discord:{user_id}:{}", kind.tag())
}

/// Takes the id of a source apart.
pub fn parse_source_id(id: &str) -> Option<(&str, SourceType)> {
    let (user, tag) = id.strip_prefix("discord:")?.split_once(':')?;
    let kind = [
        SourceType::Voice,
        SourceType::Microphone,
        SourceType::Stream,
        SourceType::Camera,
    ]
    .into_iter()
    .find(|kind| kind.tag() == tag)?;
    (!user.is_empty() && user.bytes().all(|b| b.is_ascii_digit())).then_some((user, kind))
}

/// Whether the plugin can read Discord's media.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TapStatus {
    /// How it stands.
    pub state: TapState,
    /// More about it, for the user; or empty.
    pub message: String,
}

/// See [`TapStatus`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TapState {
    /// Not known yet.
    #[default]
    Starting,
    /// Sound and pictures can be read.
    Ready,
    /// Only sound can be read.
    AudioOnly,
    /// Discord has to be restarted first.
    NeedsRestart,
    /// This Discord version or system is not supported; only the call state and events work.
    Unsupported,
    /// From a newer plugin.
    #[serde(other)]
    Unknown,
}

/// A message that could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    /// The length is beyond [`MAX_MESSAGE`], so this is probably something else talking.
    #[error("a message of {0} bytes is longer than allowed")]
    TooLong(usize),
    /// Not the JSON it should be.
    #[error("malformed message: {0}")]
    Json(#[from] serde_json::Error),
    /// A file descriptor or a name that should have come with the message did not.
    #[error("a message came without its {0}")]
    MissingHandle(&'static str),
}

/// A message as it goes onto the control channel.
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, ProtocolError> {
    let mut out = vec![0; 4];
    serde_json::to_writer(&mut out, message)?;
    let len = out.len() - 4;
    if len > MAX_MESSAGE {
        return Err(ProtocolError::TooLong(len));
    }
    out[..4].copy_from_slice(&(len as u32).to_le_bytes());
    Ok(out)
}

/// Puts messages back together from whatever pieces arrive.
#[derive(Debug, Default)]
pub struct Decoder {
    buffer: Vec<u8>,
    /// Bytes at the start that are done with.
    used: usize,
}

impl Decoder {
    /// Where to append received bytes.
    pub fn buffer(&mut self) -> &mut Vec<u8> {
        self.buffer.drain(..self.used);
        self.used = 0;
        &mut self.buffer
    }

    /// The next complete message, or `None` until more has arrived.
    pub fn message<T: DeserializeOwned>(&mut self) -> Result<Option<T>, ProtocolError> {
        let rest = &self.buffer[self.used..];
        let Some((head, body)) = rest.split_first_chunk::<4>() else {
            return Ok(None);
        };
        let len = u32::from_le_bytes(*head) as usize;
        if len > MAX_MESSAGE {
            return Err(ProtocolError::TooLong(len));
        }
        let Some(body) = body.get(..len) else {
            return Ok(None);
        };
        let message = serde_json::from_slice(body);
        self.used += 4 + len;
        Ok(Some(message?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        Snapshot {
            call: Some(Call {
                kind: CallKind::Server,
                guild_id: Some("1".into()),
                guild_name: "Guild \"q\"".into(),
                channel_id: "2".into(),
                channel_name: "Zoë".into(),
            }),
            participants: vec![Participant {
                user_id: "3".into(),
                name: "ann".into(),
                streaming: true,
                ..Participant::default()
            }],
            sources: vec![Source {
                id: source_id("3", SourceType::Stream),
                kind: SourceType::Stream,
                user_id: "3".into(),
                live: true,
                audio_live: true,
                video_live: false,
                note: "no pictures".into(),
            }],
            tap: TapStatus {
                state: TapState::Ready,
                message: String::new(),
            },
        }
    }

    #[test]
    fn versions_are_negotiated() {
        let range = |min, max| VersionRange { min, max };
        assert_eq!(range(1, 3).common(range(2, 5)), Some(3));
        assert_eq!(range(2, 5).common(range(1, 3)), Some(3));
        assert_eq!(range(1, 1).common(range(1, 9)), Some(1));
        assert_eq!(range(1, 2).common(range(3, 4)), None);
        assert_eq!(range(5, 6).common(range(3, 4)), None);
        assert!(VERSIONS.range().contains(&VERSIONS.max));
    }

    #[test]
    fn messages_survive_any_split() {
        let messages = [
            ServerMessage::Welcome {
                version: 1,
                plugin: "0.1.0".into(),
                pid: 7,
                doorbell: HandleRef::Name("Local\\x".into()),
            },
            ServerMessage::State(sample()),
            ServerMessage::RingOpen {
                ring: 4,
                stream: StreamKey::video("discord:3:stream"),
                layout: RingLayout {
                    slots: 4,
                    slot_size: 4096,
                },
                memory: HandleRef::Fd,
            },
            ServerMessage::Speaking {
                user_id: "3".into(),
                speaking: true,
                at_ns: u64::MAX,
            },
            ServerMessage::RingClose { ring: 4 },
        ];
        let bytes: Vec<u8> = messages.iter().flat_map(|m| encode(m).unwrap()).collect();
        for size in [1, 3, 7, 64, bytes.len()] {
            let mut decoder = Decoder::default();
            let mut got = Vec::new();
            for piece in bytes.chunks(size) {
                decoder.buffer().extend_from_slice(piece);
                while let Some(message) = decoder.message::<ServerMessage>().unwrap() {
                    got.push(message);
                }
            }
            assert_eq!(got, messages, "in pieces of {size}");
        }
    }

    #[test]
    fn newer_messages_and_fields_are_tolerated() {
        let read = |json: &str| serde_json::from_str::<ClientMessage>(json).unwrap();
        assert_eq!(
            read(r#"{"type":"dance","tempo":3}"#),
            ClientMessage::Unknown
        );
        assert_eq!(
            read(r#"{"type":"want","streams":[],"extra":1}"#),
            ClientMessage::Want { streams: vec![] }
        );
        let state: ServerMessage = serde_json::from_str(
            r#"{"type":"state","sources":[{"id":"x","kind":"hologram","user_id":"1"}],"tap":{"state":"odd"}}"#,
        )
        .unwrap();
        let ServerMessage::State(state) = state else {
            panic!("{state:?}");
        };
        assert_eq!(state.sources[0].kind, SourceType::Unknown);
        assert_eq!(state.tap.state, TapState::Unknown);
        assert!(state.call.is_none());
        // Before there were reasons, a refusal was about versions.
        for (reason, expected) in [
            ("", RefuseReason::Version),
            (r#","reason":"busy""#, RefuseReason::Busy),
            (r#","reason":"tired""#, RefuseReason::Unknown),
        ] {
            let json = format!(
                r#"{{"type":"refuse","message":"no","versions":{{"min":1,"max":1}}{reason}}}"#
            );
            let message: ServerMessage = serde_json::from_str(&json).unwrap();
            assert!(matches!(message, ServerMessage::Refuse { reason, .. } if reason == expected));
        }
    }

    #[test]
    fn nonsense_is_an_error_and_not_an_allocation() {
        let mut decoder = Decoder::default();
        decoder.buffer().extend_from_slice(b"GET / HTTP/1.1\r\n");
        assert!(matches!(
            decoder.message::<ClientMessage>(),
            Err(ProtocolError::TooLong(_))
        ));
        let mut decoder = Decoder::default();
        decoder
            .buffer()
            .extend_from_slice(&[2, 0, 0, 0, b'{', b'!']);
        decoder
            .buffer()
            .extend_from_slice(&encode(&ClientMessage::Want { streams: vec![] }).unwrap());
        assert!(matches!(
            decoder.message::<ClientMessage>(),
            Err(ProtocolError::Json(_))
        ));
        assert!(
            decoder.message::<ClientMessage>().unwrap().is_some(),
            "the one after it is intact"
        );
        assert!(decoder.message::<ClientMessage>().unwrap().is_none());
    }

    #[test]
    fn source_ids_are_checked() {
        for kind in [
            SourceType::Voice,
            SourceType::Microphone,
            SourceType::Stream,
            SourceType::Camera,
        ] {
            assert_eq!(parse_source_id(&source_id("42", kind)), Some(("42", kind)));
        }
        for bad in [
            "",
            "discord:",
            "discord:42",
            "discord::voice",
            "discord:4x:voice",
            "discord:42:unknown",
            "screen:42:voice",
        ] {
            assert_eq!(parse_source_id(bad), None, "{bad}");
        }
    }
}
