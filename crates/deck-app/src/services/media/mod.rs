//! Every live picture and sound of the application, by [`SourceId`].
//!
//! Displays, windows and cameras come from `deck-capture`, voices, streams and cameras of a call
//! from Discord, and mixes, channels and the sound of the desktop from the mixer. A source is opened
//! for the first who wants it and shared; it is closed when the last [`Stream`] of it is dropped.
//!
//! [`DeckSources`] gives the recorder the same sources, so that a preview, a recording and the
//! virtual camera never open a camera twice.
//!
//! # Wayland
//!
//! There the user picks a screen or window in a dialog of the desktop, and the list has only the
//! entries "Display" and "Window". Each use needs an id of its own to remember its choice: make one
//! with [`Media::new_picker_id`], and forget it with [`Media::forget_choice`] when it is deleted.
//! The choices are kept between runs.
//!
//! The dialog opens only when the user pressed something that says so: [`Media::ask`] and
//! [`Media::open_chosen`] let it open once. Everything else, which is thumbnails, the preview, recordings,
//! the replay, the virtual camera and opening anew for another frame rate, opens what has a remembered
//! choice and gets an error for the rest. What the user refused stays refused, also after a restart,
//! until they ask for it; [`Media::sharing`] tells. All of that is decided in one place, [`sharing`], which
//! every opening passes.

mod discord;
mod hub;
mod plugin;
mod sharing;

pub use discord::{Discord, person, sources_of};
pub use hub::{Stream, Subscription};
pub use plugin::{PluginError, PluginKit, PluginLibrary, PluginState};
pub use sharing::Sharing;

use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Audio, AudioServiceError, DESKTOP, Factory, Lifecycle, STOP_LIMIT};
use deck_capture::{
    Capture, CaptureError, CaptureOptions, CaptureStream, FrameRate, NotShared, PickTarget,
    SourceListing, SourceSpec as CaptureSpec, Still, StillRequest,
};
use deck_core::bus::Bus;
use deck_core::flume::Receiver;
use deck_core::fs::{FsError, SetAside};
use deck_core::media::{AudioChunk, SourceId, SourceInfo, SourceKind, VideoFrame};
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_macos::Permission;
use deck_recorder::{
    AudioStream, AudioTrackSpec, SourceError, SourceProvider, SourceSpec, VideoStream,
};
use deck_sunbird::protocol::{SourceType, parse_source_id, source_id};
use deck_vcam::CameraDevice;
use hub::{Hub, Opened};
use serde::{Deserialize, Serialize};
use sharing::Shares;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Pictures that wait for a slow reader. More would only be old.
const VIDEO_QUEUE: usize = 2;
/// Chunks of sound that wait for a slow reader, about 0.6 s.
const AUDIO_QUEUE: usize = 64;
/// What [`Media::refresh`] does: nothing, making the list, or making it and once more after that.
const IDLE: u8 = 0;
const LISTING: u8 = 1;
const LIST_AGAIN: u8 = 2;

/// The section "capture" of the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureSettings {
    /// The pictures per second to take from a screen, window or camera at most. What is recorded with
    /// more gets more.
    pub frame_rate: u32,
    /// Whether the mouse pointer is in the picture of a screen.
    pub cursor: bool,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            frame_rate: 60,
            cursor: true,
        }
    }
}

impl Section for CaptureSettings {
    const NAME: &'static str = "capture";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        vec![
            new(
                "frame_rate",
                "Frame rate",
                SettingKind::number_in(1.0, 240.0, 1.0, "fps"),
            )
            .with_description(
                "The pictures per second to take from a screen, window or camera. A scene with a \
                 higher frame rate gets as many as it has. Applies to sources opened from now on.",
            )
            .with_keywords(["fps", "screen"]),
            new("cursor", "Show the mouse pointer", SettingKind::Toggle)
                .with_description("In the picture of screens and windows.")
                .with_keywords(["cursor", "screen"]),
        ]
    }
}

/// The pictures per second to ask a capture for, if `wanted` are recorded.
///
/// Other desktops than KDE's hold back a screen's picture if the last was sent less than the asked time
/// ago, and send only what they draw anyway. So what comes is the rate of the screen divided by a whole
/// number, and never more than was asked for: 48 of a screen with 144 Hz that is asked for 60. Asked for
/// twice as many, every screen that is fast enough sends as many as are recorded, or more.
///
/// KDE's has a clock of its own for every stream (`VsyncSource` in KWin), which keeps the asked rate
/// whatever the screen has. There, more would do harm: of 75 pictures per second, 60 are recorded with
/// uneven steps between them, which is seen as a judder. Of every other source just as many are wanted as
/// are recorded, too.
fn asked_rate(spec: &CaptureSpec, wanted: u32, keeps_rate: bool) -> FrameRate {
    let wanted = wanted.clamp(1, 1000);
    match spec {
        CaptureSpec::Picker { .. } if !keeps_rate => FrameRate::new(wanted * 2, 1),
        _ => FrameRate::new(wanted, 1),
    }
}

/// Whether the desktop sends its screens at exactly the asked rate. `desktop` is the value of
/// `XDG_CURRENT_DESKTOP`.
fn keeps_rate(desktop: &str) -> bool {
    desktop
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("KDE"))
}

/// Why a source is not available. The text is for the user.
#[derive(Debug, Clone, thiserror::Error)]
pub enum MediaError {
    /// The service that has the source does not run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The screen, window or camera could not be captured.
    #[error(transparent)]
    Capture(#[from] CaptureError),
    /// The mixer could not give out the sound.
    #[error(transparent)]
    Audio(Arc<AudioServiceError>),
    /// There is no source with this id, or not one of this kind.
    #[error("the source \"{0}\" was not found")]
    NotFound(SourceId),
    /// It would open a dialog of the desktop, and the user did not ask for one, see [`Media::ask`].
    #[error("no screen or window is chosen yet")]
    NotChosen,
    /// The user has refused it, or stopped sharing it, and did not ask for it again.
    #[error("{0}")]
    NotShared(NotShared),
    /// It is the camera that shows the recorder's picture.
    #[error("this is the virtual camera of Rizzy Deck, which would show itself")]
    OwnCamera,
    /// The source ended.
    #[error("the source ended")]
    Ended,
    /// Something else.
    #[error("{0}")]
    Failed(String),
}

impl MediaError {
    /// Whether the user, or the desktop for them, closed a question without an answer. Not that access is
    /// denied, which they may want to change.
    pub fn is_declined(&self) -> bool {
        matches!(self, Self::Capture(error) if error.refusal().is_some_and(|why| why != NotShared::NoPermission))
    }

    /// Whether trying again could help without anybody doing something.
    pub fn may_pass(&self) -> bool {
        match self {
            Self::Capture(error) => {
                error.refusal().is_none()
                    && !matches!(
                        error,
                        CaptureError::Unsupported(_)
                            | CaptureError::PortalMissing { .. }
                            | CaptureError::MissingProgram { .. }
                    )
            }
            Self::NotChosen | Self::NotShared(_) | Self::OwnCamera => false,
            _ => true,
        }
    }

    /// Whether nobody has done anything wrong: the user has not chosen, or does not want to share it.
    pub fn is_unshared(&self) -> bool {
        matches!(self, Self::NotChosen | Self::NotShared(_))
    }
}

impl PartialEq for MediaError {
    fn eq(&self, other: &Self) -> bool {
        self.to_string() == other.to_string()
    }
}

/// Where a picture comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VideoSource {
    /// A screen, window, camera, or a generated picture.
    Capture(CaptureSpec),
    /// A stream or camera of a Discord call.
    Discord(SourceId),
}

/// A source that can be opened.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaSource {
    /// Its id, kind and name.
    pub info: SourceInfo,
    /// Whether it has a picture ([`Media::open_video`]).
    pub video: bool,
    /// Whether it has sound ([`Media::open_audio`]).
    pub audio: bool,
    /// Whether something comes from it now. Others can be opened too, and then wait.
    pub live: bool,
    /// More for the user, such as why it is not live.
    pub note: String,
}

/// Lists and opens screens, windows and cameras. [`Capture`] is the real one.
pub trait CaptureBackend: Send + Sync {
    /// [`Capture::sources`]
    fn sources(&self) -> SourceListing;
    /// [`Capture::open`]
    fn open(
        &self,
        spec: &CaptureSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError>;
    /// [`Capture::can_take_still`]
    fn can_take_still(&self) -> Result<(), CaptureError>;
    /// [`Capture::still`]
    fn still(&self, request: &StillRequest, timeout: Duration) -> Result<Still, CaptureError>;
    /// [`Capture::forget`]
    fn forget(&self, key: &str) -> Result<(), CaptureError>;
    /// [`Capture::remembers`]
    fn remembers(&self, key: &str) -> bool;
    /// [`Capture::remembered`]
    fn remembered(&self) -> Vec<String>;
    /// [`Capture::without_question`]
    fn without_question(&self, target: PickTarget) -> Option<CaptureSpec>;
    /// [`Capture::set_damaged_choices_aside`]
    fn set_damaged_choices_aside(&self) -> Result<Option<SetAside>, FsError>;
    /// [`Capture::not_shared`]
    fn not_shared(&self) -> BTreeMap<String, NotShared>;
    /// [`Capture::set_not_shared`]
    fn set_not_shared(&self, key: &str, why: Option<NotShared>) -> Result<(), CaptureError>;
    /// Asks the user to let this program see the screen, where the system wants that.
    fn request_screens(&self) -> Result<(), String> {
        Permission::ScreenRecording.request()
    }
}

impl CaptureBackend for Capture {
    fn sources(&self) -> SourceListing {
        self.sources()
    }

    fn open(
        &self,
        spec: &CaptureSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        self.open(spec, options)
    }

    fn can_take_still(&self) -> Result<(), CaptureError> {
        self.can_take_still()
    }

    fn still(&self, request: &StillRequest, timeout: Duration) -> Result<Still, CaptureError> {
        self.still(request, timeout)
    }

    fn forget(&self, key: &str) -> Result<(), CaptureError> {
        self.forget(key)
    }

    fn remembers(&self, key: &str) -> bool {
        self.remembers(key)
    }

    fn remembered(&self) -> Vec<String> {
        self.remembered()
    }

    fn without_question(&self, target: PickTarget) -> Option<CaptureSpec> {
        self.without_question(target)
    }

    fn set_damaged_choices_aside(&self) -> Result<Option<SetAside>, FsError> {
        self.set_damaged_choices_aside()
    }

    fn not_shared(&self) -> BTreeMap<String, NotShared> {
        self.not_shared()
    }

    fn set_not_shared(&self, key: &str, why: Option<NotShared>) -> Result<(), CaptureError> {
        self.set_not_shared(key, why)
    }
}

struct Inner {
    shares: Shares,
    capture: Slot<Arc<dyn CaptureBackend>>,
    listing: Mutex<Vec<(SourceInfo, CaptureSpec)>>,
    listing_state: AtomicU8,
    /// The virtual camera while it is on, which must not be in the picture that it shows.
    own_camera: Mutex<Option<CameraDevice>>,
    /// The system does not let this program see the screen.
    screens_denied: AtomicBool,
    /// Why there are cameras that are not in the listing.
    camera_problem: Mutex<Option<CaptureError>>,
    /// The highest frame rate somebody records with.
    recorded_rate: AtomicU32,
    /// Whether the desktop keeps the asked rate, see [`asked_rate`].
    keeps_rate: AtomicBool,
    videos: Hub<VideoSource, VideoFrame>,
    sounds: Hub<SourceId, AudioChunk>,
    discord: Discord,
    audio: Audio,
    /// Installs the plugin for Discord.
    plugin: Mutex<Option<PluginKit>>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    changes: Bus<()>,
}

/// The media hub. Clones share it; any thread may use it, but opening a source blocks until it
/// runs, which may take as long as the user looks at a dialog. Never do that on the main thread.
#[derive(Clone)]
pub struct Media(Arc<Inner>);

impl Media {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        audio: &Audio,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            shares: Shares::default(),
            capture: Slot::new(ServiceId::Capture, states.clone()),
            listing: Mutex::default(),
            listing_state: AtomicU8::new(IDLE),
            own_camera: Mutex::default(),
            screens_denied: AtomicBool::new(false),
            camera_problem: Mutex::default(),
            recorded_rate: AtomicU32::new(0),
            keeps_rate: AtomicBool::new(keeps_rate(
                &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            )),
            videos: Hub::new(VIDEO_QUEUE, true),
            sounds: Hub::new(AUDIO_QUEUE, false),
            discord: Discord::new(settings, diagnostics, states),
            audio: audio.clone(),
            plugin: Mutex::default(),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            changes: Bus::new(),
        }))
    }

    pub(super) fn start_capture(
        &self,
        open: &Factory<Arc<dyn CaptureBackend>>,
        lifecycle: &Lifecycle,
    ) {
        self.0.capture.starting();
        match open() {
            Ok(capture) => {
                self.0.diagnostics.clear_failure(ServiceId::Capture);
                self.check_choices(&*capture);
                // Before anything can be opened.
                self.0.shares.load(&capture);
                self.follow_pickers(&*capture);
                let _ = self.0.capture.ready(capture);
            }
            Err(error) => {
                self.0.diagnostics.report_failure(&error);
                self.0.capture.failed(error);
                return;
            }
        }
        self.refresh();
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Capture, STOP_LIMIT, move || {
            this.0.capture.stop();
            // The recorder and the virtual camera have let go of theirs before. Sounds are none of
            // this service's: what Discord sends into the mixer is open until Discord stops.
            let until = std::time::Instant::now() + Duration::from_secs(4);
            while this.0.videos.len() > 0 && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            this.end_questions();
            let left = this.0.videos.len();
            if left > 0 {
                log::warn!("{left} pictures are still open");
            }
        });
    }

    /// Tells the user if the file with what they chose and refused is damaged.
    fn check_choices(&self, capture: &dyn CaptureBackend) {
        let lost = "Your screens and windows have to be chosen again";
        let problem = match capture.set_damaged_choices_aside() {
            Ok(aside) => aside.map(|aside| Diagnostic::set_aside(ServiceId::Capture, &aside, lost)),
            Err(error) => {
                let (file, reason) = (error.path(), error.to_string());
                Some(Diagnostic::stuck_file(
                    ServiceId::Capture,
                    file,
                    &reason,
                    lost,
                ))
            }
        };
        if let Some(problem) = problem {
            self.0.diagnostics.report(problem);
        }
    }

    /// Whether screens, windows and cameras can be listed and opened, and if not, why.
    pub fn capture_status(&self) -> Result<(), ServiceError> {
        self.0.capture.get().map(|_| ())
    }

    pub(super) fn set_plugin(&self, kit: PluginKit) {
        *lock(&self.0.plugin) = Some(kit);
    }

    /// Installs the plugin that passes on Discord calls. `None` where there is no place for it, and
    /// while Discord sources are off, see [`super::ExperimentalSettings`].
    pub fn plugin(&self) -> Option<PluginKit> {
        lock(&self.0.plugin).clone()
    }

    /// What a new recording sounds like: what the audience of the mixer hears, and what the computer
    /// plays outside of the mixer. Where that cannot be told from what the mixer plays, it is
    /// everything the user hears, and the microphone.
    pub(super) fn default_tracks(&self) -> Vec<AudioTrackSpec> {
        let audio = &self.0.audio;
        let stream = AudioTrackSpec::new("mixer:stream", "Stream Mix");
        let Some(desktop) = audio.desktop_source() else {
            return vec![stream];
        };
        let taps = audio.tap_sources();
        let mut named = taps.iter().filter(|tap| tap.id == desktop);
        let name = named.next().map_or("Desktop Audio", |tap| &tap.name);
        let desktop = AudioTrackSpec::new(desktop, name);
        let is_channel =
            |t: &&SourceInfo| t.kind == SourceKind::Microphone && !Audio::is_apart(&t.id);
        let mut microphones = taps.iter().filter(is_channel);
        match microphones.next() {
            // Not the stream mix: the soundboard and the applications in it are heard on the desktop,
            // too.
            Some(tap) if audio.desktop_has_mixer() => {
                vec![desktop, AudioTrackSpec::new(tap.id.clone(), &tap.name)]
            }
            // While the mixer is off, only the stream mix is sure to have the microphone later.
            _ if audio.desktop_has_mixer() && audio.mixer().is_ok() => vec![desktop],
            _ => vec![stream, desktop],
        }
    }

    /// The Discord call, its people and their sources.
    pub fn discord(&self) -> &Discord {
        &self.0.discord
    }

    /// Everything that can be opened: what the last [`Self::refresh`] found, the sources of the
    /// call and the taps of the mixer. Cheap.
    pub fn sources(&self) -> Vec<MediaSource> {
        let listing = lock(&self.0.listing);
        let own = lock(&self.0.own_camera).clone();
        let is_own = |spec: &CaptureSpec| own.as_ref().is_some_and(|own| is_same(spec, own));
        let mut sources: Vec<MediaSource> = listing
            .iter()
            .filter(|(_, spec)| !is_own(spec))
            .map(|(info, _)| MediaSource {
                info: info.clone(),
                video: true,
                audio: false,
                live: true,
                note: String::new(),
            })
            .collect();
        drop(listing);
        sources.extend(
            self.0
                .discord
                .sources()
                .into_iter()
                .map(|source| MediaSource {
                    video: source.kind.has_video(),
                    audio: source.kind.has_audio(),
                    live: source.live,
                    note: source.note,
                    info: source.info,
                }),
        );
        let taps = self.0.audio.tap_sources().into_iter();
        sources.extend(taps.map(|info| MediaSource {
            info,
            video: false,
            audio: true,
            live: true,
            note: String::new(),
        }));
        sources
    }

    /// Tells which camera is the deck's own from now on. It is not among the sources, and cannot be
    /// opened.
    pub(super) fn set_own_camera(&self, camera: Option<CameraDevice>) {
        *lock(&self.0.own_camera) = camera;
        self.0.changes.publish(());
    }

    /// Looks for screens, windows and cameras again, in the background. [`Self::subscribe`] tells
    /// when that is done. Do it when a list of sources opens.
    pub fn refresh(&self) {
        let next = |state| Some(if state == IDLE { LISTING } else { LIST_AGAIN });
        let listing = &self.0.listing_state;
        // Whoever asks while the list is made may know of something that is not in it.
        if listing.try_update(Ordering::AcqRel, Ordering::Acquire, next) != Ok(IDLE) {
            return;
        }
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("media list".into())
            .spawn(move || {
                let listing = &this.0.listing_state;
                loop {
                    listing.store(LISTING, Ordering::Release);
                    this.list_captures();
                    this.0.changes.publish(());
                    let done = listing.compare_exchange(
                        LISTING,
                        IDLE,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    if done.is_ok() {
                        break;
                    }
                }
            });
        if let Err(error) = spawned {
            self.0.listing_state.store(IDLE, Ordering::Release);
            log::error!("the sources could not be listed: {error}");
        }
    }

    fn list_captures(&self) {
        let Ok(capture) = self.0.capture.get() else {
            return;
        };
        let found = capture.sources();
        let is_denied = found.problems.iter().any(|problem| {
            matches!(problem, CaptureError::PermissionDenied { hint, .. }
                if Permission::mentioned_in(hint) == Some(Permission::ScreenRecording))
        });
        self.0.screens_denied.store(is_denied, Ordering::Release);
        *lock(&self.0.camera_problem) = found.camera_problem;
        let problems = found.problems.iter().enumerate().map(|(index, problem)| {
            let key = format!("list:{index}");
            Diagnostic::warning(ServiceId::Capture, key, problem.to_string())
        });
        (self.0.diagnostics).replace(ServiceId::Capture, "list:", problems.collect());
        let listing: Vec<_> = (found.sources.into_iter())
            .map(|source| (source.info, source.spec))
            .collect();
        self.0.shares.follow_listing(&listing, &found.problems);
        self.follow_pickers(&*capture);
        *lock(&self.0.listing) = listing;
    }

    /// Whether there are no screens and windows because the system does not let this program see
    /// them, by the last [`Self::refresh`]. Only macOS does so.
    pub fn screens_denied(&self) -> bool {
        self.0.screens_denied.load(Ordering::Acquire)
    }

    /// What hides cameras, and what to do about it, by the last [`Self::refresh`]: a missing permission or
    /// a missing part of the system.
    pub fn camera_problem(&self) -> Option<CaptureError> {
        lock(&self.0.camera_problem).clone()
    }

    /// Asks the user to let this program see the screen. macOS shows a dialog the first time, and
    /// always puts the program into the list in its settings, where they can allow it. That counts
    /// from the next start on.
    pub fn request_screens(&self) -> Result<(), MediaError> {
        let capture = self.0.capture.get()?;
        capture.request_screens().map_err(MediaError::Failed)
    }

    /// A message when the screens, windows or cameras in [`Self::sources`] were listed anew. For
    /// the others see [`Discord::subscribe`] and [`Audio::subscribe`].
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.changes.subscribe()
    }

    /// An id for a screen or window that the user picks in the dialog of a Wayland desktop. The
    /// first opening shows the dialog, later ones reuse the choice.
    pub fn new_picker_id(target: PickTarget) -> SourceId {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let stamp = now.unwrap_or_default().as_nanos();
        SourceId::new(format!("{}:{stamp:x}", picker_name(target)))
    }

    /// Takes the desktop to be this one, whatever the program runs on: a value of
    /// `XDG_CURRENT_DESKTOP`.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_desktop(&self, desktop: &str) {
        let keeps_rate = keeps_rate(desktop);
        self.0.keeps_rate.store(keeps_rate, Ordering::Release);
    }

    /// Whether [`StillRequest::hide_own_windows`] works here, which it does on KDE and macOS.
    pub fn can_hide_own_windows(&self) -> bool {
        cfg!(target_os = "macos") || self.0.keeps_rate.load(Ordering::Acquire)
    }

    /// Whether [`Self::still`] is there for this system at all. Quick, and asks nobody.
    pub fn can_take_still(&self) -> Result<(), MediaError> {
        Ok(self.0.capture.get()?.can_take_still()?)
    }

    /// A picture of the screen that the user is at, to read something in it. Blocks, as the desktop may ask
    /// the user. What they answer is about this one picture and nothing that is shared.
    ///
    /// Tell them if there is a [file left behind](Still::left_behind). [`crate::shell::pick`] does all of
    /// that, and lets them select a part of it.
    pub fn still(&self, request: &StillRequest, timeout: Duration) -> Result<Still, MediaError> {
        Ok(self.0.capture.get()?.still(request, timeout)?)
    }

    /// Whether this id asks the user with a dialog when it is opened for the first time.
    pub fn is_picker(id: &SourceId) -> bool {
        picker(id).is_some()
    }

    /// Forgets what the user picked for this id, and that they refused it: the source is gone for good.
    pub fn forget_choice(&self, id: &SourceId) -> Result<(), MediaError> {
        self.forget_refusal(id);
        Ok(self.0.capture.get()?.forget(id.as_str())?)
    }

    /// Opens a picture by its id. Blocks.
    pub fn open_video(&self, id: &SourceId) -> Result<Stream<VideoFrame>, MediaError> {
        self.open_video_source(self.find_video(id)?)
    }

    fn find_video(&self, id: &SourceId) -> Result<VideoSource, MediaError> {
        if let Some((_, kind)) = parse_source_id(id.as_str()) {
            return if !self.0.discord.is_offered() {
                Err(not_offered())
            } else if kind.has_video() {
                Ok(VideoSource::Discord(id.clone()))
            } else {
                Err(MediaError::NotFound(id.clone()))
            };
        }
        if let Some(target) = picker(id) {
            return Ok(VideoSource::Capture(CaptureSpec::Picker {
                target,
                key: id.as_str().to_owned(),
            }));
        }
        let listed = || {
            let listing = lock(&self.0.listing);
            let mut sources = listing.iter();
            let found = sources.find(|(info, _)| info.id == *id);
            found.map(|(_, spec)| VideoSource::Capture(spec.clone()))
        };
        listed()
            .or_else(|| {
                self.list_captures();
                listed()
            })
            .ok_or_else(|| MediaError::NotFound(id.clone()))
    }

    /// The pictures per second to take from a capture.
    fn capture_rate(&self) -> u32 {
        let settings: CaptureSettings = self.0.settings.get();
        let recorded = self.0.recorded_rate.load(Ordering::Acquire);
        settings.frame_rate.max(recorded).max(1)
    }

    /// Says with how many frames per second is recorded at most, so that screens, windows and cameras
    /// give as many. Those that are open and give fewer are opened anew.
    pub(super) fn set_recorded_rate(&self, rate: u32) {
        let before = self.capture_rate();
        self.0.recorded_rate.store(rate, Ordering::Release);
        if self.capture_rate() > before {
            log::info!("screens and cameras are opened anew for {rate} pictures per second");
            let is_live = |source: &VideoSource| match source {
                VideoSource::Capture(CaptureSpec::Picker { key, .. }) => {
                    // Never one for which the desktop would ask the user again.
                    self.remembers_choice(&key.as_str().into())
                }
                VideoSource::Capture(spec) => matches!(
                    spec,
                    CaptureSpec::Display { .. }
                        | CaptureSpec::Window { .. }
                        | CaptureSpec::Camera { .. }
                ),
                _ => false,
            };
            self.0.videos.renew(is_live);
        }
    }

    /// Opens a picture that is described, such as an image file or a test pattern. Blocks.
    pub fn open_video_source(&self, source: VideoSource) -> Result<Stream<VideoFrame>, MediaError> {
        let this = self.clone();
        let wanted = source.clone();
        self.0.videos.subscribe(source, move || match &wanted {
            VideoSource::Capture(spec) => {
                let own = lock(&this.0.own_camera).clone();
                if own.is_some_and(|own| is_same(spec, &own)) {
                    return Err(MediaError::OwnCamera);
                }
                let settings: CaptureSettings = this.0.settings.get();
                let keeps_rate = this.0.keeps_rate.load(Ordering::Acquire);
                let options = CaptureOptions {
                    frame_rate: asked_rate(spec, this.capture_rate(), keeps_rate),
                    cursor: settings.cursor,
                    ..CaptureOptions::default()
                };
                let (stream, open) = this.open_shared(spec, &options)?;
                let items = stream.frames().clone();
                let stream = Arc::new(stream);
                let ended = stream.clone();
                let (this, spec) = (this.clone(), spec.clone());
                Ok(Opened {
                    items,
                    // Asked once, before anybody hears of the end.
                    error: Box::new(move || Some(this.ended(&spec, ended.error()?))),
                    // The stream first: it is open until it is closed.
                    _guard: Box::new((stream, open)),
                })
            }
            VideoSource::Discord(id) => {
                let items = this.0.discord.open_video(id)?;
                Ok(Opened {
                    items,
                    error: Box::new(|| None),
                    _guard: Box::new(()),
                })
            }
        })
    }

    /// Whether this is what the computer plays outside of the mixer.
    pub fn is_desktop_sound(id: &SourceId) -> bool {
        id.as_str() == DESKTOP
    }

    /// Opens the sound of a voice, a Discord stream, a mix, a mixer channel or the desktop. Blocks
    /// for a moment.
    pub fn open_audio(&self, id: &SourceId) -> Result<Stream<AudioChunk>, MediaError> {
        let this = self.clone();
        let wanted = id.clone();
        self.0.sounds.subscribe(id.clone(), move || {
            let mut guard = None;
            let items = if Audio::is_tap(&wanted) {
                let tap = this.0.audio.open_tap(&wanted);
                let tap = tap.map_err(|error| MediaError::Audio(Arc::new(error)))?;
                guard = tap.guard;
                tap.chunks
            } else if parse_source_id(wanted.as_str()).is_some_and(|(_, kind)| kind.has_audio()) {
                if !this.0.discord.is_offered() {
                    return Err(not_offered());
                }
                this.0.discord.open_audio(&wanted)?
            } else {
                return Err(MediaError::NotFound(wanted.clone()));
            };
            Ok(Opened {
                items,
                error: Box::new(|| None),
                _guard: guard.unwrap_or_else(|| Box::new(())),
            })
        })
    }

    /// How many sources are open now.
    pub fn open_count(&self) -> usize {
        self.0.videos.len() + self.0.sounds.len()
    }

    /// These sources for a recorder.
    pub fn provider(&self) -> DeckSources {
        DeckSources(self.clone())
    }

    /// The screen, window or camera a scene refers to.
    fn resolve(&self, spec: &SourceSpec) -> Result<VideoSource, MediaError> {
        let discord = |user: &str, kind| Ok(VideoSource::Discord(source_id(user, kind).into()));
        match spec {
            SourceSpec::Display { id }
            | SourceSpec::Window { id, .. }
            | SourceSpec::Camera { id } => self.find_video(id).or_else(|error| match error {
                // It was listed anew without a result.
                MediaError::NotFound(_) => {
                    self.capture_of(spec).map(VideoSource::Capture).ok_or(error)
                }
                other => Err(other),
            }),
            SourceSpec::DiscordCamera { .. } | SourceSpec::DiscordStream { .. }
                if !self.0.discord.is_offered() =>
            {
                Err(not_offered())
            }
            SourceSpec::DiscordCamera { user_id } => discord(user_id, SourceType::Camera),
            SourceSpec::DiscordStream { user_id } => discord(user_id, SourceType::Stream),
            other => Err(MediaError::Failed(format!(
                "{:?} is not a live source",
                other.kind()
            ))),
        }
    }
}

/// A source of a call in a scene that was made while [`super::ExperimentalSettings::discord`] was on.
fn not_offered() -> MediaError {
    MediaError::Failed("This source is not available in this version.".into())
}

/// Whether this opens the device that the virtual camera writes to.
fn is_same(spec: &CaptureSpec, own: &CameraDevice) -> bool {
    let CaptureSpec::Camera { id } = spec else {
        return false;
    };
    if own.path.as_os_str().is_empty() {
        return false;
    }
    let path = std::path::Path::new(id);
    // A camera goes by a link that keeps its name.
    path == own.path
        || std::fs::canonicalize(path)
            .is_ok_and(|path| std::fs::canonicalize(&own.path).is_ok_and(|own| own == path))
}

const fn picker_name(target: PickTarget) -> &'static str {
    match target {
        PickTarget::Display => "portal:display",
        PickTarget::Window => "portal:window",
        PickTarget::Any => "portal:any",
    }
}

/// What the user picks for this id, if it is one that asks.
fn picker(id: &SourceId) -> Option<PickTarget> {
    [PickTarget::Display, PickTarget::Window, PickTarget::Any]
        .into_iter()
        .find(|target| {
            let rest = id.as_str().strip_prefix(picker_name(*target));
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        })
}

/// The media hub as the recorder's source of everything that is live.
#[derive(Clone)]
pub struct DeckSources(Media);

impl SourceProvider for DeckSources {
    fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError> {
        let source = self.0.resolve(spec).map_err(source_error)?;
        let stream = self.0.open_video_source(source).map_err(source_error)?;
        let (frames, ended, open) = stream.into_parts();
        Ok(VideoStream::new(frames)
            .with_end(move || ended().map(source_error))
            .with_guard(open))
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        let stream = self.0.open_audio(id).map_err(source_error)?;
        let (chunks, ended, open) = stream.into_parts();
        Ok(AudioStream::new(chunks)
            .with_end(move || ended().map(source_error))
            .with_guard(open))
    }
}

/// Tells the recorder whether trying again makes sense.
fn source_error(error: MediaError) -> SourceError {
    let text = error.to_string();
    match error {
        // These want only the name of what is missing.
        MediaError::NotFound(id) => SourceError::NotFound(format!("the source \"{id}\"")),
        MediaError::Capture(CaptureError::NotFound(what)) => SourceError::NotFound(what),
        MediaError::Capture(error) if error.refusal().is_some() => SourceError::Denied(text),
        MediaError::NotChosen | MediaError::NotShared(_) => SourceError::Denied(text),
        MediaError::Capture(
            CaptureError::Unsupported(_)
            | CaptureError::PortalMissing { .. }
            | CaptureError::MissingProgram { .. },
        ) => SourceError::Unsupported(text),
        _ => SourceError::Failed(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_ids_are_recognized_and_differ() {
        let id = Media::new_picker_id(PickTarget::Window);
        assert_eq!(picker(&id), Some(PickTarget::Window));
        assert_eq!(picker(&"portal:display".into()), Some(PickTarget::Display));
        assert_eq!(picker(&"portal:camera".into()), None);
        assert_eq!(picker(&"portal:displays".into()), None);
    }

    #[test]
    fn a_desktop_is_asked_for_what_gives_the_recorded_rate() {
        let picker = CaptureSpec::Picker {
            target: PickTarget::Display,
            key: "portal:display:1".into(),
        };
        let camera = CaptureSpec::Camera { id: "cam".into() };
        assert_eq!(asked_rate(&camera, 60, false).fps(), 60.0);
        assert!(keeps_rate("KDE") && keeps_rate("plasma:kde"));
        assert!(!keeps_rate("GNOME") && !keeps_rate(""));
        // More than are recorded would come with uneven steps.
        for wanted in [30, 60, 120] {
            assert_eq!(
                asked_rate(&picker, wanted, true).fps(),
                f64::from(wanted),
                "KDE"
            );
        }
        // What others make of it: a multiple of the time between two of their own pictures.
        let sent = |screen: f64, wanted: u32| {
            let steps = (screen / asked_rate(&picker, wanted, false).fps() - 0.01).ceil();
            screen / steps.max(1.0)
        };
        for screen in [60.0, 75.0, 100.0, 120.0, 144.0, 165.0, 170.0, 180.0, 240.0] {
            for wanted in [30, 60, 120] {
                let least = f64::from(wanted).min(screen);
                assert!(sent(screen, wanted) >= least, "{wanted} of {screen}");
            }
        }
    }

    #[test]
    fn a_refusal_is_not_tried_again() {
        let refusals = [
            CaptureError::Cancelled,
            CaptureError::Dismissed,
            CaptureError::Stopped,
            CaptureError::Timeout {
                stage: deck_capture::Stage::Picker,
                waited: Duration::from_secs(1),
            },
        ];
        for refusal in refusals {
            let why = refusal.refusal().unwrap();
            for error in [MediaError::Capture(refusal), MediaError::NotShared(why)] {
                assert!(!error.may_pass());
                let is_told = error.is_unshared();
                let denied = source_error(error);
                assert!(matches!(denied, SourceError::Denied(_)));
                assert_eq!(Media::is_unshared(&denied), is_told, "{denied}");
            }
        }
        assert!(Media::is_unshared(&source_error(MediaError::NotChosen)));
        let busy = MediaError::Capture(CaptureError::Busy("the camera".into()));
        assert!(busy.may_pass() && matches!(source_error(busy), SourceError::Failed(_)));
        let missing = source_error(MediaError::NotFound("x".into()));
        assert_eq!(missing.to_string(), "the source \"x\" is not available");
        let missing = CaptureError::NotFound("the camera Webcam".into());
        let missing = source_error(MediaError::Capture(missing));
        assert_eq!(missing.to_string(), "the camera Webcam is not available");
        let off = source_error(ServiceError::Off(ServiceId::Capture).into());
        assert!(matches!(off, SourceError::Failed(_)));
    }
}
