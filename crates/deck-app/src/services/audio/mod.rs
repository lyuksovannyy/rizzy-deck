//! The mixer of the application: one engine, its effects, the soundboard in it, and its taps.
//!
//! # For the Mixer page
//!
//! - [`Audio::mixer`] is the engine's own handle, with every fader, mute and device. Ask for it
//!   each time: after a failure of the engine there is a new one ([`AudioNews::EngineRestarted`]).
//! - [`Audio::config`] is what to draw. It is there while the engine is down, too.
//! - Its configuration saves itself. [`AudioNews::MixerChanged`] says that something in it is
//!   different, whoever changed it.
//! - [`Audio::with_chain`] edits the effects of a channel or a mix ([`ChainTarget`]), also while the
//!   engine is down. They are saved, too. [`Audio::spectrum`] draws the signal behind them.
//! - [`Audio::subscribe_meters`] delivers the levels 30 times per second while somebody listens;
//!   `mixer()?.meters()` reads them for one frame.
//! - A channel that applications play into belongs to the routing as well: add one with
//!   [`Audio::add_app_channel`] and remove any channel with [`Audio::remove_channel`].
//!
//! - Shortcuts, the palette and macros reach every channel and mix through commands, see
//!   `audio/commands.rs`.
//!
//! # The channel of the routes
//!
//! The level and the mute of all [routes](super::Routes) together are a channel, too, so that they have its
//! place, name and commands. Its sound never enters the mixer
//! ([outside](SourceConfig::is_outside)): it has no processor, no tap and no part in a mix. Whoever moves
//! its fader or mutes it calls [`Audio::tell_route_master`] right after that.
//!
//! Its effects are edited like those of any channel, with [`Audio::with_chain`]. Each route has a copy of
//! them, which [`Routes`](super::Routes) runs: mixed first, the sound of one route would come out at the
//! destination of another. The readings and the spectrum are those of one route.
//!
//! # For the Soundboard page
//!
//! [`super::Soundboard`] is all it needs. The player has two outputs, with a volume for each: what the
//! user hears, and what others hear. Both are in one channel ([`Audio::soundboard_channel`]), which
//! is [split](SourceConfig::is_split): the monitor mix only ever gets the first, and the stream and the
//! microphone mix the second. So the volumes come before the channel, whose faders, mutes and effects are
//! those of any channel, and no setting of the mixer lets the user hear what is turned off for them.
//!
//! # For the recorder
//!
//! [`Audio::tap_sources`] lists what can be recorded, by [`SourceId`], and [`Audio::open_tap`]
//! records it. [`super::Media`] offers these together with every other source. [`DESKTOP`] is what
//! the computer plays outside of the mixer, and [`Audio::desktop_source`] says whether a recording of
//! the stream mix needs it besides.

mod chain;
mod commands;
mod layout;
mod listen;
mod own;

pub use chain::ChainTarget;
pub(super) use commands::{Name as ChannelName, find as find_channel, key as channel_key};

use super::diagnostics::{Diagnostic, Diagnostics};
use super::routing::{Copied, MicrophoneInputs, SoundCopy};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{DiscordChannels, Factory, Lifecycle, Notifier, Routing, STOP_LIMIT};
use chain::{Entry, SharedAnalyzer, StoredChain};
use deck_audio::gain::MIN_DB;
use deck_audio::{
    AudioEngine, AudioError, AudioEvent, ChannelId, DeviceId, DeviceSelection, Endpoint,
    EngineConfig, MeterPoint, Meters, MixId, MixerConfig, MixerHandle, SPLIT_KEY, Side,
    SourceConfig, StreamState, TapPoint,
};
use deck_core::bus::Bus;
use deck_core::command::CommandRegistry;
use deck_core::flume::{self, Receiver, Selector};
use deck_core::fs::{load_json, save_json};
use deck_core::media::{AudioRx, SourceId, SourceInfo, SourceKind};
use deck_core::paths::Paths;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_dsp::{ChainHandle, ChainPreset, ProcessSpec, SpectrumAnalyzer};
use deck_routing::{
    DeckDevice, DeckSound, DeviceRef, Direction, RouteMaster, RouterEvent, RoutingConfig,
};
use deck_soundboard::{Player, Target};
use layout::FeedbackGuard;
use own::{Guarded, OwnInputs};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often levels are sent.
const METER_INTERVAL: Duration = Duration::from_millis(1000 / deck_audio::METER_RATE as u64);
/// How often everything else is looked after.
const TICK: Duration = Duration::from_millis(100);
/// How long the configuration must rest before it is written.
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// How long to wait before the engine is started again after it failed.
const RESTART_DELAY: Duration = Duration::from_secs(1);
/// What the ids of the taps start with.
const TAP_PREFIX: &str = "mixer:";
/// The same for what one application plays.
const APP_PREFIX: &str = "mixer:app:";
/// The same for a microphone or another input as it is, without the mixer.
const INPUT_PREFIX: &str = "mixer:input:";
/// The source with what the computer plays outside of the mixer; see [`Audio::desktop_source`].
pub const DESKTOP: &str = "mixer:desktop";

/// The section "audio" of the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// Whether the mixer runs. It opens the microphone and the outputs of its channels.
    pub enabled: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Section for AudioSettings {
    const NAME: &'static str = "audio";

    fn descriptors() -> Vec<SettingDescriptor> {
        vec![
            SettingDescriptor::new(Self::NAME, "enabled", "Run the mixer", SettingKind::Toggle)
                .with_description(
                    "Off closes every audio device, the microphone included, and removes its \
                     own devices. Applications that played into a channel play on the real output \
                     again. The soundboard and the virtual microphone are silent, and recordings \
                     have no sound.",
                )
                .with_keywords(["microphone", "sound", "engine", "recording"]),
        ]
    }
}

/// Why something about the mixer did not work.
#[derive(Debug, thiserror::Error)]
pub enum AudioServiceError {
    /// The service does not run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The mixer refused.
    #[error(transparent)]
    Audio(#[from] AudioError),
    /// The settings did not take it.
    #[error(transparent)]
    Settings(#[from] deck_core::settings::SettingsError),
    /// There is no such tap or channel.
    #[error("there is no audio source \"{0}\"")]
    UnknownSource(SourceId),
}

/// Something that happened in the mixer.
#[derive(Debug, Clone)]
pub enum AudioNews {
    /// News from the engine about its devices and streams.
    Engine(AudioEvent),
    /// A channel, a fader or a device was changed; read `mixer()?.config()` again.
    MixerChanged,
    /// The effects of a channel or a mix were changed.
    ChainChanged(ChainTarget),
    /// The readings and the spectrum of a chain come from another place now: ask for them again.
    ChainMoved(ChainTarget),
    /// There is a new engine, so [`Audio::mixer`] gives another handle, and taps ended.
    EngineRestarted,
    /// The output of a mix is there now, or is not there any more.
    OutputsChanged,
}

/// What belongs to the mixer, but not into its own file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
struct Extras {
    /// Which mixer channel belongs to which channel of the routing.
    routes: BTreeMap<String, ChannelId>,
    /// Whether the microphone mix was sent to the virtual microphone once, and the stream mix to
    /// the output for streaming software. After that, the output is the user's choice.
    microphone_connected: bool,
    stream_connected: bool,
    /// The effects of the channels, by channel id.
    channels: BTreeMap<u64, StoredChain>,
    monitor: StoredChain,
    stream: StoredChain,
    microphone: StoredChain,
}

impl Extras {
    /// Forgets the channels of a mixer that is lost. The ids start again, so the new channels would
    /// get what belonged to others, and the mixes have no outputs yet. Returns whether effects of
    /// channels are lost with that; those of the mixes stay.
    fn forget_channels(&mut self) -> bool {
        self.routes.clear();
        self.microphone_connected = false;
        self.stream_connected = false;
        !std::mem::take(&mut self.channels).is_empty()
    }

    fn chain(&self, target: ChainTarget) -> StoredChain {
        match target {
            ChainTarget::Channel(id) => self.channels.get(&id.0).cloned().unwrap_or_default(),
            ChainTarget::Mix(MixId::Monitor) => self.monitor.clone(),
            ChainTarget::Mix(MixId::Stream) => self.stream.clone(),
            ChainTarget::Mix(MixId::Microphone) => self.microphone.clone(),
        }
    }

    fn set_chain(&mut self, target: ChainTarget, chain: StoredChain) {
        match target {
            ChainTarget::Channel(id) if chain.is_default() => {
                self.channels.remove(&id.0);
            }
            ChainTarget::Channel(id) => {
                self.channels.insert(id.0, chain);
            }
            ChainTarget::Mix(MixId::Monitor) => self.monitor = chain,
            ChainTarget::Mix(MixId::Stream) => self.stream = chain,
            ChainTarget::Mix(MixId::Microphone) => self.microphone = chain,
        }
    }
}

struct Inner {
    slot: Slot<MixerHandle>,
    /// Makes the audio system, for as long as the service runs. See [`Audio::open_listener`].
    open: Mutex<Option<Factory<Box<dyn deck_audio::Backend>>>>,
    chains: Mutex<BTreeMap<ChainTarget, Entry>>,
    extras: Mutex<Extras>,
    /// Something in `chains` or `extras` is not in the file yet.
    dirty: AtomicBool,
    /// The channels with a [voice](super::VoiceChanger).
    voiced: Mutex<BTreeSet<ChannelId>>,
    /// The mixer as it was seen last, for as long as the service runs.
    known: Mutex<Option<MixerConfig>>,
    player: Mutex<Option<Player>>,
    /// The names of the deck's own devices.
    own: Mutex<Vec<String>>,
    /// What the mixer may record as the default input.
    inputs: Arc<OwnInputs>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    routing: Routing,
    news: Bus<AudioNews>,
    meters: Bus<Arc<Meters>>,
    mixer_file: PathBuf,
    extras_file: PathBuf,
    /// One of the two is damaged and could not be renamed, so nothing may be saved over it.
    is_locked: AtomicBool,
    /// The mixer is new and gets a channel with the desktop once it runs.
    awaits_desktop: AtomicBool,
    presets: PathBuf,
}

// The locks are taken in the order `chains`, `extras`, the mixer's own. `known`, `voiced`, `player` and `own`
// are held for a moment only, with nothing else taken meanwhile.

/// Where an application plays, from [`Audio::discord_place`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscordPlace {
    /// It is part of what the computer plays outside of the mixer.
    pub on_desktop: bool,
    /// It plays into a channel that the stream mix has.
    pub in_stream: bool,
}

/// A microphone in the microphone mix, from [`Audio::microphones`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixMicrophone {
    /// The device, for the user. `None` if the channel follows the default input and there is none.
    pub name: Option<String>,
    /// Whether the device is there.
    pub is_present: bool,
    /// Whether its channel is muted in the mixer.
    pub is_muted: bool,
    /// Whether the device, or the user as a whole, is muted in the system.
    pub is_muted_in_system: bool,
}

/// The sound of a source, from [`Audio::open_tap`].
pub struct TapStream {
    /// What it plays. Ends when the source does.
    pub chunks: AudioRx,
    /// Holds what is needed for the sound to be there. Drop it after `chunks`.
    pub guard: Option<Box<dyn std::any::Any + Send>>,
}

/// The audio service. Clones share it; any thread may use it, but not an audio callback.
#[derive(Clone)]
pub struct Audio(Arc<Inner>);

impl Audio {
    pub(super) fn new(
        paths: &Paths,
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        routing: &Routing,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            slot: Slot::new(ServiceId::Audio, states.clone()),
            open: Mutex::default(),
            chains: Mutex::default(),
            extras: Mutex::default(),
            dirty: AtomicBool::new(false),
            voiced: Mutex::default(),
            known: Mutex::default(),
            player: Mutex::default(),
            own: Mutex::default(),
            inputs: Arc::default(),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            routing: routing.clone(),
            news: Bus::with_capacity(1024),
            meters: Bus::with_capacity(4),
            mixer_file: MixerConfig::file(paths),
            extras_file: paths.config_dir.join("mixer-effects.json"),
            is_locked: AtomicBool::new(false),
            awaits_desktop: AtomicBool::new(false),
            presets: paths.data_dir.join("effect-presets"),
        }))
    }

    /// Where the player's sounds go from the next start of the engine on.
    pub(super) fn set_player(&self, player: Player) {
        *lock(&self.0.player) = Some(player);
    }

    /// The mixer channel of the routes.
    pub fn routes_channel(&self) -> Option<ChannelId> {
        Some(outside_channel(&self.config().ok()?)?.id)
    }

    /// Whether the channel of the routes mutes all of them, as of the last [`AudioNews::MixerChanged`].
    pub fn are_routes_muted(&self) -> bool {
        let config = self.told_config();
        config.is_ok_and(|config| outside_channel(&config).is_some_and(|channel| channel.muted))
    }

    /// Ends the mute of the channel of the routes, wherever it is shown.
    pub fn unmute_routes(&self) -> Result<(), ServiceError> {
        let mixer = self.mixer()?;
        if let Some(channel) = outside_channel(&mixer.config()) {
            let result = mixer.set_muted(channel.id, false);
            result.map_err(|error| ServiceError::unavailable(ServiceId::Audio, error))?;
        }
        self.tell_route_master();
        Ok(())
    }

    /// Lets the routes sound as their channel says now. The service does so by itself a moment after every
    /// change; a fader that moves should not wait for that.
    pub fn tell_route_master(&self) {
        let read = || Some(route_master(&self.config().ok()?));
        self.0.routing.set_route_master(read);
    }

    /// Tells the routing whether the routes have effects. Before the mixer runs these are the ones of the
    /// last time.
    fn tell_route_effects(&self) {
        let is_active = self.routes_channel().is_some_and(|id| {
            let target = ChainTarget::Channel(id);
            let chains = lock(&self.0.chains);
            let edited = chains.get(&target).map(Entry::stored);
            let stored = edited.unwrap_or_else(|| lock(&self.0.extras).chain(target));
            stored.is_active()
        });
        self.0.routing.set_route_effects(is_active);
    }

    /// The effects of all routes for one more of them, which has them until it drops this. `None` as long as
    /// there is no channel for the routes. It is for the format of [`EngineConfig::default`].
    pub(super) fn route_processor(&self) -> Option<Box<dyn deck_audio::Processor>> {
        let target = ChainTarget::Channel(self.routes_channel()?);
        let spec = spec_for(EngineConfig::default().format);
        let (processor, is_read) = {
            let mut chains = lock(&self.0.chains);
            self.entry(&mut chains, target, spec).route_processor(spec)
        };
        if is_read {
            self.0.news.publish(AudioNews::ChainMoved(target));
        }
        Some(Box::new(processor))
    }

    /// Switches the effects of the routes off, because one of them has crashed.
    pub(super) fn drop_route_effects(&self) {
        if let Some(id) = self.routes_channel() {
            self.on_crashed_chain(ChainTarget::Channel(id), "it was on the routes");
        }
    }

    /// Switches a chain off and says why.
    fn on_crashed_chain(&self, target: ChainTarget, reason: &str) {
        if let Some(entry) = lock(&self.0.chains).get_mut(&target) {
            entry.handle.set_enabled(false);
            entry.follow();
            entry.attached = false;
        }
        self.0.dirty.store(true, Ordering::Release);
        self.0.diagnostics.report(
            Diagnostic::warning(
                ServiceId::Audio,
                format!("chain:{target:?}"),
                format!("an effect crashed, so the effects there are off now: {reason}"),
            )
            .with_fix("Remove the effect that was added or changed last, then switch them on."),
        );
        self.tell_route_effects();
        self.0.news.publish(AudioNews::ChainChanged(target));
    }

    /// The level and mute of the routes in the file, for the time before the mixer runs. What is wrong with
    /// the file is told when it is loaded.
    pub(super) fn saved_route_master(&self) -> Option<RouteMaster> {
        let config = MixerConfig::load(&self.0.mixer_file).ok()?;
        Some(route_master(&config))
    }

    pub(super) fn start(
        &self,
        open: &Factory<Box<dyn deck_audio::Backend>>,
        registry: &CommandRegistry,
        notifier: &Notifier,
        lifecycle: &Lifecycle,
    ) {
        *lock(&self.0.open) = Some(open.clone());
        let changes = self.0.settings.subscribe();
        let routing = self.0.routing.subscribe();
        let graph = self.0.routing.subscribe_graph();
        let damaged = |file: &std::path::Path, error: &dyn std::fmt::Display, lost: &str| {
            let diagnostics = &self.0.diagnostics;
            if !diagnostics.keep_damaged(ServiceId::Audio, file, error, lost) {
                self.0.is_locked.store(true, Ordering::Release);
            }
        };
        let mut extras: Extras = match load_json(&self.0.extras_file) {
            Ok(extras) => extras,
            Err(error) => {
                if !error.is_not_found() {
                    let lost = "The mixer started without its effects";
                    damaged(&self.0.extras_file, &error, lost);
                }
                Extras::default()
            }
        };
        let mut is_new = !self.0.mixer_file.exists();
        if is_new {
            self.0.routing.begin_with_defaults();
        }
        let (mut config, version) = match MixerConfig::load_versioned(&self.0.mixer_file) {
            Ok(loaded) => loaded,
            Err(error) => {
                let lost = "The mixer started with new channels";
                damaged(&self.0.mixer_file, &error, lost);
                is_new = true;
                if extras.forget_channels() {
                    let lost = "The effects of the channels went with the old mixer";
                    let reason = "They belong to channels that could not be read.";
                    damaged(&self.0.extras_file, &reason, lost);
                }
                self.0.dirty.store(true, Ordering::Release);
                (MixerConfig::default(), MixerConfig::VERSION)
            }
        };
        let is_old = version < 2;
        if is_old {
            self.split_microphone(&mut config, &mut extras);
        }
        let is_renamed = layout::rename_channels(&mut config);
        let joined = layout::join_soundboard(&mut config);
        if let Some(joined) = &joined {
            self.0.dirty.store(true, Ordering::Release);
            if let Some(name) = &joined.dropped_name {
                let new = config.channel(joined.channel).map(|channel| &channel.name);
                notifier.info(
                    format!("\"{name}\" is a part of \"{}\" now", new.unwrap_or(name)),
                    "Shortcuts and macros with the old name change only what you hear.",
                );
            }
        }
        self.keep_effects(&mut config, joined.is_some(), &mut extras, notifier);
        for channel in &config.channels {
            if channel.source.is_split() && !channel.to_microphone {
                log::info!(
                    "the channel \"{}\" is not in the microphone mix",
                    channel.name
                );
            }
        }
        *lock(&self.0.extras) = extras;
        *lock(&self.0.known) = Some(config.clone());
        // Before there are routes, like their level.
        self.tell_route_effects();
        let awaits_desktop = is_new && layout::HAS_DESKTOP;
        (self.0.awaits_desktop).store(awaits_desktop, Ordering::Release);
        let mut commands = commands::Commands::new(self.clone(), registry, notifier);
        commands.sync(&config);
        // There was no configuration to read before.
        self.0.news.publish(AudioNews::MixerChanged);
        let mut keeper = Keeper {
            commands,
            service: self.clone(),
            open: open.clone(),
            engine: None,
            events: None,
            config,
            is_new,
            changed_at: (is_old || is_renamed || joined.is_some()).then(Instant::now),
            restart_at: None,
            is_metering: true,
            waiting: [false; MixId::COUNT],
            guard: FeedbackGuard::default(),
        };
        keeper.follow_settings();
        let (quit, ended) = flume::bounded::<()>(0);
        let worker = std::thread::Builder::new()
            .name("audio service".into())
            .spawn(move || keeper.run(&changes, &routing, &graph, &ended));
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Audio, STOP_LIMIT, move || {
            lock(&this.0.open).take();
            drop(quit);
            match worker {
                // The engine goes with the thread.
                Ok(worker) => {
                    if worker.join().is_err() {
                        log::error!("the audio service thread panicked");
                    }
                }
                Err(error) => log::error!("the audio service had no thread: {error}"),
            }
            this.0.slot.stop();
            lock(&this.0.known).take();
            lock(&this.0.chains).clear();
        });
    }

    /// Puts away the effects that only the user heard on the soundboard, after its two channels became
    /// one. That has the effects that others heard: what a call gets does not change by itself. Where
    /// the user would hear something else because of that, which may be louder, it is muted for them,
    /// which the Soundboard page says, too.
    ///
    /// The effects are in the file until they are in a preset: call it at every start. `is_new` is for the
    /// start at which the channels became one.
    fn keep_effects(
        &self,
        config: &mut MixerConfig,
        is_new: bool,
        extras: &mut Extras,
        notifier: &Notifier,
    ) {
        let mut channels = config.channels.iter_mut();
        let Some((channel, user)) = channels.find_map(|channel| {
            let user = channel.joined?;
            Some((channel, user))
        }) else {
            return;
        };
        let lost = extras.channels.get(&user.0).cloned();
        if !is_new && lost.is_none() {
            return;
        }
        self.0.dirty.store(true, Ordering::Release);
        let lost = lost.unwrap_or_default();
        let kept = extras.chain(ChainTarget::Channel(channel.id));
        let mut news = String::new();
        if is_new && !lost.sounds_like(&kept) {
            let back = channel.muted_sides.get_mut(&Side::User);
            let was_in = back.as_ref().is_some_and(|back| !back.is_empty());
            if !channel.monitor.muted || was_in {
                back.into_iter().for_each(Vec::clear);
                channel.monitor.muted = true;
                news.push_str(
                    "It has the effects that others heard, which may be louder, so it is muted for \
                     you. Unmute it in the Mixer.",
                );
            }
        }
        const NAME: &str = "Soundboard, for me";
        if !lost.effects.is_empty() && lost.effects != kept.effects {
            if let Err(error) = ChainPreset::new(NAME, lost.effects).save(&self.0.presets) {
                let problem = "Your own effects of the soundboard are not a preset yet";
                let next = "The next start tries again.";
                notifier.error(problem, format!("{error}. {next}"));
            } else {
                extras.channels.remove(&user.0);
                if !news.is_empty() {
                    news.push(' ');
                }
                news.push_str(&format!(
                    "The effects that only you heard are the preset \"{NAME}\"."
                ));
            }
        } else {
            extras.channels.remove(&user.0);
        }
        if !news.is_empty() {
            notifier.info("The soundboard has one channel now", news);
        }
    }

    /// Gives a mixer from before version 2 its microphone mix.
    fn split_microphone(&self, config: &mut MixerConfig, extras: &mut Extras) {
        let routing = RoutingConfig {
            // What the old mixer was connected to may be switched off now.
            enabled: true,
            microphone_device: true,
            ..self.0.settings.get()
        };
        let own = routing
            .device_specs(deck_routing::DEFAULT_NAMESPACE)
            .into_iter()
            .find(|(device, _)| *device == DeckDevice::MicrophoneFeed)
            .map(|(_, spec)| spec.name)
            .or_else(|| routing.microphone_sink.clone());
        let was_connected = extras.microphone_connected;
        let is_feed = |id: &DeviceId| {
            if cfg!(target_os = "linux") {
                // The name says it all, also when "mixer-effects.json" is lost.
                own.as_deref() == Some(id.name())
            } else {
                // An installed cable has the part, under whatever name.
                was_connected
            }
        };
        let voice_chat = layout::voice_chat(config, &extras.routes, &routing);
        extras.microphone_connected = layout::split_microphone(config, voice_chat, is_feed);
        extras.stream_connected = false;
        extras.microphone = extras.stream.clone();
        self.0.dirty.store(true, Ordering::Release);
    }

    /// The mixer: channels, faders, devices, meters, load. Do not keep the handle, because a
    /// restarted engine has another one.
    pub fn mixer(&self) -> Result<MixerHandle, ServiceError> {
        self.0.slot.get()
    }

    /// The channels, faders and devices, as they are or as they will be again: also while the
    /// engine is down, or switched off in the settings. An error only while the service does not
    /// run.
    pub fn config(&self) -> Result<MixerConfig, ServiceError> {
        match self.mixer() {
            Ok(mixer) => Ok(mixer.config()),
            Err(error) => lock(&self.0.known).clone().ok_or(error),
        }
    }

    /// The mixer as the last [`AudioNews::MixerChanged`] told of it. What is read again only at that news
    /// has to show this one and not [`Self::config`]: that may hold a change which is taken back before the
    /// service looks at it, and then there is no news of either.
    pub fn told_config(&self) -> Result<MixerConfig, ServiceError> {
        let told = lock(&self.0.known).clone();
        told.map_or_else(|| self.config(), Ok)
    }

    /// What happens in the mixer.
    pub fn subscribe(&self) -> Receiver<AudioNews> {
        self.0.news.subscribe()
    }

    /// The levels, 30 times per second for as long as the receiver exists. Old ones are dropped
    /// when nobody reads them.
    pub fn subscribe_meters(&self) -> Receiver<Arc<Meters>> {
        self.0.meters.subscribe()
    }

    /// Reads or edits the effects of a channel or a mix. They take effect at once, or as soon as
    /// the engine runs if it is down or switched off. They survive a restart of the engine and are
    /// saved.
    ///
    /// Do not call this service inside the closure.
    pub fn with_chain<T>(
        &self,
        target: ChainTarget,
        edit: impl FnOnce(&mut ChainHandle) -> T,
    ) -> Result<T, AudioServiceError> {
        let (result, changed) = {
            let mut chains = lock(&self.0.chains);
            // Asked under the lock: whoever stops an engine or starts one takes it afterwards, and
            // so finds what is attached here.
            let config = self.config()?;
            if let ChainTarget::Channel(id) = target
                && config.channel(id).is_none()
            {
                return Err(AudioError::UnknownChannel(id).into());
            }
            let entry = match self.mixer() {
                Ok(mixer) => self.attached(&mut chains, &mixer, target)?,
                Err(_) => self.entry(
                    &mut chains,
                    target,
                    spec_for(EngineConfig::default().format),
                ),
            };
            let before = entry.stored();
            let result = edit(&mut entry.handle);
            let changed = entry.stored() != before;
            if changed {
                entry.follow();
            }
            (result, changed)
        };
        if changed {
            self.0.dirty.store(true, Ordering::Release);
            self.tell_route_effects();
            self.0.news.publish(AudioNews::ChainChanged(target));
        }
        Ok(result)
    }

    /// Tells which channels have a voice of the voice changer. Where that is not a microphone, the noise that
    /// some voices make by themselves ends a few seconds after the sound.
    pub(super) fn set_voiced(&self, channels: BTreeSet<ChannelId>) {
        *lock(&self.0.voiced) = channels;
        self.update_rests();
    }

    /// Lets the chains rest that may. Again from time to time, because a channel can get another source.
    fn update_rests(&self) {
        let voiced = lock(&self.0.voiced).clone();
        let mut rests = voiced;
        if !rests.is_empty() {
            rests.retain(|id| !self.is_microphone(*id));
        }
        for (target, entry) in &*lock(&self.0.chains) {
            let rests = matches!(target, ChainTarget::Channel(id) if rests.contains(id));
            entry.rests.store(rests, Ordering::Relaxed);
        }
    }

    /// The entry of `target`, which is made from the file if it is the first time.
    fn entry<'a>(
        &self,
        chains: &'a mut BTreeMap<ChainTarget, Entry>,
        target: ChainTarget,
        spec: ProcessSpec,
    ) -> &'a mut Entry {
        chains
            .entry(target)
            .or_insert_with(|| Entry::new(&lock(&self.0.extras).chain(target), spec))
    }

    /// The entry of `target`, with its other side in the mixer.
    fn attached<'a>(
        &self,
        chains: &'a mut BTreeMap<ChainTarget, Entry>,
        mixer: &MixerHandle,
        target: ChainTarget,
    ) -> Result<&'a mut Entry, AudioError> {
        let spec = spec_for(mixer.format());
        let entry = self.entry(chains, target, spec);
        if !entry.attached {
            match target {
                // It would only work on silence. See `route_processor`.
                ChainTarget::Channel(id) if is_outside(mixer, id) => {}
                ChainTarget::Channel(id) if is_soundboard(mixer, id) => {
                    let others = entry.processor(spec, self.renderer(Target::Microphone));
                    let user = entry.another_processor(spec, self.renderer(Target::Monitor));
                    for (side, processor) in [(Side::User, user), (Side::Others, others)] {
                        mixer.set_side_processor(id, side, Some(Box::new(processor)))?;
                    }
                }
                ChainTarget::Channel(id) => {
                    mixer.set_processor(id, Some(Box::new(entry.processor(spec, None))))?;
                }
                ChainTarget::Mix(mix) => {
                    mixer.set_mix_processor(mix, Some(Box::new(entry.processor(spec, None))))?;
                }
            }
            entry.attached = true;
        }
        Ok(entry)
    }

    /// What the soundboard plays for this target.
    fn renderer(&self, target: Target) -> Option<deck_soundboard::Renderer> {
        let player = lock(&self.0.player);
        Some(player.as_ref()?.renderer(target))
    }

    /// The spectrum of what leaves a channel's or mix's effects, which takes a running mixer. The
    /// analysis runs while the result
    /// exists; there can be one at a time per target, and a second one shows nothing.
    pub fn spectrum(&self, target: ChainTarget) -> Result<Spectrum, AudioServiceError> {
        let mut chains = lock(&self.0.chains);
        let mixer = self.mixer()?;
        let entry = self.attached(&mut chains, &mixer, target)?;
        let mut analyzer = lock(&entry.analyzer).take();
        if let Some(analyzer) = &mut analyzer {
            analyzer.set_active(true);
        }
        Ok(Spectrum {
            analyzer,
            home: entry.analyzer.clone(),
        })
    }

    /// Where the user's own effect presets are, for `deck_dsp::load_presets` and
    /// `ChainPreset::save`.
    pub fn presets_dir(&self) -> &std::path::Path {
        &self.0.presets
    }

    /// The mixer channel of the soundboard.
    pub fn soundboard_channel(&self) -> Option<ChannelId> {
        self.mixer().ok()?.channel_for_key(SPLIT_KEY)
    }

    /// The output that plays into the deck's microphone, if it is there.
    pub fn microphone_feed(&self) -> Option<DeviceId> {
        let feed = (self.0.routing).resolve(&DeviceRef::Microphone, Direction::Playback)?;
        self.output_of(&feed.name)
    }

    /// Plays the microphone mix into the deck's microphone.
    pub fn connect_microphone(&self) -> Result<(), AudioServiceError> {
        let unknown = || AudioServiceError::UnknownSource("the virtual microphone".into());
        let device = DeviceSelection::Id(self.microphone_feed().ok_or_else(unknown)?);
        Ok((self.mixer()?).select_output(MixId::Microphone, device)?)
    }

    /// Ends the mute of a channel as a whole. One that is in no mix goes into those with a fader:
    /// whether others hear it in a call is a decision of its own. The soundboard comes back only for the
    /// user then, who may have it for nobody else.
    pub fn unmute_channel(mixer: &MixerHandle, id: ChannelId) -> Result<(), AudioError> {
        let channel = mixer.channel(id).ok_or(AudioError::UnknownChannel(id))?;
        if MixId::ALL.into_iter().all(|mix| channel.send(mix).muted) {
            mixer.set_send_muted(id, MixId::Monitor, false)?;
            if !channel.source.is_split() {
                mixer.set_send_muted(id, MixId::Stream, false)?;
            }
        }
        mixer.set_muted(id, false)
    }

    /// Mutes one side of the soundboard, or ends that. It comes back as it was, or into all of its mixes
    /// if it was in none. The other side stays as it is.
    fn mute_side(
        mixer: &MixerHandle,
        id: ChannelId,
        side: Side,
        muted: bool,
    ) -> Result<(), AudioError> {
        if muted {
            return mixer.set_side_muted(id, side, true);
        }
        let channel = mixer.channel(id).ok_or(AudioError::UnknownChannel(id))?;
        if channel.muted {
            mixer.set_side_muted(id, side.other(), true)?;
        }
        mixer.set_side_muted(id, side, false)?;
        let channel = mixer.channel(id).ok_or(AudioError::UnknownChannel(id))?;
        if side.mixes().all(|mix| channel.send(mix).muted) {
            for mix in side.mixes() {
                mixer.set_send_muted(id, mix, false)?;
            }
        }
        mixer.set_muted(id, false)
    }

    /// Lets a channel into a mix. One that was muted as a whole comes back into this one only.
    pub fn let_into(mixer: &MixerHandle, id: ChannelId, mix: MixId) -> Result<(), AudioError> {
        let channel = mixer.channel(id).ok_or(AudioError::UnknownChannel(id))?;
        if channel.muted {
            for other in MixId::ALL.into_iter().filter(|other| *other != mix) {
                mixer.set_send_muted(id, other, true)?;
            }
        }
        mixer.set_send_muted(id, mix, false)?;
        mixer.set_muted(id, false)
    }

    /// Whether the channel of the soundboard is in the microphone mix.
    pub fn sends_sounds(config: &MixerConfig) -> bool {
        let mut channels = config.channels.iter();
        channels.any(|channel| {
            channel.source.is_split() && !channel.muted && !channel.send(MixId::Microphone).muted
        })
    }

    /// The channel of the routing whose applications play into this mixer channel. Rules refer to
    /// it as `DeviceRef::Channel(id)`.
    pub fn app_channel(&self, channel: ChannelId) -> Option<String> {
        let extras = lock(&self.0.extras);
        let mut routes = extras.routes.iter();
        routes
            .find(|(_, id)| **id == channel)
            .map(|(id, _)| id.clone())
    }

    /// Makes a new output that applications can play into, with a channel in the mixer. Both appear
    /// a moment later ([`AudioNews::MixerChanged`]). Returns its id in the routing.
    pub fn add_app_channel(&self, name: &str) -> Result<String, AudioServiceError> {
        let mut id = String::new();
        self.0.settings.update::<RoutingConfig>(|config| {
            let base: String = name
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            let base = base.trim_matches('-');
            let base = if base.is_empty() { "channel" } else { base };
            let free = |id: &String| !config.channels.iter().any(|channel| channel.id == *id);
            id = std::iter::once(base.to_owned())
                .chain((2..).map(|n| format!("{base}-{n}")))
                .find(free)
                .unwrap_or_default();
            let channel = deck_routing::ChannelConfig::new(id.clone(), name);
            config.channels.push(channel);
        })?;
        Ok(id)
    }

    /// Removes a channel, and the output device that belongs to it. Takes a running mixer; without
    /// one, nothing is removed.
    pub fn remove_channel(&self, channel: ChannelId) -> Result<(), AudioServiceError> {
        let mixer = self.mixer()?;
        // Held until the end, because the keeper arranges the channels as soon as the settings
        // change, and would find a route without its channel or a channel without its route.
        let mut extras = lock(&self.0.extras);
        let mut routes = extras.routes.iter();
        let route = routes.find_map(|(route, id)| (*id == channel).then(|| route.clone()));
        if let Some(route) = route {
            self.0.settings.update::<RoutingConfig>(|config| {
                config.channels.retain(|channel| channel.id != route);
            })?;
            extras.routes.remove(&route);
            self.0.dirty.store(true, Ordering::Release);
        }
        mixer.remove_channel(channel)?;
        Ok(())
    }

    /// What can be recorded: the mixes, what plays outside of the mixer, and every channel before its
    /// faders.
    pub fn tap_sources(&self) -> Vec<SourceInfo> {
        let Ok(mixer) = self.mixer() else {
            return Vec::new();
        };
        let config = mixer.config();
        let devices = mixer.devices();
        let is_loopback = |id: &DeviceId| {
            let device = devices.find(deck_audio::Direction::Input, id);
            id.as_str() == deck_audio::DESKTOP_SOUND || device.is_some_and(|d| d.is_loopback)
        };
        let mix = |id: &str, name: &str, detail: &str| {
            SourceInfo::new(format!("{TAP_PREFIX}{id}"), SourceKind::Mix, name).with_detail(detail)
        };
        let mut sources = vec![
            mix("stream", "Stream Mix", "What the audience hears"),
            mix("monitor", "Monitor Mix", "What you hear"),
            mix(
                "microphone",
                "Microphone Mix",
                "What the virtual microphone gets",
            ),
            SourceInfo::new(DESKTOP, SourceKind::SystemAudio, "Desktop Audio")
                .with_detail("What applications play outside of the mixer"),
        ];
        let channels = config.channels.iter();
        let channels = channels.filter(|channel| !channel.source.is_outside());
        sources.extend(channels.map(|channel| {
            let kind = match &channel.source {
                SourceConfig::Push { key } if key.starts_with("soundboard") => {
                    SourceKind::Soundboard
                }
                SourceConfig::Device { .. } if self.app_channel(channel.id).is_some() => {
                    SourceKind::AppAudio
                }
                SourceConfig::Device {
                    device: deck_audio::DeviceSelection::Id(id),
                } if is_loopback(id) => SourceKind::AppAudio,
                SourceConfig::Device { .. } => SourceKind::Microphone,
                _ => SourceKind::AppAudio,
            };
            SourceInfo::new(tap_id(channel.id), kind, channel.name.clone())
                .with_detail("Mixer channel")
        }));
        // Only for recordings from when the soundboard had a channel for what the user hears.
        let joined = config.channels.iter();
        let joined = joined.filter_map(|channel| Some((channel.joined?, &channel.name)));
        sources.extend(joined.map(|(id, name)| {
            SourceInfo::new(tap_id(id), SourceKind::Soundboard, format!("{name} (Me)"))
                .with_detail("What you hear of the channel")
        }));
        sources.extend(self.0.routing.playing().into_iter().map(|app| {
            SourceInfo::new(app_id(&app.key), SourceKind::AppAudio, app.name)
                .with_detail("Application")
        }));
        let inputs = self.foreign_devices();
        let inputs = inputs.of(deck_audio::Direction::Input);
        sources.extend(inputs.filter(|input| !input.is_loopback).map(|input| {
            let id = format!("{INPUT_PREFIX}{}", input.id.as_str());
            SourceInfo::new(id, SourceKind::Microphone, input.name.clone()).with_detail("Input")
        }));
        sources
    }

    /// Whether this is what one application plays, and not a mix or a channel.
    pub fn is_app(id: &SourceId) -> bool {
        id.as_str().starts_with(APP_PREFIX)
    }

    /// Whether this is a sound that is taken past the mixer, from an application or an input. What the
    /// mixer has can be the same, so it is for a file of its own and not for the mix.
    pub fn is_apart(id: &SourceId) -> bool {
        Self::is_app(id) || id.as_str().starts_with(INPUT_PREFIX)
    }

    /// Whether this is what one channel of the mixer has.
    pub fn is_channel(id: &SourceId) -> bool {
        (id.as_str().strip_prefix(TAP_PREFIX)).is_some_and(|rest| rest.starts_with("channel:"))
    }

    /// Whether [`Self::open_tap`] is for this id.
    pub fn is_tap(id: &SourceId) -> bool {
        id.as_str().starts_with(TAP_PREFIX)
    }

    /// The sound of a mix, a channel or the desktop. Ends when it is dropped, the channel removed or
    /// the engine restarted.
    pub fn open_tap(&self, id: &SourceId) -> Result<TapStream, AudioServiceError> {
        if id.as_str() == DESKTOP {
            return self.open_desktop();
        }
        if let Some(app) = id.as_str().strip_prefix(APP_PREFIX) {
            return self.open_app(id, app);
        }
        if let Some(input) = id.as_str().strip_prefix(INPUT_PREFIX) {
            let device = DeviceSelection::Id(DeviceId::new(input));
            return Ok(TapStream {
                chunks: self.mixer()?.capture_device(device)?.into_receiver(),
                guard: None,
            });
        }
        let point = parse_tap(id).ok_or_else(|| AudioServiceError::UnknownSource(id.clone()))?;
        let mixer = self.mixer()?;
        let point = match point {
            TapPoint::ChannelPreFader(id) => match joined_into(&mixer.config(), id) {
                Some(channel) => TapPoint::ChannelForUser(channel),
                None => point,
            },
            _ => point,
        };
        Ok(TapStream {
            chunks: mixer.tap(point)?.into_receiver(),
            guard: None,
        })
    }

    /// A sound of the deck, for a route that nothing else can carry.
    pub(super) fn open_sound(&self, sound: &DeckSound) -> Result<AudioRx, AudioServiceError> {
        let point = match sound {
            DeckSound::Stream => TapPoint::Mix(MixId::Stream),
            DeckSound::Monitor => TapPoint::Mix(MixId::Monitor),
            DeckSound::Microphone => TapPoint::Mix(MixId::Microphone),
            // What the others hear of it: a sound that only the user hears is not meant for them.
            DeckSound::Soundboard => self
                .soundboard_channel()
                .map(TapPoint::ChannelPreFader)
                .ok_or_else(|| AudioServiceError::UnknownSource("soundboard".into()))?,
            DeckSound::Channel(id) => {
                let channel = lock(&self.0.extras).routes.get(id).copied();
                let channel =
                    channel.ok_or_else(|| AudioServiceError::UnknownSource(id.as_str().into()))?;
                TapPoint::ChannelPreFader(channel)
            }
        };
        Ok(self.mixer()?.tap(point)?.into_receiver())
    }

    /// The input that has what a device records, or what is played into it, by its name in the
    /// routing.
    pub(super) fn input_of(&self, name: &str, side: Direction) -> Option<DeviceId> {
        let devices = self.mixer().ok()?.devices();
        match side {
            Direction::Playback => layout::playing_into(name, &devices),
            Direction::Recording => layout::device_id(name, deck_audio::Direction::Input, &devices),
        }
    }

    /// The output with this name in the routing.
    pub(super) fn output_of(&self, name: &str) -> Option<DeviceId> {
        let devices = self.mixer().ok()?.devices();
        layout::device_id(name, deck_audio::Direction::Output, &devices)
    }

    /// Records what one application plays, wherever that goes, also in the mixer. It need not play yet.
    fn open_app(&self, id: &SourceId, app: &str) -> Result<TapStream, AudioServiceError> {
        let mixer = self.mixer()?;
        if cfg!(windows) {
            let device = DeviceSelection::Id(DeviceId::new(format!("wasapi-process:{app}")));
            return Ok(TapStream {
                chunks: mixer.capture_device(device)?.into_receiver(),
                guard: None,
            });
        }
        let copy = self.0.routing.copy(Copied::App(app.to_owned()));
        let copy = copy.ok_or_else(|| AudioServiceError::UnknownSource(id.clone()))?;
        let device = DeviceId::new(format!("pulseaudio:{}", copy.monitor));
        Ok(TapStream {
            chunks: mixer
                .capture_device(DeviceSelection::Id(device))?
                .into_receiver(),
            guard: Some(Box::new(copy)),
        })
    }

    /// Records everything that plays outside of the mixer. Where a sound cannot go to two outputs,
    /// it is what the default output plays, which has the monitor mix in it if that plays there.
    fn open_desktop(&self) -> Result<TapStream, AudioServiceError> {
        let mixer = self.mixer()?;
        let copy: Option<SoundCopy> = self.0.routing.copy(Copied::Desktop);
        let device = match &copy {
            // There a moment later; the mixer waits for it.
            Some(copy) => {
                DeviceSelection::Id(DeviceId::new(format!("pulseaudio:{}", copy.monitor)))
            }
            None if cfg!(any(windows, target_os = "macos")) => {
                DeviceSelection::Id(DeviceId::new(deck_audio::DESKTOP_SOUND))
            }
            None => DeviceSelection::DefaultLoopback,
        };
        Ok(TapStream {
            chunks: mixer.capture_device(device)?.into_receiver(),
            guard: copy.map(|copy| Box::new(copy) as _),
        })
    }

    /// The source that a recording needs besides the stream mix to have all the computer plays:
    /// [`DESKTOP`], or nothing if a channel of the stream mix records an output or the desktop
    /// already, which would then be heard twice. The mixer need not run.
    pub fn desktop_source(&self) -> Option<SourceId> {
        (!self.has_desktop_channel()).then(|| SourceId::new(DESKTOP))
    }

    /// Whether the stream mix has everything that the computer plays, through a channel that records
    /// an output or the desktop, or will have it as soon as the mixer runs for the first time.
    pub fn has_desktop_channel(&self) -> bool {
        self.has_desktop_beside(None)
    }

    /// The same without the channel `ignored`, for what would be true if that had another source.
    pub fn has_desktop_beside(&self, ignored: Option<ChannelId>) -> bool {
        if self.0.awaits_desktop.load(Ordering::Acquire) {
            return true;
        }
        let config = self.config().unwrap_or_default();
        let devices = (self.mixer().map(|mixer| mixer.devices())).unwrap_or_default();
        let mut channels = config.channels.iter();
        channels.any(|channel| {
            if Some(channel.id) == ignored {
                return false;
            }
            let SourceConfig::Device { device } = &channel.source else {
                return false;
            };
            // It may not be in the list yet.
            let is_desktop = matches!(device, DeviceSelection::Id(id)
                if id.as_str() == deck_audio::DESKTOP_SOUND);
            let device = devices.resolve(deck_audio::Direction::Input, device);
            let is_output = |device: &deck_audio::DeviceInfo| {
                // One program is not everything.
                device.is_loopback && !device.id.as_str().starts_with("wasapi-process:")
            };
            !channel.muted
                && !channel.stream.muted
                && (is_desktop || device.is_some_and(is_output))
                && self.app_channel(channel.id).is_none()
        })
    }

    /// The names of the voices and streams of a Discord call that the stream mix has from channels of
    /// their own. Discord plays them as well.
    pub fn discord_in_stream(&self) -> Vec<String> {
        let channels = self.config().unwrap_or_default().channels.into_iter();
        let is_heard = |channel: &deck_audio::ChannelConfig| {
            !channel.muted
                && !channel.stream.muted
                && matches!(&channel.source, SourceConfig::Push { key }
                    if DiscordChannels::is_played(key))
        };
        let heard = channels.filter(is_heard);
        heard.map(|channel| channel.name).collect()
    }

    /// Where Discord itself plays: on the desktop, in the stream mix through a channel for
    /// applications, or both. On the desktop if that cannot be told.
    pub fn discord_place(&self) -> DiscordPlace {
        let unknown = DiscordPlace {
            on_desktop: true,
            in_stream: false,
        };
        let Ok(graph) = self.0.routing.graph() else {
            return unknown;
        };
        let is_discord = |node: &&deck_routing::Node| {
            let names = [&node.app.name, &node.app.binary];
            (names.iter()).any(|name| name.to_lowercase().contains("discord"))
        };
        let mut streams = graph
            .streams(Direction::Playback)
            .filter(is_discord)
            .peekable();
        if streams.peek().is_none() {
            return unknown;
        }
        let config = self.config().unwrap_or_default();
        let routes = lock(&self.0.extras).routes.clone();
        // The outputs of the channels, and whether the stream mix has them. By their names, as the
        // router may be busy, and this is asked while a page is drawn.
        let routing: RoutingConfig = self.0.settings.get();
        let specs = routing.device_specs(deck_routing::DEFAULT_NAMESPACE);
        let own = |route: &str| {
            let is_same =
                |device: &DeckDevice| matches!(device, DeckDevice::Channel(id) if id == route);
            let spec = specs.iter().find(|(device, _)| is_same(device));
            spec.map(|(_, spec)| spec.name.as_str())
        };
        let channels: BTreeMap<_, _> = (routing.channels.iter())
            .filter_map(|route| {
                let name = route.device.as_deref().or_else(|| own(&route.id))?;
                let output = graph.nodes.values().find(|node| node.name == name)?;
                let channel = config.channel(*routes.get(&route.id)?)?;
                Some((output.id, !channel.muted && !channel.stream.muted))
            })
            .collect();
        let mut place = DiscordPlace::default();
        for stream in streams {
            let devices = graph.devices_of(stream.id);
            let mut heard = devices.iter().filter_map(|device| channels.get(device));
            match heard.next() {
                Some(first) => place.in_stream |= *first || heard.any(|in_stream| *in_stream),
                None => place.on_desktop = true,
            }
        }
        place
    }

    /// Whether [`DESKTOP`] has what the mixer plays in it, too, because this system cannot tell them
    /// apart. Recorded besides a mix, the soundboard would then be heard twice.
    pub fn desktop_has_mixer(&self) -> bool {
        // Windows and macOS leave the deck out of the sound of the desktop.
        !cfg!(any(windows, target_os = "macos")) && !self.0.routing.can_copy_desktop()
    }

    /// The real microphones that whoever records the deck's microphone hears.
    pub fn microphones(&self) -> Vec<MixMicrophone> {
        let config = self.told_config().unwrap_or_default();
        let devices = (self.mixer().map(|mixer| mixer.devices())).unwrap_or_default();
        let graph = self.0.routing.graph().ok();
        // Then none of them is in the mix, whichever device was muted.
        let is_user_muted = self.0.routing.microphone_mute().is_muted;
        let channels = config.channels.iter();
        let channels = channels.filter(|channel| self.is_voice(channel, &devices));
        let find = |channel: &deck_audio::ChannelConfig| {
            let SourceConfig::Device { device } = &channel.source else {
                return None;
            };
            let input = devices.resolve(deck_audio::Direction::Input, device);
            let name = input.map(|input| input.id.name().to_owned());
            let (name, label, is_present) = match device {
                DeviceSelection::Id(id) => {
                    let label = input.map_or(id.name(), |input| &input.name);
                    let name = Some(id.name().to_owned());
                    (name, Some(label.to_owned()), input.is_some())
                }
                // What it stands for is the routing's to say, and the list may be a little older.
                _ => match self.0.routing.system_microphone().inherited {
                    Some(real) => (Some(real.name), Some(real.label), real.is_present),
                    None => (name, input.map(|input| input.name.clone()), input.is_some()),
                },
            };
            let node = graph.as_ref().zip(name.as_deref());
            let node = node.and_then(|(graph, name)| graph.node_by_name(name));
            let volume = node.and_then(|node| node.volume);
            Some(MixMicrophone {
                name: label,
                is_present,
                is_muted: channel.muted,
                is_muted_in_system: is_user_muted || volume.is_some_and(|volume| volume.muted),
            })
        };
        channels.filter_map(find).collect()
    }

    /// Whether a channel gives the user's voice to the microphone mix, muted or not.
    fn is_voice(
        &self,
        channel: &deck_audio::ChannelConfig,
        devices: &deck_audio::DeviceList,
    ) -> bool {
        channel.to_microphone && self.has_voice(channel, devices)
    }

    /// Whether a channel records a microphone, and not what an application or the computer plays.
    pub fn is_microphone(&self, id: ChannelId) -> bool {
        let Ok(config) = self.config() else {
            return false;
        };
        let devices = (self.mixer().map(|mixer| mixer.devices())).unwrap_or_default();
        (config.channel(id)).is_some_and(|channel| self.has_voice(channel, &devices))
    }

    /// Whether a channel records a microphone, or another input that is not known to be what the
    /// computer plays.
    fn has_voice(
        &self,
        channel: &deck_audio::ChannelConfig,
        devices: &deck_audio::DeviceList,
    ) -> bool {
        let is_microphone = match &channel.source {
            SourceConfig::Device {
                device: DeviceSelection::None,
            } => false,
            SourceConfig::Device { device } => {
                let input = devices.resolve(deck_audio::Direction::Input, device);
                channel.source.is_microphone() && !input.is_some_and(|input| input.is_loopback)
            }
            _ => false,
        };
        is_microphone && self.app_channel(channel.id).is_none()
    }

    /// What the channels record: the inputs in the microphone mix, and the names of the others.
    fn inputs(
        &self,
        config: &MixerConfig,
        devices: &deck_audio::DeviceList,
    ) -> (MicrophoneInputs, Vec<String>) {
        let mut inputs = MicrophoneInputs {
            recorded: Vec::new(),
            has_microphone: false,
        };
        let mut apart = Vec::new();
        for channel in &config.channels {
            let SourceConfig::Device { device } = &channel.source else {
                continue;
            };
            inputs.has_microphone |= self.is_voice(channel, devices);
            let input = devices.resolve(deck_audio::Direction::Input, device);
            let name = match device {
                DeviceSelection::Id(id) => Some(id.name().to_owned()),
                _ => input.map(|input| input.id.name().to_owned()),
            };
            let device = match device {
                DeviceSelection::Default => Some(DeviceRef::Default),
                _ => name.clone().map(DeviceRef::Device),
            };
            match channel.to_microphone {
                true => inputs.recorded.extend(device),
                false => apart.extend(name),
            }
        }
        // One that both kinds of channels record counts for the call.
        let recorded = |name: &String| inputs.recorded.contains(&DeviceRef::Device(name.clone()));
        apart.retain(|name| !recorded(name));
        (inputs, apart)
    }

    /// Keeps this audio system from recording the deck's microphone.
    fn guarded(&self, backend: Box<dyn deck_audio::Backend>) -> Guarded {
        let service = self.clone();
        let hears = Box::new(move |input: &str| service.hears_itself(input));
        Guarded::new(backend, self.0.inputs.clone(), hears)
    }

    /// Whether the deck's microphone is heard in an input, through a filter for example.
    fn hears_itself(&self, input: &str) -> bool {
        let Ok(graph) = self.0.routing.graph() else {
            return false;
        };
        // "x.monitor" records what is played into "x".
        let monitored = input.strip_suffix(".monitor");
        let input = graph.node_by_name(input);
        let Some(input) = input.or_else(|| graph.node_by_name(monitored?)) else {
            return false;
        };
        let ours = self.0.inputs.microphone();
        let mut ours = ours.iter().filter_map(|name| graph.node_by_name(name));
        ours.any(|ours| graph.is_heard_in(ours.id, input.id))
    }

    /// The names under which the deck's own devices may appear in a list of devices.
    fn own_names(&self, config: &RoutingConfig) -> Vec<String> {
        let config = RoutingConfig {
            route_effects: true,
            ..config.clone()
        };
        let mut own: Vec<String> = config
            .device_specs(deck_routing::DEFAULT_NAMESPACE)
            .into_iter()
            .flat_map(|(_, spec)| {
                [
                    format!("{}.monitor", spec.name),
                    spec.name,
                    spec.description,
                ]
            })
            .collect();
        for direction in [Direction::Playback, Direction::Recording] {
            if let Some(node) = self.0.routing.resolve(&DeviceRef::Microphone, direction) {
                own.extend([node.name, node.description]);
            }
        }
        own
    }

    /// The devices that the user can choose as the source of a channel: not the deck's own, which
    /// would make the mixer hear itself.
    pub fn foreign_devices(&self) -> deck_audio::DeviceList {
        let mut devices = self
            .mixer()
            .map(|mixer| mixer.devices())
            .unwrap_or_default();
        let own = lock(&self.0.own);
        let copies = format!("{}.app.", deck_routing::DEFAULT_NAMESPACE);
        devices
            .0
            .retain(|device| !is_named(device, &own) && !device.id.name().starts_with(&copies));
        devices
    }

    /// Where a sound output beside the mixer plays, such as that for recordings: where the user hears the
    /// mixer, and without that the default output or another real one. `devices` are those of that output.
    pub(super) fn output_beside(&self, devices: &deck_audio::DeviceList) -> DeviceSelection {
        let monitor = self.mixer().map(|mixer| mixer.config().monitor.device);
        if let Ok(DeviceSelection::Id(id)) = monitor
            && devices.find(deck_audio::Direction::Output, &id).is_some()
        {
            return DeviceSelection::Id(id);
        }
        let mut config: RoutingConfig = self.0.settings.get();
        config.desktop_device = true;
        let avoided = avoided_names(&config, self.own_names(&config));
        let copies = format!("{}.app.", deck_routing::DEFAULT_NAMESPACE);
        layout::real_output(devices, None, |device| {
            is_named(device, &avoided) || device.id.name().starts_with(&copies)
        })
    }

    /// `is_furnished` is false for a new mixer that never ran. It is not written down, or the next
    /// start would take it for one from which the user has removed the microphone.
    fn write(&self, config: &MixerConfig, is_furnished: bool) {
        if self.0.is_locked.load(Ordering::Acquire) {
            return;
        }
        let extras = {
            let chains = lock(&self.0.chains);
            let mut extras = lock(&self.0.extras);
            for (target, entry) in &*chains {
                extras.set_chain(*target, entry.stored());
            }
            extras
                .channels
                // The other ones wait for `keep_effects`.
                .retain(|id, _| {
                    let id = ChannelId(*id);
                    config.channel(id).is_some() || joined_into(config, id).is_some()
                });
            extras.clone()
        };
        let extras = save_json(&self.0.extras_file, &extras).map_err(AudioError::File);
        let mixer = is_furnished.then(|| config.save(&self.0.mixer_file));
        for result in [mixer.unwrap_or(Ok(())), extras] {
            if let Err(error) = result {
                let problem = format!("the mixer could not be saved: {error}");
                let diagnostic = Diagnostic::warning(ServiceId::Audio, "save", problem);
                self.0.diagnostics.report(diagnostic);
                return;
            }
        }
        self.0.diagnostics.clear(ServiceId::Audio, "save");
    }
}

/// Writes down that the soundboard came into the microphone mix or left it, whoever did it:
/// others stop hearing sounds with that, and nobody remembers why later.
fn log_soundboard(before: &MixerConfig, now: &MixerConfig) {
    for channel in &now.channels {
        if !channel.source.is_split() {
            continue;
        }
        let is_in = |config: &MixerConfig| {
            let channel = config.channel(channel.id)?;
            Some(channel.to_microphone && !channel.muted)
        };
        let what = match (is_in(before), is_in(now)) {
            (before, now) if before == now => continue,
            (_, Some(true)) => "is in the microphone mix now",
            (Some(_), _) => "is no longer in the microphone mix",
            (None, _) => continue,
        };
        log::info!("the channel \"{}\" {what}", channel.name);
    }
}

/// The names of the devices into which nothing of the deck may play: its `own`, and existing ones that channels
/// record. Those are the user's, but the monitor mix would play into itself there.
fn avoided_names(config: &RoutingConfig, own: Vec<String>) -> Vec<String> {
    let recorded = config.channels.iter().filter_map(|c| c.device.clone());
    own.into_iter().chain(recorded).collect()
}

fn is_soundboard(mixer: &MixerHandle, id: ChannelId) -> bool {
    mixer
        .channel(id)
        .is_some_and(|channel| channel.source.is_split())
}

/// Whether a channel stands for sound that does not pass the mixer.
fn is_outside(mixer: &MixerHandle, id: ChannelId) -> bool {
    let channel = mixer.channel(id);
    channel.is_some_and(|channel| channel.source.is_outside())
}

/// The channel of the routes.
fn outside_channel(config: &MixerConfig) -> Option<&deck_audio::ChannelConfig> {
    let mut channels = config.channels.iter();
    channels.find(|channel| channel.source.is_outside())
}

/// The level and mute of all routes. Without a channel for them each has its own alone.
fn route_master(config: &MixerConfig) -> RouteMaster {
    let master = outside_channel(config).map(|channel| {
        let gain_db = match channel.monitor.gain_db {
            db if db <= MIN_DB => f32::NEG_INFINITY,
            db => db,
        };
        RouteMaster::new(gain_db, channel.muted)
    });
    master.unwrap_or_default()
}

/// The channel that has what the channel `id` was before; see
/// [`joined`](deck_audio::ChannelConfig::joined).
fn joined_into(config: &MixerConfig, id: ChannelId) -> Option<ChannelId> {
    let mut channels = config.channels.iter();
    let channel = channels.find(|channel| channel.joined == Some(id))?;
    Some(channel.id)
}

/// Whether a device has one of these names, inside or on the outside.
fn is_named(device: &deck_audio::DeviceInfo, names: &[String]) -> bool {
    let mut names = names.iter();
    names.any(|name| device.id.name() == name || device.name == *name)
}

/// What a chain in a mixer of this format has to process.
pub(super) fn spec_for(format: deck_core::media::AudioFormat) -> ProcessSpec {
    ProcessSpec {
        sample_rate: format.sample_rate,
        channels: usize::from(format.channels),
        max_block: format.frames_in(EngineConfig::default().block).max(1),
    }
}

/// The id under which a channel can be recorded, before its faders and behind its effects.
pub fn tap_id(channel: ChannelId) -> SourceId {
    SourceId::new(format!("{TAP_PREFIX}channel:{}", channel.0))
}

/// The id under which what one application plays can be recorded.
fn app_id(key: &str) -> SourceId {
    SourceId::new(format!("{APP_PREFIX}{key}"))
}

fn parse_tap(id: &SourceId) -> Option<TapPoint> {
    match id.as_str().strip_prefix(TAP_PREFIX)? {
        "stream" => Some(TapPoint::Mix(MixId::Stream)),
        "monitor" => Some(TapPoint::Mix(MixId::Monitor)),
        "microphone" => Some(TapPoint::Mix(MixId::Microphone)),
        channel => {
            let id = channel.strip_prefix("channel:")?.parse().ok()?;
            Some(TapPoint::ChannelPreFader(ChannelId(id)))
        }
    }
}

/// A running spectrum analysis, from [`Audio::spectrum`].
pub struct Spectrum {
    analyzer: Option<SpectrumAnalyzer>,
    home: SharedAnalyzer,
}

impl Spectrum {
    /// The level of each band in dB, `elapsed` after the last call. Empty when somebody else has
    /// the analyzer.
    pub fn update(&mut self, elapsed: Duration) -> &[f32] {
        match &mut self.analyzer {
            Some(analyzer) => analyzer.update(elapsed.as_secs_f32()),
            None => &[],
        }
    }

    /// The analyzer, for the frequencies of the bands.
    pub fn analyzer(&self) -> Option<&SpectrumAnalyzer> {
        self.analyzer.as_ref()
    }
}

impl Drop for Spectrum {
    fn drop(&mut self) {
        if let Some(mut analyzer) = self.analyzer.take() {
            analyzer.set_active(false);
            // Unless the chain has got another one meanwhile.
            lock(&self.home).get_or_insert(analyzer);
        }
    }
}

/// Owns the engine, on a thread of its own.
struct Keeper {
    service: Audio,
    commands: commands::Commands,
    open: Factory<Box<dyn deck_audio::Backend>>,
    engine: Option<AudioEngine>,
    events: Option<Receiver<AudioEvent>>,
    /// The mixer as it was seen last.
    config: MixerConfig,
    /// There was no mixer yet.
    is_new: bool,
    /// Since when `config` differs from the file.
    changed_at: Option<Instant>,
    restart_at: Option<Instant>,
    /// Whether the engine measures levels.
    is_metering: bool,
    /// Whether the output of each mix is missing or cannot be opened.
    waiting: [bool; MixId::COUNT],
    guard: FeedbackGuard,
}

impl Keeper {
    fn run(
        &mut self,
        changes: &Receiver<deck_core::settings::SettingsChange>,
        routing: &Receiver<RouterEvent>,
        graph: &Receiver<()>,
        ended: &Receiver<()>,
    ) {
        enum Next {
            Graph,
            Engine(Option<AudioEvent>),
            Settings(String),
            Routing(RouterEvent),
            End,
        }
        let mut tick_at = Instant::now();
        loop {
            let metering = self.engine.is_some() && self.service.0.meters.subscriber_count() > 0;
            if let Some(engine) = &self.engine
                && metering != self.is_metering
            {
                // Without it a mixer that nobody hears does not even open the microphone.
                engine.handle().set_metering(metering);
                self.is_metering = metering;
            }
            let pause = if metering { METER_INTERVAL } else { TICK };
            let mut selector = Selector::new().recv(ended, |_| Next::End);
            if let Some(events) = &self.events {
                selector = selector.recv(events, |event| Next::Engine(event.ok()));
            }
            let next = selector
                .recv(changes, |change| {
                    change.map_or(Next::End, |change| Next::Settings(change.section))
                })
                .recv(routing, |event| event.map_or(Next::End, Next::Routing))
                .recv(graph, |event| event.map_or(Next::End, |()| Next::Graph))
                .wait_timeout(pause);
            match next {
                Ok(Next::End) => break,
                Ok(Next::Engine(event)) => self.on_engine(event),
                Ok(Next::Settings(section)) if section == AudioSettings::NAME => {
                    self.follow_settings();
                }
                Ok(Next::Settings(section)) if section == RoutingConfig::NAME => {
                    self.follow_microphone();
                    self.arrange();
                }
                Ok(Next::Routing(
                    RouterEvent::DeviceCreated(..) | RouterEvent::DeviceRemoved(_),
                )) => {
                    self.follow_microphone();
                    self.arrange();
                }
                Ok(Next::Routing(RouterEvent::SystemMicrophone(_))) => self.follow_microphone(),
                Ok(Next::Routing(RouterEvent::MicrophoneMute(_))) => self.follow_mute(),
                Ok(Next::Graph) => self.look_for_listeners(),
                Ok(_) | Err(_) => {}
            }
            if metering && let Some(engine) = &self.engine {
                let meters = engine.handle().meters();
                self.service.0.meters.publish(Arc::new(meters));
            }
            if tick_at.elapsed() >= TICK {
                tick_at = Instant::now();
                self.tick();
            }
        }
        self.look();
        self.save();
        self.engine = None;
    }

    /// Starts or stops the engine, as the user wants.
    fn follow_settings(&mut self) {
        let wanted = self.service.0.settings.get::<AudioSettings>().enabled;
        if wanted && self.engine.is_none() {
            self.start_engine();
        } else if !wanted {
            self.restart_at = None;
            if self.engine.is_some() {
                self.look();
                self.save();
                self.drop_engine();
            }
            self.service.0.routing.follow_mixer(false);
            self.service.0.slot.off();
        }
    }

    fn drop_engine(&mut self) {
        // First, so that no chain is attached to the old mixer after this.
        self.service.0.slot.starting();
        self.engine = None;
        self.events = None;
        // The next mixer knows nothing of the mute.
        self.service.0.routing.hold_voice(false);
        for entry in lock(&self.service.0.chains).values_mut() {
            entry.attached = false;
        }
    }

    fn start_engine(&mut self) {
        let inner = &self.service.0;
        let is_restart = self.restart_at.take().is_some();
        inner.slot.starting();
        self.follow_microphone();
        let engine = (self.open)().and_then(|backend| {
            let backend = Box::new(self.service.guarded(backend));
            let engine = AudioEngine::start_with(EngineConfig::default(), backend);
            let engine = engine.map_err(AudioServiceError::from);
            let ready = engine.and_then(|engine| {
                let mixer = engine.handle();
                if inner.routing.microphone_mute().is_muted {
                    // The device may still let sounds through from before.
                    mixer.hold_from_microphone(&MixerConfig::default(), Some(&[]))?;
                }
                mixer.apply_config(self.config.clone())?;
                layout::furnish(&mixer, self.is_new)?;
                layout::furnish_routes(&mixer)?;
                if layout::HAS_DESKTOP && self.is_new {
                    layout::furnish_desktop(&mixer)?;
                }
                Ok(engine)
            });
            ready.map_err(|error| ServiceError::unavailable(ServiceId::Audio, error))
        });
        let engine = match engine {
            Ok(engine) => engine,
            Err(error) => {
                inner.diagnostics.report_failure(&error);
                inner.routing.follow_mixer(false);
                inner.slot.failed(error);
                return;
            }
        };
        self.is_new = false;
        self.is_metering = true;
        let mixer = engine.handle();
        // Before there are routes.
        (inner.routing).set_route_master(|| Some(route_master(&mixer.config())));
        inner.routing.follow_mixer(true);
        inner.diagnostics.clear_failure(ServiceId::Audio);
        self.events = Some(mixer.subscribe());
        self.engine = Some(engine);
        self.arrange();
        self.attach_chains(&mixer);
        let _ = self.service.0.slot.ready(mixer.clone());
        // Its channel speaks for itself now.
        (self.service.0.awaits_desktop).store(false, Ordering::Release);
        // Those that were edited for the first time a moment ago, when the mixer was not there yet.
        self.attach_chains(&mixer);
        if is_restart {
            self.service.0.news.publish(AudioNews::EngineRestarted);
        }
        self.look();
    }

    fn on_engine(&mut self, event: Option<AudioEvent>) {
        let Some(event) = event else {
            self.events = None;
            return;
        };
        let diagnostics = self.service.0.diagnostics.clone();
        match &event {
            AudioEvent::EngineFailed => {
                diagnostics.report(Diagnostic::warning(
                    ServiceId::Audio,
                    "engine",
                    "the mixer crashed and was started again",
                ));
                self.drop_engine();
                self.restart_at = Some(Instant::now() + RESTART_DELAY);
            }
            AudioEvent::StreamFailed { endpoint, reason } => {
                let key = format!("stream:{endpoint:?}");
                diagnostics.report(Diagnostic::warning(ServiceId::Audio, key, reason.clone()));
            }
            AudioEvent::StreamStarted { endpoint, .. } => {
                diagnostics.clear(ServiceId::Audio, &format!("stream:{endpoint:?}"));
            }
            AudioEvent::ProcessorFailed { point, reason } => {
                self.on_crashed_chain(*point, reason);
            }
            AudioEvent::DevicesChanged(_) | AudioEvent::DefaultChanged { .. } => self.arrange(),
            _ => {}
        }
        self.service.0.news.publish(AudioNews::Engine(event));
    }

    /// Puts the chain back without its effects, since a soundboard channel is silent without it.
    fn on_crashed_chain(&mut self, point: MeterPoint, reason: &str) {
        let target = match point {
            MeterPoint::Channel(id) => ChainTarget::Channel(id),
            MeterPoint::Mix(mix) => ChainTarget::Mix(mix),
        };
        self.service.on_crashed_chain(target, reason);
        if let Some(engine) = &self.engine {
            self.attach_chains(&engine.handle());
        }
    }

    /// Makes channels and outputs fit the virtual devices and the devices of the system.
    fn arrange(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let mixer = engine.handle();
        let inner = &self.service.0;
        let mut config: RoutingConfig = inner.settings.get();
        let devices = mixer.devices();
        let resolve = |device, direction| inner.routing.resolve(&device, direction);
        let feed_node = resolve(DeviceRef::Microphone, Direction::Playback).map(|node| node.name);
        let stream_node = resolve(DeviceRef::Stream, Direction::Playback).map(|node| node.name);
        let output = |device, resolved: &Option<String>| {
            layout::mix_output(&config, &device, resolved.as_deref(), &devices)
        };
        let feed = output(DeckDevice::MicrophoneFeed, &feed_node);
        let stream = output(DeckDevice::Stream, &stream_node).filter(|_| config.stream_device);

        config.desktop_device = true;
        let own = self.service.own_names(&config);
        lock(&inner.own).clone_from(&own);
        let avoided = avoided_names(&config, own);
        let ours = |device: &deck_audio::DeviceInfo| is_named(device, &avoided);

        let result = {
            let mut extras = lock(&inner.extras);
            let before = extras.clone();
            // Read again under the lock, because a channel may have been removed meanwhile.
            let routes = layout::routes(&inner.settings.get(), &devices);
            let mut result = layout::sync_routes(&mixer, &mut extras.routes, &routes);
            let Extras {
                microphone_connected,
                stream_connected,
                ..
            } = &mut *extras;
            for (mix, device, is_connected) in [
                (MixId::Microphone, feed, microphone_connected),
                (MixId::Stream, stream, stream_connected),
            ] {
                if result.is_ok()
                    && !*is_connected
                    && let Some(device) = device
                {
                    // An output that the user chose before there was this one stays.
                    if mixer.config().mix(mix).device == DeviceSelection::None {
                        result = mixer.select_output(mix, DeviceSelection::Id(device));
                    }
                    *is_connected = result.is_ok();
                }
            }
            if *extras != before {
                inner.dirty.store(true, Ordering::Release);
            }
            result
        };
        let result = result.and_then(|()| (self.guard).follow(&mixer, &devices, ours));
        match result {
            Ok(()) => inner.diagnostics.clear(ServiceId::Audio, "layout"),
            Err(error) => {
                let problem = format!("the mixer does not fit the audio devices: {error}");
                let diagnostic = Diagnostic::warning(ServiceId::Audio, "layout", problem);
                inner.diagnostics.report(diagnostic);
            }
        }
        self.check_server(&devices);
        self.look_for_listeners();
        self.follow_mute();
        self.tell_paths(&mixer);
        self.tell_feed();
    }

    /// Lets the routing know how sound passes the mixer.
    fn tell_paths(&self, mixer: &MixerHandle) {
        let routes = lock(&self.service.0.extras).routes.clone();
        let route_of = |id| {
            let mut routes = routes.iter();
            routes.find_map(|(route, channel)| (*channel == id).then(|| route.clone()))
        };
        let without_us = deck_audio::desktop_is_without_us();
        let paths = layout::mixer_paths(&mixer.config(), &mixer.devices(), without_us, route_of);
        self.service.0.routing.follow_paths(paths);
    }

    /// Tells the guard of the inputs which devices are the deck's own, and which microphone the
    /// deck's stands for.
    fn follow_microphone(&self) {
        let inner = &self.service.0;
        let own = self.service.own_names(&inner.settings.get());
        let resolve = |direction| inner.routing.resolve(&DeviceRef::Microphone, direction);
        let sides = [Direction::Playback, Direction::Recording].map(resolve);
        let sides = sides.into_iter().flatten().map(|node| node.name);
        let inherited = inner.routing.system_microphone().inherited;
        inner.inputs.set(own, sides.collect(), inherited);
    }

    /// Keeps the voice out of the microphone mix while the user is muted in the system, and says when
    /// that is done. Everything else in the mix goes on, and the voice does so in the other mixes, as
    /// far as the real microphone is not muted itself.
    fn follow_mute(&self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let mixer = engine.handle();
        let routing = &self.service.0.routing;
        // As it is now: the message may be older.
        let is_muted = routing.microphone_mute().is_muted;
        let (config, devices) = (mixer.config(), mixer.devices());
        let channels = config.channels.iter();
        let voices = channels.filter(|c| is_muted && self.service.has_voice(c, &devices));
        let voices: Vec<ChannelId> = voices.map(|channel| channel.id).collect();
        match mixer.hold_from_microphone(&config, is_muted.then_some(&voices)) {
            Ok(()) => routing.hold_voice(is_muted),
            Err(error) => {
                routing.hold_voice(false);
                log::warn!("the microphone mix does not follow the mute: {error}");
            }
        }
    }

    /// Tells the routing whether anything would be heard in the deck's microphone, without which it
    /// must not become the microphone of the system, and which inputs those are.
    fn tell_feed(&self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let mixer = engine.handle();
        let inner = &self.service.0;
        let devices = mixer.devices();
        let config = mixer.config();
        let (inputs, apart) = self.service.inputs(&config, &devices);
        inner.inputs.set_apart(apart);
        let feed = (inner.routing).resolve(&DeviceRef::Microphone, Direction::Playback);
        let mut outputs = devices.of(deck_audio::Direction::Output);
        let feed = feed.and_then(|feed| outputs.find(|device| device.id.name() == feed.name));
        // Neither yes nor no while the device is being made.
        let plays = feed.map(|feed| {
            config.mix(MixId::Microphone).device == DeviceSelection::Id(feed.id.clone())
        });
        if let Some(plays) = plays {
            inner.routing.follow_feed(plays, inputs);
        }
    }

    /// On Linux the deck's own devices are in the sound server. The mixer falls back to the hardware
    /// when it cannot reach the server, and then has none of them.
    fn check_server(&self, devices: &deck_audio::DeviceList) {
        const KEY: &str = "server";
        let inner = &self.service.0;
        let is_reached = |device: &deck_audio::DeviceInfo| device.id.as_str().starts_with("pulse");
        if !cfg!(target_os = "linux")
            || devices.0.is_empty()
            || devices.0.iter().any(is_reached)
            || inner.routing.devices().is_empty()
        {
            inner.diagnostics.clear(ServiceId::Audio, KEY);
            return;
        }
        let problem = "the mixer does not reach PipeWire's PulseAudio server, so it uses the \
                       hardware directly and the virtual devices are silent";
        inner.diagnostics.report(
            Diagnostic::warning(ServiceId::Audio, KEY, problem)
                .with_fix("Install pipewire-pulse and start it, then restart Rizzy Deck."),
        );
    }

    /// Tells the engine which mixes somebody hears. It lets the others rest, and closes the devices
    /// that only they need, the microphone included.
    fn look_for_listeners(&self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let mixer = engine.handle();
        let config = mixer.config();
        let routing = &self.service.0.routing;
        let graph = routing.graph().ok();
        let devices = routing
            .with_router(deck_routing::Router::devices)
            .unwrap_or_default();
        for (mix, input, output) in [
            (
                MixId::Microphone,
                DeckDevice::MicrophoneFeed,
                Some(DeckDevice::Microphone),
            ),
            (MixId::Stream, DeckDevice::Stream, None),
        ] {
            let is_ours = |device: &&deck_routing::VirtualDevice| {
                let wanted = &config.mix(mix).device;
                matches!(wanted, DeviceSelection::Id(id) if id.name() == device.spec.name)
            };
            let nodes: Vec<_> = devices
                .get(&input)
                .filter(is_ours)
                .into_iter()
                .chain(output.and_then(|output| devices.get(&output)))
                .map(|device| device.node)
                .collect();
            let is_ours = devices.get(&input).as_ref().is_some_and(is_ours);
            let is_heard = !is_ours
                || graph
                    .as_ref()
                    .is_none_or(|graph| layout::has_listener(graph, &nodes));
            mixer.set_in_use(Endpoint::Mix(mix), is_heard);
        }
    }

    fn tick(&mut self) {
        if self.restart_at.is_some_and(|at| Instant::now() >= at) {
            self.start_engine();
        }
        let mut moved = Vec::new();
        for (target, entry) in &mut *lock(&self.service.0.chains) {
            if entry.maintain() {
                moved.push(*target);
            }
        }
        for target in moved {
            self.service.0.news.publish(AudioNews::ChainMoved(target));
        }
        if !lock(&self.service.0.voiced).is_empty() {
            self.service.update_rests();
        }
        self.look();
        if self
            .changed_at
            .is_some_and(|since| since.elapsed() >= SAVE_DELAY)
        {
            self.save();
        }
    }

    /// Notices what was changed since the last look.
    fn look(&mut self) {
        if self.service.0.dirty.swap(false, Ordering::AcqRel) {
            self.changed_at = Some(Instant::now());
            // Of two edits at once the routing may have heard in the wrong order.
            self.service.tell_route_effects();
        }
        let Some(engine) = &self.engine else {
            return;
        };
        let mixer = engine.handle();
        // The engine does not tell of a device that is not there.
        let waiting = MixId::ALL.map(|mix| {
            let status = mixer.stream_status(Endpoint::Mix(mix));
            matches!(status.state, StreamState::Waiting(_))
        });
        if std::mem::replace(&mut self.waiting, waiting) != waiting {
            self.service.0.news.publish(AudioNews::OutputsChanged);
        }
        let config = mixer.config();
        if config == self.config {
            return;
        }
        self.service.tell_route_master();
        let channels = |config: &MixerConfig| -> Vec<ChannelId> {
            config.channels.iter().map(|channel| channel.id).collect()
        };
        if channels(&config) != channels(&self.config) {
            lock(&self.service.0.chains).retain(|target, _| match target {
                ChainTarget::Channel(id) => config.channel(*id).is_some(),
                ChainTarget::Mix(_) => true,
            });
            self.attach_chains(&mixer);
        }
        let outputs = |config: &MixerConfig| MixId::ALL.map(|mix| config.mix(mix).device.clone());
        if outputs(&config) != outputs(&self.config) {
            self.look_for_listeners();
        }
        self.tell_paths(&mixer);
        let inputs = |config: &MixerConfig| -> Vec<_> {
            let channels = config.channels.iter();
            let input = channels.map(|channel| (channel.source.clone(), channel.to_microphone));
            input.collect()
        };
        if outputs(&config) != outputs(&self.config) || inputs(&config) != inputs(&self.config) {
            self.tell_feed();
        }
        if inputs(&config) != inputs(&self.config) {
            self.follow_mute();
        }
        log_soundboard(&self.config, &config);
        *lock(&self.service.0.known) = Some(config.clone());
        self.commands.sync(&config);
        self.config = config;
        self.changed_at = Some(Instant::now());
        self.service.0.news.publish(AudioNews::MixerChanged);
    }

    /// Gives every channel in the mixes and every mix its chain.
    fn attach_chains(&self, mixer: &MixerHandle) {
        let config = mixer.config();
        let channels = config.channels.iter();
        let channels = channels.filter(|channel| !channel.source.is_outside());
        let channels = channels.map(|c| ChainTarget::Channel(c.id));
        let mut chains = lock(&self.service.0.chains);
        for target in channels.chain(MixId::ALL.map(ChainTarget::Mix)) {
            if let Err(error) = self.service.attached(&mut chains, mixer, target) {
                // The channel was removed a moment ago, or the engine is about to be restarted.
                log::warn!("no effects for {target:?}: {error}");
            }
        }
    }

    fn save(&mut self) {
        if self.changed_at.take().is_some() {
            let mut config = self.config.clone();
            self.guard.restore(&mut config);
            self.service.write(&config, !self.is_new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_have_ids() {
        assert_eq!(
            parse_tap(&"mixer:stream".into()),
            Some(TapPoint::Mix(MixId::Stream))
        );
        let id = ChannelId(12);
        assert_eq!(parse_tap(&tap_id(id)), Some(TapPoint::ChannelPreFader(id)));
        assert!(Audio::is_tap(&tap_id(id)));
        assert!(Audio::is_tap(&DESKTOP.into()));
        for other in ["mixer:channel:x", "mixer:", "discord:1:voice", DESKTOP] {
            assert_eq!(parse_tap(&other.into()), None, "{other}");
        }
    }
}
