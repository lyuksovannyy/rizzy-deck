//! The effect chain: a [`Chain`] in the audio callback and a [`ChainHandle`] that edits it.
//!
//! The two halves talk through two wait-free single-producer queues. Edits travel to the audio
//! thread as ready-made objects: the handle builds and prepares every effect before it sends it.
//! What the chain no longer needs travels back, so memory is freed on the handle's side too.
//! [`Chain::process`] therefore never allocates, frees, locks or logs.
//!
//! No edit clicks:
//!
//! - Adding, removing and bypassing an effect crossfades between its input and output.
//! - Moving an effect fades the output out, changes the order in silence and fades it in again.
//!   Nobody hears the chain without the moved effect. That takes about 40 ms plus the latency of
//!   the chain. The moved effect and those it passes start afresh, so their echoes end.
//! - A parameter change glides inside the effect. A change that needs new buffers or another signal
//!   path sends a second instance, and the two run side by side during a crossfade. While that
//!   lasts, further changes of this kind to the same effect replace each other; only the newest
//!   follows. No other edit waits for them.
//! - Replacing the whole chain (a preset change) runs the old and the new chain side by side.
//!
//! An effect first runs silently until its delay has filled and its level detector has settled, so
//! a fade never leads into a gap or a burst. If an effect ever produces NaN or infinity it is reset
//! and the block is muted there, so one bad value cannot poison the rest of the chain.

use crate::config::EffectConfig;
use crate::effect::{Effect, Telemetry};
use crate::meter::{AtomicF32, LevelMeter, MeterReader, level_meter};
use crate::presets::ChainPreset;
use crate::spectrum::{SpectrumAnalyzer, SpectrumConfig, SpectrumTap, spectrum};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Most effects one chain can hold.
pub const MAX_EFFECTS: usize = 32;
/// Room for effects that are still fading out next to the live ones.
const RACK_CAPACITY: usize = 2 * MAX_EFFECTS;
/// Length of every crossfade.
const FADE_MS: f32 = 20.0;
const QUEUE: usize = 256;

/// The stream format a chain runs at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessSpec {
    /// Frames per second.
    pub sample_rate: u32,
    /// Interleaved channels.
    pub channels: usize,
    /// Frames the effects process at once. Longer blocks are fine; the chain splits them.
    pub max_block: usize,
}

impl Default for ProcessSpec {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            max_block: 480,
        }
    }
}

/// Identifies an effect in a chain, across moves and parameter changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u64);

/// One effect with its on/off state, as saved in presets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChainSlot {
    /// The effect and its settings.
    pub effect: EffectConfig,
    /// Whether the effect is switched off.
    #[serde(default)]
    pub bypassed: bool,
}

impl<T: Into<EffectConfig>> From<T> for ChainSlot {
    fn from(effect: T) -> Self {
        Self {
            effect: effect.into(),
            bypassed: false,
        }
    }
}

/// Why an edit was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChainError {
    /// The effect is not in the chain (any more).
    #[error("this effect is no longer in the chain")]
    UnknownNode,
    /// The effect has no parameter of this name.
    #[error("the effect has no parameter called {0}")]
    UnknownParameter(String),
    /// The chain already holds [`MAX_EFFECTS`].
    #[error("a chain can hold at most {MAX_EFFECTS} effects")]
    Full,
    /// A new order must contain every effect exactly once.
    #[error("the new order does not contain every effect exactly once")]
    BadOrder,
}

/// A gain between 0 and 1 that moves in a straight line, after an optional wait.
#[derive(Clone, Copy, Debug)]
struct Fade {
    value: f32,
    target: f32,
    step: f32,
    wait: usize,
}

impl Fade {
    fn new(value: f32, sample_rate: u32) -> Self {
        Self {
            value,
            target: value,
            step: 1000.0 / (FADE_MS * sample_rate as f32),
            wait: 0,
        }
    }

    fn to(&mut self, target: f32, wait: usize) {
        self.target = target;
        self.wait = wait;
    }

    fn settled(&self) -> bool {
        self.value == self.target
    }

    /// Off, and staying off.
    fn idle(&self) -> bool {
        self.settled() && self.value == 0.0
    }

    fn snap(&mut self) {
        self.value = self.target;
        self.wait = 0;
    }

    #[inline]
    fn next(&mut self) -> f32 {
        if self.wait > 0 {
            self.wait -= 1;
        } else {
            self.value += (self.target - self.value).clamp(-self.step, self.step);
        }
        self.value
    }
}

/// `block = other + (block - other) * fade`, frame by frame.
fn crossfade(block: &mut [f32], other: &[f32], fade: &mut Fade, channels: usize) {
    for (frame, from) in block
        .chunks_exact_mut(channels)
        .zip(other.chunks_exact(channels))
    {
        let t = fade.next();
        for (x, o) in frame.iter_mut().zip(from) {
            *x = o + (*x - o) * t;
        }
    }
}

#[derive(Debug, Default)]
struct NodeShared {
    reduction: AtomicF32,
    bands: [AtomicF32; 4],
    gain: AtomicF32,
    voice: AtomicF32,
}

impl NodeShared {
    fn store(&self, t: &Telemetry) {
        self.reduction.set(t.gain_reduction_db);
        for (cell, v) in self.bands.iter().zip(t.band_reduction_db) {
            cell.set(v);
        }
        self.gain.set(t.gain_db);
        self.voice.set(t.voice_probability);
    }

    fn load(&self) -> Telemetry {
        Telemetry {
            gain_reduction_db: self.reduction.get(),
            band_reduction_db: std::array::from_fn(|i| self.bands[i].get()),
            gain_db: self.gain.get(),
            voice_probability: self.voice.get(),
        }
    }
}

#[derive(Debug, Default)]
struct ChainShared {
    latency: AtomicUsize,
}

/// Work memory for crossfades.
struct Scratch {
    dry: Vec<f32>,
    previous: Vec<f32>,
}

struct Node {
    id: NodeId,
    effect: Box<dyn Effect>,
    /// The instance `effect` replaces, while both run.
    previous: Option<Box<dyn Effect>>,
    /// The instance that replaces `effect` as soon as `previous` is gone.
    next: Option<Box<dyn Effect>>,
    swap: Fade,
    mix: Fade,
    bypassed: bool,
    /// Fading out to be removed.
    dying: bool,
    shared: Arc<NodeShared>,
}

impl Node {
    fn on(&self) -> bool {
        !(self.bypassed || self.dying)
    }

    /// Starts the fade that fits the current flags.
    fn retarget(&mut self) {
        if !self.on() {
            self.mix.to(0.0, 0);
        } else if self.mix.idle() {
            self.effect.reset();
            self.mix.to(1.0, run_up(&*self.effect));
        } else {
            self.mix.to(1.0, 0);
        }
    }

    /// Starts the crossfade to a new instance. Returns the old one if nobody hears it.
    fn swap_in(&mut self, effect: Box<dyn Effect>) -> Option<Box<dyn Effect>> {
        let old = std::mem::replace(&mut self.effect, effect);
        if self.mix.idle() {
            return Some(old);
        }
        self.previous = Some(old);
        self.swap.value = 0.0;
        self.swap.to(1.0, run_up(&*self.effect));
        None
    }

    fn process(&mut self, block: &mut [f32], channels: usize, scratch: &mut Scratch) {
        if self.mix.idle() {
            self.swap.snap();
            self.shared.store(&Telemetry::default());
            return;
        }
        let blending = !(self.mix.settled() && self.mix.value == 1.0);
        let dry = &mut scratch.dry[..block.len()];
        if blending {
            dry.copy_from_slice(block);
        }
        let previous = &mut scratch.previous[..block.len()];
        if let Some(old) = &mut self.previous {
            previous.copy_from_slice(block);
            old.process(previous);
            silence_invalid(previous);
        }
        self.effect.process(block);
        if silence_invalid(block) {
            self.effect.reset();
        }
        if self.previous.is_some() {
            crossfade(block, previous, &mut self.swap, channels);
        }
        if blending {
            crossfade(block, dry, &mut self.mix, channels);
        }
        self.shared.store(&self.effect.telemetry());
    }
}

/// Frames an effect that starts afresh has to run before it may be heard.
fn run_up(effect: &dyn Effect) -> usize {
    effect.latency_samples() + effect.settling_samples()
}

/// Replaces NaN and infinities by silence. Returns whether there were any.
fn silence_invalid(block: &mut [f32]) -> bool {
    if block.iter().all(|x| x.is_finite()) {
        return false;
    }
    block.fill(0.0);
    true
}

/// The effects in processing order.
struct Rack {
    #[allow(
        clippy::vec_box,
        reason = "nodes arrive and leave in their box, which must not be freed on the audio thread"
    )]
    nodes: Vec<Box<Node>>,
    /// Volume of the output; goes to zero while effects move.
    duck: Fade,
}

impl Rack {
    fn find(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes
            .iter_mut()
            .find(|n| n.id == id)
            .map(|node| &mut **node)
    }

    fn latency(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| n.on())
            .map(|n| n.effect.latency_samples())
            .sum()
    }

    /// Frames the whole chain has to run after a fresh start before it may be heard.
    fn run_up(&self) -> usize {
        let on = self.nodes.iter().filter(|n| n.on());
        let settling = on.map(|n| n.effect.settling_samples()).max();
        self.latency() + settling.unwrap_or(0)
    }

    fn process(&mut self, block: &mut [f32], channels: usize, scratch: &mut Scratch) {
        for node in &mut self.nodes {
            node.process(block, channels, scratch);
        }
        if !(self.duck.settled() && self.duck.value == 1.0) {
            for frame in block.chunks_exact_mut(channels) {
                let gain = self.duck.next();
                frame.iter_mut().for_each(|x| *x *= gain);
            }
        }
    }

    /// Finishes every fade at once, while the output is not heard.
    fn snap(&mut self) {
        for node in &mut self.nodes {
            node.mix.snap();
            node.swap.snap();
        }
        self.duck.snap();
    }

    /// Puts the nodes in a new order, while the output is silent.
    ///
    /// Every effect whose input changes starts afresh. Otherwise a delay that comes out from
    /// between a boost and a limiter would play its boosted echoes without the limiter.
    fn reorder(&mut self, order: &[NodeId]) {
        let mut changed = self.nodes.iter().zip(order).map(|(n, id)| n.id != *id);
        let first = changed.clone().position(|c| c);
        let last = changed.rposition(|c| c);
        self.nodes
            .sort_unstable_by_key(|n| order.iter().position(|o| *o == n.id));
        if let (Some(first), Some(last)) = (first, last) {
            for node in &mut self.nodes[first..=last] {
                node.mix.snap();
                node.swap.snap();
                if !node.mix.idle() {
                    node.effect.reset();
                }
            }
        }
        // What was in flight in the old order has left the chain after its latency.
        self.duck.to(1.0, self.run_up());
    }
}

enum Command {
    /// Inserts before the given node, or at the end.
    Insert {
        before: Option<NodeId>,
        node: Box<Node>,
    },
    Remove(NodeId),
    Bypass(NodeId, bool),
    Update(NodeId, Box<EffectConfig>),
    Rebuild(NodeId, Box<dyn Effect>),
    Reorder(Box<[NodeId]>),
    ReplaceAll(Box<Rack>),
    Enable(bool),
}

/// Things the audio thread is done with. They are only sent back to be dropped.
#[allow(dead_code, reason = "the content only exists to be dropped")]
enum Garbage {
    Node(Box<Node>),
    Effect(Box<dyn Effect>),
    Config(Box<EffectConfig>),
    Order(Box<[NodeId]>),
    Rack(Box<Rack>),
}

/// The audio side of an effect chain. Owned by the audio callback.
///
/// Dropping it frees all effects, so hand it to another thread for that when the stream stays open.
pub struct Chain {
    spec: ProcessSpec,
    rack: Box<Rack>,
    /// The chain that `rack` replaces, while both run.
    outgoing: Option<Box<Rack>>,
    rack_fade: Fade,
    enabled: Fade,
    /// The last block went through [`Chain::rest`].
    resting: bool,
    reorder: Option<Box<[NodeId]>>,
    /// A command that has to wait for a running transition.
    stalled: Option<Command>,
    commands: rtrb::Consumer<Command>,
    garbage: rtrb::Producer<Garbage>,
    scratch: Scratch,
    outgoing_block: Vec<f32>,
    bypass_block: Vec<f32>,
    input_meter: LevelMeter,
    output_meter: LevelMeter,
    tap: SpectrumTap,
    shared: Arc<ChainShared>,
}

impl Chain {
    /// Creates an empty chain and its handle.
    pub fn new(spec: ProcessSpec) -> (Self, ChainHandle) {
        let spec = ProcessSpec {
            sample_rate: spec.sample_rate.max(1),
            channels: spec.channels.max(1),
            max_block: spec.max_block.max(1),
        };
        let shared = Arc::new(ChainShared::default());
        let (commands, command_rx) = rtrb::RingBuffer::new(QUEUE);
        let (garbage_tx, garbage) = rtrb::RingBuffer::new(QUEUE);
        let (input_meter, input) = level_meter(spec.sample_rate, spec.channels, false);
        let (output_meter, output) = level_meter(spec.sample_rate, spec.channels, true);
        let (tap, mut analyzer) =
            spectrum(spec.sample_rate, spec.channels, SpectrumConfig::default());
        analyzer.set_active(false);
        let buffer = || vec![0.0; spec.max_block * spec.channels];
        let chain = Self {
            spec,
            rack: Box::new(Rack {
                nodes: Vec::with_capacity(RACK_CAPACITY),
                duck: Fade::new(1.0, spec.sample_rate),
            }),
            outgoing: None,
            rack_fade: Fade::new(1.0, spec.sample_rate),
            enabled: Fade::new(1.0, spec.sample_rate),
            resting: false,
            reorder: None,
            stalled: None,
            commands: command_rx,
            garbage: garbage_tx,
            scratch: Scratch {
                dry: buffer(),
                previous: buffer(),
            },
            outgoing_block: buffer(),
            bypass_block: buffer(),
            input_meter,
            output_meter,
            tap,
            shared: Arc::clone(&shared),
        };
        let handle = ChainHandle {
            spec,
            nodes: Vec::new(),
            next_id: 1,
            enabled: true,
            commands,
            garbage,
            pending: VecDeque::new(),
            shared,
            input,
            output,
            analyzer: Some(analyzer),
        };
        (chain, handle)
    }

    /// The format this chain was made for.
    pub fn spec(&self) -> ProcessSpec {
        self.spec
    }

    /// Delay of all active effects together, in frames.
    pub fn latency_samples(&self) -> usize {
        if self.enabled.target == 0.0 {
            0
        } else {
            self.rack.latency()
        }
    }

    /// Applies waiting edits and processes interleaved frames in place. Real-time safe.
    ///
    /// Samples after the last complete frame stay unchanged.
    pub fn process(&mut self, interleaved: &mut [f32]) {
        self.take_commands();
        self.resting = false;
        let channels = self.spec.channels;
        let whole = interleaved.len() / channels * channels;
        for block in interleaved[..whole].chunks_mut(self.spec.max_block * channels) {
            self.process_block(block);
            self.finish_transitions();
        }
        self.shared.latency.store(self.latency_samples(), Relaxed);
    }

    /// In place of [`Self::process`] while the chain should not be heard: makes the frames silent without
    /// running an effect. Edits are applied all the same, and their crossfades end at once. The effects
    /// start afresh with the next call of [`Self::process`]. Real-time safe.
    ///
    /// It cuts off what still sounds, so fade that out first.
    pub fn rest(&mut self, interleaved: &mut [f32]) {
        self.take_commands();
        if !self.resting {
            self.resting = true;
            for node in &mut self.rack.nodes {
                node.effect.reset();
            }
        }
        interleaved.fill(0.0);
        let channels = self.spec.channels;
        let whole = interleaved.len() / channels * channels;
        for block in interleaved[..whole].chunks_mut(self.spec.max_block * channels) {
            self.input_meter.process(block);
            self.enabled.snap();
            self.end_unheard();
            self.output_meter.process(block);
            self.tap.process(block);
            self.finish_transitions();
        }
        self.shared.latency.store(self.latency_samples(), Relaxed);
    }

    /// Ends the transitions at once while nothing of them is audible, so that edits do not pile up.
    fn end_unheard(&mut self) {
        self.rack.snap();
        self.rack_fade.snap();
        for node in &self.rack.nodes {
            node.shared.store(&Telemetry::default());
        }
    }

    fn process_block(&mut self, block: &mut [f32]) {
        let channels = self.spec.channels;
        for x in block.iter_mut() {
            if !x.is_finite() {
                *x = 0.0;
            }
        }
        self.input_meter.process(block);
        if self.enabled.idle() {
            self.end_unheard();
        } else {
            let fading = !(self.enabled.settled() && self.enabled.value == 1.0);
            let dry = &mut self.bypass_block[..block.len()];
            if fading {
                dry.copy_from_slice(block);
            }
            let old = &mut self.outgoing_block[..block.len()];
            if let Some(rack) = &mut self.outgoing {
                old.copy_from_slice(block);
                rack.process(old, channels, &mut self.scratch);
            }
            self.rack.process(block, channels, &mut self.scratch);
            if self.outgoing.is_some() {
                crossfade(block, old, &mut self.rack_fade, channels);
            }
            if fading {
                crossfade(block, dry, &mut self.enabled, channels);
            }
        }
        self.output_meter.process(block);
        self.tap.process(block);
    }

    fn take_commands(&mut self) {
        // Every command leaves at most one piece of garbage right away. Without room for it the
        // commands wait until the handle has cleaned up.
        while self.garbage.slots() >= 2 {
            let Some(command) = self.stalled.take().or_else(|| self.commands.pop().ok()) else {
                return;
            };
            // Someone who flips through presets only wants to hear the last one.
            let superseded = matches!(self.commands.peek(), Ok(Command::ReplaceAll(_)));
            let command = match command {
                Command::ReplaceAll(rack) if superseded => {
                    self.discard(Garbage::Rack(rack));
                    continue;
                }
                command => command,
            };
            if let Err(command) = self.apply(command) {
                self.stalled = Some(command);
                return;
            }
        }
    }

    /// Sends something back to be dropped. Callers make sure that there is room.
    fn discard(&mut self, garbage: Garbage) {
        if let Err(rtrb::PushError::Full(garbage)) = self.garbage.push(garbage) {
            // Unreachable. Leaking is still better than freeing memory here.
            std::mem::forget(garbage);
        }
    }

    fn apply(&mut self, command: Command) -> Result<(), Command> {
        match command {
            Command::Insert { before, mut node } => {
                if self.reorder.is_some() || self.rack.nodes.len() == self.rack.nodes.capacity() {
                    return Err(Command::Insert { before, node });
                }
                node.retarget();
                let nodes = &mut self.rack.nodes;
                let at = before
                    .and_then(|id| nodes.iter().position(|n| n.id == id))
                    .unwrap_or(nodes.len());
                nodes.insert(at, node);
            }
            Command::Remove(id) => {
                if let Some(node) = self.rack.find(id) {
                    node.dying = true;
                    node.retarget();
                }
            }
            Command::Bypass(id, bypassed) => {
                if let Some(node) = self.rack.find(id) {
                    node.bypassed = bypassed;
                    node.retarget();
                }
            }
            Command::Update(id, config) => {
                if let Some(node) = self.rack.find(id) {
                    node.effect.update(&config);
                    if let Some(next) = &mut node.next {
                        next.update(&config);
                    }
                }
                self.discard(Garbage::Config(config));
            }
            Command::Rebuild(id, effect) => {
                let old = match self.rack.find(id) {
                    None => Some(effect),
                    // Waiting here instead of in the queue keeps the way free for other edits,
                    // and the newest instance is the only one worth hearing.
                    Some(node) if node.previous.is_some() => node.next.replace(effect),
                    Some(node) => node.swap_in(effect),
                };
                if let Some(old) = old {
                    self.discard(Garbage::Effect(old));
                }
            }
            Command::Reorder(order) => {
                if self.reorder.is_some() || self.rack.nodes.iter().any(|n| n.dying) {
                    return Err(Command::Reorder(order));
                }
                // The order changes once nobody hears it, in `finish_transitions`.
                self.rack.duck.to(0.0, 0);
                self.reorder = Some(order);
            }
            Command::ReplaceAll(rack) => {
                if self.outgoing.is_some() || self.reorder.is_some() {
                    return Err(Command::ReplaceAll(rack));
                }
                let run_up = rack.run_up();
                self.outgoing = Some(std::mem::replace(&mut self.rack, rack));
                self.rack_fade.value = 0.0;
                self.rack_fade.to(1.0, run_up);
            }
            Command::Enable(on) => {
                if on && self.enabled.idle() {
                    for node in &mut self.rack.nodes {
                        node.effect.reset();
                    }
                    self.enabled.to(1.0, self.rack.run_up());
                } else {
                    self.enabled.to(f32::from(u8::from(on)), 0);
                }
            }
        }
        Ok(())
    }

    /// Cleans up after fades that have ended.
    fn finish_transitions(&mut self) {
        if self.outgoing.is_some()
            && self.rack_fade.settled()
            && self.garbage.slots() > 0
            && let Some(rack) = self.outgoing.take()
        {
            self.discard(Garbage::Rack(rack));
        }
        let mut i = 0;
        while i < self.rack.nodes.len() && self.garbage.slots() >= 2 {
            let node = &mut self.rack.nodes[i];
            if node.dying && node.mix.idle() {
                let node = self.rack.nodes.remove(i);
                self.discard(Garbage::Node(node));
                continue;
            }
            if node.swap.settled()
                && let Some(old) = node.previous.take()
            {
                let next = node.next.take();
                let unheard = next.and_then(|next| node.swap_in(next));
                self.discard(Garbage::Effect(old));
                if let Some(unheard) = unheard {
                    self.discard(Garbage::Effect(unheard));
                }
            }
            i += 1;
        }
        if self.rack.duck.idle()
            && self.garbage.slots() > 0
            && let Some(order) = self.reorder.take()
        {
            self.rack.reorder(&order);
            self.discard(Garbage::Order(order));
        }
    }
}

impl std::fmt::Debug for Chain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chain")
            .field("spec", &self.spec)
            .field("effects", &self.rack.nodes.len())
            .finish_non_exhaustive()
    }
}

/// One effect as the handle sees it.
#[derive(Clone, Debug)]
pub struct NodeInfo {
    /// Its identity.
    pub id: NodeId,
    /// Its settings.
    pub config: EffectConfig,
    /// Whether it is switched off.
    pub bypassed: bool,
    shared: Arc<NodeShared>,
}

impl NodeInfo {
    /// The same effect in another chain, with readings of its own.
    fn apart(&self) -> Self {
        Self {
            shared: Arc::default(),
            ..self.clone()
        }
    }
}

/// The editing side of an effect chain, for the UI or control thread.
///
/// Edits take effect with the next block the chain processes. If the chain does not run, edits wait
/// here in order and later changes to the same effect replace earlier ones. Call
/// [`maintain`](Self::maintain) now and then (a few times per second is plenty) to deliver waiting
/// edits and to free effects the chain has let go; every edit does that too.
pub struct ChainHandle {
    spec: ProcessSpec,
    nodes: Vec<NodeInfo>,
    next_id: u64,
    enabled: bool,
    commands: rtrb::Producer<Command>,
    garbage: rtrb::Consumer<Garbage>,
    pending: VecDeque<Command>,
    shared: Arc<ChainShared>,
    input: MeterReader,
    output: MeterReader,
    analyzer: Option<SpectrumAnalyzer>,
}

impl ChainHandle {
    /// The effects in order.
    pub fn nodes(&self) -> &[NodeInfo] {
        &self.nodes
    }

    /// The format the chain runs at.
    pub fn spec(&self) -> ProcessSpec {
        self.spec
    }

    fn position(&self, id: NodeId) -> Result<usize, ChainError> {
        self.nodes
            .iter()
            .position(|n| n.id == id)
            .ok_or(ChainError::UnknownNode)
    }

    fn build_effect(&self, config: &EffectConfig) -> Box<dyn Effect> {
        let mut effect = config.build();
        effect.prepare(
            self.spec.sample_rate,
            self.spec.channels,
            self.spec.max_block,
        );
        effect
    }

    /// Builds the audio side of an effect. `running` nodes start at full mix, for chains that fade
    /// in as a whole.
    fn build_node(&self, info: &NodeInfo, running: bool) -> Box<Node> {
        let start = if running && !info.bypassed { 1.0 } else { 0.0 };
        Box::new(Node {
            id: info.id,
            effect: self.build_effect(&info.config),
            previous: None,
            next: None,
            swap: Fade::new(1.0, self.spec.sample_rate),
            mix: Fade::new(start, self.spec.sample_rate),
            bypassed: info.bypassed,
            dying: false,
            shared: Arc::clone(&info.shared),
        })
    }

    fn new_info(&mut self, slot: ChainSlot) -> NodeInfo {
        let id = NodeId(self.next_id);
        self.next_id += 1;
        NodeInfo {
            id,
            config: slot.effect.clamped(),
            bypassed: slot.bypassed,
            shared: Arc::default(),
        }
    }

    /// Adds an effect at the end.
    pub fn add(&mut self, slot: impl Into<ChainSlot>) -> Result<NodeId, ChainError> {
        self.insert(self.nodes.len(), slot)
    }

    /// Adds an effect at a position; past the end means at the end.
    pub fn insert(
        &mut self,
        index: usize,
        slot: impl Into<ChainSlot>,
    ) -> Result<NodeId, ChainError> {
        if self.nodes.len() >= MAX_EFFECTS {
            return Err(ChainError::Full);
        }
        let info = self.new_info(slot.into());
        let id = info.id;
        let node = self.build_node(&info, false);
        let before = self.nodes.get(index).map(|n| n.id);
        self.nodes.insert(index.min(self.nodes.len()), info);
        self.send(Command::Insert { before, node });
        Ok(id)
    }

    /// Removes an effect.
    pub fn remove(&mut self, id: NodeId) -> Result<(), ChainError> {
        let at = self.position(id)?;
        self.nodes.remove(at);
        self.pending.retain(
            |c| !matches!(c, Command::Update(i, _) | Command::Rebuild(i, _) | Command::Bypass(i, _) if *i == id),
        );
        self.send(Command::Remove(id));
        Ok(())
    }

    /// Moves an effect to a position among the others.
    pub fn move_to(&mut self, id: NodeId, index: usize) -> Result<(), ChainError> {
        let at = self.position(id)?;
        let mut order: Vec<NodeId> = self.nodes.iter().map(|n| n.id).collect();
        order.remove(at);
        order.insert(index.min(order.len()), id);
        self.reorder(&order)
    }

    /// Puts all effects in a new order, which must contain each of them once.
    pub fn reorder(&mut self, order: &[NodeId]) -> Result<(), ChainError> {
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for id in order {
            let node = self.nodes.iter().find(|n| n.id == *id);
            nodes.push(node.ok_or(ChainError::BadOrder)?.clone());
        }
        let mut unique = order.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if unique.len() != self.nodes.len() || order.len() != self.nodes.len() {
            return Err(ChainError::BadOrder);
        }
        if self.nodes.iter().map(|n| n.id).eq(order.iter().copied()) {
            return Ok(());
        }
        self.nodes = nodes;
        self.send(Command::Reorder(order.into()));
        Ok(())
    }

    /// Switches one effect off or on. A bypassed effect uses no CPU and adds no latency.
    pub fn set_bypassed(&mut self, id: NodeId, bypassed: bool) -> Result<(), ChainError> {
        let at = self.position(id)?;
        if self.nodes[at].bypassed != bypassed {
            self.nodes[at].bypassed = bypassed;
            self.send(Command::Bypass(id, bypassed));
        }
        Ok(())
    }

    /// Changes the settings of an effect, or turns it into another effect in the same place.
    pub fn set_config(&mut self, id: NodeId, config: EffectConfig) -> Result<(), ChainError> {
        let at = self.position(id)?;
        let config = config.clamped();
        if self.nodes[at].config == config {
            return Ok(());
        }
        let rebuild = self.nodes[at].config.needs_rebuild(&config);
        // An older change that still waits would only be overwritten.
        if rebuild {
            self.pending.retain(
                |c| !matches!(c, Command::Update(i, _) | Command::Rebuild(i, _) if *i == id),
            );
            let effect = self.build_effect(&config);
            self.nodes[at].config = config;
            self.send(Command::Rebuild(id, effect));
        } else {
            self.pending
                .retain(|c| !matches!(c, Command::Update(i, _) if *i == id));
            self.nodes[at].config = config.clone();
            self.send(Command::Update(id, Box::new(config)));
        }
        Ok(())
    }

    /// Sets one parameter by its [`ParamSpec`](crate::ParamSpec) key.
    pub fn set_param(&mut self, id: NodeId, key: &str, value: f32) -> Result<(), ChainError> {
        let mut config = self.nodes[self.position(id)?].config.clone();
        if !config.set_param(key, value) {
            return Err(ChainError::UnknownParameter(key.to_owned()));
        }
        self.set_config(id, config)
    }

    /// Replaces the whole chain with a crossfade. Slots past [`MAX_EFFECTS`] are refused.
    pub fn replace_all(&mut self, slots: &[ChainSlot]) -> Result<Vec<NodeId>, ChainError> {
        if slots.len() > MAX_EFFECTS {
            return Err(ChainError::Full);
        }
        let nodes: Vec<NodeInfo> = slots.iter().map(|s| self.new_info(s.clone())).collect();
        self.nodes = nodes;
        let rack = self.build_rack();
        // Everything that still waits belongs to the chain that goes away.
        self.pending.retain(|c| matches!(c, Command::Enable(_)));
        self.send(Command::ReplaceAll(rack));
        Ok(self.nodes.iter().map(|n| n.id).collect())
    }

    fn build_rack(&self) -> Box<Rack> {
        let mut nodes = Vec::with_capacity(RACK_CAPACITY);
        nodes.extend(self.nodes.iter().map(|n| self.build_node(n, true)));
        Box::new(Rack {
            nodes,
            duck: Fade::new(1.0, self.spec.sample_rate),
        })
    }

    /// Replaces the chain with a preset.
    pub fn load_preset(&mut self, preset: &ChainPreset) -> Result<Vec<NodeId>, ChainError> {
        self.replace_all(&preset.effects)
    }

    /// The current effects, ready to be saved in a [`ChainPreset`].
    pub fn slots(&self) -> Vec<ChainSlot> {
        self.nodes
            .iter()
            .map(|n| ChainSlot {
                effect: n.config.clone(),
                bypassed: n.bypassed,
            })
            .collect()
    }

    /// Switches the whole chain on or off.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            self.send(Command::Enable(enabled));
        }
    }

    /// Whether the chain is on.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Creates a new audio side with the same effects, for example after the device changed its
    /// format. The old [`Chain`] keeps playing but no longer hears from this handle. Meter readers
    /// have to be fetched again.
    pub fn rebuild(&mut self, spec: ProcessSpec) -> Chain {
        let (mut chain, handle) = Chain::new(spec);
        let old = std::mem::replace(self, handle);
        self.nodes = old.nodes;
        self.next_id = old.next_id;
        self.enabled = old.enabled;
        chain.rack = self.build_rack();
        if !self.enabled {
            chain.enabled = Fade::new(0.0, chain.spec.sample_rate);
        }
        self.shared.latency.store(chain.latency_samples(), Relaxed);
        chain
    }

    /// Makes this chain have the effects of another one, with the same [ids](NodeId) and with the same
    /// care for clicks as the edits that lead there. For two chains that process different sounds in
    /// the same way: only `leader` is edited, and this one follows after each edit. Formats, meters and
    /// readings stay apart.
    pub fn follow(&mut self, leader: &Self) {
        self.next_id = leader.next_id;
        let is_kept = |node: &NodeInfo| leader.nodes.iter().any(|other| other.id == node.id);
        if !self.nodes.is_empty() && !self.nodes.iter().any(is_kept) {
            // Another chain, as after `replace_all`.
            let nodes = leader.nodes.iter();
            self.nodes = nodes.map(NodeInfo::apart).collect();
            self.pending.retain(|c| matches!(c, Command::Enable(_)));
            let rack = self.build_rack();
            self.send(Command::ReplaceAll(rack));
        }
        let gone: Vec<NodeId> = (self.nodes.iter())
            .filter(|node| !is_kept(node))
            .map(|node| node.id)
            .collect();
        for id in gone {
            // It is there.
            let _ = self.remove(id);
        }
        for (index, node) in leader.nodes.iter().enumerate() {
            if self.position(node.id).is_ok() {
                // These fail only for a node that is not there.
                let _ = self.set_config(node.id, node.config.clone());
                let _ = self.set_bypassed(node.id, node.bypassed);
                continue;
            }
            let info = node.apart();
            let built = self.build_node(&info, false);
            let before = self.nodes.get(index).map(|n| n.id);
            self.nodes.insert(index.min(self.nodes.len()), info);
            self.send(Command::Insert {
                before,
                node: built,
            });
        }
        let order: Vec<NodeId> = leader.nodes.iter().map(|node| node.id).collect();
        // Both have the same nodes by now.
        let _ = self.reorder(&order);
        self.set_enabled(leader.enabled);
    }

    fn send(&mut self, command: Command) {
        self.pending.push_back(command);
        self.maintain();
    }

    /// Delivers waiting edits and frees what the chain no longer uses.
    pub fn maintain(&mut self) {
        while self.garbage.pop().is_ok() {}
        if self.commands.is_abandoned() {
            self.pending.clear();
            return;
        }
        while self.commands.slots() > 0 {
            let Some(command) = self.pending.pop_front() else {
                return;
            };
            if let Err(rtrb::PushError::Full(command)) = self.commands.push(command) {
                self.pending.push_front(command);
                return;
            }
        }
    }

    /// Live readings of one effect: gain reduction, applied gain, speech probability.
    pub fn telemetry(&self, id: NodeId) -> Result<Telemetry, ChainError> {
        Ok(self.nodes[self.position(id)?].shared.load())
    }

    /// Delay of the running chain in frames, as of its last block.
    pub fn latency_samples(&self) -> usize {
        self.shared.latency.load(Relaxed)
    }

    /// Level meter in front of the first effect (peak and RMS).
    pub fn input_meter(&self) -> MeterReader {
        self.input.clone()
    }

    /// Level and loudness meter behind the last effect.
    pub fn output_meter(&self) -> MeterReader {
        self.output.clone()
    }

    /// Takes the analyzer of the output signal; `None` the second time. It starts inactive: call
    /// [`SpectrumAnalyzer::set_active`] to begin.
    pub fn take_spectrum(&mut self) -> Option<SpectrumAnalyzer> {
        self.analyzer.take()
    }
}

impl std::fmt::Debug for ChainHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainHandle")
            .field("spec", &self.spec)
            .field("nodes", &self.nodes)
            .field("enabled", &self.enabled)
            .field("pending", &self.pending.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::*;
    use crate::test_util::{rms, sine, spread};

    fn gain(db: f32) -> EffectConfig {
        GainParams { gain_db: db }.into()
    }

    /// Runs blocks of a quiet 200 Hz sine and calls `edit` before each block.
    fn play(chain: &mut Chain, blocks: usize, mut edit: impl FnMut(usize)) -> Vec<f32> {
        let mut s = spread(&sine(200.0, 48_000, blocks * 480), 2);
        s.iter_mut().for_each(|x| *x *= 0.25);
        for (i, block) in s.chunks_mut(960).enumerate() {
            edit(i);
            chain.process(block);
        }
        s
    }

    fn level_db(s: &[f32]) -> f32 {
        20.0 * (rms(s) / (0.25 / 2f32.sqrt())).log10()
    }

    fn biggest_step(s: &[f32]) -> f32 {
        s.windows(3)
            .map(|w| (w[2] - w[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn edits_take_effect_without_clicks() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let mut a = None;
        let s = play(&mut chain, 200, |i| match i {
            10 => a = Some(handle.add(gain(6.0)).unwrap()),
            30 => {
                handle.add(gain(-12.0)).unwrap();
            }
            50 => handle.set_bypassed(a.unwrap(), true).unwrap(),
            70 => handle.set_bypassed(a.unwrap(), false).unwrap(),
            90 => handle.set_param(a.unwrap(), "gain_db", 0.0).unwrap(),
            110 => handle.remove(a.unwrap()).unwrap(),
            130 => {
                handle.replace_all(&[gain(-6.0).into()]).unwrap();
            }
            150 => handle.set_enabled(false),
            170 => handle.set_enabled(true),
            _ => {}
        });
        let at = |block: usize| level_db(&s[block * 960..(block + 5) * 960]);
        for (block, expected) in [
            (0, 0.0),
            (20, 6.0),
            (40, -6.0),
            (60, -12.0),
            (80, -6.0),
            (100, -12.0),
            (120, -12.0),
            (140, -6.0),
            (160, 0.0),
            (180, -6.0),
        ] {
            assert!(
                (at(block) - expected).abs() < 0.05,
                "block {block}: {}",
                at(block)
            );
        }
        // The loudest passage, a 200 Hz sine at +6 dB, moves by at most 0.0132 per sample.
        assert!(biggest_step(&s) < 0.016, "{}", biggest_step(&s));
        assert_eq!(handle.nodes().len(), 1);
    }

    #[test]
    fn a_resting_chain_is_silent_and_takes_edits() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let delay = DelayParams {
            time_ms: 100.0,
            feedback: 90.0,
            wet: 100.0,
            ..Default::default()
        };
        handle.replace_all(&[delay.into()]).unwrap();
        play(&mut chain, 50, |_| {});
        let mut block = [0.5; 960];
        chain.rest(&mut block);
        assert_eq!(block, [0.0; 960]);
        // The echoes from before are gone.
        block.fill(0.0);
        chain.process(&mut block);
        assert_eq!(peak(&block), 0.0);

        chain.rest(&mut block);
        let first = handle.nodes()[0].id;
        handle.add(gain(6.0)).unwrap();
        handle.remove(first).unwrap();
        let last = handle.add(gain(-12.0)).unwrap();
        handle.move_to(last, 0).unwrap();
        for _ in 0..3 {
            chain.rest(&mut block);
        }
        assert_eq!(chain.rack.nodes.len(), 2, "the removed one is let go");
        // As loud as it should be from the first frame on.
        let s = play(&mut chain, 5, |_| {});
        assert!((level_db(&s) + 6.0).abs() < 0.05, "{}", level_db(&s));
        for enabled in [false, true] {
            handle.set_enabled(enabled);
            chain.rest(&mut block);
        }
        assert_eq!(chain.enabled.value, 1.0);
    }

    /// Every edit, one after the other, sounds the same in the chain that follows.
    #[test]
    fn a_chain_follows_another_one() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let (mut twin, mut follower) = Chain::new(ProcessSpec::default());
        let mut sound = spread(&sine(200.0, 48_000, 480), 2);
        sound.iter_mut().for_each(|x| *x *= 0.25);
        let mut same = |what: &str, handle: &ChainHandle, follower: &mut ChainHandle| {
            follower.follow(handle);
            assert_eq!(follower.slots(), handle.slots(), "{what}");
            let ids =
                |handle: &ChainHandle| handle.nodes().iter().map(|n| n.id).collect::<Vec<_>>();
            assert_eq!(ids(follower), ids(handle), "{what}");
            assert_eq!(follower.is_enabled(), handle.is_enabled(), "{what}");
            let mut apart = 0.0;
            for _ in 0..40 {
                let (mut a, mut b) = (sound.clone(), sound.clone());
                chain.process(&mut a);
                twin.process(&mut b);
                // How they get there may differ a little.
                apart = a
                    .iter()
                    .zip(&b)
                    .fold(0.0, |most: f32, (a, b)| most.max((a - b).abs()));
            }
            assert!(apart < 1e-4, "{what}: {apart}");
        };
        same("nothing", &handle, &mut follower);
        let first = handle.add(gain(6.0)).unwrap();
        let limiter = handle.add(EffectConfig::from(LimiterParams::default()));
        same("two more", &handle, &mut follower);
        handle.set_param(first, "gain_db", -3.0).unwrap();
        handle.insert(0, gain(1.0)).unwrap();
        same("a change and one in front", &handle, &mut follower);
        handle.move_to(first, 2).unwrap();
        handle.set_bypassed(limiter.unwrap(), true).unwrap();
        same("another order", &handle, &mut follower);
        handle.remove(first).unwrap();
        handle.add(gain(-9.0)).unwrap();
        same("one for another", &handle, &mut follower);
        handle.set_enabled(false);
        same("off", &handle, &mut follower);
        handle.set_enabled(true);
        handle.replace_all(&[gain(-6.0).into()]).unwrap();
        same("another chain", &handle, &mut follower);
        handle.replace_all(&[]).unwrap();
        same("empty", &handle, &mut follower);
    }

    fn peak(s: &[f32]) -> f32 {
        s.iter().fold(0.0, |p, x| p.max(x.abs()))
    }

    #[test]
    fn reordering_changes_the_result_without_clicks() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        // Boost then limit is quieter than limit then boost.
        let boost = handle.add(gain(20.0)).unwrap();
        let limiter = LimiterParams {
            ceiling_db: -20.0,
            true_peak: false,
            ..Default::default()
        };
        let limit = handle.add(EffectConfig::from(limiter)).unwrap();
        let s = play(&mut chain, 120, |i| {
            if i == 60 {
                handle.move_to(boost, 1).unwrap();
            }
        });
        assert!(peak(&s[960 * 20..960 * 60]) < 0.101);
        assert!((peak(&s[960 * 80..]) - 1.0).abs() < 0.02);
        // Neither the boost nor the limiter is ever heard alone, which would be 2.5 or 0.25.
        assert!(peak(&s[960 * 20..]) < 1.02);
        assert!(biggest_step(&s[960 * 20..]) < 0.05);
        let order: Vec<_> = handle.nodes().iter().map(|n| n.id).collect();
        assert_eq!(order, [limit, boost]);
        assert_eq!(handle.reorder(&[limit, limit]), Err(ChainError::BadOrder));
        assert_eq!(handle.reorder(&[limit]), Err(ChainError::BadOrder));
    }

    /// Moving a limiter behind a strong boost must not let the boost out, not even through effects
    /// that hold sound back for a while.
    #[test]
    fn moving_the_limiter_never_lets_a_burst_through() {
        let echo = DelayParams {
            time_ms: 40.0,
            ..Default::default()
        };
        let pitch = PitchShiftParams {
            mode: PitchMode::HighQuality,
            ..Default::default()
        };
        let middle: [&[EffectConfig]; 4] = [
            &[],
            &[
                EffectKind::StereoTools.default_config(),
                EffectKind::ParametricEq.default_config(),
            ],
            &[pitch.into()],
            &[echo.into()],
        ];
        for boost in [20.0, 30.0, 36.0] {
            for middle in middle {
                let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
                handle.add(gain(boost)).unwrap();
                let limit = handle.add(EffectKind::Limiter.default_config()).unwrap();
                for effect in middle {
                    handle.add(effect.clone()).unwrap();
                }
                handle.add(gain(0.0)).unwrap();
                let last = handle.nodes().len() - 1;
                let before = peak(&play(&mut chain, 60, |_| {}));
                let s = play(&mut chain, 100, |i| match i {
                    10 => handle.move_to(limit, last).unwrap(),
                    60 => handle.move_to(limit, 1).unwrap(),
                    _ => {}
                });
                let ceiling = 10f32.powf(-1.0 / 20.0);
                // The delay adds its echoes behind the limiter while the limiter comes first.
                let allowed = before.max(ceiling) * 1.001;
                assert!(
                    peak(&s) <= allowed,
                    "{boost} dB, {} effects between: {} over {allowed}",
                    middle.len(),
                    peak(&s)
                );
                // It is audible again soon.
                assert!(peak(&s[960 * 40..960 * 60]) > 0.5);
                assert!(peak(&s[960 * 90..]) > 0.5);
            }
        }
    }

    #[test]
    fn moving_an_effect_keeps_the_others_running() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let ids: Vec<_> = (0..5)
            .map(|i| handle.add(gain(i as f32)).unwrap())
            .collect();
        handle.set_bypassed(ids[2], true).unwrap();
        play(&mut chain, 10, |_| {});
        handle.move_to(ids[1], 3).unwrap();
        play(&mut chain, 10, |_| {});
        let order: Vec<_> = chain.rack.nodes.iter().map(|n| n.id).collect();
        assert_eq!(order, [ids[0], ids[2], ids[3], ids[1], ids[4]]);
        for node in &chain.rack.nodes {
            let level = if node.id == ids[2] { 0.0 } else { 1.0 };
            assert!(node.mix.settled() && node.mix.value == level);
        }
        assert_eq!(chain.rack.duck.value, 1.0);
    }

    /// A slider drag over a setting that needs a new instance each time.
    #[test]
    fn dragging_a_rebuild_does_not_delay_other_edits() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let limit = handle.add(EffectKind::Limiter.default_config()).unwrap();
        let volume = handle.add(gain(0.0)).unwrap();
        play(&mut chain, 10, |_| {});
        let s = play(&mut chain, 320, |i| {
            if i % 2 == 0 && i < 300 {
                let ms = 1.0 + (i / 2) as f32 * 0.1;
                handle.set_param(limit, "lookahead_ms", ms).unwrap();
            }
            if i == 300 {
                handle.set_param(volume, "gain_db", -12.0).unwrap();
            }
            handle.maintain();
        });
        assert!(biggest_step(&s) < 0.016);
        // 20 ms for the glide of the gain and 20 ms of lookahead at most.
        let after = level_db(&s[960 * 305..960 * 310]);
        assert!((after + 12.0).abs() < 0.1, "{after}");
        assert!(chain.stalled.is_none());
        let node = &chain.rack.nodes[0];
        assert!(node.previous.is_none() && node.next.is_none());
        // 1 + 149 * 0.1 ms, plus the delay of the true-peak filter.
        assert_eq!(node.effect.latency_samples(), 763 - 1 + 32);
        assert_eq!(handle.latency_samples(), 794);
    }

    /// Edits right after a rebuild reach the instance that is still waiting for its turn.
    #[test]
    fn a_waiting_instance_gets_later_updates() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let limit = handle.add(EffectKind::Limiter.default_config()).unwrap();
        play(&mut chain, 10, |_| {});
        for ms in [5.0, 6.0, 7.0] {
            handle.set_param(limit, "lookahead_ms", ms).unwrap();
            chain.process(&mut [0.0; 96]);
        }
        assert!(chain.rack.nodes[0].next.is_some());
        handle.set_param(limit, "gain_db", -6.0).unwrap();
        let s = play(&mut chain, 40, |_| {});
        assert!((level_db(&s[960 * 30..]) + 6.0).abs() < 0.05);
        assert_eq!(handle.latency_samples(), 336 - 1 + 32);
    }

    /// A compressor with a lot of makeup gain must not start before it compresses.
    #[test]
    fn compressors_fade_in_without_a_burst() {
        let compressor = |lookahead_ms| {
            EffectConfig::from(CompressorParams {
                threshold_db: -40.0,
                ratio: 20.0,
                attack_ms: 20.0,
                makeup_db: 24.0,
                lookahead_ms,
                ..Default::default()
            })
        };
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let mut id = None;
        let s = play(&mut chain, 200, |i| match i {
            10 => id = Some(handle.add(compressor(0.0)).unwrap()),
            50 => handle.set_config(id.unwrap(), compressor(5.0)).unwrap(),
            100 => handle.set_bypassed(id.unwrap(), true).unwrap(),
            120 => handle.set_bypassed(id.unwrap(), false).unwrap(),
            160 => drop(handle.replace_all(&[compressor(1.0).into()]).unwrap()),
            _ => {}
        });
        // The input has a peak of 0.25, the compressed signal one of 0.2.
        assert!(peak(&s) < 0.27, "{}", peak(&s));
    }

    #[test]
    fn rebuilt_effects_crossfade() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let limiter = |lookahead_ms| {
            EffectConfig::from(LimiterParams {
                lookahead_ms,
                ..Default::default()
            })
        };
        let id = handle.add(limiter(2.0)).unwrap();
        let s = play(&mut chain, 60, |i| {
            if i == 30 {
                handle.set_config(id, limiter(10.0)).unwrap();
            }
        });
        assert!(biggest_step(&s) < 0.012);
        assert_eq!(handle.latency_samples(), 479 + 32);
        assert!(chain.rack.nodes[0].previous.is_none());
        // Turning it into another effect works the same way.
        handle.set_config(id, gain(-6.0)).unwrap();
        let s = play(&mut chain, 20, |_| {});
        assert!((level_db(&s[960 * 10..]) + 6.0).abs() < 0.05);
        assert_eq!(handle.latency_samples(), 0);
    }

    #[test]
    fn effects_with_latency_start_without_a_gap() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let shift = PitchShiftParams {
            mode: PitchMode::HighQuality,
            ..Default::default()
        };
        let mut id = None;
        let s = play(&mut chain, 80, |i| match i {
            20 => id = Some(handle.add(EffectConfig::from(shift.clone())).unwrap()),
            40 => handle.set_bypassed(id.unwrap(), true).unwrap(),
            60 => handle.set_bypassed(id.unwrap(), false).unwrap(),
            _ => {}
        });
        // Both sides of each crossfade are playing: the level never collapses to one of them.
        for block in 0..80 {
            let level = level_db(&s[block * 960..(block + 1) * 960]);
            assert!(level > -12.0, "gap at block {block}: {level}");
        }
    }

    #[test]
    fn edits_wait_while_nothing_plays() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let id = handle.add(gain(0.0)).unwrap();
        for i in 0..5000 {
            handle
                .set_param(id, "gain_db", -(i as f32) / 1000.0)
                .unwrap();
        }
        assert!(handle.pending.len() <= 1);
        let s = play(&mut chain, 5, |_| {});
        drop(s);
        handle.maintain();
        let s = play(&mut chain, 20, |_| {});
        assert!((level_db(&s[960 * 10..]) + 4.999).abs() < 0.05);
        drop(chain);
        handle.add(gain(0.0)).unwrap();
        assert!(handle.pending.is_empty());
    }

    #[test]
    fn edits_go_through_while_the_chain_is_off() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let ids: Vec<_> = (0..3).map(|_| handle.add(gain(-3.0)).unwrap()).collect();
        handle.set_enabled(false);
        play(&mut chain, 10, |_| {});
        for _ in 0..20 {
            handle.move_to(ids[0], 2).unwrap();
            handle.move_to(ids[0], 0).unwrap();
        }
        handle.remove(ids[1]).unwrap();
        handle.replace_all(&[gain(-9.0).into()]).unwrap();
        play(&mut chain, 100, |_| handle.maintain());
        assert!(handle.pending.is_empty() && chain.stalled.is_none());
        assert_eq!(chain.rack.nodes.len(), 1);
        handle.set_enabled(true);
        let s = play(&mut chain, 20, |_| {});
        assert!((level_db(&s[960 * 10..]) + 9.0).abs() < 0.05);
    }

    #[test]
    fn flipping_through_presets_plays_the_last_one_soon() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        play(&mut chain, 5, |_| {});
        for i in 0..200 {
            handle
                .replace_all(&[gain(-(i as f32) / 10.0).into()])
                .unwrap();
        }
        let s = play(&mut chain, 10, |_| {});
        assert!((level_db(&s[960 * 5..]) + 19.9).abs() < 0.05);
    }

    #[test]
    fn rebuild_keeps_effects_ids_and_state() {
        let (chain, mut handle) = Chain::new(ProcessSpec::default());
        let a = handle.add(gain(-6.0)).unwrap();
        let b = handle.add(gain(-6.0)).unwrap();
        handle.set_bypassed(b, true).unwrap();
        drop(chain);
        let mut chain = handle.rebuild(ProcessSpec {
            sample_rate: 44_100,
            channels: 1,
            max_block: 64,
        });
        let mut s = vec![0.5; 4410];
        chain.process(&mut s);
        assert!((s[4409] - 0.5 * 0.501_187).abs() < 1e-4);
        handle.set_param(a, "gain_db", 0.0).unwrap();
        let mut s = vec![0.5; 4410];
        chain.process(&mut s);
        assert!((s[4409] - 0.5).abs() < 1e-6);
        assert!(handle.nodes()[1].bypassed);
    }

    #[test]
    fn invalid_samples_do_not_spread() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        for kind in EffectKind::ALL {
            handle.replace_all(&[kind.default_config().into()]).unwrap();
            let mut s = vec![0.1; 960 * 20];
            s[960 * 8] = f32::NAN;
            s[960 * 8 + 1] = f32::INFINITY;
            chain.process(&mut s);
            assert!(s.iter().all(|x| x.is_finite()), "{kind:?}");
        }
    }

    #[test]
    fn errors_name_the_problem() {
        let (_chain, mut handle) = Chain::new(ProcessSpec::default());
        let id = handle.add(gain(0.0)).unwrap();
        assert_eq!(
            handle.set_param(id, "nope", 0.0),
            Err(ChainError::UnknownParameter("nope".into()))
        );
        handle.remove(id).unwrap();
        assert_eq!(handle.remove(id), Err(ChainError::UnknownNode));
        for _ in 0..MAX_EFFECTS {
            handle.add(gain(0.0)).unwrap();
        }
        assert_eq!(handle.add(gain(0.0)), Err(ChainError::Full));
    }

    #[test]
    fn meters_and_telemetry_reach_the_handle() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let id = handle
            .add(EffectConfig::from(CompressorParams {
                threshold_db: -40.0,
                ratio: 4.0,
                ..Default::default()
            }))
            .unwrap();
        let mut analyzer = handle.take_spectrum().unwrap();
        analyzer.set_active(true);
        play(&mut chain, 100, |_| {});
        let t = handle.telemetry(id).unwrap();
        assert!((t.gain_reduction_db - 18.7).abs() < 0.5, "{t:?}");
        assert!((handle.input_meter().read().peak_db[0] + 12.04).abs() < 0.1);
        assert!(handle.output_meter().read().momentary_lufs < -25.0);
        let top = analyzer
            .update(0.0)
            .iter()
            .fold(-200.0f32, |a, b| a.max(*b));
        assert!(top > -40.0);
        handle.set_bypassed(id, true).unwrap();
        play(&mut chain, 10, |_| {});
        assert_eq!(handle.telemetry(id).unwrap(), Telemetry::default());
    }

    /// Hammers the chain with random edits from another thread.
    #[test]
    fn survives_concurrent_edits() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let audio = std::thread::spawn(move || {
            let mut worst = 0.0f32;
            for _ in 0..3000 {
                let mut s = vec![0.1; 960];
                chain.process(&mut s);
                worst = s.iter().fold(worst, |p, x| p.max(x.abs()));
                assert!(s.iter().all(|x| x.is_finite()));
            }
            (chain, worst)
        });
        let mut seed = 1u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        while !audio.is_finished() {
            let ids: Vec<_> = handle.nodes().iter().map(|n| n.id).collect();
            let pick = |r: usize| ids.get(r % ids.len().max(1)).copied();
            match random(8) {
                0 | 1 if ids.len() < 8 => {
                    handle.insert(random(8), gain(-(random(6) as f32))).unwrap();
                }
                2 => {
                    if let Some(id) = pick(random(64)) {
                        handle.remove(id).unwrap();
                    }
                }
                3 => {
                    if let Some(id) = pick(random(64)) {
                        handle.move_to(id, random(8)).unwrap();
                    }
                }
                4 => {
                    if let Some(id) = pick(random(64)) {
                        handle.set_bypassed(id, random(2) == 0).unwrap();
                    }
                }
                5 => {
                    if let Some(id) = pick(random(64)) {
                        let limiter = LimiterParams {
                            lookahead_ms: 1.0 + random(5) as f32,
                            ..Default::default()
                        };
                        handle.set_config(id, limiter.into()).unwrap();
                    }
                }
                6 => {
                    handle
                        .replace_all(&vec![gain(-1.0).into(); random(5)])
                        .unwrap();
                }
                _ => handle.maintain(),
            }
            std::thread::yield_now();
        }
        let (mut chain, worst) = audio.join().unwrap();
        assert!(worst < 0.2);
        // Once everything is delivered, both sides agree on the chain.
        for _ in 0..5000 {
            handle.maintain();
            chain.process(&mut [0.0; 960]);
        }
        let there: Vec<_> = chain
            .rack
            .nodes
            .iter()
            .map(|n| (n.id, n.bypassed))
            .collect();
        let here: Vec<_> = handle.nodes().iter().map(|n| (n.id, n.bypassed)).collect();
        assert_eq!(there, here);
    }
}
