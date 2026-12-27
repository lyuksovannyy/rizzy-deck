//! Which channels the mixer has, and where the mixes go.

use deck_audio::{
    AudioError, ChannelConfig, ChannelId, DeviceId, DeviceList, DeviceSelection, Direction, MixId,
    MixerConfig, MixerHandle, ROUTES_KEY, SPLIT_KEY, SendConfig, Side, SoloScope, SourceConfig,
};
use deck_core::color::Rgb;
use deck_core::renamed;
use deck_routing::{
    DEFAULT_NAMESPACE, DeckDevice, DeckSound, Graph, MixerEnd, MixerPath, NodeId, RoutingConfig,
};
use std::collections::{BTreeMap, BTreeSet};

/// The name of the channel of the soundboard, until the user gives it another one.
const SOUNDBOARD: &str = "Soundboard";
/// The keys of the channels it had before: one for the user and one for the others, each of which could
/// be let into every mix.
const FOR_USER: &str = "soundboard.monitor";
const FOR_OTHERS: &str = "soundboard.stream";

/// The icon that the application gives it.
const SOUNDBOARD_ICON: &str = "music";

/// The channel of the [routes](crate::services::Routes), until the user calls it something else.
const ROUTES: &str = "App Router";
const ROUTES_ICON: &str = "route";

/// An output of the deck that applications play into, as the mixer sees it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Route {
    /// `deck_routing::ChannelConfig::id`
    pub id: String,
    pub name: String,
    pub source: SourceConfig,
}

/// The routes of this configuration.
pub(super) fn routes(config: &RoutingConfig, devices: &DeviceList) -> Vec<Route> {
    let specs = config.device_specs(DEFAULT_NAMESPACE);
    config
        .channels
        .iter()
        .filter(|channel| channel.enabled)
        .map(|channel| {
            let own = specs.iter().find_map(|(device, spec)| {
                matches!(device, DeckDevice::Channel(id) if *id == channel.id)
                    .then(|| spec.name.clone())
            });
            let device = channel.device.clone().or(own);
            let source = device.and_then(|name| playing_into(&name, devices));
            Route {
                id: channel.id.clone(),
                name: channel.name.clone(),
                source: source.map_or(SourceConfig::None, |id| SourceConfig::Device {
                    device: DeviceSelection::Id(id),
                }),
            }
        })
        .collect()
}

/// The input device that hears what is played into the output `name`.
pub(super) fn playing_into(name: &str, devices: &DeviceList) -> Option<DeviceId> {
    let same = |other: &str| other.eq_ignore_ascii_case(name);
    let output = devices
        .of(Direction::Output)
        .find(|device| same(device.id.name()) || same(&device.name));
    if cfg!(target_os = "linux") {
        // Known before the device exists: the mixer waits for it.
        let node = output.map_or(name, |device| device.id.name());
        return Some(DeviceId::new(format!("pulseaudio:{node}.monitor")));
    }
    recorded_from(name, devices)
}

/// Without PulseAudio's monitors: the input that records the output `name`. On Windows that is the
/// loopback of the output, which has the same id; the other side of a cable has a name of its own
/// there and needs the permission for microphones. On macOS a cable is one device with both sides,
/// and the outputs that the deck makes are taps, inputs whose ids end with the name.
fn recorded_from(name: &str, devices: &DeviceList) -> Option<DeviceId> {
    let tap = devices.of(Direction::Input).find(|device| {
        let end = device.id.name().rsplit_once('/');
        device.is_loopback && end.is_some_and(|(_, end)| end == name)
    });
    if let Some(tap) = tap {
        return Some(tap.id.clone());
    }
    let same = |other: &str| other.eq_ignore_ascii_case(name);
    // The routing takes "CABLE Input" for "CABLE Input (VB-Audio Virtual Cable)", if there is one.
    let short = |other: &str| {
        let label = other.split_once(" (").map(|(label, _)| label);
        label.is_some_and(same)
    };
    let mut outputs = devices.of(Direction::Output);
    let output = outputs
        .find(|device| same(device.id.name()) || same(&device.name))
        .or_else(|| {
            let mut found = devices.of(Direction::Output).filter(|d| short(&d.name));
            found.next().filter(|_| found.next().is_none())
        });
    let loopback = output.and_then(|output| devices.find(Direction::Input, &output.id));
    let namesake = || devices.of(Direction::Input).find(|d| same(&d.name));
    // An output that nothing records is still named, so that the channel says what is missing.
    let input = loopback.or_else(namesake).or(output);
    input.map(|device| device.id.clone())
}

/// The device with this name in the routing. On Linux it is known before it is in the list.
pub(super) fn device_id(
    name: &str,
    direction: Direction,
    devices: &DeviceList,
) -> Option<DeviceId> {
    let same = |other: &str| other.eq_ignore_ascii_case(name);
    let mut of_side = devices.of(direction).filter(|device| !device.is_loopback);
    let found = of_side.find(|device| same(device.id.name()) || same(&device.name));
    found
        .map(|device| device.id.clone())
        .or_else(|| cfg!(target_os = "linux").then(|| DeviceId::new(format!("pulseaudio:{name}"))))
}

/// How sound passes the mixer: from devices and applications into the mixes, and from those to their
/// outputs. `route_of` is the channel of the routing that plays into a mixer channel, and
/// `without_us` says whether the sound of the desktop leaves out what this program plays.
///
/// A channel that is muted as a whole still counts, because that is switched often and a route that
/// feeds back must not begin to howl with it.
pub(super) fn mixer_paths(
    config: &MixerConfig,
    devices: &DeviceList,
    without_us: bool,
    route_of: impl Fn(ChannelId) -> Option<String>,
) -> Vec<MixerPath> {
    let id_of = |direction, device: &DeviceSelection| match device {
        DeviceSelection::Id(id) => Some(id.clone()),
        other => devices
            .resolve(direction, other)
            .map(|device| device.id.clone()),
    };
    let sound_of = |mix| match mix {
        MixId::Monitor => DeckSound::Monitor,
        MixId::Stream => DeckSound::Stream,
        MixId::Microphone => DeckSound::Microphone,
    };
    let mut paths = BTreeSet::new();
    let mut add = |from: &MixerEnd, to: &MixerEnd| {
        paths.insert(MixerPath {
            from: from.clone(),
            to: to.clone(),
        });
    };
    for channel in &config.channels {
        let from = match &channel.source {
            source if source.is_split() => MixerEnd::Sound(DeckSound::Soundboard),
            SourceConfig::Device { device } => {
                let Some(id) = id_of(Direction::Input, device) else {
                    continue;
                };
                let device = recorded_end(&id, devices, without_us);
                match (route_of(channel.id), device) {
                    (Some(route), device) => {
                        let sound = MixerEnd::Sound(DeckSound::Channel(route));
                        if let Some(device) = device {
                            add(&device, &sound);
                        }
                        sound
                    }
                    (None, Some(device)) => device,
                    (None, None) => continue,
                }
            }
            _ => continue,
        };
        for (mix, hears) in [
            (MixId::Monitor, !channel.monitor.muted),
            (MixId::Stream, !channel.stream.muted),
            (MixId::Microphone, channel.to_microphone),
        ] {
            if hears {
                add(&from, &MixerEnd::Sound(sound_of(mix)));
            }
        }
    }
    for mix in MixId::ALL {
        if let Some(id) = id_of(Direction::Output, &config.mix(mix).device) {
            let output = MixerEnd::Device(id.name().to_owned(), deck_routing::Direction::Playback);
            add(&MixerEnd::Sound(sound_of(mix)), &output);
        }
    }
    paths.into_iter().collect()
}

/// What an input records, in the names of the routing: a microphone, or what plays on an output.
/// `None` for a single program, which has its sound from nowhere else.
fn recorded_end(id: &DeviceId, devices: &DeviceList, without_us: bool) -> Option<MixerEnd> {
    use deck_routing::Direction as Side;
    if id.as_str().starts_with("wasapi-process:") {
        return None;
    }
    if id.as_str() == deck_audio::DESKTOP_SOUND {
        // A route that plays on the default output is played by this program, and does not come back.
        if without_us {
            return Some(MixerEnd::Programs);
        }
        let output = devices.default_device(Direction::Output)?;
        return Some(MixerEnd::Device(
            output.id.name().to_owned(),
            Side::Playback,
        ));
    }
    let name = id.name();
    if let Some(output) = name.strip_suffix(".monitor") {
        return Some(MixerEnd::Device(output.to_owned(), Side::Playback));
    }
    let is_loopback = (devices.find(Direction::Input, id)).is_some_and(|device| device.is_loopback);
    // The outputs that the deck makes on macOS are inputs whose ids end with the name.
    let name = name.rsplit_once('/').map_or(name, |(_, end)| end);
    let side = match is_loopback {
        true => Side::Playback,
        false => Side::Recording,
    };
    Some(MixerEnd::Device(name.to_owned(), side))
}

/// The output a mix plays into: `MicrophoneFeed` becomes the deck's microphone, and `Stream` is what
/// streaming software records. `resolved` is the name of what stands for it now.
pub(super) fn mix_output(
    config: &RoutingConfig,
    wanted: &DeckDevice,
    resolved: Option<&str>,
    devices: &DeviceList,
) -> Option<DeviceId> {
    let own = config
        .device_specs(DEFAULT_NAMESPACE)
        .into_iter()
        .find(|(device, _)| device == wanted)
        .map(|(_, spec)| spec.name);
    // Where devices cannot be created, the first name belongs to nothing and an installed cable
    // stands in.
    let names = [own.as_deref(), resolved];
    let found = names.into_iter().flatten().find_map(|name| {
        let same = |other: &str| other.eq_ignore_ascii_case(name);
        let mut outputs = devices.of(Direction::Output);
        outputs.find(|device| same(device.id.name()) || same(&device.name))
    });
    found.map(|device| device.id.clone()).or_else(|| {
        let name = names.into_iter().flatten().next()?;
        cfg!(target_os = "linux").then(|| DeviceId::new(format!("pulseaudio:{name}")))
    })
}

/// Whether somebody may hear what a mix plays into the deck's device `ours`, the nodes of which are
/// `nodes`. Somebody may if the system does not tell.
pub(super) fn has_listener(graph: &Graph, nodes: &[NodeId]) -> bool {
    if nodes.is_empty() || graph.ports.is_empty() {
        return true;
    }
    let own_process = Some(std::process::id());
    graph.links.iter().any(|link| {
        let listener = graph.node(link.input_node);
        nodes.contains(&link.output_node)
            && !nodes.contains(&link.input_node)
            && listener.is_none_or(|node| node.app.process_id != own_process)
    })
}

/// The channel with the application of a call. `known` says which channel belongs to which route; if
/// that was lost, what the channel records tells, where devices are known by their names.
pub(super) fn voice_chat(
    config: &MixerConfig,
    known: &BTreeMap<String, ChannelId>,
    routing: &RoutingConfig,
) -> Option<ChannelId> {
    const ID: &str = "voice-chat";
    if let Some(channel) = known.get(ID).and_then(|id| config.channel(*id)) {
        return Some(channel.id);
    }
    let routes = routes(routing, &DeviceList::default());
    let route = routes.into_iter().find(|route| route.id == ID)?;
    let mut channels = config.channels.iter();
    let channel = channels
        .find(|channel| route.source != SourceConfig::None && channel.source == route.source)?;
    Some(channel.id)
}

/// Brings a mixer from before there was a microphone mix up to date: what the stream mix was to the
/// microphone is what the new mix is now. Returns whether the microphone has its output.
/// [`MixerConfig::load_versioned`] has decided about the channels, except for the one with the
/// application of a call, which only this side knows.
pub(super) fn split_microphone(
    config: &mut MixerConfig,
    voice_chat: Option<ChannelId>,
    is_feed: impl Fn(&DeviceId) -> bool,
) -> bool {
    for channel in &mut config.channels {
        if voice_chat == Some(channel.id) {
            channel.to_microphone = false;
        }
    }
    config.microphone.gain_db = config.stream.gain_db;
    config.microphone.muted = config.stream.muted;
    let was_microphone = matches!(&config.stream.device, DeviceSelection::Id(id) if is_feed(id));
    if was_microphone {
        config.microphone.device = std::mem::take(&mut config.stream.device);
    }
    was_microphone
}

/// Whether a new mixer has a channel with the sound of the desktop, see [`furnish_desktop`].
pub(super) const HAS_DESKTOP: bool = cfg!(windows);

/// The source of the channel with everything that applications play.
fn desktop_sound() -> SourceConfig {
    SourceConfig::Device {
        device: DeviceSelection::Id(DeviceId::new(deck_audio::DESKTOP_SOUND)),
    }
}

/// Adds the sound of the desktop to the stream mix. For Windows, where applications play into the
/// mixer only with a virtual cable.
///
/// It is not in the monitor mix, as the user hears it from the applications themselves, nor in the
/// microphone, as the people of a call would hear themselves.
pub(super) fn furnish_desktop(mixer: &MixerHandle) -> Result<(), AudioError> {
    let mut desktop = ChannelConfig::new("Desktop", desktop_sound());
    desktop.icon = Some("monitor".into());
    desktop.monitor.muted = true;
    desktop.to_microphone = false;
    mixer.add_channel(desktop).map(|_| ())
}

/// Gives the channels of a mixer from before the [rename](renamed) their keys and names of today,
/// and returns whether anything is different. Names that the user gave stay.
pub(super) fn rename_channels(config: &mut MixerConfig) -> bool {
    let key_of = |channel: &ChannelConfig| match &channel.source {
        SourceConfig::Push { key } => Some(key.clone()),
        _ => None,
    };
    let taken: Vec<String> = config.channels.iter().filter_map(key_of).collect();
    let mut found = false;
    config.channels.retain_mut(|channel| {
        let SourceConfig::Push { key } = &mut channel.source else {
            return true;
        };
        let new = renamed::current(key).into_owned();
        if new == *key {
            return true;
        }
        found = true;
        // An older version ran in between and made its own besides the ones of the user.
        if taken.contains(&new) {
            return false;
        }
        *key = new;
        channel.name = renamed::current_title(&channel.name).to_owned();
        true
    });
    found
}

/// What [`join_soundboard`] did.
#[derive(Debug, PartialEq)]
pub(super) struct Joined {
    /// The channel that is left.
    pub channel: ChannelId,
    /// The name that the user gave to the one with what they heard, if the new channel has another one.
    pub dropped_name: Option<String>,
}

/// Makes one channel of the two that the soundboard had, one for the user and one for the others. Call
/// it after [`rename_channels`]. `None` if there is nothing to do, as from the second time on.
///
/// What the user hears stays as the first one says, and what the others hear as the second one says.
/// Where that was in more mixes, it is not any more: with the second one in the monitor mix, the user
/// heard sounds that were turned off for them. Wherever the two leave a doubt, the sound stays out of a
/// mix rather than coming into it. One that was muted as a whole is a side that is, so that recordings
/// and routes of it stay silent, too. The new channel is at the place of the first one of the two, and
/// has the id of the second one, whose effects stay with it.
///
/// A version from before this one does not know what a channel was made of. If one writes the file in
/// between, the new channel stays, but shortcuts, macros and recordings that name the first of the two
/// do not find it any more, and names from before mean both sides.
pub(super) fn join_soundboard(config: &mut MixerConfig) -> Option<Joined> {
    let is = |channel: &ChannelConfig, name: &str| matches!(&channel.source, SourceConfig::Push { key } if key == name);
    let is_old = |channel: &ChannelConfig| is(channel, FOR_USER) || is(channel, FOR_OTHERS);
    let find = |name| config.channels.iter().find(|c| is(c, name)).cloned();
    let (user, others) = (find(FOR_USER), find(FOR_OTHERS));
    let mut new = joined(user.as_ref(), others.as_ref(), config.solo_scope)?;
    let is_first =
        |channel: &ChannelConfig| config.channels.iter().find(|c| is_old(c)) == Some(channel);
    if new.former_names.get(&Side::User) == new.former_names.get(&Side::Others) {
        // Such a name meant the first one.
        let second = match user.as_ref().is_some_and(is_first) {
            true => Side::Others,
            false => Side::User,
        };
        new.former_names.remove(&second);
    }
    let result = Joined {
        channel: new.id,
        dropped_name: (new.former_names.get(&Side::User).cloned()).filter(|name| *name != new.name),
    };
    // There already if an older version ran since, and made its own besides the one of the user.
    let has_new = config.channels.iter().any(|c| c.source.is_split());
    if !has_new && let Some(at) = config.channels.iter().position(is_old) {
        config.channels[at] = new;
    }
    config.channels.retain(|channel| !is_old(channel));
    (!has_new).then_some(result).or_else(|| {
        let mut channels = config.channels.iter();
        let channel = channels.find(|channel| channel.source.is_split())?.id;
        Some(Joined {
            channel,
            dropped_name: None,
        })
    })
}

/// The channel for both. One that is missing was heard nowhere.
fn joined(
    user: Option<&ChannelConfig>,
    others: Option<&ChannelConfig>,
    scope: SoloScope,
) -> Option<ChannelConfig> {
    let first = others.or(user)?;
    let both = [others, user];
    let all = |is: fn(&ChannelConfig) -> bool| both.into_iter().flatten().all(is);
    // Muted as a whole, it comes back as it was.
    let muted = all(|channel| channel.muted);
    let side_of = |side| match side {
        Side::User => (user, others),
        Side::Others => (others, user),
    };
    // Whether a channel was not in a mix but for its own mute, which the solo of the other one is a
    // reason for, too.
    let is_out = |mix: MixId| {
        let (channel, other) = side_of(mix.side());
        let solo_counts = scope == SoloScope::Both || mix == MixId::Monitor;
        channel.is_none_or(|channel| {
            channel.send(mix).muted
                || solo_counts && !channel.solo && other.is_some_and(|other| other.solo)
        })
    };
    let muted_sides: BTreeMap<Side, Vec<MixId>> = (Side::ALL.into_iter())
        .filter(|side| {
            side_of(*side)
                .0
                .is_none_or(|channel| channel.muted && !muted)
        })
        .map(|side| (side, side.mixes().filter(|mix| !is_out(*mix)).collect()))
        .collect();
    let is_muted = |mix: MixId| is_out(mix) || muted_sides.contains_key(&mix.side());
    let send = |mix: MixId| SendConfig {
        gain_db: (side_of(mix.side()).0).map_or(0.0, |channel| channel.send(mix).gain_db),
        muted: is_muted(mix),
    };
    let own_names = ["Soundboard (Me)", "Soundboard (Microphone)", SOUNDBOARD];
    let given = |side| {
        let name = &side_of(side).0?.name;
        let is_own = name.trim().is_empty() || own_names.contains(&renamed::current_title(name));
        (!is_own).then(|| (side, name.clone()))
    };
    let former_names: BTreeMap<Side, String> = Side::ALL.into_iter().filter_map(given).collect();
    let mut names = [Side::Others, Side::User].into_iter();
    let name = names.find_map(|side| former_names.get(&side).cloned());
    let icons = both.into_iter().flatten().filter_map(|c| c.icon.as_deref());
    let mut chosen = icons.filter(|icon| *icon != SOUNDBOARD_ICON);
    Some(ChannelConfig {
        id: first.id,
        name: name.unwrap_or_else(|| SOUNDBOARD.to_owned()),
        color: both.into_iter().flatten().find_map(|channel| channel.color),
        icon: Some(chosen.next().unwrap_or(SOUNDBOARD_ICON).to_owned()),
        source: SourceConfig::push(SPLIT_KEY),
        // It never did anything: the sounds are made behind it.
        input_gain_db: 0.0,
        muted,
        // The other channels stay silent for as long as they were.
        solo: both.into_iter().flatten().any(|channel| channel.solo),
        // Moving one side must not make the other one louder unless both were meant to.
        linked: all(|channel| channel.linked),
        monitor: send(MixId::Monitor),
        stream: send(MixId::Stream),
        to_microphone: !is_muted(MixId::Microphone),
        joined: others.and(user).map(|user| user.id),
        former_names,
        muted_sides,
        hidden: false,
    })
}

/// Adds what every mixer has: a microphone in a new one, and the channel of the soundboard. That is in
/// every mix: who hears a sound is up to the volumes of the soundboard and to the sound.
pub(super) fn furnish(mixer: &MixerHandle, is_new: bool) -> Result<(), AudioError> {
    if is_new {
        let mut microphone = ChannelConfig::new("Microphone", SourceConfig::default_input());
        microphone.icon = Some("mic".into());
        mixer.add_channel(microphone)?;
    }
    if mixer.channel_for_key(SPLIT_KEY).is_none() {
        let mut channel = ChannelConfig::new(SOUNDBOARD, SourceConfig::push(SPLIT_KEY));
        channel.icon = Some(SOUNDBOARD_ICON.into());
        channel.to_microphone = true;
        mixer.add_channel(channel)?;
    }
    Ok(())
}

/// Adds the channel of the routes behind that of the soundboard, unless it is there already, wherever the
/// user has put it. It is no reason to have no mixer: one that is full goes without.
pub(super) fn furnish_routes(mixer: &MixerHandle) -> Result<(), AudioError> {
    if mixer.channel_for_key(ROUTES_KEY).is_some() {
        return Ok(());
    }
    let mut channel = ChannelConfig::new(ROUTES, SourceConfig::push(ROUTES_KEY));
    channel.icon = Some(ROUTES_ICON.into());
    let id = match mixer.add_channel(channel) {
        Ok(id) => id,
        Err(AudioError::LimitReached { .. }) => {
            log::warn!("the mixer is full, so the routes have no channel in it");
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let config = mixer.config();
    let mut channels = config.channels.iter();
    match channels.position(|channel| channel.source.is_split()) {
        Some(soundboard) => mixer.move_channel(id, soundboard + 1),
        None => Ok(()),
    }
}

/// What the channel of a well-known route looks like.
fn looks(id: &str) -> (Option<&'static str>, Option<Rgb>) {
    let icon = match id {
        "game" => "gamepad-2",
        "music" => "music",
        "browser" => "globe",
        "voice-chat" => "headphones",
        "system" => "monitor",
        _ => "app-window",
    };
    (Some(icon), None)
}

/// Gives every route its channel, and takes away the channels of routes that are gone.
/// `known` says which channel belongs to which route.
pub(super) fn sync_routes(
    mixer: &MixerHandle,
    known: &mut BTreeMap<String, ChannelId>,
    routes: &[Route],
) -> Result<(), AudioError> {
    let gone: Vec<String> = known
        .keys()
        .filter(|id| !routes.iter().any(|route| route.id == **id))
        .cloned()
        .collect();
    for id in gone {
        if let Some(channel) = known.remove(&id)
            && mixer.channel(channel).is_some()
        {
            mixer.remove_channel(channel)?;
        }
    }
    for route in routes {
        let mut existing = known.get(&route.id).and_then(|id| mixer.channel(*id));
        if existing.is_none() && route.source != SourceConfig::None {
            // Its channel is there, but what says so was lost, with "mixer-effects.json" for example.
            let channels = mixer.config().channels.into_iter();
            existing = channels
                .filter(|channel| channel.source == route.source)
                .find(|channel| !known.values().any(|id| *id == channel.id));
            if let Some(channel) = &existing {
                known.insert(route.id.clone(), channel.id);
            }
        }
        match existing {
            Some(channel) => {
                if channel.source != route.source {
                    mixer.set_source(channel.id, route.source.clone())?;
                }
            }
            None => {
                let mut channel = ChannelConfig::new(route.name.clone(), route.source.clone());
                let (icon, color) = looks(&route.id);
                channel.icon = icon.map(str::to_owned);
                channel.color = color;
                // The user wants to hear the application that was moved into the channel.
                channel.monitor.muted = false;
                // The people of a call would hear themselves, and what the user plays only when the
                // user wants them to.
                channel.to_microphone = false;
                known.insert(route.id.clone(), mixer.add_channel(channel)?);
            }
        }
    }
    Ok(())
}

/// Where something can play that must not play into the deck's own devices: the default output, or if that is
/// `ours`, the one from `before` or any other real one. Better silent than howling, so it may be none.
pub(super) fn real_output(
    devices: &DeviceList,
    before: Option<&DeviceId>,
    ours: impl Fn(&deck_audio::DeviceInfo) -> bool,
) -> DeviceSelection {
    let direction = Direction::Output;
    if devices
        .default_device(direction)
        .is_some_and(|device| !ours(device))
    {
        return DeviceSelection::Default;
    }
    let real = |device: &&deck_audio::DeviceInfo| !ours(device);
    let before = before.and_then(|id| devices.find(direction, id));
    let found = before
        .filter(real)
        .or_else(|| devices.of(direction).find(real));
    found.map_or(DeviceSelection::None, |real| {
        DeviceSelection::Id(real.id.clone())
    })
}

/// Keeps the monitor mix from playing into itself.
///
/// The user may make a channel of the deck the default output, so that every application plays into
/// it. The monitor mix then has to play on a real device if it follows the default. The same for the
/// default input is up to [`super::own::Guarded`].
#[derive(Debug, Default)]
pub(super) struct FeedbackGuard {
    /// Where the monitor mix was moved off the default: another device, or none if there is none.
    moved: Option<DeviceSelection>,
    /// The default output that was not ours.
    last: Option<DeviceId>,
}

impl FeedbackGuard {
    /// Moves the monitor mix off a default device that is `ours`, and back when it is not any more.
    pub fn follow(
        &mut self,
        mixer: &MixerHandle,
        devices: &DeviceList,
        ours: impl Fn(&deck_audio::DeviceInfo) -> bool,
    ) -> Result<(), AudioError> {
        let direction = Direction::Output;
        let default = devices.default_device(direction);
        if default.is_none() {
            return Ok(());
        }
        let is_ours = default.is_some_and(&ours);
        if let Some(device) = default.filter(|_| !is_ours) {
            self.last = Some(device.id.clone());
        }
        let device = mixer.config().monitor.device;
        if self.moved.as_ref().is_some_and(|moved| *moved != device) {
            // The user chose another device meanwhile.
            self.moved = None;
        }
        if device != DeviceSelection::Default && self.moved.is_none() {
            return Ok(());
        }
        let wanted = real_output(devices, self.last.as_ref(), ours);
        self.moved = is_ours.then(|| wanted.clone());
        if wanted != device {
            mixer.select_output(MixId::Monitor, wanted)?;
        }
        Ok(())
    }

    /// The configuration as the user made it, for the file.
    pub fn restore(&self, config: &mut MixerConfig) {
        if self.moved.as_ref() == Some(&config.monitor.device) {
            config.monitor.device = DeviceSelection::Default;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_audio::{DeviceInfo, EngineConfig, OfflineMixer};

    fn device(id: &str, direction: Direction, is_default: bool) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId::new(id),
            name: id.to_owned(),
            direction,
            is_default,
            is_loopback: false,
            format: None,
        }
    }

    fn offline() -> OfflineMixer {
        OfflineMixer::new(EngineConfig::default()).unwrap()
    }

    #[test]
    fn paths_say_how_sound_passes_the_mixer() {
        use deck_routing::Direction as Side;
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        let mut music = ChannelConfig::new(
            "Music",
            SourceConfig::Device {
                device: DeviceSelection::Id(DeviceId::new("pulseaudio:deck.music.monitor")),
            },
        );
        music.stream.muted = true;
        music.to_microphone = false;
        music.monitor.muted = false;
        // This does not take the way away.
        music.muted = true;
        let music = mixer.add_channel(music).unwrap();
        let output = DeviceSelection::Id(DeviceId::new("pulseaudio:headphones"));
        mixer.select_output(MixId::Monitor, output).unwrap();
        let devices = DeviceList(vec![device("pulseaudio:mic", Direction::Input, true)]);
        let paths = mixer_paths(&mixer.config(), &devices, true, |id| {
            (id == music).then(|| "music".to_owned())
        });
        let has = |from: MixerEnd, to: MixerEnd| paths.contains(&MixerPath { from, to });
        let sound = MixerEnd::Sound;
        let device = |name: &str, side| MixerEnd::Device(name.into(), side);
        let channel = || sound(DeckSound::Channel("music".into()));
        assert!(has(
            device("mic", Side::Recording),
            sound(DeckSound::Stream)
        ));
        assert!(has(sound(DeckSound::Soundboard), sound(DeckSound::Monitor)));
        assert!(has(device("deck.music", Side::Playback), channel()));
        assert!(has(channel(), sound(DeckSound::Monitor)));
        assert!(!has(channel(), sound(DeckSound::Stream)));
        assert!(!has(channel(), sound(DeckSound::Microphone)));
        let headphones = device("headphones", Side::Playback);
        assert!(has(sound(DeckSound::Monitor), headphones));
        let none = paths
            .iter()
            .filter(|path| path.from == sound(DeckSound::Microphone));
        assert_eq!(none.count(), 0, "it has no output here");
    }

    #[test]
    fn the_desktop_is_what_the_other_programs_play() {
        let offline = offline();
        let mixer = offline.handle();
        furnish_desktop(&mixer).unwrap();
        let devices = DeviceList(vec![device("wasapi:out", Direction::Output, true)]);
        let from = |without_us| {
            let paths = mixer_paths(&mixer.config(), &devices, without_us, |_| None);
            let stream = MixerEnd::Sound(DeckSound::Stream);
            let into = paths.into_iter().filter(|path| path.to == stream);
            into.map(|path| path.from).collect::<Vec<_>>()
        };
        assert_eq!(from(true), [MixerEnd::Programs]);
        // An old Windows records what the default output plays, a route to it included.
        let output = MixerEnd::Device("out".into(), deck_routing::Direction::Playback);
        assert_eq!(from(false), [output]);
    }

    #[test]
    fn routes_get_channels_and_lose_them() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        furnish(&mixer, false).unwrap();
        assert_eq!(mixer.config().channels.len(), 2, "furnished once");
        let mut config = RoutingConfig::default();
        let mut known = BTreeMap::new();
        let list = DeviceList::default();
        sync_routes(&mixer, &mut known, &routes(&config, &list)).unwrap();
        assert_eq!(mixer.config().channels.len(), 2 + config.channels.len());
        let music = known["music"];
        if cfg!(target_os = "linux") {
            let source = mixer.channel(music).unwrap().source;
            let monitor = DeviceId::new("pulseaudio:rizzy_deck.channel.music.monitor");
            let device = DeviceSelection::Id(monitor);
            assert_eq!(source, SourceConfig::Device { device });
        }

        // The user's changes stay.
        mixer.set_name(music, "Tunes").unwrap();
        config.channels.retain(|channel| channel.id != "game");
        sync_routes(&mixer, &mut known, &routes(&config, &list)).unwrap();
        assert!(!known.contains_key("game"));
        assert_eq!(mixer.config().channels.len(), 2 + config.channels.len());
        assert_eq!(mixer.channel(music).unwrap().name, "Tunes");
    }

    #[test]
    fn channels_are_found_again_without_the_file_that_names_them() {
        let offline = offline();
        let mixer = offline.handle();
        let config = RoutingConfig::default();
        let list = DeviceList::default();
        let on_linux = |mut routes: Vec<Route>| {
            for route in &mut routes {
                let monitor = format!("pulseaudio:{}.monitor", route.id);
                route.source = SourceConfig::Device {
                    device: DeviceSelection::Id(DeviceId::new(monitor)),
                };
            }
            routes
        };
        let routes = on_linux(routes(&config, &list));
        let mut known = BTreeMap::new();
        sync_routes(&mixer, &mut known, &routes).unwrap();
        let count = mixer.config().channels.len();
        let mut lost = BTreeMap::new();
        sync_routes(&mixer, &mut lost, &routes).unwrap();
        assert_eq!(mixer.config().channels.len(), count, "none twice");
        assert_eq!(lost, known);

        // Two routes with one device get a channel each.
        let twins = [
            routes[0].clone(),
            Route {
                id: "twin".into(),
                ..routes[0].clone()
            },
        ];
        sync_routes(&mixer, &mut lost, &twins).unwrap();
        assert_eq!(mixer.config().channels.len(), 2);
        assert_ne!(lost["twin"], lost[&routes[0].id]);
    }

    #[test]
    fn what_the_microphone_gets_by_default() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        let mut known = BTreeMap::new();
        let routes = routes(&RoutingConfig::default(), &DeviceList::default());
        sync_routes(&mixer, &mut known, &routes).unwrap();
        let config = mixer.config();
        let sent = config.channels.iter().filter(|c| c.to_microphone);
        let sent: Vec<&str> = sent.map(|c| c.name.as_str()).collect();
        assert_eq!(sent, ["Microphone", "Soundboard"]);
        let call = config.channel(known["voice-chat"]).unwrap();
        assert!(!call.stream.muted, "the audience hears the call");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_channel_of_a_call_is_found_without_the_list() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        let mut known = BTreeMap::new();
        let routing = RoutingConfig::default();
        let routes = routes(&routing, &DeviceList::default());
        sync_routes(&mixer, &mut known, &routes).unwrap();
        let config = mixer.config();
        let call = Some(known["voice-chat"]);
        assert_eq!(voice_chat(&config, &known, &routing), call);
        assert_eq!(voice_chat(&config, &BTreeMap::new(), &routing), call);
        mixer.remove_channel(known["voice-chat"]).unwrap();
        assert_eq!(voice_chat(&mixer.config(), &known, &routing), None);
    }

    #[test]
    fn an_old_mixer_keeps_its_microphone() {
        let feed = DeviceId::new("pulseaudio:rizzy_deck.microphone_feed");
        let old = || {
            let mut config = MixerConfig::default();
            for id in [1, 2] {
                let mut channel = ChannelConfig::new("x", SourceConfig::default_input());
                channel.id = ChannelId(id);
                config.channels.push(channel);
            }
            config.stream.gain_db = -6.0;
            config.stream.device = DeviceSelection::Id(feed.clone());
            config
        };
        let mut config = old();
        assert!(split_microphone(&mut config, Some(ChannelId(2)), |id| *id == feed));
        assert!(config.channels[0].to_microphone && !config.channels[1].to_microphone);
        assert_eq!(config.microphone.device, DeviceSelection::Id(feed.clone()));
        assert_eq!(config.stream.device, DeviceSelection::None);
        assert_eq!(config.microphone.gain_db, -6.0);

        // An output that the user chose stays.
        let mut config = old();
        assert!(!split_microphone(&mut config, None, |_| false));
        assert_eq!(config.stream.device, DeviceSelection::Id(feed.clone()));
        assert_eq!(config.microphone.device, DeviceSelection::None);
    }

    #[test]
    fn listeners_are_seen_in_the_graph() {
        use deck_routing::{Link, PortId};
        let mut graph = Graph::default();
        assert!(has_listener(&graph, &[NodeId(1)]), "nobody knows");
        let port = deck_routing::Port {
            id: PortId(1),
            node: NodeId(1),
            index: 0,
            name: String::new(),
            direction: deck_routing::PortDirection::Output,
            channel: String::new(),
            is_monitor: true,
            is_audio: true,
        };
        graph.ports.insert(port.id, port);
        let link = |from, to| Link {
            id: 0,
            output_node: NodeId(from),
            output_port: PortId(1),
            input_node: NodeId(to),
            input_port: PortId(2),
        };
        // Into the feed, and from there into the microphone.
        graph.links = vec![link(5, 1), link(1, 2)];
        let ours = [NodeId(1), NodeId(2)];
        assert!(!has_listener(&graph, &ours));
        assert!(has_listener(&graph, &[]), "another device");
        graph.links.push(link(2, 7));
        assert!(has_listener(&graph, &ours));
    }

    #[test]
    fn a_cable_is_recorded_on_the_side_applications_play_into() {
        let named = |id: &str, name: &str, direction| DeviceInfo {
            name: name.into(),
            ..device(id, direction, false)
        };
        let (cable, speakers) = ("wasapi:{0.0.0.00000000}.{a}", "wasapi:{0.0.0.00000000}.{b}");
        let name = "CABLE Input (VB-Audio Virtual Cable)";
        let mut list = DeviceList(vec![
            named(cable, name, Direction::Output),
            named(speakers, "Speakers (Realtek(R) Audio)", Direction::Output),
            named(
                "wasapi:{0.0.1.00000000}.{c}",
                "CABLE Output (VB-Audio Virtual Cable)",
                Direction::Input,
            ),
            named(cable, &format!("Sound of {name}"), Direction::Input),
            named(speakers, "Sound of Speakers", Direction::Input),
        ]);
        let recorded = |name: &str, list: &DeviceList| {
            let id = recorded_from(name, list)?;
            let input = list.find(Direction::Input, &id);
            input.map(|_| id.as_str().to_owned())
        };
        for name in [name, "cable input", "{0.0.0.00000000}.{a}"] {
            assert_eq!(recorded(name, &list).as_deref(), Some(cable), "{name}");
        }
        assert_eq!(recorded("Headphones", &list), None);
        // Two of them need the whole name.
        let second = "CABLE Input (VB-Audio Virtual Cable 2)";
        list.0
            .push(named("wasapi:{0.0.0.0}.{d}", second, Direction::Output));
        assert_eq!(recorded("CABLE Input", &list), None);

        // macOS: one device plays and records, or two have the same name.
        let list = DeviceList(vec![
            named("coreaudio:out", "BlackHole 2ch", Direction::Output),
            named("coreaudio:in", "BlackHole 2ch", Direction::Input),
        ]);
        let id = recorded("BlackHole 2ch", &list);
        assert_eq!(id.as_deref(), Some("coreaudio:in"));
    }

    #[test]
    fn an_installed_cable_stands_in_for_the_microphone() {
        let id = "wasapi:{0.0.0.00000000}.{a}";
        let list = DeviceList(vec![
            device("wasapi:{0.0.0.00000000}.{b}", Direction::Output, true),
            device(id, Direction::Output, false),
        ]);
        let config = RoutingConfig::default();
        let cable = Some("{0.0.0.00000000}.{a}");
        let feed = mix_output(&config, &DeckDevice::MicrophoneFeed, cable, &list);
        assert_eq!(feed, Some(DeviceId::new(id)));
    }

    /// The channel of the routes comes into a mixer from before there was one, behind the soundboard, and
    /// stays where the user puts it.
    #[test]
    fn the_routes_get_a_channel_behind_the_soundboard() {
        let old = r#"{ "version": 2, "next_channel_id": 9, "channels": [
            { "id": 2, "name": "Game", "source": { "type": "tone", "frequency": 1, "level_db": 0 } },
            { "id": 3, "name": "Soundboard", "source": { "type": "push", "key": "soundboard" } },
            { "id": 8, "name": "App Router", "muted": true,
              "source": { "type": "tone", "frequency": 1, "level_db": 0 } } ] }"#;
        let offline = offline();
        let mixer = offline.handle();
        let old: MixerConfig = deck_core::serde_json::from_str(old).unwrap();
        mixer.apply_config(old.clone()).unwrap();
        furnish(&mixer, false).unwrap();
        furnish_routes(&mixer).unwrap();
        let ids = || -> Vec<u64> {
            let channels = mixer.config().channels;
            channels.iter().map(|channel| channel.id.0).collect()
        };
        assert_eq!(ids(), [2, 3, 9, 8]);
        let new = mixer.channel(ChannelId(9)).unwrap();
        assert_eq!((new.name.as_str(), new.muted), (ROUTES, false));
        assert_eq!((new.monitor.gain_db, new.linked), (0.0, true));
        let config = mixer.config();
        for channel in old.sanitized().channels {
            assert_eq!(config.channel(channel.id), Some(&channel));
        }
        // It is on no way that a route could come back by.
        let ways = mixer_paths(&config, &DeviceList::default(), true, |_| None);
        let is_soundboard = |way: &MixerPath| way.from == MixerEnd::Sound(DeckSound::Soundboard);
        assert!(
            !ways.is_empty() && ways.iter().all(is_soundboard),
            "{ways:?}"
        );

        mixer.move_channel(ChannelId(9), 0).unwrap();
        furnish_routes(&mixer).unwrap();
        assert_eq!(ids(), [9, 2, 3, 8]);
    }

    #[test]
    fn a_full_mixer_goes_without_a_channel_for_the_routes() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        while mixer.config().channels.len() < deck_audio::MAX_CHANNELS {
            let channel = ChannelConfig::new("Tone", SourceConfig::None);
            mixer.add_channel(channel).unwrap();
        }
        let before = mixer.config();
        furnish_routes(&mixer).unwrap();
        assert_eq!(mixer.config(), before);
    }

    #[test]
    fn a_call_does_not_hear_the_desktop() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        furnish_desktop(&mixer).unwrap();
        let config = mixer.config();
        let mut channels = config.channels.iter();
        let desktop = channels.find(|c| c.source == desktop_sound()).unwrap();
        assert!(!desktop.to_microphone);
        assert!(desktop.monitor.muted, "the user hears it already");
        assert!(!desktop.muted && !desktop.stream.muted);
    }

    #[test]
    fn a_tap_or_a_cable_is_heard_by_name() {
        let tap = DeviceInfo {
            name: "Rizzy Deck: Music".into(),
            is_loopback: true,
            ..device(
                "coreaudio:rizzy-deck-tap/7/rizzy_deck.channel.music",
                Direction::Input,
                false,
            )
        };
        let list = DeviceList(vec![device("BlackHole 2ch", Direction::Input, false), tap]);
        let id = |name| recorded_from(name, &list);
        let id = |name| id(name).map(|id| id.as_str().to_owned());
        assert_eq!(
            id("rizzy_deck.channel.music").as_deref(),
            Some("coreaudio:rizzy-deck-tap/7/rizzy_deck.channel.music")
        );
        assert_eq!(id("blackhole 2ch").as_deref(), Some("BlackHole 2ch"));
        assert_eq!(id("rizzy_deck.channel.game"), None);
    }

    #[test]
    fn channels_with_the_old_name_keep_everything_else() {
        let mut stream =
            ChannelConfig::new("Soundpad (Stream)", SourceConfig::push("soundpad.stream"));
        stream.id = ChannelId(7);
        stream.stream.gain_db = -12.0;
        stream.muted = true;
        let mut monitor = ChannelConfig::new("Horns", SourceConfig::push("soundpad.monitor"));
        monitor.id = ChannelId(4);
        let mut discord = ChannelConfig::new("Ann", SourceConfig::push("discord:20"));
        discord.id = ChannelId(9);
        let mut config = MixerConfig {
            channels: vec![stream.clone(), monitor.clone(), discord.clone()],
            ..MixerConfig::default()
        };
        assert!(rename_channels(&mut config));
        let expected = [
            ChannelConfig {
                name: "Soundboard (Microphone)".into(),
                source: SourceConfig::push("soundboard.stream"),
                ..stream.clone()
            },
            ChannelConfig {
                source: SourceConfig::push("soundboard.monitor"),
                ..monitor
            },
            discord,
        ];
        assert_eq!(config.channels, expected);
        assert!(!rename_channels(&mut config));

        // Those that an older version added since do not double the ones there are.
        config.channels.push(ChannelConfig {
            id: ChannelId(10),
            ..stream
        });
        assert!(rename_channels(&mut config));
        assert_eq!(config.channels, expected);
    }

    /// Reads a file with these channels as the application does, and joins them.
    fn join(channels: &str) -> (MixerConfig, Option<Joined>) {
        let json =
            format!(r#"{{ "version": 2, "next_channel_id": 20, "channels": [{channels}] }}"#);
        let mut config: MixerConfig = deck_core::serde_json::from_str(&json).unwrap();
        rename_channels(&mut config);
        let joined = join_soundboard(&mut config);
        // Once is enough, also after a restart.
        let text = deck_core::serde_json::to_string(&config).unwrap();
        let mut again: MixerConfig = deck_core::serde_json::from_str(&text).unwrap();
        assert_eq!(again, config);
        assert!(!rename_channels(&mut again));
        assert_eq!(join_soundboard(&mut again), None);
        assert_eq!(again, config);
        (config, joined)
    }

    const VOICE: &str = r#"{ "id": 1, "name": "Microphone", "source":
        { "type": "device", "device": "default" }, "to_microphone": true }"#;
    const MUSIC: &str = r#"{ "id": 5, "name": "Music", "source": { "type": "none" } }"#;

    /// What the version before wrote for somebody who let the channel for calls into every mix.
    #[test]
    fn the_two_channels_of_the_soundboard_become_one() {
        let side = |id: u64, name: &str, key: &str, sent: bool| {
            format!(
                r#"{{ "id": {id}, "name": "{name}", "color": null, "icon": "music",
                    "source": {{ "type": "push", "key": "{key}" }}, "input_gain_db": 0.0,
                    "muted": false, "solo": false, "linked": false,
                    "monitor": {{ "gain_db": 0.0, "muted": false }},
                    "stream": {{ "gain_db": 0.0, "muted": false }}, "to_microphone": {sent} }}"#
            )
        };
        let expected = |sent| ChannelConfig {
            id: ChannelId(3),
            icon: Some("music".into()),
            to_microphone: sent,
            joined: Some(ChannelId(2)),
            ..ChannelConfig::new("Soundboard", SourceConfig::push(SPLIT_KEY))
        };
        for (names, keys, sent) in [
            (["(Me)", "(Microphone)"], "soundboard", true),
            // It was left out of calls: nobody is let into one here.
            (["(Me)", "(Microphone)"], "soundboard", false),
            (["(Monitor)", "(Stream)"], "soundboard", false),
            (["(Monitor)", "(Stream)"], "soundpad", true),
        ] {
            let title = |end: &str| match keys {
                "soundpad" => format!("Soundpad {end}"),
                _ => format!("Soundboard {end}"),
            };
            let user = side(2, &title(names[0]), &format!("{keys}.monitor"), false);
            let others = side(3, &title(names[1]), &format!("{keys}.stream"), sent);
            let (config, joined) = join(&[VOICE, &user, &others, MUSIC].join(","));
            let ids: Vec<u64> = config.channels.iter().map(|channel| channel.id.0).collect();
            assert_eq!(ids, [1, 3, 5], "in the place of the first");
            assert_eq!(config.channels[1], expected(sent), "{names:?}");
            let expected = Joined {
                channel: ChannelId(3),
                dropped_name: None,
            };
            assert_eq!(joined, Some(expected));
        }
    }

    #[test]
    fn nothing_that_was_chosen_for_the_soundboard_is_lost() {
        let user = r##"{ "id": 2, "name": "Horns", "icon": "bell", "input_gain_db": 3.0,
            "color": "#010203", "linked": true,
            "source": { "type": "push", "key": "soundboard.monitor" },
            "monitor": { "gain_db": -7.0 }, "stream": { "gain_db": 5.0 } }"##;
        let others = r#"{ "id": 3, "name": "Soundboard (Microphone)", "icon": "music",
            "source": { "type": "push", "key": "soundboard.stream" }, "to_microphone": true,
            "monitor": { "gain_db": 9.0 }, "stream": { "gain_db": -12.0, "muted": true } }"#;
        let (config, _) = join(&[others, MUSIC, user].join(","));
        let expected = ChannelConfig {
            id: ChannelId(3),
            icon: Some("bell".into()),
            color: Some(Rgb::new(1, 2, 3)),
            monitor: SendConfig {
                gain_db: -7.0,
                muted: false,
            },
            stream: SendConfig {
                gain_db: -12.0,
                muted: true,
            },
            to_microphone: true,
            joined: Some(ChannelId(2)),
            former_names: BTreeMap::from([(Side::User, "Horns".into())]),
            ..ChannelConfig::new("Horns", SourceConfig::push(SPLIT_KEY))
        };
        assert_eq!(config.channels[0], expected);
        assert_eq!(config.channels.len(), 2);
    }

    #[test]
    fn both_names_of_the_soundboard_are_kept() {
        let one = |id: u64, name: &str, key: &str| {
            let source = format!(r#"{{ "type": "push", "key": "{key}" }}"#);
            format!(r#"{{ "id": {id}, "name": "{name}", "source": {source} }}"#)
        };
        let names = |user: &str, others: &str| {
            let user = one(2, user, FOR_USER);
            let (config, joined) = join(&[user, one(3, others, FOR_OTHERS)].join(","));
            let ChannelConfig {
                name, former_names, ..
            } = config.channels[0].clone();
            let former = Side::ALL.map(|side| former_names.get(&side).cloned());
            let former = former.map(Option::unwrap_or_default);
            (name, former, joined.unwrap().dropped_name)
        };
        let of = |name: &str, [user, others]: [&str; 2], dropped: Option<&str>| {
            let former = [user.to_owned(), others.to_owned()];
            (name.to_owned(), former, dropped.map(str::to_owned))
        };
        let calls = "Soundboard (Microphone)";
        assert_eq!(
            names("Horns", "For calls"),
            of("For calls", ["Horns", "For calls"], Some("Horns"))
        );
        assert_eq!(names("Horns", calls), of("Horns", ["Horns", ""], None));
        assert_eq!(
            names("Soundpad (Monitor)", calls),
            of("Soundboard", ["", ""], None)
        );
        // It meant the first one that has it.
        assert_eq!(names("Pads", "Pads"), of("Pads", ["Pads", ""], None));
    }

    #[test]
    fn half_a_soundboard_is_joined_as_well() {
        let one = |id: u64, name: &str| {
            format!(
                r#"{{ "id": {id}, "name": "", "to_microphone": true,
                    "source": {{ "type": "push", "key": "{name}" }} }}"#
            )
        };
        // Nobody hears what had no channel.
        let (config, joined) = join(&one(2, FOR_USER));
        let channel = &config.channels[0];
        assert!(!channel.monitor.muted && channel.stream.muted && !channel.to_microphone);
        assert_eq!(
            (channel.joined, joined.unwrap().channel),
            (None, channel.id)
        );
        assert!(channel.muted_sides.contains_key(&Side::Others));
        let (config, _) = join(&one(3, FOR_OTHERS));
        let channel = &config.channels[0];
        assert!(channel.monitor.muted && !channel.stream.muted && channel.to_microphone);
        assert!(channel.muted_sides.contains_key(&Side::User));

        // An older version ran since and added its own.
        let (config, joined) = join(&[one(4, SPLIT_KEY), one(6, FOR_USER)].join(","));
        assert_eq!(config.channels.len(), 1);
        assert_eq!(config.channels[0].id, ChannelId(4));
        assert_eq!(joined.unwrap().channel, ChannelId(4));

        assert_eq!(join(MUSIC).1, None);
        assert_eq!(join(&one(4, SPLIT_KEY)).1, None);
    }

    /// For everything that can be switched: each side is heard in its mixes exactly where it was.
    #[test]
    fn joining_lets_nobody_hear_more() {
        let is_heard = |config: &MixerConfig, id: ChannelId, mix: MixId| {
            let channel = config.channel(id).unwrap();
            let counts = config.solo_scope == SoloScope::Both || mix == MixId::Monitor;
            let has_solo = counts && config.channels.iter().any(|channel| channel.solo);
            !channel.muted && !channel.send(mix).muted && (channel.solo || !has_solo)
        };
        for bits in 0..1_u32 << 12 {
            let is = |bit: u32| bits >> bit & 1 == 1;
            let side = |id: u64, key: &str, first: u32| ChannelConfig {
                id: ChannelId(id),
                muted: is(first),
                solo: is(first + 1),
                monitor: SendConfig {
                    gain_db: 0.0,
                    muted: is(first + 2),
                },
                stream: SendConfig {
                    gain_db: 0.0,
                    muted: is(first + 3),
                },
                to_microphone: is(first + 4),
                ..ChannelConfig::new("", SourceConfig::push(key))
            };
            let music = ChannelConfig {
                id: ChannelId(5),
                solo: is(10),
                ..ChannelConfig::default()
            };
            let old = MixerConfig {
                channels: vec![side(2, FOR_USER, 0), side(3, FOR_OTHERS, 5), music],
                solo_scope: if is(11) {
                    SoloScope::Both
                } else {
                    SoloScope::Monitor
                },
                ..MixerConfig::default()
            };
            let mut new = old.clone();
            join_soundboard(&mut new).unwrap();
            let channel = new.channel(ChannelId(3)).unwrap();
            assert_eq!(new.clone().sanitized().channel(ChannelId(3)), Some(channel));
            for (side, id) in [(Side::User, 2), (Side::Others, 3)] {
                // What recordings and routes have, before the faders.
                let was_silent = old.channel(ChannelId(id)).unwrap().muted;
                let is_silent = channel.muted || channel.muted_sides.contains_key(&side);
                assert_eq!(is_silent, was_silent, "{side:?}: {old:?}");
            }
            for mix in MixId::ALL {
                let before = match mix {
                    MixId::Monitor => is_heard(&old, ChannelId(2), mix),
                    MixId::Stream | MixId::Microphone => is_heard(&old, ChannelId(3), mix),
                };
                assert_eq!(
                    is_heard(&new, ChannelId(3), mix),
                    before,
                    "{mix:?}: {old:?}"
                );
                let music = [&old, &new].map(|config| is_heard(config, ChannelId(5), mix));
                assert_eq!(music[0], music[1], "{mix:?}: {old:?}");
            }
        }
    }

    #[test]
    fn a_new_soundboard_is_for_everybody() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        let id = mixer.channel_for_key(SPLIT_KEY).unwrap();
        let channel = mixer.channel(id).unwrap();
        assert!(MixId::ALL.iter().all(|mix| !channel.send(*mix).muted));
        assert_eq!(channel.name, "Soundboard");
    }

    #[test]
    fn a_real_output_is_never_one_of_ours() {
        let ours = |device: &DeviceInfo| device.name.starts_with("deck");
        let output = |id: &str, is_default| device(id, Direction::Output, is_default);
        let on = |id: &str| DeviceSelection::Id(DeviceId::new(id));
        let list = DeviceList(vec![output("screen", false), output("speakers", true)]);
        assert_eq!(real_output(&list, None, ours), DeviceSelection::Default);
        let list = DeviceList(vec![
            output("deck game", true),
            output("screen", false),
            output("speakers", false),
        ]);
        assert_eq!(real_output(&list, None, ours), on("screen"));
        let speakers = DeviceId::new("speakers");
        assert_eq!(real_output(&list, Some(&speakers), ours), on("speakers"));
        // Without a default there is still a device, and without a real one there is none.
        let list = DeviceList(vec![output("screen", false)]);
        assert_eq!(real_output(&list, None, ours), on("screen"));
        let list = DeviceList(vec![output("deck game", true)]);
        assert_eq!(real_output(&list, None, ours), DeviceSelection::None);
    }

    #[test]
    fn the_monitor_mix_never_plays_into_its_own_channel() {
        let offline = offline();
        let mixer = offline.handle();
        let select = |device| mixer.select_output(MixId::Monitor, device).unwrap();
        select(DeviceSelection::Default);
        let ours = |device: &DeviceInfo| device.name.starts_with("deck");
        let output = || mixer.config().monitor.device.clone();
        let on = |id: &str| DeviceSelection::Id(DeviceId::new(id));
        let list = |deck: bool| {
            DeviceList(vec![
                device("screen", Direction::Output, false),
                device("speakers", Direction::Output, !deck),
                device("deck system", Direction::Output, deck),
            ])
        };
        let mut guard = FeedbackGuard::default();
        guard.follow(&mixer, &list(false), ours).unwrap();
        assert_eq!(output(), DeviceSelection::Default);

        guard.follow(&mixer, &list(true), ours).unwrap();
        assert_eq!(output(), on("speakers"), "the default from before");
        let mut stored = mixer.config();
        guard.restore(&mut stored);
        assert_eq!(stored.monitor.device, DeviceSelection::Default);
        guard.follow(&mixer, &list(false), ours).unwrap();
        assert_eq!(output(), DeviceSelection::Default);

        // A device that the user picks is left alone.
        guard.follow(&mixer, &list(true), ours).unwrap();
        select(on("screen"));
        guard.follow(&mixer, &list(false), ours).unwrap();
        assert_eq!(output(), on("screen"));
    }

    /// The monitor is off, or the headset not connected yet.
    #[test]
    fn the_monitor_mix_is_silent_without_a_real_output() {
        let offline = offline();
        let mixer = offline.handle();
        let output = || mixer.config().monitor.device.clone();
        mixer
            .select_output(MixId::Monitor, DeviceSelection::Default)
            .unwrap();
        let ours = |device: &DeviceInfo| device.name.starts_with("deck");
        let deck = || device("deck game", Direction::Output, true);
        let alone = DeviceList(vec![deck()]);
        let mut guard = FeedbackGuard::default();
        for _ in 0..2 {
            guard.follow(&mixer, &alone, ours).unwrap();
            assert_eq!(output(), DeviceSelection::None);
        }
        let mut stored = mixer.config();
        guard.restore(&mut stored);
        assert_eq!(stored.monitor.device, DeviceSelection::Default);

        // A real one that is not the default, then one that is.
        let speakers = |is_default| device("speakers", Direction::Output, is_default);
        let both = DeviceList(vec![deck(), speakers(false)]);
        guard.follow(&mixer, &both, ours).unwrap();
        let on = DeviceSelection::Id(DeviceId::new("speakers"));
        assert_eq!(output(), on);
        guard.follow(&mixer, &alone, ours).unwrap();
        assert_eq!(output(), DeviceSelection::None);
        let real = DeviceList(vec![speakers(true)]);
        guard.follow(&mixer, &real, ours).unwrap();
        assert_eq!(output(), DeviceSelection::Default);

        // No output that the user chose stays.
        let none = || mixer.select_output(MixId::Monitor, DeviceSelection::None);
        none().unwrap();
        for list in [&alone, &both, &real] {
            guard.follow(&mixer, list, ours).unwrap();
            assert_eq!(output(), DeviceSelection::None);
        }
        let mut stored = mixer.config();
        guard.restore(&mut stored);
        assert_eq!(stored.monitor.device, DeviceSelection::None);
    }
}
