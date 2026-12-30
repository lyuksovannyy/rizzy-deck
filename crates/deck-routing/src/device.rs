//! Virtual devices: the ones this crate creates and the ones other products install.

use crate::graph::{Direction, Graph, Node, NodeId};
use deck_core::media::AudioFormat;
use serde::{Deserialize, Serialize};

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
    /// their own application running, which decides what is heard, so they are not chosen by
    /// themselves: the user can mark their ends as a [`CablePair`].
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
    /// Who made it, if that is known.
    pub product: Option<VirtualProduct>,
    /// Whether the user has said that these are two ends of one cable; see [`CablePair`].
    pub is_marked: bool,
    /// The side to play to.
    pub sink: Option<NodeId>,
    /// The side that applications pick as their microphone.
    pub source: Option<NodeId>,
    /// The name of the side applications see.
    pub description: String,
}

impl VirtualCable {
    /// Whether it can carry the deck's microphone: both sides exist and nothing else is needed, or the
    /// user has said that it can.
    pub fn is_usable(&self) -> bool {
        let is_plain = self.product.is_some_and(VirtualProduct::is_plain_cable);
        self.sink.is_some() && self.source.is_some() && (self.is_marked || is_plain)
    }

    /// Whether this node is one of its ends.
    pub fn has_end(&self, node: NodeId) -> bool {
        self.sink == Some(node) || self.source == Some(node)
    }

    fn ends<'a>(&self, graph: &'a Graph) -> [Option<&'a Node>; 2] {
        [self.sink, self.source].map(|end| graph.node(end?))
    }

    /// Says when an end runs in another format than the other one or `mixer`, so that the sound is
    /// converted, and what to change. `None` where the system does not tell the formats.
    pub fn format_advice(&self, graph: &Graph, mixer: AudioFormat) -> Option<String> {
        format_advice(self.ends(graph), self.product, mixer)
    }

    /// Suggests another driver for an old one. `None` where its version is not known.
    pub fn driver_advice(&self, graph: &Graph) -> Option<String> {
        self.ends(graph)
            .into_iter()
            .flatten()
            .find_map(driver_advice)
    }
}

/// An output and an input that the user has marked as two ends of one cable: what is played to the output
/// is recorded from the input. For products that are not known, and for those that need their own
/// application, such as VoiceMeeter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CablePair {
    /// The side to play to, by name or description; see [`Graph::device`].
    pub output: String,
    /// The side that applications pick as their microphone.
    pub input: String,
}

/// The installed cables: those of known products, and the pairs that the user has marked. Usable ones come
/// first, and of those the known ones, so that marking a pair does not change which cable is the microphone.
pub(crate) fn find_cables(graph: &Graph, marked: &[CablePair]) -> Vec<VirtualCable> {
    let mut cables = detect_cables(graph);
    let mut own: Vec<VirtualCable> = Vec::new();
    for pair in marked {
        let end = |direction, name: &str| {
            let node = graph.device(direction, name)?;
            node.owner.is_none().then_some(node)
        };
        let output = end(Direction::Playback, &pair.output);
        let input = end(Direction::Recording, &pair.input);
        let Some((output, input)) = output.zip(input) else {
            continue;
        };
        let has_end = |cable: &VirtualCable| cable.has_end(output.id) || cable.has_end(input.id);
        let is_same = |cable: &VirtualCable| {
            cable.sink == Some(output.id) && cable.source == Some(input.id) && cable.is_usable()
        };
        // One end belongs to one cable, and the first pair counts.
        if own.iter().any(has_end) || cables.iter().any(is_same) {
            continue;
        }
        // What the user says goes before what the names look like.
        cables.retain(|cable| !has_end(cable));
        own.push(VirtualCable {
            product: VirtualProduct::detect(&input.description),
            is_marked: true,
            sink: Some(output.id),
            source: Some(input.id),
            description: input.description.clone(),
        });
    }
    let known = cables.iter().take_while(|cable| cable.is_usable()).count();
    cables.splice(known..known, own);
    cables
}

/// Says that a cable converts what passes it, and what to choose instead.
fn format_advice(
    ends: [Option<&Node>; 2],
    product: Option<VirtualProduct>,
    mixer: AudioFormat,
) -> Option<String> {
    let known: Vec<(&str, AudioFormat)> = (ends.into_iter().flatten())
        .filter_map(|node| Some((node.label(), node.format?)))
        .collect();
    let has_other_rate = known
        .iter()
        .any(|(_, f)| f.sample_rate != mixer.sample_rate);
    let has_other_channels = matches!(&known[..], [(_, a), (_, b)] if a.channels != b.channels);
    if !has_other_rate && !has_other_channels {
        return None;
    }
    let runs: Vec<_> = (known.iter())
        .map(|(name, f)| match f.channels {
            1 => format!("{name} runs at {} Hz with 1 channel", f.sample_rate),
            n => format!("{name} runs at {} Hz with {n} channels", f.sample_rate),
        })
        .collect();
    let (rate, channels) = (mixer.sample_rate, mixer.channels);
    let panel = match product {
        Some(VirtualProduct::VbCable) => format!(
            " Then set Internal SR to {rate} Hz in the control panel of the cable, which \
             has to run as administrator to keep that."
        ),
        _ => String::new(),
    };
    Some(format!(
        "{}, and the mixer at {rate} Hz with {channels} channels, so the sound is converted on its way. In \
         Settings > System > Sound open each of the two and choose a format with {channels} channels \
         and {rate} Hz.{panel}",
        runs.join(", ")
    ))
}

/// Since this version the driver of VB-CABLE passes sound unchanged when all rates are the same.
const GOOD_DRIVER: [u32; 2] = [3, 5];

/// Suggests the current driver of VB-CABLE instead of an old one. The packs A+B and C+D and Hi-Fi Cable have
/// drivers and downloads of their own, and nothing is said about them.
fn driver_advice(node: &Node) -> Option<String> {
    let description = node.description.to_lowercase();
    let version = node.driver_version.as_deref()?.trim();
    if !description.contains("vb-audio virtual cable") || !is_older(version, &GOOD_DRIVER)? {
        return None;
    }
    Some(format!(
        "The driver of VB-CABLE is version {version}, which is old. Get the pack with the highest number \
         from https://vb-audio.com/Cable/, 46 or later: the page also offers pack 43 from 2015. Remove \
         the old driver with its own setup and restart before you install the new one."
    ))
}

/// Whether a version such as "3.3.1.7" comes before another one. `None` if it is no version.
fn is_older(version: &str, than: &[u32]) -> Option<bool> {
    let parts: Option<Vec<u32>> = version.split('.').map(|part| part.parse().ok()).collect();
    let mut parts = parts?;
    // "3.5" is "3.5.0.0".
    parts.resize(parts.len().max(than.len()), 0);
    Some(parts[..] < *than)
}

/// Whether a device of this name belongs to a known virtual audio product.
pub fn virtual_product(description: &str) -> Option<VirtualProduct> {
    VirtualProduct::detect(description)
}

/// Finds the virtual cables of known products by their names, usable ones first.
/// [`RoutingConfig::cables`](crate::RoutingConfig::cables) has those that the user marked as well.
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
                    product: Some(product),
                    is_marked: false,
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
        assert_eq!(cables[0].product, Some(VirtualProduct::SteamStreaming));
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
    fn every_cable_of_vb_audio_is_one() {
        let packs = [
            ("CABLE Input", "CABLE Output", "VB-Audio Virtual Cable"),
            ("CABLE-A Input", "CABLE-A Output", "VB-Audio Cable A"),
            ("CABLE-B Input", "CABLE-B Output", "VB-Audio Cable B"),
            ("CABLE-C Input", "CABLE-C Output", "VB-Audio Cable C"),
            ("CABLE-D Input", "CABLE-D Output", "VB-Audio Cable D"),
            (
                "Hi-Fi Cable Input",
                "Hi-Fi Cable Output",
                "VB-Audio Hi-Fi Cable",
            ),
        ];
        let mut graph = Graph::default();
        for (at, (output, input, device)) in packs.iter().enumerate() {
            let at = at as u64;
            let output = format!("{output} ({device})");
            add_node(&mut graph, at, &output, NodeClass::Sink, &[]);
            let input = format!("{input} ({device})");
            add_node(&mut graph, 10 + at, &input, NodeClass::Source, &[]);
        }
        // The second output that newer drivers have for the same cable.
        let wide = "CABLE In 16ch (VB-Audio Virtual Cable)";
        add_node(&mut graph, 20, wide, NodeClass::Sink, &[]);
        let mut cables = detect_cables(&graph);
        cables.retain(VirtualCable::is_usable);
        let sides = cables
            .iter()
            .map(|c| (c.sink.unwrap().0, c.source.unwrap().0));
        let sides: Vec<_> = sides.collect();
        assert_eq!(sides, [0, 1, 2, 3, 4, 5].map(|at| (at, 10 + at)));
    }

    fn pair(output: &str, input: &str) -> CablePair {
        CablePair {
            output: output.into(),
            input: input.into(),
        }
    }

    #[test]
    fn the_user_marks_what_is_not_known() {
        let graph = graph(&[
            (
                "Voicemeeter Input (VB-Audio Voicemeeter VAIO)",
                NodeClass::Sink,
            ),
            (
                "Voicemeeter Output (VB-Audio Voicemeeter VAIO)",
                NodeClass::Source,
            ),
            ("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink),
            ("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source),
            ("Play (Something)", NodeClass::Sink),
            ("Record (Something)", NodeClass::Source),
        ]);
        let usable = |marked: &[CablePair]| -> Vec<_> {
            let cables = find_cables(&graph, marked).into_iter();
            let cables = cables.filter(VirtualCable::is_usable);
            cables
                .map(|c| (c.sink.unwrap().0, c.source.unwrap().0, c.is_marked))
                .collect()
        };
        assert_eq!(usable(&[]), [(2, 3, false)]);
        let voicemeeter = pair("Voicemeeter Input", "Voicemeeter Output");
        let other = pair("Play", "Record (Something)");
        assert_eq!(
            usable(&[other.clone(), voicemeeter]),
            [(2, 3, false), (4, 5, true), (0, 1, true)]
        );
        // Marking a known one changes nothing, and one that is gone is left out.
        let known = pair("CABLE Input", "CABLE Output");
        assert_eq!(usable(&[known, pair("gone", "Record")]), [(2, 3, false)]);
        // An end belongs to one cable: to the first that is marked, and rather than to a known one.
        let crossed = pair("CABLE Input", "Record");
        assert_eq!(usable(&[crossed, other]), [(2, 5, true)]);
    }

    #[test]
    fn ends_in_other_formats_are_told() {
        let mut graph = graph(&[
            ("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink),
            ("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source),
        ]);
        let mut advice = |formats: [Option<(u32, u16)>; 2]| {
            for (id, format) in formats.into_iter().enumerate() {
                let node = graph.nodes.get_mut(&NodeId(id as u64)).unwrap();
                node.format = format.map(|(rate, channels)| AudioFormat::new(rate, channels));
            }
            let cable = detect_cables(&graph).remove(0);
            cable.format_advice(&graph, AudioFormat::STEREO_48K)
        };
        let good = Some((48_000, 2));
        assert_eq!(advice([None, None]), None, "nothing is known");
        assert_eq!(advice([good, good]), None);
        assert_eq!(advice([good, None]), None);
        assert_eq!(advice([Some((48_000, 8)); 2]), None);
        let differ = advice([Some((44_100, 2)), good]).unwrap();
        assert!(differ.contains("CABLE Input (VB-Audio Virtual Cable) runs at 44100 Hz"));
        assert!(differ.contains("Internal SR to 48000 Hz"), "{differ}");
        assert!(advice([Some((44_100, 2)); 2]).is_some(), "not as the mixer");
        let mono = advice([good, Some((48_000, 1))]).unwrap();
        assert!(mono.contains("with 1 channel,"), "{mono}");
    }

    #[test]
    fn versions_are_compared_by_their_numbers() {
        for (version, older) in [
            ("3.3.1.7", Some(true)),
            ("3.4.9.9", Some(true)),
            ("3.5", Some(false)),
            ("3.5.2.0", Some(false)),
            ("3.10.0.0", Some(false)),
            ("2", Some(true)),
            ("10.0.19041.1", Some(false)),
            ("", None),
            ("3.x", None),
        ] {
            assert_eq!(is_older(version, &GOOD_DRIVER), older, "{version}");
        }
        assert_eq!(is_older("3", &[3, 0]), Some(false));
    }

    #[test]
    fn an_old_driver_is_told_for_the_cable_it_belongs_to() {
        let advice = |name: &str, version: Option<&str>| {
            let mut node = Node::new(NodeId(1), NodeClass::Sink);
            node.description = name.into();
            node.driver_version = version.map(str::to_owned);
            driver_advice(&node)
        };
        let cable = "CABLE Input (VB-Audio Virtual Cable)";
        let old = advice(cable, Some("3.3.1.7")).unwrap();
        assert!(old.contains("3.3.1.7") && old.contains("46"), "{old}");
        for version in [Some("3.5.2.0"), Some("unknown"), None] {
            assert_eq!(advice(cable, version), None);
        }
        assert_eq!(
            advice("CABLE-A Input (VB-Audio Cable A)", Some("1.0")),
            None
        );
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
