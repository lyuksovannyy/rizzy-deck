//! Reads the JSON of `pw-dump` and `pw-dump --monitor`.

use crate::config::is_route_name;
use crate::graph::{
    AppInfo, Defaults, Graph, Link, Node, NodeClass, NodeId, NodeState, Port, PortDirection,
    PortId, Volume, linear_to_level,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The property with the [`OwnerTag`](crate::OwnerTag) on devices of ours.
pub(super) const OWNER_KEY: &str = "rizzy-deck.owner";

/// The objects of the server that matter for a [`Graph`].
///
/// `pw-dump --monitor` prints an array of every object first, and then one with the changed objects
/// each time something happens; a removed object comes with `"info": null`.
#[derive(Debug, Default)]
pub(super) struct Objects {
    clients: BTreeMap<u64, Props>,
    nodes: BTreeMap<u64, RawNode>,
    ports: BTreeMap<u64, Port>,
    links: BTreeMap<u64, Link>,
    metadata: Option<u64>,
    /// By subject and key.
    values: BTreeMap<(u64, String), Value>,
}

#[derive(Debug)]
struct RawNode {
    props: Props,
    state: NodeState,
    volume: Option<Volume>,
}

/// What a batch of objects changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Applied {
    /// The graph may be different now.
    pub graph: bool,
    /// Metadata changed. The monitor reports new values but not which ones were deleted, so it
    /// has to be asked for in full.
    pub metadata: bool,
}

#[derive(Debug, Default)]
struct Props(Map<String, Value>);

impl Props {
    fn of(value: &Value) -> Self {
        Self(value.as_object().cloned().unwrap_or_default())
    }

    /// A property as text. The dump turns property strings that look like numbers into numbers.
    fn text(&self, key: &str) -> Option<String> {
        value_text(self.0.get(key)?).filter(|t| !t.is_empty())
    }

    fn number(&self, key: &str) -> Option<u64> {
        value_number(self.0.get(key)?)
    }

    /// Of a client in a sandbox: what the server says about it, not the client itself. An id that is
    /// empty is one of an application outside that came through the desktop portal.
    fn sandboxed_app(&self) -> Option<String> {
        let keys = ["pipewire.access.portal.app_id", "pipewire.sec.app-id"];
        keys.iter().find_map(|key| self.text(key))
    }

    fn is_sandboxed(&self) -> bool {
        self.sandboxed_app().is_some()
            || self.flag("pipewire.sec.flatpak")
            || self.text("pipewire.client.access").as_deref() == Some("flatpak")
    }

    fn flag(&self, key: &str) -> bool {
        match self.0.get(key) {
            Some(Value::Bool(flag)) => *flag,
            Some(Value::String(text)) => text == "true" || text == "1",
            Some(other) => value_number(other) == Some(1),
            None => false,
        }
    }
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn value_number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

impl Objects {
    /// Reads a complete dump.
    pub fn parse(json: &[u8]) -> serde_json::Result<Self> {
        let mut objects = Self::default();
        // The dump may come in several arrays when something changes meanwhile.
        for batch in serde_json::Deserializer::from_slice(json).into_iter::<Vec<Value>>() {
            objects.apply(&batch?);
        }
        Ok(objects)
    }

    /// Takes in a batch of new, changed and removed objects.
    pub fn apply(&mut self, batch: &[Value]) -> Applied {
        let mut applied = Applied::default();
        for object in batch {
            let Some(id) = object.get("id").and_then(Value::as_u64) else {
                continue;
            };
            let info = object.get("info");
            if info.is_some_and(Value::is_null) {
                applied.graph |= self.remove(id);
                continue;
            }
            let info = info.unwrap_or(&Value::Null);
            let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
            match kind.rsplit(':').next().unwrap_or("") {
                "Client" => {
                    self.clients.insert(id, Props::of(&info["props"]));
                    // Only interesting if a stream takes its name from it.
                    let used = |n: &RawNode| n.props.number("client.id") == Some(id);
                    applied.graph |= self.nodes.values().any(used);
                }
                "Node" => {
                    self.nodes.insert(id, raw_node(info));
                    applied.graph = true;
                }
                "Port" => {
                    if let Some(port) = port(id, info) {
                        self.ports.insert(id, port);
                        applied.graph = true;
                    }
                }
                "Link" => {
                    if let Some(link) = link(id, info) {
                        self.links.insert(id, link);
                        applied.graph = true;
                    }
                }
                "Metadata" if object["props"]["metadata.name"] == "default" => {
                    self.metadata = Some(id);
                    self.merge_metadata(object);
                    applied.graph = true;
                    applied.metadata = true;
                }
                _ => {}
            }
        }
        applied
    }

    /// The id of the metadata object with the defaults and stream targets.
    pub fn metadata_id(&self) -> Option<u64> {
        self.metadata
    }

    /// Replaces the metadata with that of a complete dump.
    pub fn replace_metadata(&mut self, from: Self) {
        if from.metadata.is_some() {
            self.metadata = from.metadata;
            self.values = from.values;
        }
    }

    fn merge_metadata(&mut self, object: &Value) {
        let entries = object["metadata"].as_array().into_iter().flatten();
        for entry in entries {
            let subject = entry["subject"].as_u64();
            let (Some(subject), Some(key)) = (subject, entry["key"].as_str()) else {
                continue;
            };
            let key = (subject, key.to_owned());
            match &entry["value"] {
                Value::Null => self.values.remove(&key),
                value => self.values.insert(key, value.clone()),
            };
        }
    }

    fn remove(&mut self, id: u64) -> bool {
        self.clients.remove(&id);
        // The server forgets the metadata of an object with the object.
        self.values.retain(|(subject, _), _| *subject != id);
        if self.metadata == Some(id) {
            self.metadata = None;
            self.values.clear();
            return true;
        }
        let node = self.nodes.remove(&id).is_some();
        let port = self.ports.remove(&id).is_some();
        let link = self.links.remove(&id).is_some();
        node || port || link
    }

    /// The graph these objects form.
    pub fn graph(&self) -> Graph {
        let nodes: BTreeMap<_, _> = self
            .nodes
            .iter()
            .map(|(id, raw)| (NodeId(*id), self.node(*id, raw)))
            .collect();
        // A port or link can be announced before or removed after its node.
        let ports = self.ports.iter().map(|(id, p)| (PortId(*id), p.clone()));
        let ports: BTreeMap<_, _> = ports.filter(|(_, p)| nodes.contains_key(&p.node)).collect();
        let whole =
            |l: &&Link| ports.contains_key(&l.output_port) && ports.contains_key(&l.input_port);
        let links: Vec<_> = self.links.values().filter(whole).cloned().collect();
        let defaults = |prefix: &str| Defaults {
            sink: self.default_name(&format!("{prefix}.audio.sink")),
            source: self.default_name(&format!("{prefix}.audio.source")),
        };
        let mut graph = Graph {
            defaults: defaults("default"),
            configured_defaults: defaults("default.configured"),
            nodes,
            ports,
            links,
            has_session_manager: self.metadata.is_some(),
        };
        let from_sink = |l: &&Link| {
            let output = graph.nodes.get(&l.output_node);
            // The bus of a route stands for whatever the route sends.
            output.is_some_and(|n| n.class == NodeClass::Sink && !is_ours_for_route(n))
        };
        let on_monitor = graph.links.iter().filter(from_sink);
        let on_monitor: Vec<_> = on_monitor.map(|l| l.input_node).collect();
        for node in on_monitor {
            if let Some(node) = graph.nodes.get_mut(&node) {
                node.captures_monitor |= node.class == NodeClass::RecordingStream;
            }
        }
        graph
    }

    fn default_name(&self, key: &str) -> Option<String> {
        match self.values.get(&(0, key.to_owned()))? {
            // Some versions print the JSON as a string.
            Value::String(text) => {
                let value: Value = serde_json::from_str(text).ok()?;
                value["name"].as_str().map(str::to_owned)
            }
            value => value["name"].as_str().map(str::to_owned),
        }
    }

    fn node(&self, id: u64, raw: &RawNode) -> Node {
        let props = &raw.props;
        let media_class = props.text("media.class").unwrap_or_default();
        let mut node = Node::new(NodeId(id), node_class(media_class));
        node.serial = props.number("object.serial").unwrap_or(id);
        node.name = props
            .text("node.name")
            .or_else(|| props.text("object.path"))
            .unwrap_or_else(|| format!("node-{id}"));
        node.media_name = props.text("media.name").unwrap_or_default();
        node.state = raw.state;
        node.volume = raw.volume;
        node.owner = props.text(OWNER_KEY).and_then(|t| t.parse().ok());
        let is_device = node.is_sink() || node.is_source();
        node.is_virtual =
            is_device && (props.flag("node.virtual") || !props.0.contains_key("device.id"));
        node.link_group = props.text("node.link-group");
        node.is_filter = node.link_group.is_some();
        let priority = props.text("priority.session");
        node.priority = priority.and_then(|p| p.parse().ok()).unwrap_or(0);
        node.captures_monitor = props.flag("stream.capture.sink")
            || props.flag("stream.monitor")
            || props
                .text("target.object")
                .is_some_and(|t| t.ends_with(".monitor"));
        let target = self.values.get(&(id, "target.object".to_owned()));
        node.target = target.and_then(value_text);

        // Native clients often put their name and process only on the client object.
        let none = Props::default();
        let client = props.number("client.id");
        let client = client.and_then(|c| self.clients.get(&c)).unwrap_or(&none);
        let either = |key| props.text(key).or_else(|| client.text(key));
        let is_stream = node.stream_direction().is_some();
        if is_stream {
            // Until the client is known, nobody can tell whether it is in a sandbox. What says that it
            // belongs to this program is believed all the same: no rule may touch that for a moment, or
            // the mixer would play into one of its own channels.
            let is_known = props.number("client.id").is_none() || !client.0.is_empty();
            let own = u64::from(std::process::id());
            let process_id = process_id(props, client).filter(|pid| is_known || *pid == own);
            let app_id = client.sandboxed_app().or_else(|| either("application.id"));
            node.app = AppInfo {
                name: either("application.name").unwrap_or_default(),
                binary: either("application.process.binary").unwrap_or_default(),
                process_id: process_id.and_then(|pid| pid.try_into().ok()),
                icon: either("application.icon-name").or_else(|| app_id.clone()),
                app_id,
                program: None,
            };
            node.media_role = either("media.role").unwrap_or_default();
        }
        let app_name = Some(node.app.name.clone()).filter(|n| !n.is_empty());
        node.description = props
            .text("node.description")
            .or_else(|| props.text("node.nick"))
            .or(app_name)
            .unwrap_or_else(|| node.name.clone());
        node
    }
}

/// The process of a stream as this system counts them.
fn process_id(stream: &Props, client: &Props) -> Option<u64> {
    // The PulseAudio server connects on behalf of its clients, and the desktop portal hands its own
    // connection to an application. The server sees them and not the application then.
    let is_go_between = client.text("client.api").as_deref() == Some("pipewire-pulse")
        || client.text("pipewire.access").as_deref() == Some("portal");
    let peer = client.number("pipewire.sec.pid").filter(|_| !is_go_between);
    if client.is_sandboxed() {
        // The number that the application tells may be the one inside of its sandbox, which is that of
        // somebody else out here.
        return peer;
    }
    let key = "application.process.id";
    let told = stream.number(key).or_else(|| client.number(key));
    told.or(peer)
}

fn is_ours_for_route(node: &Node) -> bool {
    node.owner.is_some() && is_route_name(&node.name)
}

fn node_class(media_class: String) -> NodeClass {
    match media_class.as_str() {
        "Audio/Sink" | "Audio/Sink/Virtual" => NodeClass::Sink,
        "Audio/Source" | "Audio/Source/Virtual" => NodeClass::Source,
        "Audio/Duplex" => NodeClass::Duplex,
        "Stream/Output/Audio" => NodeClass::PlaybackStream,
        "Stream/Input/Audio" => NodeClass::RecordingStream,
        _ => NodeClass::Other(media_class),
    }
}

fn raw_node(info: &Value) -> RawNode {
    let state = match info["state"].as_str() {
        Some("running") => NodeState::Running,
        Some("idle") => NodeState::Idle,
        Some("suspended") => NodeState::Suspended,
        Some("error") => NodeState::Error,
        _ => NodeState::Unknown,
    };
    let params = info["params"]["Props"].as_array().into_iter().flatten();
    let volume = params.into_iter().find_map(|param| {
        let volumes = param["channelVolumes"].as_array()?;
        let gains = volumes.iter().filter_map(Value::as_f64);
        let loudest = gains.fold(None, |max: Option<f64>, v| {
            Some(max.map_or(v, |m| m.max(v)))
        });
        Some(Volume {
            level: linear_to_level(loudest? as f32),
            muted: param["mute"].as_bool().unwrap_or(false),
        })
    });
    RawNode {
        props: Props::of(&info["props"]),
        state,
        volume,
    }
}

fn port(id: u64, info: &Value) -> Option<Port> {
    let props = Props::of(&info["props"]);
    let direction = match info["direction"].as_str() {
        Some(direction) => direction.to_owned(),
        None => props.text("port.direction")?,
    };
    let direction = match direction.as_str() {
        "input" | "in" => PortDirection::Input,
        "output" | "out" => PortDirection::Output,
        _ => return None,
    };
    let name = props.text("port.name").unwrap_or_default();
    let channel = props.text("audio.channel").or_else(|| {
        // "playback_FL": good enough for a server that does not tell.
        let (_, channel) = name.rsplit_once('_')?;
        Some(channel.to_owned())
    });
    let format = props.text("format.dsp").unwrap_or_default();
    Some(Port {
        id: PortId(id),
        node: NodeId(props.number("node.id")?),
        index: props.number("port.id").unwrap_or(0) as u32,
        direction,
        channel: channel.unwrap_or_default(),
        is_monitor: props.flag("port.monitor"),
        is_audio: format.contains("audio"),
        name,
    })
}

fn link(id: u64, info: &Value) -> Option<Link> {
    let props = Props::of(&info["props"]);
    let end = |key: &str, prop| value_number(&info[key]).or_else(|| props.number(prop));
    Some(Link {
        id,
        output_node: NodeId(end("output-node-id", "link.output.node")?),
        output_port: PortId(end("output-port-id", "link.output.port")?),
        input_node: NodeId(end("input-node-id", "link.input.node")?),
        input_port: PortId(end("input-port-id", "link.input.port")?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Direction;

    /// A desktop with a USB microphone, Discord (a native PipeWire client) and a recorder that
    /// uses PulseAudio. Captured on PipeWire 1.6.12, with serial numbers and user names replaced.
    const DESKTOP: &[u8] = include_bytes!("../../tests/fixtures/desktop.json");
    /// `pw-dump --monitor` while a stream appears, is moved, gets a volume and ends.
    const MONITOR: &[u8] = include_bytes!("../../tests/fixtures/monitor.json");

    const WAVE_SINK: &str = "alsa_output.usb-Elgato_Elgato_Wave_3_MK.2_SERIAL0000-00.analog-stereo";
    const WAVE_SOURCE: &str =
        "alsa_input.usb-Elgato_Elgato_Wave_3_MK.2_SERIAL0000-00.analog-stereo";

    #[test]
    fn a_real_desktop() {
        let graph = Objects::parse(DESKTOP).unwrap().graph();
        assert_eq!(graph.defaults.sink.as_deref(), Some(WAVE_SINK));
        assert_eq!(graph.defaults.source.as_deref(), Some(WAVE_SOURCE));
        assert_eq!(graph.configured_defaults.sink.as_deref(), Some(WAVE_SINK));
        assert_eq!(graph.configured_defaults.source, None);
        assert_eq!(graph.devices(Direction::Playback).count(), 2);
        let sink = graph.default_device(Direction::Playback).unwrap();
        assert_eq!(sink.description, "Elgato Wave 3 MK.2 Analog Stereo");
        assert_eq!((sink.id, sink.serial), (NodeId(45), 67));
        assert_eq!(sink.state, NodeState::Running);
        assert!(!sink.is_virtual);
        let level = sink.volume.unwrap();
        assert!((level.level - 1.0).abs() < 1e-3 && !level.muted);

        let playing: Vec<_> = graph.streams(Direction::Playback).collect();
        assert_eq!(playing.len(), 1);
        assert_eq!(playing[0].app.name, "Discord");
        assert_eq!(playing[0].app.binary, "discord-phoenix", "from its client");
        assert_eq!(playing[0].app.process_id, Some(1751));
        assert_eq!(playing[0].target, None);
        assert!(graph.is_linked(playing[0].id, sink.id));

        let mut recording: Vec<_> = graph.streams(Direction::Recording).collect();
        recording.sort_by_key(|n| n.serial);
        let names: Vec<_> = recording.iter().map(|n| n.label()).collect();
        assert_eq!(names, ["Discord Call Recorder", "Discord"]);
        let source = graph.default_device(Direction::Recording).unwrap();
        for stream in recording {
            assert!(!stream.captures_monitor);
            assert!(graph.devices_of(stream.id).contains(&source.id));
        }
    }

    #[test]
    fn filters_and_priorities_are_known() {
        let node = |id: u64, class: &str, group: &str, priority: &str| {
            format!(
                r#"{{"id": {id}, "type": "PipeWire:Interface:Node", "info": {{"props": {{
                    "media.class": "{class}", "node.link-group": "{group}",
                    "priority.session": {priority} }}}}}}"#
            )
        };
        let link = r#"{"id": 9, "type": "PipeWire:Interface:Link", "info": {
            "output-node-id": 1, "output-port-id": 11, "input-node-id": 2, "input-port-id": 12}}"#;
        let port = |id: u64, node: u64, direction: &str| {
            format!(
                r#"{{"id": {id}, "type": "PipeWire:Interface:Port", "info": {{
                    "direction": "{direction}", "props": {{"node.id": {node}}}}}}}"#
            )
        };
        let objects = [
            node(1, "Audio/Source", "", "2009"),
            node(2, "Stream/Input/Audio", "denoise-1", "\"7\""),
            node(3, "Audio/Source", "denoise-1", "0"),
            port(11, 1, "output"),
            port(12, 2, "input"),
            link.to_owned(),
        ];
        let json = format!("[{}]", objects.join(","));
        let graph = Objects::parse(json.as_bytes()).unwrap().graph();
        let node = |id| graph.node(NodeId(id)).unwrap();
        assert_eq!((node(1).priority, node(2).priority), (2009, 7));
        assert!(node(2).is_filter && !node(1).is_filter);
        // Through the filter, and not the other way.
        assert!(graph.is_heard_in(NodeId(1), NodeId(3)));
        assert!(!graph.is_heard_in(NodeId(3), NodeId(1)));
    }

    /// The application of a stream whose client has these properties.
    fn app(client: Value, stream: Value) -> AppInfo {
        let mut stream = stream;
        stream["client.id"] = 5.into();
        stream["media.class"] = "Stream/Output/Audio".into();
        let object = |id: u64, kind: &str, props: Value| {
            serde_json::json!({
                "id": id, "type": format!("PipeWire:Interface:{kind}"), "info": { "props": props },
            })
        };
        let mut objects = Objects::default();
        objects.apply(&[object(5, "Client", client), object(6, "Node", stream)]);
        objects.graph().nodes[&NodeId(6)].app.clone()
    }

    /// The keys are those of PipeWire 1.6; no real Flatpak was captured.
    #[test]
    fn a_process_in_a_sandbox_is_never_taken_for_one_outside() {
        use serde_json::json;
        let spotify = "com.spotify.Client";
        let told = json!({ "application.name": "Spotify", "application.process.id": 2 });
        // Through the PulseAudio server, whose process the peer is.
        let through_pulse = json!({
            "client.api": "pipewire-pulse", "pipewire.sec.pid": 1848,
            "pipewire.access.portal.app_id": spotify, "application.process.id": 2,
        });
        let found = app(through_pulse, told.clone());
        assert_eq!(found.process_id, None);
        assert_eq!(found.app_id.as_deref(), Some(spotify));
        assert_eq!(found.icon.as_deref(), Some(spotify));
        // A native client has a connection of its own.
        let native = json!({
            "pipewire.sec.pid": 4711, "pipewire.sec.flatpak": true,
            "pipewire.access.portal.app_id": spotify, "application.process.id": 2,
        });
        let found = app(native, told.clone());
        assert_eq!(found.process_id, Some(4711));
        assert_eq!(found.app_id.as_deref(), Some(spotify));
        // Without the id it is still in there.
        let nameless =
            json!({ "client.api": "pipewire-pulse", "pipewire.client.access": "flatpak" });
        assert_eq!(app(nameless, told.clone()).process_id, None);
        // One that the portal has connected.
        let handed = json!({
            "pipewire.sec.pid": 1833, "pipewire.access": "portal",
            "pipewire.sec.app-id": spotify,
        });
        assert_eq!(app(handed, told).process_id, None);
    }

    #[test]
    fn a_stream_has_no_process_before_its_client_is_known() {
        let batch = |json: &str| serde_json::from_str::<Vec<Value>>(json).unwrap();
        let mut objects = Objects::default();
        objects.apply(&batch(
            r#"[{"id": 6, "type": "PipeWire:Interface:Node", "info": {"props": {
                "media.class": "Stream/Output/Audio", "client.id": 5,
                "application.process.id": 2}}}]"#,
        ));
        let process = |objects: &Objects| objects.graph().nodes[&NodeId(6)].app.process_id;
        assert_eq!(process(&objects), None);
        let applied = objects.apply(&batch(
            r#"[{"id": 5, "type": "PipeWire:Interface:Client", "info": {"props": {
                "pipewire.sec.pid": 4711, "pipewire.sec.flatpak": true}}}]"#,
        ));
        assert!(applied.graph);
        assert_eq!(process(&objects), Some(4711));
    }

    #[test]
    fn a_stream_of_the_deck_is_left_alone_before_its_client_is_known() {
        use crate::rules::{ActiveRule, DeviceRef, RoutingRule, RuleOwner, decide};
        use serde_json::json;
        let own = std::process::id();
        let everything = RoutingRule::playback("*", DeviceRef::Channel("game".into()));
        let rules = [everything.clone(), everything.copying()].map(|rule| ActiveRule {
            owner: Some(RuleOwner::User(0)),
            rule,
        });
        let planned = |process: u32| {
            let mut objects = Objects::default();
            objects.apply(&[json!({
                "id": 6, "type": "PipeWire:Interface:Node", "info": { "props": {
                    "media.class": "Stream/Output/Audio", "client.id": 5,
                    "application.process.id": process,
                }},
            })]);
            let graph = objects.graph();
            let decision = decide(&graph, &Default::default(), &rules, &[], own, |_, _| {
                Some(NodeId(9))
            });
            decision.planned.len()
        };
        assert_eq!(planned(own), 0);
        assert_eq!(planned(own + 1), 2, "any other is routed");
    }

    #[test]
    fn applications_outside_of_a_sandbox_tell_their_process() {
        use serde_json::json;
        // An application outside has an empty id at the portal.
        let client = json!({
            "client.api": "pipewire-pulse", "pipewire.sec.pid": 1848,
            "pipewire.access.portal.app_id": "", "application.id": "org.kde.elisa",
        });
        let found = app(client, json!({ "application.process.id": 5399 }));
        assert_eq!(found.process_id, Some(5399));
        assert_eq!(found.app_id.as_deref(), Some("org.kde.elisa"));
        let found = app(json!({ "pipewire.sec.pid": 77 }), json!({}));
        assert_eq!((found.process_id, found.app_id), (Some(77), None));
    }

    #[test]
    fn ports_know_their_channel() {
        let graph = Objects::parse(DESKTOP).unwrap().graph();
        let sink = graph.default_device(Direction::Playback).unwrap().id;
        let channels = |direction| -> Vec<_> {
            let ports = graph.ports_of(sink, direction);
            ports
                .iter()
                .map(|p| (p.channel.clone(), p.is_monitor, p.is_audio))
                .collect()
        };
        assert_eq!(
            channels(PortDirection::Input),
            [("FL".into(), false, true), ("FR".into(), false, true)]
        );
        assert_eq!(
            channels(PortDirection::Output),
            [("FL".into(), true, true), ("FR".into(), true, true)]
        );
        assert!(graph.ports.values().any(|p| !p.is_audio), "MIDI");
    }

    #[test]
    fn the_monitor_stream_can_be_followed() {
        let mut objects = Objects::default();
        let mut seen: Vec<String> = Vec::new();
        let mut boosted = false;
        let mut deltas = 0;
        for batch in serde_json::Deserializer::from_slice(MONITOR).into_iter::<Vec<Value>>() {
            let applied = objects.apply(&batch.unwrap());
            deltas += usize::from(applied.metadata);
            let graph = objects.graph();
            let Some(stream) = graph.streams(Direction::Playback).next() else {
                continue;
            };
            boosted |= stream
                .volume
                .is_some_and(|v| (v.level - 1.5).abs() < 1e-3 && v.muted);
            let devices = graph.devices_of(stream.id);
            let on = devices.iter().map(|d| graph.node(*d).unwrap().name.clone());
            let on = on.collect::<Vec<_>>().join("+");
            if !on.is_empty() && seen.last() != Some(&on) {
                seen.push(on);
            }
        }
        // Moved, moved back, then the default changed there and back.
        assert_eq!(seen, ["rd.game", "rd.b", "rd.game", "rd.b", "rd.game"]);
        assert!(boosted);
        assert!(deltas > 4, "each change of the metadata is reported");
        let graph = objects.graph();
        assert_eq!(graph.streams(Direction::Playback).count(), 0, "it ended");
        assert!(graph.links.is_empty());
        assert!(graph.node_by_name("rd.mic").is_none(), "it was destroyed");
    }

    #[test]
    fn deleted_metadata_needs_a_full_read() {
        let metadata = |entries: &str| {
            let json = format!(
                r#"[{{"id":9,"type":"PipeWire:Interface:Metadata",
                "props":{{"metadata.name":"default"}},"metadata":[{entries}]}}]"#
            );
            serde_json::from_str::<Vec<Value>>(&json).unwrap()
        };
        let entry = r#"{"subject":5,"key":"target.object","type":"Spa:Id","value":70}"#;
        let mut objects = Objects::default();
        assert!(objects.apply(&metadata(entry)).metadata);
        assert_eq!(objects.metadata_id(), Some(9));
        assert!(objects.graph().has_session_manager);
        // What the monitor prints for a deletion.
        assert!(objects.apply(&metadata("")).metadata);
        assert_eq!(objects.values.len(), 1);
        let mut fresh = Objects::default();
        fresh.apply(&metadata(""));
        objects.replace_metadata(fresh);
        assert!(objects.values.is_empty());
        // The metadata belongs to the session manager and goes away with it.
        let gone: Vec<Value> = serde_json::from_str(r#"[{"id":9,"info":null}]"#).unwrap();
        assert!(objects.apply(&gone).graph);
        assert!(!objects.graph().has_session_manager);
    }

    #[test]
    fn owners_and_odd_property_types() {
        let json = r#"[
            {"id": 7, "type": "PipeWire:Interface:Node", "info": {"props": {
                "media.class": "Audio/Sink", "node.name": 42, "object.serial": "77",
                "rizzy-deck.owner": "rizzy-deck:12:34"}}},
            {"id": 8, "type": "PipeWire:Interface:Node", "info": {}},
            {"id": 9, "type": "PipeWire:Interface:Port", "info": {"props": {}}},
            {"type": "PipeWire:Interface:Node"}, 5
        ]"#;
        let graph = Objects::parse(json.as_bytes()).unwrap().graph();
        let node = &graph.nodes[&NodeId(7)];
        assert_eq!((node.name.as_str(), node.serial), ("42", 77));
        assert_eq!(node.owner.as_ref().unwrap().process_id, 12);
        assert!(node.is_virtual);
        assert!(graph.ports.is_empty());
        assert!(Objects::parse(b"[{").is_err());
    }
}
