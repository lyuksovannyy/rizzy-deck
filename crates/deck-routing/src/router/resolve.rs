//! Finds the devices that a configuration means, or the reason why there is none.

use super::failure::is_temporary;
use super::{DeviceMap, State};
use crate::config::{DeckDevice, RoutingConfig};
use crate::device::{VirtualCable, VirtualDevice, detect_cables};
use crate::error::RoutingError;
use crate::graph::{Direction, Graph, Node, NodeId};
use crate::rules::DeviceRef;
use deck_core::platform::PlatformError;
use std::collections::BTreeSet;

/// The node of a virtual device, if it still exists. Serials start anew with the audio server, so
/// the name counts as well.
pub(super) fn own_node<'a>(graph: &'a Graph, device: &VirtualDevice) -> Option<&'a Node> {
    let node = graph.node_by_serial(device.serial);
    node.filter(|n| n.id == device.node && n.name == device.spec.name)
}

/// Finds the node of a device reference.
pub(super) fn resolve(
    graph: &Graph,
    config: &RoutingConfig,
    state: &State,
    device: &DeviceRef,
    direction: Direction,
) -> Option<NodeId> {
    resolve_among(graph, config, &state.devices, device, direction)
}

/// Like [`resolve`], for those who do not have the state.
pub(super) fn resolve_among(
    graph: &Graph,
    config: &RoutingConfig,
    devices: &DeviceMap,
    device: &DeviceRef,
    direction: Direction,
) -> Option<NodeId> {
    let named = |name: &str| graph.device(direction, name).map(|n| n.id);
    let own = |device: DeckDevice| {
        let device = devices.get(&device)?;
        own_node(graph, device).map(|n| n.id)
    };
    match (device, direction) {
        (DeviceRef::Default, _) => graph.default_device(direction).map(|n| n.id),
        (DeviceRef::Device(name), _) => named(name),
        (DeviceRef::Channel(id), Direction::Playback) => {
            let channel = config.channels.iter().find(|c| c.id == *id && c.enabled)?;
            match &channel.device {
                Some(name) => named(name),
                None => own(DeckDevice::Channel(id.clone())),
            }
        }
        (DeviceRef::Stream, Direction::Playback) => match &config.stream_endpoint {
            Some(name) => named(name),
            None => own(DeckDevice::Stream).or_else(|| Cables::find(graph, config).stream?.sink),
        },
        (DeviceRef::Desktop, Direction::Playback) => own(DeckDevice::Desktop),
        (DeviceRef::App(name), Direction::Playback) => own(DeckDevice::App(name.clone())),
        // Applications record from sources; a sink is not one.
        (
            DeviceRef::Channel(_) | DeviceRef::Stream | DeviceRef::Desktop | DeviceRef::App(_),
            Direction::Recording,
        ) => None,
        (DeviceRef::Microphone, _) => {
            let (endpoint, ours) = match direction {
                Direction::Playback => (&config.microphone_sink, DeckDevice::MicrophoneFeed),
                Direction::Recording => (&config.microphone_source, DeckDevice::Microphone),
            };
            if let Some(name) = endpoint {
                return named(name);
            }
            own(ours).or_else(|| {
                let cable = Cables::find(graph, config).microphone?;
                match direction {
                    Direction::Playback => cable.sink,
                    Direction::Recording => cable.source,
                }
            })
        }
    }
}

/// The installed cables that stand in for devices of the deck.
struct Cables {
    microphone: Option<VirtualCable>,
    stream: Option<VirtualCable>,
}

impl Cables {
    fn find(graph: &Graph, config: &RoutingConfig) -> Self {
        let mut found = Self {
            microphone: None,
            stream: None,
        };
        if !config.enabled {
            return found;
        }
        let named = |direction, name: &Option<String>| {
            let node = graph.device(direction, name.as_deref()?)?;
            Some(node.id)
        };
        // One cable cannot carry two mixes.
        let channels = config.channels.iter().filter(|c| c.enabled);
        let mut taken: BTreeSet<NodeId> = channels
            .map(|c| &c.device)
            .chain([&config.stream_endpoint])
            .filter_map(|name| named(Direction::Playback, name))
            .collect();
        let mut free = detect_cables(graph);
        free.retain(|c| c.is_usable() && c.sink.is_some_and(|s| !taken.contains(&s)));
        let sink = named(Direction::Playback, &config.microphone_sink);
        let source = named(Direction::Recording, &config.microphone_source);
        if config.microphone_device {
            // With one side chosen, the other one is that of the same cable.
            let fits = |c: &&VirtualCable| {
                (config.microphone_sink.is_none() || c.sink == sink)
                    && (config.microphone_source.is_none() || c.source == source)
            };
            found.microphone = free.iter().find(fits).cloned();
            taken.extend(sink);
            taken.extend(found.microphone.as_ref().and_then(|c| c.sink));
        }
        if config.stream_device {
            free.retain(|c| c.sink.is_some_and(|s| !taken.contains(&s)));
            free.retain(|c| source.is_none() || c.source != source);
            found.stream = free.into_iter().next();
        }
        found
    }
}

/// The installed cables that no other device of the deck needs.
pub(super) fn spare_cables(graph: &Graph, config: &RoutingConfig) -> Vec<VirtualCable> {
    let Cables { microphone, stream } = Cables::find(graph, config);
    let sink = |name: &Option<String>| {
        let node = graph.device(Direction::Playback, name.as_deref()?)?;
        Some(node.id)
    };
    let channels = config.channels.iter().filter(|c| c.enabled);
    let taken: BTreeSet<NodeId> = channels
        .map(|c| &c.device)
        .chain([&config.stream_endpoint, &config.microphone_sink])
        .filter_map(sink)
        .chain(
            [microphone, stream]
                .into_iter()
                .flatten()
                .filter_map(|c| c.sink),
        )
        .collect();
    let mut spare = detect_cables(graph);
    spare.retain(|c| c.is_usable() && c.sink.is_some_and(|sink| !taken.contains(&sink)));
    spare
}

/// Where a failure to create a device is noted.
pub(super) fn device_key(device: &DeckDevice) -> String {
    format!("device {device:?}")
}

/// Why [`resolve`] finds no device. `None` if it may only be a matter of time.
pub(super) fn unresolved(
    config: &RoutingConfig,
    state: &State,
    device: &DeviceRef,
    direction: Direction,
) -> Option<RoutingError> {
    let missing = |what: String| Some(RoutingError::NotFound(what));
    let absent = |name: &str| missing(format!("the audio device {name:?}"));
    let off = |what: &str| missing(format!("{what} (turned off in the routing settings)"));
    let own = |devices: &[DeckDevice]| {
        let failures = devices
            .iter()
            .filter_map(|d| state.failed.get(&device_key(d)));
        let mut errors = failures.map(|f| &f.error).filter(|e| !is_temporary(e));
        errors.next().cloned()
    };
    match device {
        DeviceRef::Default => return None,
        DeviceRef::Device(name) => return absent(name),
        _ if !config.enabled => return off(&format!("the device {device}")),
        DeviceRef::Channel(_) | DeviceRef::Stream | DeviceRef::Desktop | DeviceRef::App(_)
            if direction == Direction::Recording =>
        {
            return Some(RoutingError::Invalid(format!(
                "applications cannot record from {device}: choose the microphone or a device"
            )));
        }
        _ => {}
    }
    match device {
        DeviceRef::Channel(id) => {
            let Some(channel) = config.channels.iter().find(|c| c.id == *id) else {
                return missing(format!("the mixer channel {id:?}"));
            };
            match &channel.device {
                _ if !channel.enabled => off(&format!("the mixer channel {:?}", channel.name)),
                Some(name) => absent(name),
                None => own(&[DeckDevice::Channel(id.clone())]),
            }
        }
        DeviceRef::Stream => match &config.stream_endpoint {
            Some(name) => absent(name),
            None if !config.stream_device => off("the stream output"),
            None => own(&[DeckDevice::Stream]),
        },
        DeviceRef::Desktop if !config.desktop_device => off("the copy of the desktop's sound"),
        DeviceRef::Desktop => own(&[DeckDevice::Desktop]),
        DeviceRef::App(name) if !config.app_devices.contains(name) => {
            off(&format!("the copy of what {name} plays"))
        }
        DeviceRef::App(name) => own(&[DeckDevice::App(name.clone())]),
        _ => {
            let (this, other) = match direction {
                Direction::Playback => (&config.microphone_sink, &config.microphone_source),
                Direction::Recording => (&config.microphone_source, &config.microphone_sink),
            };
            match this {
                Some(name) => absent(name),
                None if !config.microphone_device => off("the virtual microphone"),
                None if other.is_some() => Some(RoutingError::Invalid(
                    "only one side of the microphone cable is chosen: choose the other one in the \
                     routing settings as well"
                        .to_owned(),
                )),
                None => own(&[DeckDevice::MicrophoneFeed, DeckDevice::Microphone]),
            }
        }
    }
}

/// Adds the setting that helps to an `Unsupported` error of the backend.
pub(super) fn with_setting(error: RoutingError, device: &DeckDevice) -> RoutingError {
    let RoutingError::Unsupported(PlatformError::Unsupported { feature, os, hint }) = error else {
        return error;
    };
    let setting = match device {
        DeckDevice::Channel(_) => "set an installed device as the device of the channel",
        DeckDevice::Stream => {
            "a cable that the microphone does not need is used by itself, or set any output as the \
             stream device"
        }
        DeckDevice::MicrophoneFeed | DeckDevice::Microphone => {
            "an installed cable is used by itself, or set its two sides as the microphone cable"
        }
        // Whoever wants it records the default output instead, and a route says itself what it lacks.
        DeckDevice::Desktop
        | DeckDevice::App(_)
        | DeckDevice::Silence
        | DeckDevice::Route(_)
        | DeckDevice::RouteEffects(_)
        | DeckDevice::RouteMicrophone(_) => {
            return RoutingError::Unsupported(PlatformError::Unsupported { feature, os, hint });
        }
    };
    RoutingError::Unsupported(PlatformError::Unsupported {
        feature,
        os,
        hint: format!("{hint}. In the routing settings: {setting}, or switch it off"),
    })
}
