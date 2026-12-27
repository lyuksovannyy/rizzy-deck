//! What a mixer looks like, as plain data that is saved as JSON.

use crate::device::DeviceSelection;
use crate::error::AudioError;
use crate::gain::{MAX_DB, MIN_DB};
use deck_core::color::Rgb;
use deck_core::fs;
use deck_core::paths::Paths;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// The key of the push source that comes in two versions, see [`SourceConfig::is_split`].
pub const SPLIT_KEY: &str = "soundboard";

/// The key of the push source that stands for the routes beside the mixer, see
/// [`SourceConfig::is_outside`].
pub const ROUTES_KEY: &str = "app-router";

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

/// One of the output mixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixId {
    /// What the user hears.
    Monitor,
    /// What the audience and recordings get.
    Stream,
    /// What the virtual microphone carries, and so what the others in a call hear. It must not hold
    /// the call itself, or they would hear themselves.
    Microphone,
}

impl MixId {
    /// How many there are.
    pub const COUNT: usize = 3;
    /// Every mix.
    pub const ALL: [Self; Self::COUNT] = [Self::Monitor, Self::Stream, Self::Microphone];
    /// The mixes for which a channel has a fader of its own. In the [`Microphone`](Self::Microphone)
    /// mix a channel is as loud as in the stream.
    pub const FADERS: [Self; 2] = [Self::Monitor, Self::Stream];

    /// The one of [`Self::FADERS`] that is not the fader of `self`.
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Monitor => Self::Stream,
            Self::Stream | Self::Microphone => Self::Monitor,
        }
    }

    /// The mix whose fader sets the level in this one.
    pub(crate) const fn fader(self) -> Self {
        match self {
            Self::Monitor => Self::Monitor,
            Self::Stream | Self::Microphone => Self::Stream,
        }
    }

    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    /// Who listens to it, which says what a [split](SourceConfig::is_split) channel gives it.
    #[must_use]
    pub const fn side(self) -> Side {
        match self {
            Self::Monitor => Side::User,
            Self::Stream | Self::Microphone => Side::Others,
        }
    }
}

/// The two versions of the sound in a [split](SourceConfig::is_split) channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// What the user hears: all that the monitor mix gets.
    User,
    /// What everybody else hears: all that the stream and the microphone mix get.
    Others,
}

impl Side {
    /// Both of them.
    pub const ALL: [Self; 2] = [Self::User, Self::Others];

    /// The mixes that get it.
    pub fn mixes(self) -> impl Iterator<Item = MixId> {
        MixId::ALL.into_iter().filter(move |mix| mix.side() == self)
    }

    /// The other one.
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::User => Self::Others,
            Self::Others => Self::User,
        }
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
        /// Says who pushes, such as `soundboard` or `discord:1234`, so that the producer finds its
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
    /// Whether this records a device that is not known to hear what the computer plays. The rest is
    /// told by its id, which has these forms on Linux, Windows and macOS.
    pub fn is_microphone(&self) -> bool {
        let Self::Device { device } = self else {
            return false;
        };
        let DeviceSelection::Id(id) = device else {
            return *device != DeviceSelection::DefaultLoopback;
        };
        const PLAYED: [&str; 5] = [
            "wasapi:{0.0.0.",
            "wasapi-loopback:",
            "wasapi-process:",
            "coreaudio-tap:",
            "coreaudio:rizzy-deck-tap/",
        ];
        let id = id.as_str();
        !id.ends_with(".monitor") && !PLAYED.iter().any(|start| id.starts_with(start))
    }

    /// The device the system considers its default microphone.
    pub fn default_input() -> Self {
        Self::Device {
            device: DeviceSelection::Default,
        }
    }

    /// Whether the channel has one version of its sound for the user and another one for everybody
    /// else, see [`Side`]. The mixes get theirs and never the other one, whatever the faders and mutes
    /// of the channel say: a sound that is for others alone cannot reach the user through this channel.
    ///
    /// Each side has a processor of its own ([`set_side_processor`]), which makes the sound or adds to
    /// it. What is pushed into the channel is in both.
    ///
    /// The key says it, and nothing that is saved beside it, so that no file can undo it.
    ///
    /// [`set_side_processor`]: crate::MixerHandle::set_side_processor
    pub fn is_split(&self) -> bool {
        matches!(self, Self::Push { key } if key == SPLIT_KEY)
    }

    /// Whether the channel is only the place of a level and a mute for sound that never enters the mixer:
    /// the routes that carry applications and devices past it. It is in no mix, so it has no solo and no
    /// second fader: both show the same level, which whoever carries that sound applies, as well as
    /// [`ChannelConfig::muted`].
    ///
    /// The key says it, as for [`Self::is_split`].
    pub fn is_outside(&self) -> bool {
        matches!(self, Self::Push { key } if key == ROUTES_KEY)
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
    /// Whether the channel is in the [`Microphone`](MixId::Microphone) mix, as loud as in the stream.
    /// Only for what others should hear from the user: never for the call itself.
    pub to_microphone: bool,
    /// The id of a channel that is the [`Side::User`] of this one now. Recordings and shortcuts from
    /// before still name it, and no other channel gets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined: Option<ChannelId>,
    /// The names that the user gave to the two channels from which this one was made. What still uses
    /// one of them means that side, also if the channel has the same name now.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub former_names: BTreeMap<Side, String>,
    /// The sides of a [split](SourceConfig::is_split) channel that are muted as [`Self::muted`] mutes
    /// all of it, pre-fader taps included, with the mixes that such a side comes back into. Until then
    /// it is muted in each of its mixes.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub muted_sides: BTreeMap<Side, Vec<MixId>>,
    /// Whether the channel is not shown in the mixer. It works all the same, so only one
    /// [outside](SourceConfig::is_outside) of the mixes can be.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

impl ChannelConfig {
    /// A channel at 0 dB in the monitor and the stream mix. Only inputs, which are the user's
    /// microphones, start in the microphone mix.
    ///
    /// Microphones start muted in the monitor mix, since hearing oneself is rarely wanted; see
    /// [`Self::hear_in_monitor`].
    pub fn new(name: impl Into<String>, source: SourceConfig) -> Self {
        let muted = matches!(source, SourceConfig::Device { .. });
        Self {
            name: name.into(),
            monitor: SendConfig {
                gain_db: 0.0,
                muted,
            },
            to_microphone: source.is_microphone(),
            source,
            ..Self::default()
        }
    }

    /// Whether the user hears this channel: the opposite of the monitor fader's mute. The other mixes
    /// are not affected.
    pub fn hear_in_monitor(&self) -> bool {
        !self.monitor.muted
    }

    /// The fader for `mix`.
    pub fn send(&self, mix: MixId) -> SendConfig {
        match mix {
            MixId::Monitor => self.monitor,
            MixId::Stream => self.stream,
            MixId::Microphone => SendConfig {
                gain_db: self.stream.gain_db,
                muted: !self.to_microphone,
            },
        }
    }

    pub(crate) fn set_gain(&mut self, mix: MixId, db: f32) {
        match mix {
            MixId::Monitor => self.monitor.gain_db = db,
            MixId::Stream | MixId::Microphone => self.stream.gain_db = db,
        }
    }

    pub(crate) fn set_send_muted(&mut self, mix: MixId, muted: bool) {
        match mix {
            MixId::Monitor => self.monitor.muted = muted,
            MixId::Stream => self.stream.muted = muted,
            MixId::Microphone => self.to_microphone = !muted,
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
    /// Every mix.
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
    /// What the virtual microphone carries; goes nowhere until a device is chosen.
    pub microphone: MixConfig,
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
            microphone: MixConfig::default(),
            solo_scope: SoloScope::default(),
        }
    }
}

impl MixerConfig {
    /// The current value of [`Self::version`].
    pub const VERSION: u32 = 2;

    /// Where the application keeps the mixer.
    pub fn file(paths: &Paths) -> PathBuf {
        paths.config_dir.join("mixer.json")
    }

    /// Reads a mixer; a file that does not exist gives the default one.
    ///
    /// Values out of range are corrected. A damaged file, or one of a newer version, is an error,
    /// so that the caller does not overwrite it unknowingly.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, AudioError> {
        Ok(Self::load_versioned(path)?.0)
    }

    /// Like [`Self::load`], and says which version the file had, for whoever has to bring more than
    /// this crate knows up to date.
    ///
    /// Before version 2 the stream mix was also what the virtual microphone carried. What was in it
    /// stays in the microphone, except for the people of a call, who heard themselves.
    pub fn load_versioned(path: impl AsRef<Path>) -> Result<(Self, u32), AudioError> {
        let mut config: Self = match fs::load_json(path) {
            Ok(config) => config,
            Err(error) if error.is_not_found() => return Ok((Self::default(), Self::VERSION)),
            Err(error) => return Err(error.into()),
        };
        if config.version > Self::VERSION {
            return Err(AudioError::InvalidValue(format!(
                "the mixer file has version {}, and this program knows up to {}",
                config.version,
                Self::VERSION
            )));
        }
        let version = config.version;
        if version < 2 {
            for channel in &mut config.channels {
                let is_call = matches!(&channel.source, SourceConfig::Push { key } if key.starts_with("discord"));
                channel.to_microphone = !channel.stream.muted && !is_call;
            }
        }
        Ok((config.sanitized(), version))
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
            MixId::Microphone => &self.microphone,
        }
    }

    pub(crate) fn mix_mut(&mut self, mix: MixId) -> &mut MixConfig {
        match mix {
            MixId::Monitor => &mut self.monitor,
            MixId::Stream => &mut self.stream,
            MixId::Microphone => &mut self.microphone,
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

    /// The same mixer with levels in range, at most [`MAX_CHANNELS`] channels, unique ids, and one channel
    /// for the routes at most.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.version = Self::VERSION;
        self.next_channel_id = self.next_channel_id.max(1);
        for i in 0..self.channels.len() {
            self.reserve_id(self.channels[i].id);
            if let Some(joined) = self.channels[i].joined {
                self.reserve_id(joined);
            }
        }
        let mut has_routes = false;
        self.channels.retain(|channel| {
            !channel.source.is_outside() || !std::mem::replace(&mut has_routes, true)
        });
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
        for channel in &mut self.channels {
            channel.joined.take_if(|joined| seen.contains(joined));
        }
        for mix in MixId::ALL {
            sanitize_db(&mut self.mix_mut(mix).gain_db);
        }
        self
    }
}

pub(crate) fn sanitize_channel(channel: &mut ChannelConfig) {
    if !channel.source.is_split() {
        channel.muted_sides.clear();
    }
    for (side, back) in std::mem::take(&mut channel.muted_sides) {
        for mix in side.mixes() {
            channel.set_send_muted(mix, true);
        }
        let back = side.mixes().filter(|mix| back.contains(mix)).collect();
        channel.muted_sides.insert(side, back);
    }
    sanitize_db(&mut channel.input_gain_db);
    sanitize_db(&mut channel.monitor.gain_db);
    sanitize_db(&mut channel.stream.gain_db);
    if channel.source.is_outside() {
        // It is in no mix. A solo would silence every other channel, and nothing would say why.
        channel.solo = false;
        channel.to_microphone = false;
        channel.linked = true;
        channel.monitor.muted = false;
        channel.stream = channel.monitor;
    } else {
        // Nobody would find what is heard and has no strip.
        channel.hidden = false;
    }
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
                    ..ChannelConfig::new("Pads", SourceConfig::push("soundboard"))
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
                    { "id": 9, "source": { "type": "push", "key": "soundboard" } }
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
        assert_eq!(json.channels[2].source, SourceConfig::push("soundboard"));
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
    fn callers_leave_the_microphone_of_an_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixer.json");
        std::fs::write(
            &path,
            r#"{ "version": 1, "channels": [
                { "id": 1, "source": { "type": "device", "device": "default" } },
                { "id": 2, "source": { "type": "push", "key": "discord:42" } },
                { "id": 3, "source": { "type": "push", "key": "soundboard.monitor" },
                  "stream": { "muted": true } },
                { "id": 4, "source": { "type": "push", "key": "soundboard.stream" } }
            ] }"#,
        )
        .unwrap();
        let (config, version) = MixerConfig::load_versioned(&path).unwrap();
        assert_eq!((config.version, version), (2, 1));
        let sent: Vec<bool> = config.channels.iter().map(|c| c.to_microphone).collect();
        assert_eq!(sent, [true, false, false, true]);
        let caller = config.channels[1].send(MixId::Stream);
        assert!(!caller.muted, "recordings keep the callers");

        // From then on the file says what is wanted.
        config.save(&path).unwrap();
        assert_eq!(MixerConfig::load_versioned(&path).unwrap(), (config, 2));
    }

    #[test]
    fn the_id_of_a_joined_channel_is_not_given_out() {
        let mut config = MixerConfig {
            channels: vec![ChannelConfig {
                id: ChannelId(3),
                joined: Some(ChannelId(7)),
                ..ChannelConfig::new("Pads", SourceConfig::push(SPLIT_KEY))
            }],
            ..MixerConfig::default()
        }
        .sanitized();
        assert_eq!(config.free_id(), ChannelId(8));
        assert_eq!(config.channels[0].joined, Some(ChannelId(7)));
        // A damaged file has it twice: the channel that is there keeps it.
        config.channels.push(ChannelConfig {
            id: ChannelId(7),
            ..ChannelConfig::default()
        });
        assert_eq!(config.sanitized().channels[0].joined, None);
        assert!(!SourceConfig::push("soundboard.stream").is_split());
    }

    #[test]
    fn a_muted_side_is_in_none_of_its_mixes() {
        let muted_sides = BTreeMap::from([(
            Side::Others,
            vec![MixId::Microphone, MixId::Monitor, MixId::Microphone],
        )]);
        let mut channel = ChannelConfig {
            to_microphone: true,
            muted_sides,
            former_names: BTreeMap::from([(Side::User, "Horns".into())]),
            ..ChannelConfig::new("Pads", SourceConfig::push(SPLIT_KEY))
        };
        sanitize_channel(&mut channel);
        assert!(channel.stream.muted && !channel.to_microphone && !channel.monitor.muted);
        assert_eq!(channel.muted_sides[&Side::Others], [MixId::Microphone]);
        let json = serde_json::to_string(&channel).unwrap();
        assert!(json.contains(r#""muted_sides":{"others":["microphone"]}"#));
        let read: ChannelConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(read, channel);

        channel.source = SourceConfig::push("other");
        sanitize_channel(&mut channel);
        assert!(channel.muted_sides.is_empty());
    }

    #[test]
    fn the_channel_of_the_routes_is_in_no_mix() {
        let edited = r#"{ "version": 2, "channels": [
            { "id": 1, "name": "Pads", "source": { "type": "push", "key": "soundboard" },
              "hidden": true },
            { "id": 2, "name": "App Router", "source": { "type": "push", "key": "app-router" },
              "muted": true, "solo": true, "to_microphone": true, "hidden": true,
              "monitor": { "gain_db": -6, "muted": true }, "stream": { "gain_db": 3 } },
            { "id": 3, "name": "Again", "source": { "type": "push", "key": "app-router" } }
        ] }"#;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixer.json");
        std::fs::write(&path, edited).unwrap();
        let config = MixerConfig::load(&path).unwrap();
        assert_eq!(config.channels.len(), 2);
        assert!(!config.channels[0].hidden, "its sounds are heard");
        let routes = &config.channels[1];
        let level = SendConfig {
            gain_db: -6.0,
            muted: false,
        };
        assert!(routes.source.is_outside() && !routes.source.is_split());
        assert_eq!((routes.monitor, routes.stream), (level, level));
        assert!(routes.muted && routes.linked && routes.hidden);
        assert!(!routes.solo && !routes.to_microphone);
        assert_eq!(config.next_channel_id, 4);

        config.save(&path).unwrap();
        assert_eq!(MixerConfig::load(&path).unwrap(), config);
        let shown = serde_json::to_string(&ChannelConfig::default()).unwrap();
        assert!(!shown.contains("hidden"), "only where it is true: {shown}");
    }

    #[test]
    fn only_inputs_start_in_the_microphone() {
        assert!(ChannelConfig::new("", SourceConfig::default_input()).to_microphone);
        assert!(!ChannelConfig::new("", SourceConfig::push("discord:1")).to_microphone);
        let of = |id: &str| {
            let device = DeviceSelection::Id(DeviceId::new(id));
            ChannelConfig::new("", SourceConfig::Device { device }).to_microphone
        };
        for microphone in ["pulseaudio:usb_mic", "wasapi:{0.0.1.00000000}.{a}"] {
            assert!(of(microphone), "{microphone}");
        }
        for played in [
            "pulseaudio:speakers.monitor",
            "wasapi:{0.0.0.00000000}.{a}",
            "wasapi-process:game.exe",
            "coreaudio-tap:system",
        ] {
            assert!(!of(played), "{played}");
        }
        let mut channel = ChannelConfig::new("", SourceConfig::default_input());
        channel.stream.gain_db = -6.0;
        assert_eq!(channel.send(MixId::Microphone).gain_db, -6.0);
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
