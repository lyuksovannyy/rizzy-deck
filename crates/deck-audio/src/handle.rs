//! Controlling the mixer from any thread.

use crate::config::{
    ChannelConfig, ChannelId, MAX_CHANNELS, MixConfig, MixId, MixerConfig, SendConfig, Side,
    SoloScope, SourceConfig, sanitize_channel,
};
use crate::device::{DeviceId, DeviceList, DeviceSelection, Direction};
use crate::error::AudioError;
use crate::gain::{check_db, db_to_gain};
use crate::graph::{
    Channel, ChannelInit, ChannelParam, Command, ControlQueues, Garbage, MAX_TAPS, ProcessorSlot,
    ramp_frames,
};
use crate::meter::{Meter, MeterCell, MeterInput};
use crate::processor::Processor;
use crate::ring::{RingReader, RingSpec, RingStats, RingWriter, ring};
use crate::source::{PushSource, PushSpec, RtSource, Tone};
use crate::tap::{Tap, TapPoint, TapReader, tap};
use deck_core::bus::Bus;
use deck_core::flume;
use deck_core::media::AudioFormat;
use parking_lot::Mutex;
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long a command waits for the mix thread to make room.
const COMMAND_TIMEOUT: Duration = Duration::from_millis(500);
/// The ids of [captures](MixerHandle::capture_device) count down from here, far from those of
/// channels.
const FIRST_CAPTURE: u64 = u64::MAX - 1;

/// Something the engine opens a device for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Endpoint {
    /// The input device of a channel.
    Channel(ChannelId),
    /// The output device of a mix.
    Mix(MixId),
}

impl Endpoint {
    /// Which kind of device it needs.
    pub fn direction(self) -> Direction {
        match self {
            Self::Channel(_) => Direction::Input,
            Self::Mix(_) => Direction::Output,
        }
    }
}

/// Where a meter or a clip came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MeterPoint {
    /// A channel before its faders.
    Channel(ChannelId),
    /// A mix after its master fader.
    Mix(MixId),
}

/// Things that happen on their own, from [`MixerHandle::subscribe`].
#[derive(Debug, Clone, PartialEq)]
pub enum AudioEvent {
    /// A device appeared, disappeared or changed.
    DevicesChanged(DeviceList),
    /// The system has another default device, or none.
    DefaultChanged {
        /// Input or output.
        direction: Direction,
        /// The new default.
        device: Option<DeviceId>,
    },
    /// A device stream is running, for the first time or again.
    StreamStarted {
        /// What it is for.
        endpoint: Endpoint,
        /// The device.
        device: DeviceId,
        /// The format the device runs in.
        format: AudioFormat,
    },
    /// A device in use went away. The engine opens it again as soon as it is back, or moves on to
    /// the next default device if the default was selected.
    DeviceLost {
        /// What it was used for.
        endpoint: Endpoint,
        /// The device.
        device: DeviceId,
    },
    /// A device could not be opened, or its stream broke. The engine keeps trying.
    StreamFailed {
        /// What it is for.
        endpoint: Endpoint,
        /// What went wrong, for the user.
        reason: String,
    },
    /// Audio of a device stream was lost, because the device, the system or this program was late.
    Xrun {
        /// The stream.
        endpoint: Endpoint,
        /// How often since the last event.
        count: u64,
    },
    /// The mix thread could not keep up and skipped blocks.
    EngineLate {
        /// How many since the last event.
        blocks: u64,
    },
    /// An effect chain panicked. It was taken out, and the channel or mix goes on without it.
    ProcessorFailed {
        /// Where it was.
        point: MeterPoint,
        /// The panic's message.
        reason: String,
    },
    /// The mix thread has died, which is a bug. Nothing is mixed any more and every setter returns
    /// [`AudioError::EngineStopped`]; only a new [`AudioEngine`](crate::AudioEngine) helps. Not sent
    /// when the engine is dropped.
    EngineFailed,
    /// Samples went beyond full scale. Sent at most twice a second per point.
    Clipped(MeterPoint),
}

/// What a device stream is doing.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum StreamState {
    /// No device is selected, or nobody needs it at the moment.
    #[default]
    Idle,
    /// The device is missing, or opening it failed; the text says which. The engine keeps trying.
    Waiting(String),
    /// Audio is flowing.
    Running {
        /// The device in use.
        device: DeviceId,
        /// Its name.
        name: String,
        /// The format it runs in.
        format: AudioFormat,
    },
}

/// Health of a device stream, see [`MixerHandle::stream_status`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StreamStatus {
    /// What it is doing.
    pub state: StreamState,
    /// Delay between device and mixer, both buffers and the resampler included.
    pub latency: Duration,
    /// How much faster than the computer's clock the device feeds the mixer, or the mixer feeds the
    /// device, in parts per million, as the drift compensation found.
    pub drift_ppm: i32,
    /// Times audio ran out since the stream was opened, or the device reported that some was lost.
    pub underruns: u64,
    /// Frames thrown away since the stream was opened, because too many had piled up.
    pub dropped_frames: u64,
}

/// All meters at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Meters {
    /// In display order, before the faders and after input gain, processor and mute. Of a
    /// [split](SourceConfig::is_split) channel it is what the user gets.
    pub channels: Vec<(ChannelId, Meter)>,
    /// What others get of the split channels.
    pub others: Vec<(ChannelId, Meter)>,
    /// What the user hears.
    pub monitor: Meter,
    /// What the audience gets.
    pub stream: Meter,
    /// What the virtual microphone carries.
    pub microphone: Meter,
}

/// What the mix thread says about itself.
#[derive(Debug, Default)]
pub(crate) struct EngineStats {
    /// Share of the available time the last blocks took, as `f32` bits.
    pub load: AtomicU32,
    /// The same for the slowest block of the last second.
    pub peak_load: AtomicU32,
    pub late_blocks: AtomicU64,
}

/// Everything there is one of for each [`Side`] is in the order of [`Side::ALL`].
struct ChannelRuntime {
    meters: [Arc<MeterCell>; 2],
    processor_latency: [Arc<AtomicU32>; 2],
    /// Changes whenever the source does, so that a device stream opened for an old one is refused.
    generation: u64,
    /// See [`MixerHandle::hold_from_microphone`].
    held: bool,
}

#[derive(Default)]
struct EndpointRuntime {
    state: StreamState,
    stats: Option<Arc<RingStats>>,
}

struct Control {
    queues: ControlQueues,
    config: MixerConfig,
    channels: HashMap<ChannelId, ChannelRuntime>,
    endpoints: HashMap<Endpoint, EndpointRuntime>,
    mix_generation: [u64; MixId::COUNT],
    mix_processor_latency: [Arc<AtomicU32>; MixId::COUNT],
    /// Live taps by id.
    taps: HashMap<u64, TapPoint>,
    /// Devices recorded past the mixer, by the hidden channel each has in the graph.
    captures: HashMap<ChannelId, DeviceSelection>,
    /// The mixes nobody listens to, and the channels nobody plays into.
    unused: HashSet<Endpoint>,
    /// Whether somebody looks at the meters.
    metering: bool,
    /// The user is muted, so a microphone starts [held](ChannelRuntime::held).
    holds_microphones: bool,
    next_id: u64,
    /// Things from the mix thread that are dropped once the lock is released, since dropping a
    /// processor runs foreign code.
    trash: Vec<Garbage>,
}

pub(crate) struct Shared {
    control: Mutex<Control>,
    pub mix_meters: [Arc<MeterCell>; MixId::COUNT],
    pub engine: EngineStats,
    pub format: AudioFormat,
    pub block_frames: usize,
    pub events: Bus<AudioEvent>,
    pub devices: Mutex<DeviceList>,
    /// Wakes the device thread.
    wake: flume::Sender<()>,
    /// New taps for the chunk thread.
    tap_readers: flume::Sender<TapReader>,
}

/// Controls a running mixer. Clones control the same one; every method may be called from any
/// normal thread.
///
/// Each setter returns once the change is queued. The mix thread takes the whole queue at the start
/// of its next block, a few milliseconds later, in order; gains then glide for 10 ms.
/// [`Self::config`] reflects the change at once. When the engine is shut down, setters return
/// [`AudioError::EngineStopped`].
#[derive(Clone)]
pub struct MixerHandle {
    shared: Arc<Shared>,
}

impl MixerHandle {
    pub(crate) fn new(
        queues: ControlQueues,
        mix_meters: [Arc<MeterCell>; MixId::COUNT],
        format: AudioFormat,
        block_frames: usize,
        wake: flume::Sender<()>,
        tap_readers: flume::Sender<TapReader>,
    ) -> Self {
        // Nothing goes anywhere before a configuration is applied.
        let mut config = MixerConfig::default();
        config.monitor.device = DeviceSelection::None;
        Self {
            shared: Arc::new(Shared {
                control: Mutex::new(Control {
                    queues,
                    config,
                    channels: HashMap::new(),
                    endpoints: HashMap::new(),
                    mix_generation: [0; MixId::COUNT],
                    mix_processor_latency: Default::default(),
                    taps: HashMap::new(),
                    captures: HashMap::new(),
                    unused: HashSet::new(),
                    metering: true,
                    holds_microphones: false,
                    next_id: 1,
                    trash: Vec::new(),
                }),
                mix_meters,
                engine: EngineStats::default(),
                format,
                block_frames,
                events: Bus::new(),
                devices: Mutex::default(),
                wake,
                tap_readers,
            }),
        }
    }

    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// The format the mixer, its processors and its taps work in.
    pub fn format(&self) -> AudioFormat {
        self.shared.format
    }

    /// The whole mixer as it is now, ready to be saved.
    pub fn config(&self) -> MixerConfig {
        self.shared.control.lock().config.clone()
    }

    /// One channel as it is now.
    pub fn channel(&self, id: ChannelId) -> Option<ChannelConfig> {
        self.shared.control.lock().config.channel(id).cloned()
    }

    /// The channel that takes pushed audio with this key.
    pub fn channel_for_key(&self, key: &str) -> Option<ChannelId> {
        let control = self.shared.control.lock();
        let mut channels = control.config.channels.iter();
        channels
            .find(|c| matches!(&c.source, SourceConfig::Push { key: k } if k == key))
            .map(|channel| channel.id)
    }

    /// Makes the mixer look like `config`.
    ///
    /// Channels that exist already and keep their source go on playing without a gap, with their
    /// processor and their producer.
    pub fn apply_config(&self, config: MixerConfig) -> Result<(), AudioError> {
        let config = config.sanitized();
        let mut control = self.shared.control.lock();
        let gone: Vec<ChannelId> = control
            .config
            .channels
            .iter()
            .map(|channel| channel.id)
            .filter(|id| config.channel(*id).is_none())
            .collect();
        for id in gone {
            control.remove_channel(id)?;
        }
        for channel in &config.channels {
            if control.config.channel(channel.id).is_some() {
                control.update_channel(channel, &self.shared)?;
            } else {
                let end = control.config.channels.len();
                control.add_channel(channel.clone(), end, &self.shared)?;
            }
        }
        // Same ids on both sides now; only the order is left.
        control.config.channels = config.channels.clone();
        let next = control.config.next_channel_id;
        control.config.next_channel_id = next.max(config.next_channel_id);
        control.send(Command::SetSoloScope(config.solo_scope))?;
        control.config.solo_scope = config.solo_scope;
        for mix in MixId::ALL {
            let MixConfig {
                device,
                gain_db,
                muted,
            } = config.mix(mix).clone();
            control.send(Command::MixFader(mix, db_to_gain(gain_db)))?;
            control.send(Command::MixMuted(mix, muted))?;
            control.select_output(mix, &device)?;
            *control.config.mix_mut(mix) = config.mix(mix).clone();
        }
        drop(control);
        self.wake();
        Ok(())
    }

    /// Adds a channel at the end and returns its id.
    ///
    /// An id of zero is replaced by one no channel ever had; another id must not be in use. Levels out of range
    /// are clamped.
    pub fn add_channel(&self, mut channel: ChannelConfig) -> Result<ChannelId, AudioError> {
        sanitize_channel(&mut channel);
        let mut control = self.shared.control.lock();
        if channel.id == ChannelId(0) {
            channel.id = control.config.free_id();
        }
        let id = channel.id;
        let end = control.config.channels.len();
        control.add_channel(channel, end, &self.shared)?;
        drop(control);
        self.wake();
        Ok(id)
    }

    /// Removes a channel. Its taps end and its [`PushSource`] closes.
    pub fn remove_channel(&self, id: ChannelId) -> Result<(), AudioError> {
        self.shared.control.lock().remove_channel(id)?;
        self.wake();
        Ok(())
    }

    /// Moves a channel to another place in the display order; an index past the end means last.
    pub fn move_channel(&self, id: ChannelId, index: usize) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        let channels = &mut control.config.channels;
        let from = channels
            .iter()
            .position(|channel| channel.id == id)
            .ok_or(AudioError::UnknownChannel(id))?;
        let channel = channels.remove(from);
        channels.insert(index.min(channels.len()), channel);
        Ok(())
    }

    /// Renames a channel.
    pub fn set_name(&self, id: ChannelId, name: impl Into<String>) -> Result<(), AudioError> {
        let name = name.into();
        self.edit(id, |channel| channel.name = name)
    }

    /// Recolors a channel; `None` uses the accent color.
    pub fn set_color(
        &self,
        id: ChannelId,
        color: Option<deck_core::color::Rgb>,
    ) -> Result<(), AudioError> {
        self.edit(id, |channel| channel.color = color)
    }

    /// Changes a channel's icon.
    pub fn set_icon(&self, id: ChannelId, icon: Option<String>) -> Result<(), AudioError> {
        self.edit(id, |channel| channel.icon = icon)
    }

    /// Whether moving one of the channel's faders moves the other by the same amount. Those of a channel
    /// [outside](SourceConfig::is_outside) of the mixes always do.
    pub fn set_linked(&self, id: ChannelId, linked: bool) -> Result<(), AudioError> {
        self.edit(id, |channel| {
            channel.linked = linked || channel.source.is_outside();
        })
    }

    /// Hides a channel [outside](SourceConfig::is_outside) of the mixes, or shows it again. In any other
    /// channel it does nothing.
    pub fn set_hidden(&self, id: ChannelId, hidden: bool) -> Result<(), AudioError> {
        self.edit(id, |channel| {
            channel.hidden = hidden && channel.source.is_outside();
        })
    }

    /// The gain in front of the channel's processor, in decibels.
    pub fn set_input_gain(&self, id: ChannelId, db: f32) -> Result<(), AudioError> {
        let db = check_db(db)?;
        self.set(id, ChannelParam::InputGain(db_to_gain(db)), |channel| {
            channel.input_gain_db = db;
        })
    }

    /// Mutes a channel everywhere.
    pub fn set_muted(&self, id: ChannelId, muted: bool) -> Result<(), AudioError> {
        self.set(id, ChannelParam::Muted(muted), |channel| {
            channel.muted = muted;
        })
    }

    /// Solos a channel. One that is [outside](SourceConfig::is_outside) of the mixes has no solo.
    pub fn set_solo(&self, id: ChannelId, solo: bool) -> Result<(), AudioError> {
        let solo = solo && !self.is_outside(id);
        self.set(id, ChannelParam::Solo(solo), |channel| channel.solo = solo)
    }

    /// Moves the channel's fader for `mix`, in decibels. A [linked](Self::set_linked) channel moves
    /// the other one by the same amount, as far as it goes.
    pub fn set_fader(&self, id: ChannelId, mix: MixId, db: f32) -> Result<(), AudioError> {
        let db = check_db(db)?;
        let mut control = self.shared.control.lock();
        let channel = control
            .config
            .channel(id)
            .ok_or(AudioError::UnknownChannel(id))?;
        let (old, other) = (channel.send(mix), channel.send(mix.other()));
        control.set_fader(id, mix.fader(), db)?;
        if let Some(channel) = control.config.channel(id)
            && channel.linked
        {
            let db = match channel.source.is_outside() {
                true => db,
                false => check_db(other.gain_db + db - old.gain_db)?,
            };
            control.set_fader(id, mix.other(), db)?;
        }
        Ok(())
    }

    /// Takes the channel out of one mix and leaves the others alone. A [side](Self::set_side_muted)
    /// that comes back into a mix this way is not muted any more, and stays out of its other mixes.
    ///
    /// For a channel that is [outside](SourceConfig::is_outside) of the mixes it does nothing.
    pub fn set_send_muted(&self, id: ChannelId, mix: MixId, muted: bool) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        if control.config_mut(id)?.source.is_outside() {
            return Ok(());
        }
        control.set(id, ChannelParam::SendMuted(mix, muted), |channel| {
            channel.set_send_muted(mix, muted);
        })?;
        let sides = &mut control.config_mut(id)?.muted_sides;
        if !muted {
            if sides.remove(&mix.side()).is_some() {
                control.send(Command::Channel(
                    id,
                    ChannelParam::SideMuted(mix.side(), false),
                ))?;
            }
        } else if let Some(back) = sides.get_mut(&mix.side()) {
            back.retain(|other| *other != mix);
        }
        Ok(())
    }

    /// Mutes one side of a [split](SourceConfig::is_split) channel as [`Self::set_muted`] mutes all of
    /// it: in its mixes and in the taps before the faders. It comes back into the mixes that it was in.
    /// In any other channel it does nothing.
    pub fn set_side_muted(&self, id: ChannelId, side: Side, muted: bool) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        let channel = control.config_mut(id)?;
        if !channel.source.is_split() || channel.muted_sides.contains_key(&side) == muted {
            return Ok(());
        }
        let changed: Vec<MixId> = if muted {
            let is_in = |mix: &MixId| !channel.send(*mix).muted;
            let changed: Vec<MixId> = side.mixes().filter(is_in).collect();
            channel.muted_sides.insert(side, changed.clone());
            changed
        } else {
            channel.muted_sides.remove(&side).unwrap_or_default()
        };
        control.send(Command::Channel(id, ChannelParam::SideMuted(side, muted)))?;
        for mix in changed {
            control.set(id, ChannelParam::SendMuted(mix, muted), |channel| {
                channel.set_send_muted(mix, muted);
            })?;
        }
        Ok(())
    }

    /// Mutes the user while sounds go on: keeps `voices` out of the [`Microphone`](MixId::Microphone)
    /// mix, and lets the other channels in, as far as their sends allow it. `None` ends that. It is no
    /// setting of the channels: [`Self::config`] does not show it.
    ///
    /// Until then a channel that gets a [microphone](SourceConfig::is_microphone) as its source, or is
    /// added with one, is kept out from its first block on. `seen` is the configuration that `voices` was
    /// made from: a channel with another source by now is not let in because of it.
    pub fn hold_from_microphone(
        &self,
        seen: &MixerConfig,
        voices: Option<&[ChannelId]>,
    ) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        control.holds_microphones = voices.is_some();
        let channels = control.config.channels.iter().map(|channel| {
            let known = seen.channel(channel.id);
            let is_known = known.is_some_and(|known| known.source == channel.source);
            let is_voice = voices.is_some_and(|voices| voices.contains(&channel.id));
            (channel.id, is_voice, is_known || voices.is_none())
        });
        let channels: Vec<_> = channels.collect();
        for (id, is_voice, is_known) in channels {
            if is_voice || is_known {
                control.hold(id, is_voice)?;
            }
        }
        Ok(())
    }

    /// Whether the user hears the channel; the audience is not affected. The same as unmuting its
    /// monitor fader.
    pub fn set_hear_in_monitor(&self, id: ChannelId, hear: bool) -> Result<(), AudioError> {
        self.set_send_muted(id, MixId::Monitor, !hear)
    }

    /// Gives the channel another source. A [`PushSource`] of the old one closes.
    pub fn set_source(&self, id: ChannelId, source: SourceConfig) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        let mut channel = control
            .config
            .channel(id)
            .ok_or(AudioError::UnknownChannel(id))?
            .clone();
        channel.source = source;
        sanitize_channel(&mut channel);
        control.set_source(id, channel.source, &self.shared)?;
        drop(control);
        self.wake();
        Ok(())
    }

    /// Returns the end through which a [push](SourceConfig::Push) channel gets its audio.
    ///
    /// There is one producer at a time: calling this again closes the previous [`PushSource`].
    pub fn push_source(&self, id: ChannelId, spec: PushSpec) -> Result<PushSource, AudioError> {
        let mut control = self.shared.control.lock();
        let channel = control
            .config
            .channel(id)
            .ok_or(AudioError::UnknownChannel(id))?;
        if !matches!(channel.source, SourceConfig::Push { .. }) {
            return Err(AudioError::NotAPushChannel(id));
        }
        let (writer, reader) = ring(RingSpec {
            input: spec.format,
            output: self.shared.format,
            pace: spec.live.into(),
            margin: spec.margin,
            adaptive: false,
            capacity: spec.capacity,
        })?;
        control.send(Command::SetSource(id, Box::new(RtSource::Ring(reader))))?;
        Ok(PushSource::new(writer, spec.live))
    }

    /// Puts an effect chain into the channel, or takes it out. A [split](SourceConfig::is_split)
    /// channel needs one for each side, see [`Self::set_side_processor`].
    ///
    /// [`Processor::prepare`] is called here, on the caller's thread.
    pub fn set_processor(
        &self,
        id: ChannelId,
        processor: Option<Box<dyn Processor>>,
    ) -> Result<(), AudioError> {
        self.set_side_processor(id, Side::User, processor)
    }

    /// The same for one side of a split channel. In every other channel the one for the user is for
    /// all, and the one for others does not run.
    pub fn set_side_processor(
        &self,
        id: ChannelId,
        side: Side,
        processor: Option<Box<dyn Processor>>,
    ) -> Result<(), AudioError> {
        let latency = {
            let control = self.shared.control.lock();
            let channel = control.channels.get(&id);
            let channel = channel.ok_or(AudioError::UnknownChannel(id))?;
            channel.processor_latency[side as usize].clone()
        };
        // Preparing may take long, so not under the lock.
        let slot = self.prepare(processor, latency);
        let mut control = self.shared.control.lock();
        control.send(Command::SetProcessor(id, side, slot))
    }

    /// Puts an effect chain in front of a mix's master fader, or takes it out.
    pub fn set_mix_processor(
        &self,
        mix: MixId,
        processor: Option<Box<dyn Processor>>,
    ) -> Result<(), AudioError> {
        let latency = self.shared.control.lock().mix_processor_latency[mix.index()].clone();
        let slot = self.prepare(processor, latency);
        let mut control = self.shared.control.lock();
        control.send(Command::SetMixProcessor(mix, slot))
    }

    /// How many frames the channel's processor delays it, the slower one if it has two.
    pub fn processor_latency(&self, id: ChannelId) -> Option<u32> {
        let control = self.shared.control.lock();
        let channel = control.channels.get(&id)?;
        let sides = channel.processor_latency.iter();
        sides.map(|frames| frames.load(Ordering::Relaxed)).max()
    }

    /// How many frames the mix's processor delays it.
    pub fn mix_processor_latency(&self, mix: MixId) -> u32 {
        self.shared.control.lock().mix_processor_latency[mix.index()].load(Ordering::Relaxed)
    }

    /// Moves a master fader, in decibels.
    pub fn set_mix_fader(&self, mix: MixId, db: f32) -> Result<(), AudioError> {
        let db = check_db(db)?;
        let mut control = self.shared.control.lock();
        control.send(Command::MixFader(mix, db_to_gain(db)))?;
        control.config.mix_mut(mix).gain_db = db;
        Ok(())
    }

    /// Mutes a whole mix.
    pub fn set_mix_muted(&self, mix: MixId, muted: bool) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        control.send(Command::MixMuted(mix, muted))?;
        control.config.mix_mut(mix).muted = muted;
        Ok(())
    }

    /// Chooses the device a mix is played to. It is opened in the background; see
    /// [`Self::stream_status`] and [`AudioEvent`] for the outcome.
    pub fn select_output(&self, mix: MixId, device: DeviceSelection) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        control.select_output(mix, &device)?;
        control.config.mix_mut(mix).device = device;
        drop(control);
        self.wake();
        Ok(())
    }

    /// Chooses what solo does.
    pub fn set_solo_scope(&self, scope: SoloScope) -> Result<(), AudioError> {
        let mut control = self.shared.control.lock();
        control.send(Command::SetSoloScope(scope))?;
        control.config.solo_scope = scope;
        Ok(())
    }

    /// Starts copying a channel or a mix, for a recorder.
    pub fn tap(&self, point: TapPoint) -> Result<Tap, AudioError> {
        let mut control = self.shared.control.lock();
        if let Some(id) = point.channel()
            && control.config.channel(id).is_none()
        {
            return Err(AudioError::UnknownChannel(id));
        }
        let tap = control.add_tap(point, &self.shared)?;
        drop(control);
        // A device that was closed because nobody needed it may be needed now.
        self.wake();
        Ok(tap)
    }

    /// Records an input device without a channel: it is in no mix, not in [`Self::config`] and has no
    /// meter. The device is closed when the tap is dropped.
    ///
    /// With [`DeviceSelection::DefaultLoopback`] that is everything the default output plays.
    pub fn capture_device(&self, device: DeviceSelection) -> Result<Tap, AudioError> {
        let mut control = self.shared.control.lock();
        let ids = (0..).map(|n| ChannelId(FIRST_CAPTURE - n));
        let mut free = ids.filter(|id| {
            !control.channels.contains_key(id) && control.config.channel(*id).is_none()
        });
        let Some(id) = free.next() else {
            return Err(AudioError::LimitReached {
                what: "captures",
                limit: MAX_TAPS,
            });
        };
        drop(free);
        if control.taps.len() >= MAX_TAPS {
            return Err(AudioError::LimitReached {
                what: "taps",
                limit: MAX_TAPS,
            });
        }
        let silent = SendConfig {
            muted: true,
            ..SendConfig::default()
        };
        let config = ChannelConfig {
            id,
            monitor: silent,
            stream: silent,
            ..ChannelConfig::default()
        };
        control.start_channel(&config, &self.shared)?;
        control.captures.insert(id, device);
        let tap = control.add_tap(TapPoint::ChannelPreFader(id), &self.shared);
        if tap.is_err() {
            control.end_capture(id);
        }
        drop(control);
        self.wake();
        tap
    }

    /// Says whether anybody listens to what a mix is played to, or plays into the device of a channel.
    /// Without word the engine assumes so. The inputs of a mix nobody listens to are closed after some
    /// seconds, so that the microphone is not open for nothing.
    pub fn set_in_use(&self, endpoint: Endpoint, in_use: bool) {
        let mut control = self.shared.control.lock();
        let changed = match in_use {
            true => control.unused.remove(&endpoint),
            false => control.unused.insert(endpoint),
        };
        drop(control);
        if changed {
            self.wake();
        }
    }

    /// Says whether somebody looks at the meters, which show nothing of a closed input. True at first.
    pub fn set_metering(&self, metering: bool) {
        let old = std::mem::replace(&mut self.shared.control.lock().metering, metering);
        if old != metering {
            self.wake();
        }
    }

    /// The levels right now. Cheap enough to call for every frame drawn.
    pub fn meters(&self) -> Meters {
        let control = self.shared.control.lock();
        let level = |channel: &ChannelConfig, side: Side| {
            let meters = control.channels.get(&channel.id).map(|c| &c.meters);
            let level = meters.map(|meters| meters[side as usize].load());
            (channel.id, level.unwrap_or_default())
        };
        let channels = control.config.channels.iter();
        let split = channels.clone().filter(|c| c.source.is_split());
        Meters {
            channels: channels.map(|c| level(c, Side::User)).collect(),
            others: split.map(|c| level(c, Side::Others)).collect(),
            monitor: self.shared.mix_meters[0].load(),
            stream: self.shared.mix_meters[1].load(),
            microphone: self.shared.mix_meters[2].load(),
        }
    }

    /// What a device stream is doing.
    pub fn stream_status(&self, endpoint: Endpoint) -> StreamStatus {
        let control = self.shared.control.lock();
        let Some(runtime) = control.endpoints.get(&endpoint) else {
            return StreamStatus::default();
        };
        let mut status = StreamStatus {
            state: runtime.state.clone(),
            ..StreamStatus::default()
        };
        if let Some(stats) = &runtime.stats {
            status.latency = stats.latency();
            status.drift_ppm = stats.drift_ppm.load(Ordering::Relaxed);
            status.underruns = stats.underruns.load(Ordering::Relaxed)
                + stats.device_xruns.load(Ordering::Relaxed);
            status.dropped_frames = stats.dropped.load(Ordering::Relaxed);
        }
        status
    }

    /// The devices found at the last look, which happens about once a second.
    pub fn devices(&self) -> DeviceList {
        self.shared.devices.lock().clone()
    }

    /// How much of the available time mixing takes: at 1 the audio breaks up.
    pub fn load(&self) -> f32 {
        f32::from_bits(self.shared.engine.load.load(Ordering::Relaxed))
    }

    /// The same for the block of the last second that took the longest, which [`Self::load`] hides. A
    /// computer that is busy with something else can raise it, too.
    pub fn peak_load(&self) -> f32 {
        f32::from_bits(self.shared.engine.peak_load.load(Ordering::Relaxed))
    }

    /// Receives every event from now on. A receiver that is not read misses events.
    pub fn subscribe(&self) -> flume::Receiver<AudioEvent> {
        self.shared.events.subscribe()
    }

    fn prepare(
        &self,
        processor: Option<Box<dyn Processor>>,
        latency: Arc<AtomicU32>,
    ) -> Option<ProcessorSlot> {
        processor.map(|mut processor| {
            let format = self.shared.format;
            processor.prepare(
                format.sample_rate,
                format.channels,
                self.shared.block_frames,
            );
            ProcessorSlot {
                processor,
                latency,
                panic: None,
            }
        })
    }

    fn set(
        &self,
        id: ChannelId,
        param: ChannelParam,
        change: impl FnOnce(&mut ChannelConfig),
    ) -> Result<(), AudioError> {
        self.shared.control.lock().set(id, param, change)
    }

    fn edit(
        &self,
        id: ChannelId,
        change: impl FnOnce(&mut ChannelConfig),
    ) -> Result<(), AudioError> {
        change(self.shared.control.lock().config_mut(id)?);
        Ok(())
    }

    fn is_outside(&self, id: ChannelId) -> bool {
        let channel = self.channel(id);
        channel.is_some_and(|channel| channel.source.is_outside())
    }

    fn wake(&self) {
        // Full means it is awake already; disconnected means there is no device thread.
        let _ = self.shared.wake.try_send(());
    }
}

impl std::fmt::Debug for MixerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MixerHandle")
            .field("format", &self.shared.format)
            .finish_non_exhaustive()
    }
}

impl Control {
    fn add_tap(&mut self, point: TapPoint, shared: &Shared) -> Result<Tap, AudioError> {
        if self.taps.len() >= MAX_TAPS {
            return Err(AudioError::LimitReached {
                what: "taps",
                limit: MAX_TAPS,
            });
        }
        let id = self.next_id();
        let (writer, reader, tap) = tap(id, point, shared.format, shared.block_frames);
        self.send(Command::AddTap(Box::new(writer)))?;
        shared
            .tap_readers
            .send(reader)
            .map_err(|_| AudioError::EngineStopped)?;
        self.taps.insert(id, point);
        Ok(tap)
    }

    /// Whether anybody gets what is in this mix.
    fn is_heard(&self, mix: MixId) -> bool {
        let has_device = self.config.mix(mix).device != DeviceSelection::None;
        has_device && !self.unused.contains(&Endpoint::Mix(mix))
            || self.taps.values().any(|point| *point == TapPoint::Mix(mix))
    }

    /// Whether anybody gets what a channel's device records. A muted channel counts, because the
    /// first word after a push-to-talk key would be lost otherwise.
    fn is_needed(&self, channel: &ChannelConfig) -> bool {
        if self.unused.contains(&Endpoint::Channel(channel.id)) {
            return false;
        }
        let is_tapped = || (self.taps.values()).any(|point| point.channel() == Some(channel.id));
        let is_heard = |mix| !channel.send(mix).muted && self.is_heard(mix);
        self.metering || is_tapped() || MixId::ALL.into_iter().any(is_heard)
    }

    fn end_capture(&mut self, id: ChannelId) {
        if self.captures.remove(&id).is_some() {
            self.channels.remove(&id);
            // Fails only when there is no mix thread left to tell.
            let _ = self.send(Command::RemoveChannel(id));
        }
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Queues a command. While the queue is full it waits a moment, which only happens when
    /// hundreds of changes are made within one block.
    fn send(&mut self, mut command: Command) -> Result<(), AudioError> {
        let start = Instant::now();
        loop {
            if self.queues.commands.is_abandoned() {
                return Err(AudioError::EngineStopped);
            }
            match self.queues.commands.push(command) {
                Ok(()) => return Ok(()),
                Err(rtrb::PushError::Full(back)) => command = back,
            }
            self.free_garbage();
            if start.elapsed() > COMMAND_TIMEOUT {
                return Err(AudioError::EngineBusy);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn free_garbage(&mut self) {
        while let Ok(garbage) = self.queues.garbage.pop() {
            if let Garbage::Tap(tap) = &garbage {
                self.taps.remove(&tap.id);
            }
            self.trash.push(garbage);
        }
    }

    fn config_mut(&mut self, id: ChannelId) -> Result<&mut ChannelConfig, AudioError> {
        let mut channels = self.config.channels.iter_mut();
        channels
            .find(|channel| channel.id == id)
            .ok_or(AudioError::UnknownChannel(id))
    }

    fn set(
        &mut self,
        id: ChannelId,
        param: ChannelParam,
        change: impl FnOnce(&mut ChannelConfig),
    ) -> Result<(), AudioError> {
        self.config_mut(id)?;
        self.send(Command::Channel(id, param))?;
        change(self.config_mut(id)?);
        Ok(())
    }

    /// Moves the fader for `mix`, and every other mix that follows it.
    fn set_fader(&mut self, id: ChannelId, mix: MixId, db: f32) -> Result<(), AudioError> {
        for follower in MixId::ALL.into_iter().filter(|m| m.fader() == mix) {
            let param = ChannelParam::Fader(follower, db_to_gain(db));
            self.set(id, param, |channel| channel.set_gain(mix, db))?;
        }
        Ok(())
    }

    fn add_channel(
        &mut self,
        config: ChannelConfig,
        index: usize,
        shared: &Shared,
    ) -> Result<(), AudioError> {
        if self.config.channel(config.id).is_some() {
            return Err(AudioError::DuplicateChannel(config.id));
        }
        if self.config.channels.len() >= MAX_CHANNELS {
            return Err(AudioError::LimitReached {
                what: "channels",
                limit: MAX_CHANNELS,
            });
        }
        self.start_channel(&config, shared)?;
        self.config.reserve_id(config.id);
        self.config.channels.insert(index, config);
        Ok(())
    }

    /// Puts a channel into the graph.
    fn start_channel(&mut self, config: &ChannelConfig, shared: &Shared) -> Result<(), AudioError> {
        let runtime = ChannelRuntime {
            meters: Default::default(),
            processor_latency: Default::default(),
            generation: self.next_id(),
            held: self.holds_microphones && config.source.is_microphone(),
        };
        let sample_rate = shared.format.sample_rate;
        let channel = Channel::new(ChannelInit {
            id: config.id,
            source: Box::new(initial_source(&config.source, sample_rate)),
            input_gain: db_to_gain(config.input_gain_db),
            muted: config.muted,
            sides_muted: Side::ALL.map(|side| config.muted_sides.contains_key(&side)),
            solo: config.solo,
            held: runtime.held,
            is_split: config.source.is_split(),
            sends: MixId::ALL.map(|mix| {
                let send = config.send(mix);
                (db_to_gain(send.gain_db), send.muted)
            }),
            meters: [0, 1]
                .map(|side: usize| MeterInput::new(runtime.meters[side].clone(), sample_rate)),
            ramp_frames: ramp_frames(sample_rate),
            block_samples: shared.block_frames * usize::from(shared.format.channels),
        });
        self.send(Command::AddChannel(Box::new(channel)))?;
        self.channels.insert(config.id, runtime);
        Ok(())
    }

    fn remove_channel(&mut self, id: ChannelId) -> Result<(), AudioError> {
        self.config_mut(id)?;
        self.send(Command::RemoveChannel(id))?;
        self.channels.remove(&id);
        self.config.channels.retain(|channel| channel.id != id);
        self.taps.retain(|_, point| point.channel() != Some(id));
        self.unused.remove(&Endpoint::Channel(id));
        Ok(())
    }

    /// Brings the parameters of an existing channel in line with `new`.
    fn update_channel(&mut self, new: &ChannelConfig, shared: &Shared) -> Result<(), AudioError> {
        let id = new.id;
        self.set_source(id, new.source.clone(), shared)?;
        for param in [
            ChannelParam::InputGain(db_to_gain(new.input_gain_db)),
            ChannelParam::Muted(new.muted),
            ChannelParam::Solo(new.solo),
        ] {
            self.send(Command::Channel(id, param))?;
        }
        for side in Side::ALL {
            let muted = new.muted_sides.contains_key(&side);
            self.send(Command::Channel(id, ChannelParam::SideMuted(side, muted)))?;
        }
        for mix in MixId::ALL {
            let send = new.send(mix);
            for param in [
                ChannelParam::Fader(mix, db_to_gain(send.gain_db)),
                ChannelParam::SendMuted(mix, send.muted),
            ] {
                self.send(Command::Channel(id, param))?;
            }
        }
        *self.config_mut(id)? = new.clone();
        Ok(())
    }

    fn set_source(
        &mut self,
        id: ChannelId,
        source: SourceConfig,
        shared: &Shared,
    ) -> Result<(), AudioError> {
        if self.config_mut(id)?.source == source {
            return Ok(());
        }
        if self.holds_microphones && source.is_microphone() {
            self.hold(id, true)?;
        }
        self.send(Command::Channel(id, ChannelParam::Split(source.is_split())))?;
        let rt = initial_source(&source, shared.format.sample_rate);
        self.send(Command::SetSource(id, Box::new(rt)))?;
        self.config_mut(id)?.source = source;
        let generation = self.next_id();
        if let Some(channel) = self.channels.get_mut(&id) {
            channel.generation = generation;
        }
        Ok(())
    }

    /// Keeps a channel out of the microphone mix, or ends that.
    fn hold(&mut self, id: ChannelId, held: bool) -> Result<(), AudioError> {
        let known = self.channels.get(&id).map(|channel| channel.held);
        if known.is_none_or(|known| known == held) {
            return Ok(());
        }
        self.send(Command::Channel(id, ChannelParam::Held(held)))?;
        if let Some(channel) = self.channels.get_mut(&id) {
            channel.held = held;
        }
        Ok(())
    }

    fn select_output(&mut self, mix: MixId, device: &DeviceSelection) -> Result<(), AudioError> {
        if self.config.mix(mix).device != *device {
            self.send(Command::SetOutput(mix, None))?;
            self.mix_generation[mix.index()] = self.next_id();
        }
        Ok(())
    }

    fn generation(&self, endpoint: Endpoint) -> Option<u64> {
        match endpoint {
            Endpoint::Channel(id) => self.channels.get(&id).map(|channel| channel.generation),
            Endpoint::Mix(mix) => Some(self.mix_generation[mix.index()]),
        }
    }
}

/// What feeds a channel until a device is open or a producer has arrived.
fn initial_source(source: &SourceConfig, sample_rate: u32) -> RtSource {
    match source {
        SourceConfig::Tone {
            frequency,
            level_db,
        } => RtSource::Tone(Tone::new(*frequency, db_to_gain(*level_db), sample_rate)),
        SourceConfig::None | SourceConfig::Device { .. } | SourceConfig::Push { .. } => {
            RtSource::Silence
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    let text = payload.downcast_ref::<&str>().copied();
    let text = text.or_else(|| payload.downcast_ref::<String>().map(String::as_str));
    text.unwrap_or("no message").to_owned()
}

/// A device stream somebody asked for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Wanted {
    pub endpoint: Endpoint,
    pub selection: DeviceSelection,
    /// Tells apart requests for the same endpoint.
    pub generation: u64,
}

/// The mixer's half of a new device stream.
#[allow(clippy::large_enum_variant, reason = "moved once per opened stream")]
pub(crate) enum StreamEnd {
    Input(RingReader),
    Output(RingWriter),
}

/// The device thread's view.
impl Shared {
    /// Every device stream that is asked for, and whether it is needed now.
    pub fn wanted(&self) -> Vec<(Wanted, bool)> {
        let control = self.control.lock();
        let channels = control.config.channels.iter().filter_map(|channel| {
            let SourceConfig::Device { device } = &channel.source else {
                return None;
            };
            let needed = control.is_needed(channel);
            Some((Endpoint::Channel(channel.id), device.clone(), needed))
        });
        let captures = control.captures.iter();
        let captures = captures.map(|(id, device)| (Endpoint::Channel(*id), device.clone(), true));
        // An output that is silent costs next to nothing, and its state is worth knowing.
        let mixes = MixId::ALL.map(|mix| {
            let device = control.config.mix(mix).device.clone();
            (Endpoint::Mix(mix), device, true)
        });
        channels
            .chain(captures)
            .chain(mixes)
            .filter(|(_, selection, _)| *selection != DeviceSelection::None)
            .filter_map(|(endpoint, selection, needed)| {
                let wanted = Wanted {
                    endpoint,
                    selection,
                    generation: control.generation(endpoint)?,
                };
                Some((wanted, needed))
            })
            .collect()
    }

    /// Connects an open stream to the mixer, unless the request was changed in the meantime.
    pub fn connect(&self, wanted: &Wanted, end: StreamEnd) -> Result<bool, AudioError> {
        let mut control = self.control.lock();
        if control.generation(wanted.endpoint) != Some(wanted.generation) {
            return Ok(false);
        }
        let (stats, command) = match (wanted.endpoint, end) {
            (Endpoint::Channel(id), StreamEnd::Input(reader)) => (
                reader.stats().clone(),
                Command::SetSource(id, Box::new(RtSource::Ring(reader))),
            ),
            (Endpoint::Mix(mix), StreamEnd::Output(writer)) => (
                writer.stats().clone(),
                Command::SetOutput(mix, Some(Box::new(writer))),
            ),
            _ => return Ok(false),
        };
        control.send(command)?;
        control.endpoints.entry(wanted.endpoint).or_default().stats = Some(stats);
        Ok(true)
    }

    /// Takes a closed stream out of the mixer.
    pub fn disconnect(&self, wanted: &Wanted) {
        let mut control = self.control.lock();
        if let Some(runtime) = control.endpoints.get_mut(&wanted.endpoint) {
            runtime.stats = None;
        }
        // If the request has changed, whoever changed it has disconnected the stream already.
        if control.generation(wanted.endpoint) != Some(wanted.generation) {
            return;
        }
        let command = match wanted.endpoint {
            Endpoint::Channel(id) => Command::SetSource(id, Box::new(RtSource::Silence)),
            Endpoint::Mix(mix) => Command::SetOutput(mix, None),
        };
        // Fails only when there is no mix thread left to tell.
        let _ = control.send(command);
    }

    pub fn set_state(&self, endpoint: Endpoint, state: StreamState) {
        let mut control = self.control.lock();
        if state == StreamState::Idle {
            control.endpoints.remove(&endpoint);
        } else {
            control.endpoints.entry(endpoint).or_default().state = state;
        }
    }

    /// Frees what the mix thread is done with.
    pub fn collect_garbage(&self) {
        let trash = {
            let mut control = self.control.lock();
            control.free_garbage();
            std::mem::take(&mut control.trash)
        };
        for garbage in trash {
            if let Garbage::Panicked(point, _, payload) = &garbage {
                let reason = panic_message(&**payload);
                log::error!("the processor of {point:?} panicked: {reason}");
                self.events.publish(AudioEvent::ProcessorFailed {
                    point: *point,
                    reason,
                });
            }
            // A processor that has panicked once may do so again when it is dropped.
            if catch_unwind(AssertUnwindSafe(|| drop(garbage))).is_err() {
                log::error!("a processor panicked while it was dropped");
            }
        }
    }

    /// Whether the mix thread still takes commands.
    pub fn is_mixing(&self) -> bool {
        !self.control.lock().queues.commands.is_abandoned()
    }

    /// Ends a tap nobody listens to.
    pub fn remove_tap(&self, id: u64) {
        let mut control = self.control.lock();
        let point = control.taps.remove(&id);
        let _ = control.send(Command::RemoveTap(id));
        if let Some(id) = point.and_then(TapPoint::channel) {
            control.end_capture(id);
        }
    }

    /// The clip counters of every meter.
    pub fn clip_counts(&self) -> Vec<(MeterPoint, u64)> {
        let control = self.control.lock();
        let channels = control
            .channels
            .iter()
            .filter(|(id, _)| !control.captures.contains_key(id))
            .map(|(id, channel)| {
                let clipped = channel.meters.iter().map(|meter| meter.load().clipped);
                (MeterPoint::Channel(*id), clipped.sum())
            });
        let mixes = MixId::ALL.map(|mix| {
            let meter = &self.mix_meters[mix.index()];
            (MeterPoint::Mix(mix), meter.load().clipped)
        });
        channels.chain(mixes).collect()
    }
}
