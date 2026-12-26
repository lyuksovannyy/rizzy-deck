//! PipeWire, the main target. Run and tested on PipeWire 1.6 with WirePlumber 0.5.
//!
//! # How it works
//!
//! The graph comes from `pw-dump --monitor`, which prints every change as it happens. Changes are
//! made with the other tools of PipeWire: `pw-cli` creates and destroys nodes, `pw-link` links
//! ports, `pw-metadata` moves streams and sets the defaults (it is what `pactl move-sink-input` and
//! `pactl set-default-sink` do underneath), and WirePlumber's `wpctl` sets volumes, because for
//! hardware it has to change the mixer of the sound card rather than the node. The tools keep a C
//! library and its headers out of the build, and take 5 to 10 ms per call.
//!
//! # Why `pw-cli create-node`
//!
//! A virtual device is an `adapter` node around `support.null-audio-sink` with `object.linger`,
//! created in the PipeWire daemon itself.
//!
//! - `pactl load-module` (beamie's way) creates the same node, but in the PulseAudio server, which
//!   takes the devices along when it restarts and is not installed everywhere. The microphone needs
//!   a `module-remap-source` on top: a second pair of streams, with a buffer of its own latency.
//! - `pw-loopback` is a process per device, with that same latency.
//! - A null sink can have the class `Audio/Source/Virtual`. That makes a real microphone, whose
//!   inputs are linked directly to the monitor of the feed sink, in the same processing cycle.
//! - Any property can be set, so a device carries its owner's tag. Because of `object.linger` it
//!   outlives a crash of the deck, and applications keep their device until the next start, which
//!   finds and replaces it.
//!
//! # Why a sink is empty before it goes
//!
//! WirePlumber takes a sink that is removed for a headset that was unplugged, and asks every media
//! player with a link to it to pause (`linking.pause-playback`, on by default), also if that link was
//! only a copy and the player is heard elsewhere. It goes by the links it knew of when the sink went,
//! and learns of a change a little later. So the streams leave first, and the sink a moment after.
//!
//! Devices get the lowest session priority, so that the session manager does not make one the
//! default by itself while there is hardware. They also ask it not to remember their volume: it
//! would bring back a channel muted in an earlier run, while the levels of the deck are its mixer's.

mod command;
mod dump;

use crate::backend::{GraphEvent, MoveOutcome, RoutingBackend, check_level};
use crate::device::{Capabilities, DeviceSpec, VirtualDevice};
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Link, Node, NodeId, PortId};
use crate::live::LiveGraph;
use crate::ownership::{OwnerTag, stale_devices};
use dump::{OWNER_KEY, Objects};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The highest level offered: 200 percent, 18 dB above the original.
const MAX_LEVEL: f32 = 2.0;
/// How long the session manager may take to follow a request. It is a matter of milliseconds, unless
/// the machine is busy with something else.
const APPLY_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a stream may take to leave a sink that is to be removed, before its link is cut.
const LEAVE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long nobody has played into a sink when it is removed. The session manager knows by then.
const QUIET: Duration = Duration::from_millis(400);
/// How often to cut links to a sink that somebody makes again.
const CUTS: usize = 3;
/// How long to wait before connecting to a server that went away.
const RECONNECT: Duration = Duration::from_millis(500);

/// The PipeWire backend.
pub struct PipeWire {
    owner: OwnerTag,
    shared: Arc<Shared>,
    monitor: Option<JoinHandle<()>>,
    has_wpctl: bool,
    has_pactl: bool,
}

#[derive(Default)]
struct Shared {
    live: LiveGraph,
    stop: AtomicBool,
    child: Mutex<Option<Child>>,
    /// When the last link into a node was removed, by the serial of the node.
    left: Mutex<HashMap<u64, Instant>>,
}

impl Shared {
    /// Takes over a new graph.
    fn set(&self, graph: Graph) {
        note_left(&self.live.get(), &graph, &mut self.left.lock());
        self.live.set(graph);
    }
}

/// Notes the nodes that something played into in the graph `before` and does not in the graph `now`.
fn note_left(before: &Graph, now: &Graph, left: &mut HashMap<u64, Instant>) {
    let links: HashSet<u64> = now.links.iter().map(|link| link.id).collect();
    for link in before.links.iter().filter(|l| !links.contains(&l.id)) {
        if let Some(node) = before.node(link.input_node) {
            left.insert(node.serial, Instant::now());
        }
    }
    left.retain(|_, at| at.elapsed() < QUIET);
}

/// The links into a sink, except for those of this program, which is no media player.
fn links_into(graph: &Graph, sink: NodeId) -> impl Iterator<Item = &Link> {
    let own = Some(std::process::id());
    graph.links.iter().filter(move |link| {
        let from = graph.node(link.output_node);
        link.input_node == sink && from.is_none_or(|node| node.app.process_id != own)
    })
}

impl PipeWire {
    /// Connects to the PipeWire of this session.
    pub fn open(namespace: &str) -> Result<Self> {
        for tool in ["pw-dump", "pw-cli", "pw-link", "pw-metadata"] {
            if command::find(tool).is_none() {
                return Err(RoutingError::unsupported(
                    "audio routing",
                    format!(
                        "the program {tool} is missing: install PipeWire's tools (the package is \
                         pipewire on Arch, pipewire-bin on Debian and Ubuntu, pipewire-utils on \
                         Fedora)"
                    ),
                ));
            }
        }
        let shared = Arc::new(Shared::default());
        // Fails early, and lets the first look at the graph see it whole.
        shared.set(read_objects(&[])?.graph());
        let monitor = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("pw-monitor".to_owned())
                .spawn(move || watch(&shared))
                .map_err(|e| RoutingError::Os {
                    call: "spawn",
                    message: e.to_string(),
                })?
        };
        Ok(Self {
            owner: OwnerTag::current(namespace),
            shared,
            monitor: Some(monitor),
            has_wpctl: command::find("wpctl").is_some(),
            has_pactl: command::find("pactl").is_some(),
        })
    }

    /// Waits until `find` finds something in the graph. Before giving up it asks the server, in case
    /// only the monitor is behind.
    fn wait_for<T>(&self, find: impl Fn(&Graph) -> Option<T>) -> Option<T> {
        let found = self.shared.live.wait_for(APPLY_TIMEOUT, &find);
        found.or_else(|| find(&self.snapshot().ok()?))
    }

    /// The node in the graph as last reported, or else in a new one.
    fn node(&self, id: NodeId) -> Result<Node> {
        if let Some(node) = self.graph().node(id) {
            return Ok(node.clone());
        }
        let graph = self.snapshot()?;
        let node = graph.node(id).cloned();
        node.ok_or_else(|| RoutingError::NotFound(format!("audio node {id}")))
    }

    /// Lets everybody leave a sink, so that nobody is paused when it goes.
    fn vacate(&self, sink: &Node) {
        // Those that were sent elsewhere are on their way.
        let stays = |g: &Graph, link: &Link| {
            let target = g.node(link.output_node).and_then(|n| n.target.as_ref());
            target.is_some_and(|t| *t == sink.name || t.parse() == Ok(sink.serial))
        };
        let live = &self.shared.live;
        live.wait_for(LEAVE_TIMEOUT, |g| {
            links_into(g, sink.id).all(|l| stays(g, l)).then_some(())
        });
        for _ in 0..CUTS {
            let graph = self.graph();
            for link in links_into(&graph, sink.id) {
                if let Err(error) = self.unlink_ports(link.output_port, link.input_port) {
                    log::warn!("cannot take a stream off {}: {error}", sink.label());
                }
            }
            loop {
                let left = self.shared.left.lock().get(&sink.serial).copied();
                let rest = left.and_then(|at| QUIET.checked_sub(at.elapsed()));
                match rest.filter(|rest| !rest.is_zero()) {
                    Some(rest) => std::thread::sleep(rest),
                    None => break,
                }
            }
            if links_into(&self.graph(), sink.id).next().is_none() {
                return;
            }
        }
        log::warn!("{} is removed while something plays into it", sink.label());
    }

    fn destroy(&self, node: &Node) -> Result<()> {
        if node.is_sink() {
            self.vacate(node);
        }
        let result = command::run("pw-cli", &["destroy", &node.id.to_string()]);
        match result {
            Err(RoutingError::Command { message, .. }) if message.contains("unknown global") => {}
            other => drop(other?),
        }
        let gone = |g: &Graph| g.node_by_serial(node.serial).is_none().then_some(());
        self.wait_for(gone).ok_or_else(|| {
            RoutingError::NotApplied(format!("the audio device {} did not go away", node.name))
        })
    }

    fn set_metadata(&self, subject: u64, key: &str, value: Option<(&str, &str)>) -> Result<()> {
        let subject = subject.to_string();
        let result = match value {
            Some((value, kind)) => command::run("pw-metadata", &["--", &subject, key, value, kind]),
            None => command::run("pw-metadata", &["-d", &subject, key]),
        };
        result.map(drop)
    }

    fn set_target(&self, stream: NodeId, target: Option<&str>) -> Result<()> {
        // "Spa:Id" is what the PulseAudio server and the session manager write as well.
        self.set_metadata(stream.0, "target.object", target.map(|t| (t, "Spa:Id")))
    }

    /// Runs `wpctl <verb> <id> <value>`, or the `pactl` command for the same.
    fn control(&self, node: &Node, verb: &str, wpctl: &str, pactl: &str) -> Result<()> {
        if self.has_wpctl {
            let id = node.id.to_string();
            return command::run("wpctl", &[verb, &id, wpctl]).map(drop);
        }
        if !self.has_pactl {
            return Err(RoutingError::unsupported(
                "changing volumes",
                "install WirePlumber (wpctl) or the PulseAudio tools (pactl)",
            ));
        }
        let kind = match node.stream_direction() {
            Some(Direction::Playback) => "sink-input",
            Some(Direction::Recording) => "source-output",
            None if node.is_sink() => "sink",
            None => "source",
        };
        let what = verb.trim_start_matches("set-");
        // pactl numbers objects by their serial.
        let serial = node.serial.to_string();
        command::run("pactl", &[&format!("set-{kind}-{what}"), &serial, pactl]).map(drop)
    }

    fn controllable(&self, id: NodeId) -> Result<Node> {
        let node = self.node(id)?;
        let has_volume = node.is_sink() || node.is_source() || node.stream_direction().is_some();
        if has_volume {
            Ok(node)
        } else {
            let label = node.label();
            Err(RoutingError::Invalid(format!("{label} has no volume")))
        }
    }
}

impl RoutingBackend for PipeWire {
    fn name(&self) -> &'static str {
        "PipeWire"
    }

    fn capabilities(&self) -> Capabilities {
        let volume = self.has_wpctl || self.has_pactl;
        let mut notes = Vec::new();
        if !volume {
            notes.push(
                "Volumes cannot be changed: install WirePlumber (wpctl) or the PulseAudio tools \
                 (pactl)."
                    .to_owned(),
            );
        }
        Capabilities {
            virtual_sinks: true,
            private_sinks: false,
            virtual_sources: true,
            aggregate_devices: false,
            port_links: true,
            move_playback: true,
            move_recording: true,
            moves_whole_process: false,
            stream_volume: volume,
            device_volume: volume,
            set_defaults: true,
            live_events: true,
            max_device_level: MAX_LEVEL,
            max_stream_level: MAX_LEVEL,
            notes,
        }
    }

    fn graph(&self) -> Arc<Graph> {
        self.shared.live.get()
    }

    fn snapshot(&self) -> Result<Graph> {
        Ok(read_objects(&[])?.graph())
    }

    fn subscribe(&self) -> flume::Receiver<GraphEvent> {
        self.shared.live.events.subscribe()
    }

    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice> {
        let device = |node: &Node| VirtualDevice {
            node: node.id,
            serial: node.serial,
            spec: spec.clone(),
        };
        if spec.name.is_empty() || spec.channels.is_empty() {
            return Err(RoutingError::Invalid(
                "a virtual device needs a name and channels".to_owned(),
            ));
        }
        if let Some(existing) = self.snapshot()?.node_by_name(&spec.name) {
            match &existing.owner {
                Some(owner) if *owner == self.owner => return Ok(device(existing)),
                Some(owner) if owner.namespace == self.owner.namespace && !owner.is_alive() => {
                    self.destroy(existing)?;
                }
                owner => {
                    return Err(RoutingError::NameTaken {
                        name: spec.name.clone(),
                        owner: match owner {
                            Some(owner) => format!("process {}", owner.process_id),
                            None => "another program".to_owned(),
                        },
                    });
                }
            }
        }
        command::run(
            "pw-cli",
            &[
                "create-node",
                "adapter",
                &node_properties(spec, &self.owner),
            ],
        )?;
        // A sink has monitors besides its inputs, and a null source has inputs to feed it.
        let ports = spec.channels.len() * 2;
        let complete = |g: &Graph| {
            let node = g.node_by_name(&spec.name)?;
            let has = g.ports.values().filter(|p| p.node == node.id).count();
            (has >= ports).then(|| device(node))
        };
        if let Some(device) = self.wait_for(complete) {
            return Ok(device);
        }
        if let Some(incomplete) = self.graph().node_by_name(&spec.name) {
            self.destroy(incomplete)?;
        }
        Err(RoutingError::NotApplied(format!(
            "the audio device {:?} did not appear",
            spec.description
        )))
    }

    fn remove_device(&self, device: &VirtualDevice) -> Result<()> {
        // Ids are reused, so look at what the id means now.
        let graph = self.snapshot()?;
        match graph.node_by_serial(device.serial) {
            Some(node) if node.owner.as_ref() == Some(&self.owner) => self.destroy(node),
            Some(node) => Err(RoutingError::Invalid(format!(
                "{} was not created by this process",
                node.name
            ))),
            None => Ok(()),
        }
    }

    fn reclaim_stale(&self) -> Result<Vec<String>> {
        let graph = self.snapshot()?;
        let stale = stale_devices(&graph, &self.owner, OwnerTag::is_alive);
        let mut names = Vec::new();
        for node in stale.iter().filter_map(|id| graph.node(*id)) {
            self.destroy(node)?;
            log::info!("removed {}, left behind by an earlier run", node.name);
            names.push(node.name.clone());
        }
        Ok(names)
    }

    fn link_ports(&self, output: PortId, input: PortId) -> Result<()> {
        match command::run("pw-link", &[&output.to_string(), &input.to_string()]) {
            Err(RoutingError::Command { message, .. }) if message.contains("File exists") => {}
            Err(RoutingError::Command { message, .. })
                if message.contains("No such file or directory") =>
            {
                let ports = format!("port {output} or {input}");
                return Err(RoutingError::NotFound(ports));
            }
            other => drop(other?),
        }
        let linked = |g: &Graph| {
            g.links
                .iter()
                .any(|l| l.output_port == output && l.input_port == input)
                .then_some(())
        };
        self.wait_for(linked).ok_or_else(|| {
            RoutingError::NotApplied(format!("ports {output} and {input} were not linked"))
        })
    }

    fn unlink_ports(&self, output: PortId, input: PortId) -> Result<()> {
        let ports = [&output.to_string(), &input.to_string()];
        match command::run("pw-link", &["-d", ports[0], ports[1]]) {
            Err(RoutingError::Command { message, .. })
                if message.contains("No such file or directory") => {}
            other => drop(other?),
        }
        let unlinked = |g: &Graph| {
            let same = |l: &crate::graph::Link| l.output_port == output && l.input_port == input;
            (!g.links.iter().any(same)).then_some(())
        };
        self.wait_for(unlinked).ok_or_else(|| {
            RoutingError::NotApplied(format!("ports {output} and {input} are still linked"))
        })
    }

    /// Waits until the stream is linked to the device. A stream without any link, such as one of a
    /// paused native client, is only told where to go: it links when it plays.
    fn move_stream(&self, stream: NodeId, device: Option<NodeId>) -> Result<MoveOutcome> {
        let node = self.node(stream)?;
        let Some(direction) = node.stream_direction() else {
            let label = node.label();
            return Err(RoutingError::Invalid(format!("{label} is not a stream")));
        };
        let Some(device) = device else {
            self.set_target(stream, None)?;
            let cleared = |g: &Graph| {
                let target = g.node(stream).and_then(|n| n.target.as_ref());
                target.is_none().then_some(())
            };
            let cleared = self.wait_for(cleared).ok_or_else(|| {
                RoutingError::NotApplied(format!("{} still has a target", node.label()))
            });
            return cleared.map(|()| MoveOutcome::Moved);
        };
        let device = self.node(device)?;
        let fits = match direction {
            Direction::Playback => device.is_sink(),
            Direction::Recording => device.is_source(),
        };
        if !fits {
            return Err(RoutingError::Invalid(format!(
                "{} cannot be moved to {}; link their ports instead",
                node.label(),
                device.label()
            )));
        }
        let was_linked = !self.graph().devices_of(stream).is_empty();
        let target = device.serial.to_string();
        self.set_target(stream, Some(&target))?;
        if !was_linked {
            let told = |g: &Graph| (g.node(stream)?.target.as_ref() == Some(&target)).then_some(());
            return match self.wait_for(told) {
                Some(()) => Ok(MoveOutcome::Pending),
                None => Err(RoutingError::NotApplied(format!(
                    "{} was not told to play to {}: is a session manager such as WirePlumber \
                     running?",
                    node.label(),
                    device.label()
                ))),
            };
        }
        let moved = |g: &Graph| g.devices_of(stream).contains(&device.id).then_some(());
        if self.wait_for(moved).is_some() {
            return Ok(MoveOutcome::Moved);
        }
        // Do not leave a request behind that may come true at any later time.
        self.set_target(stream, node.target.as_deref())?;
        Err(RoutingError::NotApplied(format!(
            "{} did not move to {}: the application or the session manager forbids it",
            node.label(),
            device.label()
        )))
    }

    fn set_volume(&self, node: NodeId, level: f32) -> Result<()> {
        let level = check_level(level, MAX_LEVEL)?;
        let node = self.controllable(node)?;
        let percent = format!("{:.2}%", level * 100.0);
        self.control(&node, "set-volume", &format!("{level:.4}"), &percent)?;
        // Hardware rounds to its own steps, so any change will do, and there may be none.
        let changed = |g: &Graph| (g.node(node.id)?.volume != node.volume).then_some(());
        let is_new = node.volume.is_none_or(|v| (v.level - level).abs() > 0.02);
        if is_new && self.wait_for(changed).is_none() {
            log::warn!("{} did not report its new volume", node.label());
        }
        Ok(())
    }

    fn set_mute(&self, node: NodeId, muted: bool) -> Result<()> {
        let node = self.controllable(node)?;
        let value = if muted { "1" } else { "0" };
        self.control(&node, "set-mute", value, value)?;
        let applied = |g: &Graph| (g.node(node.id)?.volume?.muted == muted).then_some(());
        self.wait_for(applied).ok_or_else(|| {
            let action = if muted { "muted" } else { "unmuted" };
            RoutingError::NotApplied(format!("{} was not {action}", node.label()))
        })
    }

    fn set_default(&self, direction: Direction, name: Option<&str>) -> Result<()> {
        let key = match direction {
            Direction::Playback => "default.configured.audio.sink",
            Direction::Recording => "default.configured.audio.source",
        };
        let value = name.map(|name| json!({ "name": name }).to_string());
        self.set_metadata(0, key, value.as_deref().map(|v| (v, "Spa:String:JSON")))?;
        let applied = |g: &Graph| {
            let configured = g.configured_defaults.get(direction) == name;
            let present = name.is_some_and(|n| g.devices(direction).any(|d| d.name == n));
            // Of a device that is not there, the choice is only remembered.
            let effective = !present || g.defaults.get(direction) == name;
            (configured && effective).then_some(())
        };
        self.wait_for(applied).ok_or_else(|| {
            RoutingError::NotApplied(
                "the default device did not change: is a session manager such as WirePlumber \
                 running?"
                    .to_owned(),
            )
        })
    }
}

impl Drop for PipeWire {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(child) = self.shared.child.lock().as_mut() {
            let _ = child.kill();
        }
        if let Some(monitor) = self.monitor.take() {
            monitor.thread().unpark();
            let _ = monitor.join();
        }
    }
}

/// The properties of a virtual device for `pw-cli create-node`. JSON is a subset of the format that
/// it reads.
fn node_properties(spec: &DeviceSpec, owner: &OwnerTag) -> String {
    let media_class = match spec.direction {
        Direction::Playback => "Audio/Sink",
        Direction::Recording => "Audio/Source/Virtual",
    };
    let mut properties = json!({
        "factory.name": "support.null-audio-sink",
        "node.name": spec.name,
        "node.description": spec.description,
        "media.class": media_class,
        "node.virtual": true,
        "object.linger": true,
        // Lower than any hardware, and than the fallback of an empty session.
        "priority.session": spec.priority,
        "priority.driver": 1,
        // Someone turning down a channel in the system's mixer expects to hear less of it.
        "monitor.channel-volumes": true,
        "state.restore-props": false,
    });
    properties["audio.position"] = spec.channels.clone().into();
    properties[OWNER_KEY] = owner.to_string().into();
    properties.to_string()
}

fn read_objects(args: &[&str]) -> Result<Objects> {
    let json = command::run("pw-dump", args)?;
    Objects::parse(&json).map_err(|e| RoutingError::Parse(format!("pw-dump: {e}")))
}

/// Follows the graph until the backend is dropped.
fn watch(shared: &Shared) {
    let stopped = || shared.stop.load(Ordering::Acquire);
    let mut connected = true;
    while !stopped() {
        let result = watch_once(shared, &mut connected);
        if stopped() {
            break;
        }
        if std::mem::replace(&mut connected, false) {
            let reason = result.err().unwrap_or_else(|| "it ended".to_owned());
            log::warn!("lost the connection to PipeWire: {reason}");
            shared.set(Graph::default());
            shared.live.events.publish(GraphEvent::Disconnected);
        }
        std::thread::park_timeout(RECONNECT);
    }
}

/// Follows the graph until the server goes away.
fn watch_once(shared: &Shared, connected: &mut bool) -> std::result::Result<(), String> {
    let stdout = {
        // Under the lock, so that `drop` either sees the child or keeps it from starting.
        let mut slot = shared.child.lock();
        if shared.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut child = command::command("pw-dump")
            .arg("--monitor")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdout = child.stdout.take();
        *slot = Some(child);
        stdout.ok_or("no output")?
    };
    let mut objects = Objects::default();
    let batches = serde_json::Deserializer::from_reader(BufReader::with_capacity(1 << 16, stdout));
    let mut result = Ok(());
    for batch in batches.into_iter::<Vec<Value>>() {
        let batch = match batch {
            Ok(batch) => batch,
            Err(error) => {
                result = Err(error.to_string());
                break;
            }
        };
        let applied = objects.apply(&batch);
        if let (true, Some(id)) = (applied.metadata, objects.metadata_id()) {
            match read_objects(&[&id.to_string()]) {
                Ok(fresh) => objects.replace_metadata(fresh),
                Err(error) => log::warn!("cannot read PipeWire's metadata: {error}"),
            }
        }
        if applied.graph {
            if !std::mem::replace(connected, true) {
                log::info!("connected to PipeWire again");
                shared.live.events.publish(GraphEvent::Connected);
            }
            shared.set(objects.graph());
        }
    }
    if let Some(mut child) = shared.child.lock().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::NodeClass;
    use crate::graph::tests::{add_node, link};

    #[test]
    fn a_sink_that_was_just_left_is_known() {
        let mut playing = Graph::default();
        let [player, sink, other] = [
            (1, NodeClass::PlaybackStream),
            (2, NodeClass::Sink),
            (3, NodeClass::Sink),
        ]
        .map(|(id, class)| add_node(&mut playing, id, "x", class, &["FL", "FR"]));
        link(&mut playing, player, sink);
        link(&mut playing, player, other);
        assert_eq!(links_into(&playing, sink).count(), 2);
        let mut quiet = playing.clone();
        quiet.links.retain(|l| l.input_node != sink);
        assert_eq!(links_into(&quiet, sink).count(), 0);

        let mut left = HashMap::new();
        note_left(&playing, &quiet, &mut left);
        assert_eq!(left.keys().collect::<Vec<_>>(), [&2]);
        left.insert(2, Instant::now() - QUIET);
        note_left(&quiet, &quiet, &mut left);
        assert!(left.is_empty());

        // The mixer's own stream may stay until the end.
        let node = playing.nodes.get_mut(&player).unwrap();
        node.app.process_id = Some(std::process::id());
        assert_eq!(links_into(&playing, sink).count(), 0);
    }

    #[test]
    fn device_properties() {
        let owner: OwnerTag = "t:1:2".parse().unwrap();
        let mut spec = DeviceSpec::stereo("t.mic", "Mic \"x\" } ü", Direction::Recording);
        let read = |spec: &DeviceSpec| -> Value {
            serde_json::from_str(&node_properties(spec, &owner)).unwrap()
        };
        let properties = read(&spec);
        assert_eq!(properties["media.class"], "Audio/Source/Virtual");
        assert_eq!(properties["node.description"], "Mic \"x\" } ü");
        assert_eq!(properties["audio.position"], json!(["FL", "FR"]));
        assert_eq!(properties[OWNER_KEY], "t:1:2");
        assert_eq!(properties["object.linger"], true);
        spec.direction = Direction::Playback;
        assert_eq!(read(&spec)["media.class"], "Audio/Sink");
    }
}
