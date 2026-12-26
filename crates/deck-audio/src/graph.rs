//! The mixer as the mix thread runs it.
//!
//! Everything here obeys the real-time rule: no allocation, no locks, no logging, no system calls.
//! Changes arrive as [`Command`]s through a lock-free queue; whatever a command replaces leaves as
//! [`Garbage`] through another one and is freed by a normal thread.
//!
//! Processors are foreign code. One that panics is taken out and reported, and the mix goes on; only
//! the panic itself, which allocates, breaks the rule.

use crate::config::{ChannelId, MAX_CHANNELS, MixId, Side, SoloScope};
use crate::gain::Ramp;
use crate::handle::MeterPoint;
use crate::meter::MeterInput;
use crate::processor::Processor;
use crate::ring::RingWriter;
use crate::source::RtSource;
use crate::tap::{TapPoint, TapWriter};
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// The most taps at a time.
pub(crate) const MAX_TAPS: usize = 64;
/// Commands that can wait for the next block.
pub(crate) const COMMANDS: usize = 2_048;

pub(crate) enum ChannelParam {
    InputGain(f32),
    Muted(bool),
    /// The same for one side of a split channel.
    SideMuted(Side, bool),
    Solo(bool),
    Fader(MixId, f32),
    SendMuted(MixId, bool),
    /// Kept out of the microphone mix, whatever its send says.
    Held(bool),
    /// Whether it has another sound for others than for the user.
    Split(bool),
}

pub(crate) enum Command {
    AddChannel(Box<Channel>),
    RemoveChannel(ChannelId),
    Channel(ChannelId, ChannelParam),
    SetSource(ChannelId, Box<RtSource>),
    SetProcessor(ChannelId, Side, Option<ProcessorSlot>),
    MixFader(MixId, f32),
    MixMuted(MixId, bool),
    SetMixProcessor(MixId, Option<ProcessorSlot>),
    SetOutput(MixId, Option<Box<RingWriter>>),
    SetSoloScope(SoloScope),
    AddTap(Box<TapWriter>),
    RemoveTap(u64),
}

/// What the mix thread is done with. Only ever dropped.
#[allow(dead_code, reason = "the contents are only carried to another thread")]
pub(crate) enum Garbage {
    Channel(Box<Channel>),
    Source(Box<RtSource>),
    Processor(ProcessorSlot),
    /// It panicked, with this payload.
    Panicked(MeterPoint, ProcessorSlot, Box<dyn Any + Send>),
    Output(Box<RingWriter>),
    Tap(Box<TapWriter>),
}

/// A prepared processor and where its delay is published.
pub(crate) struct ProcessorSlot {
    pub processor: Box<dyn Processor>,
    /// In frames.
    pub latency: Arc<AtomicU32>,
    /// What it panicked with. From then on audio passes it by until [`Graph::sweep`] takes it out.
    pub panic: Option<Box<dyn Any + Send>>,
}

impl ProcessorSlot {
    /// Puts `new` in place of `slot` and returns the old one.
    fn replace(slot: &mut Option<Self>, new: Option<Self>) -> Option<Garbage> {
        let old = std::mem::replace(slot, new)?;
        old.latency.store(0, Ordering::Relaxed);
        Some(Garbage::Processor(old))
    }

    /// Runs the processor.
    fn run(slot: &mut Option<Self>, samples: &mut [f32]) -> Ran {
        let Some(slot) = slot else {
            return Ran::default();
        };
        if slot.panic.is_some() {
            return Ran::default();
        }
        let processor = &mut slot.processor;
        // Nothing uses the processor again after a panic, so its state may be broken.
        let result = catch_unwind(AssertUnwindSafe(|| {
            processor.process(samples);
            Ran {
                delay: processor.latency_samples(),
                is_active: processor.is_active(),
            }
        }));
        let ran = match result {
            Ok(ran) => ran,
            Err(payload) => {
                slot.panic = Some(payload);
                slot.latency.store(0, Ordering::Relaxed);
                samples.fill(0.0);
                return Ran::default();
            }
        };
        if !samples.iter().all(|sample| sample.is_finite()) {
            samples.fill(0.0);
        }
        slot.latency
            .store(ran.delay.min(u32::MAX as usize) as u32, Ordering::Relaxed);
        ran
    }
}

/// What a processor said about the block it has just processed.
#[derive(Default)]
struct Ran {
    /// In frames.
    delay: usize,
    /// See [`Processor::is_active`].
    is_active: bool,
}

/// A channel's way into one mix.
struct MixSend {
    fader: f32,
    muted: bool,
    ramp: Ramp,
}

/// What a new channel starts with, gains being linear.
pub(crate) struct ChannelInit {
    pub id: ChannelId,
    pub source: Box<RtSource>,
    pub input_gain: f32,
    pub muted: bool,
    /// One for each [`Side`].
    pub sides_muted: [bool; 2],
    pub solo: bool,
    /// Kept out of the microphone mix from the first block on.
    pub held: bool,
    pub is_split: bool,
    /// Fader and mute per mix.
    pub sends: [(f32, bool); MixId::COUNT],
    /// One for each [`Side`].
    pub meters: [MeterInput; 2],
    pub ramp_frames: u32,
    pub block_samples: usize,
}

/// The sound of a channel for one [`Side`], behind its processor.
struct Lane {
    processor: Option<ProcessorSlot>,
    /// One, or zero while muted.
    gate: Ramp,
    meter: MeterInput,
    block: Vec<f32>,
    /// Delay from capture to `block`, if it holds live audio.
    latency: Option<Duration>,
    /// Whether the processor makes some audio.
    is_active: bool,
    /// Whether this side is muted. Only a split channel asks.
    is_muted: bool,
    /// Whether anything of the source gets as far as the faders.
    audible: bool,
}

impl Lane {
    /// Runs the processor on what is in the block. `source` is the delay of that.
    fn finish(&mut self, channels: usize, sample_rate: u32, source: Option<Duration>) {
        let ran = ProcessorSlot::run(&mut self.processor, &mut self.block);
        self.is_active = ran.is_active;
        self.gate.apply(&mut self.block, channels);
        self.meter.add(&self.block, channels);
        self.latency = source.map(|source| source + frames_to_time(ran.delay, sample_rate));
    }
}

pub(crate) struct Channel {
    id: ChannelId,
    source: Box<RtSource>,
    input_gain: Ramp,
    muted: bool,
    solo: bool,
    /// Kept out of the microphone mix for as long as the user is muted.
    held: bool,
    /// Whether the second lane is in use. Otherwise every mix gets the first one.
    is_split: bool,
    /// In the order of [`Side::ALL`].
    lanes: [Lane; 2],
    sends: [MixSend; MixId::COUNT],
    /// Removed by the user and fading out.
    leaving: bool,
    /// Whether the source had audio for the block, or a processor makes some.
    is_active: bool,
}

impl Channel {
    pub fn new(init: ChannelInit) -> Self {
        let ramp = |value| Ramp::new(value, init.ramp_frames);
        Self {
            id: init.id,
            source: init.source,
            input_gain: ramp(init.input_gain),
            muted: init.muted,
            solo: init.solo,
            held: init.held,
            is_split: init.is_split,
            lanes: {
                let mut sides_muted = init.sides_muted.into_iter();
                init.meters.map(|meter| {
                    let is_muted = sides_muted.next().unwrap_or_default();
                    let is_shut = init.muted || init.is_split && is_muted;
                    Lane {
                        processor: None,
                        gate: ramp(if is_shut { 0.0 } else { 1.0 }),
                        meter,
                        block: vec![0.0; init.block_samples],
                        latency: None,
                        is_active: false,
                        is_muted,
                        audible: false,
                    }
                })
            },
            // The faders fade in from silence, so a channel never starts with a click.
            sends: init.sends.map(|(fader, muted)| MixSend {
                fader,
                muted,
                ramp: ramp(0.0),
            }),
            leaving: false,
            is_active: false,
        }
    }

    fn render(&mut self, channels: usize, sample_rate: u32, now: Duration) {
        // Asked before the gains move, because the block in which one reaches zero is still heard.
        let is_open = !self.leaving && !self.input_gain.is_silent();
        for lane in &mut self.lanes {
            lane.audible = is_open && !lane.gate.is_silent();
        }
        let [first, second] = &mut self.lanes;
        let is_fed = self.source.read(&mut first.block, channels, now);
        self.input_gain.apply(&mut first.block, channels);
        let source = self.source.latency();
        if self.is_split {
            second.block.copy_from_slice(&first.block);
            second.finish(channels, sample_rate, source);
        }
        first.finish(channels, sample_rate, source);
        self.is_active = is_fed || first.is_active || (self.is_split && second.is_active);
    }

    /// Whether nothing passes the mutes any more.
    fn is_shut(&self) -> bool {
        let [first, second] = &self.lanes;
        first.gate.is_silent() && (!self.is_split || second.gate.is_silent())
    }

    /// Opens and shuts the lanes as the mutes say.
    fn update_gates(&mut self) {
        let is_shut = self.muted || self.leaving;
        for lane in &mut self.lanes {
            let is_shut = is_shut || self.is_split && lane.is_muted;
            lane.gate.set(if is_shut { 0.0 } else { 1.0 });
        }
    }

    /// Where the sound for this side is.
    fn lane_of(&self, side: Side) -> usize {
        match side {
            Side::Others if self.is_split => 1,
            Side::User | Side::Others => 0,
        }
    }
}

struct Mix {
    fader: f32,
    muted: bool,
    gain: Ramp,
    processor: Option<ProcessorSlot>,
    output: Option<Box<RingWriter>>,
    meter: MeterInput,
    block: Vec<f32>,
    /// Whether the processor makes sound on its own.
    is_active: bool,
    /// The largest delay of the live channels that can be heard in this block.
    latency: Option<Duration>,
}

fn frames_to_time(frames: usize, sample_rate: u32) -> Duration {
    Duration::from_nanos(frames as u64 * 1_000_000_000 / u64::from(sample_rate.max(1)))
}

/// The queues between the mix thread and everyone else, seen from the mix thread.
pub(crate) struct Queues {
    pub commands: rtrb::Consumer<Command>,
    pub garbage: rtrb::Producer<Garbage>,
}

/// The other ends.
pub(crate) struct ControlQueues {
    pub commands: rtrb::Producer<Command>,
    pub garbage: rtrb::Consumer<Garbage>,
}

pub(crate) fn queues() -> (Queues, ControlQueues) {
    let (command_tx, command_rx) = rtrb::RingBuffer::new(COMMANDS);
    // One command frees at most itself, or a channel and all taps.
    let (garbage_tx, garbage_rx) = rtrb::RingBuffer::new(COMMANDS + MAX_TAPS + 1);
    (
        Queues {
            commands: command_rx,
            garbage: garbage_tx,
        },
        ControlQueues {
            commands: command_tx,
            garbage: garbage_rx,
        },
    )
}

/// The mixer. [`Self::process`] is the real-time function.
pub(crate) struct Graph {
    queues: Queues,
    #[allow(clippy::vec_box, reason = "boxes move in and out without allocating")]
    channels: Vec<Box<Channel>>,
    mixes: [Mix; MixId::COUNT],
    #[allow(clippy::vec_box, reason = "boxes move in and out without allocating")]
    taps: Vec<Box<TapWriter>>,
    solo_scope: SoloScope,
    /// A channel on its way into a mix.
    scratch: Vec<f32>,
    width: usize,
    sample_rate: u32,
}

impl Graph {
    pub fn new(
        queues: Queues,
        meters: [MeterInput; MixId::COUNT],
        sample_rate: u32,
        channels: u16,
        block_frames: usize,
    ) -> Self {
        let width = usize::from(channels);
        let samples = block_frames * width;
        Self {
            queues,
            // Twice the limit, because removed channels stay for the length of a fade.
            channels: Vec::with_capacity(2 * MAX_CHANNELS),
            mixes: meters.map(|meter| Mix {
                fader: 1.0,
                muted: false,
                gain: Ramp::new(1.0, ramp_frames(sample_rate)),
                processor: None,
                output: None,
                meter,
                block: vec![0.0; samples],
                is_active: false,
                latency: None,
            }),
            taps: Vec::with_capacity(MAX_TAPS),
            solo_scope: SoloScope::default(),
            scratch: vec![0.0; samples],
            width,
            sample_rate,
        }
    }

    /// Mixes one block.
    ///
    /// `now` is the current time, which the sources need to judge their buffers; `time` is when
    /// this block is due on the engine's even clock, which the taps stamp.
    pub fn process(&mut self, now: Duration, time: Duration) {
        self.take_commands();

        for mix in &mut self.mixes {
            mix.block.fill(0.0);
            mix.latency = None;
        }
        for channel in &mut self.channels {
            channel.render(self.width, self.sample_rate, now);
            // The taps of a removed channel are gone, and its id may be in use again.
            let taps = if channel.leaving {
                &mut []
            } else {
                &mut self.taps[..]
            };
            for (point, side) in [
                (TapPoint::ChannelPreFader(channel.id), Side::Others),
                (TapPoint::ChannelForUser(channel.id), Side::User),
            ] {
                let lane = &channel.lanes[channel.lane_of(side)];
                let (block, latency) = (&lane.block, lane.latency);
                write_taps(taps, point, block, time, latency, Duration::ZERO);
            }
            for mix in MixId::ALL {
                let lane = &channel.lanes[channel.lane_of(mix.side())];
                let latency = lane.latency;
                let ramp = &mut channel.sends[mix.index()].ramp;
                let point = TapPoint::ChannelPostFader(channel.id, mix);
                if ramp.is_silent() {
                    self.scratch.fill(0.0);
                } else {
                    self.scratch.copy_from_slice(&lane.block);
                    ramp.apply(&mut self.scratch, self.width);
                    let mix = &mut self.mixes[mix.index()];
                    for (sum, sample) in mix.block.iter_mut().zip(&self.scratch) {
                        *sum += sample;
                    }
                    if lane.audible {
                        mix.latency = mix.latency.max(latency);
                    }
                }
                write_taps(taps, point, &self.scratch, time, latency, Duration::ZERO);
            }
        }

        for id in MixId::ALL {
            let mix = &mut self.mixes[id.index()];
            let ran = ProcessorSlot::run(&mut mix.processor, &mut mix.block);
            mix.is_active = ran.is_active;
            mix.gain.apply(&mut mix.block, self.width);
            mix.meter.add(&mix.block, self.width);
            // The meter has seen how far beyond full scale it was; devices must not.
            for sample in &mut mix.block {
                *sample = if sample.is_nan() {
                    0.0
                } else {
                    sample.clamp(-1.0, 1.0)
                };
            }
            let delay = frames_to_time(ran.delay, self.sample_rate);
            let point = TapPoint::Mix(id);
            write_taps(&mut self.taps, point, &mix.block, time, mix.latency, delay);
            if let Some(output) = &mut mix.output {
                output.write_or_wake(&mix.block, now);
            }
        }
        self.sweep();
    }

    /// Whether the last block made no difference to anyone: no source had audio, no processor makes
    /// any, nobody records, and every output is absent or asleep.
    pub fn is_at_rest(&self) -> bool {
        let has_reader = |mix: &Mix| {
            let output = mix.output.as_ref();
            output.is_some_and(|output| !output.stats().is_asleep())
        };
        self.taps.is_empty()
            && !self.channels.iter().any(|channel| channel.is_active)
            && !(self.mixes.iter()).any(|mix| mix.is_active || has_reader(mix))
    }

    /// Lets go of removed channels that have faded out, and of processors that panicked.
    fn sweep(&mut self) {
        let channels = self.channels.iter_mut().flat_map(|channel| {
            let point = MeterPoint::Channel(channel.id);
            let lanes = channel.lanes.iter_mut();
            lanes.map(move |lane| (point, &mut lane.processor))
        });
        let mixes = MixId::ALL.into_iter().zip(&mut self.mixes);
        let mixes = mixes.map(|(id, mix)| (MeterPoint::Mix(id), &mut mix.processor));
        for (point, slot) in channels.chain(mixes) {
            if self.queues.garbage.slots() > 0
                && let Some(mut broken) = slot.take_if(|slot| slot.panic.is_some())
                && let Some(payload) = broken.panic.take()
                && let Err(rtrb::PushError::Full(garbage)) = self
                    .queues
                    .garbage
                    .push(Garbage::Panicked(point, broken, payload))
            {
                // Cannot happen after the check above, see `discard`.
                std::mem::forget(garbage);
            }
        }
        while self.queues.garbage.slots() > 0
            && let Some(at) = self
                .channels
                .iter()
                .position(|channel| channel.leaving && channel.is_shut())
        {
            let channel = self.channels.swap_remove(at);
            self.discard(Garbage::Channel(channel));
        }
    }

    /// The block [`Self::process`] made last.
    pub fn mix(&self, mix: MixId) -> &[f32] {
        &self.mixes[mix.index()].block
    }

    fn take_commands(&mut self) {
        let mut changed = false;
        // With a full garbage queue commands wait, since there would be nowhere to put what they
        // replace.
        while self.queues.garbage.slots() > MAX_TAPS + 1
            && let Ok(command) = self.queues.commands.pop()
        {
            if let Some(garbage) = self.apply(command) {
                self.discard(garbage);
            }
            changed = true;
        }
        if changed {
            self.update_gains();
        }
    }

    fn discard(&mut self, garbage: Garbage) {
        // Room was checked before the command was taken. Should that ever be wrong, leaking is
        // better than freeing memory here.
        if let Err(rtrb::PushError::Full(garbage)) = self.queues.garbage.push(garbage) {
            std::mem::forget(garbage);
        }
    }

    fn channel(&mut self, id: ChannelId) -> Option<&mut Channel> {
        self.channels
            .iter_mut()
            .find(|channel| channel.id == id && !channel.leaving)
            .map(|channel| &mut **channel)
    }

    /// Carries out a command and returns what it left over.
    fn apply(&mut self, command: Command) -> Option<Garbage> {
        match command {
            Command::AddChannel(channel) => {
                if self.channels.len() < self.channels.capacity() {
                    self.channels.push(channel);
                    return None;
                }
                // Only reachable by replacing all channels twice within a fade.
                match self.channels.iter().position(|channel| channel.leaving) {
                    Some(at) => Some(Garbage::Channel(std::mem::replace(
                        &mut self.channels[at],
                        channel,
                    ))),
                    None => Some(Garbage::Channel(channel)),
                }
            }
            Command::RemoveChannel(id) => {
                while let Some(at) = self
                    .taps
                    .iter()
                    .position(|tap| tap.point.channel() == Some(id))
                {
                    let tap = self.taps.swap_remove(at);
                    self.discard(Garbage::Tap(tap));
                }
                let channel = self.channel(id)?;
                channel.leaving = true;
                channel.solo = false;
                channel.update_gates();
                None
            }
            Command::Channel(id, param) => {
                let channel = self.channel(id)?;
                match param {
                    ChannelParam::InputGain(gain) => channel.input_gain.set(gain),
                    ChannelParam::Muted(muted) => {
                        channel.muted = muted;
                        channel.update_gates();
                    }
                    ChannelParam::SideMuted(side, muted) => {
                        channel.lanes[side as usize].is_muted = muted;
                        channel.update_gates();
                    }
                    ChannelParam::Solo(solo) => channel.solo = solo,
                    ChannelParam::Held(held) => channel.held = held,
                    ChannelParam::Split(is_split) => {
                        channel.is_split = is_split;
                        channel.update_gates();
                    }
                    ChannelParam::Fader(mix, gain) => channel.sends[mix.index()].fader = gain,
                    ChannelParam::SendMuted(mix, muted) => {
                        channel.sends[mix.index()].muted = muted;
                    }
                }
                None
            }
            Command::SetSource(id, source) => Some(Garbage::Source(match self.channel(id) {
                Some(channel) => std::mem::replace(&mut channel.source, source),
                None => source,
            })),
            Command::SetProcessor(id, side, processor) => match self.channel(id) {
                Some(channel) => {
                    ProcessorSlot::replace(&mut channel.lanes[side as usize].processor, processor)
                }
                None => processor.map(Garbage::Processor),
            },
            Command::MixFader(mix, gain) => {
                self.mixes[mix.index()].fader = gain;
                None
            }
            Command::MixMuted(mix, muted) => {
                self.mixes[mix.index()].muted = muted;
                None
            }
            Command::SetMixProcessor(mix, processor) => {
                ProcessorSlot::replace(&mut self.mixes[mix.index()].processor, processor)
            }
            Command::SetOutput(mix, output) => {
                std::mem::replace(&mut self.mixes[mix.index()].output, output).map(Garbage::Output)
            }
            Command::SetSoloScope(scope) => {
                self.solo_scope = scope;
                None
            }
            Command::AddTap(tap) => {
                let orphan = tap
                    .point
                    .channel()
                    .is_some_and(|id| self.channel(id).is_none());
                if orphan || self.taps.len() == self.taps.capacity() {
                    return Some(Garbage::Tap(tap));
                }
                self.taps.push(tap);
                None
            }
            Command::RemoveTap(id) => {
                let at = self.taps.iter().position(|tap| tap.id == id)?;
                Some(Garbage::Tap(self.taps.swap_remove(at)))
            }
        }
    }

    /// Works out every send from its fader, its mute, the solo buttons and the mute of the user.
    fn update_gains(&mut self) {
        let any_solo = self.channels.iter().any(|channel| channel.solo);
        for channel in &mut self.channels {
            if channel.leaving {
                continue;
            }
            for mix in MixId::ALL {
                let shut_out = any_solo && !channel.solo && self.solo_scope.includes(mix);
                let held = channel.held && mix == MixId::Microphone;
                let send = &mut channel.sends[mix.index()];
                let open = !send.muted && !shut_out && !held;
                send.ramp.set(if open { send.fader } else { 0.0 });
            }
        }
        for mix in &mut self.mixes {
            mix.gain.set(if mix.muted { 0.0 } else { mix.fader });
        }
    }
}

/// Gain changes take 10 ms.
pub(crate) fn ramp_frames(sample_rate: u32) -> u32 {
    sample_rate / 100
}

fn write_taps(
    taps: &mut [Box<TapWriter>],
    point: TapPoint,
    block: &[f32],
    time: Duration,
    source: Option<Duration>,
    processing: Duration,
) {
    for tap in taps.iter_mut().filter(|tap| tap.point == point) {
        tap.write(block, time, source, processing);
    }
}
