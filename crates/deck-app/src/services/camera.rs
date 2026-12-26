//! The virtual camera, which other programs see as a webcam.
//!
//! It shows the program of the recorder, or one scene that is set in [`CameraSettings::scene`],
//! whichever is recorded: `vcam.start`, `vcam.stop` and `vcam.toggle` are commands,
//! and [`VirtualCamera::start_with`] takes any other picture. The camera itself comes from a
//! [`CameraBackend`], so that tests need no device.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::recorder::{left_out, left_out_notice};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Lifecycle, Media, Notifier, Recorder, STOP_LIMIT, Use, pictures_of};
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandRegistry, category};
use deck_core::flume::{self, Receiver, Selector};
use deck_core::media::{VideoFrame, VideoRx};
use deck_core::settings::{
    Section, SettingDescriptor, SettingKind, SettingsChange, SettingsError, SettingsStore,
};
use deck_recorder::{CanvasSize, FrameRate, PreviewOptions, SceneFeed, SceneId};
use deck_vcam::{
    BackendInfo, Fit, VcamConfig, VcamError, VcamEvent, VcamStatus, VirtualCamera as Device,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// The section "virtual_camera" of the settings. While the camera is on, it restarts with what is
/// changed here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraSettings {
    /// Turn it on together with the application.
    pub start_on_launch: bool,
    /// What other programs call it.
    pub name: String,
    /// The size of the picture.
    pub width: u32,
    /// The size of the picture.
    pub height: u32,
    /// Pictures per second.
    pub fps: u32,
    /// How a picture of another shape is fitted in.
    pub fit: Fit,
    /// The id of the scene to show. Empty for the one that is on in the recorder. A change counts at
    /// once and does not restart the camera. [`VirtualCamera::scene`] says what is shown. It is chosen
    /// on the Recorder page and not among the settings, where it would be an id.
    pub scene: String,
}

/// What the camera shows, from [`VirtualCamera::scene`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraScene {
    /// The scene that is on in the recorder, whichever that is.
    Active,
    /// This one, whatever the recorder does.
    Own(SceneId),
    /// The scene that was chosen is gone, so the one that is on is shown.
    Missing(SceneId),
}

impl Default for CameraSettings {
    fn default() -> Self {
        let config = VcamConfig::default();
        Self {
            start_on_launch: false,
            name: config.name,
            width: config.width,
            height: config.height,
            fps: config.fps,
            fit: config.fit,
            scene: String::new(),
        }
    }
}

impl CameraSettings {
    /// The scene that is chosen; `None` for the one that is on.
    fn own_scene(&self) -> Option<SceneId> {
        (!self.scene.is_empty()).then(|| SceneId::new(self.scene.as_str()))
    }

    fn config(&self) -> VcamConfig {
        VcamConfig {
            name: self.name.clone(),
            width: self.width,
            height: self.height,
            fps: self.fps,
            fit: self.fit,
            ..VcamConfig::default()
        }
    }
}

impl Section for CameraSettings {
    const NAME: &'static str = "virtual_camera";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        let side = || SettingKind::number_in(16.0, 8192.0, 2.0, "px");
        vec![
            new("start_on_launch", "Turn on at launch", SettingKind::Toggle)
                .with_description("Show the recorder's picture as a webcam from the start.")
                .with_keywords(["webcam", "vcam"]),
            new("name", "Camera name", SettingKind::Text)
                .with_description("What other programs call it, where the system lets us choose."),
            new("width", "Width", side()).with_description(
                "A change of the picture restarts a camera that is on. Some programs have to \
                 choose it again then.",
            ),
            new("height", "Height", side()),
            new(
                "fps",
                "Frame rate",
                SettingKind::number_in(1.0, 240.0, 1.0, "fps"),
            ),
            new(
                "fit",
                "Picture of another shape",
                SettingKind::choice([
                    ("contain", "Show all of it"),
                    ("cover", "Fill the frame"),
                    ("stretch", "Stretch"),
                ]),
            ),
        ]
    }
}

/// Why the camera did not start.
#[derive(Debug, thiserror::Error)]
pub enum CameraError {
    /// The service does not run, or the recorder whose picture it would show does not.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The system has no virtual camera. [`VcamError::setup`] says how to get one.
    #[error(transparent)]
    Camera(#[from] VcamError),
}

/// Makes virtual cameras. The system's own are those of `deck-vcam`.
pub trait CameraBackend: Send + Sync {
    /// Makes a camera appear. Blocks for up to a few seconds.
    fn open(&self, config: VcamConfig) -> Result<Box<dyn CameraOutput>, VcamError>;
    /// The ways to have a camera here, and what is missing for each.
    fn list(&self) -> Vec<BackendInfo>;
    /// Registers the component that came with the program and that one of the ways needs. Asks the
    /// user for the permission of an administrator, and blocks for as long.
    fn register(&self) -> Result<(), String> {
        Err("there is nothing to register".into())
    }
}

/// A virtual camera that other programs see until it is dropped.
pub trait CameraOutput: Send {
    /// What takes the pictures, for the thread that hands them over. It fails once the camera has
    /// ended.
    fn sink(&self) -> CameraSink;
    /// How it is doing.
    fn status(&self) -> VcamStatus;
    /// Changes from now on.
    fn events(&self) -> Receiver<VcamEvent>;
}

/// Shows a picture in a [`CameraOutput`].
pub type CameraSink = Box<dyn Fn(VideoFrame) -> Result<(), VcamError> + Send>;

/// The virtual cameras of this system.
pub(super) struct SystemCamera;

impl CameraBackend for SystemCamera {
    fn open(&self, config: VcamConfig) -> Result<Box<dyn CameraOutput>, VcamError> {
        Ok(Box::new(Device::open(config)?))
    }

    fn list(&self) -> Vec<BackendInfo> {
        deck_vcam::list_backends()
    }

    fn register(&self) -> Result<(), String> {
        let component = deck_vcam::unregistered_component();
        crate::system::elevated::register_component(&component.ok_or("it is registered already")?)
    }
}

impl CameraOutput for Device {
    fn sink(&self) -> CameraSink {
        let sink = self.sink();
        Box::new(move |frame| sink.send(frame))
    }

    fn status(&self) -> VcamStatus {
        self.status()
    }

    fn events(&self) -> Receiver<VcamEvent> {
        self.events()
    }
}

/// How long the settings rest before a camera that is on follows them: a size is typed in steps.
const SETTLE: Duration = Duration::from_millis(800);

/// The camera while it is on.
struct Running {
    /// What it was opened with.
    config: VcamConfig,
    /// Chooses the scene of the recorder it shows. `None` if it has another picture, which cannot be
    /// started again.
    feed: Option<SceneFeed>,
    device: Mutex<Option<Box<dyn CameraOutput>>>,
    /// Dropped to end the thread that feeds it.
    quit: Mutex<Option<flume::Sender<()>>>,
}

struct Inner {
    slot: Slot<Arc<Running>>,
    /// Set while the service runs.
    backend: Mutex<Option<Arc<dyn CameraBackend>>>,
    /// One start or stop at a time.
    switching: Mutex<()>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    recorder: Recorder,
    media: Media,
    changes: Bus<()>,
}

/// The virtual camera service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct VirtualCamera(Arc<Inner>);

impl VirtualCamera {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        recorder: &Recorder,
        media: &Media,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            slot: Slot::new(ServiceId::VirtualCamera, states.clone()),
            backend: Mutex::default(),
            switching: Mutex::default(),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            recorder: recorder.clone(),
            media: media.clone(),
            changes: Bus::new(),
        }))
    }

    pub(super) fn launch(
        &self,
        backend: Arc<dyn CameraBackend>,
        commands: &CommandRegistry,
        notifier: &Notifier,
        lifecycle: &Lifecycle,
    ) {
        *lock(&self.0.backend) = Some(backend);
        type Switch = Arc<dyn Fn(&VirtualCamera) -> Result<(), CameraError> + Send + Sync>;
        let register = |id: &str, title: &str, icon: &str, switch: Switch| {
            let command = Command::new(id, title)
                .with_category(category::RECORDER)
                .with_icon(icon)
                .with_keywords(["webcam", "vcam", "obs", "virtual camera"]);
            let (this, notifier) = (self.clone(), notifier.clone());
            let handler = move |_: &_| {
                let (this, notifier, switch) = (this.clone(), notifier.clone(), switch.clone());
                super::spawn("virtual camera switch", move || {
                    if let Err(error) = switch(&this) {
                        notifier.error("The virtual camera did not start", error);
                    }
                })
            };
            commands.register(command, Arc::new(handler));
        };
        let notices = notifier.clone();
        register("vcam.start", "Turn Virtual Camera On", "video", {
            let notices = notices.clone();
            Arc::new(move |this| this.start_and_tell(&notices))
        });
        register(
            "vcam.stop",
            "Turn Virtual Camera Off",
            "video-off",
            Arc::new(|this| {
                this.stop();
                Ok(())
            }),
        );
        let toggle = move |this: &Self| {
            if this.is_on() {
                this.stop();
                return Ok(());
            }
            this.start_and_tell(&notices)
        };
        register(
            "vcam.toggle",
            "Toggle Virtual Camera",
            "webcam",
            Arc::new(toggle),
        );
        let changes = self.0.settings.subscribe();
        let (quit, ended) = flume::bounded::<()>(0);
        let (this, notices) = (self.clone(), notifier.clone());
        let follower = std::thread::Builder::new()
            .name("virtual camera settings".into())
            .spawn(move || this.follow_settings(&changes, &ended, &notices));
        if let Err(error) = follower {
            log::error!("the virtual camera does not follow its settings: {error}");
        }
        let this = self.clone();
        lifecycle.on_stop(ServiceId::VirtualCamera, STOP_LIMIT, move || {
            drop(quit);
            let _switching = lock(&this.0.switching);
            lock(&this.0.backend).take();
            if let Some(running) = this.0.slot.stop() {
                this.end(&running);
            }
        });
        if self.0.settings.get::<CameraSettings>().start_on_launch
            && let Err(error) = self.start_and_tell(notifier)
        {
            notifier.error("The virtual camera did not start", error);
        }
    }

    /// Turns it on without the page of the recorder: the desktop asks for nothing then, so this says what the
    /// camera leaves out.
    fn start_and_tell(&self, notifier: &Notifier) -> Result<(), CameraError> {
        self.start()?;
        let recorder = self.0.recorder.handle()?;
        let scenes = recorder.scenes();
        let scene = match self.scene() {
            CameraScene::Own(id) => scenes.scene(&id),
            CameraScene::Active | CameraScene::Missing(_) => scenes.active_scene(),
        };
        let settings = self.0.settings.get();
        let pictures = pictures_of(Use::Camera, &recorder.setup(), scene, &settings);
        let left = left_out(&self.0.media, &pictures);
        if let Some(notice) = left_out_notice(Use::Camera, &left) {
            notifier.show(notice);
        }
        Ok(())
    }

    /// Starts a camera that is on again when its settings are others and have come to rest.
    fn follow_settings(
        &self,
        changes: &Receiver<SettingsChange>,
        ended: &Receiver<()>,
        notifier: &Notifier,
    ) {
        enum Next {
            Changed,
            Other,
            End,
        }
        let mut changed_at: Option<Instant> = None;
        loop {
            let selector = Selector::new()
                .recv(ended, |_| Next::End)
                .recv(changes, |change| match change {
                    Ok(change) if change.section == CameraSettings::NAME => Next::Changed,
                    Ok(_) => Next::Other,
                    Err(_) => Next::End,
                });
            let next = match changed_at {
                Some(at) => selector.wait_deadline(at + SETTLE).ok(),
                None => Some(selector.wait()),
            };
            match next {
                Some(Next::End) => return,
                Some(Next::Changed) => {
                    changed_at = Some(Instant::now());
                    self.follow_scene();
                }
                Some(Next::Other) => {}
                None => {
                    changed_at = None;
                    if self.is_outdated()
                        && let Err(error) = self.start()
                    {
                        notifier.error("The virtual camera did not restart", error);
                    }
                }
            }
        }
    }

    /// Shows the scene that is chosen now, if the camera is on.
    fn follow_scene(&self) {
        let wanted = self.0.settings.get::<CameraSettings>().own_scene();
        if let Ok(running) = self.0.slot.get()
            && let Some(feed) = &running.feed
            && feed.scene() != wanted
        {
            feed.set_scene(wanted);
        }
        self.0.changes.publish(());
    }

    /// The scene the camera shows, or would show if it was on.
    pub fn scene(&self) -> CameraScene {
        let Some(id) = self.0.settings.get::<CameraSettings>().own_scene() else {
            return CameraScene::Active;
        };
        let exists = self.0.recorder.handle().is_ok_and(|recorder| {
            let scenes = recorder.scenes();
            scenes.scenes.iter().any(|scene| scene.id == id)
        });
        match exists {
            true => CameraScene::Own(id),
            false => CameraScene::Missing(id),
        }
    }

    /// Chooses the scene the camera shows, at once and for later; `None` for the one that is on in the
    /// recorder.
    pub fn set_scene(&self, scene: Option<&SceneId>) -> Result<(), SettingsError> {
        self.0.settings.update::<CameraSettings>(|camera| {
            camera.scene = scene.map(|id| id.as_str().to_owned()).unwrap_or_default();
        })
    }

    /// Whether it is on with other settings than there are now.
    fn is_outdated(&self) -> bool {
        let wanted = self.0.settings.get::<CameraSettings>().config();
        let running = self.0.slot.get();
        running.is_ok_and(|running| running.feed.is_some() && running.config != wanted)
    }

    /// What makes the camera, or why the service cannot turn one on.
    fn backend(&self) -> Result<Arc<dyn CameraBackend>, ServiceError> {
        if let Err(stopped @ ServiceError::Stopped(_)) = self.0.slot.get() {
            return Err(stopped);
        }
        let backend = lock(&self.0.backend).clone();
        backend.ok_or(ServiceError::Off(ServiceId::VirtualCamera))
    }

    /// Registers the camera component of the program, for the ways that need it. Windows asks the
    /// user; this blocks until then.
    pub fn register(&self) -> Result<(), String> {
        let backend = self.backend().map_err(|error| error.to_string())?;
        backend.register()
    }

    /// Turns it on with the picture of the recorder. Blocks for up to 5 s.
    pub fn start(&self) -> Result<(), CameraError> {
        self.backend()?;
        let recorder = self.0.recorder.handle()?;
        let settings: CameraSettings = self.0.settings.get();
        let options = PreviewOptions {
            max_size: Some(CanvasSize::new(settings.width, settings.height)),
            max_fps: Some(FrameRate::whole(settings.fps.max(1))),
        };
        let (feed, frames) = recorder.scene_frames(settings.own_scene(), options);
        self.open(frames, &settings, Some(feed))
    }

    /// Turns it on with this picture, or changes to it. Blocks for up to 5 s.
    pub fn start_with(&self, frames: VideoRx) -> Result<(), CameraError> {
        self.open(frames, &self.0.settings.get(), None)
    }

    fn open(
        &self,
        frames: VideoRx,
        settings: &CameraSettings,
        feed: Option<SceneFeed>,
    ) -> Result<(), CameraError> {
        let config = settings.config();
        let _switching = lock(&self.0.switching);
        let backend = self.backend()?;
        if let Ok(running) = self.0.slot.get() {
            self.end(&running);
        }
        let slot = &self.0.slot;
        slot.starting();
        let device = match backend.open(config.clone()) {
            Ok(device) => device,
            Err(error) => {
                let mut failure = ServiceError::unavailable(ServiceId::VirtualCamera, &error);
                if let VcamError::Unavailable { reason, setup, .. } = &error {
                    failure = ServiceError::unavailable(ServiceId::VirtualCamera, reason);
                    if let Some(setup) = setup {
                        failure = failure.with_fix(setup.to_string());
                    }
                }
                self.0.diagnostics.report_failure(&failure);
                slot.failed(failure);
                self.0.changes.publish(());
                return Err(error.into());
            }
        };
        self.0.diagnostics.clear_failure(ServiceId::VirtualCamera);
        self.0.diagnostics.clear(ServiceId::VirtualCamera, "ended");
        self.0.media.set_own_camera(Some(device.status().device));
        let sink = device.sink();
        let events = device.events();
        let (quit, ended) = flume::bounded::<()>(0);
        let running = Arc::new(Running {
            config,
            feed,
            device: Mutex::new(Some(device)),
            quit: Mutex::new(Some(quit)),
        });
        let this = self.clone();
        let fed = Arc::downgrade(&running);
        let spawned = std::thread::Builder::new()
            .name("virtual camera".into())
            .spawn(move || {
                if let Err(reason) = this.feed(&frames, &sink, &events, &ended) {
                    this.broke_off(&fed, &reason);
                }
            });
        if let Err(error) = spawned {
            self.end(&running);
            let error = ServiceError::unavailable(ServiceId::VirtualCamera, error);
            slot.failed(error.clone());
            return Err(error.into());
        }
        if !slot.ready(running.clone()) {
            running.end();
            return Err(ServiceError::Stopped(ServiceId::VirtualCamera).into());
        }
        self.0.changes.publish(());
        Ok(())
    }

    /// Tidies up after the device ended on its own, unless another one took its place.
    fn broke_off(&self, broken: &Weak<Running>, reason: &str) {
        let _switching = lock(&self.0.switching);
        let current = self.0.slot.get().ok();
        if let Some(current) = current
            && std::ptr::eq(Arc::as_ptr(&current), broken.as_ptr())
        {
            self.end(&current);
            self.0.slot.off();
            let problem = format!("the virtual camera ended: {reason}");
            let diagnostic = Diagnostic::warning(ServiceId::VirtualCamera, "ended", problem)
                .with_fix("Turn it on again.");
            self.0.diagnostics.report(diagnostic);
        }
        self.0.changes.publish(());
    }

    /// Hands the pictures over until the camera is turned off. An error if the device ended.
    fn feed(
        &self,
        frames: &VideoRx,
        sink: &CameraSink,
        events: &Receiver<VcamEvent>,
        ended: &Receiver<()>,
    ) -> Result<(), String> {
        enum Next {
            Frame(VideoFrame),
            Event(VcamEvent),
            NoMoreFrames,
            End,
        }
        let mut source = Some(frames);
        loop {
            let mut selector = Selector::new()
                .recv(ended, |_| Next::End)
                .recv(events, |event| event.map_or(Next::End, Next::Event));
            if let Some(frames) = source {
                selector = selector.recv(frames, |frame| {
                    // Without a new picture the camera keeps the last one.
                    frame.map_or(Next::NoMoreFrames, Next::Frame)
                });
            }
            match selector.wait() {
                Next::Frame(frame) => {
                    if let Err(error) = sink(frame) {
                        // Turning it off closes the sink, too.
                        return if ended.is_disconnected() {
                            Ok(())
                        } else {
                            Err(error.to_string())
                        };
                    }
                }
                Next::Event(VcamEvent::Failed(reason)) => return Err(reason.to_string()),
                Next::Event(_) => {
                    self.0.changes.publish(());
                }
                Next::NoMoreFrames => source = None,
                Next::End => return Ok(()),
            }
        }
    }

    fn end(&self, running: &Running) {
        running.end();
        self.0.media.set_own_camera(None);
    }

    /// Turns it off, so that other programs no longer see it.
    pub fn stop(&self) {
        let _switching = lock(&self.0.switching);
        if let Ok(running) = self.0.slot.get() {
            self.end(&running);
            self.0.slot.off();
        }
        self.0.changes.publish(());
    }

    /// Whether it is on.
    pub fn is_on(&self) -> bool {
        self.0.slot.get().is_ok()
    }

    /// The device, who watches it, and how it keeps up. An error while it is off.
    pub fn status(&self) -> Result<VcamStatus, ServiceError> {
        let running = self.0.slot.get()?;
        let device = lock(&running.device);
        match &*device {
            Some(device) => Ok(device.status()),
            None => Err(ServiceError::Off(ServiceId::VirtualCamera)),
        }
    }

    /// The ways to have a virtual camera on this system, and what is missing for each. Reads
    /// files, so not for every frame. Empty while the service does not run.
    pub fn backends(&self) -> Vec<BackendInfo> {
        self.backend()
            .map(|backend| backend.list())
            .unwrap_or_default()
    }

    /// A message whenever [`Self::is_on`] or [`Self::status`] may have changed.
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.changes.subscribe()
    }
}

impl Running {
    fn end(&self) {
        lock(&self.quit).take();
        // Joins its thread and removes the device.
        lock(&self.device).take();
    }
}
