//! macOS, through Core Audio. Not run on this OS yet; type-checked for `aarch64-apple-darwin`.
//!
//! # Virtual devices
//!
//! A new audio device comes from an Audio Server plug-in, which an administrator has to install, so
//! [`create_device`](RoutingBackend::create_device) is `Unsupported` and names BlackHole, except for
//! the outputs of mixer channels; see below.
//! Installed virtual devices (BlackHole, Loopback, Soundflower, VB-CABLE) are found by
//! [`detect_cables`](crate::detect_cables), and the [`Router`](crate::Router) uses one as the
//! deck's microphone, and a second one as the stream output: such a device is an output and an input
//! at once, and the input repeats the output. A device with both, such as a headset, is two nodes of the same name in the graph, a
//! sink and a source, because each side has its own volume.
//!
//! What works without a driver is combining existing devices:
//! [`create_aggregate`](RoutingBackend::create_aggregate) makes a multi-output device, which plays
//! on every member (headphones and BlackHole, to hear what is recorded), or an aggregate device
//! with the channels of all members. They outlive the program, so their UID holds the
//! [`OwnerTag`], by which leftovers are found.
//!
//! # Applications
//!
//! Core Audio has no way to move the sound of another application or to change its volume. From macOS
//! 14.6 on there are process taps instead: the output of a mixer channel is a tap that takes the
//! sound of its applications away from the speakers, and the mixer records the tap and plays it
//! again, with the fader and the effects of the channel. The module `taps` keeps account of them. While
//! nobody reads a tap, its applications are heard as before.
//!
//! Such an output is only seen by this program, so the stream output and the microphone, which are
//! for others to record from, still need a driver. An application cannot be moved to a real device.
//!
//! # Routes
//!
//! Applications cannot be connected to each other either, so the deck carries the sound of a route
//! ([`CarryJob`](crate::CarryJob)): a tap of its own reads the applications, silencing them or not,
//! and is played to the output or into a spare virtual device. Which microphone an application
//! records from cannot be changed from outside, so such routes end at a virtual microphone that the
//! user chooses in the application.
//!
//! # Changes
//!
//! The graph is polled about once a second.

use crate::backend::{GraphEvent, MoveOutcome, RoutingBackend, check_level};
use crate::config::{is_channel_name, is_route_name};
use crate::device::{
    AggregateSpec, Capabilities, DeviceSpec, VirtualDevice, detect_cables, virtual_product,
};
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Node, NodeClass, NodeId, NodeState, PortId, Volume};
use crate::live::{LiveGraph, Poller};
use crate::ownership::{OwnerTag, stale_devices};
use crate::side::{device_side, split_side};
use crate::taps::{AudioProcess, Contents, NoTap, TapMaker, Taps};
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use deck_core::bus::Bus;
use deck_macos::tap::{self, ProcessTap, Scope, TapError};
use deck_macos::{Access, Permission};
use parking_lot::Mutex;
use std::ffi::c_void;
use std::mem::{MaybeUninit, size_of};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// What the UID of a device of ours starts with. The owner tag and the name follow.
const UID_PREFIX: &str = "rizzy-deck-owned/";

type ObjectId = u32;
type Status = i32;

/// The audio system itself.
const SYSTEM: ObjectId = 1;

const fn code(text: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*text)
}

const SCOPE_GLOBAL: u32 = code(b"glob");
const SCOPE_INPUT: u32 = code(b"inpt");
const SCOPE_OUTPUT: u32 = code(b"outp");

const DEVICES: u32 = code(b"dev#");
const DEFAULT_OUTPUT: u32 = code(b"dOut");
const DEFAULT_INPUT: u32 = code(b"dIn ");
const PROCESSES: u32 = code(b"prs#");
const NAME: u32 = code(b"lnam");
const UID: u32 = code(b"uid ");
const STREAMS: u32 = code(b"stm#");
const TRANSPORT: u32 = code(b"tran");
const TRANSPORT_VIRTUAL: u32 = code(b"virt");
const TRANSPORT_AGGREGATE: u32 = code(b"grup");
const IS_RUNNING: u32 = code(b"gone");
const VOLUME: u32 = code(b"volm");
const MUTE: u32 = code(b"mute");
const PROCESS_PID: u32 = code(b"ppid");
const PROCESS_BUNDLE: u32 = code(b"pbid");
const PROCESS_DEVICES: u32 = code(b"pdv#");
const PROCESS_RUNNING_INPUT: u32 = code(b"piri");
const PROCESS_RUNNING_OUTPUT: u32 = code(b"piro");

/// `AudioObjectPropertyAddress`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

impl Address {
    const fn global(selector: u32) -> Self {
        Self::scoped(selector, SCOPE_GLOBAL)
    }

    /// Element 0 is the whole device.
    const fn scoped(selector: u32, scope: u32) -> Self {
        Self {
            selector,
            scope,
            element: 0,
        }
    }
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectHasProperty(object: ObjectId, address: *const Address) -> u8;
    fn AudioObjectIsPropertySettable(
        object: ObjectId,
        address: *const Address,
        settable: *mut u8,
    ) -> Status;
    fn AudioObjectGetPropertyDataSize(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> Status;
    fn AudioObjectGetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> Status;
    fn AudioObjectSetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> Status;
    fn AudioHardwareCreateAggregateDevice(
        description: CFDictionaryRef,
        device: *mut ObjectId,
    ) -> Status;
    fn AudioHardwareDestroyAggregateDevice(device: ObjectId) -> Status;
}

/// Types that Core Audio properties hold as plain data.
///
/// # Safety
///
/// Every bit pattern must be a valid value.
unsafe trait Plain: Copy {}
// SAFETY: any bits are a number.
unsafe impl Plain for u32 {}
// SAFETY: as above.
unsafe impl Plain for i32 {}
// SAFETY: as above.
unsafe impl Plain for f32 {}

fn check(call: &'static str, status: Status) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    // Most codes are four characters: '!obj', 'who?', 'nope'.
    let bytes = status.to_be_bytes();
    let readable = bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ');
    Err(RoutingError::Os {
        call,
        message: match std::str::from_utf8(&bytes) {
            Ok(text) if readable => format!("'{text}'"),
            _ => format!("status {status}"),
        },
    })
}

fn has(object: ObjectId, address: Address) -> bool {
    // SAFETY: the address is valid for the call, and any object id is allowed.
    unsafe { AudioObjectHasProperty(object, &address) != 0 }
}

fn settable(object: ObjectId, address: Address) -> bool {
    let mut settable = 0;
    // SAFETY: both pointers are valid for the call.
    let status = unsafe { AudioObjectIsPropertySettable(object, &address, &mut settable) };
    has(object, address) && status == 0 && settable != 0
}

fn get<T: Plain>(object: ObjectId, address: Address) -> Result<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    // SAFETY: the buffer has the size it is said to have.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            value.as_mut_ptr().cast(),
        )
    };
    check("AudioObjectGetPropertyData", status)?;
    // SAFETY: zeroed before and filled now; any bits are valid for `Plain`.
    Ok(unsafe { value.assume_init() })
}

fn get_ids(object: ObjectId, address: Address) -> Result<Vec<ObjectId>> {
    let mut size = 0;
    // SAFETY: the pointers are valid for the call.
    let status =
        unsafe { AudioObjectGetPropertyDataSize(object, &address, 0, std::ptr::null(), &mut size) };
    check("AudioObjectGetPropertyDataSize", status)?;
    let mut ids: Vec<ObjectId> = vec![0; size as usize / size_of::<ObjectId>()];
    let mut size = (ids.len() * size_of::<ObjectId>()) as u32;
    // SAFETY: the buffer has the size it is said to have. Core Audio writes no more, and returns
    // how much it did.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            ids.as_mut_ptr().cast(),
        )
    };
    check("AudioObjectGetPropertyData", status)?;
    ids.truncate(size as usize / size_of::<ObjectId>());
    Ok(ids)
}

fn get_string(object: ObjectId, selector: u32) -> Result<String> {
    let address = Address::global(selector);
    let mut text: CFStringRef = std::ptr::null();
    let mut size = size_of::<CFStringRef>() as u32;
    // SAFETY: the property is a CFString, so the buffer takes one reference.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut text).cast(),
        )
    };
    check("AudioObjectGetPropertyData", status)?;
    if text.is_null() {
        return Ok(String::new());
    }
    // SAFETY: the caller owns the reference and has to release it, which the wrapper does.
    Ok(unsafe { CFString::wrap_under_create_rule(text) }.to_string())
}

fn set<T: Plain>(object: ObjectId, address: Address, value: T) -> Result<()> {
    // SAFETY: the value is valid for the call and has the size it is said to have.
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            (&raw const value).cast(),
        )
    };
    check("AudioObjectSetPropertyData", status)
}

/// Set in the ids of processes. Object ids are 32 bits, so these are numbers no device has.
const PROCESS: u64 = 1 << 32;

/// The node of a process and direction.
fn process_node(process: ObjectId, direction: Direction) -> NodeId {
    let bit = u64::from(direction == Direction::Recording);
    NodeId(PROCESS | (u64::from(process) << 1) | bit)
}

/// The taps of Core Audio.
struct ProcessTaps;

impl From<TapError> for NoTap {
    fn from(error: TapError) -> Self {
        match error {
            TapError::Asking | TapError::NotReady => Self::NotYet,
            TapError::TooOld => Self::Failed(too_old()),
            TapError::Denied => Self::Failed(RoutingError::Permission {
                what: "record what other applications play".to_owned(),
                hint: Permission::SystemAudio.advice(),
            }),
            TapError::CannotAsk(reason) => Self::Failed(RoutingError::unsupported(
                "playing applications into mixer channels",
                reason,
            )),
            TapError::Os { call, status } => Self::Failed(RoutingError::Os {
                call,
                message: format!("status {status}"),
            }),
        }
    }
}

fn scope_of(contents: &Contents) -> Scope {
    match contents {
        Contents::Only(processes) => Scope::Only(processes.clone()),
        Contents::AllBut(processes) => Scope::AllBut(processes.clone()),
    }
}

impl TapMaker for ProcessTaps {
    type Tap = ProcessTap;

    fn make(
        &self,
        spec: &DeviceSpec,
        contents: &Contents,
        silences: bool,
    ) -> std::result::Result<ProcessTap, NoTap> {
        let scope = scope_of(contents);
        Ok(ProcessTap::new(
            &spec.name,
            &spec.description,
            &scope,
            silences,
        )?)
    }

    fn change(&self, tap: &ProcessTap, contents: &Contents) -> std::result::Result<(), NoTap> {
        Ok(tap.set_scope(&scope_of(contents))?)
    }

    fn is_allowed(&self) -> bool {
        Permission::SystemAudio.access() != Access::Denied
    }
}

fn too_old() -> RoutingError {
    RoutingError::unsupported(
        "playing applications into mixer channels",
        "update to macOS 14.6 or newer, or choose an installed virtual device such as BlackHole in \
         the application",
    )
}

type SharedTaps = Arc<Mutex<Taps<ProcessTaps>>>;

/// The Core Audio backend.
pub struct CoreAudio {
    owner: OwnerTag,
    taps: SharedTaps,
    live: Arc<LiveGraph>,
    _poller: Poller,
}

impl CoreAudio {
    /// Connects to the audio system.
    pub fn open(namespace: &str) -> Result<Self> {
        let live = Arc::new(LiveGraph::default());
        let taps: SharedTaps = Arc::new(Mutex::new(Taps::new(ProcessTaps, process_start)));
        live.update(|| read_graph(&taps, &live.events))?;
        let read = {
            let (taps, live) = (taps.clone(), live.clone());
            move || read_graph(&taps, &live.events)
        };
        let poller =
            Poller::start(live.clone(), POLL_INTERVAL, read).map_err(|e| RoutingError::Os {
                call: "spawn",
                message: e.to_string(),
            })?;
        Ok(Self {
            owner: OwnerTag::current(namespace),
            taps,
            live,
            _poller: poller,
        })
    }

    fn refresh(&self) -> Result<Arc<Graph>> {
        self.live.update(|| self.snapshot())
    }

    fn node(&self, id: NodeId) -> Result<Node> {
        let node = self.snapshot()?.node(id).cloned();
        node.ok_or_else(|| RoutingError::NotFound(format!("audio node {id}")))
    }

    /// A device whose volume is to be changed, as an object id and the scope of its side.
    fn volume_device(&self, id: NodeId) -> Result<(ObjectId, u32, Node)> {
        let node = self.node(id)?;
        if node.stream_direction().is_some() {
            return Err(RoutingError::unsupported(
                "changing the volume of a single application",
                "macOS has no interface for it; move it to a mixer channel and use the fader there",
            ));
        }
        if Taps::<ProcessTaps>::is_sink(id) {
            return Err(RoutingError::unsupported(
                "changing the volume of a mixer channel's output",
                "use the fader of the channel in the mixer",
            ));
        }
        let (object, side) = device_object(id)?;
        Ok((object, scope(side), node))
    }

    fn uid(&self, name: &str) -> String {
        format!("{UID_PREFIX}{}/{name}", self.owner)
    }

    fn destroy(&self, node: &Node) -> Result<()> {
        // SAFETY: any id is allowed; that of another kind of device is an error.
        let status = unsafe { AudioHardwareDestroyAggregateDevice(device_object(node.id)?.0) };
        check("AudioHardwareDestroyAggregateDevice", status)?;
        self.refresh().map(drop)
    }
}

fn device_object(id: NodeId) -> Result<(ObjectId, Direction)> {
    split_side(id).ok_or_else(|| RoutingError::NotFound(format!("audio device {id}")))
}

/// The scope with the streams and the volume of one side of a device.
fn scope(side: Direction) -> u32 {
    match side {
        Direction::Playback => SCOPE_OUTPUT,
        Direction::Recording => SCOPE_INPUT,
    }
}

/// The elements that hold a property: the whole device, or else its first two channels.
fn elements(device: ObjectId, selector: u32, scope: u32) -> Vec<Address> {
    let whole = Address::scoped(selector, scope);
    if has(device, whole) {
        return vec![whole];
    }
    let channels = [1, 2].map(|element| Address { element, ..whole });
    channels.into_iter().filter(|a| has(device, *a)).collect()
}

fn no_driver(what: &str) -> RoutingError {
    RoutingError::unsupported(
        what,
        "macOS needs a driver for this: install BlackHole (brew install blackhole-2ch, or \
         https://existential.audio/blackhole/). It is then used as the microphone; for more devices, \
         install blackhole-16ch and blackhole-64ch as well",
    )
}

fn no_links() -> RoutingError {
    RoutingError::unsupported(
        "linking single channels of audio devices",
        "macOS does not expose its audio graph; create a multi-output device instead",
    )
}

impl RoutingBackend for CoreAudio {
    fn name(&self) -> &'static str {
        "Core Audio"
    }

    fn capabilities(&self) -> Capabilities {
        let mut notes = Vec::new();
        if !detect_cables(&self.live.get())
            .iter()
            .any(|c| c.is_usable())
        {
            notes.push(
                "For a virtual microphone or a stream output, install BlackHole (brew install \
                 blackhole-2ch), or mark the output and the input of another product as a cable. macOS \
                 cannot create audio devices for other programs without a driver, and each of them \
                 needs a device of its own."
                    .to_owned(),
            );
        }
        let taps = tap::is_supported();
        if let Some(problem) = self.taps.lock().problem() {
            notes.push(format!("Applications cannot be moved: {problem}."));
        } else if taps {
            notes.push(
                "Applications can be moved into mixer channels, not to another device. macOS asks \
                 once whether Rizzy Deck may record system audio, and an application whose channel \
                 is not running is heard as usual."
                    .to_owned(),
            );
        } else {
            notes.push(format!("{}.", too_old()));
        }
        Capabilities {
            virtual_sinks: taps,
            private_sinks: true,
            move_playback: taps,
            moves_whole_process: true,
            aggregate_devices: true,
            device_volume: true,
            // The mute of a cable is that of its driver, which knows nothing of who is muted.
            sounds_through_mute: false,
            set_defaults: true,
            notes,
            ..Capabilities::none()
        }
    }

    fn graph(&self) -> Arc<Graph> {
        self.live.get()
    }

    fn snapshot(&self) -> Result<Graph> {
        read_graph(&self.taps, &self.live.events)
    }

    fn subscribe(&self) -> flume::Receiver<GraphEvent> {
        self.live.events.subscribe()
    }

    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice> {
        let is_private = is_channel_name(&spec.name) || is_route_name(&spec.name);
        if spec.direction != Direction::Playback || !is_private {
            return Err(no_driver(&format!("creating {:?}", spec.description)));
        }
        if !tap::is_supported() {
            return Err(too_old());
        }
        let node = self.taps.lock().create(spec, &self.owner);
        self.refresh()?;
        Ok(VirtualDevice {
            node,
            serial: node.0,
            spec: spec.clone(),
        })
    }

    fn create_aggregate(&self, spec: &AggregateSpec) -> Result<VirtualDevice> {
        let graph = self.snapshot()?;
        let uid = self.uid(&spec.name);
        let direction = Direction::Playback;
        let device = |node: &Node| VirtualDevice {
            node: node.id,
            serial: node.serial,
            spec: DeviceSpec::stereo(spec.name.clone(), spec.description.clone(), direction),
        };
        if let Some(existing) = graph.node_by_name(&uid) {
            return Ok(device(existing));
        }
        let Some(first) = spec.members.first() else {
            return Err(RoutingError::Invalid(
                "a combined device needs members".to_owned(),
            ));
        };
        if let Some(missing) = spec
            .members
            .iter()
            .find(|m| graph.node_by_name(m).is_none())
        {
            return Err(RoutingError::NotFound(format!(
                "the audio device {missing}"
            )));
        }
        // The keys are the kAudioAggregateDevice... and kAudioSubDevice... constants.
        let string = |text: &str| CFString::new(text).as_CFType();
        let member = |uid: &String| {
            let mut pairs = vec![(CFString::new("uid"), string(uid))];
            if uid != first {
                // Follow the clock of the first one.
                pairs.push((CFString::new("drift"), CFNumber::from(1i32).as_CFType()));
            }
            CFDictionary::from_CFType_pairs(&pairs)
        };
        let members: Vec<CFDictionary<CFString, CFType>> =
            spec.members.iter().map(member).collect();
        let description = CFDictionary::from_CFType_pairs(&[
            (CFString::new("uid"), string(&uid)),
            (CFString::new("name"), string(&spec.description)),
            (
                CFString::new("subdevices"),
                CFArray::from_CFTypes(&members).as_CFType(),
            ),
            (CFString::new("master"), string(first)),
            (
                CFString::new("stacked"),
                CFNumber::from(i32::from(spec.mirrored)).as_CFType(),
            ),
            // Other applications are to see it.
            (
                CFString::new("private"),
                CFBoolean::false_value().as_CFType(),
            ),
        ]);
        let mut id: ObjectId = 0;
        // SAFETY: the dictionary lives through the call, and the id goes to a valid pointer.
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(description.as_concrete_TypeRef(), &mut id)
        };
        check("AudioHardwareCreateAggregateDevice", status)?;
        let graph = self.refresh()?;
        // Microphones combined have no output side.
        let sides = [Direction::Playback, Direction::Recording];
        let node = sides.iter().find_map(|s| graph.node(device_side(id, *s)));
        node.map(device).ok_or_else(|| {
            RoutingError::NotApplied(format!("{:?} did not appear", spec.description))
        })
    }

    fn remove_device(&self, device: &VirtualDevice) -> Result<()> {
        if Taps::<ProcessTaps>::is_sink(device.node) {
            self.taps.lock().remove(device.node);
            return self.refresh().map(drop);
        }
        let graph = self.snapshot()?;
        match graph.node_by_serial(device.serial) {
            Some(node) if node.owner.as_ref() == Some(&self.owner) => self.destroy(node),
            Some(node) => Err(RoutingError::Invalid(format!(
                "{} was not created by this process",
                node.label()
            ))),
            None => Ok(()),
        }
    }

    fn reclaim_stale(&self) -> Result<Vec<String>> {
        let graph = self.snapshot()?;
        let stale = stale_devices(&graph, &self.owner, OwnerTag::is_alive);
        let mut names = Vec::new();
        let mut destroyed = std::collections::BTreeSet::new();
        for node in stale.iter().filter_map(|id| graph.node(*id)) {
            // Both sides of a device are nodes.
            if !destroyed.insert(&node.name) {
                continue;
            }
            self.destroy(node)?;
            names.push(node.description.clone());
        }
        Ok(names)
    }

    fn link_ports(&self, _: PortId, _: PortId) -> Result<()> {
        Err(no_links())
    }

    fn unlink_ports(&self, _: PortId, _: PortId) -> Result<()> {
        Err(no_links())
    }

    fn move_stream(&self, stream: NodeId, device: Option<NodeId>) -> Result<MoveOutcome> {
        let node = self.node(stream)?;
        let is_ours = device.is_none_or(Taps::<ProcessTaps>::is_sink);
        if node.stream_direction() != Some(Direction::Playback) || !is_ours {
            return Err(RoutingError::unsupported(
                "moving an application to another device",
                "macOS has no interface for it: move it to a mixer channel, or choose the device in \
                 the application",
            ));
        }
        let pid = node.app.process_id;
        let pid = pid.ok_or_else(|| RoutingError::NotFound(format!("the process of {stream}")))?;
        let is_there = self.taps.lock().assign(pid, device)?;
        self.refresh()?;
        Ok(match is_there {
            true => MoveOutcome::Moved,
            false => MoveOutcome::Pending,
        })
    }

    fn copy_streams(&self, device: NodeId, streams: &[NodeId]) -> Result<()> {
        let graph = self.live.get();
        let processes = streams.iter().filter_map(|stream| graph.node(*stream));
        let processes = processes.filter_map(|stream| stream.app.process_id);
        self.taps.lock().copy(device, processes.collect())?;
        self.refresh().map(drop)
    }

    fn device_problem(&self, device: NodeId) -> Option<RoutingError> {
        self.taps.lock().problem_of(device)
    }

    fn set_volume(&self, node: NodeId, level: f32) -> Result<()> {
        let level = check_level(level, 1.0)?;
        let (device, scope, node) = self.volume_device(node)?;
        let mut addresses = elements(device, VOLUME, scope);
        addresses.retain(|a| settable(device, *a));
        if addresses.is_empty() {
            return Err(RoutingError::Invalid(format!(
                "{} has no volume that can be changed",
                node.label()
            )));
        }
        for address in addresses {
            set(device, address, level)?;
        }
        self.refresh().map(drop)
    }

    fn set_mute(&self, node: NodeId, muted: bool) -> Result<()> {
        let (device, scope, node) = self.volume_device(node)?;
        let mut addresses = elements(device, MUTE, scope);
        addresses.retain(|a| settable(device, *a));
        if addresses.is_empty() {
            return Err(RoutingError::Invalid(format!(
                "{} cannot be muted; set its volume to 0 instead",
                node.label()
            )));
        }
        for address in addresses {
            set(device, address, u32::from(muted))?;
        }
        self.refresh().map(drop)
    }

    fn set_default(&self, direction: Direction, name: Option<&str>) -> Result<()> {
        let name = name.ok_or_else(|| {
            RoutingError::Invalid("macOS always has a default device; choose one".to_owned())
        })?;
        let graph = self.snapshot()?;
        let device = graph
            .device(direction, name)
            .ok_or_else(|| RoutingError::NotFound(format!("the audio device {name}")))?;
        if direction == Direction::Playback {
            let is_ours = Taps::<ProcessTaps>::is_sink(device.id);
            // Every application plays into the output through a tap, on whatever is the default.
            self.taps.lock().set_default(is_ours.then_some(device.id))?;
            if is_ours {
                return self.refresh().map(drop);
            }
        }
        let selector = match direction {
            Direction::Playback => DEFAULT_OUTPUT,
            Direction::Recording => DEFAULT_INPUT,
        };
        set(
            SYSTEM,
            Address::global(selector),
            device_object(device.id)?.0,
        )?;
        // The change is carried out by another process.
        let applied = |g: &Graph| (g.defaults.get(direction) == Some(&device.name)).then_some(());
        for _ in 0..20 {
            if applied(&*self.refresh()?).is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(RoutingError::NotApplied(format!(
            "{} did not become the default",
            device.label()
        )))
    }
}

/// Reads the graph, and tells `events` if there is something new about the permission for taps.
fn read_graph(taps: &Mutex<Taps<ProcessTaps>>, events: &Bus<GraphEvent>) -> Result<Graph> {
    let mut graph = Graph {
        has_session_manager: true,
        ..Graph::default()
    };
    for device in get_ids(SYSTEM, Address::global(DEVICES))? {
        // A device may be unplugged while it is looked at.
        match device_nodes(device) {
            Ok(nodes) => graph.nodes.extend(nodes.into_iter().map(|n| (n.id, n))),
            Err(error) => log::debug!("skipping audio device {device}: {error}"),
        }
    }
    for (direction, selector) in [
        (Direction::Playback, DEFAULT_OUTPUT),
        (Direction::Recording, DEFAULT_INPUT),
    ] {
        let device = get::<u32>(SYSTEM, Address::global(selector)).ok();
        let node = device.and_then(|d| graph.node(device_side(d, direction)));
        let name = node.map(|n| n.name.clone());
        graph.defaults.set(direction, name.clone());
        graph.configured_defaults.set(direction, name);
    }
    // macOS 14.2 and newer.
    let mut processes = Vec::new();
    if has(SYSTEM, Address::global(PROCESSES)) {
        for process in get_ids(SYSTEM, Address::global(PROCESSES))? {
            let Ok(pid) = get::<i32>(process, Address::global(PROCESS_PID)) else {
                continue;
            };
            let Ok(pid) = u32::try_from(pid) else {
                continue;
            };
            let object = process;
            processes.push(AudioProcess { object, pid });
            for node in process_nodes(process, pid) {
                graph.nodes.insert(node.id, node);
            }
        }
    }
    let mut taps = taps.lock();
    if taps.follow(processes) {
        events.publish(GraphEvent::ProblemsChanged);
    }
    taps.show(&mut graph);
    Ok(graph)
}

/// The nodes of a device: one for each side that has streams.
fn device_nodes(device: ObjectId) -> Result<Vec<Node>> {
    let mut nodes = Vec::new();
    for (side, class) in [
        (Direction::Playback, NodeClass::Sink),
        (Direction::Recording, NodeClass::Source),
    ] {
        let scope = scope(side);
        if get_ids(device, Address::scoped(STREAMS, scope))?.is_empty() {
            continue;
        }
        let mut node = Node::new(device_side(device, side), class);
        node.name = get_string(device, UID)?;
        // How this program reads a tap. In the graph the outputs of `taps` stand for them.
        if tap::is_tap(&node.name) {
            return Ok(Vec::new());
        }
        node.description = get_string(device, NAME)?;
        node.owner = owner_of(&node.name);
        let transport = get::<u32>(device, Address::global(TRANSPORT)).unwrap_or(0);
        node.is_virtual = matches!(transport, TRANSPORT_VIRTUAL | TRANSPORT_AGGREGATE)
            || virtual_product(&node.description).is_some();
        node.state = match get::<u32>(device, Address::global(IS_RUNNING)) {
            Ok(0) => NodeState::Idle,
            Ok(_) => NodeState::Running,
            Err(_) => NodeState::Unknown,
        };
        let levels = elements(device, VOLUME, scope).into_iter();
        let levels = levels.filter_map(|a| get::<f32>(device, a).ok());
        node.volume = levels.reduce(f32::max).map(|level| {
            let mut mutes = elements(device, MUTE, scope).into_iter().peekable();
            let has_mute = mutes.peek().is_some();
            let muted = has_mute && mutes.all(|a| get::<u32>(device, a).is_ok_and(|m| m != 0));
            Volume { level, muted }
        });
        nodes.push(node);
    }
    Ok(nodes)
}

/// The owner in the UID of a device of ours.
fn owner_of(uid: &str) -> Option<OwnerTag> {
    let (owner, _) = uid.strip_prefix(UID_PREFIX)?.split_once('/')?;
    owner.parse().ok()
}

/// An application that uses audio: a node for each direction in use.
fn process_nodes(process: ObjectId, pid: u32) -> Vec<Node> {
    let bundle = get_string(process, PROCESS_BUNDLE).unwrap_or_default();
    let binary = process_name(pid).unwrap_or_default();
    let path = process_path(pid);
    let app = path.as_deref().and_then(app_in).map(str::to_owned);
    let directions = [
        (
            NodeClass::PlaybackStream,
            PROCESS_RUNNING_OUTPUT,
            Direction::Playback,
        ),
        (
            NodeClass::RecordingStream,
            PROCESS_RUNNING_INPUT,
            Direction::Recording,
        ),
    ];
    let running = |selector| get::<u32>(process, Address::global(selector)).unwrap_or(0) != 0;
    directions
        .into_iter()
        .filter(|(_, selector, ..)| running(*selector))
        .map(|(class, _, direction)| {
            let mut node = Node::new(process_node(process, direction), class);
            node.name = format!("{bundle}:{pid}");
            node.app.process_id = Some(pid);
            node.app.binary.clone_from(&binary);
            node.app.app_id = Some(bundle.clone()).filter(|bundle| !bundle.is_empty());
            node.app.program = path.as_ref().map(PathBuf::from);
            node.app.name = match &app {
                Some(app) => app.clone(),
                None if binary.is_empty() => bundle.clone(),
                None => binary.clone(),
            };
            node.description.clone_from(&node.app.name);
            node.state = NodeState::Running;
            let devices = get_ids(process, Address::scoped(PROCESS_DEVICES, scope(direction)));
            let device = devices.unwrap_or_default().first().copied();
            node.attached_to = device.map(|d| device_side(d, direction));
            node
        })
        .collect()
}

/// The name of the application that the program at `path` belongs to. Browsers play sound in a
/// helper, which is an application inside of theirs.
fn app_in(path: &str) -> Option<&str> {
    // Safari and everything else that shows web pages with WebKit play through this one.
    if path.contains("/WebKit.framework/") {
        return Some("Safari");
    }
    path.split('/').find_map(|part| part.strip_suffix(".app"))
}

pub(crate) fn process_path(pid: u32) -> Option<String> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer has the size it is said to have.
    let len = unsafe {
        libc::proc_pidpath(
            pid.try_into().ok()?,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    let len = usize::try_from(len).ok().filter(|len| *len > 0)?;
    Some(String::from_utf8_lossy(path.get(..len)?).into_owned())
}

pub(crate) fn process_name(pid: u32) -> Option<String> {
    let mut name = [0u8; 256];
    // SAFETY: the buffer has the size it is said to have.
    let len = unsafe {
        libc::proc_name(
            pid.try_into().ok()?,
            name.as_mut_ptr().cast(),
            name.len() as u32,
        )
    };
    let len = usize::try_from(len).ok().filter(|len| *len > 0)?;
    Some(String::from_utf8_lossy(name.get(..len)?).into_owned())
}

/// What the system says about a process. `None` if there is none, or if it is not told.
pub(crate) fn process_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let pid: libc::c_int = pid.try_into().ok()?;
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer has the size it is said to have.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    // SAFETY: filled completely, and it is made of numbers.
    (written == size).then(|| unsafe { info.assume_init() })
}

/// When it started, in microseconds.
pub(crate) fn start_of(info: &libc::proc_bsdinfo) -> u64 {
    info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec
}

/// When a process started, in microseconds; `Some(0)` if it exists but does not tell.
pub(crate) fn process_start(pid: u32) -> Option<u64> {
    if let Some(info) = process_info(pid) {
        return Some(start_of(&info));
    }
    // SAFETY: signal 0 only asks whether the process exists.
    let exists = unsafe { libc::kill(pid.try_into().ok()?, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    exists.then_some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owners_in_uids() {
        let owner = OwnerTag::current("rizzy-deck");
        let uid = format!("{UID_PREFIX}{owner}/multi/output");
        assert_eq!(owner_of(&uid), Some(owner));
        assert_eq!(owner_of("BlackHole2ch_UID"), None);
        assert!(process_start(std::process::id()).is_some_and(|t| t > 0));
    }

    #[test]
    fn helpers_belong_to_their_application() {
        let helper = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome \
                      Framework.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Helper";
        assert_eq!(app_in(helper), Some("Google Chrome"));
        assert_eq!(app_in("/usr/bin/afplay"), None);
    }

    #[test]
    fn ids_do_not_collide() {
        let playing = process_node(5, Direction::Playback);
        assert_ne!(playing, process_node(5, Direction::Recording));
        assert_eq!(split_side(playing), None);
        assert!(!Taps::<ProcessTaps>::is_sink(playing));
        assert!(!Taps::<ProcessTaps>::is_sink(device_side(
            5,
            Direction::Recording
        )));
    }

    #[test]
    fn each_side_has_its_scope() {
        let scope_of = |side| {
            let (object, side) = device_object(device_side(9, side)).unwrap();
            (object, scope(side))
        };
        assert_eq!(scope_of(Direction::Playback), (9, SCOPE_OUTPUT));
        assert_eq!(scope_of(Direction::Recording), (9, SCOPE_INPUT));
    }

    #[test]
    #[ignore = "needs audio devices"]
    fn the_graph_can_be_read() {
        let backend = CoreAudio::open("test").unwrap();
        assert!(!backend.snapshot().unwrap().nodes.is_empty());
    }
}
