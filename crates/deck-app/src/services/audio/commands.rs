//! The commands of the mixer, for shortcuts, the palette and macros.
//!
//! | Command | Arguments | Does |
//! |---|---|---|
//! | `mixer.channel.<id>.toggle_mute`, `.mute`, `.unmute` | | A channel, everywhere |
//! | `mixer.channel.<id>.toggle_mute.<mix>` | | A channel in the `monitor`, `stream` or `microphone` mix |
//! | `mixer.channel.<id>.volume_up`, `.volume_down` | | Both faders of a channel |
//! | `mixer.channel.<id>.toggle_solo` | | Listens to a channel alone |
//! | `mixer.channel.<id>.toggle_effects` | | The effects of a channel |
//! | `mixer.mix.<mix>.toggle_mute`, `.mute`, `.unmute`, `.volume_up`, `.volume_down`, `.toggle_effects` | | A whole mix |
//! | `mixer.set_mute` | [`Place`], `muted` | Mutes, unmutes, or switches without `muted` |
//! | `mixer.set_volume` | [`Place`], `db` | Moves a fader to a level |
//! | `mixer.adjust_volume` | [`Place`], `db` | Moves a fader by so much |
//! | `mixer.set_solo` | `channel`, `solo` | Listens to a channel alone, or switches without `solo` |
//! | `mixer.set_effects` | `channel` or `mix`, `on` | The effects, or switches them without `on` |
//!
//! The soundboard is one channel with two sides. Its `<id>` is `soundboard`: the numbers of the two
//! channels it had before still work, as do their names, and are each about its own side.
//!
//! The channel of the routes has neither solo nor a part in a mix, and no effects yet. Its `<id>` is
//! `app-router`, by which the commands with arguments find it, too, whatever the user calls it.
//!
//! The commands of the channels follow the mixer: [`Commands::sync`] is called when it changed.

use super::{Audio, AudioServiceError, ChainTarget};
use crate::services::notify::{Level, Notice, Notifier};
use deck_audio::gain::{MAX_DB, MIN_DB};
use deck_audio::{
    ChannelConfig, ChannelId, MixId, MixerConfig, MixerHandle, ROUTES_KEY, SPLIT_KEY, Side,
};
use deck_core::command::{Command, CommandError, CommandId, CommandRegistry, Invocation, category};
use deck_core::renamed;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

/// How far one press of a volume shortcut moves a fader, in decibels.
const STEP_DB: f32 = 2.0;

/// What the arguments of a command are about: a channel in one mix, a channel as a whole without
/// `mix`, or a whole mix without `channel`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    /// The id or the name of a channel.
    channel: Option<Name>,
    mix: Option<MixId>,
    muted: Option<bool>,
    solo: Option<bool>,
    on: Option<bool>,
    db: Option<f32>,
}

/// The id or the name of a channel in the arguments of a command.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(in crate::services) enum Name {
    Id(u64),
    Text(String),
}

/// What a command is about.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    /// All of a channel, or its part in one mix.
    Channel(ChannelId, Option<MixId>),
    /// One side of the soundboard, or its part in one mix: what was a channel before.
    Side(ChannelId, Side, Option<MixId>),
    Mix(MixId),
}

impl Place {
    fn target(self) -> ChainTarget {
        match self {
            Self::Channel(id, _) | Self::Side(id, ..) => ChainTarget::Channel(id),
            Self::Mix(mix) => ChainTarget::Mix(mix),
        }
    }
}

/// What a command does there. `None` is the opposite of what is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    Mute(Option<bool>),
    Solo(Option<bool>),
    Effects(Option<bool>),
    Volume(f32),
    VolumeBy(f32),
}

/// The commands that are registered.
pub(super) struct Commands {
    registry: CommandRegistry,
    notifier: Notifier,
    audio: Audio,
    known: HashMap<CommandId, Command>,
}

impl Commands {
    /// Registers what is there without any channel.
    pub(super) fn new(audio: Audio, registry: &CommandRegistry, notifier: &Notifier) -> Self {
        let commands = Self {
            registry: registry.clone(),
            notifier: notifier.clone(),
            audio,
            known: HashMap::new(),
        };
        commands.register_generic();
        commands
    }

    /// Registers what is new or different, and removes what belonged to a channel that is gone.
    pub(super) fn sync(&mut self, config: &MixerConfig) {
        let mut stale = std::mem::take(&mut self.known);
        for (command, place, change) in wanted(config) {
            let id = command.id.clone();
            if stale.remove(&id).as_ref() != Some(&command) {
                let (audio, notifier) = (self.audio.clone(), self.notifier.clone());
                let handler = move |_: &Invocation| run(&audio, &notifier, place, change);
                self.registry.register(command.clone(), Arc::new(handler));
            }
            self.known.insert(id, command);
        }
        for id in stale.keys() {
            self.registry.unregister(id.as_str());
        }
    }

    fn register_generic(&self) {
        type Read = fn(&Args) -> Option<Change>;
        let add = |id: &str, title: &str, icon: &str, needs: &str, read: Read| {
            let command = Command::new(id, title)
                .with_category(category::MIXER)
                .with_icon(icon)
                .with_subtitle(format!("Needs {needs}"))
                .with_keywords(["mixer"])
                .with_needed_args();
            let (audio, notifier) = (self.audio.clone(), self.notifier.clone());
            let needs = needs.to_owned();
            let handler = move |invocation: &Invocation| {
                let refuse = |problem: &str| invocation.invalid_args(format!("{problem}; {needs}"));
                let args: Args = match invocation.args.is_null() {
                    true => Err(refuse("there are none")),
                    false => invocation.parse_args(),
                }?;
                let change = read(&args).ok_or_else(|| refuse("something is missing"))?;
                let config = audio.config().map_err(CommandError::failed)?;
                let place = place(&args, &config).map_err(|problem| refuse(&problem))?;
                if let Some(problem) = impossible(&config, place, change) {
                    return Err(refuse(problem));
                }
                run(&audio, &notifier, place, change)
            };
            self.registry.register(command, Arc::new(handler));
        };
        add(
            "mixer.set_mute",
            "Mute or Unmute in the Mixer",
            "volume-x",
            "a channel, a mix or both, such as {\"channel\": \"Music\", \"mix\": \"stream\", \"muted\": true}",
            |args| Some(Change::Mute(args.muted)),
        );
        add(
            "mixer.set_volume",
            "Set a Volume in the Mixer",
            "sliders-vertical",
            "a channel, a mix or both, and a level, such as {\"channel\": \"Music\", \"db\": -12}",
            |args| args.db.map(Change::Volume),
        );
        add(
            "mixer.adjust_volume",
            "Change a Volume in the Mixer",
            "sliders-vertical",
            "a channel, a mix or both, and by how much, such as {\"channel\": \"Game\", \"mix\": \"stream\", \"db\": -6}",
            |args| args.db.map(Change::VolumeBy),
        );
        add(
            "mixer.set_solo",
            "Solo a Channel",
            "headphones",
            "a channel, such as {\"channel\": \"Music\", \"solo\": true}",
            |args| Some(Change::Solo(args.solo)),
        );
        add(
            "mixer.set_effects",
            "Switch Effects in the Mixer",
            "sparkles",
            "a channel or a mix, such as {\"channel\": \"Microphone\", \"on\": false}",
            |args| Some(Change::Effects(args.on)),
        );
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        for id in self.known.keys() {
            self.registry.unregister(id.as_str());
        }
    }
}

fn mix_name(mix: MixId) -> &'static str {
    match mix {
        MixId::Monitor => "Monitor",
        MixId::Stream => "Stream",
        MixId::Microphone => "Microphone",
    }
}

/// The commands that a mixer like this one has, without those that take arguments.
fn wanted(config: &MixerConfig) -> Vec<(Command, Place, Change)> {
    let mut all = Vec::new();
    let mut add = |id: String, title: String, icon: &str, place: Place, change: Change| {
        let words: &[&str] = match change {
            Change::Mute(_) => &["mixer", "toggle", "silence", "audio"],
            Change::Solo(_) => &["mixer", "toggle", "listen", "audio"],
            Change::Effects(_) => &["mixer", "toggle", "chain", "filter", "bypass"],
            Change::Volume(_) | Change::VolumeBy(_) => {
                &["mixer", "volume", "louder", "quieter", "fader", "level"]
            }
        };
        let command = Command::new(id, title)
            .with_category(category::MIXER)
            .with_icon(icon)
            // A channel may be called like something else, such as the microphone.
            .with_subtitle(match place {
                Place::Channel(..) | Place::Side(..) => "Mixer channel",
                Place::Mix(_) => "",
            })
            .with_keywords(words.iter().copied());
        all.push((command, place, change));
    };
    let mut common = |id: &str, name: &str, place: Place| {
        for (action, title, icon, change) in [
            (
                "toggle_mute",
                format!("Mute or Unmute {name}"),
                "volume-x",
                Change::Mute(None),
            ),
            (
                "mute",
                format!("Mute {name}"),
                "volume-x",
                Change::Mute(Some(true)),
            ),
            (
                "unmute",
                format!("Unmute {name}"),
                "volume-2",
                Change::Mute(Some(false)),
            ),
            (
                "volume_up",
                format!("Turn {name} Up"),
                "volume-2",
                Change::VolumeBy(STEP_DB),
            ),
            (
                "volume_down",
                format!("Turn {name} Down"),
                "volume-1",
                Change::VolumeBy(-STEP_DB),
            ),
            (
                "toggle_effects",
                format!("Toggle Effects on {name}"),
                "sparkles",
                Change::Effects(None),
            ),
        ] {
            add(format!("{id}.{action}"), title, icon, place, change);
        }
    };
    for mix in MixId::ALL {
        let name = mix_name(mix);
        let id = format!("mixer.mix.{}", name.to_lowercase());
        common(&id, &format!("the {name} Mix"), Place::Mix(mix));
    }
    for channel in &config.channels {
        let id = command_id(channel);
        common(&id, &channel.name, Place::Channel(channel.id, None));
    }
    for channel in &config.channels {
        let id = command_id(channel);
        let name = &channel.name;
        for mix in MixId::ALL {
            let mix_name = mix_name(mix);
            add(
                format!("{id}.toggle_mute.{}", mix_name.to_lowercase()),
                format!("Mute or Unmute {name} in the {mix_name} Mix"),
                "volume-x",
                Place::Channel(channel.id, Some(mix)),
                Change::Mute(None),
            );
        }
        add(
            format!("{id}.toggle_solo"),
            format!("Solo {name}"),
            "headphones",
            Place::Channel(channel.id, None),
            Change::Solo(None),
        );
    }
    all.extend(former(config));
    all.retain(|(_, place, change)| impossible(config, *place, *change).is_none());
    all
}

/// Why something cannot be done there at all.
fn impossible(config: &MixerConfig, place: Place, change: Change) -> Option<&'static str> {
    let is_outside = |id| (config.channel(id)).is_some_and(|channel| channel.source.is_outside());
    match (place, change) {
        (Place::Mix(_), Change::Solo(_)) => Some("a mix has no solo"),
        (Place::Channel(id, mix), change) if is_outside(id) => match change {
            Change::Solo(_) => Some("the App Router has no solo"),
            Change::Effects(_) => Some("the App Router has no effects yet"),
            _ if mix.is_some() => Some("the App Router is in no mix"),
            _ => None,
        },
        _ => None,
    }
}

/// What the ids of the commands of a channel start with.
fn command_id(channel: &ChannelConfig) -> String {
    format!("mixer.channel.{}", key(channel))
}

/// What stands for a channel in the id of a command.
pub(in crate::services) fn key(channel: &ChannelConfig) -> String {
    match &channel.source {
        // Its number stands for one of its sides, see `former`.
        source if source.is_split() => SPLIT_KEY.into(),
        source if source.is_outside() => ROUTES_KEY.into(),
        _ => channel.id.to_string(),
    }
}

/// The channel that is meant, or why there is none. A side of the soundboard means all of it.
pub(in crate::services) fn find(name: Name, config: &MixerConfig) -> Result<ChannelId, String> {
    let args = Args {
        channel: Some(name),
        ..Args::default()
    };
    match place(&args, config)? {
        Place::Channel(id, _) | Place::Side(id, ..) => Ok(id),
        Place::Mix(_) => Err("a mix is no channel".into()),
    }
}

/// The commands of the two channels that are one now, for what still runs them. Each does what it did,
/// to its own side.
fn former(config: &MixerConfig) -> Vec<(Command, Place, Change)> {
    let mut all = Vec::new();
    for channel in &config.channels {
        let Some(user) = channel.joined else {
            continue;
        };
        for (id, side) in [(user, Side::User), (channel.id, Side::Others)] {
            let name = match side {
                Side::User => format!("{} for You", channel.name),
                Side::Others => format!("{} for Others", channel.name),
            };
            let whole = Place::Side(channel.id, side, None);
            let mut add = |action: String, title: &str, place, change| {
                let id = format!("mixer.channel.{id}.{action}");
                let command = Command::new(id, format!("{title} {name}"))
                    .with_category(category::MIXER)
                    .with_icon("volume-2")
                    .with_subtitle("Mixer channel")
                    .as_former();
                all.push((command, place, change));
            };
            for (action, title, change) in [
                ("toggle_mute", "Mute or Unmute", Change::Mute(None)),
                ("mute", "Mute", Change::Mute(Some(true))),
                ("unmute", "Unmute", Change::Mute(Some(false))),
                ("volume_up", "Turn Up", Change::VolumeBy(STEP_DB)),
                ("volume_down", "Turn Down", Change::VolumeBy(-STEP_DB)),
                ("toggle_solo", "Solo", Change::Solo(None)),
                ("toggle_effects", "Toggle Effects on", Change::Effects(None)),
            ] {
                add(action.to_owned(), title, whole, change);
            }
            for mix in side.mixes() {
                let action = format!("toggle_mute.{}", mix_name(mix).to_lowercase());
                let place = Place::Side(channel.id, side, Some(mix));
                add(action, "Mute or Unmute", place, Change::Mute(None));
            }
        }
    }
    all
}

/// What the arguments are about, or what is wrong with them.
fn place(args: &Args, config: &MixerConfig) -> Result<Place, String> {
    let wanted = match (&args.channel, args.mix) {
        (None, None) => return Err("neither a channel nor a mix is named".into()),
        (None, Some(mix)) => return Ok(Place::Mix(mix)),
        (Some(wanted), _) => wanted,
    };
    let is_id = |id: ChannelId| match wanted {
        Name::Id(wanted) => id.0 == *wanted,
        Name::Text(text) => id.to_string() == *text,
    };
    let is_name = |name: &str| match wanted {
        Name::Id(_) => false,
        Name::Text(text) => name.to_lowercase() == text.to_lowercase(),
    };
    let channels = &config.channels;
    // A name that one side had means that side, also where the whole channel has it now.
    let others = || channels.iter().filter(|channel| channel.joined.is_none());
    // The user may have had a channel of this name before there was one for the routes.
    let is_routes = |channel: &&ChannelConfig| channel.source.is_outside();
    let found = (others().find(|channel| is_id(channel.id)))
        .or_else(|| others().find(|channel| !is_routes(channel) && is_name(&channel.name)))
        .or_else(|| {
            let mut routes = others().filter(is_routes);
            routes.find(|channel| is_name(&channel.name) || is_name(ROUTES_KEY))
        });
    if let Some(channel) = found {
        return Ok(Place::Channel(channel.id, args.mix));
    }
    let current = channels.iter().find(|channel| is_name(&channel.name));
    let current = current.map(|channel| Place::Channel(channel.id, args.mix));
    let former = channels.iter().find_map(|channel| {
        let user = channel.joined?;
        let is_side = |side: &Side| {
            let (id, title) = match side {
                Side::User => (user, "Soundboard (Me)"),
                Side::Others => (channel.id, "Soundboard (Microphone)"),
            };
            let is_title = || match wanted {
                Name::Id(_) => false,
                Name::Text(text) => {
                    renamed::current_title(text).to_lowercase() == title.to_lowercase()
                }
            };
            let given = channel.former_names.get(side);
            is_id(id) || given.is_some_and(|name| is_name(name)) || is_title()
        };
        let side = Side::ALL.into_iter().find(is_side)?;
        Some((channel.id, side))
    });
    match (former, args.mix) {
        (Some((id, side)), mix) if mix.is_none_or(|mix| mix.side() == side) => {
            Ok(Place::Side(id, side, mix))
        }
        // It is not in this mix, which can only be about the channel as it is now.
        (_, _) if let Some(current) = current => Ok(current),
        (Some((_, side)), Some(mix)) => Err(format!(
            "what {} of this channel is not in the {} mix",
            match side {
                Side::User => "you hear",
                Side::Others => "others hear",
            },
            mix_name(mix)
        )),
        _ => Err(match wanted {
            Name::Id(id) => format!("there is no channel {id}"),
            Name::Text(text) => format!("there is no channel \"{text}\""),
        }),
    }
}

/// Does it. A switch says what it did, since the user may not see the mixer.
fn run(
    audio: &Audio,
    notifier: &Notifier,
    place: Place,
    change: Change,
) -> Result<(), CommandError> {
    let news = apply(audio, place, change).map_err(CommandError::failed)?;
    if let Some(news) = news {
        notifier.show(Notice::new(Level::Info, news, "").with_tag("mixer"));
    }
    Ok(())
}

fn apply(audio: &Audio, place: Place, change: Change) -> Result<Option<String>, AudioServiceError> {
    let mixer = audio.mixer()?;
    let config = mixer.config();
    let name = match place {
        Place::Mix(mix) => format!("{} mix", mix_name(mix)),
        Place::Channel(id, _) | Place::Side(id, ..) => {
            let channel = config.channel(id);
            let channel = channel.ok_or(deck_audio::AudioError::UnknownChannel(id))?;
            channel.name.clone()
        }
    };
    let on_or_off = |on: bool| if on { "on" } else { "off" };
    let news = match change {
        Change::Mute(muted) => {
            let muted = muted.unwrap_or_else(|| !is_muted(&config, place));
            match place {
                Place::Mix(mix) => mixer.set_mix_muted(mix, muted)?,
                Place::Side(id, side, None) => Audio::mute_side(&mixer, id, side, muted)?,
                Place::Channel(id, None) if !muted => Audio::unmute_channel(&mixer, id)?,
                Place::Channel(id, None) => mixer.set_muted(id, true)?,
                Place::Channel(id, Some(mix)) | Place::Side(id, _, Some(mix)) => match muted {
                    true => mixer.set_send_muted(id, mix, true)?,
                    false => Audio::let_into(&mixer, id, mix)?,
                },
            }
            let state = if muted { "muted" } else { "on" };
            Some(match place {
                Place::Channel(_, Some(mix)) | Place::Side(_, _, Some(mix)) => {
                    format!("{name} {state} in the {} mix", mix_name(mix))
                }
                Place::Side(_, Side::User, None) => format!("{name} {state} for you"),
                Place::Side(_, Side::Others, None) => format!("{name} {state} for others"),
                // It may be back for the user alone.
                Place::Channel(id, None) if !muted && is_only_for_user(&mixer, id) => {
                    format!("{name} on for you")
                }
                _ => format!("{name} {state}"),
            })
        }
        Change::Solo(solo) => {
            let (Place::Channel(id, _) | Place::Side(id, ..)) = place else {
                return Ok(None);
            };
            let is_solo = config.channel(id).is_some_and(|channel| channel.solo);
            let solo = solo.unwrap_or(!is_solo);
            mixer.set_solo(id, solo)?;
            Some(format!("{name} solo {}", on_or_off(solo)))
        }
        Change::Effects(on) => {
            let on = audio.with_chain(place.target(), |chain| {
                let on = on.unwrap_or(!chain.is_enabled());
                chain.set_enabled(on);
                on
            })?;
            Some(format!("{name} effects {}", on_or_off(on)))
        }
        Change::Volume(db) => {
            move_fader(&mixer, &config, place, |_| db)?;
            None
        }
        Change::VolumeBy(by) => {
            move_fader(&mixer, &config, place, |db| db + by)?;
            None
        }
    };
    // It may have been about the routes, which should not wait until the service notices.
    audio.tell_route_master();
    Ok(news)
}

fn is_muted(config: &MixerConfig, place: Place) -> bool {
    match place {
        Place::Mix(mix) => config.mix(mix).muted,
        Place::Channel(id, mix) => config.channel(id).is_some_and(|channel| match mix {
            Some(mix) => channel.muted || channel.send(mix).muted,
            // As the mixer shows it: one that is in no mix is muted as well.
            None => channel.muted || MixId::ALL.iter().all(|mix| channel.send(*mix).muted),
        }),
        Place::Side(id, _, Some(mix)) => is_muted(config, Place::Channel(id, Some(mix))),
        Place::Side(id, side, None) => config
            .channel(id)
            .is_some_and(|c| c.muted || side.mixes().all(|mix| c.send(mix).muted)),
    }
}

/// Whether nobody but the user hears a channel that has another sound for the others.
fn is_only_for_user(mixer: &MixerHandle, id: ChannelId) -> bool {
    let is_out = |channel: ChannelConfig| Side::Others.mixes().all(|mix| channel.send(mix).muted);
    let channel = mixer
        .channel(id)
        .filter(|channel| channel.source.is_split());
    channel.is_some_and(is_out)
}

/// Moves the fader, or both of a channel. Where they are linked, the mixer moves the second.
fn move_fader(
    mixer: &MixerHandle,
    config: &MixerConfig,
    place: Place,
    to: impl Fn(f32) -> f32,
) -> Result<(), deck_audio::AudioError> {
    let to = |db| to(db).clamp(MIN_DB, MAX_DB);
    match place {
        Place::Mix(mix) => mixer.set_mix_fader(mix, to(config.mix(mix).gain_db)),
        Place::Channel(id, mix) => {
            let channel = config.channel(id);
            let channel = channel.ok_or(deck_audio::AudioError::UnknownChannel(id))?;
            let faders = match mix {
                Some(mix) => vec![mix],
                None if channel.linked => vec![MixId::Monitor],
                None => MixId::FADERS.to_vec(),
            };
            for mix in faders {
                mixer.set_fader(id, mix, to(channel.send(mix).gain_db))?;
            }
            Ok(())
        }
        Place::Side(id, side, _) => {
            let channel = config.channel(id);
            let channel = channel.ok_or(deck_audio::AudioError::UnknownChannel(id))?;
            let mix = match side {
                Side::User => MixId::Monitor,
                Side::Others => MixId::Stream,
            };
            // The faders were never linked across the two channels.
            mixer.set_linked(id, false)?;
            let result = mixer.set_fader(id, mix, to(channel.send(mix).gain_db));
            mixer.set_linked(id, channel.linked)?;
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_audio::{ChannelConfig, SourceConfig};
    use deck_core::serde_json::{Value, json};

    fn config() -> MixerConfig {
        let channel = |id, name: &str| ChannelConfig {
            id: ChannelId(id),
            ..ChannelConfig::new(name, SourceConfig::push(name))
        };
        MixerConfig {
            channels: vec![channel(3, "Music"), channel(12, "3")],
            ..MixerConfig::default()
        }
    }

    #[test]
    fn every_channel_and_mix_has_its_commands() {
        let config = config();
        let commands = wanted(&config);
        let titles: HashMap<_, _> = (commands.iter())
            .map(|(command, ..)| (command.id.as_str(), command.title.as_str()))
            .collect();
        assert_eq!(titles.len(), commands.len());
        for (command, ..) in &commands {
            assert!(command.id.is_well_formed() && !command.needs_args);
            assert_eq!(command.category, category::MIXER);
        }
        assert_eq!(
            titles["mixer.channel.3.toggle_mute"],
            "Mute or Unmute Music"
        );
        assert_eq!(
            titles["mixer.channel.3.toggle_mute.stream"],
            "Mute or Unmute Music in the Stream Mix"
        );
        assert_eq!(
            titles["mixer.mix.monitor.volume_up"],
            "Turn the Monitor Mix Up"
        );
    }

    #[test]
    fn names_from_before_mean_one_side_of_the_soundboard() {
        let soundboard = |name: &str, former: &[(Side, &str)]| ChannelConfig {
            id: ChannelId(3),
            joined: Some(ChannelId(2)),
            former_names: (former.iter())
                .map(|(side, name)| (*side, (*name).to_owned()))
                .collect(),
            ..ChannelConfig::new(name, SourceConfig::push(SPLIT_KEY))
        };
        let find = |channel: &ChannelConfig, args: Value| {
            let mut config = config();
            config.channels = vec![channel.clone(), config.channels.remove(1)];
            let args = Invocation::with_args("x", args).parse_args::<Args>();
            place(&args.unwrap(), &config)
        };
        let side = |side, mix| Ok(Place::Side(ChannelId(3), side, mix));
        let whole = |mix| Ok(Place::Channel(ChannelId(3), mix));
        let (user, others) = (Side::User, Side::Others);

        let own = soundboard("Soundboard", &[]);
        assert_eq!(find(&own, json!({"channel": "soundboard"})), whole(None));
        for name in [
            json!(2),
            json!("2"),
            json!("Soundboard (Me)"),
            json!("Soundpad (Monitor)"),
        ] {
            assert_eq!(
                find(&own, json!({ "channel": name })),
                side(user, None),
                "{name}"
            );
            assert!(find(&own, json!({ "channel": name, "mix": "stream" })).is_err());
        }
        for name in [json!("Soundboard (Microphone)"), json!("Soundpad (Stream)")] {
            assert_eq!(
                find(&own, json!({ "channel": name })),
                side(others, None),
                "{name}"
            );
            assert!(find(&own, json!({ "channel": name, "mix": "monitor" })).is_err());
        }
        // Another channel is called "3", which is no number.
        assert_eq!(
            find(&own, json!({"channel": 3, "mix": "microphone"})),
            side(others, Some(MixId::Microphone))
        );

        let named = soundboard("For calls", &[(user, "Horns"), (others, "For calls")]);
        assert_eq!(find(&named, json!({"channel": "horns"})), side(user, None));
        assert_eq!(
            find(&named, json!({"channel": "For calls"})),
            side(others, None)
        );
        assert_eq!(
            find(&named, json!({"channel": "For calls", "mix": "monitor"})),
            whole(Some(MixId::Monitor))
        );
        // The strip took the name of the user's side.
        let horns = soundboard("Horns", &[(user, "Horns")]);
        assert_eq!(find(&horns, json!({"channel": "Horns"})), side(user, None));
        assert_eq!(
            find(&horns, json!({"channel": "Horns", "mix": "stream"})),
            whole(Some(MixId::Stream))
        );

        // A new one never was anything else.
        let new = ChannelConfig {
            joined: None,
            ..own
        };
        assert_eq!(find(&new, json!({"channel": 3})), whole(None));
        assert!(find(&new, json!({"channel": "Soundboard (Me)"})).is_err());
    }

    #[test]
    fn arguments_name_a_channel_or_a_mix() {
        let find = |args: Value| {
            let args = Invocation::with_args("x", args).parse_args::<Args>();
            place(&args.map_err(|e| e.to_string())?, &config())
        };
        let all = |id| Ok(Place::Channel(ChannelId(id), None));
        assert_eq!(find(json!({"channel": "music"})), all(3));
        // An id goes before a name.
        assert_eq!(find(json!({"channel": "3"})), all(3));
        assert_eq!(find(json!({"channel": 12})), all(12));
        assert_eq!(
            find(json!({"channel": "Music", "mix": "stream"})),
            Ok(Place::Channel(ChannelId(3), Some(MixId::Stream)))
        );
        assert_eq!(
            find(json!({"mix": "monitor"})),
            Ok(Place::Mix(MixId::Monitor))
        );
        for wrong in [
            json!({}),
            json!({"channel": "x"}),
            json!({"chanel": "Music"}),
        ] {
            assert!(find(wrong).is_err());
        }
    }
}
