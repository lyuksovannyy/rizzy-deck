//! The voice changer: one voice, which can be on in every channel of the mixer. It puts the effects of the
//! voice at the end of the channel's chain, and takes them away again without touching the rest.
//!
//! The mixes have no voice, and neither has the channel of the routes, whose sound never enters the mixer.
//! On the soundboard it changes what the user hears and what others hear.
//!
//! # The file
//!
//! The mixer saves the chains by itself. What belongs to the voice in them is written down in
//! `voice-channels.json`, so that the voice is still known, and can be taken off, after a restart. Before
//! there was a voice for every channel it was `voice.json`. That is read once and left as it is, because an
//! older version of the application would take the new form for an empty one and write over it.
//!
//! # Commands
//!
//! | Command | Arguments | Does |
//! |---|---|---|
//! | `voice.set` | `name` | Changes the voice wherever it is on. If it is off, it comes on with this voice |
//! | `voice.set.<name>` | | The same |
//! | `voice.next` | | The voice after this one, or the first one if it is off |
//! | `voice.toggle` | | Off in every channel, or back on where it was |
//! | `voice.off` | | Off in every channel |
//! | `voice.set_channel` | `channel`, `on` | On or off in one channel, or switches without `on` |
//! | `voice.channel.<id>.toggle` | | Switches it in one channel. The ids are those of `mixer.channel.<id>` |
//! | `voice.hear` | | Whether the user hears the own microphone |

use super::audio::{
    Audio, AudioNews, AudioServiceError, ChainTarget, ChannelName, channel_key, find_channel,
    spec_for,
};
use super::diagnostics::{Diagnostic, Diagnostics};
use super::notify::{Level, Notice, Notifier};
use super::state::{ServiceId, lock};
use super::{Lifecycle, STOP_LIMIT};
use deck_audio::{AudioError, AudioEvent, ChannelId, Endpoint, MixerConfig};
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandError, CommandId, CommandRegistry, Invocation, category};
use deck_core::flume::{self, Receiver, Selector, Sender};
use deck_core::fs::{load_json, save_json};
use deck_core::paths::Paths;
use deck_core::serde_json::{self, Value};
use deck_dsp::{
    ChainHandle, ChainPreset, ChainSlot, EffectKind, MAX_EFFECTS, NodeId, voice_presets,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Why the voice was not changed.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    /// The mixer does not run, or refused.
    #[error(transparent)]
    Audio(#[from] AudioServiceError),
    /// There is no such preset.
    #[error("there is no voice \"{0}\"")]
    Unknown(String),
    /// It was on nowhere yet, and no channel records a microphone.
    #[error(
        "no channel records a microphone. Turn the voice changer on for another channel, or add your \
             microphone in the mixer"
    )]
    NoMicrophone,
    /// The sound of this channel does not pass the mixer.
    #[error("the App Router has no voice changer")]
    Outside,
    /// These channels have too many effects already, and stay as they are.
    #[error("{} too many effects. Remove some to make room for the voice.", have(.0))]
    Full(Vec<String>),
}

/// "Game has", or "Game, Music and System have".
fn have(names: &[String]) -> String {
    match names {
        [] => "the channel has".into(),
        [one] => format!("{one} has"),
        [most @ .., last] => format!("{} and {last} have", most.join(", ")),
    }
}

/// The version of the file that this application writes.
const VERSION: u64 = 1;

/// What is written down.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    version: u64,
    /// The voice of all channels.
    chosen: Option<String>,
    /// The channels that it was in last, where the switch brings it back.
    used: Vec<ChannelId>,
    /// Those that it is in now.
    channels: BTreeMap<u64, Applied>,
}

/// The voice in a channel.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
struct Applied {
    /// Mostly the chosen one. There may have been no room for that.
    voice: String,
    /// Its effects, to find them again.
    effects: Vec<EffectKind>,
    /// The effects of the channel were switched off before the voice came.
    was_off: bool,
    /// The places of the user's own effects that are bypassed meanwhile, so that the voice does not
    /// bring them back.
    bypassed: Vec<usize>,
}

/// What `voice.json` has.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Former {
    /// The voice that is on.
    voice: Option<String>,
    /// The last one that was on.
    last: Option<String>,
    /// The channel that the user chose for it.
    channel: Option<ChannelId>,
    /// The channel it is in.
    applied_to: Option<ChannelId>,
    effects: Vec<EffectKind>,
    was_off: bool,
    bypassed: Vec<usize>,
}

impl From<Former> for Saved {
    fn from(former: Former) -> Self {
        let mut saved = Self {
            version: VERSION,
            chosen: former.last.or_else(|| former.voice.clone()),
            ..Self::default()
        };
        match (former.applied_to, former.voice) {
            (Some(channel), Some(voice)) => {
                let applied = Applied {
                    voice,
                    effects: former.effects,
                    was_off: former.was_off,
                    bypassed: former.bypassed,
                };
                saved.channels.insert(channel.0, applied);
            }
            _ => saved.used.extend(former.channel),
        }
        saved
    }
}

/// The voice in a channel, with what is known since the start.
#[derive(Debug, Clone, Default)]
struct Placed {
    applied: Applied,
    /// The effects of the voice, once they were found in the chain.
    nodes: Option<Vec<NodeId>>,
    /// The effects at the places in [`Applied::bypassed`], once they were looked up.
    bypassed: Option<Vec<NodeId>>,
    /// `applied` is not written down yet.
    changed: bool,
}

impl Placed {
    /// Finds the effects of the voice in the chain after a restart, and notices when the user took some
    /// of them out or moved something. [`VoiceChanger::settle`] comes afterwards.
    fn adopt(&mut self, chain: &ChainHandle) -> Vec<NodeId> {
        let nodes = chain.nodes();
        let found: Vec<NodeId> = match self.nodes.take() {
            // The user may have removed some of them.
            Some(known) => (known.into_iter())
                .filter(|id| nodes.iter().any(|node| node.id == *id))
                .collect(),
            None => {
                let kinds: Vec<EffectKind> = nodes.iter().map(|node| node.config.kind()).collect();
                let wanted = &self.applied.effects;
                find_effects(&kinds, wanted).map_or_else(Vec::new, |at| {
                    let own = nodes[at..at + wanted.len()].iter();
                    own.map(|node| node.id).collect()
                })
            }
        };
        self.nodes = Some(found.clone());

        let place = |id: &NodeId| nodes.iter().position(|node| node.id == *id);
        let bypassed = match self.bypassed.take() {
            Some(known) => known,
            None => (self.applied.bypassed.iter())
                .filter_map(|at| Some(nodes.get(*at)?.id))
                .collect(),
        };
        let places: Vec<usize> = bypassed.iter().filter_map(place).collect();
        self.bypassed = Some(bypassed);
        let effects: Vec<EffectKind> = (found.iter())
            .filter_map(|id| Some(nodes[place(id)?].config.kind()))
            .collect();
        if self.applied.effects != effects || self.applied.bypassed != places {
            self.applied.effects = effects;
            self.applied.bypassed = places;
            self.changed = true;
        }
        found
    }

    /// Gives the user's own effects back what they were before the voice came.
    fn restore(&mut self, chain: &mut ChainHandle) {
        for id in self.bypassed.take().unwrap_or_default() {
            // Fails for one that the user removed meanwhile.
            let _ = chain.set_bypassed(id, false);
        }
        self.bypassed = Some(Vec::new());
    }

    /// Puts the effects of `preset` in the place of those of the voice, or behind the others if there are
    /// none yet. False if there is no room; then nothing changes.
    ///
    /// `wakes` is for a chain that is switched off: only the voice is wanted then, not the effects that the
    /// user had switched off.
    fn put_on(
        &mut self,
        chain: &mut ChainHandle,
        preset: &ChainPreset,
        is_new: bool,
        wakes: bool,
    ) -> bool {
        let old = self.adopt(chain);
        if chain.nodes().len() - old.len() + preset.effects.len() > MAX_EFFECTS {
            return false;
        }
        for id in old {
            // Cannot fail: it was found a moment ago.
            let _ = chain.remove(id);
        }
        if is_new || wakes && !chain.is_enabled() {
            self.restore(chain);
            self.applied.was_off = !chain.is_enabled();
            if self.applied.was_off {
                let own = chain.nodes().iter().filter(|node| !node.bypassed);
                let own: Vec<NodeId> = own.map(|node| node.id).collect();
                for id in &own {
                    // Cannot fail: it was listed a moment ago.
                    let _ = chain.set_bypassed(*id, true);
                }
                self.bypassed = Some(own);
            }
            chain.set_enabled(true);
        }
        let slots = preset.effects.iter();
        // There is room for all of them.
        let nodes = slots.filter_map(|slot| chain.add(slot.clone()).ok());
        self.nodes = Some(nodes.collect());
        self.applied.voice.clone_from(&preset.name);
        // Writes down which effects they are, and where the bypassed ones stand now.
        self.adopt(chain);
        true
    }
}

#[derive(Default)]
struct State {
    /// The voice of all channels.
    chosen: Option<String>,
    /// See [`Saved::used`].
    used: Vec<ChannelId>,
    /// The channels that it is in.
    on: BTreeMap<ChannelId, Placed>,
    /// Those that still have to get the chosen voice, see [`SPREAD`].
    waiting: VecDeque<ChannelId>,
    /// Whether there is a thread for them.
    is_spreading: bool,
}

impl State {
    fn read(saved: Saved) -> Self {
        let placed = |applied| Placed {
            applied,
            ..Placed::default()
        };
        let on = saved.channels.into_iter();
        Self {
            chosen: saved.chosen,
            used: saved.used,
            on: (on.map(|(id, applied)| (ChannelId(id), placed(applied)))).collect(),
            ..Self::default()
        }
    }

    fn saved(&self) -> Saved {
        let on = self.on.iter();
        Saved {
            version: VERSION,
            chosen: self.chosen.clone(),
            used: self.used.clone(),
            channels: (on.map(|(id, placed)| (id.0, placed.applied.clone()))).collect(),
        }
    }
}

/// The voice that is on in a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelVoice {
    /// Its name.
    pub name: String,
    /// It is another than the [chosen](VoiceChanger::chosen) one, for which there was no room.
    pub is_kept: bool,
}

/// What the thread that writes the file is told.
enum Write {
    Save(Saved),
    /// Answer once everything before is written.
    Flush(Sender<()>),
}

struct Inner {
    audio: Audio,
    diagnostics: Diagnostics,
    notifier: Notifier,
    file: PathBuf,
    /// The one before `file`, see [`Former`].
    former_file: PathBuf,
    presets: Vec<ChainPreset>,
    /// Set by [`VoiceChanger::start`].
    writer: OnceLock<Sender<Write>>,
    /// Taken before every lock of the mixer. Nothing may ask the voice changer inside of
    /// [`Audio::with_chain`].
    state: Mutex<State>,
    changes: Bus<()>,
}

/// The voice changer. Clones share it; any thread may use it. No voice is known, and none is saved,
/// before [`Services::start`](super::Services::start).
#[derive(Clone)]
pub struct VoiceChanger(Arc<Inner>);

/// The key of the problem that the file cannot be written.
const NOT_SAVED: &str = "voice";
/// The key of the problem that the file is from a newer version.
const NEWER: &str = "voice-newer";
/// The key of the problem that the mixer cannot keep up with all the voices.
const LOAD: &str = "voice-load";

/// The time between two channels that get another voice. Both voices of a channel run for a moment, so all
/// channels at once would be a burst of work for the mixer.
const SPREAD: Duration = Duration::from_millis(60);

/// The share of its time above which the mixer is close to its limit.
const BUSY: f32 = 0.8;
/// So many gaps in the sound of an output are trouble, if they come within [`TROUBLE_TIME`].
const TROUBLE: u64 = 3;
const TROUBLE_TIME: Duration = Duration::from_secs(10);

/// Notices that the mixer cannot keep up.
#[derive(Default)]
struct LoadWatch {
    /// The gaps of the last seconds, and how many each was.
    gaps: VecDeque<(Instant, u64)>,
}

impl LoadWatch {
    /// Whether the sound breaks up because of the mixer, as far as this event tells. `peak` is the highest
    /// load of the last second. Without one the reason is another: the mixer is late after the computer
    /// slept, and a device can have gaps by itself.
    fn saw(&mut self, event: &AudioEvent, peak: f32, now: Instant) -> bool {
        match event {
            AudioEvent::EngineLate { .. } => peak > BUSY,
            AudioEvent::Xrun {
                endpoint: Endpoint::Mix(_),
                count,
            } => {
                self.gaps.push_back((now, *count));
                let is_old = |at: Instant| now.saturating_duration_since(at) > TROUBLE_TIME;
                while self.gaps.front().is_some_and(|(at, _)| is_old(*at)) {
                    self.gaps.pop_front();
                }
                let gaps: u64 = self.gaps.iter().map(|(_, count)| count).sum();
                gaps >= TROUBLE && peak > BUSY
            }
            _ => false,
        }
    }
}

/// A part of a command's id: "alien-queen".
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_owned()
}

/// Where these effects are in a chain: the last place where they follow each other.
fn find_effects(chain: &[EffectKind], wanted: &[EffectKind]) -> Option<usize> {
    if wanted.is_empty() {
        return None;
    }
    chain
        .windows(wanted.len())
        .rposition(|window| window == wanted)
}

/// Writes the file on a thread of its own, which ends with the voice changer.
fn spawn_writer(file: PathBuf, can_save: bool, diagnostics: Diagnostics) -> Sender<Write> {
    let report = {
        let diagnostics = diagnostics.clone();
        let file = file.clone();
        move |error: &dyn std::fmt::Display| {
            let problem = format!("the voice will be forgotten when the application ends: {error}");
            let fix = format!("Make sure that {} can be written.", file.display());
            let found = Diagnostic::warning(ServiceId::Audio, NOT_SAVED, problem);
            diagnostics.report(found.with_fix(fix));
        }
    };
    let failed = report.clone();
    let (writer, orders) = flume::unbounded::<Write>();
    let spawned = std::thread::Builder::new()
        .name("voice file".into())
        .spawn(move || {
            for order in orders {
                match order {
                    // A damaged file is there that must not be lost.
                    Write::Save(_) if !can_save => {}
                    Write::Save(saved) => match save_json(&file, &saved) {
                        Ok(()) => diagnostics.clear(ServiceId::Audio, NOT_SAVED),
                        Err(error) => failed(&error),
                    },
                    // Whoever asked may have given up.
                    Write::Flush(done) => drop(done.send(())),
                }
            }
        });
    if let Err(error) = spawned {
        report(&error);
    }
    writer
}

/// Follows the mixer until `ended`: what the user does to the effects of the voice by hand, the channels that
/// come and go, and whether the mixer keeps up.
fn spawn_follower(
    voice: &VoiceChanger,
    commands: &CommandRegistry,
    ended: Receiver<()>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let news = voice.0.audio.subscribe();
    let inner = Arc::downgrade(&voice.0);
    let mut commands = ChannelCommands {
        registry: commands.clone(),
        known: HashMap::new(),
    };
    let body = move || {
        let mut watch = LoadWatch::default();
        loop {
            let next = Selector::new()
                .recv(&ended, |_| None)
                .recv(&news, Result::ok)
                .wait();
            let (Some(news), Some(inner)) = (next, inner.upgrade()) else {
                return;
            };
            let voice = VoiceChanger(inner);
            match news {
                AudioNews::ChainChanged(target) => voice.follow(target),
                AudioNews::MixerChanged => {
                    if let Ok(config) = voice.0.audio.config() {
                        voice.forget_removed(&config);
                        commands.sync(&voice, &config);
                    }
                }
                AudioNews::Engine(event) => voice.watch(&mut watch, &event),
                AudioNews::EngineRestarted
                | AudioNews::OutputsChanged
                | AudioNews::ChainMoved(_) => {}
            }
        }
    };
    std::thread::Builder::new()
        .name("voice changer".into())
        .spawn(body)
}

impl VoiceChanger {
    pub(super) fn new(
        paths: &Paths,
        audio: &Audio,
        diagnostics: &Diagnostics,
        notifier: &Notifier,
    ) -> Self {
        Self(Arc::new(Inner {
            audio: audio.clone(),
            diagnostics: diagnostics.clone(),
            notifier: notifier.clone(),
            file: paths.config_dir.join("voice-channels.json"),
            former_file: paths.config_dir.join("voice.json"),
            presets: voice_presets(),
            writer: OnceLock::new(),
            state: Mutex::default(),
            changes: Bus::with_capacity(16),
        }))
    }

    /// Reads the file and registers the commands. Before the mixer starts, so that the voice is known
    /// when its chains are, and the last change is written after the mixer has ended.
    pub(super) fn start(&self, commands: &CommandRegistry, lifecycle: &Lifecycle) {
        let Inner {
            file, diagnostics, ..
        } = &*self.0;
        let (saved, can_save) = self.load();
        let is_former = can_save && !file.exists() && self.0.former_file.exists();
        let writer = spawn_writer(file.clone(), can_save, diagnostics.clone());
        if self.0.writer.set(writer).is_err() {
            log::warn!("the voice changer was started twice");
            return;
        }
        {
            let mut state = self.lock();
            *state = State::read(saved);
            self.tell_mixer(&state);
            if is_former {
                // From now on only the new file counts, whatever an older version writes into its own.
                self.save(&state);
            }
        }
        register(commands, self);
        let (quit, ended) = flume::bounded::<()>(0);
        let follower = spawn_follower(self, commands, ended);
        if let Err(error) = &follower {
            // The chain is read again before every change, so only the pages are late.
            log::error!("the voice changer does not follow the mixer: {error}");
        }
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Audio, STOP_LIMIT, move || {
            drop(quit);
            if follower.is_ok_and(|follower| follower.join().is_err()) {
                log::error!("the thread of the voice changer panicked");
            }
            this.flush();
        });
    }

    /// What was saved, and whether something may be saved in its place.
    fn load(&self) -> (Saved, bool) {
        let Inner {
            file,
            former_file,
            diagnostics,
            ..
        } = &*self.0;
        const LOST: &str = "The voice changer started without your voice";
        let keep = |file, reason: &dyn std::fmt::Display| {
            let can_save = diagnostics.keep_damaged(ServiceId::Audio, file, reason, LOST);
            (Saved::default(), can_save)
        };
        let saved: Value = match load_json(file) {
            Ok(saved) => saved,
            Err(error) if error.is_not_found() => {
                return match load_json::<Former>(former_file) {
                    Ok(former) => (former.into(), true),
                    Err(error) if error.is_not_found() => (Saved::default(), true),
                    // Nothing is written there in any case.
                    Err(error) => (keep(former_file, &error).0, true),
                };
            }
            Err(error) => return keep(file, &error),
        };
        let version = saved.get("version").and_then(Value::as_u64);
        if version.is_some_and(|version| version > VERSION) {
            let problem = "The voice changer started without your voice, because its file is from a newer \
                           version of Rizzy Deck. Changes to the voice are not saved";
            let fix = format!(
                "Use the newer version, or move {} away and start Rizzy Deck again.",
                file.display()
            );
            let found = Diagnostic::warning(ServiceId::Audio, NEWER, problem);
            diagnostics.report(found.with_fix(fix));
            return (Saved::default(), false);
        }
        match serde_json::from_value(saved) {
            Ok(saved) => (saved, true),
            Err(error) => keep(file, &error),
        }
    }

    /// Whether this problem is one of the voice changer, and not of the rest of the mixer.
    pub fn owns(problem: &Diagnostic) -> bool {
        let is_own_file = || {
            let name = problem.damaged_file().and_then(|file| file.file_name());
            name.is_some_and(|name| {
                let name = name.to_string_lossy();
                name.starts_with("voice.") || name.starts_with("voice-channels.")
            })
        };
        problem.service == ServiceId::Audio
            && ([NOT_SAVED, NEWER, LOAD].contains(&problem.key.as_str()) || is_own_file())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    /// Every voice there is.
    pub fn presets(&self) -> &[ChainPreset] {
        &self.0.presets
    }

    fn preset(&self, name: &str) -> Option<&ChainPreset> {
        let wanted = slug(name);
        let mut presets = self.0.presets.iter();
        presets.find(|preset| slug(&preset.name) == wanted)
    }

    /// A message after every change of the voice or its channels. The effects of a channel can be switched
    /// off as a whole, and its voice with them: that is [`AudioNews::ChainChanged`].
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.changes.subscribe()
    }

    /// The channels that can have a voice, in the order of the mixer, with their names.
    pub fn channels(&self) -> Vec<(ChannelId, String)> {
        let config = self.0.audio.config().unwrap_or_default();
        let channels = config.channels.into_iter();
        let channels = channels.filter(|channel| !channel.source.is_outside());
        channels.map(|channel| (channel.id, channel.name)).collect()
    }

    /// Those of them that record a microphone.
    pub fn microphones(&self) -> Vec<(ChannelId, String)> {
        let mut channels = self.channels();
        channels.retain(|(id, _)| self.0.audio.is_microphone(*id));
        channels
    }

    /// The channel of the user's own voice: the microphone that the voice is on in, or was last, or else the
    /// first one.
    pub fn channel(&self) -> Option<ChannelId> {
        self.own_channel(&self.lock())
    }

    fn own_channel(&self, state: &State) -> Option<ChannelId> {
        let microphones = self.microphones();
        let ids = || microphones.iter().map(|(id, _)| *id);
        (ids().find(|id| state.on.contains_key(id)))
            .or_else(|| ids().find(|id| state.used.contains(id)))
            .or_else(|| ids().next())
    }

    /// The voice of all channels, whether it is on or not.
    pub fn chosen(&self) -> String {
        self.chosen_preset(&self.lock()).name.clone()
    }

    /// The first one if there is none, or none any more.
    fn chosen_preset(&self, state: &State) -> &ChainPreset {
        let chosen = state.chosen.as_deref();
        let chosen = chosen.and_then(|name| self.preset(name));
        chosen.unwrap_or(&self.0.presets[0])
    }

    /// The channels that the voice is in, also where the user switched off all effects: a microphone first,
    /// because the user waits for that most, and then in the order of the mixer.
    fn placed(&self, state: &State) -> Vec<ChannelId> {
        let mut channels: Vec<ChannelId> = (self.channels().into_iter())
            .map(|(id, _)| id)
            .filter(|id| state.on.contains_key(id))
            .collect();
        channels.sort_by_key(|id| !self.0.audio.is_microphone(*id));
        channels
    }

    /// Those of [`Self::placed`] where it can be heard.
    fn heard(&self, state: &mut State) -> Vec<ChannelId> {
        let mut channels = self.placed(state);
        channels.retain(|id| self.is_heard_in(state, *id));
        self.settle(state);
        channels
    }

    fn is_heard_in(&self, state: &mut State, id: ChannelId) -> bool {
        let Some(placed) = state.on.get_mut(&id) else {
            return false;
        };
        let read = (self.0.audio).with_chain(ChainTarget::Channel(id), |chain| {
            !placed.adopt(chain).is_empty() && chain.is_enabled()
        });
        read.unwrap_or_default()
    }

    /// The channels where the voice is on.
    pub fn on_channels(&self) -> Vec<ChannelId> {
        self.heard(&mut self.lock())
    }

    /// Whether the voice is on in this channel.
    pub fn is_on(&self, id: ChannelId) -> bool {
        self.voice_of(id).is_some()
    }

    /// The voice that is on in this channel: another than the [chosen](Self::chosen) one if there was no room
    /// for that.
    pub fn voice_of(&self, id: ChannelId) -> Option<String> {
        self.voice_in(id).map(|voice| voice.name)
    }

    /// The same, and whether it stays there. A channel that only waits for the chosen voice does not keep
    /// its own.
    pub fn voice_in(&self, id: ChannelId) -> Option<ChannelVoice> {
        let mut state = self.lock();
        let is_on = self.is_heard_in(&mut state, id);
        self.settle(&mut state);
        let placed = state.on.get(&id).filter(|_| is_on)?;
        let voice = &placed.applied.voice;
        // As it is written down: it may be one that there is no more.
        let chosen = state.chosen.as_ref().unwrap_or(voice);
        let is_kept = voice != chosen && !state.waiting.contains(&id);
        let name = voice.clone();
        Some(ChannelVoice { name, is_kept })
    }

    /// How much later a sound comes out of a channel with this voice, once the mixer runs. It makes the
    /// effects for that, so do not ask while drawing.
    pub fn latency(&self, preset: &ChainPreset) -> Option<Duration> {
        let mixer = self.0.audio.mixer().ok()?;
        Some(preset.latency(spec_for(mixer.format())))
    }

    /// The name of the voice that is on, in whichever channel.
    pub fn current(&self) -> Option<String> {
        let mut state = self.lock();
        let heard = self.heard(&mut state);
        let voices = || heard.iter().filter_map(|id| state.on.get(id));
        let voices = || voices().map(|placed| &placed.applied.voice);
        let chosen = voices().find(|voice| state.chosen.as_ref() == Some(*voice));
        chosen.or_else(|| voices().next()).cloned()
    }

    /// The effects of the voice in this chain. They must not be saved with a preset.
    pub fn nodes(&self, target: ChainTarget) -> Vec<NodeId> {
        let mut state = self.lock();
        let ChainTarget::Channel(id) = target else {
            return Vec::new();
        };
        let Some(placed) = state.on.get_mut(&id) else {
            return Vec::new();
        };
        let nodes = (self.0.audio).with_chain(target, |chain| placed.adopt(chain));
        self.settle(&mut state);
        nodes.unwrap_or_default()
    }

    /// Follows what the user did to the effects of the voice by hand.
    fn follow(&self, target: ChainTarget) {
        self.nodes(target);
    }

    /// Forgets the channels that are gone, which took their effects along.
    fn forget_removed(&self, config: &MixerConfig) {
        let mut state = self.lock();
        let before = (state.on.len(), state.used.len());
        state.on.retain(|id, _| config.channel(*id).is_some());
        state.used.retain(|id| config.channel(*id).is_some());
        if (state.on.len(), state.used.len()) != before {
            self.save(&state);
        }
    }

    /// Tells the user when the sound breaks up, if voices may be the reason.
    fn watch(&self, watch: &mut LoadWatch, event: &AudioEvent) {
        let Ok(mixer) = self.0.audio.mixer() else {
            return;
        };
        if watch.saw(event, mixer.peak_load(), Instant::now()) && !self.on_channels().is_empty() {
            let problem = "The sound breaks up: the mixer cannot keep up.";
            let fix = "Turn the voice changer off on some channels, or choose a simpler voice.";
            let found = Diagnostic::warning(ServiceId::Audio, LOAD, problem);
            self.0.diagnostics.report(found.with_fix(fix));
        }
    }

    /// Says so if the mixer had little time left before it got more to do. Never a reason to refuse a voice:
    /// something else that the computer does can look the same.
    fn warn_if_busy(&self) {
        let mixer = self.0.audio.mixer();
        if mixer.is_ok_and(|mixer| mixer.peak_load() > BUSY) {
            let notice = Notice::new(
                Level::Warning,
                "The mixer is close to its limit",
                "If the sound breaks up, turn the voice changer off on a channel.",
            );
            self.0.notifier.show(notice.with_tag(LOAD));
        }
    }

    /// Writes down what [`Placed::adopt`] noticed. A voice without effects is off.
    fn settle(&self, state: &mut State) {
        let changed = state.on.iter_mut().filter_map(|(id, placed)| {
            std::mem::take(&mut placed.changed).then_some((*id, placed.applied.effects.is_empty()))
        });
        let changed: Vec<(ChannelId, bool)> = changed.collect();
        if changed.is_empty() {
            return;
        }
        for (id, is_empty) in changed {
            if is_empty && let Err(error) = self.take_off(state, id) {
                log::warn!("the rest of the voice was not taken off: {error}");
            }
        }
        self.save(state);
    }

    /// Replaces the effects of a chain, except those of the voice, which stay behind them.
    pub fn replace_others(
        &self,
        target: ChainTarget,
        slots: &[ChainSlot],
    ) -> Result<(), VoiceError> {
        let mut state = self.lock();
        let mut placed = match target {
            ChainTarget::Channel(id) => state.on.get_mut(&id),
            ChainTarget::Mix(_) => None,
        };
        let has_room = self.0.audio.with_chain(target, |chain| {
            let voice = (placed.as_deref_mut()).map_or_else(Vec::new, |placed| placed.adopt(chain));
            if voice.len() + slots.len() > MAX_EFFECTS {
                return false;
            }
            let mut all = slots.to_vec();
            let own = chain.nodes().iter().filter(|node| voice.contains(&node.id));
            all.extend(own.map(|node| ChainSlot {
                effect: node.config.clone(),
                bypassed: node.bypassed,
            }));
            let Ok(nodes) = chain.replace_all(&all) else {
                return false;
            };
            if let Some(placed) = placed {
                placed.nodes = Some(nodes[slots.len()..].to_vec());
                // The new effects are wanted, voice or not.
                placed.bypassed = Some(Vec::new());
                placed.applied.bypassed.clear();
                placed.applied.was_off = false;
                placed.changed = true;
            }
            chain.set_enabled(true);
            true
        })?;
        self.settle(&mut state);
        match has_room {
            true => Ok(()),
            false => Err(self.full(target)),
        }
    }

    /// Puts an effect back in its place that was removed by hand. One of the voice is one again,
    /// unless the voice is off by now; then it is an effect as every other.
    pub fn put_back(
        &self,
        target: ChainTarget,
        at: usize,
        slot: ChainSlot,
        of_voice: bool,
    ) -> Result<NodeId, VoiceError> {
        let mut state = self.lock();
        let mut placed = match target {
            ChainTarget::Channel(id) => state.on.get_mut(&id),
            ChainTarget::Mix(_) => None,
        };
        let id = self.0.audio.with_chain(target, |chain| {
            let mut voice =
                (placed.as_deref_mut()).map_or_else(Vec::new, |placed| placed.adopt(chain));
            let count = chain.nodes().len();
            // Every other effect stays in front of those of the voice.
            let first = (chain.nodes().iter()).position(|node| voice.contains(&node.id));
            let placed = placed.filter(|_| of_voice);
            let at = match first {
                Some(first) if placed.is_some() => at.clamp(first, count),
                Some(first) => at.min(first),
                None => at.min(count),
            };
            let id = chain.insert(at, slot).ok()?;
            if let Some(placed) = placed {
                voice.insert(first.map_or(0, |first| at - first), id);
                placed.nodes = Some(voice);
                placed.adopt(chain);
            }
            Some(id)
        })?;
        self.settle(&mut state);
        id.ok_or_else(|| self.full(target))
    }

    /// There is no room in this chain.
    fn full(&self, target: ChainTarget) -> VoiceError {
        VoiceError::Full(match target {
            ChainTarget::Channel(id) => vec![self.name_of(id)],
            ChainTarget::Mix(_) => vec!["The mix".into()],
        })
    }

    fn name_of(&self, id: ChannelId) -> String {
        let config = self.0.audio.config().unwrap_or_default();
        let name = config.channel(id).map(|channel| channel.name.clone());
        name.unwrap_or_else(|| "The channel".into())
    }

    /// Takes the effects of the voice out of a channel.
    fn take_off(&self, state: &mut State, id: ChannelId) -> Result<(), VoiceError> {
        state.waiting.retain(|waiting| *waiting != id);
        let Some(placed) = state.on.get_mut(&id) else {
            return Ok(());
        };
        let config = self.0.audio.config().map_err(AudioServiceError::from)?;
        // A channel that is gone took them along.
        if config.channel(id).is_some() {
            (self.0.audio).with_chain(ChainTarget::Channel(id), |chain| {
                for id in placed.adopt(chain) {
                    // Cannot fail: it was found a moment ago.
                    let _ = chain.remove(id);
                }
                if placed.applied.was_off {
                    chain.set_enabled(false);
                }
                placed.restore(chain);
            })?;
        }
        state.on.remove(&id);
        if state.on.is_empty() {
            state.used = vec![id];
        }
        // It may be better now. If not, the mixer says so again.
        self.0.diagnostics.clear(ServiceId::Audio, LOAD);
        Ok(())
    }

    /// Puts a voice on in a channel, in place of the one that is there. False if there is no room. `wakes`
    /// says whether it should be heard also if the user switched off the effects there.
    fn put_on(
        &self,
        state: &mut State,
        id: ChannelId,
        preset: &ChainPreset,
        wakes: bool,
    ) -> Result<bool, VoiceError> {
        state.waiting.retain(|waiting| *waiting != id);
        let known = state.on.get(&id).cloned();
        let is_new = known.is_none();
        let mut placed = known.unwrap_or_default();
        let is_on = (self.0.audio).with_chain(ChainTarget::Channel(id), |chain| {
            placed.put_on(chain, preset, is_new, wakes)
        })?;
        if is_on {
            placed.changed = false;
            state.on.insert(id, placed);
        }
        Ok(is_on)
    }

    /// Whether the effects of a voice fit into a channel in which there is one.
    fn has_room(
        &self,
        state: &mut State,
        id: ChannelId,
        preset: &ChainPreset,
    ) -> Result<bool, VoiceError> {
        let Some(placed) = state.on.get_mut(&id) else {
            return Ok(false);
        };
        let others = (self.0.audio).with_chain(ChainTarget::Channel(id), |chain| {
            let voice = placed.adopt(chain).len();
            chain.nodes().len() - voice
        })?;
        Ok(others + preset.effects.len() <= MAX_EFFECTS)
    }

    /// Lets the mixer know where noise of a voice may have to end.
    fn tell_mixer(&self, state: &State) {
        let channels = state.on.keys().copied().collect();
        self.0.audio.set_voiced(channels);
    }

    fn save(&self, state: &State) {
        self.tell_mixer(state);
        if let Some(writer) = self.0.writer.get() {
            // Fails only when the thread could not be started, which was reported.
            let _ = writer.send(Write::Save(state.saved()));
        }
        self.0.changes.publish(());
    }

    /// Waits until everything is written.
    pub fn flush(&self) {
        let Some(writer) = self.0.writer.get() else {
            return;
        };
        while self.spread_once() {}
        let (done, written) = flume::bounded(1);
        if writer.send(Write::Flush(done)).is_ok()
            && written.recv_timeout(Duration::from_secs(2)).is_err()
        {
            log::error!("the voice was not written in time");
        }
    }

    /// Changes the voice of every channel where it is on; the name may be written as in a command. If it is
    /// off, it comes on where it was last, or else on the first microphone.
    ///
    /// The first channel has it at once, a microphone if there is one, and the others one after the other
    /// ([`Self::subscribe`]). One that has no room for it keeps its voice, and the error names it.
    pub fn choose(&self, name: &str) -> Result<(), VoiceError> {
        let preset = self.preset(name);
        let preset = preset.ok_or_else(|| VoiceError::Unknown(name.to_owned()))?;
        let mut state = self.lock();
        let is_off = self.heard(&mut state).is_empty();
        self.apply(&mut state, preset, is_off)
    }

    /// Where the voice comes on after it was off everywhere.
    fn wanted(&self, state: &State) -> Result<Vec<ChannelId>, VoiceError> {
        let placed = self.placed(state);
        if !placed.is_empty() {
            return Ok(placed);
        }
        let channels = self.channels().into_iter().map(|(id, _)| id);
        let used: Vec<ChannelId> = channels.filter(|id| state.used.contains(id)).collect();
        if !used.is_empty() {
            return Ok(used);
        }
        let own = self.own_channel(state).ok_or(VoiceError::NoMicrophone)?;
        Ok(vec![own])
    }

    /// Gives every channel this voice, those where it is or, if it `is_off`, those where it was.
    fn apply(
        &self,
        state: &mut State,
        preset: &ChainPreset,
        is_off: bool,
    ) -> Result<(), VoiceError> {
        // So that a mixer that does not run is told from one without a microphone.
        self.0.audio.config().map_err(AudioServiceError::from)?;
        let channels = match is_off {
            true => self.wanted(state)?,
            false => self.placed(state),
        };
        state.waiting.clear();
        let mut has_first = false;
        let mut waiting = VecDeque::new();
        let mut full = Vec::new();
        let mut failed = None;
        for id in channels {
            let result = match has_first && !is_off {
                true => self.has_room(state, id, preset),
                false => self.put_on(state, id, preset, is_off),
            };
            match result {
                Ok(true) if has_first && !is_off => waiting.push_back(id),
                Ok(true) => has_first = true,
                Ok(false) => full.push(self.name_of(id)),
                Err(error) => {
                    failed.get_or_insert(error);
                }
            }
        }
        if has_first {
            state.chosen = Some(preset.name.clone());
            self.0.diagnostics.clear(ServiceId::Audio, LOAD);
        }
        state.waiting = waiting;
        self.save(state);
        self.spread(state);
        if is_off && has_first {
            self.warn_if_busy();
        }
        match failed {
            Some(error) => Err(error),
            None if !full.is_empty() => Err(VoiceError::Full(full)),
            None => Ok(()),
        }
    }

    /// Gives the channels that wait their voice, on a thread of its own.
    fn spread(&self, state: &mut State) {
        if state.is_spreading || state.waiting.is_empty() {
            return;
        }
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("voice of channels".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(SPREAD);
                    if !this.spread_once() {
                        let mut state = this.lock();
                        if state.waiting.is_empty() {
                            state.is_spreading = false;
                            return;
                        }
                    }
                }
            });
        match spawned {
            Ok(_) => state.is_spreading = true,
            Err(error) => {
                log::warn!("all channels get their voice at once: {error}");
                while self.give_next(state) {}
            }
        }
    }

    /// Gives the next channel its voice. False if none waits.
    fn spread_once(&self) -> bool {
        self.give_next(&mut self.lock())
    }

    fn give_next(&self, state: &mut State) -> bool {
        let Some(id) = state.waiting.pop_front() else {
            return false;
        };
        // It could be gone by now, but it cannot be off: it would not wait any more.
        if state.on.contains_key(&id) {
            let preset = self.chosen_preset(state);
            match self.put_on(state, id, preset, false) {
                Ok(true) => {}
                Ok(false) => log::warn!("{}", VoiceError::Full(vec![self.name_of(id)])),
                Err(error) => log::warn!("a channel keeps its voice: {error}"),
            }
            self.save(state);
        }
        true
    }

    /// Turns the voice off in every channel. [`Self::toggle_all`] brings it back in the same ones.
    pub fn off(&self) -> Result<(), VoiceError> {
        let mut state = self.lock();
        let heard = self.heard(&mut state);
        self.take_off_all(&mut state, heard)
    }

    fn take_off_all(&self, state: &mut State, heard: Vec<ChannelId>) -> Result<(), VoiceError> {
        let placed: Vec<ChannelId> = state.on.keys().copied().collect();
        if placed.is_empty() {
            return Ok(());
        }
        // Where the user switched all effects off there was no voice to hear, unless that is all there is.
        let used = if heard.is_empty() { &placed } else { &heard }.clone();
        let mut result = Ok(());
        for id in placed {
            let taken = self.take_off(state, id);
            result = result.and(taken);
        }
        if state.on.is_empty() {
            state.used = used;
        }
        self.save(state);
        result
    }

    /// Goes to the voice after the current one, and from the last to the first.
    pub fn next(&self) -> Result<(), VoiceError> {
        let current = self.current();
        let presets = &self.0.presets;
        let at = current.and_then(|name| presets.iter().position(|preset| preset.name == name));
        let next = at.map_or(0, |at| (at + 1) % presets.len());
        self.choose(&presets[next].name)
    }

    /// Turns the voice off in every channel, or on where it was last.
    pub fn toggle_all(&self) -> Result<(), VoiceError> {
        let mut state = self.lock();
        let heard = self.heard(&mut state);
        if heard.is_empty() {
            let preset = self.chosen_preset(&state);
            return self.apply(&mut state, preset, true);
        }
        self.take_off_all(&mut state, heard)
    }

    /// Turns the voice on or off in one channel.
    pub fn set_on(&self, id: ChannelId, on: bool) -> Result<(), VoiceError> {
        self.check(id)?;
        let mut state = self.lock();
        let result = match on {
            false => self.take_off(&mut state, id),
            true => {
                let preset = self.chosen_preset(&state);
                self.turn_on(&mut state, id, preset)
            }
        };
        self.save(&state);
        result
    }

    /// Changes the voice and turns it on in one channel. The others where it is on get it as well, but none
    /// where it only was, as [`Self::choose`] would do it.
    pub fn choose_for(&self, id: ChannelId, name: &str) -> Result<(), VoiceError> {
        let preset = self.preset(name);
        let preset = preset.ok_or_else(|| VoiceError::Unknown(name.to_owned()))?;
        self.check(id)?;
        let mut state = self.lock();
        let others = match self.heard(&mut state).is_empty() {
            true => Ok(()),
            false => self.apply(&mut state, preset, false),
        };
        let own = self.turn_on(&mut state, id, preset);
        self.save(&state);
        own.and(others)
    }

    /// Whether this channel can have a voice.
    fn check(&self, id: ChannelId) -> Result<(), VoiceError> {
        let config = self.0.audio.config().map_err(AudioServiceError::from)?;
        let channel = config.channel(id);
        let channel = channel.ok_or(AudioServiceError::Audio(AudioError::UnknownChannel(id)))?;
        match channel.source.is_outside() {
            true => Err(VoiceError::Outside),
            false => Ok(()),
        }
    }

    fn turn_on(
        &self,
        state: &mut State,
        id: ChannelId,
        preset: &ChainPreset,
    ) -> Result<(), VoiceError> {
        if !self.put_on(state, id, preset, true)? {
            return Err(VoiceError::Full(vec![self.name_of(id)]));
        }
        state.chosen = Some(preset.name.clone());
        self.warn_if_busy();
        Ok(())
    }

    /// Whether the user hears the own microphone.
    pub fn is_heard(&self) -> bool {
        let Some(channel) = self.channel() else {
            return false;
        };
        let config = self.0.audio.config();
        config.is_ok_and(|config| {
            config
                .channel(channel)
                .is_some_and(|channel| channel.hear_in_monitor())
        })
    }

    /// Lets the user hear the own microphone, or not.
    pub fn set_heard(&self, heard: bool) -> Result<(), VoiceError> {
        let channel = self.channel().ok_or(VoiceError::NoMicrophone)?;
        let mixer = self.0.audio.mixer().map_err(AudioServiceError::from)?;
        (mixer.set_hear_in_monitor(channel, heard)).map_err(AudioServiceError::from)?;
        self.0.changes.publish(());
        Ok(())
    }

    /// The command that chooses this voice.
    pub fn command(name: &str) -> CommandId {
        CommandId::new(format!("voice.set.{}", slug(name)))
    }

    /// Switches the voice of a channel for a command, and says so, since the user may not see the mixer.
    fn switch(&self, id: ChannelId, on: Option<bool>) -> Result<(), CommandError> {
        let on = on.unwrap_or_else(|| !self.is_on(id));
        self.set_on(id, on).map_err(CommandError::failed)?;
        let state = if on { "on" } else { "off" };
        let news = format!("Voice changer {state} for {}", self.name_of(id));
        let notice = Notice::new(Level::Info, news, "");
        self.0.notifier.show(notice.with_tag("voice"));
        Ok(())
    }
}

/// The commands of the channels, which follow the mixer.
struct ChannelCommands {
    registry: CommandRegistry,
    known: HashMap<CommandId, Command>,
}

impl ChannelCommands {
    /// Registers what is new or has another name, and removes those of channels that are gone.
    fn sync(&mut self, voice: &VoiceChanger, config: &MixerConfig) {
        let mut stale = std::mem::take(&mut self.known);
        let channels = config.channels.iter();
        for channel in channels.filter(|channel| !channel.source.is_outside()) {
            let id = CommandId::new(format!("voice.channel.{}.toggle", channel_key(channel)));
            let title = format!("Toggle Voice Changer on {}", channel.name);
            let command = Command::new(id.clone(), title)
                .with_category(category::VOICE)
                .with_subtitle("Mixer channel")
                .with_keywords(["voice", "mixer"])
                .with_icon("drama");
            if stale.remove(&id).as_ref() != Some(&command) {
                let (voice, channel) = (voice.clone(), channel.id);
                let handler = move |_: &Invocation| voice.switch(channel, None);
                self.registry.register(command.clone(), Arc::new(handler));
            }
            self.known.insert(id, command);
        }
        for id in stale.keys() {
            self.registry.unregister(id.as_str());
        }
    }
}

impl Drop for ChannelCommands {
    fn drop(&mut self) {
        for id in self.known.keys() {
            self.registry.unregister(id.as_str());
        }
    }
}

/// What `voice.set_channel` takes.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelArgs {
    channel: ChannelName,
    on: Option<bool>,
}

/// What `voice.set` takes.
#[derive(Deserialize)]
struct SetArgs {
    /// "Robot", or "alien-queen".
    name: String,
}

/// What a command does.
type Action = Box<dyn Fn(&VoiceChanger, &Invocation) -> Result<(), CommandError> + Send + Sync>;

fn register(commands: &CommandRegistry, voice: &VoiceChanger) {
    let add = |command: Command, action: Action| {
        let voice = voice.clone();
        let handler = move |invocation: &Invocation| action(&voice, invocation);
        commands.register(command.with_category(category::VOICE), Arc::new(handler));
    };
    add(
        Command::new("voice.set", "Set Voice")
            .with_subtitle("Needs the name of a voice")
            .with_icon("drama")
            .with_needed_args(),
        Box::new(|voice, invocation| {
            let args: SetArgs = invocation.parse_args().map_err(|_| {
                let names: Vec<String> = voice.presets().iter().map(|p| slug(&p.name)).collect();
                let example = r#"{"name": "robot"}"#;
                invocation.invalid_args(format!(
                    "it needs a name, such as {example}; the voices are {}",
                    names.join(", ")
                ))
            })?;
            voice.choose(&args.name).map_err(CommandError::failed)
        }),
    );
    add(
        Command::new("voice.set_channel", "Switch the Voice Changer on a Channel")
            .with_subtitle("Needs the name of a channel")
            .with_keywords(["mixer"])
            .with_icon("drama")
            .with_needed_args(),
        Box::new(|voice, invocation| {
            let refuse = |problem: &str| {
                let example = r#"{"channel": "Game", "on": true}"#;
                invocation.invalid_args(format!("{problem}; it needs a channel, such as {example}"))
            };
            let args: ChannelArgs =
                (invocation.parse_args()).map_err(|_| refuse("something is missing or unknown"))?;
            let config = voice.0.audio.config().map_err(CommandError::failed)?;
            let id = find_channel(args.channel, &config).map_err(|problem| refuse(&problem))?;
            voice.switch(id, args.on)
        }),
    );
    add(
        Command::new("voice.off", "Turn Voice Changer Off")
            .with_keywords(["voice", "normal", "reset"])
            .with_icon("mic"),
        Box::new(|voice, _| voice.off().map_err(CommandError::failed)),
    );
    add(
        Command::new("voice.toggle", "Toggle Voice Changer")
            .with_keywords(["voice"])
            .with_icon("drama"),
        Box::new(|voice, _| voice.toggle_all().map_err(CommandError::failed)),
    );
    add(
        Command::new("voice.next", "Next Voice")
            .with_keywords(["voice changer", "cycle"])
            .with_icon("skip-forward"),
        Box::new(|voice, _| voice.next().map_err(CommandError::failed)),
    );
    add(
        Command::new("voice.hear", "Toggle Hearing Yourself")
            .with_keywords(["voice", "monitor", "sidetone", "microphone"])
            .with_icon("headphones"),
        Box::new(|voice, _| {
            let heard = !voice.is_heard();
            voice.set_heard(heard).map_err(CommandError::failed)
        }),
    );
    for preset in voice.presets() {
        let name = preset.name.clone();
        add(
            Command::new(
                VoiceChanger::command(&preset.name),
                format!("Voice: {}", preset.name),
            )
            .with_subtitle(preset.description.clone())
            .with_keywords(["voice changer"])
            .with_icon("drama"),
            Box::new(move |voice, _| voice.choose(&name).map_err(CommandError::failed)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn slugs_are_parts_of_commands() {
        assert_eq!(slug("Alien Queen"), "alien-queen");
        assert_eq!(slug(" 8-bit!"), "8-bit");
        let mut seen = std::collections::BTreeSet::new();
        for preset in voice_presets() {
            assert!(
                VoiceChanger::command(&preset.name).is_well_formed(),
                "{}",
                preset.name
            );
            assert!(seen.insert(slug(&preset.name)), "{}", preset.name);
        }
    }

    fn former(text: &str) -> Saved {
        serde_json::from_str::<Former>(text).unwrap().into()
    }

    #[test]
    fn the_former_file_is_read_in_every_state() {
        let empty = Saved {
            version: VERSION,
            ..Saved::default()
        };
        assert_eq!(former("{}"), empty);

        let on = r#"{"voice": "Ghost", "last": "Ghost", "channel": 7, "applied_to": 7,
            "effects": ["pitch_shift", "limiter"], "was_off": true, "bypassed": [0, 2]}"#;
        let applied = Applied {
            voice: "Ghost".into(),
            effects: vec![EffectKind::PitchShift, EffectKind::Limiter],
            was_off: true,
            bypassed: vec![0, 2],
        };
        let expected = Saved {
            chosen: Some("Ghost".into()),
            channels: [(7, applied)].into(),
            ..empty.clone()
        };
        assert_eq!(former(on), expected);

        // Off, with and without a channel that the user chose.
        let off = former(r#"{"voice": null, "last": "Chipmunk", "channel": null}"#);
        assert_eq!(off.chosen.as_deref(), Some("Chipmunk"));
        assert!(off.used.is_empty() && off.channels.is_empty());
        let off = former(r#"{"last": "Chipmunk", "channel": 4}"#);
        assert_eq!(off.used, [ChannelId(4)]);

        // The first versions had no `last`. A voice that is gone has effects to take out all the same.
        let gone = former(r#"{"voice": "Gone", "applied_to": 1, "effects": ["robot"]}"#);
        assert_eq!(gone.chosen.as_deref(), Some("Gone"));
        assert_eq!(gone.channels[&1].voice, "Gone");
    }

    #[test]
    fn what_is_written_is_read_again() {
        let applied = Applied {
            voice: "Robot".into(),
            effects: vec![EffectKind::Robot],
            was_off: false,
            bypassed: vec![1],
        };
        let saved = Saved {
            version: VERSION,
            chosen: Some("Robot".into()),
            used: vec![ChannelId(3)],
            channels: [(1, applied.clone()), (12, applied)].into(),
        };
        let value = serde_json::to_value(&saved).unwrap();
        assert_eq!(value["channels"]["12"]["voice"], "Robot");
        assert_eq!(serde_json::from_value::<Saved>(value).unwrap(), saved);
        assert_eq!(State::read(saved.clone()).saved(), saved);
    }

    #[test]
    fn a_mixer_that_cannot_keep_up_is_noticed() {
        use deck_audio::MixId;
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let late = AudioEvent::EngineLate { blocks: 20 };
        let gap = |endpoint, count| AudioEvent::Xrun { endpoint, count };
        let output = Endpoint::Mix(MixId::Monitor);
        let mut watch = LoadWatch::default();
        assert!(watch.saw(&late, 1.2, start));
        assert!(!watch.saw(&late, 0.1, start), "the computer slept");

        assert!(!watch.saw(&gap(output, 2), 0.9, start));
        assert!(!watch.saw(&gap(output, 1), 0.9, at(11)), "long after");
        assert!(!watch.saw(&gap(output, 1), 0.9, at(12)));
        assert!(!watch.saw(&gap(output, 1), 0.3, at(13)), "the device");
        assert!(watch.saw(&gap(output, 1), 0.9, at(14)));
        let input = Endpoint::Channel(ChannelId(1));
        assert!(!watch.saw(&gap(input, 9), 0.9, at(15)));
        assert!(!watch.saw(&AudioEvent::EngineFailed, 0.9, at(15)));
    }

    #[test]
    fn an_error_names_the_channels() {
        let full = |names: &[&str]| {
            VoiceError::Full(names.iter().map(|name| (*name).to_owned()).collect()).to_string()
        };
        assert_eq!(
            full(&["Game"]),
            "Game has too many effects. Remove some to make room for the voice."
        );
        assert!(full(&["Game", "Music", "System"]).starts_with("Game, Music and System have too"));
    }

    #[test]
    fn a_voice_is_found_behind_the_users_own_effects() {
        use EffectKind::{Gain, Gate, Limiter, Robot};
        let chain = [Gate, Limiter, Robot, Limiter];
        assert_eq!(find_effects(&chain, &[Robot, Limiter]), Some(2));
        // The last place counts, because a voice is put at the end.
        assert_eq!(find_effects(&chain, &[Limiter]), Some(3));
        assert_eq!(find_effects(&chain, &[Gain]), None);
        assert_eq!(find_effects(&chain, &[]), None);
    }

    #[test]
    fn its_problems_are_told_from_those_of_the_mixer() {
        let folder = tempfile::tempdir().unwrap();
        for (name, is_own) in [
            ("voice.json", true),
            ("voice-channels.json", true),
            ("mixer.json", false),
        ] {
            let diagnostics = Diagnostics::default();
            let file = folder.path().join(name);
            std::fs::write(&file, "{").unwrap();
            // Set aside first, and then it is not there to be renamed.
            for _ in 0..2 {
                diagnostics.keep_damaged(ServiceId::Audio, &file, &"no end", "It is new");
            }
            let list = diagnostics.list();
            let found = list
                .iter()
                .filter(|found| VoiceChanger::owns(found) == is_own);
            assert_eq!(found.count(), 2, "{name}: {list:?}");
        }
        let of = |service, key: &str| VoiceChanger::owns(&Diagnostic::warning(service, key, "x"));
        for own in [NOT_SAVED, NEWER, LOAD] {
            assert!(of(ServiceId::Audio, own));
        }
        assert!(!of(ServiceId::Audio, "save"));
        assert!(!of(ServiceId::Shortcuts, NOT_SAVED));
    }
}
