//! The player of a recording: its videos on a stage, in a layout the user picks, with what controls them and
//! the list of its videos and sounds.
//!
//! [`RecordingPlayer`] is an entity of its own beside the page. It consists of [`Part`]s, so that for a new
//! picture or time neither the list of tracks nor that of the recordings is drawn again.
//!
//! - `stage` has the videos, and moves them in the custom layout.
//! - `transport` has the time, the volume and the layout.
//! - `tracks` lists the videos and sounds.
//! - `actions` has what can be done with one of them.
//! - [`keys`] has all keys.
//!
//! How a recording is watched is kept beside it, in its [`TakeView`]. The volume, and the layout for
//! recordings without one of their own, are in the [`PlaybackSettings`].

mod actions;
pub mod keys;
mod stage;
mod tracks;
mod transport;

use self::keys::Press;
use self::stage::Arranging;
use super::library::Session;
use super::picture::to_picture;
use super::text::count;
use super::widgets::{PANEL_INSET, Tone, line, slim_note};
use crate::bridge;
use crate::services::{Diagnostic, Loaded, PlaybackError, PlaybackSettings, ServiceId, Services};
use crate::theme::{ActiveTokens as _, radius, u};
use deck_core::flume;
use deck_recorder::takes::{
    Halt, LayoutMode, MAX_SOUNDS, Media, OpenedTake, PlayView, Player, PlayerEvent, PlayerState,
    ProblemWith, Seek, Shown, StageSize, Take, TakeStore, TakeView, ranks,
};
use deck_recorder::{CanvasSize, RecorderError};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// How long after a change it is saved, as a slider changes something with every pixel.
const SAVE_AFTER: Duration = Duration::from_millis(500);
/// How long the last changes may take to be written.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
/// How long opening a recording may take before the stage says that it goes on.
const PATIENCE: Duration = Duration::from_millis(300);

/// What the player leaves to the page.
pub enum PlayerRequest {
    /// Open this file, or folder, with another program.
    Open(PathBuf),
}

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
                super::text::sentence(&error.to_string()),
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

/// The newest picture of each video that the page has not taken yet. Older ones are never kept, however
/// long the main thread is busy.
type Fresh = Arc<Mutex<BTreeMap<usize, Arc<RenderImage>>>>;

/// A player that is open, and what it tells.
struct Open {
    player: Player,
    _pictures: Task<()>,
    _events: Task<()>,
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

/// Plays one recording.
pub struct RecordingPlayer {
    services: Services,
    session: Session,
    status: Status,
    /// What is in the recording. It is there before the files can be played, and also if they cannot.
    take: Option<Arc<Take>>,
    media: Option<Arc<dyn Media>>,
    /// The videos and sounds that cannot be read, and why.
    unreadable: HashMap<String, String>,
    store: Option<TakeStore>,
    /// Why what is changed here is not kept.
    not_kept: Vec<String>,
    view: TakeView,
    settings: PlaybackSettings,
    /// What has to be saved: the view of the recording, and the settings.
    unsaved: (bool, bool),
    open: Option<Open>,
    state: PlayerState,
    pictures: BTreeMap<usize, Arc<RenderImage>>,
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
    _quit: Subscription,
}

impl EventEmitter<PlayerRequest> for RecordingPlayer {}

impl RecordingPlayer {
    /// Opens a recording, paused at its first picture.
    pub fn new(services: Services, session: Session, cx: &mut Context<Self>) -> Self {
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
                this.unsaved.1 = true;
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
        let mut this = Self {
            session,
            status: Status::Opening { is_slow: false },
            take: None,
            media: None,
            unreadable: HashMap::new(),
            store: None,
            not_kept: Vec::new(),
            view: TakeView::default(),
            settings,
            unsaved: (false, false),
            open: None,
            state: PlayerState::default(),
            pictures: BTreeMap::new(),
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
            is_shown: true,
            is_recording: false,
            focus: cx.focus_handle(),
            stage: Part::new(Self::render_stage, cx),
            transport: Part::new(Self::render_transport, cx),
            tracks: Part::new(Self::render_tracks, cx),
            loading: None,
            refused,
            _refused,
            _save: None,
            _quit,
            services,
        };
        this.load(cx);
        this
    }

    /// The recording this plays.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Whether the user has done something with it, and did not only look at it.
    pub fn is_used(&self) -> bool {
        self.is_used
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.status = Status::Opening { is_slow: false };
        let playback = self.services.playback.clone();
        let session = self.session.clone();
        let halt = Halt::default();
        let (reading, ended) = flume::bounded::<()>(1);
        let stop = halt.clone();
        let task = cx.spawn(async move |this, cx| {
            // What is in it is known at once, also where it cannot be played.
            let (folder, manifest) = (session.folder.clone(), session.manifest.clone());
            let is_foreign = session.is_foreign;
            let (before, looking) = (playback.clone(), reading.clone());
            let looked = cx.background_spawn(async move {
                let _looking = looking;
                // It may have been watched a moment ago.
                before.finish_views(Some(&folder), QUIT_LIMIT);
                let opened = TakeStore::open(&folder, is_foreign);
                (opened, Take::load(&folder, &manifest).ok())
            });
            let (opened, take) = looked.await;
            // It fails when the player is gone, and so do the others.
            let _ = this.update(cx, |this, cx| {
                this.take_over(opened);
                this.take = take.map(Arc::new);
                cx.notify();
            });
            let loading = cx.background_spawn(async move {
                let _reading = reading;
                playback.load(&session.folder, &session.manifest, &stop)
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
        let lost = "How a recording is watched is back to the defaults";
        for file in &opened.set_aside {
            let problem = Diagnostic::set_aside(ServiceId::Recorder, file, lost);
            self.services.diagnostics.report(problem);
        }
        self.not_kept = opened.problems;
        // Something was changed before this was read.
        if !self.unsaved.0 {
            self.view = opened.view;
        }
        self.store = Some(opened.store);
    }

    fn loaded(&mut self, loaded: Result<Loaded, PlaybackError>, cx: &mut Context<Self>) {
        match loaded {
            Ok(Loaded {
                media,
                take,
                unreadable,
            }) => {
                let unreadable = unreadable.into_iter();
                self.unreadable = unreadable
                    .map(|(id, error)| (id, super::text::sentence(&error.to_string())))
                    .collect();
                self.take = Some(Arc::new(take));
                self.media = Some(media);
                self.status = Status::Ready;
                self.open_player(cx);
            }
            Err(error) => {
                log::info!("{} is not played: {error}", self.session.folder.display());
                self.plays_soon = false;
                self.status = Status::Failed(Trouble::of(&error));
            }
        }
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
            move |shown: Shown| {
                let new = shown.pictures.iter();
                let new = new.filter_map(|(tile, frame)| Some((*tile, to_picture(frame)?)));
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
                cx.notify();
                return;
            }
        };
        let events = player.events();
        self.state = player.state();
        if !self.position.is_zero() {
            // It goes on where it was when the page was left.
            player.seek(self.position, Seek::Exact);
        }
        self.told = None;
        self.open = Some(Open {
            player,
            _pictures: bridge::deliver(woken, cx, move |this: &mut Self, _, cx| {
                let mut fresh = fresh.lock().unwrap_or_else(PoisonError::into_inner);
                this.pictures.append(&mut fresh);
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
            PlayerEvent::Position(position) => {
                if !self.is_seeking {
                    self.position = position;
                    self.transport.update(cx, |_, cx| cx.notify());
                }
            }
            PlayerEvent::State(state) => {
                if !self.is_seeking {
                    self.position = state.position;
                }
                self.state = state;
                if !self.state.problems.is_empty() {
                    // There may be no picture to wait for.
                    self.play_if_asked(cx);
                }
                cx.notify();
            }
            PlayerEvent::KeyPictures(_) => {}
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
            self.plays_soon = false;
            self.open = None;
            self.pictures.clear();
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
        self.unsaved.0 = false;
        self.store = None;
        self.pictures.clear();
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

    pub fn set_standing(&mut self, standing: Standing, cx: &mut Context<Self>) {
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

    fn skip_to_mark(&mut self, way: i32, cx: &mut Context<Self>) {
        /// One that was passed so shortly ago is skipped, so that going back twice goes back two.
        const JUST_PASSED: Duration = Duration::from_millis(1500);
        let marks = self.marks();
        let mut times = marks.iter().map(|(at, _)| *at);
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

    /// The video with this rank among those that are on, for the number keys.
    fn ranked(&self, rank: usize) -> Option<usize> {
        let take = self.take.as_ref()?;
        let videos = self.videos();
        let sizes = videos.iter().map(|tile| take.tiles[*tile].size());
        let sizes: Vec<_> = sizes.map(|size| size.unwrap_or((1280, 720))).collect();
        ranks(&sizes).get(rank).map(|input| videos[*input])
    }

    /// Shows one video alone, or all again if it already is.
    pub fn show_alone(&mut self, tile: Option<usize>, cx: &mut Context<Self>) {
        self.is_used = true;
        self.solo = tile.filter(|_| tile != self.solo);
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
            self.unsaved.1 = true;
        }
        self.unsaved.0 = true;
        self.changed(cx);
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.settings.is_muted = !self.settings.is_muted;
        self.unsaved.1 = true;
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
        let Some(press) = keys::pressed(&event.keystroke, self.arranging.is_some()) else {
            return;
        };
        // On a button Space presses that button, and nothing else.
        if press == Press::Play && !self.focus.is_focused(window) {
            return;
        }
        if self.press(press, event.is_held, window, cx) {
            cx.stop_propagation();
        }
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
        match press {
            // Nothing would show that it is on, and the next recording would be silent.
            Press::Mute if !self.has_controls() => return false,
            // These go back and forth, so they do it once. The key is still ours.
            Press::Play | Press::Video(_) | Press::Mute | Press::FullScreen | Press::Back
                if is_held => {}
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
            Press::Start => self.seek(Duration::ZERO, Seek::Exact, cx),
            Press::End => self.seek(self.length(), Seek::Exact, cx),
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
        }
        true
    }

    fn step_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.arranging.is_some() {
            self.leave_arranging_by_one(cx);
        } else if self.full != FullScreen::Off {
            self.leave_full_screen(window);
        } else if self.solo.is_some() {
            self.show_alone(None, cx);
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
        let view = PlayView {
            tiles: self.rooms.clone(),
            tracks: self.view.tracks.clone(),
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
        let (view, settings) = std::mem::take(&mut self.unsaved);
        if let Some(store) = self.store.as_ref().filter(|_| view) {
            // The disk may be slow, so that is not done here.
            let refused = self.refused.clone();
            let playback = &self.services.playback;
            playback.keep_view(store.clone(), self.view.clone(), refused);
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
            notify.error("The layout and volumes were not saved", error);
        } else if self.store.take().is_some() {
            // It would be the same with every change, so it is said once, where it is seen.
            log::info!("{error}");
            let about = "Its folder cannot be written to. Your arrangement and volumes here are not \
                         kept.";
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
            Some(super::text::sentence(&found.message))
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
        let name = self.session.title(std::time::SystemTime::now());
        let notes = self.render_notes(cx);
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
            .key_context("RecordingPlayer")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::open_menu))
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
            .child(screen)
            .when(tracks.is_none(), |this| this.pb(u(PANEL_INSET)))
            .when_some(tracks, |this, tracks| this.child(line(cx)).child(tracks))
    }
}
