//! Mutes the user, and not the sounds.
//!
//! The deck's microphone carries the voice, the soundboard and what else is sent to it. Whoever mutes
//! the microphone means the voice. So the mixer keeps the voice out of the microphone mix while the
//! user is muted, and the device lets the rest through ([`RoutingConfig::sounds_while_muted`]).
//!
//! # Why the device stays marked as muted
//!
//! The obvious way is to unmute the deck's device again at once. That ends in a fight, or lets the user
//! be heard:
//!
//! - The microphone key of Plasma mutes every input. When one of them is unmuted after that, Plasma
//!   takes the mute back everywhere, the real microphone included (`handleSourceDataChanged` in
//!   plasma-pa 6.8). The deck would unmute the user with it.
//! - A key that switches the default input would find it unmuted each time, so it could mute the user
//!   and never undo that, while the desktop shows a microphone that is on.
//!
//! So the mark stays what the user made it, and everything that shows or switches it works as with any
//! microphone. The device lets sound through in spite of the mark:
//! [`RoutingBackend::set_sounds_through_mute`].
//!
//! # The order
//!
//! A device that is muted is silent at first, voice included. The router says so
//! ([`RouterEvent::MicrophoneMute`]), whoever has the mixer takes the voice out and tells
//! ([`Router::hold_voice`](super::Router::hold_voice)), and only then, and after [`DRAINED`], the device
//! lets sound through. On the way back the device is as usual again before the voice comes in. Nothing
//! that fails on the way can make a muted user heard.
//!
//! Where a device cannot do that (Windows, macOS, an installed cable), a mute of the device silences
//! everything that goes through it, and [`MicrophoneMute::blocks_sounds`] tells. The mute of the
//! application mutes the real microphone alone there, so sounds go on.

use super::failure::is_timeout;
use super::resolve::{own_node, resolve};
use super::{Failure, Inner, RouterEvent, State};
use crate::config::{DeckDevice, RoutingConfig};
use crate::error::Result;
use crate::graph::{Direction, Graph, Node, NodeId};
use crate::mic::MicControl;
use crate::route::{DeckSound, RouteSource, devices};
use crate::rules::DeviceRef;
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long the voice is still on its way to the device after the mixer has taken it out.
#[cfg(not(test))]
const DRAINED: Duration = Duration::from_millis(100);
#[cfg(test)]
const DRAINED: Duration = Duration::from_millis(20);
const KEY: &str = "sounds through mute";
const ACTION: &str = "let sounds through the muted microphone";

/// Whether the user is muted, and whether that is all there is to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct MicrophoneMute {
    /// The user is muted in the system: nobody may hear the voice through the deck's microphone.
    pub is_muted: bool,
    /// The deck's microphone is muted and lets nothing through, neither sounds nor routes.
    pub blocks_sounds: bool,
}

/// The devices that let sound through although they are muted.
#[derive(Default)]
pub(super) struct Passing {
    /// By serial, with the level.
    open: BTreeMap<u64, f32>,
    /// Another one is opened then.
    at: Option<Instant>,
}

impl Passing {
    pub fn wake_at(&self) -> Option<Instant> {
        self.at
    }
}

fn is_muted(node: &Node) -> bool {
    node.volume.is_some_and(|volume| volume.muted)
}

impl Inner {
    /// Whether the deck's own microphone is to let sound through while it is muted.
    pub(super) fn lets_sounds_through(&self, config: &RoutingConfig, state: &State) -> bool {
        config.sounds_while_muted
            && self.backend.capabilities().sounds_through_mute
            && state.devices.contains_key(&DeckDevice::Microphone)
    }

    fn microphone_mute(
        &self,
        graph: &Graph,
        config: &RoutingConfig,
        state: &State,
    ) -> MicrophoneMute {
        let ours = resolve(
            graph,
            config,
            state,
            &DeviceRef::Microphone,
            Direction::Recording,
        );
        let ours = ours.and_then(|id| graph.node(id)).is_some_and(is_muted);
        // Without the takeover, a muted microphone is silent by itself, and need not be the user's.
        let real = self.inherited_node(graph, config, state).flatten();
        let real = real.and_then(|id| graph.node(id)).is_some_and(is_muted);
        let passes = self.lets_sounds_through(config, state) && !state.failed.contains_key(KEY);
        MicrophoneMute {
            is_muted: ours || real,
            blocks_sounds: ours && !passes,
        }
    }

    /// Reports how the mute stands, if that is different now.
    pub(super) fn tell_mute(&self, config: &RoutingConfig, state: &State) {
        let now = self.microphone_mute(&self.backend.graph(), config, state);
        let mut told = self.mute.lock();
        if *told == now {
            return;
        }
        if told.is_muted && !now.is_muted {
            // The voice comes back. For the next mute it has to be taken out again.
            *self.held.lock() = None;
        }
        *told = now;
        drop(told);
        self.events.publish(RouterEvent::MicrophoneMute(now));
    }

    /// Lets sounds through the muted devices as soon as the voice is out of them, and makes them
    /// ordinary again after that. Returns `false` if the system does not keep up.
    pub(super) fn sync_mute(&self, config: &RoutingConfig, state: &mut State) -> bool {
        let graph = self.backend.graph();
        let user = self.microphone_mute(&graph, config, state);
        if user.is_muted {
            // Nobody waits for the voice to be out longer than necessary.
            self.tell_mute(config, state);
        }
        let held = *self.held.lock();
        let may_open = user.is_muted && self.lets_sounds_through(config, state);
        let opens_at = held.map(|since| since + DRAINED);
        let is_open = may_open && opens_at.is_some_and(|at| at <= Instant::now());
        state.passing.at = opens_at.filter(|_| may_open && !is_open);

        let mut wanted: BTreeMap<u64, (NodeId, Option<f32>)> = BTreeMap::new();
        for (device, existing) in &state.devices {
            let is_voiceless = match device {
                DeckDevice::Microphone => true,
                DeckDevice::RouteMicrophone(_) => !self.has_voice(device, &graph, config, state),
                _ => continue,
            };
            let Some(node) = own_node(&graph, existing) else {
                continue;
            };
            let level = node.volume.filter(|volume| volume.muted);
            let level = level.filter(|_| is_open && is_voiceless);
            wanted.insert(node.serial, (node.id, level.map(|volume| volume.level)));
        }
        (state.passing.open).retain(|serial, _| wanted.contains_key(serial));
        let mut is_done = true;
        for (serial, (node, level)) in wanted {
            if state.passing.open.get(&serial).copied() == level {
                continue;
            }
            // One that has to be closed is closed, whatever failed before.
            if level.is_some() && state.failed.get(KEY).is_some_and(Failure::blocks) {
                continue;
            }
            match self.backend.set_sounds_through_mute(node, level) {
                Ok(()) => {
                    match level {
                        Some(level) => state.passing.open.insert(serial, level),
                        None => state.passing.open.remove(&serial),
                    };
                    state.failed.remove(KEY);
                }
                Err(error) => {
                    is_done &= !is_timeout(&error);
                    self.note(&mut state.failed, KEY, ACTION, error);
                }
            }
        }
        if !user.is_muted {
            state.failed.remove(KEY);
        }
        self.tell_mute(config, state);
        is_done
    }

    /// Whether the user could be heard in the virtual microphone of a route now.
    fn has_voice(
        &self,
        microphone: &DeckDevice,
        graph: &Graph,
        config: &RoutingConfig,
        state: &State,
    ) -> bool {
        let real = || match self.inherited_node(graph, config, state) {
            Some(real) => real.and_then(|id| graph.node(id)),
            None => graph.default_device(Direction::Recording),
        };
        let mut routes = config.routes.iter().filter(|route| route.enabled);
        routes.any(|route| {
            devices(route).1.as_ref() == Some(microphone)
                && match &route.source {
                    RouteSource::Input { device } => {
                        let input = match &device.name {
                            Some(name) => graph.node_by_name(name),
                            None => real(),
                        };
                        input.is_some_and(|input| !is_muted(input))
                    }
                    // The voice is in them as it comes from the microphone.
                    RouteSource::Deck {
                        sound: DeckSound::Stream | DeckSound::Monitor,
                    } => real().is_some_and(|real| !is_muted(real)),
                    _ => false,
                }
        })
    }

    /// See [`Router::mute_microphone`](super::Router::mute_microphone).
    pub(super) fn mute_user(&self, muted: Option<bool>) -> Result<bool> {
        let default = MicControl::new(self.backend.as_ref());
        let sides = {
            let config = self.config.lock().clone();
            let state = self.state.lock();
            let graph = self.backend.graph();
            let is_apart = config.sounds_while_muted && !self.lets_sounds_through(&config, &state);
            let direction = Direction::Recording;
            let ours = resolve(&graph, &config, &state, &DeviceRef::Microphone, direction);
            let real = self.inherited_node(&graph, &config, &state).flatten();
            ours.zip(real).filter(|_| is_apart)
        };
        let Some((ours, real)) = sides else {
            return match muted {
                Some(muted) => default.set_muted(muted).map(|()| muted),
                None => default.toggle(),
            };
        };
        let (ours, real) = (default.with_device(ours), default.with_device(real));
        let is_silent = ours.is_muted()?;
        let muted = match muted {
            Some(muted) => muted,
            None => !(is_silent || real.is_muted()?),
        };
        real.set_muted(muted)?;
        if !muted && is_silent {
            ours.set_muted(false)?;
        }
        Ok(muted)
    }
}
