//! A platform-neutral picture of the audio graph.

use crate::ownership::OwnerTag;
use deck_core::media::AudioFormat;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Identifies a node within a [`Graph`].
///
/// On PipeWire this is the object id, which the server reuses after a node is gone; combine it with
/// [`Node::serial`] to recognize the same node later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct NodeId(pub u64);

/// Identifies a port within a [`Graph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct PortId(pub u64);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::fmt::Display for PortId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// What a node is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeClass {
    /// Plays audio: speakers, or a virtual sink.
    Sink,
    /// Records audio: a microphone, or a virtual one.
    Source,
    /// Does both, with one volume (some professional interfaces on Linux). A macOS device that
    /// plays and records is a sink and a source with the same name instead, as each side has its
    /// own volume.
    Duplex,
    /// An application playing audio.
    PlaybackStream,
    /// An application recording audio.
    RecordingStream,
    /// Anything else, by its media class: MIDI, video, drivers.
    Other(String),
}

/// Playback or recording.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Applications to sinks.
    #[default]
    Playback,
    /// Sources to applications.
    Recording,
}

/// What a node is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    /// Processing audio.
    Running,
    /// Ready, without anything to do.
    Idle,
    /// Its device is closed until needed.
    Suspended,
    /// Failed.
    Error,
    /// Not known.
    #[default]
    Unknown,
}

/// The volume of a node.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Volume {
    /// The level as volume sliders of this system show it: 1.0 is 100 percent.
    /// See [`level_to_linear`] for PipeWire's scale.
    pub level: f32,
    /// Muted, whatever the level is.
    pub muted: bool,
}

/// The linear gain of a PulseAudio or PipeWire volume level, which is cubic: a level of 0.5
/// multiplies samples by 0.125.
pub fn level_to_linear(level: f32) -> f32 {
    level.max(0.0).powi(3)
}

/// The volume level for a linear gain. The inverse of [`level_to_linear`].
pub fn linear_to_level(gain: f32) -> f32 {
    gain.max(0.0).cbrt()
}

/// The application behind a stream, as far as it tells.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct AppInfo {
    /// Its display name: "Spotify".
    pub name: String,
    /// The name of its executable: "spotify".
    pub binary: String,
    /// The id of its process on this computer. `None` where that is not known, such as for most
    /// applications in a sandbox, which only know the number that they have in there.
    pub process_id: Option<u32>,
    /// What the system calls it, whatever its name is: the id of a Flatpak ("com.spotify.Client"), the
    /// `application.id` of other PipeWire clients, the bundle id of the process on macOS, which may be
    /// that of a helper ("com.google.Chrome.helper"). Windows has none.
    pub app_id: Option<String>,
    /// The file of its executable, where the system tells. In a sandbox that is a path in there.
    pub program: Option<PathBuf>,
    /// A freedesktop icon name.
    pub icon: Option<String>,
}

impl AppInfo {
    /// Whether two streams come from the same process, or from the same sandbox where there is no
    /// telling its processes apart.
    pub(crate) fn is_same_process(&self, other: &Self) -> bool {
        match (self.process_id, other.process_id) {
            (Some(own), Some(other)) => own == other,
            _ => self.app_id.is_some() && self.app_id == other.app_id,
        }
    }
}

/// A device or an application's stream.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    /// Its id, unique while the node exists.
    pub id: NodeId,
    /// A number that is never reused while the audio server runs.
    pub serial: u64,
    /// The stable internal name: "alsa_output.usb-...", an endpoint id, a device UID.
    pub name: String,
    /// The name to show.
    pub description: String,
    /// What it is.
    pub class: NodeClass,
    /// The application, for streams.
    pub app: AppInfo,
    /// What is being played: a title or "playback".
    pub media_name: String,
    /// The role of the media: "Music", "Game", "Communication". Often empty.
    pub media_role: String,
    /// What it is doing.
    pub state: NodeState,
    /// Volume and mute, if it has them.
    pub volume: Option<Volume>,
    /// Not backed by hardware.
    pub is_virtual: bool,
    /// A part of a filter or loopback rather than an application.
    pub is_filter: bool,
    /// Names the filter or loopback that this is a part of. What goes into one part comes out of the
    /// others.
    pub link_group: Option<String>,
    /// Records what a sink plays (a screen recorder, for example), not a microphone.
    pub captures_monitor: bool,
    /// The device a stream is attached to, on systems that do not expose ports.
    pub attached_to: Option<NodeId>,
    /// The device a stream was moved to by the user or a program: a PipeWire serial, a node name or
    /// "-1" for "the default device".
    pub target: Option<String>,
    /// Who created it, if rizzy-deck did.
    pub owner: Option<OwnerTag>,
    /// How much the system prefers a device as the default while the user has not chosen one; the
    /// highest wins. 0 where the system does not tell.
    pub priority: i64,
    /// The format a device runs in, where the system tells it with the device (Windows).
    pub format: Option<AudioFormat>,
    /// The version of a cable's driver, where the system tells it (Windows): "3.5.2.0".
    pub driver_version: Option<String>,
}

impl Node {
    /// An empty node, for backends to fill in.
    pub(crate) fn new(id: NodeId, class: NodeClass) -> Self {
        Self {
            id,
            serial: id.0,
            name: String::new(),
            description: String::new(),
            class,
            app: AppInfo::default(),
            media_name: String::new(),
            media_role: String::new(),
            state: NodeState::Unknown,
            volume: None,
            is_virtual: false,
            is_filter: false,
            link_group: None,
            captures_monitor: false,
            attached_to: None,
            target: None,
            owner: None,
            priority: 0,
            format: None,
            driver_version: None,
        }
    }

    /// Whether audio can be played to it as a device.
    pub fn is_sink(&self) -> bool {
        matches!(self.class, NodeClass::Sink | NodeClass::Duplex)
    }

    /// Whether audio can be recorded from it as a device.
    pub fn is_source(&self) -> bool {
        matches!(self.class, NodeClass::Source | NodeClass::Duplex)
    }

    /// The direction of an application's stream; `None` for devices.
    pub fn stream_direction(&self) -> Option<Direction> {
        match self.class {
            NodeClass::PlaybackStream => Some(Direction::Playback),
            NodeClass::RecordingStream => Some(Direction::Recording),
            _ => None,
        }
    }

    /// The best name to show for it: the application of a stream, the description of a device.
    pub fn label(&self) -> &str {
        let candidates = if self.stream_direction().is_some() {
            [&self.app.name, &self.app.binary, &self.description]
        } else {
            [&self.description, &self.name, &self.name]
        };
        let named = candidates.into_iter().find(|name| !name.is_empty());
        named.unwrap_or(&self.name)
    }
}

/// Which way audio goes through a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PortDirection {
    /// Audio enters the node.
    Input,
    /// Audio leaves the node.
    Output,
}

/// One channel going in or out of a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Port {
    /// Its id.
    pub id: PortId,
    /// The node it belongs to.
    pub node: NodeId,
    /// Its number among the ports of the same direction.
    pub index: u32,
    /// Its name: "output_FL".
    pub name: String,
    /// Which way audio goes.
    pub direction: PortDirection,
    /// The channel: "FL", "FR", "MONO", "AUX0".
    pub channel: String,
    /// An output of a sink, with what it plays.
    pub is_monitor: bool,
    /// Carries audio (rather than MIDI or video).
    pub is_audio: bool,
}

/// A connection between two ports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    /// Its id.
    pub id: u64,
    /// Where the audio comes from.
    pub output_node: NodeId,
    /// The port there.
    pub output_port: PortId,
    /// Where the audio goes.
    pub input_node: NodeId,
    /// The port there.
    pub input_port: PortId,
}

/// The default devices, by [`Node::name`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Defaults {
    /// Where applications play.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sink: Option<String>,
    /// Where applications record from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Defaults {
    /// The default for one direction.
    pub fn get(&self, direction: Direction) -> Option<&str> {
        match direction {
            Direction::Playback => self.sink.as_deref(),
            Direction::Recording => self.source.as_deref(),
        }
    }

    /// Changes the default for one direction.
    pub fn set(&mut self, direction: Direction, name: Option<String>) {
        match direction {
            Direction::Playback => self.sink = name,
            Direction::Recording => self.source = name,
        }
    }
}

/// A snapshot of the audio graph.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Graph {
    /// Devices, streams and the rest.
    pub nodes: BTreeMap<NodeId, Node>,
    /// Their channels. Empty on systems that do not expose them.
    pub ports: BTreeMap<PortId, Port>,
    /// The connections. Empty on systems that do not expose them.
    pub links: Vec<Link>,
    /// The default devices in effect.
    pub defaults: Defaults,
    /// The default devices the user chose. `None` means that the system picks one.
    pub configured_defaults: Defaults,
    /// Whether something acts on requests to move streams and to change defaults. On Linux this is
    /// the session manager (WirePlumber), which may start after the audio server.
    pub has_session_manager: bool,
}

impl Graph {
    /// A node by id.
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    /// A node by serial, which is never reused.
    pub fn node_by_serial(&self, serial: u64) -> Option<&Node> {
        self.nodes.values().find(|n| n.serial == serial)
    }

    /// A node by its internal name.
    pub fn node_by_name(&self, name: &str) -> Option<&Node> {
        self.nodes.values().find(|n| n.name == name)
    }

    /// The devices of a direction: sinks or sources.
    pub fn devices(&self, direction: Direction) -> impl Iterator<Item = &Node> {
        self.nodes.values().filter(move |n| match direction {
            Direction::Playback => n.is_sink(),
            Direction::Recording => n.is_source(),
        })
    }

    /// The device of a direction with this name, or else with this description.
    ///
    /// Without an exact match, a description is also found regardless of case and without what
    /// follows in parentheses, if only one device fits: "cable input" means "CABLE Input (VB-Audio
    /// Virtual Cable)".
    pub fn device(&self, direction: Direction, name: &str) -> Option<&Node> {
        let exact = self.devices(direction).find(|n| n.name == name);
        exact
            .or_else(|| self.devices(direction).find(|n| n.description == name))
            .or_else(|| {
                let name = name.trim().to_lowercase();
                let mut similar = self.devices(direction).filter(|n| {
                    let description = n.description.to_lowercase();
                    let short = description.split(" (").next().unwrap_or("").trim();
                    !name.is_empty() && (description == name || short == name)
                });
                similar.next().filter(|_| similar.next().is_none())
            })
    }

    /// The default device of a direction.
    pub fn default_device(&self, direction: Direction) -> Option<&Node> {
        let name = self.defaults.get(direction)?;
        self.devices(direction).find(|n| n.name == name)
    }

    /// The streams of applications.
    pub fn streams(&self, direction: Direction) -> impl Iterator<Item = &Node> {
        self.nodes
            .values()
            .filter(move |n| n.stream_direction() == Some(direction))
    }

    /// The ports of a node, in channel order.
    pub fn ports_of(&self, node: NodeId, direction: PortDirection) -> Vec<&Port> {
        let of_node = |p: &&Port| p.node == node && p.direction == direction;
        let mut ports: Vec<_> = self.ports.values().filter(of_node).collect();
        ports.sort_by_key(|p| (p.index, p.id));
        ports
    }

    /// The links from one node to another.
    pub fn links_between(&self, output: NodeId, input: NodeId) -> impl Iterator<Item = &Link> {
        self.links
            .iter()
            .filter(move |l| l.output_node == output && l.input_node == input)
    }

    /// The devices a stream is connected to.
    pub fn devices_of(&self, stream: NodeId) -> BTreeSet<NodeId> {
        let Some(node) = self.node(stream) else {
            return BTreeSet::new();
        };
        let linked = self.links.iter().filter_map(|l| {
            (l.output_node == stream)
                .then_some(l.input_node)
                .or((l.input_node == stream).then_some(l.output_node))
        });
        linked.chain(node.attached_to).collect()
    }

    /// Whether every channel pair that [`pair_ports`] suggests for two nodes is linked.
    pub fn is_linked(&self, output: NodeId, input: NodeId) -> bool {
        let pairs = pair_ports(self, output, input);
        let has = |(o, i): &(PortId, PortId)| {
            self.links_between(output, input)
                .any(|l| l.output_port == *o && l.input_port == *i)
        };
        !pairs.is_empty() && pairs.iter().all(has)
    }

    /// Whether what a node gives is heard in another one, however many links and filters are
    /// between them.
    pub fn is_heard_in(&self, from: NodeId, to: NodeId) -> bool {
        self.is_heard_without(from, to, |_| false)
    }

    /// The same without the nodes that `is_left_out`.
    pub(crate) fn is_heard_without(
        &self,
        from: NodeId,
        to: NodeId,
        is_left_out: impl Fn(&Node) -> bool,
    ) -> bool {
        let mut seen = BTreeSet::from([from]);
        let mut open = vec![from];
        while let Some(node) = open.pop() {
            let linked = self.links.iter().filter(|link| link.output_node == node);
            let mut next: Vec<NodeId> = linked.map(|link| link.input_node).collect();
            let group = |id| self.node(id).and_then(|n| n.link_group.as_ref());
            if let Some(group) = group(node) {
                let members = self.nodes.values();
                let members = members.filter(|n| n.link_group.as_ref() == Some(group));
                next.extend(members.map(|n| n.id));
            }
            next.retain(|id| !self.node(*id).is_some_and(&is_left_out));
            if next.contains(&to) {
                return true;
            }
            open.extend(next.into_iter().filter(|id| seen.insert(*id)));
        }
        false
    }

    /// Whether a device gives what a program makes, such as a noise filter, which may record any
    /// microphone for it. Programs that only play into it do not count.
    pub fn is_made(&self, device: NodeId) -> bool {
        let own = Some(std::process::id());
        let records = |node: &&Node| {
            let is_device = node.is_sink() || node.is_source();
            !is_device
                && node.app.process_id != own
                && (node.link_group.is_some()
                    || self.links.iter().any(|link| link.input_node == node.id))
        };
        let mut programs = self.nodes.values().filter(records);
        programs.any(|node| self.is_heard_in(node.id, device))
    }

    /// What is different in `newer`.
    pub fn diff(&self, newer: &Graph) -> GraphChange {
        // An id that now means another object counts as removed and added.
        let same = |a: &Node, b: &Node| a.serial == b.serial;
        let mut change = GraphChange::default();
        for (id, node) in &newer.nodes {
            match self.nodes.get(id) {
                Some(old) if !same(old, node) => {
                    change.removed.push(*id);
                    change.added.push(*id);
                }
                Some(old) if old != node => change.changed.push(*id),
                Some(_) => {}
                None => change.added.push(*id),
            }
        }
        let gone = self.nodes.keys().filter(|id| !newer.nodes.contains_key(id));
        change.removed.extend(gone);
        change.links = self.links != newer.links || self.ports != newer.ports;
        change.defaults = self.defaults != newer.defaults
            || self.configured_defaults != newer.configured_defaults
            || self.has_session_manager != newer.has_session_manager;
        change
    }
}

/// What changed between two graphs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct GraphChange {
    /// New nodes.
    pub added: Vec<NodeId>,
    /// Nodes that are gone.
    pub removed: Vec<NodeId>,
    /// Nodes with other properties, such as the volume.
    pub changed: Vec<NodeId>,
    /// Ports or links are different.
    pub links: bool,
    /// The default devices are different, or the session manager came or went.
    pub defaults: bool,
}

impl GraphChange {
    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Which ports to link so that `output` is heard at `input`.
///
/// Channels go to the same channel (FL to FL, FR to FR). A mono side is linked to every channel of
/// the other. Without any channel in common (AUX or unnamed channels), ports are paired in order. A
/// sink as `output` contributes its monitor.
pub fn pair_ports(graph: &Graph, output: NodeId, input: NodeId) -> Vec<(PortId, PortId)> {
    let audio = |node, direction| {
        let mut ports = graph.ports_of(node, direction);
        ports.retain(|p| p.is_audio);
        ports
    };
    let mut outputs = audio(output, PortDirection::Output);
    let inputs = audio(input, PortDirection::Input);
    // A duplex device has captures and monitors; prefer what it records.
    if outputs.iter().any(|p| !p.is_monitor) {
        outputs.retain(|p| !p.is_monitor);
    }
    let is_mono = |ports: &[&Port]| ports.len() == 1;
    if is_mono(&outputs) || is_mono(&inputs) {
        return outputs
            .iter()
            .flat_map(|o| inputs.iter().map(|i| (o.id, i.id)))
            .collect();
    }
    let by_channel: Vec<_> = outputs
        .iter()
        .filter(|o| !o.channel.is_empty())
        .filter_map(|o| {
            let same = |i: &&&Port| i.channel.eq_ignore_ascii_case(&o.channel);
            Some((o.id, inputs.iter().find(same)?.id))
        })
        .collect();
    if !by_channel.is_empty() {
        return by_channel;
    }
    let in_order = outputs.iter().zip(&inputs);
    in_order.map(|(o, i)| (o.id, i.id)).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Adds a node with one port per channel in each given direction.
    pub(crate) fn add_node(
        graph: &mut Graph,
        id: u64,
        name: &str,
        class: NodeClass,
        channels: &[&str],
    ) -> NodeId {
        let node_id = NodeId(id);
        let directions: &[(PortDirection, bool)] = match class {
            NodeClass::Sink => &[(PortDirection::Input, false), (PortDirection::Output, true)],
            NodeClass::Source | NodeClass::PlaybackStream => &[(PortDirection::Output, false)],
            _ => &[(PortDirection::Input, false)],
        };
        let mut node = Node::new(node_id, class);
        node.name = name.to_owned();
        node.description = name.to_owned();
        if node.stream_direction().is_some() {
            node.app.name = name.to_owned();
            node.app.binary = name.to_lowercase();
        }
        graph.nodes.insert(node_id, node);
        for (d, (direction, is_monitor)) in directions.iter().enumerate() {
            for (index, channel) in channels.iter().enumerate() {
                let port_id = PortId(id * 100 + d as u64 * 10 + index as u64);
                let port = Port {
                    id: port_id,
                    node: node_id,
                    index: index as u32,
                    name: format!("port_{channel}"),
                    direction: *direction,
                    channel: (*channel).to_owned(),
                    is_monitor: *is_monitor,
                    is_audio: true,
                };
                graph.ports.insert(port_id, port);
            }
        }
        node_id
    }

    /// Links two nodes the way the backend would.
    pub(crate) fn link(graph: &mut Graph, output: NodeId, input: NodeId) {
        for (output_port, input_port) in pair_ports(graph, output, input) {
            graph.links.push(Link {
                id: output_port.0 * 10_000 + input_port.0,
                output_node: output,
                output_port,
                input_node: input,
                input_port,
            });
        }
    }

    #[test]
    fn channels_pair_by_name() {
        let mut g = Graph::default();
        let app = add_node(&mut g, 1, "a", NodeClass::PlaybackStream, &["FR", "FL"]);
        let sink = add_node(&mut g, 2, "b", NodeClass::Sink, &["FL", "FR", "LFE"]);
        assert_eq!(
            pair_ports(&g, app, sink),
            [(PortId(100), PortId(201)), (PortId(101), PortId(200))]
        );
        assert!(!g.is_linked(app, sink));
        link(&mut g, app, sink);
        assert!(g.is_linked(app, sink));
        assert_eq!(g.devices_of(app), BTreeSet::from([sink]));
    }

    #[test]
    fn mono_goes_everywhere_and_unknown_channels_go_in_order() {
        let mut g = Graph::default();
        let mic = add_node(&mut g, 1, "mic", NodeClass::Source, &["MONO"]);
        let app = add_node(&mut g, 2, "app", NodeClass::RecordingStream, &["FL", "FR"]);
        let aux = add_node(&mut g, 3, "aux", NodeClass::Source, &["AUX0", "AUX1"]);
        assert_eq!(pair_ports(&g, mic, app).len(), 2);
        assert_eq!(
            pair_ports(&g, aux, app),
            [(PortId(300), PortId(200)), (PortId(301), PortId(201))]
        );
        assert!(pair_ports(&g, app, mic).is_empty(), "wrong way round");
    }

    #[test]
    fn a_sink_is_heard_through_its_monitor() {
        let mut g = Graph::default();
        let sink = add_node(&mut g, 1, "a", NodeClass::Sink, &["FL", "FR"]);
        let other = add_node(&mut g, 2, "b", NodeClass::Sink, &["FL", "FR"]);
        let pairs = pair_ports(&g, sink, other);
        assert_eq!(pairs.len(), 2);
        assert!(pairs.iter().all(|(o, _)| g.ports[o].is_monitor));
    }

    #[test]
    fn diff_tells_what_changed_and_notices_reused_ids() {
        let mut old = Graph::default();
        add_node(&mut old, 1, "a", NodeClass::Sink, &["FL"]);
        add_node(&mut old, 2, "b", NodeClass::Sink, &[]);
        add_node(&mut old, 3, "c", NodeClass::Sink, &[]);
        assert!(old.diff(&old.clone()).is_empty());
        let mut new = old.clone();
        new.nodes.remove(&NodeId(1));
        new.nodes.get_mut(&NodeId(2)).unwrap().serial = 99;
        new.nodes.get_mut(&NodeId(3)).unwrap().description = "d".into();
        let change = old.diff(&new);
        assert_eq!(change.removed, [NodeId(2), NodeId(1)]);
        assert_eq!(change.added, [NodeId(2)]);
        assert_eq!(change.changed, [NodeId(3)]);
        assert!(!change.links && !change.defaults);
    }

    #[test]
    fn a_sandbox_counts_as_one_process() {
        let app = |process_id, app_id: Option<&str>| AppInfo {
            process_id,
            app_id: app_id.map(str::to_owned),
            ..AppInfo::default()
        };
        let spotify = app(None, Some("com.spotify.Client"));
        assert!(spotify.is_same_process(&spotify));
        assert!(spotify.is_same_process(&app(Some(5), Some("com.spotify.Client"))));
        assert!(!spotify.is_same_process(&app(None, Some("com.discordapp.Discord"))));
        // Nothing is known about either.
        assert!(!app(None, None).is_same_process(&app(None, None)));
        // Two programs that use the same library for their sounds.
        let library = Some("org.freedesktop.libcanberra");
        assert!(!app(Some(5), library).is_same_process(&app(Some(6), library)));
        assert!(app(Some(5), None).is_same_process(&app(Some(5), library)));
    }

    #[test]
    fn a_device_is_found_by_the_name_people_read() {
        let mut g = Graph::default();
        let input = "CABLE Input (VB-Audio Virtual Cable)";
        let cable = add_node(&mut g, 1, input, NodeClass::Sink, &[]);
        let name = "CABLE In 16ch (VB-Audio Virtual Cable)";
        add_node(&mut g, 2, name, NodeClass::Sink, &[]);
        let name = "CABLE Output (VB-Audio Virtual Cable)";
        let output = add_node(&mut g, 3, name, NodeClass::Source, &[]);
        for (id, name) in [(4, "Speakers (Realtek)"), (5, "Speakers (USB)")] {
            add_node(&mut g, id, name, NodeClass::Sink, &[]);
        }
        let find = |direction, name| g.device(direction, name).map(|n| n.id);
        for name in [input, "CABLE Input", " cable input "] {
            assert_eq!(find(Direction::Playback, name), Some(cable), "{name}");
        }
        assert_eq!(find(Direction::Recording, "CABLE Output"), Some(output));
        assert_eq!(find(Direction::Recording, "CABLE Input"), None);
        assert_eq!(find(Direction::Playback, "Speakers"), None, "ambiguous");
        assert!(find(Direction::Playback, "Speakers (USB)").is_some());
        assert_eq!(find(Direction::Playback, ""), None);
    }

    #[test]
    fn levels_are_cubic() {
        assert!((level_to_linear(1.5) - 3.375).abs() < 1e-6);
        assert!((linear_to_level(0.125) - 0.5).abs() < 1e-6);
        assert_eq!(level_to_linear(-1.0), 0.0);
    }
}
