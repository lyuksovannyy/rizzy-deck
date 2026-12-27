//! The data of the library: boards, sounds and how they play.

use crate::decode::SoundInfo;
use deck_core::prelude::{Rgb, Shortcut};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 64 random bits as text that is a valid command id segment.
fn random_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    // The standard library's hash keys are random per process.
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    if let Ok(time) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u128(time.as_nanos());
    }
    format!("{:016x}", hasher.finish())
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// A new random id.
            pub fn random() -> Self {
                Self(random_id())
            }

            /// Uses an id from elsewhere, such as the arguments of a command.
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            /// The id as text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.0)
            }
        }
    };
}

id_type! {
    /// Identifies a sound for good, across renames and moves.
    SoundId
}
id_type! {
    /// Identifies a board.
    BoardId
}

/// An output the soundboard feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    /// What the user hears.
    Monitor,
    /// What others hear: mixed into the microphone.
    Microphone,
}

impl Target {
    /// Every target. The first one a voice plays on reports its progress.
    pub const ALL: [Self; 2] = [Self::Monitor, Self::Microphone];

    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    pub(crate) const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// Which outputs hear a sound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Targets {
    /// Only the user.
    Monitor,
    /// Only the others.
    Microphone,
    /// Everybody.
    #[default]
    Both,
}

impl Targets {
    /// Whether `target` is one of them.
    pub const fn contains(self, target: Target) -> bool {
        self.bits() & target.bit() != 0
    }

    pub(crate) const fn bits(self) -> u8 {
        match self {
            Self::Monitor => Target::Monitor.bit(),
            Self::Microphone => Target::Microphone.bit(),
            Self::Both => Target::Monitor.bit() | Target::Microphone.bit(),
        }
    }

    pub(crate) const fn from_bits(bits: u8) -> Option<Self> {
        match bits {
            1 => Some(Self::Monitor),
            2 => Some(Self::Microphone),
            3 => Some(Self::Both),
            _ => None,
        }
    }
}

/// What pressing a sound's button or shortcut does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayMode {
    /// Every press plays it again, on top of what is playing.
    #[default]
    Overlap,
    /// A press starts it over.
    Restart,
    /// A press starts it, the next one stops it.
    Toggle,
    /// It plays while held.
    Hold,
}

/// The picture on a sound's or board's button.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum SoundIcon {
    /// An emoji.
    Emoji(String),
    /// The name of an icon of the app's icon set.
    Icon(String),
}

/// Where a sound's audio is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SoundFile {
    /// A copy in the library directory, named after its content.
    Stored {
        /// The file name.
        name: String,
    },
    /// A file somewhere else, which the user can move or delete.
    Linked {
        /// Its absolute path.
        path: PathBuf,
    },
}

/// A sound and how it plays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sound {
    /// Its id.
    pub id: SoundId,
    /// The text on its button.
    pub name: String,
    /// Its audio.
    pub file: SoundFile,
    /// The format and exact length of the whole file.
    #[serde(default)]
    pub info: SoundInfo,
    /// Linear gain, 0.0 to [`MAX_VOLUME`](crate::MAX_VOLUME).
    #[serde(default = "full_volume")]
    pub volume: f32,
    /// Where in the file it starts.
    #[serde(default, with = "seconds")]
    pub trim_start: Duration,
    /// Where in the file it ends; `None` for the end of the file.
    #[serde(default, with = "optional_seconds")]
    pub trim_end: Option<Duration>,
    /// Fade at the start.
    #[serde(default, with = "seconds")]
    pub fade_in: Duration,
    /// Fade before the end.
    #[serde(default, with = "seconds")]
    pub fade_out: Duration,
    /// Whether it starts over at the end.
    #[serde(default, rename = "loop")]
    pub looped: bool,
    /// The color of its button; `None` for the theme's.
    #[serde(default)]
    pub color: Option<Rgb>,
    /// The picture on its button.
    #[serde(default)]
    pub icon: Option<SoundIcon>,
    /// Its global shortcut.
    #[serde(default, with = "deck_core::shortcut::optional")]
    pub shortcut: Option<Shortcut>,
    /// Whether the shortcut also works while more of Ctrl, Shift and Alt are held; see
    /// [`Shortcut::with_more_modifiers`]. Not written while it is off, as in files from before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more_modifiers: bool,
    /// What a press does.
    #[serde(default)]
    pub mode: PlayMode,
    /// Which outputs hear it.
    #[serde(default)]
    pub targets: Targets,
    /// Words to find it by.
    #[serde(default)]
    pub tags: Vec<String>,
}

fn full_volume() -> f32 {
    1.0
}

impl Sound {
    /// A sound with a new id that plays the whole file once at full volume.
    pub fn new(name: impl Into<String>, file: SoundFile) -> Self {
        Self {
            id: SoundId::random(),
            name: name.into(),
            file,
            info: SoundInfo::default(),
            volume: 1.0,
            trim_start: Duration::ZERO,
            trim_end: None,
            fade_in: Duration::ZERO,
            fade_out: Duration::ZERO,
            looped: false,
            color: None,
            icon: None,
            shortcut: None,
            more_modifiers: false,
            mode: PlayMode::default(),
            targets: Targets::default(),
            tags: Vec::new(),
        }
    }

    /// How long it plays after trimming, if the length of the file is known.
    pub fn duration(&self) -> Option<Duration> {
        let file_end = self.info.duration;
        let end = match (self.trim_end, file_end) {
            (Some(trim), Some(file)) => trim.min(file),
            (trim, file) => trim.or(file)?,
        };
        Some(end.saturating_sub(self.trim_start))
    }

    /// Brings values edited by hand or by the UI into their ranges.
    pub(crate) fn sanitize(&mut self) {
        self.volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, crate::MAX_VOLUME)
        } else {
            1.0
        };
        self.fade_in = self.fade_in.min(crate::MAX_FADE);
        self.fade_out = self.fade_out.min(crate::MAX_FADE);
        if self.trim_end.is_some_and(|end| end <= self.trim_start) {
            self.trim_end = None;
        }
        if self
            .info
            .duration
            .is_some_and(|length| self.trim_start >= length)
        {
            self.trim_start = Duration::ZERO;
        }
        let mut seen = std::collections::HashSet::new();
        self.tags = std::mem::take(&mut self.tags)
            .into_iter()
            .map(|tag| tag.trim().to_owned())
            .filter(|tag| !tag.is_empty() && seen.insert(tag.to_lowercase()))
            .collect();
    }
}

/// A page of sounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    /// Its id.
    pub id: BoardId,
    /// Its title.
    pub name: String,
    /// The picture on its tab.
    #[serde(default)]
    pub icon: Option<SoundIcon>,
    /// The color of its tab; `None` for the theme's.
    #[serde(default)]
    pub color: Option<Rgb>,
    /// Buttons per row; `None` for as many as fit.
    #[serde(default)]
    pub columns: Option<u8>,
    /// Its sounds, row by row.
    #[serde(default)]
    pub sounds: Vec<Sound>,
}

impl Board {
    /// An empty board with a new id.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: BoardId::random(),
            name: name.into(),
            icon: None,
            color: None,
            columns: None,
            sounds: Vec::new(),
        }
    }
}

/// A [`Duration`] as a number of seconds, which is what people write in a file.
pub(crate) mod seconds {
    use serde::{Deserialize as _, Deserializer, Serializer, de::Error as _};
    use std::time::Duration;

    pub(crate) fn serialize<S: Serializer>(time: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(time.as_secs_f64())
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        Duration::try_from_secs_f64(f64::deserialize(d)?).map_err(D::Error::custom)
    }
}

/// Like [`seconds`], for an optional time.
pub(crate) mod optional_seconds {
    use serde::{Deserialize as _, Deserializer, Serialize as _, Serializer, de::Error as _};
    use std::time::Duration;

    pub(crate) fn serialize<S: Serializer>(
        time: &Option<Duration>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        time.map(|time| time.as_secs_f64()).serialize(s)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Duration>, D::Error> {
        Option::<f64>::deserialize(d)?
            .map(|seconds| Duration::try_from_secs_f64(seconds).map_err(D::Error::custom))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::prelude::{CommandId, Key, Modifiers};

    #[test]
    fn ids_are_unique_and_fit_in_command_ids() {
        let ids: std::collections::HashSet<_> = (0..1_000).map(|_| SoundId::random()).collect();
        assert_eq!(ids.len(), 1_000);
        for id in ids {
            assert!(CommandId::new(format!("soundboard.play.{id}")).is_well_formed());
        }
    }

    #[test]
    fn a_sound_survives_json_and_defaults_what_is_missing() {
        let mut sound = Sound::new(
            "Airhorn",
            SoundFile::Stored {
                name: "a.wav".into(),
            },
        );
        sound.trim_start = Duration::from_millis(1_500);
        sound.trim_end = Some(Duration::from_secs(3));
        sound.shortcut = Some(Shortcut::new(Modifiers::CTRL, Key::F1));
        sound.icon = Some(SoundIcon::Emoji("📯".into()));
        sound.color = Some(Rgb::new(1, 2, 3));
        sound.mode = PlayMode::Hold;
        let json = serde_json::to_value(&sound).unwrap();
        assert_eq!(json["trim_start"], 1.5);
        assert_eq!(json["shortcut"], "Ctrl+F1");
        assert_eq!(json.get("more_modifiers"), None, "as in old files");
        assert_eq!(serde_json::from_value::<Sound>(json).unwrap(), sound);

        let minimal = r#"{"id":"x","name":"n","file":{"type":"linked","path":"/a.wav"}}"#;
        let minimal: Sound = serde_json::from_str(minimal).unwrap();
        assert_eq!((minimal.volume, minimal.targets), (1.0, Targets::Both));
        assert!(!minimal.more_modifiers);
        sound.more_modifiers = true;
        let json = serde_json::to_value(&sound).unwrap();
        assert_eq!(json["more_modifiers"], true);
        assert_eq!(serde_json::from_value::<Sound>(json).unwrap(), sound);
        let negative = r#"{"id":"x","name":"n","trim_start":-1,
            "file":{"type":"linked","path":"/a.wav"}}"#;
        assert!(serde_json::from_str::<Sound>(negative).is_err());
    }

    #[test]
    fn sanitizing_and_trimmed_length() {
        let file = SoundFile::Stored { name: "a".into() };
        let mut sound = Sound::new("s", file);
        assert_eq!(sound.duration(), None);
        sound.info.duration = Some(Duration::from_secs(10));
        sound.trim_start = Duration::from_secs(4);
        sound.trim_end = Some(Duration::from_secs(20));
        assert_eq!(sound.duration(), Some(Duration::from_secs(6)));
        sound.trim_end = Some(Duration::from_secs(4));
        sound.volume = f32::NAN;
        sound.tags = vec![" Meme ".into(), "meme".into(), " ".into()];
        sound.sanitize();
        assert_eq!((sound.trim_end, sound.volume), (None, 1.0));
        assert_eq!(sound.tags, ["Meme"]);
        sound.trim_start = Duration::from_secs(10);
        sound.sanitize();
        assert_eq!(sound.trim_start, Duration::ZERO);
    }
}
