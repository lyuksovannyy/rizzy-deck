//! The recorder as the application sees it, and the thread that runs it.

use crate::commands::Bindings;
use crate::disk;
use crate::encoder::{AudioSupport, Encoder, EncoderCatalog, VideoCodec};
use crate::error::RecorderError;
use crate::events::{Events, Phase, RecorderEvent, RecorderState, ReplayState, TrackState};
use crate::feed::Feed;
use crate::ffmpeg::Ffmpeg;
use crate::hub::{SourceHub, SourceStatus};
use crate::manifest::{CallInfo, CallType, ParticipantState, Roster};
use crate::naming::{NameContext, create_unique_dir, ensure_id_folder, expand_template};
use crate::pacing::FrameRate;
use crate::program::{PreviewOptions, Program};
use crate::rates::{FrameReport, Shortfall};
use crate::ring::length_that_fits;
use crate::scene::{CanvasSize, Scene, SceneCollection, SceneId, SourceSpec};
use crate::session::{Destination, Saved, Session, SessionPlan, separate_streams};
use crate::settings::{RecorderSettings, ReplayStorage};
use crate::setup::{AudioTrackSpec, IsoSource, RecorderMode, RecordingSetup};
use crate::source::SourceProvider;
use deck_core::fs::{SetAside, set_aside};
use deck_core::media::{MediaClock, SourceId, VideoRx};
use deck_core::paths::Paths;
use flume::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often the state is published while something runs.
const STATE_INTERVAL: Duration = Duration::from_millis(500);
const DISK_INTERVAL: Duration = Duration::from_secs(2);
/// How often the manifest of a running recording is brought up to date.
const DRAFT_INTERVAL: Duration = Duration::from_secs(10);
/// People who left stay known this much longer than a replay can be, in milliseconds.
const ROSTER_SLACK_MS: u64 = 60_000;
/// A session that was stopped holds the format of the program for a moment, but not longer than
/// this if all is well.
const UNLOCK_PATIENCE: Duration = Duration::from_secs(1);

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
    /// Files the program goes on in, in order, if its encoder had to be replaced.
    pub more_files: Vec<PathBuf>,
}

impl From<Saved> for SavedRecording {
    fn from(saved: Saved) -> Self {
        Self {
            folder: saved.folder,
            program: saved.program,
            more_files: saved.more_files,
        }
    }
}

enum Request {
    Start(StartOptions, ReplyTo<PathBuf>),
    Stop(ReplyTo<SavedRecording>),
    /// To this state, or to the other one. `done` if the handle has done it already.
    Pause {
        paused: Option<bool>,
        done: bool,
        reply: ReplyTo<()>,
    },
    /// At this time of the media clock. `done` is the result if the handle has set it already.
    Mark {
        at: Duration,
        label: Option<String>,
        done: Option<Duration>,
        reply: ReplyTo<Duration>,
    },
    Replay(bool, ReplyTo<()>),
    /// The end, as a time of the media clock, and the length.
    SaveReplay(Duration, Option<Duration>, ReplyTo<SavedRecording>),
    Settings(Box<RecorderSettings>),
    Setup(RecordingSetup),
    Calls(bool),
    Call(Option<CallInfo>),
    People(Vec<ParticipantState>),
    Matched(Vec<IsoSource>),
    SaveScenes,
    Encoders(VideoCodec, ReplyTo<Vec<Encoder>>),
    AudioSupport(ReplyTo<AudioSupport>),
    /// The thread with this number has done its work.
    Finished(u64),
    #[cfg(test)]
    Try(Box<dyn FnOnce(&mut Control) + Send>),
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
    hub: SourceHub,
    /// Those that have a scene of their own.
    feeds: Mutex<Vec<Weak<Feed>>>,
    /// The running sessions. The recorder's thread can be busy starting something for seconds, and
    /// pausing, marking and stopping has to happen when it is asked for.
    recording: Mutex<Option<Arc<Session>>>,
    replay: Mutex<Option<Arc<Session>>>,
    commands: Bindings,
    unreadable: Vec<UnreadableFile>,
}

impl Shared {
    /// Makes a feed show what it should, with the scenes as they are now.
    fn follow_feed(&self, feed: &Feed) {
        let fade = self.settings.lock().transition();
        let scenes = self.scenes.lock().clone();
        feed.follow(&scenes, &self.program, &self.hub, fade);
    }

    fn follow_feeds(&self) {
        let mut feeds = self.feeds.lock();
        feeds.retain(|feed| feed.strong_count() > 0);
        let feeds: Vec<_> = {
            let open = feeds.iter().filter_map(Weak::upgrade).collect();
            drop(feeds);
            open
        };
        for feed in feeds {
            self.follow_feed(&feed);
        }
    }

    /// Sets a mark in what is running. The time is that in the recording, if there is one.
    fn mark(&self, at: Duration, label: Option<String>) -> Option<Duration> {
        let set = |session: &Mutex<Option<Arc<Session>>>| {
            let session = session.lock().clone()?;
            Some(session.mark(at, label.clone()))
        };
        let in_replay = set(&self.replay);
        let (at, label) = set(&self.recording).or(in_replay)?;
        self.events.publish(RecorderEvent::Marked { at, label });
        Some(at)
    }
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
        let mut unreadable = Vec::new();
        let scenes = load_or_keep(
            &scenes_file,
            |file| SceneCollection::load(file),
            &mut unreadable,
        );
        let setup = load_or_keep(
            &setup_file,
            |file| RecordingSetup::load(file),
            &mut unreadable,
        );
        // What could not be moved away must not be written over.
        let writable = |path: PathBuf| {
            let is_stuck = unreadable.iter().any(
                |other| matches!(other, UnreadableFile::InPlace { file, .. } if *file == path),
            );
            (!is_stuck).then_some(path)
        };
        let (scenes_file, setup_file) = (writable(scenes_file), writable(setup_file));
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
            hub: hub.clone(),
            feeds: Mutex::default(),
            recording: Mutex::default(),
            replay: Mutex::default(),
            commands: Bindings::default(),
            unreadable,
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
            has_calls: true,
            call: None,
            roster: Roster::default(),
            people: Vec::new(),
            matched: Vec::new(),
            recording: None,
            replay: None,
            finishing: Vec::new(),
            next_finishing: 0,
            replay_cache,
            scenes_file,
            setup_file,
            disk_free: None,
            deferred: None,
            memory: disk::memory_for_replay(),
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
        // The commands keep the handle, and it the registries.
        self.handle.shared.commands.clear();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A file of the recorder that could not be read, so that it started with an empty one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnreadableFile {
    /// It is kept under another name.
    SetAside(SetAside),
    /// It could not be renamed. It stays as it is, and nothing is saved.
    InPlace {
        /// The file.
        file: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
}

/// Loads a file; one that cannot be read is put aside rather than overwritten.
fn load_or_keep<T: Default>(
    file: &Path,
    load: impl Fn(&Path) -> Result<T, RecorderError>,
    unreadable: &mut Vec<UnreadableFile>,
) -> T {
    load(file).unwrap_or_else(|error| {
        unreadable.push(match set_aside(file, &error) {
            Ok(aside) => UnreadableFile::SetAside(aside),
            Err(renaming) => {
                log::error!("{error}, and cannot rename {}: {renaming}", file.display());
                UnreadableFile::InPlace {
                    file: file.to_owned(),
                    reason: error.to_string(),
                }
            }
        });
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

    /// Files that could not be read when the recorder started: the user has to know that their
    /// scenes are not gone.
    pub fn unreadable_files(&self) -> &[UnreadableFile] {
        &self.shared.unreadable
    }

    pub(crate) fn bindings(&self) -> &Bindings {
        &self.shared.commands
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
        // Now, not when the thread gets to it. What is asked for next is for the next recording.
        let running = self.shared.recording.lock().take();
        if let Some(session) = running {
            session.stop();
        }
        self.expect_phase(Phase::Idle);
        self.ask(Request::Stop)
    }

    /// Shows at once what was asked for, so that toggling twice in a row starts and stops.
    fn expect_phase(&self, phase: Phase) {
        let mode = self.shared.setup.lock().mode;
        let mut state = self.shared.state.lock();
        if (state.phase == Phase::Idle) != (phase == Phase::Idle) {
            state.phase = phase;
            state.mode = mode;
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
        self.set_paused(Some(true))
    }

    /// Continues a paused recording.
    pub fn resume(&self) -> Reply<()> {
        self.set_paused(Some(false))
    }

    /// Pauses or continues.
    pub fn toggle_pause(&self) -> Reply<()> {
        self.set_paused(None)
    }

    fn set_paused(&self, paused: Option<bool>) -> Reply<()> {
        // One that is still starting gets the request when it runs.
        let running = self.shared.recording.lock().clone();
        if let Some(session) = &running {
            session.set_paused(paused);
        }
        self.ask(|reply| Request::Pause {
            paused,
            done: running.is_some(),
            reply,
        })
    }

    /// Sets a mark in the recording and the replay buffer, which becomes a chapter of the video.
    /// Replies with its time.
    pub fn mark(&self, label: Option<String>) -> Reply<Duration> {
        let at = MediaClock::now();
        // For a recording that is still starting, it has to wait.
        let starting = self.shared.state.lock().phase == Phase::Starting;
        let done = match starting {
            true => None,
            false => self.shared.mark(at, label.clone()),
        };
        self.ask(|reply| Request::Mark {
            at,
            label,
            done,
            reply,
        })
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
        let end = MediaClock::now();
        self.ask(|reply| Request::SaveReplay(end, length, reply))
    }

    /// Opens a picture source again that failed, without waiting for the next attempt, or that was
    /// [refused](crate::SourceError::Denied), which is not tried again by itself. Does nothing if the
    /// source works or is not in use.
    pub fn retry_source(&self, source: &SourceSpec) {
        self.shared.hub.retry_video(source);
    }

    /// How a picture source is doing: its size, and why it failed. `None` if nothing uses it now.
    pub fn source_status(&self, source: &SourceSpec) -> Option<SourceStatus> {
        self.shared.hub.video_status(source)
    }

    /// Like [`Self::retry_source`] for sound.
    pub fn retry_audio(&self, source: &SourceId) {
        self.shared.hub.retry_audio(source);
    }

    /// The encoders that work on this computer, the best one first. The first call for a codec tries
    /// all of them, which takes some seconds.
    pub fn encoders(&self, codec: VideoCodec) -> Reply<Vec<Encoder>> {
        self.ask(|reply| Request::Encoders(codec, reply))
    }

    /// Which kinds of sound the ffmpeg in use can make. A recording uses another one in place of what
    /// it cannot: see [`AudioSupport::codec`] and [`AudioSupport::format`].
    pub fn audio_support(&self) -> Reply<AudioSupport> {
        self.ask(Request::AudioSupport)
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

    /// Changes and saves the setup.
    ///
    /// In a running recording, gains and the mix change at once, and added sources get their files;
    /// removed ones are recorded until the end, and `record_separately` and new names only count for
    /// the next recording.
    ///
    /// Instant replay has no end, so there removed sources are closed at once, though what they sent
    /// can still be saved, and changed ones begin anew. If the audio streams of the program become
    /// others, the whole buffer starts again.
    pub fn set_setup(&self, setup: RecordingSetup) {
        *self.shared.setup.lock() = setup.clone();
        self.send(Request::Setup(setup));
    }

    /// Says whether there can be calls at all, which is so without this. If not, no recording waits for
    /// one, and what the setup has of people in calls is left out until there can be again.
    pub fn set_calls(&self, has_calls: bool) {
        self.send(Request::Calls(has_calls));
    }

    /// Says which call is being recorded, for the folder and the manifest of the next recording.
    pub fn set_call(&self, call: Option<CallInfo>) {
        self.send(Request::Call(call));
    }

    /// Says who is in the call now and whether they are muted. Call it on every change.
    pub fn set_participants(&self, people: Vec<ParticipantState>) {
        self.send(Request::People(people));
    }

    /// Says what [`SplitSetup::rules`](crate::SplitSetup::rules) add to the sources of split mode now.
    /// Call it on every change; a running recording gets what is new, and goes on with what is gone.
    pub fn set_matched(&self, sources: Vec<IsoSource>) {
        self.send(Request::Matched(sources));
    }

    /// All scenes.
    pub fn scenes(&self) -> SceneCollection {
        self.shared.scenes.lock().clone()
    }

    /// Changes and saves the scenes. What is on changes at once; if another scene is active, it is
    /// switched to.
    ///
    /// A video cannot change its size or frame rate. If those of the active scene are new, a running
    /// recording keeps the old ones ([`RecorderEvent::FormatDeferred`]), and the replay buffer
    /// starts again with the new ones, unless a recording is running, or else after it.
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
        self.shared.follow_feeds();
        self.sync_commands();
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

    /// Like [`Self::frames`] for one scene, whichever is on: it is drawn beside the program, in its
    /// own size and frame rate. `None` is the scene that is on. [`SceneFeed::set_scene`] changes that
    /// while the receiver stays the same.
    pub fn scene_frames(
        &self,
        scene: Option<SceneId>,
        options: PreviewOptions,
    ) -> (SceneFeed, VideoRx) {
        let (feed, frames) = Feed::new(options, scene);
        self.shared.feeds.lock().push(Arc::downgrade(&feed));
        self.shared.follow_feed(&feed);
        let feed = SceneFeed {
            shared: self.shared.clone(),
            feed,
        };
        (feed, frames)
    }
}

/// Chooses the scene of the frames of [`RecorderHandle::scene_frames`]. They end when it is dropped.
pub struct SceneFeed {
    shared: Arc<Shared>,
    feed: Arc<Feed>,
}

impl SceneFeed {
    /// Shows another scene from now on, or with `None` the one that is on.
    pub fn set_scene(&self, scene: Option<SceneId>) {
        self.feed.want(scene);
        self.shared.follow_feed(&self.feed);
    }

    /// The scene that was asked for; `None` for the one that is on.
    pub fn scene(&self) -> Option<SceneId> {
        Some(self.feed.wanted()?.0)
    }

    /// Whether the scene that was asked for does not exist, so that the one that is on is shown.
    pub fn is_missing(&self) -> bool {
        self.feed.wanted().is_some_and(|(_, exists)| !exists)
    }
}

impl Drop for SceneFeed {
    fn drop(&mut self) {
        self.feed.close(&self.shared.program);
    }
}

/// A session in use.
struct Running {
    session: Arc<Session>,
    /// Whether it records the single sources.
    sources: bool,
    warned: bool,
    drafted: Instant,
}

/// A thread that completes a recording or saves a replay.
struct Finishing {
    number: u64,
    thread: JoinHandle<()>,
    /// Where it writes to.
    folder: Option<PathBuf>,
}

/// The state of the recorder's thread.
struct Control {
    shared: Arc<Shared>,
    hub: SourceHub,
    settings: RecorderSettings,
    setup: RecordingSetup,
    /// With the setting it was made for.
    catalog: Option<(String, EncoderCatalog)>,
    /// Whether there can be calls at all.
    has_calls: bool,
    call: Option<CallInfo>,
    roster: Roster,
    /// What can be recorded of the people in the call now.
    people: Vec<IsoSource>,
    /// What the rules of split mode add now.
    matched: Vec<IsoSource>,
    recording: Option<Running>,
    replay: Option<Running>,
    /// Threads that complete recordings and save replays.
    finishing: Vec<Finishing>,
    /// The number of the next one.
    next_finishing: u64,
    replay_cache: PathBuf,
    /// `None` if the old one is there and can neither be read nor moved.
    scenes_file: Option<PathBuf>,
    setup_file: Option<PathBuf>,
    disk_free: Option<u64>,
    /// The format of the scene that has to wait for the end of the recording.
    deferred: Option<(CanvasSize, FrameRate)>,
    /// The most a replay buffer may take of the memory.
    memory: u64,
}

/// Saves, unless that would destroy a file somebody may want to repair.
fn save(
    file: &Option<PathBuf>,
    save: impl FnOnce(&Path) -> Result<(), RecorderError>,
) -> Result<(), RecorderError> {
    file.as_deref().map_or(Err(RecorderError::NotSaved), save)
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
                self.check_memory();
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
            Request::Pause {
                paused,
                done,
                reply,
            } => {
                let result = match &self.recording {
                    _ if done => Ok(()),
                    Some(running) => {
                        running.session.set_paused(paused);
                        Ok(())
                    }
                    None => Err(RecorderError::NotRecording),
                };
                self.answer("pausing", result, &reply);
            }
            Request::Mark {
                at,
                label,
                done,
                reply,
            } => {
                let set = done.or_else(|| self.shared.mark(at, label));
                let result = set.ok_or(RecorderError::NotRecording);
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
            Request::SaveReplay(end, length, reply) => self.save_replay(end, length, reply),
            Request::Settings(settings) => self.set_settings(*settings),
            Request::Setup(setup) => self.set_setup(setup),
            Request::Calls(has_calls) => self.has_calls = has_calls,
            Request::Call(call) => {
                let running = self.recording.iter().filter(|running| running.sources);
                for (running, call) in running.zip(&call) {
                    running.session.join_call(call);
                }
                self.call = call;
            }
            Request::People(people) => {
                let now = now_ms();
                self.roster.update(now, &people);
                if self.recording.is_none() {
                    let keep = self.settings.replay_length().as_millis() as u64;
                    self.roster.forget(now, keep + ROSTER_SLACK_MS);
                }
                let sources = people.into_iter().flat_map(|person| person.sources);
                let sources: Vec<_> = sources.collect();
                if self.people != sources {
                    let before = self.sources();
                    self.people = sources;
                    if self.sources() != before {
                        self.follow_sources();
                    }
                }
            }
            Request::Matched(sources) => {
                if self.matched != sources {
                    self.matched = sources;
                    self.follow_sources();
                }
            }
            Request::SaveScenes => {
                let scenes = self.shared.scenes.lock().clone();
                let result = save(&self.scenes_file, |file| scenes.save(file));
                self.report("saving the scenes", result);
                self.follow_format();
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
            Request::AudioSupport(reply) => {
                let catalog = self.catalog();
                let find = move || {
                    let _ = reply.send(catalog.and_then(|catalog| catalog.audio()));
                };
                let _ = thread::Builder::new()
                    .name("deck-encoders".into())
                    .spawn(find);
            }
            #[cfg(test)]
            Request::Try(run) => run(self),
            Request::Finished(number) => {
                let mut threads = self.finishing.iter();
                if let Some(at) = threads.position(|finishing| finishing.number == number) {
                    // The message was the last thing it did, but it may not have ended yet.
                    let _ = self.finishing.remove(at).thread.join();
                }
                self.follow_format();
            }
            // Handled by the loop.
            Request::Shutdown => {}
        }
    }

    /// Everything with a file of its own in this mode: what is selected, and what the rule for the
    /// call adds.
    fn sources_in(&self, mode: RecorderMode) -> Vec<IsoSource> {
        let mut sources = self.setup.sources_in(mode, &self.people);
        if mode == RecorderMode::Split && self.setup.split.rules.is_any() {
            for source in &self.matched {
                if !sources.iter().any(|other| other.same_media(source)) {
                    sources.push(source.clone());
                }
            }
        }
        sources.retain(|source| self.has_calls || !source.is_of_call());
        self.setup.mark_skipping(&mut sources);
        sources
    }

    /// The sound of the program, without that of people in calls while there can be none.
    fn audio(&self) -> Vec<AudioTrackSpec> {
        let mut audio = self.setup.audio.clone();
        audio.retain(|track| self.has_calls || !track.is_of_call());
        audio
    }

    /// Whether a recording that is started now may wait for people to come, or for what the rules of
    /// split mode are about.
    fn expects_people(&self) -> bool {
        let is_split = self.setup.mode == RecorderMode::Split;
        (is_split || self.has_calls) && self.setup.expects_people(self.setup.mode)
    }

    /// The same for what is started now.
    fn sources(&self) -> Vec<IsoSource> {
        self.sources_in(self.setup.mode)
    }

    /// Makes what is running record its [`Self::sources_in`]. It keeps the mode it began in.
    fn follow_sources(&self) {
        for running in self.recording.iter().chain(&self.replay) {
            if !running.sources {
                continue;
            }
            let sources = self.sources_in(running.session.mode());
            for (name, error) in running.session.set_sources(&sources) {
                self.report(&format!("recording {name}"), Err(error));
            }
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
        let mode = self.setup.mode;
        let catalog = self.catalog()?;
        let support = catalog.audio().unwrap_or_else(|error| {
            // The recording may work all the same.
            log::warn!("cannot tell which sound ffmpeg can make: {error}");
            AudioSupport::default()
        });
        Ok(SessionPlan {
            mode,
            destination,
            settings: self.settings.adapted_to(&support),
            lossless: support.lossless(),
            catalog,
            hub: self.hub.clone(),
            events: self.shared.events.clone(),
            call: self.call.clone(),
            program,
            audio: self.audio(),
            sources: match sources {
                true => self.sources(),
                false => Vec::new(),
            },
            expects_sources: sources && self.expects_people(),
            rate: match mode {
                RecorderMode::Split => self.setup.split.fps,
                RecorderMode::Standard => {
                    let scenes = self.shared.scenes.lock();
                    scenes
                        .active_scene()
                        .map_or(FrameRate::FPS_60, |scene| scene.fps)
                }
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
        let scene = {
            let scenes = self.shared.scenes.lock();
            scenes.active_scene().map(|scene| scene.name.clone())
        };
        let context = NameContext {
            title: title
                .or_else(|| call.map(|call| call.channel_name.clone()))
                .unwrap_or_default(),
            ..NameContext::of(self.setup.mode, kind, scene.as_deref())
        };
        create_unique_dir(&parent.join(expand_template(template, &context)))
    }

    fn start(&mut self, options: &StartOptions) -> Result<PathBuf, RecorderError> {
        if self.recording.is_some() {
            return Err(RecorderError::AlreadyRecording);
        }
        self.publish_state(Some(Phase::Starting));
        let mode = self.setup.mode;
        let (program, sources) = match mode {
            RecorderMode::Split => (false, true),
            RecorderMode::Standard => (
                options.program.unwrap_or(self.settings.record_program),
                options.sources.unwrap_or(self.settings.record_sources),
            ),
        };
        // It can also begin before the call does, and waits for it.
        let has_sources = self.expects_people() || !self.sources().is_empty();
        if !program && (!sources || !has_sources) {
            return Err(RecorderError::NothingToRecord);
        }
        // Without ffmpeg there should be no folder either.
        self.catalog()?;
        let template = self.settings.name_template.clone();
        let folder = self.new_folder(&template, "recording", options.title.clone())?;
        let plan = self.plan(Destination::Folder(folder.clone()), program, sources)?;
        // The buffer would force its old format on the recording.
        let wanted = self.shared.program.wanted_format();
        let replay = self.replay.as_ref().and_then(|r| r.session.format());
        let outdated = program && replay.is_some_and(|f| (f.size, f.rate) != wanted);
        if outdated {
            self.stop_replay();
        }
        if program && self.replay.is_none() {
            // The last frames of a recording that was stopped a moment ago.
            self.shared.program.wait_for_unlock(UNLOCK_PATIENCE);
        }
        let session = Session::start(plan, &self.shared.program).inspect_err(|_| {
            // Made a moment ago, and what is in it is not a recording.
            let _ = fs::remove_dir_all(&folder);
        });
        if outdated {
            let result = self.start_replay();
            self.report("starting instant replay", result);
        }
        let session = Arc::new(session?);
        self.report("saving the manifest", session.save_draft(&self.roster));
        *self.shared.recording.lock() = Some(session.clone());
        self.recording = Some(Running {
            session,
            sources,
            warned: false,
            drafted: Instant::now(),
        });
        self.deferred = None;
        self.shared.events.publish(RecorderEvent::Started {
            folder: folder.clone(),
        });
        Ok(folder)
    }

    /// Runs something that takes long on a thread of its own.
    fn finish(
        &mut self,
        name: &str,
        folder: Option<PathBuf>,
        work: impl FnOnce() + Send + 'static,
    ) {
        let number = self.next_finishing;
        self.next_finishing += 1;
        let shared = self.shared.clone();
        let run = move || {
            work();
            let _ = shared.requests.send(Request::Finished(number));
        };
        match thread::Builder::new().name(name.to_owned()).spawn(run) {
            Ok(thread) => self.finishing.push(Finishing {
                number,
                thread,
                folder,
            }),
            Err(error) => self.report(name, Err(RecorderError::io("cannot start a thread")(error))),
        }
    }

    fn stop(&mut self, reply: Option<ReplyTo<SavedRecording>>) {
        let events = self.shared.events.clone();
        let reply = reply.unwrap_or_else(|| flume::bounded(1).0);
        let Some(running) = self.recording.take() else {
            return self.answer("stopping", Err(RecorderError::NotRecording), &reply);
        };
        // Unless the handle did so when it was asked to.
        running.session.stop();
        *self.shared.recording.lock() = None;
        self.deferred = None;
        let roster = self.roster.clone();
        let folder = running.session.folder().map(Path::to_owned);
        self.finish("deck-finish", folder, move || {
            let result = running.session.finish(&roster).map(SavedRecording::from);
            if let Ok(saved) = &result {
                events.publish(RecorderEvent::Finished {
                    folder: saved.folder.clone(),
                    program: saved.program.clone(),
                    more_files: saved.more_files.clone(),
                });
            }
            answer(&events, "completing the recording", result, &reply);
        });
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
            length: self.settings.replay_length().into(),
            folder,
        };
        let sources = self.settings.replay_sources || self.setup.mode == RecorderMode::Split;
        let plan = self.plan(destination, self.replay_has_program(), sources)?;
        let session = Arc::new(Session::start(plan, &self.shared.program)?);
        *self.shared.replay.lock() = Some(session.clone());
        self.replay = Some(Running {
            session,
            sources,
            warned: false,
            drafted: Instant::now(),
        });
        Ok(())
    }

    /// The program is also kept if there would be nothing else, as long as there is no call.
    fn replay_has_program(&self) -> bool {
        if self.setup.mode == RecorderMode::Split {
            return false;
        }
        let waits_for_people = self.expects_people() && self.call.is_some();
        self.settings.record_program
            || !self.settings.replay_sources
            || (self.sources().is_empty() && !waits_for_people)
    }

    fn restart_replay(&mut self) {
        self.stop_replay();
        if self.recording.is_none() {
            self.shared.program.wait_for_unlock(UNLOCK_PATIENCE);
        }
        let result = self.start_replay();
        self.report("starting instant replay", result);
    }

    /// Looks whether the active scene has another size or frame rate than what is being encoded.
    fn follow_format(&mut self) {
        let wanted = self.shared.program.wanted_format();
        let differs = |running: &Option<Running>| {
            let format = running.as_ref().and_then(|r| r.session.format());
            format.is_some_and(|format| (format.size, format.rate) != wanted)
        };
        if self
            .recording
            .as_ref()
            .is_some_and(|r| r.session.has_program())
        {
            let deferred = differs(&self.recording).then_some(wanted);
            if deferred != self.deferred
                && let Some((size, fps)) = deferred
            {
                let event = RecorderEvent::FormatDeferred { size, fps };
                self.shared.events.publish(event);
            }
            self.deferred = deferred;
        } else if differs(&self.replay) {
            self.restart_replay();
        }
    }

    fn stop_replay(&mut self) {
        *self.shared.replay.lock() = None;
        if let Some(running) = self.replay.take() {
            running.session.stop();
            running.session.unlock_format();
            // Its threads take a moment to end.
            self.finish("deck-replay-end", None, move || drop(running));
        }
    }

    fn save_replay(
        &mut self,
        end: Duration,
        length: Option<Duration>,
        reply: ReplyTo<SavedRecording>,
    ) {
        const WHAT: &str = "saving the replay";
        let Some(session) = self.replay.as_ref().map(|running| running.session.clone()) else {
            return self.answer(WHAT, Err(RecorderError::ReplayOff), &reply);
        };
        // Before anything that takes time.
        let awaiting = session.await_present();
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
        // When it was asked for, however long that took to get here.
        let end = session.out_at(end);
        self.finish("deck-replay-save", Some(folder.clone()), move || {
            let result = session
                .save_replay(&awaiting, end, length, &folder, &roster)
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
        if concerns_replay(&old, &self.settings) && self.replay.is_some() {
            self.restart_replay();
        } else if let Some(running) = &mut self.replay {
            running.warned = false;
            running.session.set_length(self.settings.replay_length());
        }
    }

    fn set_setup(&mut self, setup: RecordingSetup) {
        let selected = |setup: &RecordingSetup| {
            let sources = setup.sources_in(setup.mode, &[]);
            (setup.mode, sources, setup.call)
        };
        let split_rate = self.setup.split.fps;
        let same_sources = selected(&self.setup) == selected(&setup);
        self.setup = setup;
        let result = save(&self.setup_file, |file| self.setup.save(file));
        self.report("saving the setup", result);
        // The streams of a buffer cannot change while it runs.
        let restart = self.replay.as_ref().is_some_and(|running| {
            // Who is in the call has changed since, but that is no reason to begin anew.
            let program = match same_sources {
                true => running.session.has_program(),
                false => self.replay_has_program(),
            };
            let mut streams = separate_streams(&self.audio());
            let mut now = running.session.separate_streams();
            streams.sort();
            now.sort();
            running.session.mode() != self.setup.mode
                || (self.setup.mode == RecorderMode::Split && split_rate != self.setup.split.fps)
                || running.session.has_program() != program
                || (program && streams != now)
        });
        let kept = self.replay.as_ref().filter(|_| !restart);
        for running in self.recording.iter().chain(kept) {
            if running.session.mode() == RecorderMode::Standard {
                running.session.set_audio(&self.audio());
            }
        }
        if restart {
            self.restart_replay();
        }
        self.follow_sources();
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

    /// Shortens a replay buffer that takes too much of the memory. Without that, a long one ends with
    /// the whole application being killed, and the recording with it.
    fn check_memory(&mut self) {
        let Some(running) = &mut self.replay else {
            return;
        };
        if self.settings.replay_storage != ReplayStorage::Memory {
            return;
        }
        let held = running.session.held();
        let length = running.session.length().unwrap_or_default();
        let Some(length) = length_that_fits(&held, length, self.memory) else {
            return;
        };
        running.session.set_length(length);
        if !running.warned {
            running.warned = true;
            let bytes = held.iter().map(|held| held.bytes).sum();
            log::warn!("the replay buffer takes {bytes} bytes and is shortened to {length:?}");
            let event = RecorderEvent::ReplayShortened { length, bytes };
            self.shared.events.publish(event);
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
            finishing_folders: (self.finishing.iter())
                .filter_map(|finishing| finishing.folder.clone())
                .collect(),
            disk_free: self.disk_free,
            scene: Some(scene),
            render_time: self.shared.program.render_time(),
            // That of one that is starting; one that runs has its own.
            mode: self.setup.mode,
            ..RecorderState::default()
        };
        if let Some(Running { session, .. }) = &self.recording {
            let stats = session.stats();
            state.phase = match session.is_paused() {
                true => Phase::Paused,
                false => Phase::Recording,
            };
            state.mode = session.mode();
            state.tracks = session.tracks(self.shared.program.source_rate());
            state.frames = overall(&state.tracks);
            state.waits_for_call = session.is_waiting();
            state.elapsed = stats.elapsed;
            state.bytes_written = stats.bytes;
            state.dropped_frames = stats.dropped;
            state.encoder_speed = stats.speed;
            state.encoder = stats.encoder;
            state.marks = stats.marks;
            state.format = (session.format().filter(|_| session.has_program()))
                .map(|format| (format.size, format.rate));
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
        for finishing in self.finishing.drain(..) {
            let _ = finishing.thread.join();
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

/// The frames of the program, which comes first, or else of the track that does worst.
fn overall(tracks: &[TrackState]) -> Option<FrameReport> {
    let program = tracks.iter().find(|track| track.source.is_none());
    if let Some(frames) = program.and_then(|track| track.frames) {
        return Some(frames);
    }
    let part = |report: &FrameReport| {
        // One that loses frames is worse than one whose source is slow.
        let loses = report.shortfall.is_some_and(Shortfall::loses_frames);
        let rate = report.measured.unwrap_or(report.wanted);
        (!loses, rate / report.wanted.max(1.0))
    };
    let worst = |a: &FrameReport, b: &FrameReport| {
        let (a, b) = (part(a), part(b));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    };
    let reports = tracks.iter().filter_map(|track| track.frames);
    reports.min_by(worst)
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
                (s.audio_bits, s.audio_file_bits, s.audio_rate),
            ),
            (s.replay_storage, s.replay_sources, s.record_program),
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
    use deck_core::command::{CommandError, CommandRegistry, Invocation};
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
    fn what_is_finished_does_not_stay_in_the_state() {
        let (dir, recorder) = recorder(|_| {});
        let handle = recorder.handle();
        let folder = dir.path().join("one");
        let run = move |control: &mut Control| {
            let shared = control.shared.clone();
            let thread = thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                let _ = shared.requests.send(Request::Finished(7));
                // The message is there before the thread has ended.
                thread::sleep(Duration::from_millis(200));
            });
            control.finishing.push(Finishing {
                number: 7,
                thread,
                folder: Some(folder),
            });
            control.publish_state(None);
        };
        let _ = handle.shared.requests.send(Request::Try(Box::new(run)));
        let wait = |is_there: bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while handle.state().finishing_folders.is_empty() == is_there {
                assert!(Instant::now() < until, "finishing: {is_there}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait(true);
        wait(false);
        assert_eq!(handle.state().finishing, 0);
    }

    #[test]
    fn a_recording_that_starts_has_its_mode_at_once() {
        // Starting fails, but the states before are those of any other.
        let (_dir, recorder) = recorder(|s| s.ffmpeg_path = "/nowhere/ffmpeg".into());
        let handle = recorder.handle();
        let mut setup = handle.setup();
        setup.mode = RecorderMode::Split;
        setup.split.rules.apps = true;
        handle.set_setup(setup);
        let events = handle.subscribe();
        let reply = handle.start(StartOptions::default());
        assert_eq!(handle.state().mode, RecorderMode::Split);
        assert!(reply.wait().is_err());
        let mut seen = 0;
        for event in events.try_iter() {
            if let RecorderEvent::State(state) = event {
                assert_eq!(state.mode, RecorderMode::Split, "{:?}", state.phase);
                seen += usize::from(state.phase == Phase::Starting);
            }
        }
        assert!(seen > 0);
    }

    #[test]
    fn without_calls_no_sound_of_one_is_recorded() {
        let (_dir, recorder) = recorder(|_| {});
        let handle = recorder.handle();
        let mut setup = handle.setup();
        setup.audio = vec![
            AudioTrackSpec::new("mix:stream", "Stream"),
            AudioTrackSpec::new("discord:7:voice", "ann"),
        ];
        handle.set_setup(setup.clone());
        let recorded = |has_calls| {
            handle.set_calls(has_calls);
            let (tx, rx) = flume::bounded(1);
            let run = move |control: &mut Control| {
                let _ = tx.send(control.audio().len());
            };
            let _ = handle.shared.requests.send(Request::Try(Box::new(run)));
            rx.recv().unwrap()
        };
        assert_eq!((recorded(true), recorded(false)), (2, 1));
        // It is only left out, not forgotten.
        assert_eq!(handle.setup(), setup);
    }

    #[test]
    fn another_length_keeps_the_replay_buffer() {
        let old = RecorderSettings::default();
        let longer = RecorderSettings {
            replay_seconds: old.replay_seconds + 30,
            ..old.clone()
        };
        assert!(!concerns_replay(&old, &longer));
        let smaller = RecorderSettings {
            quality: crate::Quality::Small,
            ..old.clone()
        };
        assert!(concerns_replay(&old, &smaller));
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
        let of_scenes = || {
            let commands = registry.list().into_iter();
            let commands = commands.filter(|c| c.id.as_str().starts_with("scene.switch."));
            commands.map(|c| c.title).collect::<Vec<_>>()
        };
        assert_eq!(registry.list().len(), 8 + 1);
        let mut scenes = SceneCollection::of(Scene::new("One"));
        scenes.scenes.push(Scene::new("Two"));
        let second = scenes.scenes[1].id.clone();
        handle.set_scenes(scenes.clone()).unwrap();
        assert_eq!(of_scenes(), ["Switch to One", "Switch to Two"]);
        // Each has a command that a shortcut can be given to.
        let to_second = format!("scene.switch.{second}");
        registry.invoke(&Invocation::new(&*to_second)).unwrap();
        assert_eq!(handle.scenes().active, second);
        handle.switch_scene("one", None).unwrap();
        let mut renamed = handle.scenes();
        renamed.scenes[1].name = "Break".into();
        handle.set_scenes(renamed).unwrap();
        assert_eq!(registry.get(&to_second).unwrap().title, "Switch to Break");
        let mut fewer = handle.scenes();
        fewer.scenes.remove(1);
        handle.set_scenes(fewer).unwrap();
        assert_eq!(of_scenes(), ["Switch to One"]);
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
        let start = || {
            let settings = RecorderSettings::default();
            Recorder::start(&paths, settings, Arc::new(NoSources)).unwrap()
        };
        let mut kept = Vec::new();
        // The second one does not replace the first.
        for text in ["{", "[1"] {
            fs::write(data.join("scenes.json"), text).unwrap();
            let recorder = start();
            let handle = recorder.handle();
            assert_eq!(handle.scenes().scenes.len(), 1);
            let [UnreadableFile::SetAside(aside)] = handle.unreadable_files() else {
                panic!("{:?}", handle.unreadable_files());
            };
            assert_eq!(aside.file, data.join("scenes.json"));
            kept.push((aside.kept.clone(), text));
        }
        for (file, text) in kept {
            assert_eq!(fs::read_to_string(file).unwrap(), text);
        }
        fs::remove_file(data.join("scenes.json")).ok();
        assert!(start().handle().unreadable_files().is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_moved_is_not_written_over() {
        let saved = save(&None, |_| panic!("it was"));
        assert!(matches!(saved, Err(RecorderError::NotSaved)));
        let missing = tempfile::tempdir().unwrap().path().join("no/scenes.json");
        let mut unreadable = Vec::new();
        let failing = |_: &Path| Err::<u8, _>(RecorderError::Closed);
        load_or_keep(&missing, failing, &mut unreadable);
        assert!(
            matches!(&unreadable[..], [UnreadableFile::InPlace { file, .. }] if *file == missing)
        );
    }

    #[test]
    fn a_buffer_may_take_some_memory() {
        let memory = disk::memory_for_replay();
        assert!(memory >= 256 << 20, "{memory}");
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
