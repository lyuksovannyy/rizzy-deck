//! Which channels the mixer has, and where the two mixes go.

use deck_audio::{
    AudioError, ChannelConfig, ChannelId, DeviceId, DeviceList, DeviceSelection, Direction, MixId,
    MixerHandle, SourceConfig,
};
use deck_core::color::Rgb;
use deck_routing::{DEFAULT_NAMESPACE, DeckDevice, RoutingConfig};
use deck_soundpad::Target;
use std::collections::BTreeMap;

/// The key of the channel in which the soundpad plays into a mix.
pub(super) const fn soundpad_key(target: Target) -> &'static str {
    match target {
        Target::Monitor => "soundpad.monitor",
        Target::Microphone => "soundpad.stream",
    }
}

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
fn playing_into(name: &str, devices: &DeviceList) -> Option<DeviceId> {
    let same = |other: &str| other.eq_ignore_ascii_case(name);
    let output = devices
        .of(Direction::Output)
        .find(|device| same(device.id.name()) || same(&device.name));
    if cfg!(target_os = "linux") {
        // Known before the device exists: the mixer waits for it.
        let node = output.map_or(name, |device| device.id.name());
        return Some(DeviceId::new(format!("pulseaudio:{node}.monitor")));
    }
    let input = hearing(name, devices).or(output);
    input.map(|device| device.id.clone())
}

/// The input that hears what is played into `name`, on systems without monitors.
fn hearing<'a>(name: &str, devices: &'a DeviceList) -> Option<&'a deck_audio::DeviceInfo> {
    let mut inputs = devices.of(Direction::Input);
    // The outputs that the deck makes on macOS are taps, whose ids end with the name.
    let is_tap = |device: &&deck_audio::DeviceInfo| {
        let end = device.id.name().rsplit_once('/');
        device.is_loopback && end.is_some_and(|(_, end)| end == name)
    };
    let tap = inputs.find(is_tap);
    // The other side of a virtual cable has the same name.
    let same = |other: &str| other.eq_ignore_ascii_case(name);
    tap.or_else(|| devices.of(Direction::Input).find(|d| same(&d.name)))
}

/// The output that becomes the deck's microphone.
pub(super) fn microphone_feed(
    config: &RoutingConfig,
    resolved: Option<&str>,
    devices: &DeviceList,
) -> Option<DeviceId> {
    let own = config
        .device_specs(DEFAULT_NAMESPACE)
        .into_iter()
        .find(|(device, _)| *device == DeckDevice::MicrophoneFeed)
        .map(|(_, spec)| spec.name);
    let name = own.or_else(|| resolved.map(str::to_owned))?;
    let same = |other: &str| other.eq_ignore_ascii_case(&name);
    let found = devices
        .of(Direction::Output)
        .find(|device| same(device.id.name()) || same(&device.name))
        .map(|device| device.id.clone());
    found.or_else(|| cfg!(target_os = "linux").then(|| DeviceId::new(format!("pulseaudio:{name}"))))
}

/// Adds what every mixer has: a microphone in a new one, and the two channels of the soundpad.
pub(super) fn furnish(mixer: &MixerHandle, is_new: bool) -> Result<(), AudioError> {
    if is_new {
        let mut microphone = ChannelConfig::new("Microphone", SourceConfig::default_input());
        microphone.icon = Some("mic".into());
        mixer.add_channel(microphone)?;
    }
    for (target, name) in [
        (Target::Monitor, "Soundpad (Monitor)"),
        (Target::Microphone, "Soundpad (Stream)"),
    ] {
        let key = soundpad_key(target);
        if mixer.channel_for_key(key).is_some() {
            continue;
        }
        let mut channel = ChannelConfig::new(name, SourceConfig::push(key));
        channel.icon = Some("music".into());
        // Each of them belongs to one mix. The other sound comes from the other channel.
        channel.monitor.muted = target != Target::Monitor;
        channel.stream.muted = target != Target::Microphone;
        mixer.add_channel(channel)?;
    }
    Ok(())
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
        let existing = known.get(&route.id).and_then(|id| mixer.channel(*id));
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
                known.insert(route.id.clone(), mixer.add_channel(channel)?);
            }
        }
    }
    Ok(())
}

/// Something that follows the default device of the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Follower {
    /// A channel that records the default input.
    Channel(ChannelId),
    /// The monitor mix on the default output.
    Monitor,
}

/// Keeps the mixer from hearing itself.
///
/// The user may make a device of the deck the default of the system, so that every application uses
/// it. What follows the default in the mixer then has to use a real device, or the deck's microphone
/// would record itself, and the monitor mix would play into its own channel.
#[derive(Debug, Default)]
pub(super) struct FeedbackGuard {
    /// Who was moved off the default, and onto what.
    moved: BTreeMap<Follower, DeviceId>,
}

impl FeedbackGuard {
    /// Moves the followers off a default device that is `ours`, and back when it is not any more.
    /// `last` is the default device before, in the order input, output.
    pub fn follow(
        &mut self,
        mixer: &MixerHandle,
        devices: &DeviceList,
        ours: impl Fn(&deck_audio::DeviceInfo) -> bool,
        last: &mut [Option<DeviceId>; 2],
    ) -> Result<(), AudioError> {
        let config = mixer.config();
        for (index, direction) in [Direction::Input, Direction::Output]
            .into_iter()
            .enumerate()
        {
            let default = devices.default_device(direction);
            let substitute = match default {
                Some(device) if ours(device) => {
                    let real =
                        |device: &&deck_audio::DeviceInfo| !ours(device) && !device.is_loopback;
                    let before = last[index].as_ref();
                    let before = before
                        .and_then(|id| devices.find(direction, id))
                        .filter(real);
                    before
                        .or_else(|| devices.of(direction).find(real))
                        .map(|device| device.id.clone())
                }
                Some(device) => {
                    last[index] = Some(device.id.clone());
                    None
                }
                None => None,
            };
            let is_ours = default.is_some_and(&ours);
            let followers: Vec<(Follower, DeviceSelection)> = match direction {
                Direction::Input => config
                    .channels
                    .iter()
                    .filter_map(|channel| match &channel.source {
                        SourceConfig::Device { device } => {
                            Some((Follower::Channel(channel.id), device.clone()))
                        }
                        _ => None,
                    })
                    .collect(),
                Direction::Output => vec![(Follower::Monitor, config.monitor.device.clone())],
            };
            for (follower, device) in followers {
                let current = match &device {
                    DeviceSelection::Id(id) => Some(id),
                    _ => None,
                };
                let moved = self.moved.get(&follower);
                if moved.is_some() && moved != current {
                    // The user chose another device meanwhile.
                    self.moved.remove(&follower);
                }
                let follows =
                    device == DeviceSelection::Default || self.moved.contains_key(&follower);
                if !follows {
                    continue;
                }
                let wanted = match (&substitute, is_ours) {
                    (Some(id), _) => {
                        self.moved.insert(follower, id.clone());
                        DeviceSelection::Id(id.clone())
                    }
                    // Better silent than howling.
                    (None, true) => continue,
                    (None, false) => {
                        self.moved.remove(&follower);
                        DeviceSelection::Default
                    }
                };
                if wanted == device {
                    continue;
                }
                match follower {
                    Follower::Channel(id) => {
                        mixer.set_source(id, SourceConfig::Device { device: wanted })?;
                    }
                    Follower::Monitor => mixer.select_output(MixId::Monitor, wanted)?,
                }
            }
        }
        // Channels that were removed.
        self.moved.retain(|follower, _| match follower {
            Follower::Channel(id) => config.channel(*id).is_some(),
            Follower::Monitor => true,
        });
        Ok(())
    }

    /// The configuration as the user made it, for the file.
    pub fn restore(&self, config: &mut deck_audio::MixerConfig) {
        for (follower, id) in &self.moved {
            let ours = DeviceSelection::Id(id.clone());
            match follower {
                Follower::Monitor if config.monitor.device == ours => {
                    config.monitor.device = DeviceSelection::Default;
                }
                Follower::Channel(channel) => {
                    let mut channels = config.channels.iter_mut();
                    if let Some(channel) = channels.find(|c| c.id == *channel)
                        && channel.source == (SourceConfig::Device { device: ours })
                    {
                        channel.source = SourceConfig::default_input();
                    }
                }
                Follower::Monitor => {}
            }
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
    fn routes_get_channels_and_lose_them() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        furnish(&mixer, false).unwrap();
        assert_eq!(mixer.config().channels.len(), 3, "furnished once");
        let mut config = RoutingConfig::default();
        let mut known = BTreeMap::new();
        let list = DeviceList::default();
        sync_routes(&mixer, &mut known, &routes(&config, &list)).unwrap();
        assert_eq!(mixer.config().channels.len(), 3 + config.channels.len());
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
        assert_eq!(mixer.config().channels.len(), 3 + config.channels.len());
        assert_eq!(mixer.channel(music).unwrap().name, "Tunes");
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
        let id = |name| hearing(name, &list).map(|device| device.id.as_str());
        assert_eq!(
            id("rizzy_deck.channel.music"),
            Some("coreaudio:rizzy-deck-tap/7/rizzy_deck.channel.music")
        );
        assert_eq!(id("blackhole 2ch"), Some("BlackHole 2ch"));
        assert_eq!(id("rizzy_deck.channel.game"), None);
    }

    #[test]
    fn the_soundpad_plays_into_one_mix_per_channel() {
        let offline = offline();
        let mixer = offline.handle();
        furnish(&mixer, true).unwrap();
        let id = mixer.channel_for_key("soundpad.stream").unwrap();
        let channel = mixer.channel(id).unwrap();
        assert!(channel.monitor.muted && !channel.stream.muted);
        let id = mixer.channel_for_key("soundpad.monitor").unwrap();
        let channel = mixer.channel(id).unwrap();
        assert!(!channel.monitor.muted && channel.stream.muted);
    }

    #[test]
    fn the_mixer_never_records_its_own_microphone() {
        let offline = offline();
        let mixer = offline.handle();
        mixer
            .select_output(MixId::Monitor, DeviceSelection::Default)
            .unwrap();
        furnish(&mixer, true).unwrap();
        let ours = |device: &DeviceInfo| device.name.starts_with("deck");
        let source = || mixer.config().channels[0].source.clone();
        let on = |id: &str| SourceConfig::Device {
            device: DeviceSelection::Id(DeviceId::new(id)),
        };
        let list = |deck: bool| {
            DeviceList(vec![
                device("webcam", Direction::Input, false),
                device("headset", Direction::Input, !deck),
                device("deck mic", Direction::Input, deck),
                device("speakers", Direction::Output, !deck),
                device("deck system", Direction::Output, deck),
            ])
        };
        let mut guard = FeedbackGuard::default();
        let mut last = [None, None];
        guard.follow(&mixer, &list(false), ours, &mut last).unwrap();
        assert_eq!(source(), SourceConfig::default_input());

        guard.follow(&mixer, &list(true), ours, &mut last).unwrap();
        assert_eq!(source(), on("headset"), "the default from before");
        let speakers = DeviceSelection::Id(DeviceId::new("speakers"));
        assert_eq!(mixer.config().monitor.device, speakers);
        let mut stored = mixer.config();
        guard.restore(&mut stored);
        assert_eq!(stored.channels[0].source, SourceConfig::default_input());
        assert_eq!(stored.monitor.device, DeviceSelection::Default);

        guard.follow(&mixer, &list(false), ours, &mut last).unwrap();
        assert_eq!(source(), SourceConfig::default_input());

        // A device that the user picks is left alone.
        guard.follow(&mixer, &list(true), ours, &mut last).unwrap();
        let id = mixer.config().channels[0].id;
        mixer.set_source(id, on("webcam")).unwrap();
        guard.follow(&mixer, &list(false), ours, &mut last).unwrap();
        assert_eq!(source(), on("webcam"));
    }
}
