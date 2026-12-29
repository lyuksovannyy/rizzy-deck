//! Windows 10 and 11, through WASAPI. Not run on this OS yet; type-checked for
//! `x86_64-pc-windows-gnu`.
//!
//! # Virtual devices
//!
//! An audio endpoint on Windows comes from a kernel driver, and drivers must be signed by
//! Microsoft. A program cannot create one, so [`create_device`](RoutingBackend::create_device) is
//! `Unsupported` and says what to install. Installed cables (VB-CABLE with its packs A+B
//! and C+D, Hi-Fi Cable, Steam Streaming, Virtual Audio Cable) are found by their names, and an output and
//! an input of any other product when the user marks them as a cable
//! ([`RoutingConfig::cables`](crate::RoutingConfig::cables)). VoiceMeeter, Elgato Wave Link and others that
//! need their own application are recognized, but used only when they are marked. The
//! [`Router`](crate::Router) uses one cable as the deck's microphone: the mixer plays into its output
//! ("CABLE Input") and applications record from its input ("CABLE Output"). A second cable becomes
//! the stream output, and routes take what is left. Channels use the devices chosen in the settings.
//!
//! A cable whose ends run in different formats, or not in that of the mixer, converts what passes it. So
//! the graph has the format of each device ([`Node::format`]), and the version of the driver of VB-CABLE
//! ([`Node::driver_version`]), for
//! [`VirtualCable::format_advice`](crate::VirtualCable::format_advice) and
//! [`VirtualCable::driver_advice`](crate::VirtualCable::driver_advice).
//!
//! # Moving applications
//!
//! "App volume and device preferences" in the Windows settings stores an output and an input for
//! each application. The settings page does that through the activation factory
//! `Windows.Media.Internal.AudioPolicyConfig`, which is not documented. This backend uses the same
//! interface, as EarTrumpet and others have done since Windows 10 1803. The consequences:
//!
//! - It may change with any Windows update. It did in 21H2, so both known versions are tried, and
//!   without either the capability is off.
//! - The choice is for the process, not for a stream: every stream of the same direction moves.
//! - Windows remembers it for the executable, until it is reset. Moving back (`None`) does that.
//! - Sessions belong to one endpoint, so a moved application has a new session, with another node id.
//!   The router remembers its moves by process. It cannot take back the move of a process that has
//!   no session at that time.
//! - Applications that open a device by name rather than the default one ignore it.
//!
//! # Routes
//!
//! Endpoints cannot be connected to each other, so the application carries the sound of a route
//! ([`CarryJob`](crate::CarryJob)): it records the source, with process loopback for an
//! application, and plays it to the output or into a spare virtual cable. The application that is
//! to hear the route is moved to the input of that cable, like above. Not run on this OS yet.
//!
//! # Default devices
//!
//! Changing the default device has no documented interface either. `IPolicyConfig` is what the
//! control panel uses and has been the same since Windows 7. [`RoutingBackend::set_default`] sets
//! the console and multimedia roles. The communications role, which calls use, is a default of its
//! own: [`RoutingBackend::set_default_call_microphone`]. Windows always has a default chosen, so [`Graph::configured_defaults`] is the same as [`Graph::defaults`], and there is no
//! way back to "no choice".
//!
//! # Volumes
//!
//! Per-application volume and mute are those of the volume mixer (WASAPI audio sessions). They
//! range up to 100 percent. An application that never played anything has no session yet.
//!
//! # Changes
//!
//! Sessions, devices, volumes and defaults each have their own callback interface, and moved
//! sessions report nothing. The graph is polled instead, about once a second.

mod driver;

use crate::backend::{GraphEvent, MoveOutcome, RoutingBackend, check_level};
use crate::device::{Capabilities, DeviceSpec, VirtualDevice, virtual_product};
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Node, NodeClass, NodeId, NodeState, PortId, Volume};
use crate::live::{LiveGraph, Poller};
use deck_core::media::AudioFormat;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use undocumented::{IPolicyConfig, IPolicyFactory21H2, IPolicyFactoryDownlevel};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, FILETIME, S_OK};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, PKEY_AudioEngine_DeviceFormat, WAVEFORMATEX, eAll,
    eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CO_MTA_USAGE_COOKIE, CoCreateInstance, CoDecrementMTAUsage, CoIncrementMTAUsage,
    CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows_core::{GUID, HSTRING, Interface, PCWSTR, PWSTR};

/// What the devices of VB-CABLE have in their names, but not those of its packs A+B and C+D.
const VB_CABLE: &str = "vb-audio virtual cable";
const POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// How long an application may take to open the new device.
const MOVE_TIMEOUT: Duration = Duration::from_secs(2);

/// The WASAPI backend.
pub struct Wasapi {
    live: Arc<LiveGraph>,
    can_move: bool,
    _poller: Poller,
    _com: ComApartment,
}

/// Keeps COM's multithreaded apartment alive, so that every thread that has not chosen another one
/// can make calls.
struct ComApartment(CO_MTA_USAGE_COOKIE);

// SAFETY: the cookie is a token without ties to a thread; the documentation allows releasing it
// from any.
unsafe impl Send for ComApartment {}
// SAFETY: as above; a shared reference gives access to nothing.
unsafe impl Sync for ComApartment {}

impl ComApartment {
    fn enter() -> Result<Self> {
        // SAFETY: no preconditions.
        let cookie = unsafe { CoIncrementMTAUsage() };
        cookie.map(Self).map_err(os("CoIncrementMTAUsage"))
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: the cookie comes from CoIncrementMTAUsage and is released once.
        if let Err(error) = unsafe { CoDecrementMTAUsage(self.0) } {
            log::debug!("CoDecrementMTAUsage: {error}");
        }
    }
}

fn os(call: &'static str) -> impl Fn(windows_core::Error) -> RoutingError {
    move |error| RoutingError::Os {
        call,
        message: error.to_string(),
    }
}

impl Wasapi {
    /// Connects to the audio service. Windows has no devices to tag, so the namespace is not used.
    pub fn open(namespace: &str) -> Result<Self> {
        let _ = namespace;
        let com = ComApartment::enter()?;
        let live = Arc::new(LiveGraph::default());
        live.update(read_graph)?;
        let poller = Poller::start(live.clone(), POLL_INTERVAL, read_graph).map_err(|e| {
            RoutingError::Os {
                call: "spawn",
                message: e.to_string(),
            }
        })?;
        let factory = policy_factory();
        if let Err(error) = &factory {
            log::warn!("applications cannot be moved: {error}");
        }
        Ok(Self {
            live,
            can_move: factory.is_ok(),
            _poller: poller,
            _com: com,
        })
    }

    fn node(&self, id: NodeId) -> Result<Node> {
        let graph = self.snapshot()?;
        let node = graph.node(id).cloned();
        node.ok_or_else(|| RoutingError::NotFound(format!("audio node {id}")))
    }

    fn refresh(&self) {
        if let Err(error) = self.live.update(read_graph) {
            log::warn!("cannot read the audio graph: {error}");
        }
    }

    /// Runs `change` with the volume of a device or an application.
    fn with_volume(
        &self,
        id: NodeId,
        device: impl Fn(&IAudioEndpointVolume) -> windows_core::Result<()>,
        session: impl Fn(&ISimpleAudioVolume) -> windows_core::Result<()>,
    ) -> Result<()> {
        let mut found = false;
        let mut failure = Ok(());
        visit(|entry| {
            match entry {
                Entry::Device {
                    id: name,
                    device: d,
                } if node_id(name) == id => {
                    found = true;
                    // SAFETY: a plain COM call on a live interface.
                    let volume = unsafe { d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) };
                    failure = volume.and_then(|v| device(&v));
                }
                Entry::Session {
                    id: name,
                    session: s,
                    ..
                } if node_id(name) == id => {
                    found = true;
                    failure = s.cast::<ISimpleAudioVolume>().and_then(|v| session(&v));
                }
                _ => {}
            }
            Ok(())
        })?;
        failure.map_err(os("changing the volume"))?;
        self.refresh();
        if found {
            Ok(())
        } else {
            Err(RoutingError::NotFound(format!("audio node {id}")))
        }
    }
}

fn no_driver(what: &str) -> RoutingError {
    RoutingError::unsupported(
        what,
        "Windows needs a virtual cable for this. VB-CABLE is one, and its packs A+B and C+D add two \
         each (https://vb-audio.com/Cable/); restart after installing them. You can also mark the \
         output and the input of another product as a cable under App Router, Apps",
    )
}

fn no_links() -> RoutingError {
    RoutingError::unsupported(
        "linking single channels of audio devices",
        "Windows does not expose its audio graph; move the application instead, or install \
         VoiceMeeter from https://vb-audio.com/Voicemeeter/ to combine devices",
    )
}

impl RoutingBackend for Wasapi {
    fn name(&self) -> &'static str {
        "WASAPI"
    }

    fn capabilities(&self) -> Capabilities {
        let mut notes = Vec::new();
        if self.can_move {
            notes.push(
                "Moving an application moves everything it plays, and Windows remembers it. \
                 Applications with their own device setting may ignore it."
                    .to_owned(),
            );
        }
        Capabilities {
            move_playback: self.can_move,
            move_recording: self.can_move,
            moves_whole_process: true,
            stream_volume: true,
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
        read_graph()
    }

    fn subscribe(&self) -> flume::Receiver<GraphEvent> {
        self.live.events.subscribe()
    }

    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice> {
        Err(no_driver(&format!("creating {:?}", spec.description)))
    }

    fn remove_device(&self, device: &VirtualDevice) -> Result<()> {
        let name = &device.spec.description;
        Err(no_driver(&format!("removing {name:?}")))
    }

    fn reclaim_stale(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn link_ports(&self, _: PortId, _: PortId) -> Result<()> {
        Err(no_links())
    }

    fn unlink_ports(&self, _: PortId, _: PortId) -> Result<()> {
        Err(no_links())
    }

    /// Moves everything the process plays or records; see the module documentation.
    fn move_stream(&self, stream: NodeId, device: Option<NodeId>) -> Result<MoveOutcome> {
        let node = self.node(stream)?;
        let direction = node
            .stream_direction()
            .ok_or_else(|| RoutingError::Invalid(format!("{} is not a stream", node.label())))?;
        let Some(process_id) = node.app.process_id else {
            let label = node.label();
            return Err(RoutingError::Invalid(format!("{label} cannot be moved")));
        };
        let factory = policy_factory().map_err(|error| {
            RoutingError::unsupported(
                "moving an application to another device",
                format!(
                    "this version of Windows does not offer it ({error}); use Settings > System > \
                     Sound > Volume mixer"
                ),
            )
        })?;
        let device = device.map(|id| self.node(id)).transpose()?;
        let fits = |device: &Node| match direction {
            Direction::Playback => device.is_sink(),
            Direction::Recording => device.is_source(),
        };
        if let Some(device) = device.as_ref().filter(|d| !fits(d)) {
            return Err(RoutingError::Invalid(format!(
                "{} cannot be moved to {}",
                node.label(),
                device.label()
            )));
        }
        let set = |endpoint: Option<&str>| {
            let endpoint = endpoint.map(|id| HSTRING::from(pack_device_id(id, direction)));
            factory.set(process_id, direction, endpoint.as_ref())
        };
        set(device.as_ref().map(|d| d.name.as_str()))
            .map_err(os("SetPersistedDefaultAudioEndpoint"))?;
        let Some(device) = device else {
            self.refresh();
            return Ok(MoveOutcome::Moved);
        };
        let deadline = Instant::now() + MOVE_TIMEOUT;
        loop {
            let graph = self.live.update(read_graph)?;
            let moved = graph
                .streams(direction)
                .any(|s| s.app.process_id == Some(process_id) && s.attached_to == Some(device.id));
            if moved {
                return Ok(MoveOutcome::Moved);
            }
            // A silent application opens the new device when it plays again.
            if node.state != NodeState::Running {
                return Ok(MoveOutcome::Pending);
            }
            if Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        set(node.target.as_deref()).map_err(os("SetPersistedDefaultAudioEndpoint"))?;
        Err(RoutingError::NotApplied(format!(
            "{} did not move to {}: it probably picks its device itself, so change it in the \
             application's settings",
            node.label(),
            device.label()
        )))
    }

    fn set_volume(&self, node: NodeId, level: f32) -> Result<()> {
        let level = check_level(level, 1.0)?;
        self.with_volume(
            node,
            // SAFETY: a plain COM call on a live interface; the event context may be null.
            |v| unsafe { v.SetMasterVolumeLevelScalar(level, std::ptr::null()) },
            // SAFETY: as above.
            |v| unsafe { v.SetMasterVolume(level, std::ptr::null()) },
        )
    }

    fn set_mute(&self, node: NodeId, muted: bool) -> Result<()> {
        self.with_volume(
            node,
            // SAFETY: a plain COM call on a live interface; the event context may be null.
            |v| unsafe { v.SetMute(muted, std::ptr::null()) },
            // SAFETY: as above.
            |v| unsafe { v.SetMute(muted, std::ptr::null()) },
        )
    }

    fn set_default(&self, direction: Direction, name: Option<&str>) -> Result<()> {
        let name = name.ok_or_else(|| {
            RoutingError::Invalid("Windows always has a default device; choose one".to_owned())
        })?;
        self.set_roles(direction, name, &[eConsole, eMultimedia])
    }

    fn default_call_microphone(&self) -> Option<String> {
        default_endpoint(&enumerator().ok()?, eCapture, eCommunications)
    }

    fn set_default_call_microphone(&self, name: &str) -> Result<()> {
        self.set_roles(Direction::Recording, name, &[eCommunications])
    }
}

impl Wasapi {
    /// Makes a device the default one for some of the roles.
    fn set_roles(&self, direction: Direction, name: &str, roles: &[ERole]) -> Result<()> {
        let graph = self.snapshot()?;
        let device = graph
            .device(direction, name)
            .ok_or_else(|| RoutingError::NotFound(format!("the audio device {name}")))?;
        // SAFETY: a class id and an interface that belong together.
        let config: IPolicyConfig =
            unsafe { CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }
                .map_err(os("CoCreateInstance(PolicyConfigClient)"))?;
        let id = HSTRING::from(&device.name);
        for role in roles {
            // SAFETY: the string outlives the call, and the signature is the one the control panel
            // has used since Windows 7.
            unsafe { config.SetDefaultEndpoint(PCWSTR(id.as_ptr()), role.0) }
                .ok()
                .map_err(os("SetDefaultEndpoint"))?;
        }
        self.refresh();
        Ok(())
    }
}

/// The id of the default device for a role. `None` if there is no device at all.
fn default_endpoint(devices: &IMMDeviceEnumerator, flow: EDataFlow, role: ERole) -> Option<String> {
    // SAFETY: plain COM calls on live interfaces; `take_string` frees the string.
    let id = unsafe {
        devices
            .GetDefaultAudioEndpoint(flow, role)
            .and_then(|device| device.GetId())
    };
    id.ok().map(take_string)
}

/// A device or a session, as [`visit`] finds them.
enum Entry<'a> {
    Device {
        id: &'a str,
        device: &'a IMMDevice,
    },
    Session {
        id: &'a str,
        endpoint: &'a str,
        session: &'a IAudioSessionControl2,
    },
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: a class id and an interface that belong together.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(os("CoCreateInstance(MMDeviceEnumerator)"))
}

/// Visits every active device, each followed by its sessions. A device or session that disappears
/// meanwhile is skipped.
fn visit(mut visitor: impl FnMut(Entry<'_>) -> windows_core::Result<()>) -> Result<()> {
    // SAFETY: a plain COM call on a live interface.
    let devices = unsafe { enumerator()?.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE) }
        .map_err(os("EnumAudioEndpoints"))?;
    // SAFETY: as above.
    let count = unsafe { devices.GetCount() }.map_err(os("IMMDeviceCollection::GetCount"))?;
    for index in 0..count {
        let result = (|| {
            // SAFETY: as above; the index is checked by the collection.
            let device = unsafe { devices.Item(index) }?;
            // SAFETY: as above; `take_string` frees the string.
            let id = take_string(unsafe { device.GetId() }?);
            visitor(Entry::Device {
                id: &id,
                device: &device,
            })?;
            // SAFETY: as above.
            let sessions = unsafe {
                let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
                manager.GetSessionEnumerator()?
            };
            // SAFETY: as above.
            for index in 0..unsafe { sessions.GetCount() }? {
                // SAFETY: as above.
                let session = unsafe { sessions.GetSession(index) }?;
                let session: IAudioSessionControl2 = session.cast()?;
                // SAFETY: as above.
                if unsafe { session.GetState() }? == AudioSessionStateExpired {
                    continue;
                }
                // SAFETY: as above; `take_string` frees the string.
                let instance = take_string(unsafe { session.GetSessionInstanceIdentifier() }?);
                visitor(Entry::Session {
                    id: &instance,
                    endpoint: &id,
                    session: &session,
                })?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            let error: windows_core::Error = error;
            log::debug!("skipping an audio device: {error}");
        }
    }
    Ok(())
}

fn read_graph() -> Result<Graph> {
    let factory = policy_factory().ok();
    let mut graph = Graph {
        has_session_manager: true,
        ..Graph::default()
    };
    visit(|entry| {
        let node = match entry {
            Entry::Device { id, device } => device_node(id, device)?,
            Entry::Session {
                id,
                endpoint,
                session,
            } => {
                let endpoint = node_id(endpoint);
                let is_sink = graph.nodes.get(&endpoint).is_some_and(Node::is_sink);
                session_node(id, endpoint, is_sink, session, factory.as_ref())?
            }
        };
        graph.nodes.insert(node.id, node);
        Ok(())
    })?;
    let devices = enumerator()?;
    for (direction, flow) in [
        (Direction::Playback, eRender),
        (Direction::Recording, eCapture),
    ] {
        let id = default_endpoint(&devices, flow, eMultimedia);
        graph.defaults.set(direction, id.clone());
        graph.configured_defaults.set(direction, id);
    }
    Ok(graph)
}

fn device_node(id: &str, device: &IMMDevice) -> windows_core::Result<Node> {
    // Endpoint ids tell the direction: "{0.0.0.00000000}.{guid}" plays, "{0.0.1...}" records.
    let is_source = id.starts_with("{0.0.1.");
    let class = if is_source {
        NodeClass::Source
    } else {
        NodeClass::Sink
    };
    let mut node = Node::new(node_id(id), class);
    node.name = id.to_owned();
    // SAFETY: plain COM calls on live interfaces. The variant frees itself, and `take_string` the
    // string.
    let format = unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        let name = store.GetValue(&PKEY_Device_FriendlyName)?;
        node.description = take_string(PropVariantToStringAlloc(&name)?);
        store.GetValue(&PKEY_AudioEngine_DeviceFormat)
    };
    node.format = format.ok().and_then(|format| audio_format(&format));
    if node.description.to_lowercase().contains(VB_CABLE) {
        node.driver_version = driver::version();
    }
    node.is_virtual = virtual_product(&node.description).is_some();
    // SAFETY: as above.
    let volume = unsafe {
        device
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .and_then(|v| Ok((v.GetMasterVolumeLevelScalar()?, v.GetMute()?)))
    };
    node.volume = volume.ok().map(|(level, muted)| Volume {
        level,
        muted: muted.as_bool(),
    });
    Ok(node)
}

/// The rate and the channels in a property that holds a `WAVEFORMATEX`. That is the format chosen for the
/// device in the sound settings. The mix format of its audio engine has the same rate and channels, and
/// would take an audio client for each device every second.
fn audio_format(value: &PROPVARIANT) -> Option<AudioFormat> {
    // SAFETY: the type says which part of the union is set. The bytes belong to `value`, their number is
    // checked, and the struct in them may be at any address and is valid with any content.
    let format = unsafe {
        let value = &value.Anonymous.Anonymous;
        if value.vt != VT_BLOB {
            return None;
        }
        let blob = value.Anonymous.blob;
        if blob.pBlobData.is_null() || (blob.cbSize as usize) < size_of::<WAVEFORMATEX>() {
            return None;
        }
        blob.pBlobData.cast::<WAVEFORMATEX>().read_unaligned()
    };
    let (rate, channels) = (format.nSamplesPerSec, format.nChannels);
    (rate > 0 && channels > 0).then(|| AudioFormat::new(rate, channels))
}

fn session_node(
    id: &str,
    endpoint: NodeId,
    is_playback: bool,
    session: &IAudioSessionControl2,
    factory: Option<&PolicyFactory>,
) -> windows_core::Result<Node> {
    let class = if is_playback {
        NodeClass::PlaybackStream
    } else {
        NodeClass::RecordingStream
    };
    let mut node = Node::new(node_id(id), class);
    node.name = id.to_owned();
    node.attached_to = Some(endpoint);
    // SAFETY: plain COM calls on live interfaces; `take_string` frees the string.
    unsafe {
        node.state = if session.GetState()? == AudioSessionStateActive {
            NodeState::Running
        } else {
            NodeState::Idle
        };
        node.media_name = session
            .GetDisplayName()
            .map(take_string)
            .unwrap_or_default();
        let volume: ISimpleAudioVolume = session.cast()?;
        node.volume = Some(Volume {
            level: volume.GetMasterVolume()?,
            muted: volume.GetMute()?.as_bool(),
        });
    }
    // SAFETY: as above.
    if unsafe { session.IsSystemSoundsSession() } == S_OK {
        node.app.name = "System Sounds".to_owned();
    } else {
        // SAFETY: as above. A session shared by several processes has no single id.
        let process_id = unsafe { session.GetProcessId() }
            .ok()
            .filter(|pid| *pid != 0);
        node.app.process_id = process_id;
        node.app.program = process_id.and_then(process_path).map(PathBuf::from);
        let file = node.app.program.as_deref().and_then(Path::file_name);
        node.app.binary = file.map_or_else(String::new, |file| file.to_string_lossy().into_owned());
        let binary = &node.app.binary;
        node.app.name = match binary.get(..binary.len().saturating_sub(4)) {
            Some(stem) if binary.to_ascii_lowercase().ends_with(".exe") => stem.to_owned(),
            _ => binary.clone(),
        };
        let direction = match is_playback {
            true => Direction::Playback,
            false => Direction::Recording,
        };
        node.target = factory
            .zip(process_id)
            .and_then(|(f, pid)| f.get(pid, direction));
    }
    node.description.clone_from(&node.app.name);
    Ok(node)
}

/// The file of the program that a process runs.
pub(crate) fn process_path(process_id: u32) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: the buffer is as long as `len` says, and the handle is closed right after its use.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?;
        let buffer = PWSTR(path.as_mut_ptr());
        let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buffer, &mut len);
        let _ = CloseHandle(process);
        result.ok()?;
    }
    Some(String::from_utf16_lossy(&path[..len as usize]))
}

/// When a process started, in units of 100 ns; `Some(0)` if it exists but does not tell.
pub(crate) fn process_start(process_id: u32) -> Option<u64> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut rest = [FILETIME::default(); 2];
    let [kernel, user] = &mut rest;
    // SAFETY: the pointers are valid for the call, and the handle is closed right after its use.
    let result = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?;
        let result = GetProcessTimes(process, &mut created, &mut exited, kernel, user);
        let _ = CloseHandle(process);
        result
    };
    if result.is_err() {
        return Some(0);
    }
    let number = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    // An ended process can still be opened while someone holds a handle to it.
    (number(exited) == 0).then_some(number(created))
}

/// Copies a string that COM allocated, and frees it.
fn take_string(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: COM returns a terminated string that the caller has to free with CoTaskMemFree.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const c_void));
        copy
    }
}

/// A number for an endpoint or session id (64-bit FNV-1a), the same in every snapshot.
fn node_id(id: &str) -> NodeId {
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    NodeId(hash)
}

const DEVICE_PREFIX: &str = r"\\?\SWD#MMDEVAPI#";

/// The interface class at the end of a device path: render or capture endpoints.
fn interface_class(direction: Direction) -> &'static str {
    match direction {
        Direction::Playback => "#{e6327cad-dcec-4949-ae8a-991e976a79d2}",
        Direction::Recording => "#{2eef81be-33fa-4800-9670-1cd474972c3f}",
    }
}

/// The form of an endpoint id that the policy factory takes.
fn pack_device_id(id: &str, direction: Direction) -> String {
    format!("{DEVICE_PREFIX}{id}{}", interface_class(direction))
}

/// The endpoint id within what the policy factory returns.
fn unpack_device_id(packed: &str) -> Option<&str> {
    let id = packed.get(DEVICE_PREFIX.len()..)?;
    let id = id.split('#').next()?;
    (!id.is_empty()).then_some(id)
}

/// `CPolicyConfigClient`, behind the sound control panel.
const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// COM interfaces that no metadata describes.
mod undocumented {
    // The tables have methods that are never called, with the names Windows gives them.
    #![allow(dead_code, non_snake_case)]

    use std::ffi::c_void;
    use windows_core::{HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR, interface};

    /// The interface of the sound control panel, the same since Windows 7. Only the method in use has
    /// its real signature; the others keep the table in order and are never called.
    #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self) -> HRESULT;
        fn GetDeviceFormat(&self) -> HRESULT;
        fn ResetDeviceFormat(&self) -> HRESULT;
        fn SetDeviceFormat(&self) -> HRESULT;
        fn GetProcessingPeriod(&self) -> HRESULT;
        fn SetProcessingPeriod(&self) -> HRESULT;
        fn GetShareMode(&self) -> HRESULT;
        fn SetShareMode(&self) -> HRESULT;
        fn GetPropertyValue(&self) -> HRESULT;
        fn SetPropertyValue(&self) -> HRESULT;
        pub fn SetDefaultEndpoint(&self, device: PCWSTR, role: i32) -> HRESULT;
    }

    /// Declares one version of `Windows.Media.Internal.AudioPolicyConfig`'s factory. The versions
    /// differ only in their id. The methods before the ones in use are placeholders for the table: the
    /// three of `IInspectable`, then 19 about volume groups and chat applications.
    macro_rules! policy_config_factory {
        ($name:ident, $id:literal) => {
            #[interface($id)]
            pub unsafe trait $name: IUnknown {
                fn GetIids(&self) -> HRESULT;
                fn GetRuntimeClassName(&self) -> HRESULT;
                fn GetTrustLevel(&self) -> HRESULT;
                fn add_CtxVolumeChange(&self) -> HRESULT;
                fn remove_CtxVolumeChanged(&self) -> HRESULT;
                fn add_RingerVibrateStateChanged(&self) -> HRESULT;
                fn remove_RingerVibrateStateChange(&self) -> HRESULT;
                fn SetVolumeGroupGainForId(&self) -> HRESULT;
                fn GetVolumeGroupGainForId(&self) -> HRESULT;
                fn GetActiveVolumeGroupForEndpointId(&self) -> HRESULT;
                fn GetVolumeGroupsForEndpoint(&self) -> HRESULT;
                fn GetCurrentVolumeContext(&self) -> HRESULT;
                fn SetVolumeGroupMuteForId(&self) -> HRESULT;
                fn GetVolumeGroupMuteForId(&self) -> HRESULT;
                fn SetRingerVibrateState(&self) -> HRESULT;
                fn GetRingerVibrateState(&self) -> HRESULT;
                fn SetPreferredChatApplication(&self) -> HRESULT;
                fn ResetPreferredChatApplication(&self) -> HRESULT;
                fn GetPreferredChatApplication(&self) -> HRESULT;
                fn GetCurrentChatApplications(&self) -> HRESULT;
                fn add_ChatContextChanged(&self) -> HRESULT;
                fn remove_ChatContextChanged(&self) -> HRESULT;
                pub fn SetPersistedDefaultAudioEndpoint(
                    &self,
                    process_id: u32,
                    flow: i32,
                    role: i32,
                    device: *mut c_void,
                ) -> HRESULT;
                pub fn GetPersistedDefaultAudioEndpoint(
                    &self,
                    process_id: u32,
                    flow: i32,
                    role: i32,
                    device: *mut *mut c_void,
                ) -> HRESULT;
            }
        };
    }

    policy_config_factory!(IPolicyFactory21H2, "ab3d4648-e242-459f-b02f-541c70306324");
    policy_config_factory!(
        IPolicyFactoryDownlevel,
        "2a59116d-6c4f-45e0-a74f-707e3fef9258"
    );
}

/// The factory in the version this Windows has.
enum PolicyFactory {
    Current(IPolicyFactory21H2),
    Downlevel(IPolicyFactoryDownlevel),
}

fn policy_factory() -> windows_core::Result<PolicyFactory> {
    let class = HSTRING::from("Windows.Media.Internal.AudioPolicyConfig");
    // SAFETY: the function queries for the id of the requested interface, so an object with another
    // layout is an error rather than a wrong call.
    unsafe {
        RoGetActivationFactory(&class)
            .map(PolicyFactory::Current)
            .or_else(|_| RoGetActivationFactory(&class).map(PolicyFactory::Downlevel))
    }
}

fn data_flow(direction: Direction) -> EDataFlow {
    match direction {
        Direction::Playback => eRender,
        Direction::Recording => eCapture,
    }
}

impl PolicyFactory {
    /// Sets the device of a process, or with `None` lets it follow the default again.
    fn set(
        &self,
        process_id: u32,
        direction: Direction,
        device: Option<&HSTRING>,
    ) -> windows_core::Result<()> {
        // SAFETY: an HSTRING is a transparent wrapper of its handle. The copy is not dropped, and
        // the original outlives the call. A null handle is the empty string.
        let handle: *mut c_void = device.map_or(std::ptr::null_mut(), |device| unsafe {
            std::mem::transmute_copy(device)
        });
        let flow = data_flow(direction).0;
        let set = |role: ERole| {
            // SAFETY: the interface was obtained by its id, and the signature is the one EarTrumpet
            // uses for it.
            unsafe {
                match self {
                    Self::Current(f) => {
                        f.SetPersistedDefaultAudioEndpoint(process_id, flow, role.0, handle)
                    }
                    Self::Downlevel(f) => {
                        f.SetPersistedDefaultAudioEndpoint(process_id, flow, role.0, handle)
                    }
                }
            }
            .ok()
        };
        set(eMultimedia)?;
        set(eConsole)
    }

    /// The endpoint id a process was moved to.
    fn get(&self, process_id: u32, direction: Direction) -> Option<String> {
        let mut handle = std::ptr::null_mut();
        let flow = data_flow(direction).0;
        let role = eMultimedia.0;
        // SAFETY: as in `set`; the result goes to a valid pointer.
        let result = unsafe {
            match self {
                Self::Current(f) => {
                    f.GetPersistedDefaultAudioEndpoint(process_id, flow, role, &mut handle)
                }
                Self::Downlevel(f) => {
                    f.GetPersistedDefaultAudioEndpoint(process_id, flow, role, &mut handle)
                }
            }
        };
        // SAFETY: the callee passes ownership of the string, and null is the empty one.
        let packed: HSTRING = unsafe { std::mem::transmute(handle) };
        result.ok().ok()?;
        unpack_device_id(&packed.to_string()).map(str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_ids_are_packed_and_unpacked() {
        let id = "{0.0.0.00000000}.{aa-bb}";
        let packed = pack_device_id(id, Direction::Playback);
        assert_eq!(
            packed,
            r"\\?\SWD#MMDEVAPI#{0.0.0.00000000}.{aa-bb}#{e6327cad-dcec-4949-ae8a-991e976a79d2}"
        );
        assert_eq!(unpack_device_id(&packed), Some(id));
        assert_eq!(unpack_device_id(""), None);
    }

    #[test]
    fn a_format_is_read_from_its_property() {
        let mut format = WAVEFORMATEX {
            nChannels: 2,
            nSamplesPerSec: 44_100,
            ..Default::default()
        };
        let mut value = PROPVARIANT::default();
        assert_eq!(audio_format(&value), None);
        let mut set = |size: usize| {
            // SAFETY: writes plain fields of a union that is empty; `format` outlives its use.
            unsafe {
                let value = &mut *value.Anonymous.Anonymous;
                value.vt = VT_BLOB;
                value.Anonymous.blob.cbSize = size as u32;
                value.Anonymous.blob.pBlobData = (&raw mut format).cast();
            }
            audio_format(&value)
        };
        assert_eq!(set(4), None);
        let whole = set(size_of::<WAVEFORMATEX>());
        // The bytes are not COM's to free.
        std::mem::forget(value);
        assert_eq!(whole, Some(AudioFormat::new(44_100, 2)));
    }

    #[test]
    fn start_of_a_process() {
        let started = process_start(std::process::id());
        assert!(started.is_some_and(|t| t > 0));
        assert_eq!(started, process_start(std::process::id()));
    }

    #[test]
    #[ignore = "needs an audio service"]
    fn the_graph_can_be_read() {
        let backend = Wasapi::open("test").unwrap();
        assert!(!backend.snapshot().unwrap().nodes.is_empty());
    }
}
