//! Pretended devices: screens, a virtual camera, the audio system, and what macros reach.

use super::Opened;
use crate::services::state::lock;
use crate::services::{CameraBackend, CameraOutput, CameraSink, CaptureBackend, MacroSystem};
use deck_capture::{
    Capture, CaptureError, CaptureOptions, CaptureSource, CaptureStream, Size, SourceListing,
    SourceSpec, StreamEnder,
};
use deck_core::bus::Bus;
use deck_core::flume::Receiver;
use deck_core::media::{SourceInfo, VideoFrame};
use deck_core::paths::Paths;
use deck_macros::{ActionError, Exit, RunningProgram};
use deck_routing::{
    AppInfo, Capabilities, DeviceSpec, Direction, Graph, GraphEvent, MoveOutcome, Node, NodeClass,
    NodeId, NodeState, PortId, RoutingBackend, RoutingError, VirtualDevice, Volume,
};
use deck_vcam::{
    Availability, BackendInfo, BackendKind, CameraDevice, OutputFormat, Picture, Setup, VcamConfig,
    VcamError, VcamEvent, VcamStatus,
};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// The sources that a [`FakeScreens`] has at first: a screen, a window and a camera.
fn sources() -> Vec<CaptureSource> {
    let source = |id: &str, name: &str, spec: SourceSpec, (width, height)| CaptureSource {
        info: SourceInfo::new(id, spec.kind(), name).with_detail("Test"),
        spec,
        size: Some(Size::new(width, height)),
        formats: Vec::new(),
    };
    vec![
        source(
            "display:test",
            "Test Screen",
            SourceSpec::Display { id: "test".into() },
            (640, 360),
        ),
        source(
            "window:test",
            "Test Window",
            SourceSpec::Window {
                id: "test".into(),
                app: "test-app".into(),
                title: "Test Window".into(),
            },
            (320, 240),
        ),
        source(
            "camera:test",
            "Test Camera",
            SourceSpec::Camera { id: "test".into() },
            (320, 180),
        ),
    ]
}

struct Screens {
    sources: Vec<CaptureSource>,
    problems: Vec<CaptureError>,
    refused: Option<CaptureError>,
    opened: Vec<SourceSpec>,
    /// The ends of what was opened.
    enders: Vec<(SourceSpec, StreamEnder)>,
    forgotten: Vec<String>,
    /// The keys of pickers in which something was chosen.
    chosen: BTreeSet<String>,
    requests: usize,
}

/// Screens, windows and cameras that show a test pattern. A picker chooses at once. Clones share
/// them.
#[derive(Clone)]
pub struct FakeScreens {
    state: Arc<Mutex<Screens>>,
    real: Capture,
}

impl FakeScreens {
    pub(super) fn new(paths: &Paths) -> Self {
        Self {
            state: Arc::new(Mutex::new(Screens {
                sources: sources(),
                problems: Vec::new(),
                refused: None,
                opened: Vec::new(),
                enders: Vec::new(),
                forgotten: Vec::new(),
                chosen: BTreeSet::new(),
                requests: 0,
            })),
            real: Capture::new(paths),
        }
    }

    /// Replaces what is listed, and the problems with it, from the next
    /// [`Media::refresh`](crate::services::Media::refresh) on.
    pub fn list(&self, sources: Vec<CaptureSource>, problems: Vec<CaptureError>) {
        let mut state = lock(&self.state);
        state.sources = sources;
        state.problems = problems;
    }

    /// Makes every opening fail like this from now on, or work again with `None`. Closing the
    /// picker is [`CaptureError::Cancelled`].
    pub fn refuse(&self, error: Option<CaptureError>) {
        lock(&self.state).refused = error;
    }

    /// What was opened so far, in order.
    pub fn opened(&self) -> Vec<SourceSpec> {
        lock(&self.state).opened.clone()
    }

    /// Ends every open stream of a source, as when its window is closed or its camera unplugged.
    pub fn end(&self, spec: &SourceSpec, reason: CaptureError) {
        let mut state = lock(&self.state);
        for (_, ender) in state.enders.extract_if(.., |(own, _)| own == spec) {
            ender.end(reason.clone());
        }
    }

    /// Does what the desktop does when the user stops sharing: ends everything a picker chose, and
    /// forgets the choice.
    pub fn stop_sharing(&self) {
        let pickers: Vec<SourceSpec> = {
            let mut state = lock(&self.state);
            state.chosen.clear();
            let opened = state.enders.iter().map(|(spec, _)| spec);
            opened
                .filter(|spec| matches!(spec, SourceSpec::Picker { .. }))
                .cloned()
                .collect()
        };
        for spec in &pickers {
            self.end(spec, CaptureError::Stopped);
        }
    }

    /// How often the user was asked to let the application see the screen.
    pub fn requests(&self) -> usize {
        lock(&self.state).requests
    }

    /// The choices of pickers that were forgotten, by their key.
    pub fn forgotten(&self) -> Vec<String> {
        lock(&self.state).forgotten.clone()
    }
}

impl CaptureBackend for FakeScreens {
    fn sources(&self) -> SourceListing {
        let state = lock(&self.state);
        SourceListing {
            sources: state.sources.clone(),
            problems: state.problems.clone(),
        }
    }

    fn open(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        let size = {
            let mut state = lock(&self.state);
            if let Some(error) = &state.refused {
                return Err(error.clone());
            }
            let listed = state.sources.iter().find(|source| source.spec == *spec);
            let size = listed.map(|source| source.size.unwrap_or(Size::new(320, 180)));
            state.opened.push(spec.clone());
            if let SourceSpec::Picker { key, .. } = spec {
                state.chosen.insert(key.clone());
            }
            size
        };
        let shown = match (spec, size) {
            (_, Some(size)) => SourceSpec::TestPattern { size },
            (SourceSpec::Picker { .. }, None) => SourceSpec::TestPattern {
                size: Size::new(640, 360),
            },
            // These touch no device either.
            (
                SourceSpec::Image { .. }
                | SourceSpec::Color { .. }
                | SourceSpec::TestPattern { .. },
                None,
            ) => spec.clone(),
            (other, None) => return Err(CaptureError::NotFound(format!("{other:?}"))),
        };
        let stream = self.real.open(&shown, options)?;
        let ender = (spec.clone(), stream.ender());
        lock(&self.state).enders.push(ender);
        Ok(stream)
    }

    fn forget(&self, key: &str) -> Result<(), CaptureError> {
        let mut state = lock(&self.state);
        state.chosen.remove(key);
        state.forgotten.push(key.to_owned());
        Ok(())
    }

    fn remembers(&self, key: &str) -> bool {
        lock(&self.state).chosen.contains(key)
    }

    fn request_screens(&self) -> Result<(), String> {
        lock(&self.state).requests += 1;
        Ok(())
    }
}

#[derive(Default)]
struct Camera {
    refused: Option<String>,
    /// Listed as available all the same.
    is_unnoticed: bool,
    /// It needs a component of the program, as the one of Windows 11.
    is_component: bool,
    /// While it is on.
    config: Option<VcamConfig>,
    watchers: u32,
    frames: u64,
    last: Option<VideoFrame>,
}

/// A virtual camera that no program sees. Clones share it.
#[derive(Clone, Default)]
pub struct FakeCamera {
    state: Arc<Mutex<Camera>>,
    events: Bus<VcamEvent>,
}

impl FakeCamera {
    /// Whether it is on.
    pub fn is_open(&self) -> bool {
        lock(&self.state).config.is_some()
    }

    /// What it was turned on with last.
    pub fn config(&self) -> Option<VcamConfig> {
        lock(&self.state).config.clone()
    }

    /// How many pictures it got since it was turned on last.
    pub fn frames(&self) -> u64 {
        lock(&self.state).frames
    }

    /// The last picture it got.
    pub fn last_frame(&self) -> Option<VideoFrame> {
        lock(&self.state).last.clone()
    }

    /// Makes turning it on fail for this reason from now on, or work again with `None`.
    pub fn refuse(&self, reason: Option<&str>) {
        let mut state = lock(&self.state);
        state.refused = reason.map(str::to_owned);
        state.is_unnoticed = false;
    }

    /// Makes turning it on fail for this reason although it is listed as available, as when
    /// another program is faster.
    pub fn refuse_unnoticed(&self, reason: &str) {
        let mut state = lock(&self.state);
        state.refused = Some(reason.to_owned());
        state.is_unnoticed = true;
    }

    /// Makes it one that needs its component registered first.
    pub fn need_registration(&self) {
        let mut state = lock(&self.state);
        state.refused = Some("the camera component is not registered".into());
        state.is_unnoticed = false;
        state.is_component = true;
    }

    /// Makes this many programs watch it.
    pub fn watch(&self, programs: u32) {
        lock(&self.state).watchers = programs;
        self.events.publish(VcamEvent::Consumers(Some(programs)));
    }

    /// Ends it from outside, as when its device disappears.
    pub fn fail(&self, reason: &str) {
        self.events.publish(VcamEvent::Failed(reason.to_owned()));
    }
}

impl CameraBackend for FakeCamera {
    fn open(&self, config: VcamConfig) -> Result<Box<dyn CameraOutput>, VcamError> {
        let mut state = lock(&self.state);
        if let Some(reason) = &state.refused {
            return Err(VcamError::Unavailable {
                backend: BackendKind::PipeWire,
                reason: reason.clone(),
                setup: None,
            });
        }
        state.config = Some(config);
        state.frames = 0;
        state.last = None;
        Ok(Box::new(OpenCamera(self.clone())))
    }

    fn list(&self) -> Vec<BackendInfo> {
        let state = lock(&self.state);
        let availability = match &state.refused {
            _ if state.is_unnoticed => Availability::Available,
            None => Availability::Available,
            Some(reason) => Availability::Unavailable {
                reason: reason.clone(),
                setup: state.is_component.then(|| Setup {
                    summary: "Register it as administrator.".into(),
                    commands: vec!["regsvr32 camera.dll".into()],
                    files: Vec::new(),
                }),
            },
        };
        vec![BackendInfo {
            kind: if state.is_component {
                BackendKind::MediaFoundation
            } else {
                BackendKind::PipeWire
            },
            availability,
            devices: Vec::new(),
        }]
    }

    fn register(&self) -> Result<(), String> {
        let mut state = lock(&self.state);
        if !state.is_component {
            return Err("there is nothing to register".into());
        }
        state.refused = None;
        Ok(())
    }
}

struct OpenCamera(FakeCamera);

impl CameraOutput for OpenCamera {
    fn sink(&self) -> CameraSink {
        let camera = self.0.clone();
        Box::new(move |frame| {
            let mut state = lock(&camera.state);
            if state.config.is_none() {
                return Err(VcamError::Closed);
            }
            state.frames += 1;
            state.last = Some(frame);
            Ok(())
        })
    }

    fn status(&self) -> VcamStatus {
        let state = lock(&self.0.state);
        let config = state.config.clone().unwrap_or_default();
        VcamStatus {
            backend: BackendKind::PipeWire,
            device: CameraDevice {
                name: config.name,
                path: "/dev/null".into(),
                free: None,
                exclusive_caps: None,
            },
            format: OutputFormat::default(),
            width: config.width,
            height: config.height,
            fps: config.fps,
            consumers: Some(state.watchers),
            picture: if state.frames > 0 {
                Picture::Live
            } else {
                Picture::Placeholder
            },
            frames_received: state.frames,
            frames_written: state.frames,
            frames_skipped: 0,
            failure: None,
        }
    }

    fn events(&self) -> Receiver<VcamEvent> {
        self.0.events.subscribe()
    }
}

impl Drop for OpenCamera {
    fn drop(&mut self) {
        lock(&self.0.state).config = None;
    }
}

/// Programs that macros start end at once and are written down, and the screen has 1920 by 1080
/// pixels.
pub(super) struct FakeComputer(pub Opened);

impl MacroSystem for FakeComputer {
    fn run_program(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<Box<dyn RunningProgram>, ActionError> {
        let words = std::iter::once(program).chain(args.iter().map(String::as_str));
        self.0.write_down(words.collect::<Vec<_>>().join(" "));
        Ok(Box::new(Ended))
    }

    fn display_size(&self) -> Result<(u32, u32), ActionError> {
        Ok((1920, 1080))
    }
}

struct Ended;

impl RunningProgram for Ended {
    fn try_wait(&mut self) -> Result<Option<Exit>, ActionError> {
        Ok(Some(Exit { code: Some(0) }))
    }
}

struct Sound {
    graph: Graph,
    next: u64,
}

/// An audio system with speakers, a microphone, and applications that a test starts and stops.
/// Clones share it.
///
/// It is not among the back ends of [`Headless`](super::Headless), which leaves the routing off.
/// Set it for a page that shows applications:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # use rizzy_deck::services::headless::{FakeSound, Headless};
/// use rizzy_deck::services::Backends;
/// use std::sync::Arc;
///
/// # let folder = std::env::temp_dir().join(format!("rizzy-deck-doc-{}", std::process::id()));
/// let mut app = Headless::prepare(&folder)?;
/// let sound = FakeSound::default();
/// let system = sound.clone();
/// let backends = Backends {
///     routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
///     ..app.backends()
/// };
/// app.run(backends)?;
/// sound.play("Spotify");
/// # drop(app);
/// # std::fs::remove_dir_all(folder)?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct FakeSound {
    state: Arc<Mutex<Sound>>,
    events: Bus<GraphEvent>,
}

impl Default for FakeSound {
    fn default() -> Self {
        let sound = Self {
            state: Arc::new(Mutex::new(Sound {
                graph: Graph {
                    has_session_manager: true,
                    ..Graph::default()
                },
                next: 1,
            })),
            events: Bus::new(),
        };
        sound.add("test.speakers", "Test Speakers", NodeClass::Sink);
        sound.add("test.microphone", "Test Microphone", NodeClass::Source);
        sound.change(|graph| {
            graph.defaults.sink = Some("test.speakers".into());
            graph.defaults.source = Some("test.microphone".into());
        });
        sound
    }
}

impl FakeSound {
    /// Starts an application that plays something, and returns its stream.
    pub fn play(&self, app: &str) -> NodeId {
        self.add(app, app, NodeClass::PlaybackStream)
    }

    /// Starts an application that records, and returns its stream.
    pub fn record(&self, app: &str) -> NodeId {
        self.add(app, app, NodeClass::RecordingStream)
    }

    /// Plugs in a microphone.
    pub fn plug_in(&self, name: &str, label: &str) -> NodeId {
        self.add(name, label, NodeClass::Source)
    }

    /// The user chooses the default input in the settings of the system.
    pub fn choose_microphone(&self, name: &str) {
        self.change(|graph| {
            graph.defaults.source = Some(name.to_owned());
            graph.configured_defaults.source = Some(name.to_owned());
        });
    }

    /// Ends a stream, or unplugs a device.
    pub fn stop(&self, node: NodeId) {
        self.change(|graph| {
            graph.nodes.remove(&node);
        });
    }

    fn add(&self, name: &str, description: &str, class: NodeClass) -> NodeId {
        let is_stream = matches!(
            class,
            NodeClass::PlaybackStream | NodeClass::RecordingStream
        );
        let id = {
            let mut state = lock(&self.state);
            state.next += 1;
            NodeId(state.next)
        };
        let app = if is_stream {
            AppInfo {
                name: name.to_owned(),
                binary: name.to_lowercase(),
                ..AppInfo::default()
            }
        } else {
            AppInfo::default()
        };
        let node = Node {
            id,
            serial: id.0,
            name: name.to_owned(),
            description: description.to_owned(),
            class,
            app,
            media_name: String::new(),
            media_role: String::new(),
            state: NodeState::Running,
            volume: Some(Volume {
                level: 1.0,
                muted: false,
            }),
            is_virtual: false,
            is_filter: false,
            captures_monitor: false,
            attached_to: None,
            target: None,
            owner: None,
            priority: 0,
            link_group: None,
        };
        self.change(|graph| {
            graph.nodes.insert(id, node);
        });
        id
    }

    fn change<T>(&self, change: impl FnOnce(&mut Graph) -> T) -> T {
        let (result, difference) = {
            let mut state = lock(&self.state);
            let before = state.graph.clone();
            let result = change(&mut state.graph);
            (result, before.diff(&state.graph))
        };
        if !difference.is_empty() {
            self.events.publish(GraphEvent::Changed(difference));
        }
        result
    }

    fn edit(&self, id: NodeId, edit: impl FnOnce(&mut Node)) -> Result<(), RoutingError> {
        self.change(|graph| match graph.nodes.get_mut(&id) {
            Some(node) => {
                edit(node);
                Ok(())
            }
            None => Err(RoutingError::NotFound(format!("audio node {id}"))),
        })
    }

    fn edit_volume(&self, id: NodeId, edit: impl FnOnce(&mut Volume)) -> Result<(), RoutingError> {
        self.edit(id, |node| {
            if let Some(volume) = &mut node.volume {
                edit(volume);
            }
        })
    }
}

impl RoutingBackend for FakeSound {
    fn name(&self) -> &'static str {
        "test"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            virtual_sinks: true,
            virtual_sources: true,
            move_playback: true,
            move_recording: true,
            stream_volume: true,
            device_volume: true,
            set_defaults: true,
            live_events: true,
            ..Capabilities::none()
        }
    }

    fn graph(&self) -> Arc<Graph> {
        Arc::new(lock(&self.state).graph.clone())
    }

    fn snapshot(&self) -> Result<Graph, RoutingError> {
        Ok(lock(&self.state).graph.clone())
    }

    fn subscribe(&self) -> Receiver<GraphEvent> {
        self.events.subscribe()
    }

    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice, RoutingError> {
        let class = match spec.direction {
            Direction::Playback => NodeClass::Sink,
            Direction::Recording => NodeClass::Source,
        };
        let node = self.add(&spec.name, &spec.description, class);
        self.edit(node, |node| node.is_virtual = true)?;
        Ok(VirtualDevice {
            node,
            serial: node.0,
            spec: spec.clone(),
        })
    }

    fn remove_device(&self, device: &VirtualDevice) -> Result<(), RoutingError> {
        self.stop(device.node);
        Ok(())
    }

    fn reclaim_stale(&self) -> Result<Vec<String>, RoutingError> {
        Ok(Vec::new())
    }

    fn link_ports(&self, output: PortId, _: PortId) -> Result<(), RoutingError> {
        Err(RoutingError::NotFound(format!("audio port {output}")))
    }

    fn unlink_ports(&self, output: PortId, _: PortId) -> Result<(), RoutingError> {
        Err(RoutingError::NotFound(format!("audio port {output}")))
    }

    fn move_stream(
        &self,
        stream: NodeId,
        device: Option<NodeId>,
    ) -> Result<MoveOutcome, RoutingError> {
        self.edit(stream, |node| {
            node.attached_to = device;
            node.target = device.map(|device| device.to_string());
        })?;
        Ok(MoveOutcome::Moved)
    }

    fn set_volume(&self, node: NodeId, level: f32) -> Result<(), RoutingError> {
        self.edit_volume(node, |volume| volume.level = level)
    }

    fn set_mute(&self, node: NodeId, muted: bool) -> Result<(), RoutingError> {
        self.edit_volume(node, |volume| volume.muted = muted)
    }

    fn set_default(&self, direction: Direction, name: Option<&str>) -> Result<(), RoutingError> {
        self.change(|graph| {
            let name = name.map(str::to_owned);
            // Without a choice, the system takes a device of its own.
            let first = graph.devices(direction).find(|node| node.owner.is_none());
            let own = first.map(|node| node.name.clone());
            graph.defaults.set(direction, name.clone().or(own));
            graph.configured_defaults.set(direction, name);
        });
        Ok(())
    }
}
