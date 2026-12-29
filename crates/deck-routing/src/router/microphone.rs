//! Makes the deck's microphone the default input of the system.
//!
//! Applications that record from the default input then hear the processed microphone and the
//! soundboard. The microphone that was the default is *inherited*: the mixer has to record that one
//! by its name, never "the default input", which is the deck's own device now.
//!
//! The user goes on choosing microphones in the system. Another real microphone that becomes the
//! default is inherited in turn, and the deck's device is made the default again. A program that
//! does not accept that would start an endless exchange, so the router gives in after a few rounds
//! and leaves the default to the other side.
//!
//! An application that asked for a real microphone by name goes on recording that one, and is listed.
//! WirePlumber sees that differently for the device that is the default at that moment: whoever asks
//! for it follows the default from then on, and so comes along by itself.
//!
//! What was the default before is noted in the state file before each change, and put back by
//! [`Inner::restore_default`]. The note goes only when that has worked.
//!
//! # Echoes
//!
//! A noise filter or loopback is an input, too. If it records the default input, and the mixer
//! records it, the deck would hear itself. So the deck's microphone gets its sound only while it is
//! heard in nothing that is recorded for it ([`Inner::link_microphone`]). With a filter among those,
//! that is looked at first: the microphone is silent for the moment in which applications go over to
//! it. If it is an echo, the default is given back.
//!
//! # Mute
//!
//! Whoever mutes the microphone of the system means the real one, whatever the default is. So the
//! two are muted together: a real one that is muted mutes the deck's when it is inherited, and from
//! then on the real one follows ([`Inner::carry_mute`]). It is then right at any time to go back to
//! the real one, also after a crash.
//!
//! While a mute silences only the voice (see [`super::mute`]), the deck's follows the real one as well,
//! which may have a mute button, and the desktop shows the truth. Otherwise that would silence the
//! sounds, too. Where the deck's device cannot let sounds through a mute, that is on the real one alone
//! ([`Inner::mutes_apart`]).
//!
//! Only the user ends a mute. A microphone that is plugged in again, or takes the place of another one,
//! starts unmuted, and is muted then.
//!
//! When the deck's microphone goes, at the end or with a setting, the real one is left as the user wants
//! it, also where the router has not looked since the last change ([`Inner::carry_last_mute`]).

use super::failure::is_timeout;
use super::mute::Noted;
use super::resolve::own_node;
use super::resolve::{resolve, unresolved};
use super::{Failure, Inner, RouterEvent, SavedDefault, State, StreamKey};
use crate::config::{DeckDevice, RoutingConfig, is_route_name};
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Node, NodeId};
use crate::rules::{Decision, DeviceRef, PlannedRoute, RouteMode, is_routable};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::{Duration, Instant};

/// How long another device has to stay the default before it counts as a choice. Desktops go through
/// several devices while a headset connects.
#[cfg(not(test))]
const DEBOUNCE: Duration = Duration::from_millis(700);
#[cfg(test)]
const DEBOUNCE: Duration = Duration::from_millis(60);
/// A change so soon after the deck's own is an answer to it.
const ANSWER: Duration = Duration::from_secs(5);
/// How many answers in a row make a tug of war.
const MOST_ANSWERS: u32 = 3;
/// How many changes in [`WINDOW`] do so when they are slower.
const MOST_CHANGES: usize = 10;
const WINDOW: Duration = Duration::from_secs(600);
/// How long applications have to follow the new default by themselves.
#[cfg(not(test))]
pub(super) const FOLLOWING: Duration = Duration::from_secs(1);
#[cfg(test)]
pub(super) const FOLLOWING: Duration = Duration::from_millis(60);
/// How long a system that is asked now and then may take to show a mute.
const SHOWN: Duration = Duration::from_secs(2);

/// Where a failure of the takeover is noted, and what was attempted.
const KEY: &str = "system microphone";
const ACTION: &str = "keep Rizzy Deck Microphone as the system microphone";
/// The same for a mute that was not carried over, and for the sound of the deck's microphone.
const MUTE: &str = "microphone mute";
const LINK: &str = "microphone link";

/// Whether the deck's microphone is the default input of the system.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct SystemMicrophone {
    /// How it stands.
    pub state: MicrophoneState,
    /// The real microphone that the deck's stands for, which the mixer records. `None` while the
    /// deck's is not the default, or if there is no other.
    pub inherited: Option<RealMicrophone>,
    /// The applications that record from a real microphone all the same, because they were told to
    /// use that one.
    pub direct: Vec<DirectRecorder>,
}

/// See [`SystemMicrophone::state`].
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MicrophoneState {
    /// It is not asked for.
    #[default]
    Off,
    /// The device is being made, or the system has not answered yet.
    Waiting,
    /// Applications that record from the default input hear the deck.
    Active,
    /// It does not work, for this reason.
    Failed(String),
}

/// A microphone that is not the deck's.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RealMicrophone {
    /// [`Node::name`], which stays the same when it is plugged in again.
    pub name: String,
    /// The name to show.
    pub label: String,
    /// Whether it is there.
    pub is_present: bool,
    /// Whether it is muted in the system, so that nobody can hear it through the deck either.
    pub is_muted: bool,
}

/// An application that records from a microphone of its own choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DirectRecorder {
    /// Its stream.
    pub stream: NodeId,
    /// Its name.
    pub app: String,
    /// The microphone it asked for.
    pub microphone: String,
    /// Whether it was moved to the deck's microphone.
    pub is_moved: bool,
}

/// What the router knows about the default input it took over.
#[derive(Default)]
pub(super) struct Takeover {
    /// The deck's microphone is the default, as far as the router knows.
    holds: bool,
    /// The microphone that is inherited, by name, with the last label it had.
    chosen: Option<(String, String)>,
    /// The microphones there were at the last look.
    known: BTreeSet<String>,
    /// Another default, and since when.
    candidate: Option<(String, Instant)>,
    set_at: Option<Instant>,
    answers: u32,
    changes: VecDeque<Instant>,
    /// Why the router has given in.
    stopped: Option<Stop>,
    /// Whether there is an echo is seen at this time, and the deck's microphone is silent until then.
    trial: Option<Instant>,
    mute: Option<Mute>,
    /// The user is muted, as far as is known. What the devices show may be less than that for a while:
    /// one that is plugged in again is not muted any more.
    is_silenced: bool,
    /// The streams that were moved only because of the option, with the microphone they had.
    moved: HashMap<StreamKey, String>,
}

/// Why the default is left to somebody else, for as long as the option stays on.
struct Stop {
    error: RoutingError,
    /// What was recorded when that made an echo. With anything else there may be none.
    recorded: Option<Vec<DeviceRef>>,
}

/// How the mutes of the deck's microphone and the inherited one stood at the last look. Both are the same,
/// except where only the real one [is for the voice](Inner::mutes_apart).
struct Mute {
    /// The serial of the deck's.
    ours: u64,
    /// The name of the inherited one.
    real: String,
    /// Its serial, unless it was away since.
    real_serial: Option<u64>,
    /// Whether the deck's is muted.
    muted: bool,
    /// The graph shows that.
    is_shown: bool,
    set_at: Instant,
    /// Whether the inherited one was muted at the last look.
    theirs: bool,
    /// When the router has muted that one.
    forced: Option<Instant>,
}

impl Takeover {
    /// The audio system is gone, and its answers with it. Whether the user is muted is not.
    pub fn lose(&mut self) {
        self.holds = false;
        self.candidate = None;
        self.set_at = None;
        self.trial = None;
        self.mute = None;
        self.known.clear();
        self.moved.clear();
    }

    /// Whether the user is muted, whatever the devices show at this moment.
    pub fn is_silenced(&self) -> bool {
        self.is_silenced
    }

    /// Whether the deck's microphone is the default, as far as the router knows.
    pub fn holds(&self) -> bool {
        self.holds
    }

    /// The name of the microphone that is inherited.
    pub fn chosen(&self) -> Option<String> {
        self.chosen.as_ref().map(|(name, _)| name.clone())
    }

    /// The router itself unmutes the user. A device that says the same right after that means it.
    pub fn unmute(&mut self) {
        self.is_silenced = false;
        if let Some(mute) = &mut self.mute {
            mute.forced = None;
        }
    }

    /// The application has muted the user and these devices, as the router would have. What they show now
    /// is newer than that.
    pub fn take_in(&mut self, noted: &Noted) {
        self.is_silenced = true;
        let Some(mute) = &mut self.mute else {
            return;
        };
        let is_ours = noted.devices.contains(&mute.ours);
        let is_real = (mute.real_serial).is_some_and(|serial| noted.devices.contains(&serial));
        if is_ours {
            mute.muted = true;
            (mute.is_shown, mute.set_at) = (noted.is_shown, noted.at);
        }
        if is_real && !mute.theirs && (is_ours || noted.is_shown) {
            mute.theirs = true;
            mute.forced = is_ours.then_some(noted.at);
        }
    }

    /// When to look again without a change of the graph.
    pub fn wake_at(&self) -> Option<Instant> {
        let settled = self.set_at.map(|at| at + FOLLOWING);
        let settled = settled.filter(|at| *at > Instant::now());
        let decided = self.candidate.as_ref().map(|(_, since)| *since + DEBOUNCE);
        let mute = self.mute.as_ref().filter(|mute| !mute.is_shown);
        let mute = mute.map(|mute| mute.set_at + SHOWN);
        let mute = mute.filter(|at| *at > Instant::now());
        [settled, decided, self.trial, mute]
            .into_iter()
            .flatten()
            .min()
    }

    /// Whether the deck's microphone is silent until it is clear that it makes no echo.
    pub fn is_on_trial(&self) -> bool {
        self.trial.is_some()
    }

    fn choose(&mut self, node: &Node) {
        self.chosen = Some((node.name.clone(), node.label().to_owned()));
    }

    /// The microphone to record: the chosen one, or while that is unplugged and may be replaced,
    /// another one.
    fn inherited(
        &self,
        graph: &Graph,
        ours: &Node,
        config: &RoutingConfig,
    ) -> Option<RealMicrophone> {
        let (name, label) = self.chosen.clone().unzip();
        let node = name.as_ref().and_then(|name| real(graph, ours, name));
        let node = node.or_else(|| {
            let is_free = config.follow_system_microphone || name.is_none();
            best(graph, Direction::Recording, &ours.name, config).filter(|_| is_free)
        });
        match node {
            Some(node) => Some(RealMicrophone {
                name: node.name.clone(),
                label: node.label().to_owned(),
                is_present: true,
                is_muted: node.volume.is_some_and(|volume| volume.muted),
            }),
            None => Some(RealMicrophone {
                name: name?,
                label: label?,
                is_present: false,
                is_muted: false,
            }),
        }
    }

    /// Counts a change by somebody else, and says whether there were too many.
    fn is_tug_of_war(&mut self) -> bool {
        let now = Instant::now();
        let is_answer = self.set_at.is_some_and(|at| at.elapsed() < ANSWER);
        self.answers = if is_answer { self.answers + 1 } else { 0 };
        self.changes.push_back(now);
        self.changes.retain(|at| at.elapsed() < WINDOW);
        self.answers >= MOST_ANSWERS || self.changes.len() > MOST_CHANGES
    }
}

/// Whether a device belongs to somebody else than the deck. `ours` is the default that the deck
/// sets, which may be an installed cable.
fn is_foreign(node: &Node, ours: &str) -> bool {
    node.owner.is_none() && node.name != ours
}

/// The microphone of this name, if it is one and not the deck's.
fn real<'a>(graph: &'a Graph, ours: &Node, name: &str) -> Option<&'a Node> {
    let mut sources = graph.devices(Direction::Recording);
    sources.find(|n| n.name == name && is_foreign(n, &ours.name))
}

/// Tells which devices have no hardware behind them.
fn virtual_in(graph: &Graph, config: &RoutingConfig) -> impl Fn(&Node) -> bool + use<> {
    let cables = config.cables(graph);
    move |node| node.is_virtual || cables.iter().any(|cable| cable.has_end(node.id))
}

/// The device that a system would probably choose by itself, without `ours`.
/// The ends of cables that the user has marked are no better than those of known ones.
pub(super) fn best<'a>(
    graph: &'a Graph,
    direction: Direction,
    ours: &str,
    config: &RoutingConfig,
) -> Option<&'a Node> {
    let is_virtual = virtual_in(graph, config);
    let devices = graph.devices(direction).filter(|n| is_foreign(n, ours));
    // The first of equals.
    devices.min_by_key(|n| (is_virtual(n), std::cmp::Reverse(n.priority), n.id))
}

/// The nodes that are recorded for the deck's microphone, as far as they are there.
fn recorded<'a>(
    graph: &'a Graph,
    ours: &Node,
    config: &RoutingConfig,
    state: &State,
) -> Vec<&'a Node> {
    let inherited = || {
        // Until one is chosen it is the default, whatever that is.
        let inherited = state.takeover.inherited(graph, ours, config);
        let default = graph.default_device(Direction::Recording);
        let default = default.filter(|node| is_foreign(node, &ours.name));
        match &state.takeover.chosen {
            Some(_) => inherited.and_then(|m| real(graph, ours, &m.name)),
            None => default,
        }
    };
    let find = |device: &DeviceRef| match device {
        DeviceRef::Default => inherited(),
        DeviceRef::Device(name) => {
            // "x.monitor" records what is played into "x".
            let monitored = name.strip_suffix(".monitor");
            let node = graph.node_by_name(name);
            node.or_else(|| graph.node_by_name(monitored?))
        }
        _ => None,
    };
    config.recorded.iter().filter_map(find).collect()
}

/// One of [`recorded`] in which the deck's microphone is heard.
fn echo<'a>(
    graph: &'a Graph,
    ours: &Node,
    config: &RoutingConfig,
    state: &State,
) -> Option<&'a Node> {
    let recorded = recorded(graph, ours, config, state).into_iter();
    // A route that would close the circle is refused as such, and its links go in the same round. That
    // is no reason to give the default back.
    let of_route = |node: &Node| node.owner.is_some() && is_route_name(&node.name);
    let is_heard = |input: &&Node| graph.is_heard_without(ours.id, input.id, of_route);
    let mut heard = recorded.filter(is_heard);
    heard.next()
}

fn echo_error(input: &str) -> RoutingError {
    RoutingError::Invalid(format!(
        "{input} records from the system microphone itself, so everybody would hear an echo. \
         Choose your real microphone in the program that makes {input}, and {input} as the \
         microphone in the sound settings of the system, then switch this off and on again. Or \
         choose another microphone in the Mixer"
    ))
}

impl Inner {
    /// Makes the deck's microphone the default input and finds out which one it stands for. Returns
    /// `false` if it had to stop early.
    pub(super) fn sync_microphone(&self, config: &RoutingConfig, state: &mut State) -> bool {
        let graph = self.backend.graph();
        let direction = Direction::Recording;
        if state.takeover.stopped.is_none() {
            self.take_note(state);
        }
        let ours = resolve(&graph, config, state, &DeviceRef::Microphone, direction);
        let Some(ours) = ours.and_then(|id| graph.node(id)) else {
            // It could not be made, which is reported as such, or its cable is gone.
            state.takeover.lose();
            self.give_back(state);
            return true;
        };
        let is_other = |stop: &Stop| {
            let recorded = stop.recorded.as_ref();
            recorded.is_some_and(|recorded| *recorded != config.recorded)
        };
        if state
            .takeover
            .stopped
            .take_if(|stop| is_other(stop))
            .is_some()
        {
            state.failed.remove(KEY);
        }
        if let Some(stop) = &state.takeover.stopped {
            // The devices alone say it.
            *self.noted.lock() = None;
            if !state.failed.contains_key(KEY) {
                let error = stop.error.clone();
                self.note(&mut state.failed, KEY, ACTION, error);
            }
            // It may not have worked before.
            self.give_back(state);
            return true;
        }
        if !self.backend.capabilities().set_defaults {
            if !state.failed.contains_key(KEY) {
                let error = RoutingError::unsupported(
                    "changing the default microphone",
                    format!(
                        "choose {} in the sound settings of the system",
                        ours.label()
                    ),
                );
                self.note(&mut state.failed, KEY, ACTION, error);
            }
            return true;
        }
        // The session manager has not looked at the devices yet.
        let Some(effective) = graph.defaults.get(direction) else {
            return true;
        };
        let configured = graph.configured_defaults.get(direction);
        if state.check_defaults && configured.is_none() {
            // A new session manager has forgotten the default. Nobody has chosen another one.
            state.takeover.holds = false;
        }
        if state.failed.get(KEY).is_some_and(Failure::blocks) {
            return true;
        }
        let now = configured.unwrap_or(effective);
        if !state.takeover.holds {
            let saved = state.defaults.source.as_ref();
            // The default is the router's own doing, and the user's choice is the one before.
            let replaced = saved.filter(|saved| configured == Some(&saved.set));
            let replaced = replaced.map(|saved| saved.previous.clone());
            if saved.is_none() || state.takeover.chosen.is_none() {
                let user = replaced.clone().flatten();
                let user = user.as_deref().unwrap_or(effective);
                let fixed = config.fixed_microphone.as_deref();
                let fixed = fixed.filter(|_| !config.follow_system_microphone);
                let node = fixed
                    .and_then(|name| real(&graph, ours, name))
                    .or_else(|| real(&graph, ours, user))
                    .or_else(|| best(&graph, direction, &ours.name, config))
                    .cloned();
                state.takeover.chosen = None;
                match (node, fixed) {
                    // It is waited for.
                    (node, Some(fixed)) if node.as_ref().is_none_or(|n| n.name != fixed) => {
                        state.takeover.chosen = Some((fixed.to_owned(), fixed.to_owned()));
                    }
                    (Some(node), _) => state.takeover.choose(&node),
                    (None, _) => {}
                }
            }
            if now == ours.name && ours.owner.is_none() && state.defaults.source.is_none() {
                // The user has made the cable the default, and it stays so without the deck.
                state.takeover.holds = true;
                state.failed.remove(KEY);
                return true;
            }
            let previous = match (&state.defaults.source, replaced, configured) {
                (_, Some(previous), _) => previous,
                (Some(saved), None, None) => saved.previous.clone(),
                (_, _, configured) => configured.map(str::to_owned),
            };
            return self.take(&graph, ours, previous, config, state);
        }

        let calls = self.backend.default_call_microphone();
        let other = Some(now)
            .filter(|name| *name != ours.name)
            .or(calls.as_deref().filter(|name| *name != ours.name));
        if other.is_none() {
            self.look_for_better(&graph, ours, config, state);
        }
        if let Some(microphone) = echo(&graph, ours, config, state) {
            let error = echo_error(microphone.label());
            // First of all, so that nobody hears it for longer than that.
            self.link_microphone(config, state);
            state.takeover.holds = false;
            self.stop(error, Some(config.recorded.clone()), config, state);
            self.give_back(state);
            return true;
        }
        if state.takeover.trial.is_some_and(|at| at <= Instant::now()) {
            state.takeover.trial = None;
            if !self.link_microphone(config, state) {
                return false;
            }
        }

        let Some(other) = other else {
            state.takeover.candidate = None;
            state.failed.remove(KEY);
            return self.carry_mute(&graph, ours, config, state);
        };
        let since = match &state.takeover.candidate {
            Some((name, since)) if name == other => *since,
            _ => {
                state.takeover.candidate = Some((other.to_owned(), Instant::now()));
                return true;
            }
        };
        if since.elapsed() < DEBOUNCE {
            return true;
        }
        state.takeover.candidate = None;
        let other_node = graph.nodes.values().find(|n| n.name == other);
        let label = other_node.map_or(other, Node::label).to_owned();
        if state.takeover.is_tug_of_war() {
            let error = RoutingError::Invalid(format!(
                "another program keeps making {label} the default, so that one stays. Close that \
                 program or change its settings, then switch this off and on again"
            ));
            self.leave(error, config, state);
            return true;
        }
        match real(&graph, ours, other) {
            Some(node) if config.follow_system_microphone => {
                log::info!("{label} is the microphone from now on");
                state.takeover.choose(node);
            }
            // Chosen before it is plugged in, or not to be followed.
            Some(_) => {}
            None if other_node.is_none() => {}
            None => {
                let what = match other_node.is_some_and(|node| node.owner.is_some()) {
                    // The user means it, and it may be a part of what the mixer plays.
                    true => "is what an audio route plays",
                    false => "is no microphone",
                };
                let error = RoutingError::Invalid(format!(
                    "the default input of the system is {label} now, which {what}. Choose a \
                     microphone there, then switch this off and on again"
                ));
                self.leave(error, config, state);
                return true;
            }
        }
        let previous = configured.map(str::to_owned);
        self.take(&graph, ours, previous, config, state)
    }

    /// The microphone that the deck's stands for while that is the default input, for whoever asks
    /// for the default and means a real one. See [`World::inherited`](crate::route::World).
    pub(super) fn inherited_node(
        &self,
        graph: &Graph,
        config: &RoutingConfig,
        state: &State,
    ) -> Option<Option<NodeId>> {
        if !config.takes_microphone() || !state.takeover.holds {
            return None;
        }
        let direction = Direction::Recording;
        let ours = resolve(graph, config, state, &DeviceRef::Microphone, direction)?;
        let ours = graph.node(ours)?;
        let inherited = state.takeover.inherited(graph, ours, config);
        Some(inherited.and_then(|m| Some(real(graph, ours, &m.name)?.id)))
    }

    /// Notes what was the default and sets the deck's microphone.
    fn take(
        &self,
        graph: &Graph,
        ours: &Node,
        previous: Option<String>,
        config: &RoutingConfig,
        state: &mut State,
    ) -> bool {
        let saved = state.defaults.source.as_ref();
        let calls = self.backend.default_call_microphone();
        let is_other = |name: &String| *name != ours.name;
        let new = SavedDefault {
            // What is ours already was noted before, unless the file was lost.
            previous: match previous {
                Some(name) if name == ours.name => saved.and_then(|s| s.previous.clone()),
                previous => previous,
            },
            set: ours.name.clone(),
            calls: (calls.clone().filter(is_other)).or_else(|| saved.and_then(|s| s.calls.clone())),
        };
        state.defaults.source = Some(new);
        // Noted before the change, in case of a crash right after it.
        self.save_defaults(&state.defaults);
        let recorded = recorded(graph, ours, config, state);
        if recorded.iter().any(|input| graph.is_made(input.id)) {
            // The program that makes it may be about to record the deck's.
            state.takeover.trial = Some(Instant::now() + FOLLOWING);
            if !self.link_microphone(config, state) {
                return false;
            }
        }
        let result = self
            .backend
            .set_default(Direction::Recording, Some(&ours.name))
            .and_then(|()| match calls.filter(is_other) {
                Some(_) => self.backend.set_default_call_microphone(&ours.name),
                None => Ok(()),
            });
        match result {
            Ok(()) => {
                state.takeover.holds = true;
                state.takeover.set_at = Some(Instant::now());
                if let Some(trial) = &mut state.takeover.trial {
                    // It may have taken a while.
                    *trial = Instant::now() + FOLLOWING;
                }
                state.failed.remove(KEY);
                self.forget_restoring(Direction::Recording, state);
                true
            }
            Err(error) => {
                let timeout = is_timeout(&error);
                state.takeover.trial = None;
                self.note(&mut state.failed, KEY, ACTION, error);
                !timeout
            }
        }
    }

    /// Leaves the default to somebody else who has it now.
    fn leave(&self, error: RoutingError, config: &RoutingConfig, state: &mut State) {
        state.defaults.source = None;
        self.save_defaults(&state.defaults);
        self.stop(error, None, config, state);
    }

    fn stop(
        &self,
        error: RoutingError,
        recorded: Option<Vec<DeviceRef>>,
        config: &RoutingConfig,
        state: &mut State,
    ) {
        state.takeover.lose();
        if !self.mutes_apart(config, &state.devices) {
            // From now on the deck's own device alone says it.
            state.takeover.is_silenced = false;
        }
        self.note(&mut state.failed, KEY, ACTION, error.clone());
        state.takeover.stopped = Some(Stop { error, recorded });
    }

    /// Puts the default input back. What does not work is noted, and tried again.
    fn give_back(&self, state: &mut State) {
        self.restore_defaults(&[Direction::Recording], state);
    }

    /// The deck's microphone gets what the mixer plays, except while that would be an echo or may
    /// become one. Returns `false` if the system does not keep up.
    pub(super) fn link_microphone(&self, config: &RoutingConfig, state: &mut State) -> bool {
        let graph = self.backend.graph();
        let pair = [DeckDevice::MicrophoneFeed, DeckDevice::Microphone];
        let pair = pair.map(|d| state.devices.get(&d).and_then(|d| own_node(&graph, d)));
        let [Some(feed), Some(ours)] = pair else {
            return true;
        };
        let echo = echo(&graph, ours, config, state).map(|input| input.label().to_owned());
        let has_echo = echo.is_some();
        if state.echo.is_some() && !has_echo {
            state.failed.remove(LINK);
        }
        let since = echo.map(|input| match state.echo.take() {
            Some((known, since)) if known == input => (known, since),
            _ => (input, Instant::now()),
        });
        state.echo = since;
        if let Some((input, since)) = &state.echo
            // Otherwise it is about to end, or is reported as what it does to the takeover.
            && since.elapsed() >= FOLLOWING
            && state.takeover.stopped.is_none()
            && !state.failed.contains_key(LINK)
        {
            let error = echo_error(input);
            self.note(
                &mut state.failed,
                LINK,
                "connect the virtual microphone",
                error,
            );
        }
        let is_wanted = !has_echo && state.takeover.trial.is_none();
        let is_linked = match is_wanted {
            true => graph.is_linked(feed.id, ours.id),
            false => graph.links_between(feed.id, ours.id).next().is_some(),
        };
        if is_wanted == is_linked {
            if is_wanted {
                state.failed.remove(LINK);
            }
            return true;
        }
        if is_wanted && state.failed.get(LINK).is_some_and(Failure::blocks) {
            return true;
        }
        let (result, action) = match is_wanted {
            true => (
                self.backend.link_nodes(feed.id, ours.id),
                "connect the virtual microphone",
            ),
            false => (
                self.backend.unlink_nodes(feed.id, ours.id),
                "keep an echo out of the virtual microphone",
            ),
        };
        match result {
            Ok(()) => {
                if is_wanted {
                    state.failed.remove(LINK);
                }
                true
            }
            Err(error) => {
                let timeout = is_timeout(&error);
                self.note(&mut state.failed, LINK, action, error);
                !timeout
            }
        }
    }

    /// Mutes the inherited microphone with the deck's and the other way round; see the module
    /// documentation. Returns `false` if the system does not keep up.
    fn carry_mute(
        &self,
        graph: &Graph,
        ours: &Node,
        config: &RoutingConfig,
        state: &mut State,
    ) -> bool {
        let muted = |node: &Node| node.volume.map(|volume| volume.muted);
        let Some(now) = muted(ours) else {
            return true;
        };
        let inherited = state.takeover.inherited(graph, ours, config);
        let real = inherited.and_then(|m| real(graph, ours, &m.name));
        let real = real.and_then(|real| Some((real, muted(real)?)));
        let mirrors = self.lets_sounds_through(config, &state.devices);
        let is_apart = self.mutes_apart(config, &state.devices);
        let Takeover {
            mute, is_silenced, ..
        } = &mut state.takeover;
        // Another device in its place says nothing about the user.
        let mut known = mute.as_mut().filter(|mute| mute.ours == ours.serial);
        let is_pending = |mute: &Mute| !mute.is_shown && mute.set_at.elapsed() < SHOWN;

        let Some((real, theirs)) = real else {
            if let Some(mute) = known {
                // It is another one when it comes back, even with the same serial.
                mute.real_serial = None;
                if mute.muted == now {
                    mute.is_shown = true;
                } else if !is_pending(mute) {
                    (mute.muted, mute.is_shown) = (now, true);
                    *is_silenced = now;
                }
            }
            return true;
        };

        let same = known
            .as_mut()
            .filter(|mute| mute.real == real.name && mute.real_serial == Some(real.serial));
        // What becomes of the deck's and of the real one.
        let wanted = match same {
            Some(mute) if mute.muted == now => {
                mute.is_shown = true;
                // A microphone that does not stay muted has not been unmuted by the user.
                let is_answer = !theirs && mute.forced.is_some_and(|at| at.elapsed() < SHOWN);
                let is_changed = mute.theirs != theirs && !is_answer;
                if is_changed && mirrors {
                    (theirs, theirs)
                } else if !is_apart && *is_silenced && !now {
                    // The settings are different now, and a mute is for everything.
                    (true, true)
                } else {
                    // The real one may be muted by itself, with a switch it has. That stays.
                    mute.theirs = theirs;
                    if !is_apart {
                        *is_silenced = now;
                    } else if theirs || is_changed {
                        *is_silenced = theirs;
                    }
                    return true;
                }
            }
            Some(mute) if is_pending(mute) => return true,
            Some(mute) => {
                // Whoever is muted at the same time stays so.
                let is_new = theirs && !mute.theirs;
                match is_apart {
                    true => (now, now || is_new),
                    false => {
                        let muted = now || (mirrors && is_new);
                        (muted, muted)
                    }
                }
            }
            // A device that is new to the router is as the system has made it, and not as the user
            // wants it. So it can mute the user, and never the opposite.
            None => {
                let now = match &known {
                    Some(mute) if is_pending(mute) => mute.muted,
                    Some(mute) if mute.muted != now => {
                        // The deck's is the same one, so this was the user.
                        *is_silenced = now;
                        now
                    }
                    _ => now,
                };
                let is_back = known.is_some_and(|mute| mute.real == real.name);
                let theirs_counts = theirs && (mirrors || !is_back);
                let muted = now || *is_silenced || theirs_counts;
                match is_apart {
                    true => (now, muted || theirs),
                    false => (muted, muted || theirs),
                }
            }
        };
        // Also if the system does not do it: then the mixer has to.
        *is_silenced = match is_apart {
            true => wanted.0 || wanted.1,
            false => wanted.0,
        };
        if state.failed.get(MUTE).is_some_and(Failure::blocks) {
            return true;
        }
        for (node, is_muted, muted) in [(ours, now, wanted.0), (real, theirs, wanted.1)] {
            if is_muted == muted {
                continue;
            }
            if let Err(error) = self.backend.set_mute(node.id, muted) {
                let timeout = is_timeout(&error);
                let verb = if muted { "mute" } else { "unmute" };
                let action = format!("{verb} {}", node.label());
                self.note(&mut state.failed, MUTE, &action, error);
                return !timeout;
            }
        }
        state.failed.remove(MUTE);
        let forced = (wanted.1 && !theirs).then(Instant::now);
        state.takeover.mute = Some(Mute {
            ours: ours.serial,
            real: real.name.clone(),
            real_serial: Some(real.serial),
            muted: wanted.0,
            is_shown: now == wanted.0,
            set_at: Instant::now(),
            theirs: wanted.1,
            forced,
        });
        true
    }

    /// Carries over what the user did to the mute just now, before the deck's microphone goes: later nobody
    /// could tell. The router may have been busy with something else meanwhile.
    pub(super) fn carry_last_mute(&self, config: &RoutingConfig, state: &mut State) {
        if !state.takeover.holds {
            return;
        }
        self.take_note(state);
        let direction = Direction::Recording;
        let graph = self.backend.graph();
        let saved = state.defaults.source.as_ref();
        let saved = saved.map(|saved| saved.set.clone());
        let is_default = |name: &String| graph.configured_defaults.get(direction) == Some(name);
        let saved = saved.filter(is_default);
        if let Some(ours) = saved.and_then(|name| graph.device(direction, &name)) {
            state.failed.remove(MUTE);
            self.carry_mute(&graph, ours, config, state);
        }
    }

    /// Mutes the microphone that takes the place of the deck's if that one is muted: whoever has muted the
    /// microphone in the system does not expect to be heard then.
    pub(super) fn keep_muted(&self, saved: &SavedDefault) {
        let graph = self.backend.graph();
        let devices = || graph.devices(Direction::Recording);
        let is_muted = |node: &Node| node.volume.is_some_and(|volume| volume.muted);
        if graph.configured_defaults.get(Direction::Recording) != Some(&saved.set) {
            // The user has chosen another one meanwhile.
            return;
        }
        let ours = devices().find(|n| n.name == saved.set);
        let previous = saved.previous.as_ref();
        let next = previous.and_then(|name| devices().find(|n| n.name == *name));
        let config = self.config();
        let next = next.or_else(|| best(&graph, Direction::Recording, &saved.set, &config));
        if let Some(next) = next
            && ours.is_some_and(is_muted)
            && !is_muted(next)
            && let Err(error) = self.backend.set_mute(next.id, true)
        {
            log::warn!("cannot mute {}: {error}", next.label());
        }
    }

    /// The system goes over to the microphone that the user has chosen when that is plugged in, and
    /// to a better one while the user has chosen none. It does not with the deck's as the default, so
    /// this does.
    fn look_for_better(
        &self,
        graph: &Graph,
        ours: &Node,
        config: &RoutingConfig,
        state: &mut State,
    ) {
        let sources = graph.devices(Direction::Recording);
        let sources: Vec<&Node> = sources.filter(|n| is_foreign(n, &ours.name)).collect();
        let takeover = &mut state.takeover;
        let saved = state.defaults.source.as_ref();
        if let Some(wanted) = saved.and_then(|saved| saved.previous.as_deref())
            && config.follow_system_microphone
            && (takeover.chosen.as_ref()).is_none_or(|(name, _)| name != wanted)
            && let Some(node) = real(graph, ours, wanted)
        {
            log::info!("{} is there, and the microphone from now on", node.label());
            takeover.choose(node);
        }
        let is_first = takeover.known.is_empty();
        let is_free = saved.is_some_and(|saved| saved.previous.is_none());
        let chosen = takeover.chosen.as_ref();
        let current = chosen.and_then(|(name, _)| real(graph, ours, name));
        if let Some(current) = current
            && is_free
            && !is_first
            && config.follow_system_microphone
        {
            let is_virtual = virtual_in(graph, config);
            let is_new = |n: &&&Node| !takeover.known.contains(&n.name) && !is_virtual(n);
            let new = sources.iter().filter(is_new).max_by_key(|n| n.priority);
            if let Some(new) = new.filter(|n| n.priority > current.priority) {
                log::info!("{} is the microphone from now on", new.label());
                takeover.choose(new);
            }
        }
        takeover.known = sources.iter().map(|n| n.name.clone()).collect();
    }

    /// Puts back one default that is still the one the router set.
    pub(super) fn restore_default(&self, direction: Direction, saved: &SavedDefault) -> Result<()> {
        let graph = self.backend.graph();
        let devices = || graph.devices(direction);
        if let Some(calls) = &saved.calls
            && self.backend.default_call_microphone().as_ref() == Some(&saved.set)
            && devices().any(|n| n.name == *calls)
        {
            self.backend.set_default_call_microphone(calls)?;
        }
        if graph.configured_defaults.get(direction) != Some(&saved.set) {
            log::debug!("{} is no longer the default", saved.set);
            return Ok(());
        }
        let previous = saved.previous.as_deref();
        let node = previous.and_then(|name| devices().find(|n| n.name == name));
        if direction == Direction::Recording {
            self.keep_muted(saved);
        }
        let result = self.backend.set_default(direction, previous);
        match result {
            // Systems that always have a chosen device cannot go back to one that is gone.
            Err(RoutingError::NotFound(_) | RoutingError::Invalid(_)) if node.is_none() => {
                let config = self.config();
                match best(&graph, direction, &saved.set, &config) {
                    Some(next) => self.backend.set_default(direction, Some(&next.name)),
                    None => Ok(()),
                }
            }
            result => result,
        }
    }

    /// The applications that record from a real microphone although the deck's is the default.
    fn direct_recorders(&self, graph: &Graph, ours: &Node, state: &State) -> Vec<DirectRecorder> {
        if !state.takeover.holds {
            return Vec::new();
        }
        let by_process = self.backend.capabilities().moves_whole_process;
        let streams = graph.streams(Direction::Recording);
        let streams = streams.filter(|stream| {
            is_routable(stream, std::process::id())
                && !stream.captures_monitor
                // The level meters of the system's mixer, one for each device.
                && stream.media_name != "Peak detect"
        });
        let found = streams.filter_map(|stream| {
            let devices = graph.devices_of(stream.id);
            let on_ours = devices.contains(&ours.id);
            let key = self.key_of(stream, by_process);
            let microphone = match state.takeover.moved.get(&key).filter(|_| on_ours) {
                Some(microphone) => microphone.clone(),
                None if on_ours => return None,
                None => {
                    let mut devices = devices.iter().filter_map(|id| graph.node(*id));
                    let is_real = |n: &&Node| n.is_source() && is_foreign(n, &ours.name);
                    devices.find(is_real)?.label().to_owned()
                }
            };
            Some(DirectRecorder {
                stream: stream.id,
                app: stream.label().to_owned(),
                microphone,
                is_moved: on_ours,
            })
        });
        found.collect()
    }

    /// Adds the moves of the applications that record from a real microphone, if the user wants
    /// that. Whatever a rule says about them comes first.
    pub(super) fn plan_direct_recorders(
        &self,
        graph: &Graph,
        config: &RoutingConfig,
        state: &mut State,
        decision: &mut Decision,
    ) {
        let is_wanted = config.takes_microphone() && config.move_direct_recorders;
        let direction = Direction::Recording;
        let ours = resolve(graph, config, state, &DeviceRef::Microphone, direction);
        let ours = ours.and_then(|id| graph.node(id));
        let (Some(ours), true, true) = (ours, is_wanted, state.takeover.holds) else {
            state.takeover.moved.clear();
            return;
        };
        let by_process = self.backend.capabilities().moves_whole_process;
        let is_settled = (state.takeover.set_at).is_none_or(|at| at.elapsed() >= FOLLOWING);
        if is_settled {
            for recorder in self.direct_recorders(graph, ours, state) {
                if let Some(stream) = graph.node(recorder.stream) {
                    let key = self.key_of(stream, by_process);
                    let moved = &mut state.takeover.moved;
                    moved.entry(key).or_insert(recorder.microphone);
                }
            }
        }
        let is_moved = |stream: &&Node| {
            let key = self.key_of(stream, by_process);
            state.takeover.moved.contains_key(&key)
        };
        for stream in graph.streams(direction).filter(is_moved) {
            let is_move = |r: &PlannedRoute| r.stream == stream.id && r.mode == RouteMode::Move;
            if !decision.planned.iter().any(is_move) {
                // Whatever rule leaves it alone, this does not.
                decision.why.remove(&stream.id);
                decision.planned.push(PlannedRoute {
                    stream: stream.id,
                    device: ours.id,
                    mode: RouteMode::Move,
                    direction,
                });
            }
        }
    }

    /// Reports how the microphone stands, if that is different now.
    pub(super) fn tell_microphone(&self, state: &State) {
        let config = self.config.lock().clone();
        let graph = self.backend.graph();
        let status = self.microphone_status(&graph, &config, state);
        self.show_microphone(status);
    }

    pub(super) fn show_microphone(&self, status: SystemMicrophone) {
        let mut shown = self.microphone.lock();
        if *shown != status {
            shown.clone_from(&status);
            drop(shown);
            self.events.publish(RouterEvent::SystemMicrophone(status));
        }
    }

    fn microphone_status(
        &self,
        graph: &Graph,
        config: &RoutingConfig,
        state: &State,
    ) -> SystemMicrophone {
        let direction = Direction::Recording;
        let device = DeviceRef::Microphone;
        let new = |state| SystemMicrophone {
            state,
            ..SystemMicrophone::default()
        };
        if !config.takes_microphone() {
            return new(MicrophoneState::Off);
        }
        if !graph.has_session_manager {
            return new(MicrophoneState::Waiting);
        }
        let ours = resolve(graph, config, state, &device, direction);
        let Some(ours) = ours.and_then(|id| graph.node(id)) else {
            return new(match unresolved(config, state, &device, direction) {
                Some(error) => MicrophoneState::Failed(error.to_string()),
                None => MicrophoneState::Waiting,
            });
        };
        if let Some(failure) = state.failed.get(KEY) {
            return new(MicrophoneState::Failed(failure.error.to_string()));
        }
        if !state.takeover.holds {
            return new(MicrophoneState::Waiting);
        }
        let is_default = graph.defaults.get(direction) == Some(&ours.name);
        SystemMicrophone {
            state: match is_default && state.takeover.trial.is_none() {
                true => MicrophoneState::Active,
                false => MicrophoneState::Waiting,
            },
            inherited: state.takeover.inherited(graph, ours, config),
            direct: self.direct_recorders(graph, ours, state),
        }
    }
}
