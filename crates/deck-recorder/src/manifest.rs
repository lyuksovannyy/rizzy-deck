//! `manifest.json`: what is in the folder of a recording.
//!
//! The format is that of the author's Discord call recorder, so that its recordings window opens
//! these folders too. It rejects files with an unknown `kind` of track or call, therefore a window
//! or display counts as a stream here and the exact source is in the additional field `source`,
//! which that program ignores, like `program` and `complete`.
//!
//! All times are milliseconds from the start of the recording. Every media file starts at that same
//! moment: what came later is padded with black or silence at the front.

use crate::error::RecorderError;
use crate::pacing::FrameRate;
use crate::scene::SourceSpec;
use crate::setup::IsoSource;
use deck_core::media::{SourceId, SourceKind};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// The name of the file.
pub const MANIFEST_FILE: &str = "manifest.json";

/// Somebody a source belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    /// Their Discord user id, or any other id that is always the same.
    pub user_id: String,
    /// Their name.
    pub name: String,
    /// The hash of their avatar on Discord's servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Whether it is the user of this computer.
    pub is_self: bool,
}

/// What kind of conversation was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallType {
    /// A voice channel of a server; also recordings that have nothing to do with a call.
    #[default]
    Server,
    /// A direct message.
    Dm,
    /// A group.
    DmGroup,
}

/// The Discord call that is being recorded, for the manifest and the folder.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CallInfo {
    /// What kind of call it is.
    pub call_type: CallType,
    /// The server.
    pub guild_id: Option<String>,
    /// The name of the server.
    pub guild_name: String,
    /// The icon hash of the server.
    pub guild_icon: Option<String>,
    /// The voice channel, or the channel of the direct message or group.
    pub channel_id: Option<String>,
    /// The name of the channel or group.
    pub channel_name: String,
    /// The icon hash of the group.
    pub channel_icon: Option<String>,
    /// The other person of a direct message.
    pub peer_user_id: Option<String>,
    /// Their name.
    pub peer_username: String,
}

/// What a track holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// Somebody's voice.
    UserAudio,
    /// The microphone of this computer.
    LocalMic,
    /// The sound of a stream, an application or the whole computer.
    StreamAudio,
    /// A stream, display, window or any other picture.
    StreamVideo,
    /// A camera.
    CameraVideo,
}

impl TrackKind {
    /// The kind for a source.
    pub const fn of(kind: SourceKind) -> Self {
        match kind {
            SourceKind::Camera | SourceKind::DiscordCamera => Self::CameraVideo,
            SourceKind::Microphone => Self::LocalMic,
            SourceKind::DiscordUserAudio => Self::UserAudio,
            SourceKind::SystemAudio
            | SourceKind::AppAudio
            | SourceKind::Soundboard
            | SourceKind::Mix => Self::StreamAudio,
            SourceKind::Display
            | SourceKind::Window
            | SourceKind::DiscordStream
            | SourceKind::Image
            | SourceKind::Text
            | SourceKind::Color => Self::StreamVideo,
        }
    }

    /// Whether it is somebody speaking.
    pub const fn is_voice(self) -> bool {
        matches!(self, Self::UserAudio | Self::LocalMic)
    }

    /// Whether it has pictures.
    pub const fn is_video(self) -> bool {
        matches!(self, Self::StreamVideo | Self::CameraVideo)
    }

    /// What marks call it.
    const fn activity(self) -> &'static str {
        match self {
            Self::UserAudio | Self::LocalMic => "speaking",
            Self::StreamAudio | Self::StreamVideo => "stream",
            Self::CameraVideo => "camera",
        }
    }

    /// The file name without extension.
    pub(crate) const fn file_stem(self) -> &'static str {
        match self {
            Self::UserAudio | Self::LocalMic => "audio",
            Self::StreamAudio => "stream audio",
            Self::StreamVideo => "stream",
            Self::CameraVideo => "camera",
        }
    }
}

/// Whether something begins or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkEvent {
    /// It begins.
    Start,
    /// It ends.
    Stop,
}

/// A moment worth finding again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    /// `speaking`, `stream` or `camera`, or `mark` for one set by the user.
    pub kind: String,
    /// Who it is about.
    pub user_id: Option<String>,
    /// Their name, or the name of the source.
    pub label: String,
    /// Whether it begins or ends; absent for marks set by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<MarkEvent>,
    /// When.
    pub start_ms: u64,
    /// For a start, when it stops; otherwise the same as `start_ms`.
    pub end_ms: u64,
    /// A sentence to show.
    pub title: String,
}

impl Mark {
    /// One set by the user.
    pub fn by_user(at_ms: u64, title: impl Into<String>) -> Self {
        let title = title.into();
        Self {
            kind: "mark".to_owned(),
            user_id: None,
            label: title.clone(),
            event: None,
            start_ms: at_ms,
            end_ms: at_ms,
            title,
        }
    }
}

/// Where a track came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackSource {
    /// A picture source, together with the sound in the same file.
    Video {
        /// The source.
        spec: SourceSpec,
        /// Its sound.
        audio: Vec<SourceId>,
    },
    /// A sound source.
    Audio {
        /// The source.
        id: SourceId,
    },
}

/// One file with the media of one source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestTrack {
    /// Different for every track of the recording.
    pub id: String,
    /// What it holds.
    pub kind: TrackKind,
    /// Whose it is, or the name of the source.
    pub label: String,
    /// Who it belongs to.
    pub user_id: Option<String>,
    /// The file, relative to the manifest, with `/` between folders.
    pub file: String,
    /// When the source was first seen or heard. The file is black or silent until then, from
    /// [`Self::file_start_ms`] on.
    pub start_offset_ms: u64,
    /// When the file begins: the time of its first picture or sound, which is also its first timestamp.
    /// Zero, and not written, for all files of a recording. A replay can have videos that begin later,
    /// as their source was not there before; what puts the first picture of every file at zero has to
    /// move them by this much.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub file_start_ms: u64,
    /// From then until it was last seen or heard.
    pub duration_ms: u64,
    /// The size of the file.
    pub bytes: u64,
    /// Pixels across, of a video. It and the two below are missing in older recordings and in those of the
    /// call recorder; the file says it as well.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "if_known"
    )]
    pub width: Option<u32>,
    /// Pixels down, of a video.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "if_known"
    )]
    pub height: Option<u32>,
    /// The frames per second a video was recorded with. There are fewer where its source stood still.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "if_known"
    )]
    pub fps: Option<FrameRate>,
    /// Whether frames that were the same as the one before were left out, so that the times between its
    /// pictures differ: a picture is on until the next one or the end of the track, and `fps` is the grid
    /// they are on. Missing, and not written, where that is not so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skips_unchanged: bool,
    /// When it was on.
    #[serde(default)]
    pub marks: Vec<Mark>,
    /// The source, unknown to the call recorder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TrackSource>,
}

/// The program recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramFile {
    /// The file, relative to the manifest.
    pub file: String,
    /// The names of its audio streams: the mix, then the separate tracks.
    pub audio_streams: Vec<String>,
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
    /// The frames per second it was recorded with. Missing in older recordings.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "if_known"
    )]
    pub fps: Option<FrameRate>,
    /// When the first file begins; see [`ManifestTrack::file_start_ms`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub file_start_ms: u64,
    /// Files that go on where an encoder failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_files: Vec<String>,
    /// When each of [`Self::more_files`] takes over. Until then it is black and silent. Missing in older
    /// recordings: there it is the end of the file before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_from_ms: Vec<u64>,
}

/// A stretch of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// Its start.
    pub start_ms: u64,
    /// Its end.
    pub end_ms: u64,
}

/// Holds from `at_ms` until the next change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceChange {
    /// When it changed.
    pub at_ms: u64,
    /// Whether they are muted.
    #[serde(default)]
    pub muted: bool,
    /// Whether they are deafened.
    #[serde(default)]
    pub deafened: bool,
}

/// Somebody in the call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    /// Their user id.
    pub user_id: String,
    /// Their name.
    #[serde(default)]
    pub name: String,
    /// The hash of their avatar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Whether it is the user of this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_self: bool,
    /// When they were there.
    #[serde(default)]
    pub present: Vec<Span>,
    /// Muted and deafened.
    #[serde(default)]
    pub states: Vec<VoiceChange>,
}

#[expect(clippy::trivially_copy_pass_by_ref)] // As serde calls it.
const fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// A value that nothing depends on: if it is something else than expected, it is left out.
fn if_known<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Value<T> {
        Known(T),
        Other(IgnoredAny),
    }
    Ok(match Value::deserialize(deserializer)? {
        Value::Known(value) => Some(value),
        Value::Other(_) => None,
    })
}

/// The frame rate for frames per second times a thousand, rounded down; `None` if there is none. 59940 is
/// 60000/1001.
pub(crate) fn rate_of(thousandths: u64) -> Option<FrameRate> {
    let thousandths = u32::try_from(thousandths).ok()?;
    let whole = thousandths.div_ceil(1000);
    if whole * 1000 == thousandths {
        return FrameRate::new(whole, 1);
    }
    // Of the rates with a fraction, those of television are 1000/1001 of a whole number.
    if u64::from(whole) * 1_000_000 / 1001 == u64::from(thousandths) {
        return FrameRate::new(whole * 1000, 1001);
    }
    FrameRate::new(thousandths, 1000)
}

const fn yes() -> bool {
    true
}

/// The contents of `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// `recording` or `replay`.
    pub kind: String,
    /// The call that was recorded; its fields are part of the manifest.
    #[serde(flatten)]
    pub call: CallInfo,
    /// The local date, `yyyy-mm-dd`.
    pub date: String,
    /// When the recording started or the replay was saved, in milliseconds since 1970.
    pub created_unix_ms: u64,
    /// The length.
    pub duration_ms: u64,
    /// A file with all voices together.
    pub full_audio: Option<String>,
    /// The files of single sources.
    pub tracks: Vec<ManifestTrack>,
    /// Everything that happened, in order.
    #[serde(default)]
    pub marks: Vec<Mark>,
    /// Everybody in the call, also those without a track.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<Participant>,
    /// The program recording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<ProgramFile>,
    /// False while recording, and for good if the computer crashed meanwhile.
    #[serde(default = "yes")]
    pub complete: bool,
}

impl Manifest {
    /// Loads the manifest in a folder.
    pub fn load(folder: &Path) -> Result<Self, RecorderError> {
        Ok(deck_core::fs::load_json(folder.join(MANIFEST_FILE))?)
    }

    /// Saves it in a folder.
    pub fn save(&self, folder: &Path) -> Result<(), RecorderError> {
        Ok(deck_core::fs::save_json(folder.join(MANIFEST_FILE), self)?)
    }
}

/// When one source was on.
#[derive(Debug, Clone)]
pub(crate) struct Activity {
    pub kind: TrackKind,
    pub user_id: Option<String>,
    pub label: String,
    pub spans: Vec<(u64, u64)>,
}

impl Activity {
    /// A start and a stop for every span.
    pub fn marks(&self) -> Vec<Mark> {
        let what = self.kind.activity();
        let mark = |event, at, end| {
            let verb = match event {
                MarkEvent::Start => "started",
                MarkEvent::Stop => "stopped",
            };
            Mark {
                kind: what.to_owned(),
                user_id: self.user_id.clone(),
                label: self.label.clone(),
                event: Some(event),
                start_ms: at,
                end_ms: end,
                title: format!("{} {verb} {what}", self.label),
            }
        };
        self.spans
            .iter()
            .flat_map(|(start, end)| {
                [
                    mark(MarkEvent::Start, *start, *end),
                    mark(MarkEvent::Stop, *end, *end),
                ]
            })
            .collect()
    }

    /// Cuts out the part from `from` for `len` milliseconds, which becomes the new time zero.
    pub fn window(mut self, from: u64, len: u64) -> Self {
        self.spans = self
            .spans
            .into_iter()
            .map(|(start, end)| {
                let cut = |at: u64| at.clamp(from, from + len) - from;
                (cut(start), cut(end))
            })
            .filter(|(start, end)| start < end)
            .collect();
        self
    }
}

/// All marks of a recording in order. A stream and its sound do not count twice.
pub(crate) fn merge_marks(activities: &[Activity], by_user: &[Mark]) -> Vec<Mark> {
    let mut merged: Vec<Activity> = Vec::new();
    let mut seen: HashMap<(&str, Option<&str>, &str), usize> = HashMap::new();
    for activity in activities {
        let who = activity.user_id.as_deref();
        let label = if who.is_some() { "" } else { &activity.label };
        let key = (activity.kind.activity(), who, label);
        match seen.get(&key) {
            Some(at) => merged[*at].spans.extend(&activity.spans),
            None => {
                seen.insert(key, merged.len());
                merged.push(activity.clone());
            }
        }
    }
    let mut marks = by_user.to_vec();
    for mut activity in merged {
        activity.spans.sort_unstable();
        activity.spans.dedup_by(|next, last| {
            let joined = next.0 <= last.1;
            if joined {
                last.1 = last.1.max(next.1);
            }
            joined
        });
        marks.extend(activity.marks());
    }
    marks.sort_by_key(|mark| mark.start_ms);
    marks
}

/// A participant of a call as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParticipantState {
    /// Who.
    pub person: Person,
    /// Whether they are muted.
    pub muted: bool,
    /// Whether they are deafened.
    pub deafened: bool,
    /// Everything of them that can be recorded into files of its own now: their voice, and their
    /// stream and camera while these are on. See [`CallRule`](crate::CallRule).
    pub sources: Vec<IsoSource>,
}

/// A shorter absence is a hiccup of the connection, not somebody leaving.
const REJOIN_MS: u64 = 3_000;

/// Who was there and when, in milliseconds of the media clock. Kept from call to call, as an instant
/// replay looks back.
#[derive(Debug, Clone, Default)]
pub(crate) struct Roster {
    people: Vec<Present>,
}

#[derive(Debug, Clone)]
struct Present {
    person: Person,
    /// The last span is open while its end is `None`.
    spans: Vec<(u64, Option<u64>)>,
    states: Vec<VoiceChange>,
}

impl Roster {
    /// Notes who is there now.
    pub fn update(&mut self, now: u64, people: &[ParticipantState]) {
        for known in &mut self.people {
            let here = people
                .iter()
                .any(|p| p.person.user_id == known.person.user_id);
            if !here && let Some((_, end @ None)) = known.spans.last_mut() {
                *end = Some(now);
            }
        }
        for ParticipantState {
            person,
            muted,
            deafened,
            ..
        } in people
        {
            let known = self
                .people
                .iter()
                .position(|p| p.person.user_id == person.user_id);
            let at = known.unwrap_or_else(|| {
                self.people.push(Present {
                    person: person.clone(),
                    spans: Vec::new(),
                    states: Vec::new(),
                });
                self.people.len() - 1
            });
            let known = &mut self.people[at];
            if !person.name.is_empty() {
                known.person.name.clone_from(&person.name);
            }
            if person.avatar.is_some() {
                known.person.avatar.clone_from(&person.avatar);
            }
            known.person.is_self = person.is_self;
            match known.spans.last_mut() {
                Some((_, None)) => {}
                Some((_, end)) if end.is_some_and(|end| now.saturating_sub(end) < REJOIN_MS) => {
                    *end = None;
                }
                _ => known.spans.push((now, None)),
            }
            let last = known.states.last();
            if last.is_none_or(|s| (s.muted, s.deafened) != (*muted, *deafened)) {
                known.states.push(VoiceChange {
                    at_ms: now,
                    muted: *muted,
                    deafened: *deafened,
                });
            }
        }
    }

    /// Forgets everybody who left before `now` minus `keep` milliseconds.
    pub fn forget(&mut self, now: u64, keep: u64) {
        self.people.retain(|person| {
            let left = person.spans.last().and_then(|(_, end)| *end);
            left.is_none_or(|left| left + keep >= now)
        });
    }

    /// Everybody who was there at some time of a recording. `out_ms` gives the time in the recording
    /// for a time of the clock, and stands still outside of it.
    pub fn participants(&self, out_ms: impl Fn(u64) -> u64, end_ms: u64) -> Vec<Participant> {
        let mut found: Vec<Participant> = self
            .people
            .iter()
            .filter_map(|person| {
                let present: Vec<Span> = person
                    .spans
                    .iter()
                    .map(|(start, end)| Span {
                        start_ms: out_ms(*start),
                        end_ms: end.map_or(end_ms, &out_ms),
                    })
                    .filter(|span| span.start_ms < span.end_ms)
                    .collect();
                if present.is_empty() {
                    return None;
                }
                let mut states: Vec<VoiceChange> = Vec::new();
                for state in &person.states {
                    let at_ms = out_ms(state.at_ms);
                    if at_ms >= end_ms {
                        break;
                    }
                    // Of those before the start only the last counts.
                    if states.last().is_some_and(|last| last.at_ms == at_ms) {
                        states.pop();
                    }
                    states.push(VoiceChange { at_ms, ..*state });
                }
                let Person {
                    user_id,
                    name,
                    avatar,
                    is_self,
                } = person.person.clone();
                Some(Participant {
                    user_id,
                    name,
                    avatar,
                    is_self,
                    present,
                    states,
                })
            })
            .collect();
        found.sort_by_key(|person| person.present[0].start_ms);
        found
    }
}

/// Characters with a meaning in ffmpeg's metadata files.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | '=' | ';' | '#' => out.extend(['\\', c]),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The marks set by the user as chapters in ffmpeg's metadata format; `None` if there are none.
pub(crate) fn chapters(marks: &[Mark], duration_ms: u64) -> Option<String> {
    let mut starts: Vec<(u64, &str)> = marks
        .iter()
        .filter(|mark| mark.kind == "mark" && mark.start_ms < duration_ms)
        .map(|mark| (mark.start_ms, mark.title.as_str()))
        .collect();
    let first = starts.first()?.0;
    if first > 0 {
        starts.insert(0, (0, "Start"));
    }
    let mut out = String::from(";FFMETADATA1\n");
    for (i, (start, title)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(duration_ms, |next| next.0);
        let end = end.max(start + 1);
        out.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle={}\n",
            escape(title)
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activity(kind: TrackKind, user: &str, spans: &[(u64, u64)]) -> Activity {
        Activity {
            kind,
            user_id: Some(user.into()),
            label: format!("name{user}"),
            spans: spans.to_vec(),
        }
    }

    fn manifest() -> Manifest {
        let voice = activity(TrackKind::UserAudio, "1", &[(100, 900)]);
        Manifest {
            kind: "recording".into(),
            call: CallInfo {
                call_type: CallType::Dm,
                peer_user_id: Some("1".into()),
                ..CallInfo::default()
            },
            date: "2026-12-24".into(),
            created_unix_ms: 5,
            duration_ms: 1000,
            full_audio: Some("all audio.flac".into()),
            tracks: vec![ManifestTrack {
                id: "a".into(),
                kind: TrackKind::UserAudio,
                label: "name1".into(),
                user_id: Some("1".into()),
                file: "name1 (1)/audio.flac".into(),
                start_offset_ms: 100,
                file_start_ms: 0,
                duration_ms: 800,
                bytes: 7,
                width: None,
                height: None,
                fps: None,
                skips_unchanged: false,
                marks: voice.marks(),
                source: Some(TrackSource::Audio { id: "x".into() }),
            }],
            marks: merge_marks(&[voice], &[Mark::by_user(500, "Here")]),
            participants: Vec::new(),
            program: Some(ProgramFile {
                file: "program.mkv".into(),
                audio_streams: vec!["Program".into()],
                width: 2,
                height: 2,
                fps: FrameRate::new(60_000, 1001),
                file_start_ms: 0,
                more_files: Vec::new(),
                more_from_ms: Vec::new(),
            }),
            complete: true,
        }
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest();
        manifest.save(dir.path()).unwrap();
        assert_eq!(Manifest::load(dir.path()).unwrap(), manifest);
    }

    /// The fields the call recorder insists on, with its names for the variants.
    #[test]
    fn the_call_recorder_can_read_it() {
        let json = serde_json::to_value(manifest()).unwrap();
        for text in ["guild_name", "channel_name", "peer_username", "date"] {
            assert!(json[text].is_string(), "{text}");
        }
        for number in ["created_unix_ms", "duration_ms"] {
            assert!(json[number].is_u64(), "{number}");
        }
        assert_eq!(json["call_type"], "dm");
        let track = &json["tracks"][0];
        assert_eq!(track["kind"], "user_audio");
        for field in ["id", "label", "file"] {
            assert!(track[field].is_string(), "{field}");
        }
        for field in ["start_offset_ms", "duration_ms", "bytes"] {
            assert!(track[field].is_u64(), "{field}");
        }
        assert_eq!(json["marks"][0]["event"], "start");
        assert_eq!(json["marks"][1]["kind"], "mark");
        // And the other way round: a manifest of the call recorder.
        let old = r#"{"kind":"replay","call_type":"server","guild_id":"1","guild_name":"G",
            "channel_id":null,"channel_name":"C","peer_user_id":null,"peer_username":"",
            "date":"","created_unix_ms":1,"duration_ms":2,"full_audio":null,"tracks":[]}"#;
        let old: Manifest = serde_json::from_str(old).unwrap();
        assert!(old.complete && old.program.is_none());
        assert_eq!(old.call.guild_name, "G");
    }

    #[test]
    fn sizes_are_left_out_when_they_are_not_known() {
        let mut track = manifest().tracks.remove(0);
        let json = serde_json::to_value(&track).unwrap();
        for field in ["width", "height", "fps"] {
            assert!(json.get(field).is_none(), "{field}");
        }
        (track.width, track.height) = (Some(1920), Some(1080));
        track.fps = Some(FrameRate::FPS_60);
        let mut json = serde_json::to_value(&track).unwrap();
        assert_eq!((&json["width"], &json["fps"]), (&1920.into(), &60.into()));
        assert_eq!(
            serde_json::from_value::<ManifestTrack>(json.clone()).unwrap(),
            track
        );
        // Another program may have fields of the same name. That must not make the recording unreadable.
        json["fps"] = 59.94.into();
        json["width"] = "wide".into();
        json["height"] = serde_json::Value::Null;
        let read: ManifestTrack = serde_json::from_value(json).unwrap();
        assert_eq!((read.width, read.height, read.fps), (None, None, None));
    }

    #[test]
    fn rates_come_back_from_thousandths() {
        for (num, den) in [
            (60, 1),
            (60_000, 1001),
            (24_000, 1001),
            (30_000, 1001),
            (12_500, 1000),
        ] {
            let rate = FrameRate::new(num, den).unwrap();
            assert_eq!(rate_of((rate.as_f64() * 1000.0) as u64), Some(rate));
        }
        assert_eq!(rate_of(0), None);
        assert_eq!(rate_of(u64::MAX), None);
    }

    #[test]
    fn a_stream_and_its_sound_are_one_activity() {
        let marks = merge_marks(
            &[
                activity(TrackKind::StreamVideo, "1", &[(0, 500), (900, 1000)]),
                activity(TrackKind::StreamAudio, "1", &[(100, 600)]),
                activity(TrackKind::CameraVideo, "1", &[(200, 300)]),
            ],
            &[],
        );
        let short: Vec<_> = marks
            .iter()
            .map(|m| (m.title.as_str(), m.start_ms, m.end_ms))
            .collect();
        assert_eq!(
            short,
            [
                ("name1 started stream", 0, 600),
                ("name1 started camera", 200, 300),
                ("name1 stopped camera", 300, 300),
                ("name1 stopped stream", 600, 600),
                ("name1 started stream", 900, 1000),
                ("name1 stopped stream", 1000, 1000),
            ]
        );
        let cut = activity(TrackKind::StreamVideo, "1", &[(0, 500), (900, 1000)]).window(400, 200);
        assert_eq!(cut.spans, [(0, 100)]);
    }

    #[test]
    fn roster_keeps_joins_and_states() {
        let state = |id: &str, muted| ParticipantState {
            sources: Vec::new(),
            person: Person {
                user_id: id.into(),
                name: format!("n{id}"),
                ..Person::default()
            },
            muted,
            deafened: false,
        };
        let mut roster = Roster::default();
        roster.update(1_000, &[state("1", false)]);
        roster.update(20_000, &[state("1", false), state("2", true)]);
        roster.update(30_000, &[state("1", true), state("2", true)]);
        roster.update(35_000, &[state("1", true)]);
        roster.update(35_100, &[state("1", true), state("2", true)]);
        roster.update(40_000, &[state("1", true)]);
        let out = |ms: u64| ms.clamp(10_000, 60_000) - 10_000;
        let got = roster.participants(out, 50_000);
        assert_eq!(got.len(), 2);
        let span = |start_ms, end_ms| Span { start_ms, end_ms };
        assert_eq!(got[0].present, [span(0, 50_000)]);
        let changes: Vec<_> = got[0].states.iter().map(|s| (s.at_ms, s.muted)).collect();
        assert_eq!(changes, [(0, false), (20_000, true)]);
        assert_eq!(got[1].present, [span(10_000, 30_000)]);
        roster.forget(100_000, 1_000);
        assert_eq!(roster.participants(|ms| ms, 200_000).len(), 1);
    }

    #[test]
    fn marks_become_chapters() {
        assert_eq!(chapters(&[], 1000), None);
        let text = chapters(&[Mark::by_user(400, "a=b;\n")], 1000).unwrap();
        assert!(text.contains("START=0\nEND=400\ntitle=Start\n"), "{text}");
        assert!(
            text.contains("START=400\nEND=1000\ntitle=a\\=b\\; \n"),
            "{text}"
        );
    }
}
