//! What a mixer looks like, as plain data that is saved as JSON.

use crate::device::DeviceSelection;
use crate::error::AudioError;
use crate::gain::{MAX_DB, MIN_DB};
use deck_core::color::Rgb;
use deck_core::fs;
use deck_core::paths::Paths;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// The most channels a mixer can have.
pub const MAX_CHANNELS: usize = 64;

/// Names a channel. Stays the same in the saved file, whatever the order of the channels, and is not
/// given to another channel after this one is removed.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ChannelId(pub u64);

impl fmt::Display for ChannelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One of the two output mixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixId {
    /// What the user hears.
    Monitor,
    /// What the audience gets.
    Stream,
}

impl MixId {
    /// Both mixes.
    pub const ALL: [Self; 2] = [Self::Monitor, Self::Stream];

    /// The one that is not `self`.
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Monitor => Self::Stream,
            Self::Stream => Self::Monitor,
        }
    }

    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

/// Where a channel's audio comes from.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceConfig {
    /// Nothing; the channel is silent.
    #[default]
    None,
    /// An input device, opened and kept alive by the engine.
    Device {
        /// Which one.
        device: DeviceSelection,
    },
    /// Audio another part of the application pushes, see
    /// [`MixerHandle::push_source`](crate::MixerHandle::push_source).
    Push {
        /// Says who pushes, such as `soundpad` or `discord:1234`, so that the producer finds its
        /// channel again after a restart. The mixer does not interpret it.
        key: String,
    },
    /// A sine for checking the routing.
    Tone {
        /// Frequency in Hz.
        frequency: f64,
        /// Level in decibels.
        level_db: f32,
    },
}

impl SourceConfig {
    /// The device the system considers its default microphone.
    pub fn default_input() -> Self {
        Self::Device {
            device: DeviceSelection::Default,
        }
    }

    /// A push source with this key.
    pub fn push(key: impl Into<String>) -> Self {
        Self::Push { key: key.into() }
    }
}

/// A channel's fader for one mix.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SendConfig {
    /// Level in decibels, from [`MIN_DB`] (silence) to [`MAX_DB`].
    pub gain_db: f32,
    /// Whether the channel is kept out of this mix.
    pub muted: bool,
}

/// Everything about one channel.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelConfig {
    /// Assigned by the mixer.
    pub id: ChannelId,
    /// Shown to the user.
    pub name: String,
    /// `None` uses the accent color.
    pub color: Option<Rgb>,
    /// An icon name the application understands.
    pub icon: Option<String>,
    /// Where the audio comes from.
    pub source: SourceConfig,
    /// Gain in front of the processor, in decibels.
    pub input_gain_db: f32,
    /// Silences the channel everywhere, pre-fader taps included.
    pub muted: bool,
    /// While any channel is soloed, only soloed channels are heard, see [`SoloScope`].
    pub solo: bool,
    /// Whether moving one fader moves the other by the same amount.
    pub linked: bool,
    /// The fader for what the user hears.
    pub monitor: SendConfig,
    /// The fader for what the audience gets.
    pub stream: SendConfig,
}

impl ChannelConfig {
    /// A channel at 0 dB in both mixes.
    ///
    /// Microphones start muted in the monitor mix, since hearing oneself is rarely wanted; see
    /// [`Self::hear_in_monitor`].
    pub fn new(name: impl Into<String>, source: SourceConfig) -> Self {
        let muted = matches!(source, SourceConfig::Device { .. });
        Self {
            name: name.into(),
            source,
            monitor: SendConfig {
                gain_db: 0.0,
                muted,
            },
            ..Self::default()
        }
    }

    /// Whether the user hears this channel. In the two-fader model that is simply the opposite of
    /// the monitor fader's mute; the stream mix is not affected.
    pub fn hear_in_monitor(&self) -> bool {
        !self.monitor.muted
    }

    /// The fader for `mix`.
    pub fn send(&self, mix: MixId) -> SendConfig {
        match mix {
            MixId::Monitor => self.monitor,
            MixId::Stream => self.stream,
        }
    }

    pub(crate) fn send_mut(&mut self, mix: MixId) -> &mut SendConfig {
        match mix {
            MixId::Monitor => &mut self.monitor,
            MixId::Stream => &mut self.stream,
        }
    }
}

/// Everything about one output mix.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MixConfig {
    /// The device the mix is played to.
    pub device: DeviceSelection,
    /// Master fader in decibels.
    pub gain_db: f32,
    /// Master mute.
    pub muted: bool,
}

/// Which mixes soloing a channel affects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoloScope {
    /// Only what the user hears, so that listening closely never silences the stream.
    #[default]
    Monitor,
    /// Both mixes.
    Both,
}

impl SoloScope {
    pub(crate) fn includes(self, mix: MixId) -> bool {
        self == Self::Both || mix == MixId::Monitor
    }
}

/// The whole mixer.
///
/// Processors are not part of it: whoever builds an effect chain also stores its settings, under
/// the channel's id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixerConfig {
    /// Format of the file.
    pub version: u32,
    /// Channels in display order.
    pub channels: Vec<ChannelConfig>,
    /// The id the next new channel gets; higher than every id used before, so that settings stored
    /// under the id of a removed channel never end up at another one. Maintained by the mixer.
    pub next_channel_id: u64,
    /// What the user hears; goes to the default output device at first.
    pub monitor: MixConfig,
    /// What the audience gets; goes nowhere until a device is chosen.
    pub stream: MixConfig,
    /// What solo does.
    pub solo_scope: SoloScope,
}

impl Default for MixerConfig {
    fn default() -> Self {
        Self {
            version: Self::VERSION,
            channels: Vec::new(),
            next_channel_id: 1,
            monitor: MixConfig {
                device: DeviceSelection::Default,
                ..MixConfig::default()
            },
            stream: MixConfig::default(),
            solo_scope: SoloScope::default(),
        }
    }
}

impl MixerConfig {
    /// The current value of [`Self::version`].
    pub const VERSION: u32 = 1;

    /// Where the application keeps the mixer.
    pub fn file(paths: &Paths) -> PathBuf {
        paths.config_dir.join("mixer.json")
    }

    /// Reads a mixer; a file that does not exist gives the default one.
    ///
    /// Values out of range are corrected. A damaged file, or one of a newer version, is an error,
    /// so that the caller does not overwrite it unknowingly.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, AudioError> {
        let config: Self = match fs::load_json(path) {
            Ok(config) => config,
            Err(error) if error.is_not_found() => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        if config.version > Self::VERSION {
            return Err(AudioError::InvalidValue(format!(
                "the mixer file has version {}, and this program knows up to {}",
                config.version,
                Self::VERSION
            )));
        }
        Ok(config.sanitized())
    }

    /// Writes the mixer atomically.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), AudioError> {
        Ok(fs::save_json(path, &self.clone().sanitized())?)
    }

    /// The channel with this id.
    pub fn channel(&self, id: ChannelId) -> Option<&ChannelConfig> {
        self.channels.iter().find(|channel| channel.id == id)
    }

    /// The settings of `mix`.
    pub fn mix(&self, mix: MixId) -> &MixConfig {
        match mix {
            MixId::Monitor => &self.monitor,
            MixId::Stream => &self.stream,
        }
    }

    pub(crate) fn mix_mut(&mut self, mix: MixId) -> &mut MixConfig {
        match mix {
            MixId::Monitor => &mut self.monitor,
            MixId::Stream => &mut self.stream,
        }
    }

    /// An id no channel ever had.
    pub(crate) fn free_id(&self) -> ChannelId {
        let mut id = ChannelId(self.next_channel_id.max(1));
        // Only a damaged file gets near the end of the range.
        while self.channel(id).is_some() {
            id = ChannelId(id.0.wrapping_add(1).max(1));
        }
        id
    }

    /// Makes sure `id` is not given to a new channel.
    pub(crate) fn reserve_id(&mut self, id: ChannelId) {
        self.next_channel_id = self.next_channel_id.max(id.0.saturating_add(1));
    }

    /// The same mixer with levels in range, at most [`MAX_CHANNELS`] channels, and unique ids.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.version = Self::VERSION;
        self.next_channel_id = self.next_channel_id.max(1);
        for i in 0..self.channels.len() {
            self.reserve_id(self.channels[i].id);
        }
        self.channels.truncate(MAX_CHANNELS);
        let mut seen = HashSet::new();
        for i in 0..self.channels.len() {
            if self.channels[i].id == ChannelId(0) || !seen.insert(self.channels[i].id) {
                let id = self.free_id();
                seen.insert(id);
                self.reserve_id(id);
                self.channels[i].id = id;
            }
            sanitize_channel(&mut self.channels[i]);
        }
        for mix in MixId::ALL {
            sanitize_db(&mut self.mix_mut(mix).gain_db);
        }
        self
    }
}

pub(crate) fn sanitize_channel(channel: &mut ChannelConfig) {
    sanitize_db(&mut channel.input_gain_db);
    sanitize_db(&mut channel.monitor.gain_db);
    sanitize_db(&mut channel.stream.gain_db);
    if let SourceConfig::Tone {
        frequency,
        level_db,
    } = &mut channel.source
    {
        sanitize_db(level_db);
        *frequency = if frequency.is_finite() {
            frequency.clamp(1.0, 20_000.0)
        } else {
            440.0
        };
    }
}

fn sanitize_db(db: &mut f32) {
    *db = if db.is_nan() {
        0.0
    } else {
        db.clamp(MIN_DB, MAX_DB)
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::DeviceId;

    fn full() -> MixerConfig {
        MixerConfig {
            channels: vec![
                ChannelConfig {
                    id: ChannelId(3),
                    color: Some(Rgb::new(1, 2, 3)),
                    icon: Some("mic".into()),
                    input_gain_db: 4.5,
                    linked: true,
                    ..ChannelConfig::new(
                        "Mic",
                        SourceConfig::Device {
                            device: DeviceSelection::Id(DeviceId::new("pulseaudio:usb mic")),
                        },
                    )
                },
                ChannelConfig {
                    id: ChannelId(1),
                    muted: true,
                    solo: true,
                    stream: SendConfig {
                        gain_db: -80.0,
                        muted: true,
                    },
                    ..ChannelConfig::new("Pads", SourceConfig::push("soundpad"))
                },
                ChannelConfig {
                    id: ChannelId(2),
                    ..ChannelConfig::new(
                        "Test",
                        SourceConfig::Tone {
                            frequency: 440.0,
                            level_db: -20.0,
                        },
                    )
                },
            ],
            stream: MixConfig {
                device: DeviceSelection::Id(DeviceId::new("wasapi:{0.0.0}")),
                gain_db: -3.0,
                muted: true,
            },
            solo_scope: SoloScope::Both,
            // Higher ones existed and were removed.
            next_channel_id: 9,
            ..MixerConfig::default()
        }
    }

    #[test]
    fn it_survives_a_round_trip_through_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = MixerConfig::file(&Paths::with_root(dir.path()));
        assert_eq!(MixerConfig::load(&path).unwrap(), MixerConfig::default());
        full().save(&path).unwrap();
        assert_eq!(MixerConfig::load(&path).unwrap(), full());
        let json = std::fs::read_to_string(&path).unwrap();
        assert!(json.contains("\"next_channel_id\": 9"));
    }

    #[test]
    fn the_file_format_is_stable() {
        let json: MixerConfig = serde_json::from_str(
            r##"{
                "version": 1,
                "channels": [
                    { "id": 7, "name": "Mic", "color": "#ff0000",
                      "source": { "type": "device", "device": "default" },
                      "monitor": { "muted": true } },
                    { "id": 8, "source": { "type": "device", "device": { "id": "alsa:hw:0" } } },
                    { "id": 9, "source": { "type": "push", "key": "soundpad" } }
                ],
                "stream": { "device": "none", "gain_db": -6 },
                "some_future_field": 1
            }"##,
        )
        .unwrap();
        assert_eq!(json.channels[0].source, SourceConfig::default_input());
        assert!(!json.channels[0].hear_in_monitor());
        assert_eq!(json.stream.gain_db, -6.0);
        assert_eq!(json.monitor.device, DeviceSelection::Default);
        assert_eq!(json.channels[2].source, SourceConfig::push("soundpad"));
    }

    #[test]
    fn damaged_values_are_repaired_and_damaged_files_reported() {
        let mut config = full();
        config.channels[0].input_gain_db = f32::NAN;
        config.channels[1].id = ChannelId(3);
        config.channels[2].id = ChannelId(0);
        config.channels[2].monitor.gain_db = 500.0;
        let config = config.sanitized();
        assert_eq!(config.channels[0].input_gain_db, 0.0);
        assert_eq!(config.channels[2].monitor.gain_db, MAX_DB);
        let ids: HashSet<_> = config.channels.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(
            config.channels[0].id,
            ChannelId(3),
            "the first keeps its id"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixer.json");
        std::fs::write(&path, "{ nonsense").unwrap();
        assert!(MixerConfig::load(&path).is_err());
        std::fs::write(&path, r#"{ "version": 99 }"#).unwrap();
        assert!(MixerConfig::load(&path).is_err());
    }

    #[test]
    fn ids_are_never_given_out_twice() {
        // A file from before the counter existed starts after its highest id.
        let old: MixerConfig = serde_json::from_str(r#"{ "channels": [{ "id": 7 }] }"#).unwrap();
        assert_eq!(old.sanitized().next_channel_id, 8);
        assert_eq!(full().free_id(), ChannelId(9));
        // Even the end of the range does not hang or repeat an id.
        let mut last = full();
        last.channels[0].id = ChannelId(u64::MAX);
        last.channels[1].id = ChannelId(0);
        let last = last.sanitized();
        assert_eq!(last.channels[1].id, ChannelId(1));
    }

    #[test]
    fn microphones_are_not_heard_by_default_and_other_sources_are() {
        assert!(!ChannelConfig::new("", SourceConfig::default_input()).hear_in_monitor());
        assert!(ChannelConfig::new("", SourceConfig::push("x")).hear_in_monitor());
    }
}
