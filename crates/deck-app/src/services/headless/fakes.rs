//! Pretended devices: screens, a virtual camera, the audio system, and what macros reach.

use super::Opened;
use crate::services::state::lock;
use crate::services::{
    CameraBackend, CameraOutput, CameraSink, CaptureBackend, MacroSystem, StillMaker,
};
use deck_capture::{
    Capture, CaptureError, CaptureOptions, CaptureSource, CaptureStream, NotShared, PickTarget,
    ScreenPlace, Size, SourceListing, SourceSpec, Stage, Still, StillRequest, StreamEnder,
};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::fs::{FsError, SetAside, load_json, save_json};
use deck_core::media::{AudioFormat, PixelFormat, SourceInfo, SourceKind, VideoFrame};
use deck_core::paths::Paths;
use deck_macros::{ActionError, Exit, RunningProgram};
use deck_media::trash::{Trash, TrashError, Trashed};
use deck_recorder::RecorderError;
use deck_recorder::takes::{self, StillError};
use deck_routing::{
    AppInfo, Capabilities, DEFAULT_NAMESPACE, DeviceSpec, Direction, Graph, GraphEvent, Launcher,
    Link, MoveOutcome, Node, NodeClass, NodeId, NodeState, OwnerTag, Port, PortDirection, PortId,
    Process, Processes, RoutingBackend, RoutingError, VirtualDevice, Volume, pair_ports,
};
use deck_vcam::{
    Availability, BackendInfo, BackendKind, CameraDevice, OutputFormat, Picture, Setup, VcamConfig,
    VcamError, VcamEvent, VcamStatus,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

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
    camera_problem: Option<CaptureError>,
    refused: Option<CaptureError>,
    opened: Vec<SourceSpec>,
    /// The pictures per second that were asked for with each.
    rates: Vec<f64>,
    /// The ends of what was opened.
    enders: Vec<(SourceSpec, StreamEnder)>,
    forgotten: Vec<String>,
    /// The keys of pickers in which something was chosen, and whether that choice still opens without a
    /// question.
    chosen: BTreeMap<String, bool>,
    answer: Answer,
    /// How often the user was asked with a dialog.
    asks: usize,
    /// Whether there is no desktop that asks.
    is_mute: bool,
    /// How many dialogs are open now, and were at most.
    dialogs: (usize, usize),
    requests: usize,
    /// What a picture of the screen is, or why there is none.
    still: Result<Still, CaptureError>,
    /// Whether whoever wants one has to wait.
    holds_still: bool,
    /// Those that show other pictures than the test pattern.
    fed: Vec<(SourceSpec, Receiver<VideoFrame>)>,
    /// What was asked for with each.
    stills: Vec<StillRequest>,
}

/// A picture of the test screen. Blue counts the columns, green the rows, and both begin again at 256.
fn test_screen() -> Result<Still, CaptureError> {
    let (width, height) = (640_u32, 360_u32);
    let pixels =
        (0..height).flat_map(|y| (0..width).flat_map(move |x| [x as u8, y as u8, 90, 255]));
    let format = PixelFormat::Bgra8;
    let frame = VideoFrame::packed(
        width,
        height,
        format,
        pixels.collect::<Vec<_>>(),
        Duration::ZERO,
    )?;
    let screen = ScreenPlace::named("test");
    Ok(Still::of_screen(frame, Some(screen)))
}

/// What the user does with the dialog of a picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Chooses something.
    Choose,
    /// Closes it.
    Cancel,
    /// The desktop closes it.
    Dismiss,
    /// Nobody answers, and the time is up at once.
    Ignore,
    /// Leaves it open until there is another answer.
    Wait,
}

/// Screens, windows and cameras that show a test pattern. A picker asks for a new choice, which comes at
/// once ([`Self::answer`]), and opens a remembered one without asking. Clones share them.
#[derive(Clone)]
pub struct FakeScreens {
    state: Arc<Mutex<Screens>>,
    answered: Arc<Condvar>,
    /// Where the choices are between two runs.
    choices: PathBuf,
    /// Keeps what is not shared, as in the application.
    real: Capture,
}

impl FakeScreens {
    pub(super) fn new(paths: &Paths) -> Self {
        let choices = paths.state_dir.join("fake-choices.json");
        Self {
            answered: Arc::default(),
            state: Arc::new(Mutex::new(Screens {
                sources: sources(),
                problems: Vec::new(),
                camera_problem: None,
                refused: None,
                opened: Vec::new(),
                rates: Vec::new(),
                enders: Vec::new(),
                forgotten: Vec::new(),
                // There is none at first.
                chosen: load_json(&choices).unwrap_or_default(),
                answer: Answer::Choose,
                asks: 0,
                is_mute: false,
                dialogs: (0, 0),
                requests: 0,
                still: test_screen(),
                holds_still: false,
                fed: Vec::new(),
                stills: Vec::new(),
            })),
            choices,
            real: Capture::new(paths),
        }
    }

    /// Replaces what is listed, and the problems with it, from the next
    /// [`Media::refresh`](crate::services::Media::refresh) on.
    pub fn list(&self, sources: Vec<CaptureSource>, problems: Vec<CaptureError>) {
        let mut state = lock(&self.state);
        state.sources = sources;
        state.problems = problems;
        state.camera_problem = None;
    }

    /// Hides every camera, for this reason, from the next refresh on.
    pub fn hide_cameras(&self, problem: CaptureError) {
        let mut state = lock(&self.state);
        (state.sources).retain(|source| source.info.kind != SourceKind::Camera);
        state.problems.push(problem.clone());
        state.camera_problem = Some(problem);
    }

    /// What the user does with every dialog from now on, and with the ones that are open.
    pub fn answer(&self, answer: Answer) {
        lock(&self.state).answer = answer;
        self.answered.notify_all();
    }

    /// Makes it a system without dialogs, as X11 without a portal: a picker for a screen shows the test
    /// screen.
    pub fn mute(&self) {
        lock(&self.state).is_mute = true;
    }

    /// What a picture of the screen is from now on, or why there is none. At first it is one of 640x360
    /// pixels, in which blue counts the columns and green the rows.
    pub fn put_still(&self, still: Result<Still, CaptureError>) {
        lock(&self.state).still = still;
    }

    /// Lets whoever wants a picture of the screen wait, as for a question of the desktop, until this is
    /// called with false.
    pub fn hold_still(&self, holds: bool) {
        lock(&self.state).holds_still = holds;
        self.answered.notify_all();
    }

    /// What was asked for with each picture of the screen so far.
    pub fn stills(&self) -> Vec<StillRequest> {
        lock(&self.state).stills.clone()
    }

    /// How often the user was asked with a dialog.
    pub fn asks(&self) -> usize {
        lock(&self.state).asks
    }

    /// How many dialogs were open at the same time at most.
    pub fn most_dialogs(&self) -> usize {
        lock(&self.state).dialogs.1
    }

    /// The desktop forgets every choice without telling: they are still remembered here, and opening one
    /// asks again.
    pub fn spoil_choices(&self) {
        let mut state = lock(&self.state);
        state.chosen.values_mut().for_each(|works| *works = false);
        self.save(&state);
    }

    fn save(&self, state: &Screens) {
        if let Err(error) = save_json(&self.choices, &state.chosen) {
            log::error!("the choices of the test are lost: {error}");
        }
    }

    /// The dialog of a picker, if it needs one. Returns when it is closed.
    fn pick(&self, key: &str) -> Result<(), CaptureError> {
        let mut state = lock(&self.state);
        if state.is_mute {
            return Ok(());
        }
        // Like the portal: a choice is used up before anybody is asked, whatever comes of it, and a new one is
        // remembered after that.
        let works = state.chosen.remove(key) == Some(true);
        self.save(&state);
        if works {
            drop(state);
            std::thread::sleep(Duration::from_millis(20));
            let mut state = lock(&self.state);
            state.chosen.insert(key.to_owned(), true);
            self.save(&state);
            return Ok(());
        }
        state.asks += 1;
        state.dialogs.0 += 1;
        state.dialogs.1 = state.dialogs.1.max(state.dialogs.0);
        while state.answer == Answer::Wait {
            state = (self.answered.wait(state)).unwrap_or_else(PoisonError::into_inner);
        }
        state.dialogs.0 -= 1;
        let answer = match state.answer {
            Answer::Choose | Answer::Wait => {
                state.chosen.insert(key.to_owned(), true);
                Ok(())
            }
            Answer::Cancel => Err(CaptureError::Cancelled),
            Answer::Dismiss => Err(CaptureError::Dismissed),
            Answer::Ignore => Err(CaptureError::Timeout {
                stage: Stage::Picker,
                waited: Duration::from_millis(1),
            }),
        };
        self.save(&state);
        answer
    }

    /// Makes every opening fail like this from now on, before any dialog, or work again with `None`. For
    /// the answer to a dialog see [`Self::answer`].
    pub fn refuse(&self, error: Option<CaptureError>) {
        lock(&self.state).refused = error;
    }

    /// Lets a source show what is sent here from its next opening on, in place of the test pattern. It ends
    /// when the sender is gone.
    pub fn feed(&self, spec: &SourceSpec) -> Sender<VideoFrame> {
        let (sender, frames) = flume::unbounded();
        let mut state = lock(&self.state);
        state.fed.retain(|(own, _)| own != spec);
        state.fed.push((spec.clone(), frames));
        sender
    }

    /// What was opened so far, in order.
    pub fn opened(&self) -> Vec<SourceSpec> {
        lock(&self.state).opened.clone()
    }

    /// The pictures per second that were asked for with each of [`Self::opened`].
    pub fn rates(&self) -> Vec<f64> {
        lock(&self.state).rates.clone()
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
            self.save(&state);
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
            camera_problem: state.camera_problem.clone(),
        }
    }

    fn open(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        if let Some(error) = lock(&self.state).refused.clone() {
            return Err(error);
        }
        if let SourceSpec::Picker { key, .. } = spec {
            self.pick(key)?;
        }
        let (size, fed) = {
            let mut state = lock(&self.state);
            let listed = state.sources.iter().find(|source| source.spec == *spec);
            let size = listed.map(|source| source.size.unwrap_or(Size::new(320, 180)));
            state.opened.push(spec.clone());
            state.rates.push(options.frame_rate.fps());
            let mut fed = state.fed.iter();
            let fed = fed.find(|(own, _)| own == spec);
            (size, fed.map(|(_, frames)| frames.clone()))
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
        let stream = match fed {
            Some(frames) => CaptureStream::fed(frames, options)?,
            None => self.real.open(&shown, options)?,
        };
        let ender = (spec.clone(), stream.ender());
        lock(&self.state).enders.push(ender);
        Ok(stream)
    }

    fn can_take_still(&self) -> Result<(), CaptureError> {
        match &lock(&self.state).still {
            Err(error @ CaptureError::Unsupported(_)) => Err(error.clone()),
            _ => Ok(()),
        }
    }

    fn still(&self, request: &StillRequest, _: Duration) -> Result<Still, CaptureError> {
        let mut state = lock(&self.state);
        state.stills.push(*request);
        while state.holds_still {
            state = (self.answered.wait(state)).unwrap_or_else(PoisonError::into_inner);
        }
        state.still.clone()
    }

    fn forget(&self, key: &str) -> Result<(), CaptureError> {
        let mut state = lock(&self.state);
        state.chosen.remove(key);
        self.save(&state);
        state.forgotten.push(key.to_owned());
        Ok(())
    }

    fn remembers(&self, key: &str) -> bool {
        lock(&self.state).chosen.contains_key(key)
    }

    fn remembered(&self) -> Vec<String> {
        lock(&self.state).chosen.keys().cloned().collect()
    }

    fn without_question(&self, target: PickTarget) -> Option<SourceSpec> {
        let is_mute = lock(&self.state).is_mute && target != PickTarget::Window;
        is_mute.then(|| SourceSpec::Display { id: "test".into() })
    }

    fn set_damaged_choices_aside(&self) -> Result<Option<SetAside>, FsError> {
        self.real.set_damaged_choices_aside()
    }

    fn not_shared(&self) -> BTreeMap<String, NotShared> {
        self.real.not_shared()
    }

    fn set_not_shared(&self, key: &str, why: Option<NotShared>) -> Result<(), CaptureError> {
        self.real.set_not_shared(key, why)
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
    /// The programs that streams can belong to.
    programs: Vec<Process>,
    /// Nodes have ports, which can be linked, as with PipeWire.
    has_links: bool,
    /// Muted microphones can let sound through, as with PipeWire.
    has_passes: bool,
    /// Applications can be sent to another device.
    can_move: bool,
    /// Whether devices can be created.
    can_create: bool,
    /// Those that do.
    passing: BTreeSet<NodeId>,
    /// See [`FakeSound::changes`].
    changes: Vec<String>,
    /// See [`FakeSound::paused`].
    paused: Vec<String>,
}

/// The ids of the links that somebody asked for start with this.
const BY_HAND: u64 = 1 << 40;

/// Gives a node its two channels, which is what PipeWire does.
fn add_ports(graph: &mut Graph, node: NodeId, is_virtual: bool) {
    let Some(class) = graph.node(node).map(|node| node.class.clone()) else {
        return;
    };
    let (input, output, is_monitor) = match class {
        NodeClass::Sink => (true, true, true),
        NodeClass::Source => (is_virtual, true, false),
        NodeClass::PlaybackStream => (false, true, false),
        NodeClass::RecordingStream => (true, false, false),
        _ => return,
    };
    let sides = [
        (PortDirection::Input, input, false),
        (PortDirection::Output, output, is_monitor),
    ];
    for (direction, _, is_monitor) in sides.into_iter().filter(|(_, has, _)| *has) {
        for (index, channel) in (0..).zip(["FL", "FR"]) {
            let id = match direction {
                PortDirection::Input => PortId(node.0 * 10 + index),
                PortDirection::Output => PortId(node.0 * 10 + index + 4),
            };
            let port = Port {
                id,
                node,
                index: index as u32,
                name: format!("port_{channel}"),
                direction,
                channel: channel.to_owned(),
                is_monitor,
                is_audio: true,
            };
            graph.ports.insert(id, port);
        }
    }
}

/// Connects a stream to its target or the default device, as the session manager does.
fn connect(graph: &mut Graph, stream: NodeId) {
    let Some(node) = graph.node(stream) else {
        return;
    };
    let Some(direction) = node.stream_direction() else {
        return;
    };
    let target = node.target.as_ref().and_then(|id| id.parse().ok());
    let target = target.map(NodeId).filter(|id| graph.nodes.contains_key(id));
    let device = target.or_else(|| Some(graph.default_device(direction)?.id));
    let is_own = |link: &Link| link.output_node == stream || link.input_node == stream;
    (graph.links).retain(|link| link.id >= BY_HAND || !is_own(link));
    let Some(device) = device else { return };
    let (from, to) = match direction {
        Direction::Playback => (stream, device),
        Direction::Recording => (device, stream),
    };
    for (output, input) in pair_ports(graph, from, to) {
        graph.links.push(Link {
            id: output.0 * 10_000 + input.0,
            output_node: from,
            output_port: output,
            input_node: to,
            input_port: input,
        });
    }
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
        Self::new(false)
    }
}

impl FakeSound {
    /// The same with ports and links between them, which routes from one application to another are
    /// made of.
    pub fn with_links() -> Self {
        Self::new(true)
    }

    fn new(has_links: bool) -> Self {
        let sound = Self {
            state: Arc::new(Mutex::new(Sound {
                graph: Graph {
                    has_session_manager: true,
                    ..Graph::default()
                },
                next: 1,
                programs: Vec::new(),
                has_links,
                has_passes: true,
                can_move: true,
                can_create: true,
                passing: BTreeSet::new(),
                changes: Vec::new(),
                paused: Vec::new(),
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
    /// Applications can be recorded apart, as with PipeWire. Before the services start.
    pub fn allow_copies(&self) {
        self.change(|graph| {
            let nodes: Vec<_> = graph.nodes.values().cloned().collect();
            for node in &nodes {
                add_ports(graph, node.id, node.owner.is_some());
            }
            for node in &nodes {
                connect(graph, node.id);
            }
        });
        lock(&self.state).has_links = true;
    }

    /// The system creates no devices, so that virtual cables are needed, as on Windows. Before the services
    /// start.
    pub fn forbid_devices(&self) {
        lock(&self.state).can_create = false;
    }

    /// Lets a device run in a format, as Windows tells it with the device.
    pub fn set_format(&self, device: NodeId, format: AudioFormat) {
        // Fails only without the device.
        let _ = self.edit(device, |node| node.format = Some(format));
    }

    /// Adds an output that no program of the deck has made.
    pub fn plug_in_output(&self, name: &str, label: &str) -> NodeId {
        self.add(name, label, NodeClass::Sink)
    }

    /// What applications play stays where it is, as on macOS before 14.6. Before the services start.
    pub fn forbid_moves(&self) {
        lock(&self.state).can_move = false;
    }

    /// A muted device is silent, as with a virtual cable on Windows or macOS. Before the services start.
    pub fn forbid_sounds_through_mute(&self) {
        lock(&self.state).has_passes = false;
    }

    /// Whether a device is marked as muted, by its internal name.
    pub fn is_muted(&self, name: &str) -> bool {
        let state = lock(&self.state);
        let volume = state.graph.node_by_name(name).and_then(|node| node.volume);
        volume.is_some_and(|volume| volume.muted)
    }

    /// Whether applications record from this device unless they are told otherwise.
    pub fn is_default_microphone(&self, name: &str) -> bool {
        lock(&self.state).graph.defaults.source.as_deref() == Some(name)
    }

    /// Whether what goes into this device comes out of it: it is not muted, or lets sound through all
    /// the same.
    pub fn lets_sound_through(&self, name: &str) -> bool {
        let is_muted = self.is_muted(name);
        let state = lock(&self.state);
        let node = state.graph.node_by_name(name);
        node.is_some_and(|node| !is_muted || state.passing.contains(&node.id))
    }

    /// Mutes or unmutes a device, as the desktop does.
    pub fn mute(&self, name: &str, muted: bool) {
        let node = {
            let state = lock(&self.state);
            state.graph.node_by_name(name).map(|node| node.id)
        };
        if let Some(node) = node {
            // Fails only if it is unplugged at this moment.
            let _ = self.edit_volume(node, |volume| volume.muted = muted);
        }
    }

    /// Starts an application that plays something, and returns its stream.
    pub fn play(&self, app: &str) -> NodeId {
        self.add(app, app, NodeClass::PlaybackStream)
    }

    /// Starts an application that records, and returns its stream.
    pub fn record(&self, app: &str) -> NodeId {
        self.add(app, app, NodeClass::RecordingStream)
    }

    /// Starts a program with this executable that plays something under another name.
    pub fn play_as(&self, name: &str, binary: &str) -> NodeId {
        let stream = self.play(name);
        // Fails only if the stream has ended.
        let _ = self.edit(stream, |node| node.app.binary = binary.to_owned());
        stream
    }

    /// The same with one that records.
    pub fn record_as(&self, name: &str, binary: &str) -> NodeId {
        let stream = self.record(name);
        // Fails only if the stream has ended.
        let _ = self.edit(stream, |node| node.app.binary = binary.to_owned());
        stream
    }

    /// Starts a program that plays nothing yet, by itself or by another one, and returns its process.
    pub fn start_program(&self, name: &str, parent: Option<u32>) -> u32 {
        let mut state = lock(&self.state);
        let started = state.programs.last().map_or(1, |last| last.started + 1);
        // Numbers that no program here has, in case somebody asks the system for one.
        let id = u32::MAX - started as u32;
        state.programs.push(Process {
            id,
            parent: parent.unwrap_or(1),
            started,
            names: vec![name.to_owned()],
            files: Vec::new(),
        });
        id
    }

    /// Ends such a program. What it has started and what it plays goes on.
    pub fn end_program(&self, id: u32) {
        lock(&self.state)
            .programs
            .retain(|program| program.id != id);
    }

    /// Lets a program play something under this name, and returns the stream.
    pub fn play_from(&self, program: u32, name: &str) -> NodeId {
        let stream = self.play(name);
        // Fails only if the stream has ended.
        let _ = self.edit(stream, |node| node.app.process_id = Some(program));
        stream
    }

    /// Connects another output, and returns it.
    pub fn plug_in(&self, name: &str) -> NodeId {
        let id = format!("test.{}", name.to_lowercase().replace(' ', "-"));
        self.add(&id, name, NodeClass::Sink)
    }

    /// Names what a stream plays, such as the title of a tab.
    pub fn title(&self, stream: NodeId, title: &str) {
        // Fails only if the stream has ended.
        let _ = self.edit(stream, |node| node.media_name = title.to_owned());
    }

    /// Plugs in a microphone.
    pub fn plug_in_microphone(&self, name: &str, label: &str) -> NodeId {
        self.add(name, label, NodeClass::Source)
    }

    /// The user chooses the default input in the settings of the system.
    pub fn choose_microphone(&self, name: &str) {
        self.change(|graph| {
            graph.defaults.source = Some(name.to_owned());
            graph.configured_defaults.source = Some(name.to_owned());
        });
    }

    /// What was changed about devices and streams from outside so far: outputs and inputs made and
    /// removed, streams linked, unlinked and moved, defaults chosen.
    pub fn changes(&self) -> Vec<String> {
        lock(&self.state).changes.clone()
    }

    /// The applications that played into an output when it was removed. The desktop would have asked
    /// them to pause.
    pub fn paused(&self) -> Vec<String> {
        lock(&self.state).paused.clone()
    }

    fn note(&self, change: String) {
        lock(&self.state).changes.push(change);
    }

    /// The name of a node, for [`Self::changes`].
    fn name_of(&self, node: Option<NodeId>) -> String {
        let state = lock(&self.state);
        let node = node.and_then(|id| state.graph.node(id));
        node.map_or("nothing", |node| &node.name).to_owned()
    }

    fn note_link(&self, change: &str, ports: [PortId; 2]) {
        let node = |port| Some(lock(&self.state).graph.ports.get(&port)?.node);
        let [from, to] = ports.map(|port| self.name_of(node(port)));
        self.note(format!("{change} {from} {to}"));
    }

    /// Ends a stream, or unplugs a device.
    pub fn stop(&self, node: NodeId) {
        self.change(|graph| {
            graph.nodes.remove(&node);
            graph.ports.retain(|_, port| port.node != node);
            let is_gone = |link: &Link| link.output_node == node || link.input_node == node;
            graph.links.retain(|link| !is_gone(link));
        });
    }

    fn has_links(&self) -> bool {
        lock(&self.state).has_links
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
            link_group: None,
            owner: None,
            priority: 0,
            format: None,
            driver_version: None,
        };
        let has_links = self.has_links();
        self.change(|graph| {
            graph.nodes.insert(id, node);
            if has_links {
                add_ports(graph, id, false);
                connect(graph, id);
            }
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

impl Processes for FakeSound {
    fn look(&self, id: u32) -> Option<Process> {
        let state = lock(&self.state);
        let mut programs = state.programs.iter();
        programs.find(|program| program.id == id).cloned()
    }

    fn games(&self, _: &Launcher) -> Vec<PathBuf> {
        Vec::new()
    }
}

impl RoutingBackend for FakeSound {
    fn name(&self) -> &'static str {
        "test"
    }

    fn capabilities(&self) -> Capabilities {
        let (can_move, can_create, has_passes) = {
            let state = lock(&self.state);
            (state.can_move, state.can_create, state.has_passes)
        };
        Capabilities {
            virtual_sinks: can_create,
            virtual_sources: can_create,
            move_playback: can_move,
            move_recording: true,
            stream_volume: true,
            device_volume: true,
            set_defaults: true,
            live_events: true,
            port_links: self.has_links(),
            sounds_through_mute: has_passes,
            max_device_level: 1.5,
            ..Capabilities::none()
        }
    }

    fn graph(&self) -> Arc<Graph> {
        Arc::new(lock(&self.state).graph.clone())
    }

    fn processes(&self) -> Arc<dyn Processes> {
        Arc::new(self.clone())
    }

    fn snapshot(&self) -> Result<Graph, RoutingError> {
        Ok(lock(&self.state).graph.clone())
    }

    fn subscribe(&self) -> Receiver<GraphEvent> {
        self.events.subscribe()
    }

    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice, RoutingError> {
        if !lock(&self.state).can_create {
            return Err(deck_core::platform::PlatformError::unsupported(
                "this device",
                "install a cable",
            )
            .into());
        }
        self.note(format!("create {}", spec.name));
        let class = match spec.direction {
            Direction::Playback => NodeClass::Sink,
            Direction::Recording => NodeClass::Source,
        };
        let node = self.add(&spec.name, &spec.description, class);
        self.edit(node, |node| {
            node.is_virtual = true;
            node.owner = Some(OwnerTag::current(DEFAULT_NAMESPACE));
        })?;
        if self.has_links() {
            self.change(|graph| add_ports(graph, node, true));
        }
        Ok(VirtualDevice {
            node,
            serial: node.0,
            spec: spec.clone(),
        })
    }

    fn remove_device(&self, device: &VirtualDevice) -> Result<(), RoutingError> {
        self.note(format!("remove {}", device.spec.name));
        let cut_off: Vec<String> = {
            let graph = &lock(&self.state).graph;
            let streams = graph.streams(Direction::Playback);
            let inside = streams.filter(|s| graph.devices_of(s.id).contains(&device.node));
            inside.map(|stream| stream.name.clone()).collect()
        };
        lock(&self.state).paused.extend(cut_off);
        self.stop(device.node);
        Ok(())
    }

    fn reclaim_stale(&self) -> Result<Vec<String>, RoutingError> {
        Ok(Vec::new())
    }

    fn link_ports(&self, output: PortId, input: PortId) -> Result<(), RoutingError> {
        self.note_link("link", [output, input]);
        self.change(|graph| {
            let node = |port: PortId| graph.ports.get(&port).map(|port| port.node);
            let gone = |port: PortId| RoutingError::NotFound(format!("audio port {port}"));
            let link = Link {
                id: BY_HAND + output.0 * 10_000 + input.0,
                output_node: node(output).ok_or_else(|| gone(output))?,
                output_port: output,
                input_node: node(input).ok_or_else(|| gone(input))?,
                input_port: input,
            };
            graph.links.push(link);
            Ok(())
        })
    }

    fn unlink_ports(&self, output: PortId, input: PortId) -> Result<(), RoutingError> {
        self.note_link("unlink", [output, input]);
        self.change(|graph| {
            let is_it = |link: &Link| (link.output_port, link.input_port) == (output, input);
            graph.links.retain(|link| !is_it(link));
        });
        Ok(())
    }

    fn move_stream(
        &self,
        stream: NodeId,
        device: Option<NodeId>,
    ) -> Result<MoveOutcome, RoutingError> {
        let [from, to] = [Some(stream), device].map(|node| self.name_of(node));
        self.note(format!("move {from} {to}"));
        let has_links = self.has_links();
        self.edit(stream, |node| {
            node.attached_to = device.filter(|_| !has_links);
            node.target = device.map(|device| device.to_string());
        })?;
        if has_links {
            self.change(|graph| connect(graph, stream));
        }
        Ok(MoveOutcome::Moved)
    }

    fn set_volume(&self, node: NodeId, level: f32) -> Result<(), RoutingError> {
        self.edit_volume(node, |volume| volume.level = level)
    }

    fn set_mute(&self, node: NodeId, muted: bool) -> Result<(), RoutingError> {
        self.edit_volume(node, |volume| volume.muted = muted)
    }

    fn set_sounds_through_mute(
        &self,
        node: NodeId,
        level: Option<f32>,
    ) -> Result<(), RoutingError> {
        let passing = &mut lock(&self.state).passing;
        match level {
            Some(_) => passing.insert(node),
            None => passing.remove(&node),
        };
        Ok(())
    }

    fn set_default(&self, direction: Direction, name: Option<&str>) -> Result<(), RoutingError> {
        self.note(format!("default {direction:?} {name:?}"));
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

/// Why no picture can be read.
type NoStill = fn() -> StillError;

/// Pictures in the formats that need ffmpeg, which are not really read. Clones share it.
#[derive(Clone, Default)]
pub struct FakeStills(Arc<Mutex<Option<NoStill>>>, Arc<AtomicUsize>);

impl FakeStills {
    /// From now on no picture can be read, and this is why.
    pub fn fail(&self, error: Option<NoStill>) {
        *lock(&self.0) = error;
    }

    /// How many pictures nobody waited for any more when they were to be read.
    pub fn given_up(&self) -> usize {
        self.1.load(Ordering::SeqCst)
    }

    pub(super) fn maker(&self) -> StillMaker {
        const SIZE: (u32, u32) = (60, 40);
        let (error, given_up) = (self.0.clone(), self.1.clone());
        Arc::new(move |_, _, halt| {
            if halt.is_set() {
                given_up.fetch_add(1, Ordering::SeqCst);
                return Err(RecorderError::Closed.into());
            }
            match *lock(&error) {
                Some(error) => Err(error()),
                None => Ok(takes::Still {
                    width: SIZE.0,
                    height: SIZE.1,
                    pixels: [90, 160, 200, 255].repeat((SIZE.0 * SIZE.1) as usize),
                }),
            }
        })
    }
}

/// A trash that is a folder of the test. Clones share it.
#[derive(Clone)]
pub struct FakeTrash(Arc<TrashFolder>);

struct TrashFolder {
    folder: PathBuf,
    count: AtomicUsize,
    is_missing: AtomicBool,
}

impl FakeTrash {
    pub(super) fn new(folder: PathBuf) -> Self {
        Self(Arc::new(TrashFolder {
            folder,
            count: AtomicUsize::new(0),
            is_missing: AtomicBool::new(false),
        }))
    }

    /// Whether the drive has none from now on.
    pub fn set_missing(&self, is_missing: bool) {
        self.0.is_missing.store(is_missing, Ordering::SeqCst);
    }

    /// The contents of what is in it, in the order of its names, which begin with a number.
    pub fn contents(&self) -> Vec<Vec<u8>> {
        let Ok(files) = self.0.folder.read_dir() else {
            return Vec::new();
        };
        let mut files: Vec<_> = files.flatten().map(|file| file.path()).collect();
        files.sort();
        files.iter().flat_map(std::fs::read).collect()
    }
}

impl Trash for FakeTrash {
    fn put(&self, file: &Path) -> Result<Trashed, TrashError> {
        if self.0.is_missing.load(Ordering::SeqCst) {
            return Err(TrashError::NoTrash);
        }
        if file.symlink_metadata().is_err() {
            return Err(TrashError::Gone);
        }
        std::fs::create_dir_all(&self.0.folder)?;
        let number = self.0.count.fetch_add(1, Ordering::SeqCst);
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let place = self.0.folder.join(format!("{number:04} {name}"));
        std::fs::rename(file, &place)?;
        Ok(Trashed {
            original: file.to_owned(),
            file: place,
            note: None,
        })
    }
}
