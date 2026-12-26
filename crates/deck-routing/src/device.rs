//! Virtual devices: the ones this crate creates and the ones other products install.

use crate::graph::{Direction, Graph, NodeId};
use serde::Serialize;

/// A virtual device to create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceSpec {
    /// The internal name, unique in the graph: "rizzy_deck.channel.game".
    pub name: String,
    /// The name people see: "Rizzy Deck: Game".
    pub description: String,
    /// [`Direction::Playback`] creates a sink, [`Direction::Recording`] a microphone.
    pub direction: Direction,
    /// The channels: `["FL", "FR"]` for stereo, `["MONO"]`.
    pub channels: Vec<String>,
    /// How much the system prefers it when it has to choose a default device by itself, for want of
    /// hardware. The devices of the deck have the lowest, 1.
    pub priority: u32,
}

impl DeviceSpec {
    /// A stereo device.
    pub fn stereo(
        name: impl Into<String>,
        description: impl Into<String>,
        direction: Direction,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            direction,
            channels: vec!["FL".to_owned(), "FR".to_owned()],
            priority: 1,
        }
    }
}

/// A virtual device that exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VirtualDevice {
    /// Its node.
    pub node: NodeId,
    /// The serial of the node, which tells whether it is still the same one.
    pub serial: u64,
    /// What it was created from.
    pub spec: DeviceSpec,
}

/// Several devices combined into one (macOS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AggregateSpec {
    /// The internal name.
    pub name: String,
    /// The name people see.
    pub description: String,
    /// The [`Node::name`](crate::Node::name)s of the devices to combine. The first one gives the
    /// clock.
    pub members: Vec<String>,
    /// `true` plays the same audio on every member (a multi-output device); `false` puts the
    /// channels of the members side by side (an aggregate device).
    pub mirrored: bool,
}

/// What the audio system allows. The UI hides or explains what is `false`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Capabilities {
    /// [`create_device`](crate::RoutingBackend::create_device) can make sinks.
    pub virtual_sinks: bool,
    /// The sinks made here exist only for this program and its mixer, so other programs cannot
    /// record from them, and only mixer channels can be made this way (macOS).
    pub private_sinks: bool,
    /// [`create_device`](crate::RoutingBackend::create_device) can make microphones.
    pub virtual_sources: bool,
    /// [`create_aggregate`](crate::RoutingBackend::create_aggregate) works.
    pub aggregate_devices: bool,
    /// Ports can be linked, which also means that a stream can go to several devices.
    pub port_links: bool,
    /// Playback streams can be moved to another sink.
    pub move_playback: bool,
    /// Recording streams can be moved to another source.
    pub move_recording: bool,
    /// Moving a stream moves everything the process plays (Windows).
    pub moves_whole_process: bool,
    /// The volume and mute of a single application can be changed.
    pub stream_volume: bool,
    /// The volume and mute of devices can be changed.
    pub device_volume: bool,
    /// A virtual microphone can let sound through although it is muted; see
    /// [`set_sounds_through_mute`](crate::RoutingBackend::set_sounds_through_mute).
    pub sounds_through_mute: bool,
    /// The default devices can be changed.
    pub set_defaults: bool,
    /// Changes are reported as they happen rather than found by polling.
    pub live_events: bool,
    /// The highest device level, where 1.0 is 100 percent.
    pub max_device_level: f32,
    /// The highest level of an application's stream.
    pub max_stream_level: f32,
    /// What the user should know: a missing program, a driver to install, a caveat.
    pub notes: Vec<String>,
}

impl Capabilities {
    /// Nothing works.
    pub fn none() -> Self {
        Self {
            virtual_sinks: false,
            private_sinks: false,
            virtual_sources: false,
            aggregate_devices: false,
            port_links: false,
            move_playback: false,
            move_recording: false,
            moves_whole_process: false,
            stream_volume: false,
            device_volume: false,
            sounds_through_mute: false,
            set_defaults: false,
            live_events: false,
            max_device_level: 1.0,
            max_stream_level: 1.0,
            notes: Vec::new(),
        }
    }
}

/// A product that installs virtual audio devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualProduct {
    /// VB-Audio Virtual Cable, also the A+B and C+D packs, the Hi-Fi cable and macOS.
    VbCable,
    /// VB-Audio VoiceMeeter, Banana and Potato.
    VoiceMeeter,
    /// The devices of Steam Remote Play.
    SteamStreaming,
    /// Elgato Wave Link.
    ElgatoWaveLink,
    /// Voicemod.
    Voicemod,
    /// Virtual Audio Cable by Eugene Muzychenko.
    VirtualAudioCable,
    /// NVIDIA Broadcast.
    NvidiaBroadcast,
    /// SteelSeries Sonar.
    SteelSeriesSonar,
    /// BlackHole (macOS).
    BlackHole,
    /// Rogue Amoeba Loopback (macOS).
    Loopback,
    /// Soundflower (macOS).
    Soundflower,
}

impl VirtualProduct {
    /// Its name.
    pub fn title(self) -> &'static str {
        match self {
            Self::VbCable => "VB-CABLE",
            Self::VoiceMeeter => "VoiceMeeter",
            Self::SteamStreaming => "Steam Streaming",
            Self::ElgatoWaveLink => "Elgato Wave Link",
            Self::Voicemod => "Voicemod",
            Self::VirtualAudioCable => "Virtual Audio Cable",
            Self::NvidiaBroadcast => "NVIDIA Broadcast",
            Self::SteelSeriesSonar => "SteelSeries Sonar",
            Self::BlackHole => "BlackHole",
            Self::Loopback => "Loopback",
            Self::Soundflower => "Soundflower",
        }
    }

    /// Whether audio played to its sink comes out of its source without help. The others need
    /// their own application running, which decides what is heard.
    pub fn is_plain_cable(self) -> bool {
        matches!(
            self,
            Self::VbCable
                | Self::SteamStreaming
                | Self::VirtualAudioCable
                | Self::BlackHole
                | Self::Soundflower
        )
    }

    fn detect(description: &str) -> Option<Self> {
        let name = description.to_lowercase();
        let has = |part: &str| name.contains(part);
        // "VB-Audio VoiceMeeter VAIO" must not count as a cable.
        Some(if has("voicemeeter") {
            Self::VoiceMeeter
        } else if has("vb-audio") || has("vb-cable") || has("hi-fi cable") {
            Self::VbCable
        } else if has("steam streaming") {
            Self::SteamStreaming
        } else if has("elgato virtual audio") || has("wave link") {
            Self::ElgatoWaveLink
        } else if has("voicemod") {
            Self::Voicemod
        } else if has("virtual audio cable") {
            Self::VirtualAudioCable
        } else if has("nvidia broadcast") {
            Self::NvidiaBroadcast
        } else if has("steelseries sonar") {
            Self::SteelSeriesSonar
        } else if has("blackhole") {
            Self::BlackHole
        } else if has("loopback audio") {
            Self::Loopback
        } else if has("soundflower") {
            Self::Soundflower
        } else {
            return None;
        })
    }
}

/// An installed virtual cable: audio played to `sink` is recorded from `source`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VirtualCable {
    /// Who made it.
    pub product: VirtualProduct,
    /// The side to play to.
    pub sink: Option<NodeId>,
    /// The side that applications pick as their microphone.
    pub source: Option<NodeId>,
    /// The name of the side applications see.
    pub description: String,
}

impl VirtualCable {
    /// Whether it can carry the deck's microphone: both sides exist and nothing else is needed.
    pub fn is_usable(&self) -> bool {
        self.sink.is_some() && self.source.is_some() && self.product.is_plain_cable()
    }
}

/// Whether a device of this name belongs to a known virtual audio product.
pub fn virtual_product(description: &str) -> Option<VirtualProduct> {
    VirtualProduct::detect(description)
}

/// Finds the virtual cables that other products installed, usable ones first.
pub fn detect_cables(graph: &Graph) -> Vec<VirtualCable> {
    let mut cables: Vec<VirtualCable> = Vec::new();
    let mut keys: Vec<(VirtualProduct, String)> = Vec::new();
    for node in graph.nodes.values() {
        if !(node.is_sink() || node.is_source()) || node.owner.is_some() {
            continue;
        }
        let Some(product) = VirtualProduct::detect(&node.description) else {
            continue;
        };
        let key = (product, cable_key(&node.description));
        let free = |c: &VirtualCable| {
            (!node.is_sink() || c.sink.is_none()) && (!node.is_source() || c.source.is_none())
        };
        let known = keys.iter().zip(&cables);
        let at = known.enumerate().find(|(_, (k, c))| **k == key && free(c));
        let at = match at {
            Some((at, _)) => at,
            None => {
                keys.push(key);
                cables.push(VirtualCable {
                    product,
                    sink: None,
                    source: None,
                    description: node.description.clone(),
                });
                cables.len() - 1
            }
        };
        let cable = &mut cables[at];
        if node.is_sink() {
            cable.sink = Some(node.id);
        }
        if node.is_source() {
            cable.source = Some(node.id);
            cable.description.clone_from(&node.description);
        }
    }
    cables.sort_by_key(|c| (!c.is_usable(), c.product));
    cables
}

/// What the two sides of a cable have in common: "CABLE Input (VB-Audio Virtual Cable)" and "CABLE
/// Output (VB-Audio Virtual Cable)", "Speakers (Steam Streaming Microphone)" and "Microphone (Steam
/// Streaming Microphone)".
fn cable_key(description: &str) -> String {
    const SIDES: [&str; 9] = [
        "input",
        "output",
        "in",
        "out",
        "speakers",
        "microphone",
        "headphones",
        "headset",
        "line",
    ];
    let lower = description.to_lowercase();
    let (label, device) = lower.split_once('(').unwrap_or((&lower, ""));
    let label: Vec<_> = label
        .split_whitespace()
        .filter(|w| !SIDES.contains(w))
        .collect();
    format!("{}({device}", label.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::NodeClass;
    use crate::graph::tests::add_node;

    fn graph(devices: &[(&str, NodeClass)]) -> Graph {
        let mut graph = Graph::default();
        for (i, (name, class)) in devices.iter().enumerate() {
            add_node(&mut graph, i as u64, name, class.clone(), &[]);
        }
        graph
    }

    #[test]
    fn both_sides_of_a_cable_are_found() {
        let cables = detect_cables(&graph(&[
            ("Speakers (Realtek(R) Audio)", NodeClass::Sink),
            ("CABLE-A Input (VB-Audio Cable A)", NodeClass::Sink),
            ("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink),
            ("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source),
            ("CABLE-A Output (VB-Audio Cable A)", NodeClass::Source),
        ]));
        assert_eq!(cables.len(), 2);
        assert!(cables.iter().all(VirtualCable::is_usable));
        let sides: Vec<_> = cables
            .iter()
            .map(|c| (c.sink.unwrap().0, c.source.unwrap().0))
            .collect();
        assert_eq!(sides, [(1, 4), (2, 3)]);
    }

    #[test]
    fn products_that_need_their_app_come_last() {
        let cables = detect_cables(&graph(&[
            (
                "Voicemeeter Input (VB-Audio Voicemeeter VAIO)",
                NodeClass::Sink,
            ),
            (
                "Voicemeeter Output (VB-Audio Voicemeeter VAIO)",
                NodeClass::Source,
            ),
            ("Speakers (Steam Streaming Speakers)", NodeClass::Sink),
            ("Speakers (Steam Streaming Microphone)", NodeClass::Sink),
            ("Microphone (Steam Streaming Microphone)", NodeClass::Source),
        ]));
        assert_eq!(cables[0].product, VirtualProduct::SteamStreaming);
        assert_eq!((cables[0].sink, cables[0].source), {
            (Some(NodeId(3)), Some(NodeId(4)))
        });
        assert_eq!(cables.iter().filter(|c| c.is_usable()).count(), 1);
        assert_eq!(cables.len(), 3);
    }

    #[test]
    fn a_duplex_device_is_both_sides() {
        let cables = detect_cables(&graph(&[
            ("BlackHole 2ch", NodeClass::Duplex),
            ("BlackHole 16ch", NodeClass::Duplex),
            ("MacBook Pro Speakers", NodeClass::Sink),
        ]));
        assert_eq!(cables.len(), 2);
        assert!(cables.iter().all(|c| c.is_usable() && c.sink == c.source));
    }

    #[test]
    fn a_macos_device_is_two_nodes_of_one_name() {
        let cables = detect_cables(&graph(&[
            ("BlackHole 2ch", NodeClass::Sink),
            ("BlackHole 2ch", NodeClass::Source),
            ("BlackHole 16ch", NodeClass::Source),
            ("BlackHole 16ch", NodeClass::Sink),
        ]));
        let sides: Vec<_> = cables.iter().map(|c| (c.sink, c.source)).collect();
        let node = |id| Some(NodeId(id));
        assert_eq!(sides, [(node(0), node(1)), (node(3), node(2))]);
    }

    #[test]
    fn product_names() {
        let product = |name| virtual_product(name).map(VirtualProduct::title);
        assert_eq!(
            product("Game (Elgato Virtual Audio)"),
            Some("Elgato Wave Link")
        );
        assert_eq!(
            product("Line 1 (Virtual Audio Cable)"),
            Some("Virtual Audio Cable")
        );
        assert_eq!(product("Elgato Wave 3 MK.2 Analog Stereo"), None);
    }
}
