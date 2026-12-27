//! The voice changer: puts the effects of a voice at the end of the microphone's chain, and takes
//! them away again without touching the rest.
//!
//! The mixer saves the chain by itself. What belongs to the voice in it is written down here, in
//! `voice.json`, so that the voice is still known, and can be taken off, after a restart.

use super::audio::{Audio, AudioNews, AudioServiceError, ChainTarget};
use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceId, lock};
use super::{Lifecycle, STOP_LIMIT};
use deck_audio::{ChannelId, SourceConfig};
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandError, CommandId, CommandRegistry, Invocation, category};
use deck_core::flume::{self, Receiver, Sender};
use deck_core::fs::{load_json, save_json};
use deck_core::paths::Paths;
use deck_dsp::{
    ChainHandle, ChainPreset, ChainSlot, EffectKind, MAX_EFFECTS, NodeId, voice_presets,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

/// Why the voice was not changed.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    /// The mixer does not run, or refused.
    #[error(transparent)]
    Audio(#[from] AudioServiceError),
    /// There is no such preset.
    #[error("there is no voice \"{0}\"")]
    Unknown(String),
    /// No channel records a microphone.
    #[error("no channel records a microphone; add one in the mixer")]
    NoMicrophone,
    /// The microphone has too many effects already.
    #[error("the microphone has too many effects; remove some to make room for the voice")]
    Full,
}

/// What is written down.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The voice that is on.
    voice: Option<String>,
    /// The last one that was on, for the switch.
    last: Option<String>,
    /// The channel it changes, if the user chose one.
    channel: Option<ChannelId>,
    /// The channel it is in now.
    applied_to: Option<ChannelId>,
    /// Its effects, to find them again.
    effects: Vec<EffectKind>,
    /// The effects of the channel were switched off before the voice came.
    was_off: bool,
    /// The places of the user's own effects that are bypassed meanwhile, so that the voice does not
    /// bring them back.
    bypassed: Vec<usize>,
}

#[derive(Default)]
struct State {
    saved: Saved,
    /// The effects of the voice, once they were found in the chain.
    nodes: Option<Vec<NodeId>>,
    /// The effects at the places in [`Saved::bypassed`], once they were looked up.
    bypassed: Option<Vec<NodeId>>,
    /// `saved` is not written down yet.
    changed: bool,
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
    file: PathBuf,
    presets: Vec<ChainPreset>,
    /// Set by [`VoiceChanger::start`].
    writer: OnceLock<Sender<Write>>,
    state: Mutex<State>,
    changes: Bus<()>,
}

/// The voice changer. Clones share it; any thread may use it. No voice is known, and none is saved,
/// before [`Services::start`](super::Services::start).
#[derive(Clone)]
pub struct VoiceChanger(Arc<Inner>);

/// The key of the problem that the file cannot be written.
const NOT_SAVED: &str = "voice";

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

/// Finds the effects of the voice in the chain after a restart, and notices when the user took some
/// of them out or moved something. [`VoiceChanger::settle`] comes afterwards.
fn adopt(state: &mut State, chain: &ChainHandle) -> Vec<NodeId> {
    let nodes = chain.nodes();
    let found = match state.nodes.take() {
        // The user may have removed some of them.
        Some(known) => known
            .into_iter()
            .filter(|id| nodes.iter().any(|node| node.id == *id))
            .collect(),
        None => {
            let kinds: Vec<EffectKind> = nodes.iter().map(|node| node.config.kind()).collect();
            let wanted = &state.saved.effects;
            find_effects(&kinds, wanted).map_or_else(Vec::new, |at| {
                nodes[at..at + wanted.len()]
                    .iter()
                    .map(|node| node.id)
                    .collect()
            })
        }
    };
    state.nodes = Some(found.clone());

    let place = |id: &NodeId| nodes.iter().position(|node| node.id == *id);
    let bypassed = match state.bypassed.take() {
        Some(known) => known,
        None => (state.saved.bypassed.iter())
            .filter_map(|at| Some(nodes.get(*at)?.id))
            .collect(),
    };
    let places: Vec<usize> = bypassed.iter().filter_map(place).collect();
    state.bypassed = Some(bypassed);
    let effects: Vec<EffectKind> = (found.iter())
        .filter_map(|id| Some(nodes[place(id)?].config.kind()))
        .collect();
    if state.saved.effects != effects || state.saved.bypassed != places {
        state.saved.effects = effects;
        state.saved.bypassed = places;
        state.changed = true;
    }
    found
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

/// Follows what the user does to the effects of the voice by hand, on a thread that ends with the
/// voice changer.
fn spawn_follower(voice: &VoiceChanger) {
    let news = voice.0.audio.subscribe();
    let inner = Arc::downgrade(&voice.0);
    let spawned = std::thread::Builder::new()
        .name("voice changer".into())
        .spawn(move || {
            for news in news {
                let Some(inner) = Weak::upgrade(&inner) else {
                    return;
                };
                if let AudioNews::ChainChanged(target) = news {
                    VoiceChanger(inner).follow(target);
                }
            }
        });
    if let Err(error) = spawned {
        // The chain is read again before every change, so only the pages are late.
        log::error!("the voice changer does not follow the effects: {error}");
    }
}

impl VoiceChanger {
    pub(super) fn new(paths: &Paths, audio: &Audio, diagnostics: &Diagnostics) -> Self {
        Self(Arc::new(Inner {
            audio: audio.clone(),
            diagnostics: diagnostics.clone(),
            file: paths.config_dir.join("voice.json"),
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
        let mut can_save = true;
        match load_json::<Saved>(file) {
            Ok(saved) => self.lock().saved = saved,
            Err(error) if error.is_not_found() => {}
            Err(error) => {
                let lost = "The voice changer started without your voice";
                can_save = diagnostics.keep_damaged(ServiceId::Audio, file, &error, lost);
            }
        }
        let writer = spawn_writer(file.clone(), can_save, diagnostics.clone());
        if self.0.writer.set(writer).is_err() {
            log::warn!("the voice changer was started twice");
            return;
        }
        spawn_follower(self);
        register(commands, self);
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Audio, STOP_LIMIT, move || this.flush());
    }

    /// Whether this problem is one of the voice changer, and not of the rest of the mixer.
    pub fn owns(problem: &Diagnostic) -> bool {
        let is_own_file = || {
            let name = problem.damaged_file().and_then(|file| file.file_name());
            name.is_some_and(|name| name.to_string_lossy().starts_with("voice."))
        };
        problem.service == ServiceId::Audio && (problem.key == NOT_SAVED || is_own_file())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    /// Every voice there is.
    pub fn presets(&self) -> &[ChainPreset] {
        &self.0.presets
    }

    /// A message after every change of the voice or its channel.
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.changes.subscribe()
    }

    /// The channels that record a microphone, with their names.
    pub fn channels(&self) -> Vec<(ChannelId, String)> {
        let channels = self.0.audio.config().map(|config| config.channels);
        channels
            .unwrap_or_default()
            .into_iter()
            .filter(|channel| {
                matches!(channel.source, SourceConfig::Device { .. })
                    && self.0.audio.app_channel(channel.id).is_none()
            })
            .map(|channel| (channel.id, channel.name))
            .collect()
    }

    /// The channel whose voice is changed.
    pub fn channel(&self) -> Option<ChannelId> {
        let saved = self.lock().saved.clone();
        self.pick(&saved)
    }

    /// The channel that was chosen, or else the one the voice is in, or else the first microphone.
    fn pick(&self, saved: &Saved) -> Option<ChannelId> {
        let channels = self.channels();
        let exists = |id: &ChannelId| channels.iter().any(|(channel, _)| channel == id);
        (saved.channel.filter(exists))
            .or_else(|| saved.applied_to.filter(exists))
            .or_else(|| channels.first().map(|(channel, _)| *channel))
    }

    /// The name of the voice that is on.
    pub fn current(&self) -> Option<String> {
        let mut state = self.lock();
        let voice = state.saved.voice.clone()?;
        let channel = state.saved.applied_to?;
        let mut nodes = Vec::new();
        self.0
            .audio
            .with_chain(ChainTarget::Channel(channel), |chain| {
                let found = adopt(&mut state, chain);
                if chain.is_enabled() {
                    nodes = found;
                }
            })
            .ok()?;
        self.settle(&mut state);
        (!nodes.is_empty()).then_some(voice)
    }

    /// The effects of the voice in this chain. They must not be saved with a preset.
    pub fn nodes(&self, target: ChainTarget) -> Vec<NodeId> {
        let mut state = self.lock();
        match state.saved.applied_to {
            Some(channel) if ChainTarget::Channel(channel) == target => {}
            _ => return Vec::new(),
        }
        let nodes = (self.0.audio).with_chain(target, |chain| adopt(&mut state, chain));
        self.settle(&mut state);
        nodes.unwrap_or_default()
    }

    /// Follows what the user did to the effects of the voice by hand.
    fn follow(&self, target: ChainTarget) {
        let is_changed = self.lock().saved.applied_to.map(ChainTarget::Channel) == Some(target);
        if is_changed {
            self.nodes(target);
        }
    }

    /// Writes down what [`adopt`] noticed. A voice without effects is off.
    fn settle(&self, state: &mut State) {
        if !std::mem::take(&mut state.changed) {
            return;
        }
        if state.saved.effects.is_empty()
            && state.saved.applied_to.is_some()
            && let Err(error) = self.take_off(state)
        {
            log::warn!("the rest of the voice was not taken off: {error}");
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
        let is_changed = state.saved.applied_to.map(ChainTarget::Channel) == Some(target);
        self.0.audio.with_chain(target, |chain| {
            let voice = match is_changed {
                true => adopt(&mut state, chain),
                false => Vec::new(),
            };
            if voice.len() + slots.len() > MAX_EFFECTS {
                return Err(VoiceError::Full);
            }
            let mut all = slots.to_vec();
            all.extend(
                chain
                    .nodes()
                    .iter()
                    .filter(|node| voice.contains(&node.id))
                    .map(|node| ChainSlot {
                        effect: node.config.clone(),
                        bypassed: node.bypassed,
                    }),
            );
            let nodes = chain.replace_all(&all).map_err(|_| VoiceError::Full)?;
            if is_changed {
                state.nodes = Some(nodes[slots.len()..].to_vec());
                // The new effects are wanted, voice or not.
                state.bypassed = Some(Vec::new());
                state.saved.bypassed.clear();
                state.saved.was_off = false;
                state.changed = true;
            }
            chain.set_enabled(true);
            Ok(())
        })??;
        self.settle(&mut state);
        Ok(())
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
        let is_changed = state.saved.applied_to.map(ChainTarget::Channel) == Some(target);
        let id = self.0.audio.with_chain(target, |chain| {
            let mut voice = match is_changed {
                true => adopt(&mut state, chain),
                false => Vec::new(),
            };
            let count = chain.nodes().len();
            // Every other effect stays in front of those of the voice.
            let first = (chain.nodes().iter()).position(|node| voice.contains(&node.id));
            let of_voice = of_voice && is_changed;
            let at = match first {
                Some(first) if of_voice => at.clamp(first, count),
                Some(first) => at.min(first),
                None => at.min(count),
            };
            let id = chain.insert(at, slot).map_err(|_| VoiceError::Full)?;
            if of_voice {
                voice.insert(first.map_or(0, |first| at - first), id);
                state.nodes = Some(voice);
                adopt(&mut state, chain);
            }
            Ok::<_, VoiceError>(id)
        })??;
        self.settle(&mut state);
        Ok(id)
    }

    /// Takes the effects of the voice out of the chain they are in.
    fn take_off(&self, state: &mut State) -> Result<(), VoiceError> {
        if let Some(channel) = state.saved.applied_to
            // A channel that is gone took them along.
            && self.0.audio.config().is_ok_and(|config| config.channel(channel).is_some())
        {
            self.0
                .audio
                .with_chain(ChainTarget::Channel(channel), |chain| {
                    for id in adopt(state, chain) {
                        // Cannot fail: it was found a moment ago.
                        let _ = chain.remove(id);
                    }
                    if state.saved.was_off {
                        chain.set_enabled(false);
                    }
                    for id in state.bypassed.take().unwrap_or_default() {
                        // Fails for one that the user removed meanwhile.
                        let _ = chain.set_bypassed(id, false);
                    }
                })?;
        }
        state.nodes = Some(Vec::new());
        state.saved.voice = None;
        state.saved.applied_to = None;
        state.saved.effects.clear();
        state.saved.was_off = false;
        state.saved.bypassed.clear();
        state.bypassed = Some(Vec::new());
        state.changed = false;
        Ok(())
    }

    fn put_on(&self, state: &mut State, preset: &ChainPreset) -> Result<(), VoiceError> {
        let channel = self.pick(&state.saved).ok_or(VoiceError::NoMicrophone)?;
        let target = ChainTarget::Channel(channel);
        // Before the old voice goes, so that nothing changes when there is no room.
        let is_same = state.saved.applied_to == Some(channel);
        let others = self.0.audio.with_chain(target, |chain| {
            let voice = match is_same {
                true => adopt(state, chain).len(),
                false => 0,
            };
            chain.nodes().len() - voice
        })?;
        if others + preset.effects.len() > MAX_EFFECTS {
            return Err(VoiceError::Full);
        }
        self.take_off(state)?;
        let mut was_off = false;
        let mut bypassed = Vec::new();
        let nodes = self.0.audio.with_chain(target, |chain| {
            was_off = !chain.is_enabled();
            if was_off {
                // Only the voice is wanted, not the effects that the user had switched off.
                let own = chain.nodes().iter().enumerate();
                bypassed = own
                    .filter(|(_, node)| !node.bypassed)
                    .map(|(at, node)| (at, node.id))
                    .collect();
                for (_, id) in &bypassed {
                    // Cannot fail: it was listed a moment ago.
                    let _ = chain.set_bypassed(*id, true);
                }
            }
            chain.set_enabled(true);
            preset
                .effects
                .iter()
                .map(|slot| chain.add(slot.clone()))
                .collect::<Result<Vec<_>, _>>()
        })?;
        state.nodes = Some(nodes.map_err(|_| VoiceError::Full)?);
        state.bypassed = Some(bypassed.iter().map(|(_, id)| *id).collect());
        state.saved.bypassed = bypassed.iter().map(|(at, _)| *at).collect();
        state.saved.was_off = was_off;
        state.saved.voice = Some(preset.name.clone());
        state.saved.last = Some(preset.name.clone());
        state.saved.applied_to = Some(channel);
        state.saved.effects = (preset.effects.iter())
            .map(|slot| slot.effect.kind())
            .collect();
        Ok(())
    }

    fn save(&self, state: &State) {
        if let Some(writer) = self.0.writer.get() {
            // Fails only when the thread could not be started, which was reported.
            let _ = writer.send(Write::Save(state.saved.clone()));
        }
        self.0.changes.publish(());
    }

    /// Waits until everything is written.
    pub fn flush(&self) {
        let Some(writer) = self.0.writer.get() else {
            return;
        };
        let (done, written) = flume::bounded(1);
        if writer.send(Write::Flush(done)).is_ok()
            && written.recv_timeout(Duration::from_secs(2)).is_err()
        {
            log::error!("the voice was not written in time");
        }
    }

    /// Changes the voice; the name may be written as in a command.
    pub fn set(&self, name: &str) -> Result<(), VoiceError> {
        let wanted = slug(name);
        let preset = (self.0.presets.iter())
            .find(|preset| slug(&preset.name) == wanted)
            .ok_or_else(|| VoiceError::Unknown(name.to_owned()))?;
        let mut state = self.lock();
        let result = self.put_on(&mut state, preset);
        self.save(&state);
        result
    }

    /// Gives the user the own voice back.
    pub fn off(&self) -> Result<(), VoiceError> {
        let mut state = self.lock();
        let result = self.take_off(&mut state);
        self.save(&state);
        result
    }

    /// Goes to the voice after the current one, and from the last to the first.
    pub fn next(&self) -> Result<(), VoiceError> {
        let current = self.current();
        let presets = &self.0.presets;
        let at = current.and_then(|name| presets.iter().position(|preset| preset.name == name));
        let next = at.map_or(0, |at| (at + 1) % presets.len());
        self.set(&presets[next].name)
    }

    /// Turns the last voice on again, or the current one off.
    pub fn toggle(&self) -> Result<(), VoiceError> {
        if self.current().is_some() {
            return self.off();
        }
        let last = self.lock().saved.last.clone();
        let first = &self.0.presets[0].name;
        self.set(last.as_ref().unwrap_or(first))
    }

    /// Changes the voice of another channel from now on.
    pub fn use_channel(&self, channel: ChannelId) -> Result<(), VoiceError> {
        let voice = self.current();
        let mut state = self.lock();
        let mut result = self.take_off(&mut state);
        state.saved.channel = Some(channel);
        let preset = self
            .0
            .presets
            .iter()
            .find(|preset| Some(&preset.name) == voice.as_ref());
        if let (Ok(()), Some(preset)) = (&result, preset) {
            result = self.put_on(&mut state, preset);
        }
        self.save(&state);
        result
    }

    /// Whether the user hears the changed voice.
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

    /// Lets the user hear the own voice, or not.
    pub fn set_heard(&self, heard: bool) -> Result<(), VoiceError> {
        let channel = self.channel().ok_or(VoiceError::NoMicrophone)?;
        let mixer = self.0.audio.mixer().map_err(AudioServiceError::from)?;
        (mixer.set_hear_in_monitor(channel, heard)).map_err(AudioServiceError::from)?;
        self.0.changes.publish(());
        Ok(())
    }

    /// The command that puts this voice on.
    pub fn command(name: &str) -> CommandId {
        CommandId::new(format!("voice.set.{}", slug(name)))
    }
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
            voice.set(&args.name).map_err(CommandError::failed)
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
        Box::new(|voice, _| voice.toggle().map_err(CommandError::failed)),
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
            Box::new(move |voice, _| voice.set(&name).map_err(CommandError::failed)),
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
        let diagnostics = Diagnostics::default();
        for (name, is_own) in [("voice.json", true), ("mixer.json", false)] {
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
        assert!(of(ServiceId::Audio, NOT_SAVED));
        assert!(!of(ServiceId::Audio, "save"));
        assert!(!of(ServiceId::Shortcuts, NOT_SAVED));
    }
}
