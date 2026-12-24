//! The library of the Discord Call Recorder plugin.
//!
//! The recorder writes one folder per recording, with one file per track and a `manifest.json`:
//!
//! ```text
//! ~/Videos/DiscordCallRecorder/
//!   Server <name> (<guild id>)/<voice channel> (<channel id>)/2026-12-22 14-46-38/
//!   DM <user> (<user id>)/2026-12-22 14-46-38/
//!   DM Group <name> (<channel id>)/2026-12-22 14-46-38/
//! ```
//!
//! The folder names are for people. This reader takes everything from the manifests, wherever
//! below the root they are, and skips folders that start with a dot, where the recorder keeps
//! unfinished exports. It never writes.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::Deserialize;

use crate::protocol::CallKind;

/// Folders deeper than this below the root are not searched. The recorder uses three levels.
const MAX_DEPTH: usize = 8;
const MANIFEST: &str = "manifest.json";

/// A folder with recordings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    root: PathBuf,
}

/// A manifest that could not be read.
#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    /// The library or a manifest cannot be read.
    #[error("cannot read {}: {source}", path.display())]
    Read {
        /// Of what.
        path: PathBuf,
        /// The reason.
        source: std::io::Error,
    },
    /// Not a manifest of the recorder.
    #[error("{} is not a recording's manifest: {source}", path.display())]
    Manifest {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        source: serde_json::Error,
    },
}

/// What a library contains.
#[derive(Debug, Default)]
pub struct Listing {
    /// Newest first.
    pub recordings: Vec<Recording>,
    /// Folders and manifests that could not be read.
    pub damaged: Vec<RecordingError>,
}

/// A finished recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    /// Its folder.
    pub dir: PathBuf,
    /// What the recorder wrote about it.
    pub manifest: Manifest,
}

/// `manifest.json`. Fields that older recorders did not write are empty.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// How it was made.
    pub kind: RecordingKind,
    /// Where the call was.
    #[serde(default)]
    pub call_type: CallKind,
    /// Server id.
    #[serde(default)]
    pub guild_id: Option<String>,
    /// Server name.
    #[serde(default)]
    pub guild_name: String,
    /// Icon hash of the server on Discord's CDN.
    #[serde(default)]
    pub guild_icon: Option<String>,
    /// Channel id.
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Channel name.
    #[serde(default)]
    pub channel_name: String,
    /// Icon hash of a group on Discord's CDN.
    #[serde(default)]
    pub channel_icon: Option<String>,
    /// The other person of a direct message.
    #[serde(default)]
    pub peer_user_id: Option<String>,
    /// Their name.
    #[serde(default)]
    pub peer_username: String,
    /// Local date and time, for display.
    #[serde(default)]
    pub date: String,
    /// Start of a recording, or the end of a replay. See [`Recording::started`].
    pub created_unix_ms: u64,
    /// Length.
    pub duration_ms: u64,
    /// The file with all sound mixed.
    #[serde(default)]
    pub full_audio: Option<String>,
    /// One per person and kind of media.
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Speaking, streams and cameras of the whole call.
    #[serde(default)]
    pub marks: Vec<Mark>,
    /// Everybody in the call, also those without a track.
    #[serde(default)]
    pub participants: Vec<RecordedParticipant>,
}

/// How a recording was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingKind {
    /// Started and stopped.
    Recording,
    /// The last minutes, saved afterwards.
    Replay,
    /// From a newer recorder.
    #[serde(other)]
    Unknown,
}

/// What a track is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// Somebody's voice.
    UserAudio,
    /// The user's microphone.
    LocalMic,
    /// Sound of a Go Live stream.
    StreamAudio,
    /// Pictures of a Go Live stream.
    StreamVideo,
    /// Somebody's camera.
    CameraVideo,
    /// From a newer recorder.
    #[serde(other)]
    Unknown,
}

impl TrackKind {
    /// Whether it has pictures.
    pub const fn is_video(self) -> bool {
        matches!(self, Self::StreamVideo | Self::CameraVideo)
    }
}

/// A file of a recording.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Track {
    /// Unique within the recording.
    pub id: String,
    /// What it is.
    pub kind: TrackKind,
    /// Name of its owner.
    #[serde(default)]
    pub label: String,
    /// Its owner.
    #[serde(default)]
    pub user_id: Option<String>,
    /// File name below the recording's folder. See [`Recording::track_file`].
    pub file: String,
    /// When it begins, from the start of the recording.
    #[serde(default)]
    pub start_offset_ms: u64,
    /// Length.
    #[serde(default)]
    pub duration_ms: u64,
    /// Size of the file.
    #[serde(default)]
    pub bytes: u64,
    /// What happens in it.
    #[serde(default)]
    pub marks: Vec<Mark>,
}

/// Something that happened during a recording.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Mark {
    /// `speaking`, `stream`, `camera` or `blank`.
    pub kind: String,
    /// Who.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Their name.
    #[serde(default)]
    pub label: String,
    /// `start` or `stop`; absent for blanks and in older recordings.
    #[serde(default)]
    pub event: Option<String>,
    /// When it began, from the start of the recording.
    #[serde(default)]
    pub start_ms: u64,
    /// When it ended.
    #[serde(default)]
    pub end_ms: u64,
    /// For display.
    #[serde(default)]
    pub title: String,
}

/// Somebody who was in the call.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RecordedParticipant {
    /// Discord user id.
    pub user_id: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Avatar hash on Discord's CDN. See [`crate::avatar_url`].
    #[serde(default)]
    pub avatar: Option<String>,
    /// The user who recorded.
    #[serde(default)]
    pub is_self: bool,
    /// When they were in the call.
    #[serde(default)]
    pub present: Vec<Span>,
    /// When they muted and deafened.
    #[serde(default)]
    pub states: Vec<VoiceChange>,
}

/// A stretch of a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Span {
    /// From.
    pub start_ms: u64,
    /// To.
    pub end_ms: u64,
}

/// Holds from `at_ms` until the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct VoiceChange {
    /// Since when.
    pub at_ms: u64,
    /// Muted from here on.
    #[serde(default)]
    pub muted: bool,
    /// Deafened from here on.
    #[serde(default)]
    pub deafened: bool,
}

impl Library {
    /// The recordings below `root`.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The folder the installed recorder is set to, or its default one.
    pub fn find() -> Self {
        let home = std::env::var_os("SUNBIRD_HOME").map(PathBuf::from);
        let sunbird =
            home.or_else(|| Some(dirs::data_dir()?.join("discord-phoenix").join("sunbird")));
        let config = sunbird.map(|dir| dir.join("call-recorder").join("config.json"));
        Self::at(
            config
                .and_then(|path| configured(&path))
                .unwrap_or_else(default_root),
        )
    }

    /// Its folder, which does not exist before the first recording.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Everything in it. A folder that does not exist is empty.
    pub fn list(&self) -> Listing {
        let mut listing = Listing::default();
        let mut manifests = Vec::new();
        collect(&self.root, 0, &mut manifests, &mut listing.damaged);
        for path in manifests {
            match Recording::open(&path) {
                Ok(recording) => listing.recordings.push(recording),
                Err(e) => listing.damaged.push(e),
            }
        }
        listing.recordings.sort_by(|a, b| {
            let key = |r: &Recording| r.manifest.created_unix_ms;
            key(b).cmp(&key(a)).then_with(|| a.dir.cmp(&b.dir))
        });
        listing
    }
}

fn default_root() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_default();
    home.join("Videos").join("DiscordCallRecorder")
}

/// `output_dir` of the recorder's settings, read like the recorder does.
fn configured(path: &Path) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Config {
        #[serde(default)]
        output_dir: String,
    }
    let config: Config = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let dir = config.output_dir.trim();
    if dir.is_empty() {
        return None;
    }
    Some(match dir.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(dir),
    })
}

fn collect(dir: &Path, depth: usize, found: &mut Vec<PathBuf>, damaged: &mut Vec<RecordingError>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(source) => {
            let path = dir.to_owned();
            return damaged.push(RecordingError::Read { path, source });
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        // Of the entry itself, so that links cannot lead in circles.
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir && depth < MAX_DEPTH && !name.to_string_lossy().starts_with('.') {
            collect(&entry.path(), depth + 1, found, damaged);
        } else if !is_dir && name == MANIFEST {
            found.push(entry.path());
        }
    }
}

impl Recording {
    /// Reads one recording, given its folder or its `manifest.json`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RecordingError> {
        let path = path.as_ref();
        let (dir, file) = if path.file_name().is_some_and(|name| name == MANIFEST) {
            let dir = path.parent().unwrap_or(Path::new("")).to_owned();
            (dir, path.to_owned())
        } else {
            (path.to_owned(), path.join(MANIFEST))
        };
        let json = fs::read(&file).map_err(|source| RecordingError::Read {
            path: file.clone(),
            source,
        })?;
        let manifest = serde_json::from_slice(&json)
            .map_err(|source| RecordingError::Manifest { path: file, source })?;
        Ok(Self { dir, manifest })
    }

    /// The server and channel, the group or the other person, for display.
    pub fn title(&self) -> String {
        let m = &self.manifest;
        let or = |name: &str, other: &str| {
            let name = name.trim();
            if name.is_empty() { other } else { name }.to_owned()
        };
        match m.call_type {
            CallKind::Server => format!(
                "{} / {}",
                or(&m.guild_name, "Unknown server"),
                or(&m.channel_name, "Unknown channel")
            ),
            CallKind::Dm => or(&m.peer_username, &or(&m.channel_name, "Direct message")),
            CallKind::DmGroup => or(&m.channel_name, "Group"),
        }
    }

    /// When it begins.
    pub fn started(&self) -> SystemTime {
        let m = &self.manifest;
        // A replay is stamped when it is saved.
        let ms = match m.kind {
            RecordingKind::Replay => m.created_unix_ms.saturating_sub(m.duration_ms),
            _ => m.created_unix_ms,
        };
        let start = SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms));
        start.unwrap_or(SystemTime::UNIX_EPOCH)
    }

    /// Its length.
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.manifest.duration_ms)
    }

    /// The file of a track. `None` if it is missing, or if the manifest points outside the
    /// recording's folder.
    pub fn track_file(&self, track: &Track) -> Option<PathBuf> {
        self.file(&track.file)
    }

    /// The file with all sound mixed, if there is one.
    pub fn full_audio_file(&self) -> Option<PathBuf> {
        self.file(self.manifest.full_audio.as_deref()?)
    }

    /// Ids of everybody who was there or has a track.
    pub fn people(&self) -> BTreeSet<&str> {
        let tracks = self.manifest.tracks.iter();
        let tracks = tracks.filter_map(|t| t.user_id.as_deref());
        let participants = self.manifest.participants.iter();
        tracks
            .chain(participants.map(|p| p.user_id.as_str()))
            .collect()
    }

    fn file(&self, name: &str) -> Option<PathBuf> {
        let dir = self.dir.canonicalize().ok()?;
        let file = dir.join(name).canonicalize().ok()?;
        (file.starts_with(&dir) && file.is_file()).then_some(file)
    }
}
