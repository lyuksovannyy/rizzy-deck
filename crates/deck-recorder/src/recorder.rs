//! The recorder as the application sees it, and the thread that runs it.

use crate::disk;
use crate::encoder::{Encoder, EncoderCatalog, VideoCodec};
use crate::error::RecorderError;
use crate::events::{Events, Phase, RecorderEvent, RecorderState, ReplayState};
use crate::ffmpeg::Ffmpeg;
use crate::hub::SourceHub;
use crate::manifest::{CallInfo, CallType, ParticipantState, Roster};
use crate::naming::{NameContext, create_unique_dir, ensure_id_folder, expand_template, unix_ms};
use crate::pacing::FrameRate;
use crate::program::{PreviewOptions, Program};
use crate::scene::{Scene, SceneCollection, SceneId};
use crate::session::{Destination, Saved, Session, SessionPlan};
use crate::settings::{RecorderSettings, ReplayStorage};
use crate::setup::RecordingSetup;
use crate::source::SourceProvider;
use deck_core::command::{Command, CommandError, CommandRegistry, Invocation};
use deck_core::media::{MediaClock, VideoRx};
use deck_core::paths::Paths;
use flume::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often the state is published while something runs.
const STATE_INTERVAL: Duration = Duration::from_millis(500);
const DISK_INTERVAL: Duration = Duration::from_secs(2);
/// How often the manifest of a running recording is brought up to date.
const DRAFT_INTERVAL: Duration = Duration::from_secs(10);
/// People who left stay known this much longer than a replay can be, in milliseconds.
const ROSTER_SLACK_MS: u64 = 60_000;

const START: &str = "recorder.start";
const STOP: &str = "recorder.stop";
const TOGGLE: &str = "recorder.toggle";
const PAUSE: &str = "recorder.pause";
const MARK: &str = "recorder.mark";
const SAVE_REPLAY: &str = "recorder.save_replay";
const TOGGLE_REPLAY: &str = "recorder.toggle_replay";
const SWITCH: &str = "scene.switch";

/// The result of something the recorder does in the background.
///
/// It is done whether or not anybody waits, and a failure is also published as
/// [`RecorderEvent::Failed`], so this may be dropped.
#[derive(Debug)]
pub struct Reply<T>(Receiver<Result<T, RecorderError>>);

impl<T> Reply<T> {
    /// Waits for it. Do not do that on the thread of a user interface.
    pub fn wait(self) -> Result<T, RecorderError> {
        self.0.recv().unwrap_or(Err(RecorderError::Closed))
    }

    /// Waits at most this long; `None` if it is not done by then.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<Result<T, RecorderError>> {
        match self.0.recv_timeout(timeout) {
            Ok(result) => Some(result),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Err(RecorderError::Closed)),
        }
    }
}

type ReplyTo<T> = Sender<Result<T, RecorderError>>;

/// What to record this time.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StartOptions {
    /// The `{title}` of the name template. The channel of the call if absent.
    pub title: Option<String>,
    /// Record the program; as in the settings if absent.
    pub program: Option<bool>,
    /// Record the single sources; as in the settings if absent.
    pub sources: Option<bool>,
}

/// A complete recording or replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRecording {
    /// The folder with `manifest.json` and all files.
    pub folder: PathBuf,
    /// The program recording, if there is one.
    pub program: Option<PathBuf>,
}

impl From<Saved> for SavedRecording {
    fn from(Saved { folder, program }: Saved) -> Self {
        Self { folder, program }
    }
}

enum Request {
    Start(StartOptions, ReplyTo<PathBuf>),
    Stop(ReplyTo<SavedRecording>),
    /// To this state, or to the other one.
    Pause(Option<bool>, ReplyTo<()>),
    Mark(Option<String>, ReplyTo<Duration>),
    Replay(bool, ReplyTo<()>),
    SaveReplay(Option<Duration>, ReplyTo<SavedRecording>),
    Settings(Box<RecorderSettings>),
    Setup(RecordingSetup),
    Call(Option<CallInfo>),
    People(Vec<ParticipantState>),
    SaveScenes,
    Encoders(VideoCodec, ReplyTo<Vec<Encoder>>),
    /// A recording is complete.
    Finished,
    Shutdown,
}

struct Shared {
    requests: Sender<Request>,
    events: Events,
    state: Mutex<RecorderState>,
    program: Program,
    scenes: Mutex<SceneCollection>,
    setup: Mutex<RecordingSetup>,
    settings: Mutex<RecorderSettings>,
}

/// Runs the recorder. Dropping it stops and completes what is being recorded.
pub struct Recorder {
    handle: RecorderHandle,
    thread: Option<JoinHandle<()>>,
}

/// Controls the recorder from any thread. Clones share it.
///
/// No method blocks: whatever takes time gives a [`Reply`].
#[derive(Clone)]
pub struct RecorderHandle {
    shared: Arc<Shared>,
}

impl Recorder {
    /// Loads the scenes and the setup from the data directory and starts the recorder's thread.
    ///
    /// It works without ffmpeg, too: only recording then fails with
    /// [`RecorderError::FfmpegMissing`]. Wrap `sources` in
    /// [`BuiltinSources`](crate::BuiltinSources) for images, colors, text and test signals.
    pub fn start(
        paths: &Paths,
        settings: RecorderSettings,
        sources: Arc<dyn SourceProvider>,
    ) -> Result<Self, RecorderError> {
        let data = paths.data_dir.join("recorder");
        let scenes_file = data.join("scenes.json");
        let setup_file = data.join("setup.json");
        let scenes = load_or_keep(&scenes_file, |file| SceneCollection::load(file));
        let setup = load_or_keep(&setup_file, |file| RecordingSetup::load(file));
        let events = Events::new();
        let hub = SourceHub::new(sources, events.clone());
        let scene = scenes
            .active_scene()
            .cloned()
            .unwrap_or_else(|| Scene::new("Scene"));
        let failed = || RecorderError::io("cannot start the recorder");
        let state = RecorderState {
            scene: Some(scene.id.clone()),
            ..RecorderState::default()
        };
        let program = Program::start(hub.clone(), scene).map_err(failed())?;
        let (tx, rx) = flume::unbounded();
        let shared = Arc::new(Shared {
            requests: tx,
            events,
            state: Mutex::new(state),
            program,
            scenes: Mutex::new(scenes),
            setup: Mutex::new(setup.clone()),
            settings: Mutex::new(settings.clone()),
        });
        let replay_cache = paths.cache_dir.join("recorder").join("replay");
        // Left behind by a crash.
        let _ = fs::remove_dir_all(&replay_cache);
        let control = Control {
            shared: shared.clone(),
            hub,
            settings,
            setup,
            catalog: None,
            call: None,
            roster: Roster::default(),
            recording: None,
            replay: None,
            finishing: Vec::new(),
            replay_cache,
            scenes_file,
            setup_file,
            disk_free: None,
        };
        let thread = thread::Builder::new()
            .name("deck-recorder".into())
            .spawn(move || control.run(&rx))
            .map_err(failed())?;
        Ok(Self {
            handle: RecorderHandle { shared },
            thread: Some(thread),
        })
    }

    /// The handle to control it with.
    pub fn handle(&self) -> RecorderHandle {
        self.handle.clone()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.handle.shared.requests.send(Request::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Loads a file; one that cannot be read is put aside rather than overwritten.
fn load_or_keep<T: Default>(file: &Path, load: impl Fn(&Path) -> Result<T, RecorderError>) -> T {
    load(file).unwrap_or_else(|error| {
        let aside = file.with_extension("broken.json");
        log::error!("{error}; it is kept as {}", aside.display());
        if let Err(error) = fs::rename(file, &aside) {
            log::error!("cannot rename {}: {error}", file.display());
        }
        T::default()
    })
}

impl RecorderHandle {
    fn send(&self, request: Request) {
        // After the end, the reply that comes with the request is dropped, which means `Closed`.
        let _ = self.shared.requests.send(request);
    }

    fn ask<T>(&self, request: impl FnOnce(ReplyTo<T>) -> Request) -> Reply<T> {
        let (tx, rx) = flume::bounded(1);
        self.send(request(tx));
        Reply(rx)
    }

    /// The state as last published.
    pub fn state(&self) -> RecorderState {
        self.shared.state.lock().clone()
    }

    /// Everything that happens from now on.
    pub fn subscribe(&self) -> Receiver<RecorderEvent> {
        self.shared.events.subscribe()
    }

    /// Starts recording; replies with the folder once the encoders run.
    pub fn start(&self, options: StartOptions) -> Reply<PathBuf> {
        self.expect_phase(Phase::Starting);
        self.ask(|reply| Request::Start(options, reply))
    }

    /// Stops recording; replies when all files are complete. A new recording can begin before.
    pub fn stop(&self) -> Reply<SavedRecording> {
        self.expect_phase(Phase::Idle);
        self.ask(Request::Stop)
    }

    /// Shows at once what was asked for, so that toggling twice in a row starts and stops.
    fn expect_phase(&self, phase: Phase) {
        let mut state = self.shared.state.lock();
        if (state.phase == Phase::Idle) != (phase == Phase::Idle) {
            state.phase = phase;
        }
    }

    /// Starts or stops.
    pub fn toggle(&self) {
        match self.is_recording() {
            true => drop(self.stop()),
            false => drop(self.start(StartOptions::default())),
        }
    }

    /// Whether a recording is running, starting or paused.
    pub fn is_recording(&self) -> bool {
        self.shared.state.lock().phase != Phase::Idle
    }

    /// Pauses the recording. Instant replay goes on.
    pub fn pause(&self) -> Reply<()> {
        self.ask(|reply| Request::Pause(Some(true), reply))
    }

    /// Continues a paused recording.
    pub fn resume(&self) -> Reply<()> {
        self.ask(|reply| Request::Pause(Some(false), reply))
    }

    /// Pauses or continues.
    pub fn toggle_pause(&self) -> Reply<()> {
        self.ask(|reply| Request::Pause(None, reply))
    }

    /// Sets a mark in the recording and the replay buffer, which becomes a chapter of the video.
    /// Replies with its time.
    pub fn mark(&self, label: Option<String>) -> Reply<Duration> {
        self.ask(|reply| Request::Mark(label, reply))
    }

    /// Starts filling the replay buffer.
    pub fn start_replay(&self) -> Reply<()> {
        self.ask(|reply| Request::Replay(true, reply))
    }

    /// Stops instant replay and discards the buffer.
    pub fn stop_replay(&self) -> Reply<()> {
        self.ask(|reply| Request::Replay(false, reply))
    }

    /// Saves the end of the buffer, all of it if `length` is absent, while it goes on. The video
    /// starts at a key frame, so it can be up to two seconds longer.
    pub fn save_replay(&self, length: Option<Duration>) -> Reply<SavedRecording> {
        self.ask(|reply| Request::SaveReplay(length, reply))
    }

    /// The encoders that work on this computer, the best one first. The first call for a codec tries
    /// all of them, which takes some seconds.
    pub fn encoders(&self, codec: VideoCodec) -> Reply<Vec<Encoder>> {
        self.ask(|reply| Request::Encoders(codec, reply))
    }

    /// The settings in use.
    pub fn settings(&self) -> RecorderSettings {
        self.shared.settings.lock().clone()
    }

    /// Changes the settings. A running recording keeps its own; the replay buffer starts again if
    /// they concern it.
    pub fn set_settings(&self, settings: RecorderSettings) {
        *self.shared.settings.lock() = settings.clone();
        self.send(Request::Settings(Box::new(settings)));
    }

    /// The sound of the program and the sources with files of their own.
    pub fn setup(&self) -> RecordingSetup {
        self.shared.setup.lock().clone()
    }

    /// Changes and saves the setup. In a running recording, gains and the mix change at once, and
    /// added sources get their files; removed ones are recorded until the end, and `record_separately`
    /// only counts for the next recording.
    pub fn set_setup(&self, setup: RecordingSetup) {
        *self.shared.setup.lock() = setup.clone();
        self.send(Request::Setup(setup));
    }

    /// Says which call is being recorded, for the folder and the manifest of the next recording.
    pub fn set_call(&self, call: Option<CallInfo>) {
        self.send(Request::Call(call));
    }

    /// Says who is in the call now and whether they are muted. Call it on every change.
    pub fn set_participants(&self, people: Vec<ParticipantState>) {
        self.send(Request::People(people));
    }

    /// All scenes.
    pub fn scenes(&self) -> SceneCollection {
        self.shared.scenes.lock().clone()
    }

    /// Changes and saves the scenes. What is on changes at once; if another scene is active, it is
    /// switched to.
    pub fn set_scenes(&self, scenes: SceneCollection) -> Result<(), RecorderError> {
        let scenes = scenes.validated()?;
        let switched = {
            let mut current = self.shared.scenes.lock();
            self.shared.program.update(&scenes.scenes);
            let switched = (current.active != scenes.active)
                .then(|| scenes.active_scene().cloned())
                .flatten();
            *current = scenes;
            switched
        };
        match switched {
            Some(scene) => self.show(scene, None),
            None => self.send(Request::SaveScenes),
        }
        Ok(())
    }

    /// Switches to the scene with this id or name, fading for `transition` or as long as the settings
    /// say.
    pub fn switch_scene(
        &self,
        id_or_name: &str,
        transition: Option<Duration>,
    ) -> Result<SceneId, RecorderError> {
        let scene = self.activate(|scenes| scenes.find(id_or_name).cloned());
        let scene = scene.ok_or_else(|| RecorderError::UnknownScene(id_or_name.to_owned()))?;
        let id = scene.id.clone();
        self.show(scene, transition);
        Ok(id)
    }

    /// Switches to the scene after the active one.
    pub fn next_scene(&self) {
        if let Some(scene) = self.activate(|scenes| scenes.next().cloned()) {
            self.show(scene, None);
        }
    }

    fn activate(&self, choose: impl FnOnce(&SceneCollection) -> Option<Scene>) -> Option<Scene> {
        let mut scenes = self.shared.scenes.lock();
        let scene = choose(&scenes)?;
        scenes.active = scene.id.clone();
        Some(scene)
    }

    fn show(&self, scene: Scene, transition: Option<Duration>) {
        let id = scene.id.clone();
        let fade = transition.unwrap_or_else(|| self.shared.settings.lock().transition());
        self.shared.program.switch(scene, fade);
        self.shared.state.lock().scene = Some(id.clone());
        self.shared.events.publish(RecorderEvent::SceneChanged(id));
        self.send(Request::SaveScenes);
    }

    /// The picture of the program as BGRA frames, for a preview or a virtual camera. Drop the
    /// receiver to end it.
    pub fn frames(&self, options: PreviewOptions) -> VideoRx {
        self.shared.program.subscribe(options)
    }

    /// Adds the recorder's commands: `recorder.start`, `.stop`, `.toggle`, `.pause`, `.mark`
    /// (`{"label": "…"}`), `.save_replay` (`{"seconds": 30}`), `.toggle_replay`, and `scene.switch`
    /// (`{"scene": "id or name", "transition_ms": 300}`; without a scene it goes to the next one).
    pub fn register_commands(&self, registry: &CommandRegistry) {
        let add = |command: Command, run: fn(&Self, &Invocation) -> Result<(), CommandError>| {
            let handle = self.clone();
            registry.register(
                command,
                Arc::new(move |invocation| run(&handle, invocation)),
            );
        };
        let command = |id: &str, title: &str, keywords: &[&str], icon: &str| {
            Command::new(id, title)
                .with_category("Recorder")
                .with_keywords(keywords.iter().copied())
                .with_icon(icon)
        };
        add(
            command(START, "Start recording", &["capture", "record"], "circle"),
            |handle, _| {
                if handle.is_recording() {
                    return Err(CommandError::failed(RecorderError::AlreadyRecording));
                }
                drop(handle.start(StartOptions::default()));
                Ok(())
            },
        );
        add(
            command(
                STOP,
                "Stop recording",
                &["capture", "record", "end"],
                "square",
            ),
            |handle, _| {
                handle.needs_recording()?;
                drop(handle.stop());
                Ok(())
            },
        );
        add(
            command(TOGGLE, "Toggle recording", &["capture", "record"], "circle"),
            |handle, _| {
                handle.toggle();
                Ok(())
            },
        );
        add(
            command(PAUSE, "Pause or resume recording", &["continue"], "pause"),
            |handle, _| {
                handle.needs_recording()?;
                drop(handle.toggle_pause());
                Ok(())
            },
        );
        add(
            command(MARK, "Set a mark", &["chapter", "bookmark"], "bookmark"),
            |handle, invocation| {
                let args: Option<MarkArgs> = invocation.parse_args()?;
                let replay = handle.shared.state.lock().replay.active;
                if !replay {
                    handle.needs_recording()?;
                }
                drop(handle.mark(args.and_then(|args| args.label)));
                Ok(())
            },
        );
        add(
            command(
                SAVE_REPLAY,
                "Save replay",
                &["clip", "instant replay"],
                "history",
            ),
            |handle, invocation| {
                let args: Option<ReplayArgs> = invocation.parse_args()?;
                if !handle.shared.state.lock().replay.active {
                    return Err(CommandError::failed(RecorderError::ReplayOff));
                }
                let seconds = args.and_then(|args| args.seconds);
                drop(handle.save_replay(seconds.map(Duration::from_secs)));
                Ok(())
            },
        );
        add(
            command(
                TOGGLE_REPLAY,
                "Toggle instant replay",
                &["clip", "buffer"],
                "history",
            ),
            |handle, _| {
                let active = handle.shared.state.lock().replay.active;
                drop(handle.ask(|reply| Request::Replay(!active, reply)));
                Ok(())
            },
        );
        add(
            command(
                SWITCH,
                "Switch scene",
                &["next scene", "transition"],
                "layers",
            ),
            |handle, invocation| {
                let args: Option<SwitchArgs> = invocation.parse_args()?;
                let Some(SwitchArgs {
                    scene,
                    transition_ms,
                }) = args
                else {
                    handle.next_scene();
                    return Ok(());
                };
                let transition = transition_ms.map(Duration::from_millis);
                handle
                    .switch_scene(&scene, transition)
                    .map_err(CommandError::failed)?;
                Ok(())
            },
        );
    }

    fn needs_recording(&self) -> Result<(), CommandError> {
        match self.is_recording() {
            true => Ok(()),
            false => Err(CommandError::failed(RecorderError::NotRecording)),
        }
    }
}

#[derive(Deserialize)]
struct MarkArgs {
    label: Option<String>,
}

#[derive(Deserialize)]
struct ReplayArgs {
    seconds: Option<u64>,
}

#[derive(Deserialize)]
struct SwitchArgs {
    scene: String,
    transition_ms: Option<u64>,
}

/// A session in use.
struct Running {
    session: Arc<Session>,
    /// Whether it records the single sources.
    sources: bool,
    warned: bool,
    drafted: Instant,
}

/// The state of the recorder's thread.
struct Control {
    shared: Arc<Shared>,
    hub: SourceHub,
    settings: RecorderSettings,
    setup: RecordingSetup,
    /// With the setting it was made for.
    catalog: Option<(String, EncoderCatalog)>,
    call: Option<CallInfo>,
    roster: Roster,
    recording: Option<Running>,
    replay: Option<Running>,
    /// Threads that complete recordings and save replays.
    finishing: Vec<JoinHandle<()>>,
    replay_cache: PathBuf,
    scenes_file: PathBuf,
    setup_file: PathBuf,
    disk_free: Option<u64>,
}

fn now_ms() -> u64 {
    MediaClock::now().as_millis() as u64
}

impl Control {
    fn run(mut self, requests: &Receiver<Request>) {
        if self.settings.replay_on_start {
            let _ = self.start_replay();
        }
        let mut next_state = Instant::now();
        let mut next_disk = Instant::now();
        loop {
            let active =
                self.recording.is_some() || self.replay.is_some() || !self.finishing.is_empty();
            let request = if active {
                let until = next_state.min(next_disk);
                match requests.recv_deadline(until) {
                    Ok(request) => Some(request),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return self.shut_down(),
                }
            } else {
                match requests.recv() {
                    Ok(request) => Some(request),
                    Err(_) => return self.shut_down(),
                }
            };
            match request {
                Some(Request::Shutdown) => return self.shut_down(),
                Some(request) => {
                    self.handle(request);
                    self.publish_state(None);
                }
                None => {}
            }
            let now = Instant::now();
            if now >= next_disk {
                next_disk = now + DISK_INTERVAL;
                self.check_disk();
                self.save_draft();
            }
            if now >= next_state {
                next_state = now + STATE_INTERVAL;
                self.publish_state(None);
            }
        }
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Start(options, reply) => {
                let result = self.start(&options);
                self.answer("starting the recording", result, &reply);
            }
            Request::Stop(reply) => self.stop(Some(reply)),
            Request::Pause(paused, reply) => {
                let result = match &self.recording {
                    Some(running) => {
                        match paused.unwrap_or(!running.session.is_paused()) {
                            true => running.session.pause(),
                            false => running.session.resume(),
                        }
                        Ok(())
                    }
                    None => Err(RecorderError::NotRecording),
                };
                self.answer("pausing", result, &reply);
            }
            Request::Mark(label, reply) => {
                let result = self.mark(label);
                self.answer("setting a mark", result, &reply);
            }
            Request::Replay(true, reply) => {
                let result = self.start_replay();
                self.answer("starting instant replay", result, &reply);
            }
            Request::Replay(false, reply) => {
                self.stop_replay();
                self.answer("stopping instant replay", Ok(()), &reply);
            }
            Request::SaveReplay(length, reply) => self.save_replay(length, reply),
            Request::Settings(settings) => self.set_settings(*settings),
            Request::Setup(setup) => self.set_setup(setup),
            Request::Call(call) => self.call = call,
            Request::People(people) => {
                let now = now_ms();
                self.roster.update(now, &people);
                if self.recording.is_none() {
                    let keep = self.settings.replay_length().as_millis() as u64;
                    self.roster.forget(now, keep + ROSTER_SLACK_MS);
                }
            }
            Request::SaveScenes => {
                let scenes = self.shared.scenes.lock().clone();
                self.report("saving the scenes", scenes.save(&self.scenes_file));
            }
            Request::Encoders(codec, reply) => {
                let catalog = self.catalog();
                let find = move || {
                    let found = catalog.and_then(|catalog| catalog.working(codec));
                    let _ = reply.send(found.map(|encoders| encoders.to_vec()));
                };
                let _ = thread::Builder::new()
                    .name("deck-encoders".into())
                    .spawn(find);
            }
            Request::Finished => {
                let (done, running) = self.finishing.drain(..).partition(JoinHandle::is_finished);
                self.finishing = running;
                for thread in done {
                    let _ = thread.join();
                }
            }
            // Handled by the loop.
            Request::Shutdown => {}
        }
    }

    fn report(&self, what: &str, result: Result<(), RecorderError>) {
        if let Err(error) = result {
            log::error!("{what}: {error}");
            self.shared.events.publish(RecorderEvent::Failed {
                what: what.to_owned(),
                reason: error.to_string(),
            });
        }
    }

    /// Replies, and tells everybody about a failure. The state is up to date before, for those who
    /// wait for the reply and then look at it.
    fn answer<T>(&self, what: &str, result: Result<T, RecorderError>, reply: &ReplyTo<T>) {
        self.publish_state(None);
        answer(&self.shared.events, what, result, reply);
    }

    fn catalog(&mut self) -> Result<EncoderCatalog, RecorderError> {
        let wanted = &self.settings.ffmpeg_path;
        if let Some((path, catalog)) = &self.catalog
            && path == wanted
            && catalog.ffmpeg().path().exists()
        {
            return Ok(catalog.clone());
        }
        let ffmpeg = Ffmpeg::locate(self.settings.ffmpeg())?;
        log::info!(
            "using ffmpeg {} at {}",
            ffmpeg.version(),
            ffmpeg.path().display()
        );
        let catalog = EncoderCatalog::new(ffmpeg);
        self.catalog = Some((wanted.clone(), catalog.clone()));
        Ok(catalog)
    }

    fn plan(
        &mut self,
        destination: Destination,
        program: bool,
        sources: bool,
    ) -> Result<SessionPlan, RecorderError> {
        Ok(SessionPlan {
            destination,
            settings: self.settings.clone(),
            catalog: self.catalog()?,
            hub: self.hub.clone(),
            events: self.shared.events.clone(),
            call: self.call.clone().unwrap_or_default(),
            program,
            audio: self.setup.audio.clone(),
            sources: match sources {
                true => self.setup.sources.clone(),
                false => Vec::new(),
            },
            rate: {
                let scenes = self.shared.scenes.lock();
                scenes
                    .active_scene()
                    .map_or(FrameRate::FPS_60, |scene| scene.fps)
            },
        })
    }

    /// Creates a folder for a recording.
    fn new_folder(
        &self,
        template: &str,
        kind: &str,
        title: Option<String>,
    ) -> Result<PathBuf, RecorderError> {
        let output = self.settings.output_folder();
        disk::require(&output, self.settings.min_free())?;
        let call = self.call.as_ref();
        let parent = match call {
            Some(call) => call_folder(&output, call)?,
            None => output,
        };
        let scene = self
            .shared
            .scenes
            .lock()
            .active_scene()
            .map(|scene| scene.name.clone());
        let context = NameContext {
            unix_ms: unix_ms(),
            kind: kind.to_owned(),
            scene: scene.unwrap_or_default(),
            title: title
                .or_else(|| call.map(|call| call.channel_name.clone()))
                .unwrap_or_default(),
        };
        create_unique_dir(&parent.join(expand_template(template, &context)))
    }

    fn start(&mut self, options: &StartOptions) -> Result<PathBuf, RecorderError> {
        if self.recording.is_some() {
            return Err(RecorderError::AlreadyRecording);
        }
        self.publish_state(Some(Phase::Starting));
        let program = options.program.unwrap_or(self.settings.record_program);
        let sources = options.sources.unwrap_or(self.settings.record_sources);
        if !program && (!sources || self.setup.sources.is_empty()) {
            return Err(RecorderError::NothingToRecord);
        }
        // Without ffmpeg there should be no folder either.
        self.catalog()?;
        let template = self.settings.name_template.clone();
        let folder = self.new_folder(&template, "recording", options.title.clone())?;
        let plan = self.plan(Destination::Folder(folder.clone()), program, sources)?;
        let session = Session::start(plan, &self.shared.program).inspect_err(|_| {
            // Made a moment ago, and what is in it is not a recording.
            let _ = fs::remove_dir_all(&folder);
        })?;
        self.report("saving the manifest", session.save_draft(&self.roster));
        self.recording = Some(Running {
            session: Arc::new(session),
            sources,
            warned: false,
            drafted: Instant::now(),
        });
        self.shared.events.publish(RecorderEvent::Started {
            folder: folder.clone(),
        });
        Ok(folder)
    }

    /// Runs something that takes long on a thread of its own.
    fn finish(&mut self, name: &str, work: impl FnOnce() + Send + 'static) {
        let shared = self.shared.clone();
        let run = move || {
            work();
            let _ = shared.requests.send(Request::Finished);
        };
        match thread::Builder::new().name(name.to_owned()).spawn(run) {
            Ok(thread) => self.finishing.push(thread),
            Err(error) => self.report(name, Err(RecorderError::io("cannot start a thread")(error))),
        }
    }

    fn stop(&mut self, reply: Option<ReplyTo<SavedRecording>>) {
        let events = self.shared.events.clone();
        let reply = reply.unwrap_or_else(|| flume::bounded(1).0);
        let Some(running) = self.recording.take() else {
            return self.answer("stopping", Err(RecorderError::NotRecording), &reply);
        };
        // Now, not when the thread gets to it.
        running.session.stop();
        let roster = self.roster.clone();
        self.finish("deck-finish", move || {
            let result = running.session.finish(&roster).map(SavedRecording::from);
            if let Ok(saved) = &result {
                events.publish(RecorderEvent::Finished {
                    folder: saved.folder.clone(),
                    program: saved.program.clone(),
                });
            }
            answer(&events, "completing the recording", result, &reply);
        });
    }

    fn mark(&self, label: Option<String>) -> Result<Duration, RecorderError> {
        let in_replay = self.replay.as_ref().map(|r| r.session.mark(label.clone()));
        let in_recording = self.recording.as_ref().map(|r| r.session.mark(label));
        let (at, label) = in_recording
            .or(in_replay)
            .ok_or(RecorderError::NotRecording)?;
        self.shared
            .events
            .publish(RecorderEvent::Marked { at, label });
        Ok(at)
    }

    fn start_replay(&mut self) -> Result<(), RecorderError> {
        if self.replay.is_some() {
            return Ok(());
        }
        let folder = match self.settings.replay_storage {
            ReplayStorage::Memory => None,
            ReplayStorage::Disk => {
                disk::require(&self.replay_cache, self.settings.min_free())?;
                Some(self.replay_cache.clone())
            }
        };
        let destination = Destination::Rings {
            length: self.settings.replay_length(),
            folder,
        };
        let sources = self.settings.replay_sources;
        let program = self.settings.record_program || !sources || self.setup.sources.is_empty();
        let plan = self.plan(destination, program, sources)?;
        let session = Session::start(plan, &self.shared.program)?;
        self.replay = Some(Running {
            session: Arc::new(session),
            sources,
            warned: false,
            drafted: Instant::now(),
        });
        Ok(())
    }

    fn stop_replay(&mut self) {
        if let Some(running) = self.replay.take() {
            running.session.stop();
            // Its threads take a moment to end.
            self.finish("deck-replay-end", move || drop(running));
        }
    }

    fn save_replay(&mut self, length: Option<Duration>, reply: ReplyTo<SavedRecording>) {
        const WHAT: &str = "saving the replay";
        let Some(session) = self.replay.as_ref().map(|running| running.session.clone()) else {
            return self.answer(WHAT, Err(RecorderError::ReplayOff), &reply);
        };
        let template = self.settings.replay_template.clone();
        let folder = match self.new_folder(&template, "replay", None) {
            Ok(folder) => folder,
            Err(error) => return self.answer(WHAT, Err(error), &reply),
        };
        let longest = self.settings.replay_length();
        let length = length.map_or(longest, |length| {
            length.clamp(Duration::from_secs(1), longest)
        });
        let events = self.shared.events.clone();
        let roster = self.roster.clone();
        // The end is now, however long the thread takes to start.
        let end = session.now();
        self.finish("deck-replay-save", move || {
            let result = session
                .save_replay(end, length, &folder, &roster)
                .map(SavedRecording::from);
            match &result {
                Ok(saved) => {
                    events.publish(RecorderEvent::ReplaySaved {
                        folder: saved.folder.clone(),
                        program: saved.program.clone(),
                    });
                }
                Err(_) => {
                    // A part of a replay is still in the buffer to be saved again.
                    let _ = fs::remove_dir_all(&folder);
                }
            }
            answer(&events, WHAT, result, &reply);
        });
    }

    fn set_settings(&mut self, settings: RecorderSettings) {
        let old = std::mem::replace(&mut self.settings, settings);
        if self.replay.is_none() || !concerns_replay(&old, &self.settings) {
            return;
        }
        self.stop_replay();
        let result = self.start_replay();
        self.report("starting instant replay", result);
    }

    fn set_setup(&mut self, setup: RecordingSetup) {
        let old = std::mem::replace(&mut self.setup, setup);
        for running in self.recording.iter().chain(&self.replay) {
            running.session.set_audio(&self.setup.audio);
            let added = self
                .setup
                .sources
                .iter()
                .filter(|s| !old.sources.contains(s));
            for source in added.filter(|_| running.sources) {
                let what = format!("recording {}", source.name);
                self.report(&what, running.session.add_source(source));
            }
        }
        self.report("saving the setup", self.setup.save(&self.setup_file));
    }

    fn check_disk(&mut self) {
        let limit = self.settings.min_free();
        if let Some(running) = &mut self.recording {
            let folder = running.session.folder().map(Path::to_owned);
            self.disk_free = folder.and_then(|folder| disk::free(&folder));
            if let Some(free) = self.disk_free {
                if free < limit.saturating_mul(2) && !running.warned {
                    running.warned = true;
                    self.shared
                        .events
                        .publish(RecorderEvent::LowDiskSpace { free });
                }
                if free < limit {
                    log::warn!("stopping the recording: {free} bytes are free");
                    self.report(
                        "recording",
                        Err(RecorderError::LowDiskSpace {
                            path: self.settings.output_folder(),
                            free,
                            needed: limit,
                        }),
                    );
                    self.stop(None);
                }
            }
        }
        if self.replay.is_some()
            && self.settings.replay_storage == ReplayStorage::Disk
            && let Err(error) = disk::require(&self.replay_cache, limit)
        {
            self.report("instant replay", Err(error));
            self.stop_replay();
        }
    }

    fn save_draft(&mut self) {
        if let Some(running) = &mut self.recording
            && running.drafted.elapsed() > DRAFT_INTERVAL
        {
            running.drafted = Instant::now();
            if let Err(error) = running.session.save_draft(&self.roster) {
                log::warn!("cannot save the manifest: {error}");
            }
        }
    }

    fn publish_state(&self, phase: Option<Phase>) {
        let scene = self.shared.scenes.lock().active.clone();
        let mut state = RecorderState {
            finishing: self.finishing.len(),
            disk_free: self.disk_free,
            scene: Some(scene),
            render_time: self.shared.program.render_time(),
            ..RecorderState::default()
        };
        if let Some(Running { session, .. }) = &self.recording {
            let stats = session.stats();
            state.phase = match session.is_paused() {
                true => Phase::Paused,
                false => Phase::Recording,
            };
            state.elapsed = stats.elapsed;
            state.bytes_written = stats.bytes;
            state.dropped_frames = stats.dropped;
            state.encoder_speed = stats.speed;
            state.encoder = stats.encoder;
            state.marks = stats.marks;
            state.folder = session.folder().map(Path::to_owned);
        }
        if let Some(Running { session, .. }) = &self.replay {
            let stats = session.stats();
            state.replay = ReplayState {
                active: true,
                buffered: stats.buffered,
                bytes: stats.bytes,
            };
        }
        state.phase = phase.unwrap_or(state.phase);
        *self.shared.state.lock() = state.clone();
        self.shared
            .events
            .publish(RecorderEvent::State(Box::new(state)));
    }

    fn shut_down(mut self) {
        self.stop_replay();
        if self.recording.is_some() {
            self.stop(None);
        }
        for thread in self.finishing.drain(..) {
            let _ = thread.join();
        }
        self.publish_state(None);
    }
}

fn answer<T>(events: &Events, what: &str, result: Result<T, RecorderError>, reply: &ReplyTo<T>) {
    if let Err(error) = &result {
        log::warn!("{what}: {error}");
        events.publish(RecorderEvent::Failed {
            what: what.to_owned(),
            reason: error.to_string(),
        });
    }
    // Nobody has to wait for it.
    let _ = reply.send(result);
}

/// Whether the replay buffer has to start again after a change.
fn concerns_replay(old: &RecorderSettings, new: &RecorderSettings) -> bool {
    let relevant = |s: &RecorderSettings| {
        (
            (
                s.codec,
                s.encoder,
                s.quality,
                s.audio_codec,
                s.audio_bitrate,
            ),
            (
                s.replay_seconds,
                s.replay_storage,
                s.replay_sources,
                s.record_program,
            ),
            (s.audio_files, s.container, s.source_fps),
            s.ffmpeg_path.clone(),
        )
    };
    relevant(old) != relevant(new)
}

/// The folder of a call, laid out like the call recorder does.
fn call_folder(output: &Path, call: &CallInfo) -> Result<PathBuf, RecorderError> {
    let channel = call.channel_id.as_deref().unwrap_or_default();
    match call.call_type {
        CallType::Server => {
            let id = call.guild_id.as_deref().unwrap_or_default();
            let server = ensure_id_folder(output, "Server ", &call.guild_name, id)?;
            ensure_id_folder(&server, "", &call.channel_name, channel)
        }
        CallType::Dm => {
            let peer = call.peer_user_id.as_deref().unwrap_or(channel);
            ensure_id_folder(output, "DM ", &call.peer_username, peer)
        }
        CallType::DmGroup => ensure_id_folder(output, "DM Group ", &call.channel_name, channel),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::NoSources;
    use serde_json::json;

    fn recorder(change: impl FnOnce(&mut RecorderSettings)) -> (tempfile::TempDir, Recorder) {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = RecorderSettings {
            output_dir: dir.path().join("out").display().to_string(),
            min_free_gb: 0.1,
            ..RecorderSettings::default()
        };
        change(&mut settings);
        let paths = Paths::with_root(dir.path());
        let recorder = Recorder::start(&paths, settings, Arc::new(NoSources)).unwrap();
        (dir, recorder)
    }

    #[test]
    fn a_missing_ffmpeg_is_a_typed_error_and_leaves_nothing_behind() {
        let (dir, recorder) = recorder(|s| s.ffmpeg_path = "/nowhere/ffmpeg".into());
        let handle = recorder.handle();
        let events = handle.subscribe();
        let error = handle.start(StartOptions::default()).wait().unwrap_err();
        assert!(matches!(&error, RecorderError::FfmpegMissing { hint } if hint.contains("nstall")));
        let error = handle.start_replay().wait().unwrap_err();
        assert!(matches!(error, RecorderError::FfmpegMissing { .. }));
        assert!(
            events
                .try_iter()
                .any(|e| matches!(e, RecorderEvent::Failed { .. }))
        );
        assert!(!dir.path().join("out").exists());
        assert!(matches!(
            handle.stop().wait(),
            Err(RecorderError::NotRecording)
        ));
        assert!(matches!(
            handle.save_replay(None).wait(),
            Err(RecorderError::ReplayOff)
        ));
        drop(recorder);
        assert!(matches!(handle.pause().wait(), Err(RecorderError::Closed)));
    }

    #[test]
    fn needs_something_to_record_and_space_for_it() {
        let (_dir, first) = recorder(|s| s.record_program = false);
        let result = first.handle().start(StartOptions::default()).wait();
        assert!(matches!(result, Err(RecorderError::NothingToRecord)));
    }

    #[test]
    fn commands_switch_scenes_and_scenes_are_saved() {
        let (dir, recorder) = recorder(|_| {});
        let handle = recorder.handle();
        let registry = CommandRegistry::new();
        handle.register_commands(&registry);
        assert_eq!(registry.list().len(), 8);
        let mut scenes = SceneCollection::of(Scene::new("One"));
        scenes.scenes.push(Scene::new("Two"));
        let second = scenes.scenes[1].id.clone();
        handle.set_scenes(scenes.clone()).unwrap();
        let switch = |args| registry.invoke(&Invocation::with_args("scene.switch", args));
        switch(json!({ "scene": "two", "transition_ms": 0 })).unwrap();
        assert_eq!(handle.scenes().active, second);
        assert_eq!(handle.state().scene, Some(second.clone()));
        assert!(matches!(
            switch(json!({ "scene": "?" })),
            Err(CommandError::Failed { .. })
        ));
        assert!(matches!(
            switch(json!({ "scene": 1 })),
            Err(CommandError::InvalidArgs { .. })
        ));
        registry.invoke(&Invocation::new("scene.switch")).unwrap();
        assert_eq!(handle.scenes().active, scenes.active);
        handle.switch_scene(second.as_str(), None).unwrap();
        for command in [
            "recorder.stop",
            "recorder.pause",
            "recorder.mark",
            "recorder.save_replay",
        ] {
            let result = registry.invoke(&Invocation::new(command));
            assert!(
                matches!(result, Err(CommandError::Failed { .. })),
                "{command}"
            );
        }
        drop(recorder);
        let file = dir.path().join("data/recorder/scenes.json");
        assert_eq!(SceneCollection::load(file).unwrap().active, second);
    }

    #[test]
    fn broken_files_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        let data = dir.path().join("data/recorder");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("scenes.json"), "{").unwrap();
        let settings = RecorderSettings::default();
        let recorder = Recorder::start(&paths, settings, Arc::new(NoSources)).unwrap();
        assert_eq!(recorder.handle().scenes().scenes.len(), 1);
        assert_eq!(fs::read(data.join("scenes.broken.json")).unwrap(), b"{");
    }

    #[test]
    fn folders_of_calls() {
        let dir = tempfile::tempdir().unwrap();
        let mut call = CallInfo {
            guild_id: Some("1".into()),
            guild_name: "Guild".into(),
            channel_id: Some("2".into()),
            channel_name: "General".into(),
            peer_user_id: Some("3".into()),
            peer_username: "ann".into(),
            ..CallInfo::default()
        };
        let mut folder = |kind| {
            call.call_type = kind;
            let path = call_folder(dir.path(), &call).unwrap();
            assert!(path.is_dir());
            path.strip_prefix(dir.path()).unwrap().to_owned()
        };
        let server: PathBuf = ["Server Guild (1)", "General (2)"].iter().collect();
        assert_eq!(folder(CallType::Server), server);
        assert_eq!(folder(CallType::Dm), Path::new("DM ann (3)"));
        assert_eq!(folder(CallType::DmGroup), Path::new("DM Group General (2)"));
    }
}
