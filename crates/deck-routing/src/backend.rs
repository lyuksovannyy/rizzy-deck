//! The interface to an operating system's audio graph.

use crate::device::{AggregateSpec, Capabilities, DeviceSpec, VirtualDevice};
use crate::error::{Result, RoutingError};
use crate::family::{Processes, system_processes};
use crate::graph::{Direction, Graph, GraphChange, NodeId, PortId};
use std::sync::Arc;
use std::time::Instant;

/// Something happened to the audio graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphEvent {
    /// Nodes, links or defaults changed. [`RoutingBackend::graph`] has the new graph.
    Changed(GraphChange),
    /// The audio server went away. Everything created through the backend is gone with it.
    Disconnected,
    /// The audio server is back.
    Connected,
    /// What stood in the way of devices or moves is different now: the user has given or refused a
    /// permission, for example. What failed before may work.
    ProblemsChanged,
}

/// What became of a request to move a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveOutcome {
    /// The stream is on the device now, or free to go by itself.
    Moved,
    /// The stream is not connected to any device, because it is paused or new. It goes to the
    /// device when it plays.
    Pending,
}

/// The audio graph of one operating system.
///
/// All calls block, for a few milliseconds up to a couple of seconds where a change is awaited, so
/// make them outside of UI and audio threads. An operation that [`capabilities`](Self::capabilities)
/// rules out returns [`RoutingError::Unsupported`] with what to install.
///
/// Dropping a backend stops its monitoring but leaves the graph as it is; the
/// [`Router`](crate::Router) owns devices and removes them.
pub trait RoutingBackend: Send + Sync {
    /// The audio system: "PipeWire", "WASAPI", "Core Audio".
    fn name(&self) -> &'static str;

    /// What works here.
    fn capabilities(&self) -> Capabilities;

    /// The graph as last reported. Cheap.
    fn graph(&self) -> Arc<Graph>;

    /// The processes behind the streams, for the rules for launchers.
    fn processes(&self) -> Arc<dyn Processes> {
        system_processes()
    }

    /// The graph asked for anew.
    fn snapshot(&self) -> Result<Graph>;

    /// Reports changes from now on. Reports are dropped when the receiver does not keep up, so
    /// treat one as a hint to look at [`graph`](Self::graph).
    fn subscribe(&self) -> flume::Receiver<GraphEvent>;

    /// Creates a virtual device and waits for it to appear. Returns the existing one if this
    /// process has already created it. A microphone is silent while it is muted, whatever was said to
    /// [`set_sounds_through_mute`](Self::set_sounds_through_mute) before.
    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice>;

    /// Combines devices into one.
    fn create_aggregate(&self, spec: &AggregateSpec) -> Result<VirtualDevice> {
        let _ = spec;
        Err(RoutingError::unsupported(
            "combining audio devices into one",
            "link or route to each device instead",
        ))
    }

    /// Removes a device this process created. Succeeds if it is already gone.
    fn remove_device(&self, device: &VirtualDevice) -> Result<()>;

    /// Removes several devices this process created, in this order, and returns what became of each.
    /// Where something has to be waited for, that is once for all of them.
    fn remove_devices(&self, devices: &[VirtualDevice]) -> Vec<Result<()>> {
        let results = devices.iter().map(|device| self.remove_device(device));
        results.collect()
    }

    /// No call waits for the audio system beyond this time from now on, also one that is waiting
    /// already: what is not confirmed by then is an error, although it may still come true. `None`
    /// lets calls take their time again. For the end of the program; systems whose calls are short
    /// anyway ignore it.
    fn set_deadline(&self, at: Option<Instant>) {
        let _ = at;
    }

    /// Removes the devices a crashed run left behind and returns their names.
    fn reclaim_stale(&self) -> Result<Vec<String>>;

    /// Links an output port to an input port. Succeeds if they are linked already.
    fn link_ports(&self, output: PortId, input: PortId) -> Result<()>;

    /// Unlinks two ports. Succeeds if they are not linked.
    fn unlink_ports(&self, output: PortId, input: PortId) -> Result<()>;

    /// Moves an application's stream to a device, and with `None` back to where it goes by itself.
    ///
    /// Where the system can tell, this waits until the stream has moved and returns
    /// [`RoutingError::NotApplied`] if it did not. A stream that is connected to nothing is only
    /// told where to go; that is [`MoveOutcome::Pending`].
    fn move_stream(&self, stream: NodeId, device: Option<NodeId>) -> Result<MoveOutcome>;

    /// Lets a private sink ([`Capabilities::private_sinks`]) have what these streams play, and nothing
    /// else but the streams that are moved to it. They are heard as before.
    fn copy_streams(&self, device: NodeId, streams: &[NodeId]) -> Result<()> {
        let _ = (device, streams);
        Err(RoutingError::unsupported(
            "copying what an application plays",
            "link its ports instead",
        ))
    }

    /// Why no stream gets to a device, although [`move_stream`](Self::move_stream) or
    /// [`set_default`](Self::set_default) agreed to it: the user was asked for a permission and has
    /// refused, for example. `None` if all is well or not known yet. Cheap.
    /// [`GraphEvent::ProblemsChanged`] tells when to ask again.
    fn device_problem(&self, device: NodeId) -> Option<RoutingError> {
        let _ = device;
        None
    }

    /// Sets the level of a device or stream; 1.0 is 100 percent. More than the highest level in
    /// [`Capabilities`] is an error.
    fn set_volume(&self, node: NodeId, level: f32) -> Result<()>;

    /// Mutes or unmutes a device or stream.
    fn set_mute(&self, node: NodeId, muted: bool) -> Result<()>;

    /// Lets sound through a virtual microphone of this process although it is muted, with a level that
    /// is 1.0 for 100 percent. It stays marked as muted, for the desktop and for applications. `None`
    /// makes the mark count again. Without a mute, either way sounds the same at that level.
    fn set_sounds_through_mute(&self, device: NodeId, level: Option<f32>) -> Result<()> {
        let _ = (device, level);
        Err(RoutingError::unsupported(
            "sounds while the microphone is muted",
            "mute your microphone in Rizzy Deck instead of the virtual one",
        ))
    }

    /// Sets the default device by [`Node::name`](crate::Node::name). `None` lets the system pick,
    /// if [`Graph::configured_defaults`] can be `None` on this system.
    fn set_default(&self, direction: Direction, name: Option<&str>) -> Result<()>;

    /// The default microphone for calls, on systems that keep it apart from the default one
    /// (Windows). `None` where there is one default for everything.
    fn default_call_microphone(&self) -> Option<String> {
        None
    }

    /// Sets [`default_call_microphone`](Self::default_call_microphone).
    fn set_default_call_microphone(&self, name: &str) -> Result<()> {
        let _ = name;
        Err(RoutingError::unsupported(
            "a microphone for calls only",
            "set the default microphone instead",
        ))
    }

    /// Links every channel of a node to the matching channel of another; see
    /// [`pair_ports`](crate::pair_ports).
    fn link_nodes(&self, output: NodeId, input: NodeId) -> Result<()> {
        let graph = self.graph();
        for node in [output, input] {
            if graph.node(node).is_none() {
                return Err(RoutingError::NotFound(format!("audio node {node}")));
            }
        }
        let pairs = crate::graph::pair_ports(&graph, output, input);
        if pairs.is_empty() {
            return Err(RoutingError::Invalid(format!(
                "node {output} has no audio outputs that fit the inputs of node {input}"
            )));
        }
        let linked = |(o, i): &(PortId, PortId)| {
            graph
                .links_between(output, input)
                .any(|l| l.output_port == *o && l.input_port == *i)
        };
        for pair in pairs.iter().filter(|pair| !linked(pair)) {
            self.link_ports(pair.0, pair.1)?;
        }
        Ok(())
    }

    /// Removes every link from one node to another.
    fn unlink_nodes(&self, output: NodeId, input: NodeId) -> Result<()> {
        for link in self.graph().links_between(output, input) {
            self.unlink_ports(link.output_port, link.input_port)?;
        }
        Ok(())
    }
}

/// Checks a level against a maximum.
pub(crate) fn check_level(level: f32, max: f32) -> Result<f32> {
    if level.is_finite() && (0.0..=max).contains(&level) {
        Ok(level)
    } else {
        Err(RoutingError::Invalid(format!(
            "a volume of {:.0} percent is not between 0 and {:.0} percent",
            level * 100.0,
            max * 100.0
        )))
    }
}

/// Opens the audio system of this machine.
///
/// `namespace` marks the devices this process creates; the application uses
/// [`DEFAULT_NAMESPACE`](crate::DEFAULT_NAMESPACE).
pub fn open_backend(namespace: &str) -> Result<Arc<dyn RoutingBackend>> {
    #[cfg(target_os = "linux")]
    return Ok(Arc::new(crate::linux::PipeWire::open(namespace)?));
    #[cfg(windows)]
    return Ok(Arc::new(crate::windows::Wasapi::open(namespace)?));
    #[cfg(target_os = "macos")]
    return Ok(Arc::new(crate::macos::CoreAudio::open(namespace)?));
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = namespace;
        Err(RoutingError::unsupported(
            "audio routing",
            "use Linux with PipeWire, Windows 10 or newer, or macOS",
        ))
    }
}
