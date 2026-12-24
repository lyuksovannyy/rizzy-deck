//! What to record besides the picture of the scene: sound, and single sources. Saved as JSON.

use crate::error::RecorderError;
use crate::manifest::{Person, TrackKind, TrackSource};
use crate::pacing::FrameRate;
use crate::scene::SourceSpec;
use deck_core::media::{SourceId, SourceKind};
use serde::{Deserialize, Serialize};
use std::path::Path;

const fn yes() -> bool {
    true
}

const fn one() -> f32 {
    1.0
}

/// A source of sound for the program.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTrackSpec {
    /// The source.
    pub source_id: SourceId,
    /// The name of its audio stream.
    pub name: String,
    /// The volume as a factor: 1 leaves it as it is.
    #[serde(default = "one")]
    pub gain: f32,
    /// Part of the mix that is heard with the program.
    #[serde(default = "yes")]
    pub in_program: bool,
    /// Also an audio stream of its own in the program recording, with the same gain.
    #[serde(default)]
    pub record_separately: bool,
}

impl AudioTrackSpec {
    /// A track that is part of the program.
    pub fn new(source_id: impl Into<SourceId>, name: impl Into<String>) -> Self {
        Self {
            source_id: source_id.into(),
            name: name.into(),
            gain: 1.0,
            in_program: true,
            record_separately: false,
        }
    }
}

/// What to record into a file of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IsoMedia {
    /// A picture in its native size, with its sound in the same file.
    Video {
        /// The picture.
        source: SourceSpec,
        /// The sound that belongs to it, mixed into one audio stream; may be empty.
        #[serde(default)]
        audio: Vec<SourceId>,
        /// The frame rate; that of the settings if absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fps: Option<FrameRate>,
    },
    /// Sound.
    Audio {
        /// The source.
        source: SourceId,
        /// What it is. Voices also go into `all audio`.
        kind: SourceKind,
    },
}

/// A source that is recorded into a file of its own ("ISO recording").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsoSource {
    /// Its name, used for the folder if it has no owner.
    pub name: String,
    /// What is recorded.
    #[serde(flatten)]
    pub media: IsoMedia,
    /// Whose it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Person>,
}

impl IsoSource {
    /// A picture without sound.
    pub fn video(name: impl Into<String>, source: SourceSpec) -> Self {
        Self {
            name: name.into(),
            media: IsoMedia::Video {
                source,
                audio: Vec::new(),
                fps: None,
            },
            owner: None,
        }
    }

    /// Sound.
    pub fn audio(name: impl Into<String>, source: impl Into<SourceId>, kind: SourceKind) -> Self {
        Self {
            name: name.into(),
            media: IsoMedia::Audio {
                source: source.into(),
                kind,
            },
            owner: None,
        }
    }

    /// Adds sound to a picture. Does nothing for a source that is sound itself.
    #[must_use]
    pub fn with_audio(mut self, id: impl Into<SourceId>) -> Self {
        if let IsoMedia::Video { audio, .. } = &mut self.media {
            audio.push(id.into());
        }
        self
    }

    /// Sets whose it is.
    #[must_use]
    pub fn owned_by(mut self, owner: Person) -> Self {
        self.owner = Some(owner);
        self
    }

    /// Whether both record the same thing, whatever they are called.
    pub(crate) fn same_media(&self, other: &Self) -> bool {
        match (&self.media, &other.media) {
            (
                IsoMedia::Video { source, audio, .. },
                IsoMedia::Video {
                    source: other_source,
                    audio: other_audio,
                    ..
                },
            ) => source == other_source && audio == other_audio,
            (a, b) => a == b,
        }
    }

    /// Whether both give the same file.
    pub(crate) fn same_file(&self, other: &Self) -> bool {
        let owner = |source: &Self| source.owner.as_ref().map(|owner| owner.user_id.clone());
        self.media == other.media
            && self.name == other.name
            && self.label() == other.label()
            && owner(self) == owner(other)
    }

    pub(crate) fn kind(&self) -> TrackKind {
        match &self.media {
            IsoMedia::Video { source, .. } => TrackKind::of(source.kind()),
            IsoMedia::Audio { kind, .. } => TrackKind::of(*kind),
        }
    }

    pub(crate) fn origin(&self) -> TrackSource {
        match self.media.clone() {
            IsoMedia::Video { source, audio, .. } => TrackSource::Video {
                spec: source,
                audio,
            },
            IsoMedia::Audio { source, .. } => TrackSource::Audio { id: source },
        }
    }

    /// The name to show: that of the owner, or its own.
    pub(crate) fn label(&self) -> String {
        match &self.owner {
            Some(owner) if !owner.name.trim().is_empty() => owner.name.clone(),
            _ => self.name.clone(),
        }
    }
}

/// The sound and the single sources to record.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSetup {
    /// The sound of the program.
    pub audio: Vec<AudioTrackSpec>,
    /// Sources with a file of their own.
    pub sources: Vec<IsoSource>,
}

impl RecordingSetup {
    /// Loads it, or gives an empty one if there is no file yet.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        match deck_core::fs::load_json(path) {
            Err(error) if error.is_not_found() => Ok(Self::default()),
            loaded => Ok(loaded?),
        }
    }

    /// Saves it. A crash leaves the old file or the new one.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), RecorderError> {
        Ok(deck_core::fs::save_json(path, self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.json");
        assert_eq!(
            RecordingSetup::load(&path).unwrap(),
            RecordingSetup::default()
        );
        let stream = SourceSpec::DiscordStream {
            user_id: "7".into(),
        };
        let setup = RecordingSetup {
            audio: vec![AudioTrackSpec::new("mic", "Microphone")],
            sources: vec![
                IsoSource::video("Stream", stream)
                    .with_audio("discord:7:stream")
                    .owned_by(Person {
                        user_id: "7".into(),
                        name: "Ann".into(),
                        ..Person::default()
                    }),
                IsoSource::audio("Me", "mic", SourceKind::Microphone),
            ],
        };
        setup.save(&path).unwrap();
        assert_eq!(RecordingSetup::load(&path).unwrap(), setup);
        assert_eq!(setup.sources[0].label(), "Ann");
        assert_eq!(setup.sources[0].kind(), TrackKind::StreamVideo);
        assert_eq!(setup.sources[1].kind(), TrackKind::LocalMic);

        let stream = &setup.sources[0];
        let mut other = stream.clone();
        other.name = "Screen".into();
        assert!(other.same_media(stream) && !other.same_file(stream));
        other = stream.clone();
        if let IsoMedia::Video { fps, .. } = &mut other.media {
            *fps = Some(FrameRate::FPS_30);
        }
        assert!(other.same_media(stream) && !other.same_file(stream));
        other = stream.clone();
        if let Some(owner) = &mut other.owner {
            owner.avatar = Some("new".into());
        }
        assert!(other.same_file(stream));
        assert!(!other.with_audio("more").same_media(stream));
        assert!(!setup.sources[1].same_media(stream));
    }
}
