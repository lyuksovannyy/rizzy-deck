//! The player of a recording: its videos on a stage, in a layout the user picks, with what controls them and
//! the list of its videos and sounds.
//!
//! [`RecordingPlayer`] is an entity of its own beside the page. It consists of [`Part`]s, so that for a new
//! picture or time neither the list of tracks nor that of the recordings is drawn again.
//!
//! - `stage` has the videos, and moves them in the custom layout.
//! - `transport` has the time, the volume and the layout.
//! - `tracks` lists the videos and sounds.
//! - `file` plays a single file that is no recording, for the viewer.
//! - `actions` has what can be done with one of them.
//! - `editing` trims the recording, with a [timeline](super::timeline) in the place of the time.
//! - `effects` changes how single videos and sounds look and sound, with the controls in `effects_panel`.
//! - `texts` puts texts on the videos and moves them there, and `text_panel` lists them and changes the rest.
//! - `saving` makes versions and copies of it, and plays the versions.
//! - [`keys`] has all keys.
//!
//! How a recording is watched is kept beside it, in its [`TakeView`]. The volume, and the layout for
//! recordings without one of their own, are in the [`PlaybackSettings`].

mod actions;
mod editing;
pub mod effects;
mod effects_panel;
mod file;
pub mod keys;
mod saving;
mod stage;
mod text_panel;
mod texts;
mod tracks;
mod transport;

pub use self::editing::Soon;
pub(super) use self::editing::length_of;
pub(crate) use self::file::press_for_file;
pub use self::file::{Around, SoundOfFile};
pub(super) use self::saving::progress_words;
pub(crate) use self::transport::precise;

use self::editing::Editing;
use self::file::FileInPlayer;
use self::keys::{Press, When};
use self::saving::SaveAct;
use self::stage::Arranging;
use self::texts::TextAct;
use super::library::Session;
use super::timeline::Edge;
use crate::bridge;
use crate::pages::recorder::picture::to_picture;
use crate::pages::recorder::text::{count, sentence};
use crate::pages::recorder::widgets::{PANEL_INSET, Tone, line, slim_note};
use crate::services::{Diagnostic, Loaded, PlaybackError, PlaybackSettings, ServiceId, Services};
use crate::theme::{ActiveTokens as _, radius, u};
use deck_core::flume;
use deck_media::Turn;
use deck_recorder::takes::{
    Edit, EditsFile, Halt, LayoutMode, MAX_SOUNDS, Media, OpenedTake, PlayView, Player,
    PlayerEvent, PlayerState, ProblemWith, Seek, Shown, StageSize, Take, TakeStore, TakeView,
    TextBox, Tile, ranks,
};
use deck_recorder::{CanvasSize, Manifest, RecorderError};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

/// How long after a change it is saved, as a slider changes something with every pixel.
const SAVE_AFTER: Duration = Duration::from_millis(500);
/// How long the last changes may take to be written.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
/// How long opening a recording may take before the stage says that it goes on.
const PATIENCE: Duration = Duration::from_millis(300);

/// What is played.
enum Playing {
    Recording(Box<Session>),
    /// A single file that is no recording.
    File(Box<FileInPlayer>),
}

/// What the player leaves to the page.
pub enum PlayerRequest {
    /// Open this file, or folder, with another program.
    Open(PathBuf),
    /// Its versions, what is played or edited, or how a save goes on have changed.
    Changed,
    /// The single file cannot be played, and why.
    Failed(Arc<PlaybackError>),
    /// Save the changed file, beside itself or somewhere else.
    SaveFile { elsewhere: bool },
}

/// Undoes the last change to the recording. The page has something else for these keys.
#[derive(Clone, PartialEq, Default, Debug, gpui_kit::Action)]
#[action(namespace = recording_player)]
pub struct UndoEdit;

/// Copies the selected text. The page has something else for these keys, too.
#[derive(Clone, PartialEq, Default, Debug, gpui_kit::Action)]
#[action(namespace = recording_player)]
pub struct DuplicateText;

/// The key context while a recording is edited.
pub(super) const EDITOR: &str = "RecordingEditor";

/// Why there is no player, for the user.
#[derive(Debug, Clone, PartialEq)]
struct Trouble {
    icon: &'static str,
    title: String,
    text: String,
    /// It may be over once ffmpeg is there.
    is_ffmpeg: bool,
}

impl Trouble {
    fn of(error: &PlaybackError) -> Self {
        let new = |icon, title: &str, text: String| Self {
            icon,
            title: title.into(),
            text,
            is_ffmpeg: false,
        };
        let others = "Its files can still be opened with other programs.".to_owned();
        match error {
            PlaybackError::StillWritten => new(
                "video",
                "This recording is still being written",
                "It can be played when it is finished.".into(),
            ),
            PlaybackError::Recorder(RecorderError::FfmpegMissing { .. }) => Self {
                is_ffmpeg: true,
                ..new("video-off", "Playing recordings needs ffmpeg", others)
            },
            PlaybackError::Recorder(RecorderError::FfmpegTooOld { version, .. }) => Self {
                is_ffmpeg: true,
                ..new(
                    "video-off",
                    "Playing recordings needs ffmpeg 5.1 or newer",
                    format!("Version {version} is installed. {others}"),
                )
            },
            PlaybackError::Recorder(RecorderError::NothingToPlay) => new(
                "folder-x",
                "Nothing to play",
                "The files of this recording were moved or deleted.".into(),
            ),
            error => new(
                "video-off",
                "This recording cannot be played",
                sentence(&error.to_string()),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Status {
    /// `is_slow` once it takes so long that the user should know.
    Opening {
        is_slow: bool,
    },
    Ready,
    Failed(Trouble),
}

/// Whether the stage covers the whole window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FullScreen {
    Off,
    /// The desktop was asked for it. The stage covers the window from now on.
    Asked,
    On,
}

/// Where the player stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Standing {
    /// Beside the list, with all the height there is.
    Beside,
    /// In the opened row of a list, with a stage of this height.
    Row(f32),
}

/// A part of the player that is drawn by itself.
pub struct Part {
    player: WeakEntity<RecordingPlayer>,
    render: fn(&mut RecordingPlayer, &mut Window, &mut Context<RecordingPlayer>) -> AnyElement,
}

impl Part {
    fn new(
        render: fn(&mut RecordingPlayer, &mut Window, &mut Context<RecordingPlayer>) -> AnyElement,
        cx: &mut Context<RecordingPlayer>,
    ) -> Entity<Self> {
        let player = cx.entity();
        cx.new(|cx| {
            cx.observe(&player, |_, _, cx| cx.notify()).detach();
            Self {
                player: player.downgrade(),
                render,
            }
        })
    }
}

impl Render for Part {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render = self.render;
        self.player
            .update(cx, |player, cx| render(player, window, cx))
            // The player is gone, and this with the next picture.
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// The newest picture of each video that the page has not taken yet, how it is turned, and the texts on it. Older ones
/// are never kept, however long the main thread is busy.
type Fresh = Arc<Mutex<BTreeMap<usize, (Arc<RenderImage>, Turn, Vec<TextBox>)>>>;

/// A player that is open, and what it tells.
struct Open {
    player: Player,
    /// What it was told to play of the recording.
    edit: Edit,
    _pictures: Task<()>,
    _events: Task<()>,
}

/// What is not written yet.
#[derive(Debug, Clone, Copy, Default)]
struct Dirty {
    /// How the recording is watched.
    view: bool,
    settings: bool,
    /// What is changed about it, and which version that is about.
    draft: bool,
    base: bool,
}

/// Looking into the files, which is given up when this goes.
struct Loading {
    halt: Halt,
    /// Nobody sends anything: it is closed when no file is read any more.
    ended: flume::Receiver<()>,
    _task: Task<()>,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.halt.set();
    }
}

/// What still has the files of a recording open.
pub struct Leaving {
    player: Option<Player>,
    ended: Option<flume::Receiver<()>>,
}

impl Leaving {
    /// Returns when every file is closed. That blocks for a moment, so it is not for the main thread.
    pub async fn close(self) {
        if let Some(ended) = self.ended {
            let _ = ended.recv_async().await;
        }
        if let Some(player) = self.player {
            player.close();
        }
    }
}

/// Plays one recording, or a single file.
pub struct RecordingPlayer {
    services: Services,
    playing: Playing,
    status: Status,
    /// What is in the recording. It is there before the files can be played, and also if they cannot.
    take: Option<Arc<Take>>,
    media: Option<Arc<dyn Media>>,
    /// The videos and sounds that cannot be read, and why.
    unreadable: HashMap<String, String>,
    store: Option<TakeStore>,
    /// Its folder cannot be written to.
    is_read_only: bool,
    /// Why what is changed here is not kept.
    not_kept: Vec<String>,
    view: TakeView,
    settings: PlaybackSettings,
    unsaved: Dirty,
    /// The version that is played; `None` for the recording. While that is edited, it is always itself.
    watched: Option<u32>,
    /// The recording itself, also while a version is played: every edit counts from it.
    original: Option<Arc<Take>>,
    edits: EditsFile,
    /// What the user has changed; [`EditsFile::base`] says of what.
    edit: Edit,
    editing: Option<Editing>,
    /// The recording is being overwritten, or was and has not been read again.
    is_locked: bool,
    /// The changes that are being saved.
    on_its_way: Option<Edit>,
    /// What to do once the recording is read.
    soon: Option<Soon>,
    open: Option<Open>,
    state: PlayerState,
    pictures: BTreeMap<usize, Arc<RenderImage>>,
    /// The texts on these pictures.
    boxes: BTreeMap<usize, Vec<TextBox>>,
    /// The time the controls show.
    position: Duration,
    /// It plays as soon as it is open.
    plays_soon: bool,
    /// The pointer holds the time.
    is_seeking: bool,
    /// The place in [`Take::tiles`] of the one video that is shown alone.
    solo: Option<usize>,
    arranging: Option<Arranging>,
    full: FullScreen,
    /// The window was made to fill the screen for this, and not by the user before.
    has_filled_screen: bool,
    /// The user did something with it.
    is_used: bool,
    /// The size of the stage as it was drawn last, in its own units.
    size: StageSize,
    /// Its place in the window, and how many pixels one of its units has.
    place: (Point<Pixels>, f32),
    /// Where the bar with the time was drawn last.
    bar: Rc<Cell<Bounds<Pixels>>>,
    /// The room of every video on the screen.
    rooms: BTreeMap<usize, CanvasSize>,
    /// What the player was told last.
    told: Option<PlayView>,
    /// The keyboard of each video on the stage, by its place in the take.
    tile_focus: RefCell<HashMap<usize, FocusHandle>>,
    volume: Entity<SliderState>,
    volumes: HashMap<String, Entity<SliderState>>,
    tracks_scroll: ScrollHandle,
    standing: Standing,
    /// That of the page, where the player stands in a row of it.
    page_scroll: Option<ScrollHandle>,
    is_shown: bool,
    /// The recorder runs, and may hear what is played here.
    is_recording: bool,
    focus: FocusHandle,
    stage: Entity<Part>,
    transport: Entity<Part>,
    tracks: Entity<Part>,
    loading: Option<Loading>,
    /// Takes what goes wrong when the view is written.
    refused: flume::Sender<RecorderError>,
    _refused: Task<()>,
    _save: Option<Task<()>>,
    /// Reads again what is beside the recording.
    _look: Option<Task<()>>,
    _exports: Task<()>,
    _quit: Subscription,
}

impl EventEmitter<PlayerRequest> for RecordingPlayer {}

impl RecordingPlayer {
    /// Opens a recording, paused at its first picture.
    pub fn new(services: Services, session: Session, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        Self::open_it(services, Playing::Recording(Box::new(session)), focus, cx)
    }

    fn open_it(
        services: Services,
        playing: Playing,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings: PlaybackSettings = services.settings.get();
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.05)
                .default_value(settings.volume)
        });
        cx.subscribe(&volume, |this, _, event, cx| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            let volume = value.start();
            if (volume - this.settings.volume).abs() > 0.001 {
                this.settings.volume = volume;
                this.settings.is_muted = false;
                this.unsaved.settings = true;
                this.changed(cx);
            }
        })
        .detach();
        let (refused, problems) = flume::unbounded();
        let _refused = bridge::deliver(problems, cx, |this: &mut Self, problems, cx| {
            for problem in problems {
                this.not_saved(&problem, cx);
            }
        });
        let _quit = cx.on_app_quit(|this, _| {
            this.save();
            // Not in the future, for which GPUI waits only a moment.
            this.services.save_settings();
            this.services.playback.finish_views(None, QUIT_LIMIT);
            async {}
        });
        let exports = services.exports.events();
        let _exports = bridge::deliver(exports, cx, |this: &mut Self, exports, cx| {
            for export in exports {
                this.on_export(&export, cx);
            }
        });
        let mut this = Self {
            playing,
            status: Status::Opening { is_slow: false },
            take: None,
            media: None,
            unreadable: HashMap::new(),
            store: None,
            is_read_only: false,
            not_kept: Vec::new(),
            view: TakeView::default(),
            settings,
            unsaved: Dirty::default(),
            watched: None,
            original: None,
            edits: EditsFile::default(),
            edit: Edit::default(),
            editing: None,
            is_locked: false,
            on_its_way: None,
            soon: None,
            open: None,
            state: PlayerState::default(),
            pictures: BTreeMap::new(),
            boxes: BTreeMap::new(),
            position: Duration::ZERO,
            plays_soon: false,
            is_seeking: false,
            solo: None,
            arranging: None,
            full: FullScreen::Off,
            has_filled_screen: false,
            is_used: false,
            size: StageSize::default(),
            place: (Point::default(), 1.0),
            bar: Rc::default(),
            rooms: BTreeMap::new(),
            told: None,
            tile_focus: RefCell::default(),
            volume,
            volumes: HashMap::new(),
            tracks_scroll: ScrollHandle::new(),
            standing: Standing::Beside,
            page_scroll: None,
            is_shown: true,
            is_recording: false,
            focus,
            stage: Part::new(Self::render_stage, cx),
            transport: Part::new(Self::render_transport, cx),
            tracks: Part::new(Self::render_tracks, cx),
            loading: None,
            refused,
            _refused,
            _save: None,
            _look: None,
            _exports,
            _quit,
            services,
        };
        this.load(cx);
        this
    }

    /// The recording this plays. `None` for a single file.
    pub fn session(&self) -> Option<&Session> {
        match &self.playing {
            Playing::Recording(session) => Some(session),
            Playing::File(_) => None,
        }
    }

    /// The folder of the recording, or that of the file.
    pub fn folder(&self) -> &Path {
        match &self.playing {
            Playing::Recording(session) => &session.folder,
            Playing::File(playing) => playing.file.parent().unwrap_or(&playing.file),
        }
    }

    /// What that folder is called.
    pub fn folder_name(&self) -> String {
        self.session()
            .map_or_else(|| self.title(), Session::folder_name)
    }

    /// The name of what is played.
    fn title(&self) -> String {
        match &self.playing {
            Playing::Recording(session) => session.title(SystemTime::now()),
            Playing::File(playing) => playing.name(),
        }
    }

    fn is_foreign(&self) -> bool {
        self.session().is_some_and(|session| session.is_foreign)
    }

    /// Whether the user has done something with it, and did not only look at it.
    pub fn is_used(&self) -> bool {
        self.is_used
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Opens it again from the start, paused at this time.
    fn reopen(&mut self, at: Duration, cx: &mut Context<Self>) {
        self.loading = None;
        self.open = None;
        self.pictures.clear();
        self.boxes.clear();
        self.state = PlayerState::default();
        self.position = at;
        self.is_seeking = false;
        self.solo = None;
        self.arranging = None;
        self.plays_soon = false;
        self.status = Status::Opening { is_slow: false };
        if self.is_shown {
            self.load(cx);
        }
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.status = Status::Opening { is_slow: false };
        let playback = self.services.playback.clone();
        let session = match &self.playing {
            Playing::Recording(session) => session.clone(),
            Playing::File(_) => return self.load_file(cx),
        };
        let watched = self.watched;
        let halt = Halt::default();
        let (reading, ended) = flume::bounded::<()>(1);
        let stop = halt.clone();
        let task = cx.spawn(async move |this, cx| {
            // What is in it is known at once, also where it cannot be played.
            let is_foreign = session.is_foreign;
            let (before, looking) = (playback.clone(), reading.clone());
            let looked = cx.background_spawn(async move {
                let _looking = looking;
                let (folder, mut manifest) = (session.folder, session.manifest);
                // It may have been watched a moment ago.
                before.finish_views(Some(&folder), QUIT_LIMIT);
                let opened = TakeStore::open(&folder, is_foreign);
                if opened.was_completed
                    && let Ok(new) = Manifest::load(&folder)
                {
                    manifest = new;
                }
                let original = Take::load(&folder, &manifest).ok();
                let version = watched.and_then(|number| opened.edits.version(number));
                let version = version.and_then(|version| {
                    let found = opened.store.version(version);
                    found.inspect_err(|error| log::warn!("{error}")).ok()
                });
                let is_version = version.is_some();
                let (folder, manifest) = version.unwrap_or((folder, manifest));
                let take = match is_version {
                    true => Take::load(&folder, &manifest).ok(),
                    false => original.clone(),
                };
                (opened, original, take, is_version, folder, manifest)
            });
            let (opened, original, take, is_version, folder, manifest) = looked.await;
            // It fails when the player is gone, and so do the others.
            let _ = this.update(cx, |this, cx| {
                this.take_over(opened);
                this.original = original.map(Arc::new);
                this.take = take.map(Arc::new);
                if !is_version && this.watched.take().is_some() {
                    let notify = &this.services.notify;
                    notify.error(
                        "The version cannot be played",
                        "Its files were moved or deleted.",
                    );
                }
                cx.emit(PlayerRequest::Changed);
                cx.notify();
            });
            let loading = cx.background_spawn(async move {
                let _reading = reading;
                playback.load(&folder, &manifest, &stop)
            });
            let slow = cx.spawn({
                let this = this.clone();
                async move |cx| {
                    cx.background_executor().timer(PATIENCE).await;
                    let _ = this.update(cx, |this, cx| {
                        if matches!(this.status, Status::Opening { .. }) {
                            this.status = Status::Opening { is_slow: true };
                            cx.notify();
                        }
                    });
                }
            });
            let loaded = loading.await;
            drop(slow);
            let _ = this.update(cx, |this, cx| this.loaded(loaded, cx));
        });
        self.loading = Some(Loading {
            halt,
            ended,
            _task: task,
        });
    }

    /// What is kept beside the recording.
    fn take_over(&mut self, opened: OpenedTake) {
        let lost = "How a recording is watched is back to the defaults, and changes that were not \
                    saved are gone";
        for file in &opened.set_aside {
            let problem = Diagnostic::set_aside(ServiceId::Recorder, file, lost);
            self.services.diagnostics.report(problem);
        }
        self.not_kept = opened.problems;
        // Something was changed before this was read.
        if !self.unsaved.view {
            self.view = opened.view;
        }
        let base = self.edits.base;
        self.edits = opened.edits;
        if self.unsaved.base {
            self.edits.base = base;
        }
        if !self.unsaved.draft {
            self.edit = self.edits.draft.clone();
        }
        self.store = Some(opened.store);
    }

    fn loaded(&mut self, loaded: Result<Loaded, PlaybackError>, cx: &mut Context<Self>) {
        match loaded {
            Ok(Loaded {
                media,
                take,
                unreadable,
                about,
            }) => {
                if let Playing::File(playing) = &mut self.playing {
                    playing.about = about;
                }
                let unreadable = unreadable.into_iter();
                self.unreadable = unreadable
                    .map(|(id, error)| (id, sentence(&error.to_string())))
                    .collect();
                let take = Arc::new(self.with_languages(take));
                if self.watched.is_none() {
                    self.original = Some(take.clone());
                }
                self.take = Some(take);
                self.media = Some(media);
                self.status = Status::Ready;
                self.open_player(cx);
                self.fill_timeline(cx);
                self.edit_loaded(cx);
            }
            Err(error) => {
                match &self.playing {
                    Playing::Recording(session) => {
                        log::info!("{} is not played: {error}", session.folder.display());
                    }
                    // Nobody else has to know what somebody watches.
                    Playing::File(_) => log::info!("a file is not played"),
                }
                self.plays_soon = false;
                self.status = Status::Failed(Trouble::of(&error));
                if let Playing::File(_) = self.playing {
                    cx.emit(PlayerRequest::Failed(Arc::new(error)));
                }
                if self.soon.take() == Some(Soon::SaveAs) {
                    self.refuse_copy();
                }
            }
        }
        cx.emit(PlayerRequest::Changed);
        cx.notify();
    }

    /// Tries again, if it failed for want of ffmpeg.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.status, Status::Failed(trouble) if trouble.is_ffmpeg) {
            self.load(cx);
            cx.notify();
        }
    }

    fn open_player(&mut self, cx: &mut Context<Self>) {
        let (Some(take), Some(media)) = (&self.take, &self.media) else {
            return;
        };
        if self.open.is_some() || !self.is_shown {
            return;
        }
        let fresh = Fresh::default();
        let (wake, woken) = flume::bounded::<()>(1);
        let pictures = {
            let fresh = fresh.clone();
            let turn = match &self.playing {
                Playing::Recording(_) => None,
                Playing::File(playing) => Some(playing.shared_turn.clone()),
            };
            move |shown: Shown| {
                let turn = turn.as_ref().map_or(Turn::NONE, file::turn_of);
                let texts: BTreeMap<_, _> = shown.texts.into_iter().collect();
                let new = shown.pictures.iter().filter_map(|(tile, frame)| {
                    let boxes = texts.get(tile).cloned().unwrap_or_default();
                    let picture = file::turned(&to_picture(frame)?, turn);
                    Some((*tile, (picture, turn, boxes)))
                });
                let new: Vec<_> = new.collect();
                let mut fresh = fresh.lock().unwrap_or_else(PoisonError::into_inner);
                fresh.extend(new);
                // It is full if the page is about to look anyway.
                let _ = wake.try_send(());
            }
        };
        let playback = &self.services.playback;
        let player = match playback.open(media.clone(), take.clone(), Box::new(pictures)) {
            Ok(player) => player,
            Err(error) => {
                self.status = Status::Failed(Trouble::of(&error));
                if let Playing::File(_) = self.playing {
                    cx.emit(PlayerRequest::Failed(Arc::new(error)));
                }
                cx.notify();
                return;
            }
        };
        let events = player.events();
        self.state = player.state();
        self.told = None;
        self.open = Some(Open {
            player,
            edit: Edit::default(),
            _pictures: bridge::deliver(woken, cx, move |this: &mut Self, _, cx| {
                let mut fresh = fresh.lock().unwrap_or_else(PoisonError::into_inner);
                for (tile, (picture, turn, boxes)) in std::mem::take(&mut *fresh) {
                    let picture = this.as_turned_now(picture, turn);
                    this.pictures.insert(tile, picture);
                    this.boxes.insert(tile, boxes);
                }
                this.stage.update(cx, |_, cx| cx.notify());
                if !this.pictures.is_empty() {
                    drop(fresh);
                    this.play_if_asked(cx);
                }
            }),
            _events: bridge::deliver(events, cx, |this: &mut Self, events, cx| {
                for event in events {
                    this.on_event(event, cx);
                }
            }),
        });
        self.tell_edit();
        if !self.position.is_zero()
            && let Some(player) = self.player()
        {
            // It goes on where it was when the page was left.
            player.seek(self.position, Seek::Exact);
        }
        self.tell();
        if self.videos().is_empty() {
            self.play_if_asked(cx);
        }
    }

    /// Plays what the user wanted to play before it could be. With videos that is when the first picture is
    /// there: the player learns only from the stage which ones it needs, and would begin without them.
    fn play_if_asked(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.plays_soon) {
            self.toggle_play(cx);
        }
    }

    fn on_event(&mut self, event: PlayerEvent, cx: &mut Context<Self>) {
        match event {
            PlayerEvent::Position(_) => {
                if !self.is_seeking {
                    self.follow_position();
                    self.sync_timeline(cx);
                    self.transport.update(cx, |_, cx| cx.notify());
                }
            }
            PlayerEvent::State(state) => {
                let was_playing = self.state.is_playing;
                self.state = state;
                self.begin_anew(was_playing);
                if !self.is_seeking {
                    self.follow_position();
                }
                self.sync_timeline(cx);
                if !self.state.problems.is_empty() {
                    // There may be no picture to wait for.
                    self.play_if_asked(cx);
                }
                cx.notify();
            }
            PlayerEvent::KeyPictures(_) => self.sync_timeline(cx),
        }
    }

    /// Takes the position of the player, unless it is still from before the last time that was asked for. Keys that
    /// go on from there may follow each other faster than it answers.
    fn follow_position(&mut self) {
        if let Some(position) = self.player().and_then(Player::settled_position) {
            self.position = position;
        }
    }

    /// Whether the page with the recordings is on the screen. Away from it nothing plays and no file is
    /// open; back on it, the recording is where it was.
    pub fn set_shown(&mut self, is_shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_shown == is_shown {
            return;
        }
        self.is_shown = is_shown;
        if is_shown {
            match self.status {
                Status::Ready => self.open_player(cx),
                Status::Opening { .. } if self.loading.is_none() => self.load(cx),
                _ => {}
            }
        } else {
            if matches!(self.status, Status::Opening { .. }) {
                self.loading = None;
            }
            self.leave_full_screen(window);
            self.arranging = None;
            self.is_seeking = false;
            if let Some(editing) = &mut self.editing {
                editing.let_go();
            }
            self.plays_soon = false;
            self.open = None;
            self.pictures.clear();
            self.boxes.clear();
            self.state.is_playing = false;
            self.state.is_loading = false;
            self.save();
        }
        cx.notify();
    }

    /// Lets go of the recording, which is about to be deleted: nothing is written into its folder any more.
    /// The files are closed once [`Leaving::close`] returns, which may take a moment.
    pub fn give_up(&mut self, window: &mut Window) -> Leaving {
        self.leave_full_screen(window);
        (self.unsaved.view, self.unsaved.draft) = (false, false);
        self.store = None;
        self.editing = None;
        self.pictures.clear();
        self.boxes.clear();
        let loading = self.loading.take();
        Leaving {
            player: self.open.take().map(|open| open.player),
            ended: loading.map(|loading| loading.ended.clone()),
        }
    }

    /// Tells whether the recorder runs, which may hear what is played here.
    pub fn set_recording(&mut self, is_recording: bool, cx: &mut Context<Self>) {
        if self.is_recording != is_recording {
            self.is_recording = is_recording;
            cx.notify();
        }
    }

    /// `page` is what scrolls the player as a whole, if something does.
    pub fn set_standing(
        &mut self,
        standing: Standing,
        page: Option<&ScrollHandle>,
        cx: &mut Context<Self>,
    ) {
        self.page_scroll = page.cloned();
        if self.standing != standing {
            self.standing = standing;
            cx.notify();
        }
    }

    // What the user does

    /// Whether it plays, or will as soon as it can.
    pub fn is_playing(&self) -> bool {
        self.state.is_playing || self.plays_soon
    }

    /// The time that is shown.
    pub fn position(&self) -> Duration {
        self.position
    }

    /// How the recording is watched.
    pub fn view(&self) -> &TakeView {
        &self.view
    }

    /// The layout that is on.
    pub fn layout_mode(&self) -> LayoutMode {
        self.view.layout.unwrap_or(self.settings.layout)
    }

    /// The name of the video that is shown alone.
    pub fn alone(&self) -> Option<&str> {
        let tile = self.take.as_ref()?.tiles.get(self.solo?)?;
        Some(&tile.label)
    }

    /// Whether nothing of it can be played.
    pub fn has_failed(&self) -> bool {
        matches!(self.status, Status::Failed(_))
    }

    /// Whether the controls for playing are there.
    fn has_controls(&self) -> bool {
        self.take.is_some() && !self.has_failed() && self.arranging.is_none()
    }

    fn player(&self) -> Option<&Player> {
        self.open.as_ref().map(|open| &open.player)
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        let is_playing = self.state.is_playing;
        self.is_used = true;
        if self.plays_soon {
            self.plays_soon = false;
            cx.notify();
            return;
        }
        let waits = match self.player() {
            None => matches!(self.status, Status::Opening { .. }),
            Some(_) => {
                let has_picture = !self.pictures.is_empty() || self.videos().is_empty();
                !is_playing && !has_picture && self.state.problems.is_empty()
            }
        };
        let Some(player) = self.player().filter(|_| !waits) else {
            self.plays_soon = waits;
            cx.notify();
            return;
        };
        if is_playing {
            player.pause();
        } else {
            player.play();
        }
        // The player says the same in a moment.
        self.state.is_playing = !is_playing;
        cx.notify();
    }

    fn seek(&mut self, at: Duration, how: Seek, cx: &mut Context<Self>) {
        let length = self.length();
        let at = at.min(length);
        self.is_used = true;
        if let Some(player) = self.player() {
            player.seek(at, how);
            self.position = at;
            self.sync_timeline(cx);
            self.transport.update(cx, |_, cx| cx.notify());
        }
    }

    fn length(&self) -> Duration {
        self.take
            .as_ref()
            .map_or(Duration::ZERO, |take| take.length)
    }

    /// The times of the marks to go to. When somebody spoke is no place to go to: there are far too many.
    fn marks(&self) -> Vec<(Duration, String)> {
        let marks = self.take.iter().flat_map(|take| &take.marks);
        let marks = marks.filter(|mark| mark.kind != "speaking");
        let marks = marks.map(|mark| (Duration::from_millis(mark.start_ms), mark.title.clone()));
        marks.filter(|(at, _)| *at <= self.length()).collect()
    }

    /// Does what was asked for before the recording was read, if that is over.
    pub fn carry_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.is_none() || self.status != Status::Ready {
            return;
        }
        match self.soon.take() {
            Some(Soon::Edit(base)) => self.ask_to_edit(base, window, cx),
            Some(Soon::SaveAs) => {
                if !self.save_with(SaveAct::Elsewhere, window, cx) {
                    self.refuse_copy();
                }
            }
            None => {}
        }
    }

    /// Does this as soon as the recording is read.
    pub fn ask_for(&mut self, what: Soon, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_failed() {
            if what == Soon::SaveAs {
                self.refuse_copy();
            }
            return;
        }
        self.soon = Some(what);
        self.carry_out(window, cx);
    }

    fn skip_to_mark(&mut self, way: i32, cx: &mut Context<Self>) {
        /// One that was passed so shortly ago is skipped, so that going back twice goes back two.
        const JUST_PASSED: Duration = Duration::from_millis(1500);
        let (marks, kept) = (self.marks(), self.kept());
        let times = marks.iter().map(|(at, _)| *at);
        // One that is cut off cannot be gone to.
        let mut times = times.filter(|at| (kept.start..=kept.end).contains(at));
        let now = self.position;
        let to = if way > 0 {
            times.find(|at| *at > now)
        } else {
            times.rfind(|at| *at + JUST_PASSED < now)
        };
        if let Some(to) = to {
            self.seek(to, Seek::Exact, cx);
        }
    }

    /// The places in [`Take::tiles`] of the videos that are on, whether or not one is shown alone.
    fn videos(&self) -> Vec<usize> {
        let take = self.take.as_ref();
        take.map_or_else(Vec::new, |take| take.shown_tiles(&self.view))
    }

    /// The size by which a video is laid out: what is left of it after cropping.
    fn shape_of(&self, tile: &Tile) -> (u32, u32) {
        let size = match self.is_editing() {
            true => tile.size_with(&self.edit),
            false => tile.size(),
        };
        self.turned_size(size.unwrap_or((1280, 720)))
    }

    /// The video with this rank among those that are on, for the number keys.
    fn ranked(&self, rank: usize) -> Option<usize> {
        let take = self.take.as_ref()?;
        let videos = self.videos();
        let sizes: Vec<_> = videos
            .iter()
            .map(|tile| self.shape_of(&take.tiles[*tile]))
            .collect();
        ranks(&sizes).get(rank).map(|input| videos[*input])
    }

    /// Shows one video alone, or all again if it already is.
    pub fn show_alone(&mut self, tile: Option<usize>, cx: &mut Context<Self>) {
        self.is_used = true;
        self.solo = tile.filter(|_| tile != self.solo);
        if let Some(editing) = &mut self.editing
            && let Some(solo) = self.solo
            && editing.tab == effects::Tab::Effects
        {
            // It is the one that is looked at.
            editing.effects.target = Some(effects::Target::Video(solo));
        }
        self.sync_timeline(cx);
        cx.notify();
    }

    /// Lays the videos out in another way. That is also how recordings without a layout of their own are
    /// shown from now on, but for the custom one, which belongs to this recording.
    pub fn pick_layout(&mut self, mode: LayoutMode, cx: &mut Context<Self>) {
        let Some(take) = self.take.clone() else {
            return;
        };
        self.solo = None;
        self.arranging = None;
        if mode == LayoutMode::Custom {
            let (videos, places) = self.places(self.size);
            let usual = self.settings.custom.as_ref();
            let is_new = self.view.custom.is_none() && usual.is_none();
            self.view
                .pick_custom(usual, &take, &videos, &places, self.size);
            if is_new {
                self.arrange(cx);
            }
        } else {
            self.view.layout = Some(mode);
            self.settings.layout = mode;
            self.unsaved.settings = true;
        }
        self.unsaved.view = true;
        self.changed(cx);
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.settings.is_muted = !self.settings.is_muted;
        self.unsaved.settings = true;
        self.changed(cx);
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.full == FullScreen::Off {
            if self.take.as_ref().is_none_or(|take| take.tiles.is_empty()) {
                return;
            }
            self.is_used = true;
            self.full = FullScreen::Asked;
            // The user may have done that before, and then it stays.
            self.has_filled_screen = !window.is_fullscreen();
            if self.has_filled_screen {
                window.toggle_fullscreen();
            }
        } else {
            self.leave_full_screen(window);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn leave_full_screen(&mut self, window: &mut Window) {
        if self.full == FullScreen::Off {
            return;
        }
        self.full = FullScreen::Off;
        if std::mem::take(&mut self.has_filled_screen) && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.take_key(event, window, cx);
    }

    /// Does what a key does here, and keeps it from everybody else then. False if it does nothing.
    pub fn take_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_in_fields(window, cx) {
            let modifiers = event.keystroke.modifiers;
            if crate::builtin_keys::STEP_BACK.pressed(&event.keystroke) {
                self.focus.focus(window, cx);
                cx.stop_propagation();
                return true;
            }
            // What is typed is for the field.
            if !(modifiers.secondary(cx) || modifiers.control || modifiers.alt) {
                return false;
            }
        }
        let now = match (&self.arranging, &self.editing) {
            (Some(_), _) => When::Arranging,
            (None, Some(_)) if self.are_keys_for_text(window, cx) => When::OnText,
            (None, Some(_)) => When::Editing,
            (None, None) => When::Watching,
        };
        let Some(press) = keys::pressed(&event.keystroke, now) else {
            return false;
        };
        // On a button Space and Enter press that button, and nothing else. An edge of the timeline is no button.
        let on_edge = (self.editing.as_ref())
            .is_some_and(|editing| editing.timeline.read(cx).has_keyboard(window));
        let is_button = matches!(press, Press::Play | Press::Text(TextAct::Type));
        let on_list = self.is_on_texts(window) || self.is_on_effects(window);
        let has_keys = self.focus.is_focused(window) || on_edge || on_list;
        if is_button && !has_keys {
            return false;
        }
        let is_done = self.press(press, event.is_held, window, cx);
        if is_done {
            cx.stop_propagation();
        }
        is_done
    }

    /// Whether a text is selected and keys are about it. While something else has the keyboard on the page with the
    /// effects, nobody means a text there.
    fn are_keys_for_text(&self, window: &Window, cx: &App) -> bool {
        let on_edge = (self.editing.as_ref())
            .is_some_and(|editing| editing.timeline.read(cx).has_keyboard(window));
        let is_elsewhere = self.tab() == Some(effects::Tab::Effects)
            && !(self.focus.is_focused(window) || on_edge);
        self.selected_text().is_some() && !is_elsewhere
    }

    /// Does what a key stands for. False if there was nothing to do, and somebody else may want the key.
    pub fn press(
        &mut self,
        press: Press,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // While a key is held, small pictures are enough.
        let how = if is_held { Seek::Drag } else { Seek::Exact };
        let is_file = self.session().is_none();
        match press {
            // The viewer does these, or nobody.
            Press::Video(_) | Press::All | Press::FullScreen | Press::Edit if is_file => {
                return false;
            }
            Press::SaveVersion | Press::SaveAs if is_file => {
                if !is_held {
                    let elsewhere = press == Press::SaveAs;
                    cx.emit(PlayerRequest::SaveFile { elsewhere });
                }
            }
            // Nothing would show that it is on, and the next recording would be silent.
            Press::Mute if !self.has_controls() => return false,
            // These go back and forth, so they do it once. The key is still ours.
            Press::Play
            | Press::Video(_)
            | Press::Mute
            | Press::FullScreen
            | Press::Back
            | Press::Edit
            | Press::SaveVersion
            | Press::SaveAs
            | Press::AddText
                if is_held => {}
            Press::Text(TextAct::Delete | TextAct::Duplicate | TextAct::Type) if is_held => {}
            Press::Play => self.toggle_play(cx),
            Press::Skip(seconds) => {
                let by = Duration::from_secs(seconds.unsigned_abs().into());
                let to = match seconds < 0 {
                    true => self.position.saturating_sub(by),
                    false => self.position + by,
                };
                self.seek(to, how, cx);
            }
            Press::Step(pictures) => {
                self.is_used = true;
                if let Some(player) = self.player() {
                    player.step(pictures);
                }
            }
            Press::Start => self.seek(self.kept().start, Seek::Exact, cx),
            Press::End => self.seek(self.kept().end, Seek::Exact, cx),
            Press::Mark(way) => self.skip_to_mark(way, cx),
            Press::Video(rank) => {
                let Some(tile) = self.ranked(rank) else {
                    return false;
                };
                match &mut self.arranging {
                    Some(arranging) => arranging.selected = Some(tile),
                    None => self.show_alone(Some(tile), cx),
                }
                cx.notify();
            }
            Press::All => self.show_alone(None, cx),
            Press::Mute => self.toggle_mute(cx),
            Press::FullScreen => self.toggle_full_screen(window, cx),
            Press::Move(x, y) => return self.nudge((x, y), cx),
            Press::Resize(by) => return self.grow(by, cx),
            Press::Back => return self.step_back(window, cx),
            Press::Edit if self.is_editing() => self.leave_editing(window, cx),
            Press::Edit => {
                if self.why_not_edit().is_some() {
                    return false;
                }
                self.ask_to_edit(self.watched, window, cx);
            }
            Press::SetStart => self.trim_here(Edge::Start, cx),
            Press::SetEnd => self.trim_here(Edge::End, cx),
            Press::ClearTrim => self.clear_trim(cx),
            Press::Undo => self.undo(false, cx),
            Press::Redo => self.undo(true, cx),
            Press::Zoom(is_closer) => {
                if let Some(editing) = &self.editing {
                    let timeline = editing.timeline.clone();
                    timeline.update(cx, |timeline, cx| timeline.zoom(is_closer, cx));
                }
            }
            Press::AddText => match self.text_target() {
                Some(tile) => self.add_text(tile, cx),
                None => return false,
            },
            Press::MoveText(x, y) => self.nudge_text((x, y), cx),
            Press::Text(act) => {
                let Some(id) = self.selected_text().map(|text| text.id.clone()) else {
                    return false;
                };
                self.act_on_text(&id, act, cx);
            }
            Press::SaveVersion => return self.save_with(SaveAct::Version, window, cx),
            Press::SaveAs => return self.save_with(SaveAct::Elsewhere, window, cx),
        }
        true
    }

    fn step_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.arranging.is_some() {
            self.leave_arranging_by_one(cx);
        } else if self.leave_text_by_one(cx) {
            // A drag, or the selection.
        } else if self.full != FullScreen::Off {
            self.leave_full_screen(window);
        } else if self.solo.is_some() {
            self.show_alone(None, cx);
        } else if self.is_editing() && self.session().is_some() {
            self.leave_editing(window, cx);
        } else {
            return false;
        }
        cx.notify();
        true
    }

    // What follows from it

    /// Tells the player what is watched and how loud, and saves it a moment later.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.is_used = true;
        self.tell();
        self._save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            // It saves by itself when it goes away.
            let _ = this.update(cx, |this, _| this.save());
        }));
        cx.notify();
    }

    fn tell(&mut self) {
        let mut tracks = self.view.tracks.clone();
        if self.is_editing() {
            // What is heard is what is saved, and the volumes for watching are not a part of that.
            tracks.values_mut().for_each(|track| track.volume_db = 0.0);
        }
        let view = PlayView {
            tiles: self.rooms.clone(),
            tracks,
            volume: self.settings.volume,
            is_muted: self.settings.is_muted,
        };
        if let Some(open) = &self.open
            && self.told.as_ref() != Some(&view)
        {
            open.player.set_view(view.clone());
            self.told = Some(view);
        }
    }

    /// Saves what was changed. Before another recording is opened, which goes on with the same settings.
    pub fn save(&mut self) {
        let Dirty {
            view,
            settings,
            draft,
            base,
        } = std::mem::take(&mut self.unsaved);
        // The disk may be slow, so that is not done here.
        let playback = &self.services.playback;
        let store = self.store.as_ref().filter(|_| !self.is_read_only);
        if let Some(store) = store.filter(|_| view) {
            playback.keep_view(store.clone(), self.view.clone(), self.refused.clone());
        }
        if let Some(store) = store.filter(|_| draft) {
            let base = base.then_some(self.edits.base);
            let (store, edit) = (store.clone(), self.edit.clone());
            playback.keep_draft(store, edit, base, self.refused.clone());
        }
        if settings {
            let new = self.settings.clone();
            let saved = self.services.settings.set(&new);
            if let Err(error) = saved {
                let notify = &self.services.notify;
                notify.error("The setting was not saved", error);
            }
        }
    }

    /// The view could not be written.
    fn not_saved(&mut self, error: &RecorderError, cx: &mut Context<Self>) {
        if !error.is_read_only() {
            let notify = &self.services.notify;
            notify.error("What you changed here was not kept", error);
        } else if !std::mem::replace(&mut self.is_read_only, true) {
            // It would be the same with every change, so it is said once, where it is seen.
            log::info!("{error}");
            let about = "Its folder cannot be written to. Your arrangement and volumes here, and what \
                         you edit, are not kept.";
            self.not_kept.push(about.to_owned());
        }
        cx.notify();
    }

    /// Why this video or sound is not played.
    fn problem_with(&self, with: &ProblemWith) -> Option<String> {
        let known = match with {
            ProblemWith::Tile(id) | ProblemWith::Sound(id) => self.unreadable.get(id).cloned(),
            ProblemWith::Output => None,
        };
        known.or_else(|| {
            let mut problems = self.state.problems.iter();
            let found = problems.find(|problem| problem.with == *with)?;
            Some(sentence(&found.message))
        })
    }

    /// Whether more is turned on than can be heard at once.
    fn has_too_many_sounds(&self) -> bool {
        self.take.as_ref().is_some_and(|take| {
            let on =
                (take.sounds.iter()).filter(|sound| self.view.is_shown(&sound.id, sound.is_on));
            on.count() > MAX_SOUNDS
        })
    }

    fn render_notes(&self, cx: &App) -> Vec<AnyElement> {
        let mut notes = Vec::new();
        let mut add = |id: &'static str, tone, matter: String, fix: String| {
            notes.push(slim_note(id, tone, matter, fix, None, cx));
        };
        if let Some(take) = self.take.as_ref().filter(|_| !self.has_failed()) {
            if !take.missing.is_empty() {
                let (files, were) = match take.missing.len() {
                    1 => ("1 file".to_owned(), "was"),
                    n => (count(n, "file"), "were"),
                };
                let matter = format!("{files} {were} moved or deleted.");
                let names = take.missing.join(", ");
                add("missing-files", Tone::Problem, matter, names);
            }
            if !take.is_complete {
                let fix = "It plays up to where it ends.";
                let matter = "This recording was cut off.";
                add("cut-off", Tone::Info, matter.into(), fix.into());
            }
            if self.is_recording {
                let matter = "A recording is running. It may pick up what you play here.";
                add("hears-player", Tone::Info, matter.into(), String::new());
            }
            if self.has_too_many_sounds() {
                let matter = format!("Only {MAX_SOUNDS} sounds can play at once.");
                let fix = "Turn some off to hear the others.";
                add("too-many-sounds", Tone::Info, matter, fix.into());
            }
        }
        if let Some(problem) = self.problem_with(&ProblemWith::Output) {
            add("no-output", Tone::Info, problem, String::new());
        }
        if let Some(font) = self.missing_font() {
            let matter =
                format!("The font \u{201c}{font}\u{201d} is not installed. Another one is used.");
            add("missing-font", Tone::Info, matter, String::new());
        }
        for (index, problem) in self.not_kept.iter().enumerate() {
            let id = ["not-kept", "not-kept-edits"][index.min(1)];
            add(id, Tone::Info, problem.clone(), String::new());
        }
        notes
    }
}

impl Drop for RecordingPlayer {
    fn drop(&mut self) {
        self.save();
    }
}

impl Render for RecordingPlayer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The desktop, too, can end it.
        match (self.full, window.is_fullscreen()) {
            (FullScreen::Asked, true) => self.full = FullScreen::On,
            (FullScreen::On, false) => self.full = FullScreen::Off,
            _ => {}
        }
        let tokens = cx.tokens().clone();
        let name = self.title();
        let mut notes = self.render_notes(cx);
        notes.extend(self.render_saves(cx));
        let edit_bar = self.render_edit_bar(cx);
        let bar = self.render_arrange_bar(cx);
        // One in the place of the other, so that the stage keeps its size and nothing jumps.
        let transport = self.has_controls().then(|| self.transport.clone());
        let is_full = self.full != FullScreen::Off;
        let screen = div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .child(
                div()
                    .w_full()
                    .map(|this| match self.standing {
                        Standing::Row(height) if !is_full => this.flex_none().h(u(height)),
                        _ => this.flex_1().min_h_0(),
                    })
                    .child(self.stage.clone()),
            )
            .children(bar)
            .children(transport);
        let screen = if is_full {
            let window_size = window.viewport_size();
            let screen = screen
                .id("full-screen")
                .test_support()
                .occlude()
                .w(window_size.width)
                .h(window_size.height)
                .bg(tokens.panel)
                .p(u(12.0));
            deferred(anchored().position(Point::default()).child(screen)).into_any_element()
        } else {
            screen
                .w_full()
                .when(self.standing == Standing::Beside, |this| {
                    this.flex_1().min_h_0()
                })
                .px(u(PANEL_INSET))
                .into_any_element()
        };
        let tracks = self.tracks_view().filter(|_| !is_full);
        div()
            .id("recording-player")
            .role(Role::Group)
            .aria_label(format!("Player of {name}"))
            .test_support()
            .key_context(match self.is_editing() {
                // As in `EDITOR`.
                true => "RecordingPlayer RecordingEditor",
                false => "RecordingPlayer",
            })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::open_menu))
            .on_action(cx.listener(|this, _: &UndoEdit, _, cx| this.undo(false, cx)))
            .on_action(cx.listener(|this, _: &DuplicateText, window, cx| {
                if !this.are_keys_for_text(window, cx) {
                    return;
                }
                this.press(Press::Text(TextAct::Duplicate), false, window, cx);
            }))
            .w_full()
            .when(self.standing == Standing::Beside, |this| this.h_full())
            .flex()
            .flex_col()
            .gap(u(8.0))
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .when(!notes.is_empty(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(u(4.0))
                        .px(u(PANEL_INSET))
                        .children(notes),
                )
            })
            .children(edit_bar.map(|bar| {
                let inset = div().flex_none().w_full().px(u(PANEL_INSET)).pt(u(4.0));
                inset.child(bar)
            }))
            .child(screen)
            .when(tracks.is_none(), |this| this.pb(u(PANEL_INSET)))
            .when_some(tracks, |this, tracks| this.child(line(cx)).child(tracks))
    }
}
