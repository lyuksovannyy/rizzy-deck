//! Scenes, sources and recordings.
//!
//! [`RecorderPage`] holds what the recorder service last said and passes on what the user does. It
//! is split by what is on the screen: the canvas ([`stage`]), the list of sources, the inspector,
//! the sound, the output and the recordings. Recording itself needs none of it: the commands and
//! their shortcuts belong to the service.

mod add;
mod audio;
mod avatars;
mod geometry;
pub(crate) mod heard_twice;
mod inspector;
mod library;
mod meters;
mod moving;
mod output;
mod picture;
pub mod player;
mod recordings;
mod sound;
mod sources;
mod split;
mod stage;
mod studio;
mod text;
mod thumbs;
mod undo;
mod widgets;

pub(crate) use text::avatar_hash;

use self::add::Adder;
use self::audio::AudioPanel;
use self::avatars::Avatars;
use self::inspector::Inspector;
use self::output::OutputPanel;
use self::recordings::Recordings;
use self::split::Split;
use self::stage::{Message, Stage, StageEvent};
use self::studio::Section;
use self::undo::Gone;
use self::widgets::{FocusRows, Titled as _};
use super::Page;
use crate::services::{
    CameraScene, Diagnostic, DialogHold, Media, MediaSource, Request, ServiceError, ServiceId,
    Services,
};
use crate::theme::{ActiveTokens as _, text as size, u};
use crate::ui::{EmptyState, PageScaffold, Removed, Unavailable};
use crate::{bridge, builtin_keys};
use deck_core::APP_NAME;
use deck_core::command::CommandId;
use deck_core::media::SourceId;
use deck_core::platform::Platform;
use deck_recorder::{
    IsoMedia, ItemId, Phase, RecorderEvent, RecorderHandle, RecorderSettings, RecorderState,
    RecordingSetup, Scene, SceneCollection, SceneId, SceneItem, SourceError, SourceSpec,
    SourceStatus, StartOptions,
};
use deck_sunbird::protocol::{Call, Participant};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// How often the page looks how the sources of the scene are doing.
const POLL: Duration = Duration::from_millis(500);

actions!(
    recorder,
    [
        /// Starts or stops the recording.
        ToggleRecording,
        /// Pauses the recording, or goes on.
        TogglePause,
        /// Sets a mark in the recording.
        SetMark,
        /// Copies the selected source.
        DuplicateItem,
        /// Brings back what was removed last.
        UndoRemoval,
    ]
);

/// What the page is about right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The scenes and everything they are recorded with.
    Studio,
    /// What was recorded.
    Recordings,
}

/// What the column at the left has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// The sources of the scene; in split mode what is recorded apart.
    Sources,
    /// What split mode can record, where there is no room for it beside the column. The same as
    /// [`Tab::Sources`] elsewhere.
    Choose,
    Audio,
    Output,
    /// The inspector, where there is no room for it below the canvas. The same as
    /// [`Tab::Sources`] elsewhere.
    Properties,
}

/// The page's view.
pub struct RecorderPage {
    services: Services,
    /// Why the recorder does not run, or its handle.
    recorder: Result<RecorderHandle, ServiceError>,
    scenes: SceneCollection,
    setup: RecordingSetup,
    settings: RecorderSettings,
    state: RecorderState,
    view: View,
    tab: Tab,
    stage: Entity<Stage>,
    selected: Option<ItemId>,
    /// The list of things to add is open in place of the list of sources.
    adding: bool,
    /// How the sources of the active scene are doing, as far as they are in use.
    statuses: HashMap<ItemId, SourceStatus>,
    /// New items whose box takes the shape of the picture once that is known.
    unshaped: HashSet<ItemId>,
    /// Choices the user has asked for, so that the dialog of the desktop is no surprise.
    asked: HashSet<SourceId>,
    /// Keeps other dialogs closed while the page is on the screen.
    hold: Option<DialogHold>,
    /// What is wrong with the recorder, the screens and the virtual camera.
    problems: Vec<Diagnostic>,
    /// The global shortcuts of the recorder's commands, as the user reads them.
    shortcuts: HashMap<&'static str, String>,
    undo: Option<Removed<Gone>>,
    renaming: Option<SceneId>,
    scene_name: Entity<InputState>,
    listed: Vec<MediaSource>,
    people: Vec<Participant>,
    call: Option<Call>,
    avatars: Avatars,
    inspector: Inspector,
    audio: AudioPanel,
    output: OutputPanel,
    recordings: Recordings,
    split: Split,
    is_shown: bool,
    focus: FocusHandle,
    /// Gets the keyboard as soon as the page is drawn.
    next_focus: Option<FocusHandle>,
    scenes_focus: FocusHandle,
    items_focus: FocusHandle,
    adder: Adder,
    /// The selected row, the active scene or the entry to add has to come into view.
    reveal_item: bool,
    reveal_scene: bool,
    /// The list of sources had the keyboard when it was drawn last.
    had_keys: bool,
    side_rows: FocusRows,
    inspector_rows: FocusRows,
    scenes_scroll: ScrollHandle,
    side_scroll: ScrollHandle,
    inspector_scroll: ScrollHandle,
    main_scroll: ScrollHandle,
    /// Whether scenes are out of sight at the left and at the right.
    scenes_hidden: Rc<Cell<(bool, bool)>>,
    /// The height below the toolbar in design pixels, as it was drawn last.
    room: Rc<Cell<f32>>,
    /// The window is so low that everything is in one column that scrolls.
    is_one_scroll: bool,
    /// The parts that are not drawn again for every picture of the preview.
    sections: [Entity<Section>; 5],
    /// Follows the recorder's events. Replaced when it starts again.
    _events: Option<Task<()>>,
    /// Runs while the page is on the screen.
    _poll: Option<Task<()>>,
}

impl Page for RecorderPage {
    const ID: &'static str = "recorder";
    const TITLE: &'static str = "Recorder";
    const ICON: &'static str = "video";

    fn install(cx: &mut App) {
        cx.bind_keys([
            builtin_keys::TOGGLE_RECORDING.bind(ToggleRecording, Some("Recorder"), cx),
            builtin_keys::TOGGLE_PAUSE.bind(TogglePause, Some("Recorder"), cx),
            builtin_keys::SET_MARK.bind(SetMark, Some("Recorder"), cx),
            builtin_keys::DUPLICATE_SOURCE.bind(DuplicateItem, Some("Recorder"), cx),
            builtin_keys::UNDO_REMOVAL.bind(UndoRemoval, Some("Recorder"), cx),
        ]);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let stage = cx.new(Stage::new);
        cx.subscribe(&stage, |this, _, event, cx| this.on_stage(event, cx))
            .detach();
        let scene_name = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe(&scene_name, |this, field, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.next_focus = Some(this.scenes_focus.clone());
                }
                let name = field.read(cx).value().trim().to_owned();
                this.finish_renaming(Some(name), cx);
            }
        })
        .detach();

        // What has the keyboard may go away by itself, as the row of somebody who leaves the call.
        cx.on_focus_lost(window, |_, window, cx| {
            let lost = window.focused(cx);
            // Whoever gets it as planned gets it before this.
            cx.defer_in(window, move |this, window, cx| {
                if this.is_shown && this.next_focus.is_none() && window.focused(cx) == lost {
                    this.fallback_focus().focus(window, cx);
                }
            });
        })
        .detach();

        bridge::deliver(services.changes(), cx, |this: &mut Self, changed, cx| {
            if changed.contains(&ServiceId::Recorder) {
                this.connect(cx);
            }
            // The screens and cameras are listed when their service starts, and a message says so.
            if changed.contains(&ServiceId::Capture) || changed.contains(&ServiceId::Audio) {
                this.list_sources(cx);
            }
            if changed.contains(&ServiceId::VirtualCamera) {
                this.look_for_cameras(cx);
            }
            if changed.contains(&ServiceId::Discord) {
                this.follow_call(cx);
            }
            cx.notify();
        })
        .detach();
        bridge::deliver(
            services.settings.subscribe(),
            cx,
            |this: &mut Self, _, cx| this.follow_settings(cx),
        )
        .detach();
        bridge::deliver(services.media.subscribe(), cx, |this: &mut Self, _, cx| {
            this.list_sources(cx);
        })
        .detach();
        bridge::deliver(services.audio.subscribe(), cx, |this: &mut Self, _, cx| {
            this.list_sources(cx);
        })
        .detach();
        // Which applications play something.
        bridge::deliver(
            services.routing.subscribe_graph(),
            cx,
            |this: &mut Self, _, cx| {
                if this.is_split() {
                    this.list_sources(cx);
                }
            },
        )
        .detach();
        bridge::deliver(
            services.media.discord().subscribe(),
            cx,
            |this: &mut Self, _, cx| this.follow_call(cx),
        )
        .detach();
        bridge::deliver(services.camera.subscribe(), cx, |this: &mut Self, _, cx| {
            this.ask_if_used(cx);
            cx.notify();
        })
        .detach();
        bridge::deliver(
            services.diagnostics.subscribe(),
            cx,
            |this: &mut Self, _, cx| this.follow_problems(cx),
        )
        .detach();
        bridge::deliver(
            services.shortcuts.subscribe(),
            cx,
            |this: &mut Self, _, cx| this.follow_shortcuts(cx),
        )
        .detach();
        let (avatars, arrivals) = Avatars::new(!cfg!(any(test, feature = "test-support")));
        bridge::deliver(arrivals, cx, |this: &mut Self, loaded, cx| {
            for picture in loaded {
                this.avatars.add(picture);
            }
            cx.notify();
        })
        .detach();

        let mut this = Self {
            recorder: services.recorder.handle(),
            settings: services.settings.get(),
            scenes: SceneCollection::default(),
            setup: RecordingSetup::default(),
            state: RecorderState::default(),
            view: View::Studio,
            tab: Tab::Sources,
            stage,
            selected: None,
            adding: false,
            statuses: HashMap::new(),
            unshaped: HashSet::new(),
            asked: HashSet::new(),
            hold: None,
            problems: Vec::new(),
            shortcuts: HashMap::new(),
            undo: None,
            renaming: None,
            scene_name,
            listed: Vec::new(),
            people: Vec::new(),
            call: None,
            avatars,
            inspector: Inspector::new(window, cx),
            audio: AudioPanel::default(),
            output: OutputPanel::new(window, cx),
            recordings: Recordings::default(),
            split: Split::new(window, cx),
            is_shown: false,
            focus: cx.focus_handle(),
            next_focus: None,
            scenes_focus: widgets::list_focus(cx),
            items_focus: widgets::list_focus(cx),
            adder: Adder::new(cx),
            reveal_item: false,
            reveal_scene: true,
            had_keys: false,
            side_rows: FocusRows::default(),
            inspector_rows: FocusRows::default(),
            scenes_scroll: ScrollHandle::new(),
            side_scroll: ScrollHandle::new(),
            inspector_scroll: ScrollHandle::new(),
            main_scroll: ScrollHandle::new(),
            scenes_hidden: Rc::default(),
            room: Rc::default(),
            is_one_scroll: false,
            sections: [
                Self::render_scenes,
                Self::render_side,
                Self::render_inspector_section,
                Self::render_split_section,
                Self::render_recording_list,
            ]
            .map(|render: studio::RenderSection| {
                let page = cx.entity();
                cx.new(|cx| Section::new(&page, render, cx))
            }),
            _events: None,
            _poll: None,
            services,
        };
        this.connect(cx);
        if this.is_split() && !this.is_recording() {
            this.tab = Tab::Choose;
        }
        this.follow_problems(cx);
        this.follow_shortcuts(cx);
        this
    }

    fn shown(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_shown = visible;
        if visible {
            self.hold = Some(self.media().hold_dialogs());
            self.media().refresh();
            self.list_sources(cx);
            self.follow_call(cx);
            self.scenes_changed(cx);
            self._poll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(POLL).await;
                    if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                        break;
                    }
                }
            }));
        } else {
            self._poll = None;
            self.next_focus = None;
            self.let_go();
        }
        self.follow_view(cx);
        self.follow_player(window, cx);
        if !visible {
            // The preview has let go of its sources, so nothing opens now.
            self.hold = None;
            self.asked.clear();
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl RecorderPage {
    fn media(&self) -> &Media {
        &self.services.media
    }

    /// Takes over the recorder, which may start after the page was opened.
    fn connect(&mut self, cx: &mut Context<Self>) {
        self.recorder = self.services.recorder.handle();
        self._events = None;
        if let Ok(recorder) = &self.recorder {
            self._events = Some(bridge::deliver(
                recorder.subscribe(),
                cx,
                |this: &mut Self, events, cx| {
                    for event in events {
                        this.on_recorder(event, cx);
                    }
                    cx.notify();
                },
            ));
            self.state = recorder.state();
            self.setup = recorder.setup();
        }
        self.scenes_changed(cx);
        self.follow_view(cx);
    }

    fn on_recorder(&mut self, event: RecorderEvent, cx: &mut Context<Self>) {
        match event {
            RecorderEvent::State(state) => {
                let was_split = self.is_split();
                self.state = *state;
                if let Ok(recorder) = &self.recorder {
                    self.setup = recorder.setup();
                }
                self.ask_if_used(cx);
                if self.is_split() != was_split {
                    self.follow_view(cx);
                }
            }
            RecorderEvent::SceneChanged(_) => {
                self.reveal_scene = true;
                self.scenes_changed(cx);
            }
            RecorderEvent::SourceFailed { .. } | RecorderEvent::SourceEnded { .. } => self.poll(cx),
            RecorderEvent::Finished { .. } | RecorderEvent::ReplaySaved { .. } => {
                self.scan_recordings(cx);
            }
            RecorderEvent::Started { .. }
            | RecorderEvent::FormatDeferred { .. }
            | RecorderEvent::Marked { .. }
            | RecorderEvent::EncoderReplaced { .. }
            | RecorderEvent::RateMissed { .. }
            | RecorderEvent::HardwareFull { .. }
            | RecorderEvent::ReplayShortened { .. }
            | RecorderEvent::LowDiskSpace { .. }
            | RecorderEvent::Failed { .. } => {}
        }
    }

    fn follow_problems(&mut self, cx: &mut Context<Self>) {
        let lacked_ffmpeg = self.lacks_ffmpeg();
        let all = self.services.diagnostics.list().into_iter();
        self.problems = all
            .filter(|problem| {
                matches!(
                    problem.service,
                    ServiceId::Recorder | ServiceId::Capture | ServiceId::VirtualCamera
                )
            })
            .collect();
        if lacked_ffmpeg && !self.lacks_ffmpeg() {
            self.retry_playing(cx);
        }
        cx.notify();
    }

    fn follow_shortcuts(&mut self, cx: &mut Context<Self>) {
        let commands = [
            "recorder.toggle",
            "recorder.pause",
            "recorder.mark",
            "recorder.save_replay",
            "vcam.toggle",
        ];
        let known = commands.into_iter().filter_map(|command| {
            let shortcut = self.services.shortcuts.of(&CommandId::new(command))?;
            Some((command, shortcut.display_for(Platform::current())))
        });
        self.shortcuts = known.collect();
        cx.notify();
    }

    /// Whether recordings are impossible for want of ffmpeg.
    fn lacks_ffmpeg(&self) -> bool {
        let mut problems = self.problems.iter();
        problems.any(|problem| problem.service == ServiceId::Recorder && problem.key == "ffmpeg")
    }

    /// Gives this the keyboard with the next picture.
    fn focus_on(&mut self, focus: &FocusHandle, cx: &mut Context<Self>) {
        self.next_focus = Some(focus.clone());
        cx.notify();
    }

    /// Who gets the keyboard when what had it is gone.
    fn fallback_focus(&self) -> FocusHandle {
        let is_open = self.view == View::Studio;
        if is_open && self.tab == Tab::Output && self.output.is_choosing() {
            self.output.files_focus()
        } else {
            self.focus.clone()
        }
    }

    fn follow_settings(&mut self, cx: &mut Context<Self>) {
        let settings: RecorderSettings = self.services.settings.get();
        let moved = settings.output_dir != self.settings.output_dir;
        let codec = settings.codec != self.settings.codec;
        if settings.ffmpeg_path != self.settings.ffmpeg_path {
            // Asked again when the page is shown: the recorder may not know of the new one yet.
            self.forget_ffmpeg();
        }
        self.settings = settings;
        if moved {
            self.scan_recordings(cx);
        }
        if codec {
            self.look_for_encoders(cx);
        }
        cx.notify();
    }

    /// Changes the settings of the recorder, which hears of it from the store.
    fn change_settings(
        &mut self,
        change: impl FnOnce(&mut RecorderSettings),
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.services.settings.update(change) {
            self.services
                .notify
                .error("The setting was not saved", error);
        }
        self.follow_settings(cx);
    }

    fn list_sources(&mut self, cx: &mut Context<Self>) {
        self.listed = self.media().sources();
        self.follow_split(cx);
        cx.notify();
    }

    fn follow_call(&mut self, cx: &mut Context<Self>) {
        let discord = self.media().discord().clone();
        self.call = discord.call();
        self.people = if self.call.is_some() {
            discord.participants()
        } else {
            Vec::new()
        };
        self.list_sources(cx);
    }

    /// Starts and ends what only matters for what is on the screen.
    fn follow_view(&mut self, cx: &mut Context<Self>) {
        self.follow_meters(cx);
        self.follow_split(cx);
        self.sync_stage(cx);
        self.follow_previews(cx);
        if self.is_shown && self.view == View::Recordings {
            self.scan_recordings(cx);
        }
        if self.is_shown && self.view == View::Studio {
            // Also for the names of the files in split mode.
            self.look_for_sounds(cx);
        }
        if self.is_shown && self.view == View::Studio && self.tab == Tab::Output {
            self.look_for_encoders(cx);
            self.look_for_cameras(cx);
        }
        cx.notify();
    }

    /// Shows the scenes or the recordings.
    pub fn show(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        self.follow_view(cx);
    }

    /// Opens a panel beside the canvas.
    pub fn open_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.view = View::Studio;
        self.tab = tab;
        self.adding = false;
        self.audio.adding = false;
        self.output.is_choosing = false;
        self.side_scroll.set_offset(point(px(0.0), px(0.0)));
        self.follow_view(cx);
    }

    /// The scene that is on.
    pub fn scene(&self) -> Option<&Scene> {
        self.scenes.active_scene()
    }

    /// The scene that the virtual camera shows, or would show if it was on.
    fn camera_scene(&self) -> Option<&Scene> {
        match self.services.camera.scene() {
            CameraScene::Own(id) => self.scenes.scene(&id),
            CameraScene::Active | CameraScene::Missing(_) => self.scene(),
        }
    }

    /// The canvas.
    pub fn stage(&self) -> &Entity<Stage> {
        &self.stage
    }

    /// The selected item of the scene.
    pub fn selected_item(&self) -> Option<&SceneItem> {
        let id = self.selected.as_ref()?;
        self.scene()?.items.iter().find(|item| item.id == *id)
    }

    fn scenes_changed(&mut self, cx: &mut Context<Self>) {
        if let Ok(recorder) = &self.recorder {
            self.scenes = recorder.scenes();
        }
        if self.selected_item().is_none() {
            self.selected = None;
        }
        self.ask_if_used(cx);
        self.sync_stage(cx);
        self.poll(cx);
        cx.notify();
    }

    /// The items that would open a dialog of the desktop nobody asked for.
    fn unchosen_items(&self) -> Vec<&SceneItem> {
        let items = self.scene().into_iter().flat_map(|scene| &scene.items);
        items.filter(|item| self.is_unchosen(item)).collect()
    }

    /// Whether the user has yet to pick a screen or window for this item.
    fn is_unchosen(&self, item: &SceneItem) -> bool {
        let (SourceSpec::Display { id } | SourceSpec::Window { id, .. }) = &item.source else {
            return false;
        };
        let status = self.statuses.get(&item.id);
        if self.media().remembers_choice(id) || status.is_some_and(|status| status.live) {
            return false;
        }
        // The dialog was closed without an answer.
        let is_refused = status
            .and_then(|status| status.error.as_ref())
            .is_some_and(|error| {
                matches!(error, SourceError::Denied(_)) && !Media::is_not_chosen(error)
            });
        is_refused || !self.asked.contains(id)
    }

    /// Whether the scene waits for the user to pick a screen or window.
    pub fn needs_choice(&self) -> bool {
        self.unchosen_items().iter().any(|item| item.visible)
    }

    /// Lets the desktop ask what a source shows.
    fn ask_for(&mut self, source: &SourceSpec) {
        if let SourceSpec::Display { id } | SourceSpec::Window { id, .. } = source {
            self.asked.insert(id.clone());
            if let Some(hold) = &self.hold {
                hold.allow(id.clone());
            }
            if let Ok(recorder) = &self.recorder {
                recorder.retry_source(source);
            }
        }
    }

    /// Asks for one item, which the user has pressed the button of.
    fn choose(&mut self, item: &ItemId, cx: &mut Context<Self>) {
        let scenes = self.scene().into_iter().chain(self.camera_scene());
        let mut items = scenes.flat_map(|scene| &scene.items);
        if let Some(source) = items.find(|other| other.id == *item) {
            let source = source.source.clone();
            self.ask_for(&source);
        }
        self.statuses.remove(item);
        self.sync_stage(cx);
        cx.notify();
    }

    /// Asks for everything that is recorded or shown to others and has nothing chosen, once.
    fn ask_if_used(&mut self, cx: &mut Context<Self>) {
        let is_used = self.is_recording() || self.state.replay.active;
        if self.hold.is_some() && (is_used || self.services.camera.is_on()) {
            self.ask_for_all(cx);
        }
    }

    fn ask_for_all(&mut self, cx: &mut Context<Self>) {
        let is_open = |id: &SourceId| {
            // What the user stopped sharing comes back only when they press the button.
            self.asked.contains(id)
                || self.media().remembers_choice(id)
                || self.media().is_withdrawn(id)
        };
        let is_split = self.is_split();
        // The virtual camera shows a scene in either mode, and it can be another one.
        let on = self.scene().filter(|_| !is_split);
        let camera = self.camera_scene().filter(|_| self.services.camera.is_on());
        let shown = on.into_iter().chain(camera).flat_map(|scene| &scene.items);
        let shown = shown.filter(|item| item.visible).map(|item| &item.source);
        let has_files = is_split || self.settings.record_sources || self.settings.replay_sources;
        let apart = match is_split {
            true => self.setup.split.recorded().collect::<Vec<_>>(),
            false => self.setup.sources.iter().collect(),
        };
        let apart = apart.into_iter().filter(|_| has_files);
        let apart = apart.filter_map(|source| match &source.media {
            IsoMedia::Video { source, .. } => Some(source),
            IsoMedia::Audio { .. } => None,
        });
        let wanted: Vec<SourceSpec> = shown
            .chain(apart)
            .filter(|source| match source {
                SourceSpec::Display { id } | SourceSpec::Window { id, .. } => !is_open(id),
                _ => false,
            })
            .cloned()
            .collect();
        for source in &wanted {
            self.ask_for(source);
        }
        if !wanted.is_empty() {
            self.sync_stage(cx);
            cx.notify();
        }
    }

    fn stage_message(&self) -> Option<Message> {
        let scene = self.scene()?;
        if scene.items.is_empty() {
            return Some(Message {
                icon: "layers",
                title: "This scene is empty".into(),
                text: "Add a screen, a window, a camera or a picture.".into(),
                action: (!self.adding || self.tab != Tab::Sources).then(|| "Add source".into()),
            });
        }
        let mut visible = scene.items.iter().filter(|item| item.visible);
        let Some(first) = visible.next() else {
            return Some(Message {
                icon: "eye-off",
                title: "Everything in this scene is hidden".into(),
                text: SharedString::default(),
                action: None,
            });
        };
        // With others beside it, it is asked for in its own place.
        (visible.next().is_none() && self.is_unchosen(first)).then(|| {
            let what = text::pick(&first.source);
            Message {
                icon: text::source_icon(&first.source),
                title: format!(
                    "\u{201c}{}\u{201d} shows nothing yet",
                    text::item_name(first)
                )
                .into(),
                text: format!(
                    "Your desktop asks which {} it may show, and remembers the answer.",
                    what.0
                )
                .into(),
                action: Some(what.1.into()),
            }
        })
    }

    fn sync_stage(&mut self, cx: &mut Context<Self>) {
        let wanted = self.is_shown && self.view == View::Studio && !self.is_split();
        let recorder = self.recorder.as_ref().ok().filter(|_| wanted).cloned();
        let message = self.stage_message();
        let unchosen: Vec<ItemId> = if message.is_some() {
            Vec::new()
        } else {
            let items = self.unchosen_items().into_iter();
            items.map(|item| item.id.clone()).collect()
        };
        let scene = self.scene().cloned();
        let selected = self.selected.clone();
        let source_size = (selected.as_ref())
            .and_then(|id| self.statuses.get(id))
            .and_then(|status| status.size);
        self.stage.update(cx, |stage, cx| {
            stage.set_scene(scene, selected);
            stage.set_source_size(source_size);
            stage.set_message(message);
            stage.set_unchosen(unchosen);
            if stage.has_preview() != recorder.is_some() || recorder.is_none() {
                stage.set_recorder(recorder, cx);
            }
            cx.notify();
        });
    }

    fn on_stage(&mut self, event: &StageEvent, cx: &mut Context<Self>) {
        match event {
            StageEvent::Select(item) => self.select(item.clone(), cx),
            StageEvent::Edit(item) => {
                let new = item.clone();
                self.edit_item(&item.id, move |item| *item = *new, cx);
            }
            StageEvent::Remove(item) => {
                self.remove_item(item, cx);
            }
            StageEvent::Choose(item) => self.choose(item, cx),
            StageEvent::Act => {
                let mut items = self.unchosen_items().into_iter();
                let unchosen = items.find(|item| item.visible).map(|item| item.id.clone());
                match unchosen {
                    Some(item) => self.choose(&item, cx),
                    None => self.open_add_source(cx),
                }
            }
        }
    }

    /// Looks how the sources are doing.
    fn poll(&mut self, cx: &mut Context<Self>) {
        let Ok(recorder) = &self.recorder else {
            return;
        };
        let Some(scene) = self.scenes.active_scene() else {
            return;
        };
        let camera = self.camera_scene().filter(|other| other.id != scene.id);
        let scenes = std::iter::once(scene).chain(camera);
        let statuses: HashMap<ItemId, SourceStatus> = scenes
            .flat_map(|scene| &scene.items)
            .filter_map(|item| Some((item.id.clone(), recorder.source_status(&item.source)?)))
            .collect();
        if statuses == self.statuses {
            return;
        }
        self.statuses = statuses;
        let shaped: Vec<(ItemId, (u32, u32))> = self
            .unshaped
            .iter()
            .filter_map(|id| Some((id.clone(), self.statuses.get(id)?.size?)))
            .collect();
        for (id, size) in shaped {
            self.unshaped.remove(&id);
            self.edit_item(&id, |item| geometry::shape(item, size), cx);
        }
        self.sync_stage(cx);
        cx.notify();
    }

    /// Selects an item of the scene.
    pub fn select(&mut self, item: Option<ItemId>, cx: &mut Context<Self>) {
        self.selected = item;
        // The canvas scrolls with the list there, and would leave from under the pointer.
        self.reveal_item = !self.is_one_scroll;
        self.sync_stage(cx);
        cx.notify();
    }

    /// Changes and saves the scenes.
    fn edit_scenes(&mut self, change: impl FnOnce(&mut SceneCollection), cx: &mut Context<Self>) {
        let Ok(recorder) = &self.recorder else {
            return;
        };
        let mut scenes = recorder.scenes();
        change(&mut scenes);
        if let Err(error) = recorder.set_scenes(scenes) {
            self.services
                .notify
                .error("The scene was not changed", error);
        }
        self.scenes_changed(cx);
    }

    fn edit_scene(&mut self, change: impl FnOnce(&mut Scene), cx: &mut Context<Self>) {
        self.edit_scenes(
            |scenes| {
                let active = scenes.active.clone();
                if let Some(scene) = scenes.scenes.iter_mut().find(|scene| scene.id == active) {
                    change(scene);
                }
            },
            cx,
        );
    }

    fn edit_item(
        &mut self,
        id: &ItemId,
        change: impl FnOnce(&mut SceneItem),
        cx: &mut Context<Self>,
    ) {
        self.edit_scene(
            |scene| {
                if let Some(item) = scene.items.iter_mut().find(|item| item.id == *id) {
                    change(item);
                }
            },
            cx,
        );
    }

    fn edit_selected(&mut self, change: impl FnOnce(&mut SceneItem), cx: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.edit_item(&id, change, cx);
        }
    }

    fn edit_setup(&mut self, change: impl FnOnce(&mut RecordingSetup), cx: &mut Context<Self>) {
        if let Ok(recorder) = &self.recorder {
            let mut setup = recorder.setup();
            change(&mut setup);
            if setup != self.setup {
                recorder.set_setup(setup.clone());
                self.setup = setup;
            }
        }
        self.follow_meters(cx);
        self.follow_split(cx);
        cx.notify();
    }

    /// Switches to a scene, with the fade of the settings.
    pub fn switch_scene(&mut self, id: &SceneId, cx: &mut Context<Self>) {
        if self.scenes.active == *id {
            return;
        }
        if let Ok(recorder) = &self.recorder
            && let Err(error) = recorder.switch_scene(id.as_str(), None)
        {
            self.services
                .notify
                .error("The scene was not switched", error);
        }
        self.scenes_changed(cx);
    }

    fn step_scene(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.scenes.scenes.len() as isize;
        let mut ids = self.scenes.scenes.iter().map(|scene| &scene.id);
        if let Some(at) = ids.position(|id| *id == self.scenes.active) {
            let next = (at as isize + by).rem_euclid(count) as usize;
            let id = self.scenes.scenes[next].id.clone();
            self.switch_scene(&id, cx);
        }
    }

    fn add_scene(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = self.scenes.scenes.iter().map(|scene| scene.name.as_str());
        let mut scene = Scene::new(text::free_name("Scene", names));
        if let Some(like) = self.scene() {
            scene.canvas = like.canvas;
            scene.fps = like.fps;
        }
        let id = scene.id.clone();
        self.edit_scenes(|scenes| scenes.scenes.push(scene), cx);
        self.switch_scene(&id, cx);
        self.reveal_scene = true;
        self.rename_scene(&id, window, cx);
    }

    fn duplicate_scene(&mut self, id: &SceneId, cx: &mut Context<Self>) {
        let copy = SceneId::unique();
        let new = copy.clone();
        self.edit_scenes(
            |scenes| {
                let Some(at) = scenes.scenes.iter().position(|scene| scene.id == *id) else {
                    return;
                };
                let mut scene = scenes.scenes[at].clone();
                scene.name = text::copy_name(&scene, &scenes.scenes);
                scene.id = new;
                for item in &mut scene.items {
                    item.id = ItemId::unique();
                }
                scenes.scenes.insert(at + 1, scene);
            },
            cx,
        );
        self.switch_scene(&copy, cx);
    }

    /// Puts a scene in front of another one, or at the end.
    fn move_scene(&mut self, id: &SceneId, to: usize, cx: &mut Context<Self>) {
        self.edit_scenes(
            |scenes| {
                if let Some(from) = scenes.scenes.iter().position(|scene| scene.id == *id) {
                    let scene = scenes.scenes.remove(from);
                    scenes.scenes.insert(to.min(scenes.scenes.len()), scene);
                }
            },
            cx,
        );
    }

    fn delete_scene(&mut self, id: &SceneId, cx: &mut Context<Self>) {
        if self.scenes.scenes.len() < 2 {
            return;
        }
        let was_active = self.scenes.active == *id;
        let mut gone = None;
        self.edit_scenes(
            |scenes| {
                let Some(at) = scenes.scenes.iter().position(|scene| scene.id == *id) else {
                    return;
                };
                let scene = Box::new(scenes.scenes.remove(at));
                if was_active {
                    let next = at.min(scenes.scenes.len() - 1);
                    scenes.active = scenes.scenes[next].id.clone();
                }
                gone = Some(Gone::Scene {
                    at,
                    scene,
                    was_active,
                });
            },
            cx,
        );
        if let Some(gone) = gone {
            self.reveal_scene = true;
            self.offer_undo(gone, cx);
            let focus = self.scenes_focus.clone();
            self.focus_on(&focus, cx);
        }
    }

    fn rename_scene(&mut self, id: &SceneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scene) = self.scenes.scene(id) else {
            return;
        };
        let name = scene.name.clone();
        self.renaming = Some(id.clone());
        self.scene_name.update(cx, |field, cx| {
            field.set_value(name, window, cx);
        });
        let field = self.scene_name.clone();
        // A menu that is closing gives the keyboard back first.
        window.defer(cx, move |window, cx| {
            field.update(cx, |field, cx| {
                field.focus(window, cx);
                field.select_all(window, cx);
            });
        });
        cx.notify();
    }

    fn finish_renaming(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = self.renaming.take() else {
            return;
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            self.edit_scenes(
                |scenes| {
                    if let Some(scene) = scenes.scenes.iter_mut().find(|scene| scene.id == id) {
                        scene.name = name;
                    }
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Starts or stops the recording.
    pub fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if let Ok(recorder) = &self.recorder {
            // A failure is told by the service.
            let recorder = recorder.clone();
            if recorder.is_recording() {
                drop(recorder.stop());
            } else {
                self.ask_for_all(cx);
                drop(recorder.start(StartOptions::default()));
            }
            self.state = recorder.state();
        }
        cx.notify();
    }

    fn is_recording(&self) -> bool {
        self.state.phase != Phase::Idle
    }

    /// Forgets what the user picked for a source that no scene and no separate file has any more.
    fn forget_choice(&mut self, source: &SourceSpec) {
        let (SourceSpec::Display { id } | SourceSpec::Window { id, .. }) = source else {
            return;
        };
        let mut items = self.scenes.scenes.iter().flat_map(|scene| &scene.items);
        let mut apart = (self.setup.sources.iter()).chain(&self.setup.split.sources);
        if !Media::is_picker(id)
            || items.any(|item| item.source == *source)
            || apart.any(|other| output::shows(other, source))
        {
            return;
        }
        self.asked.remove(id);
        if let Err(error) = self.media().forget_choice(id) {
            log::warn!("the choice for {id} is still known: {error}");
        }
    }

    /// Shows this state of the recorder until it reports another, for tests and pictures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pretend(&mut self, state: RecorderState, cx: &mut Context<Self>) {
        self.state = state;
        self.follow_view(cx);
    }

    /// Shows the page as it is while the desktop asks for this, for pictures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pretend_picking(&mut self, target: deck_capture::PickTarget, cx: &mut Context<Self>) {
        self.output.pretend_picking(target);
        cx.notify();
    }

    /// How often the scenes, the panel and the inspector were drawn, for tests.
    pub fn section_renders(&self, cx: &App) -> usize {
        let sections = self.sections.iter();
        sections.map(|section| section.read(cx).renders()).sum()
    }

    /// Why there is no studio.
    fn render_unavailable(&self, error: &ServiceError) -> AnyElement {
        let settings = || {
            Button::new("recorder-settings")
                .outline()
                .title("Open recorder settings")
                .on_click(|_, _, cx| {
                    let request = Request::OpenSetting(Some("recorder.ffmpeg_path".into()));
                    Services::global(cx).request(request);
                })
        };
        match error {
            ServiceError::Starting(_) => {
                EmptyState::new(Self::ICON, "The recorder is starting\u{2026}", "")
                    .into_any_element()
            }
            ServiceError::Unavailable { problem, fix, .. } => {
                let mut problems = self.problems.iter();
                let known = problems.find(|problem| problem.service == ServiceId::Recorder);
                let (problem, fix) =
                    known.map_or((problem, fix), |known| (&known.problem, &known.fix));
                Unavailable::new("The recorder did not start", problem.clone())
                    .fix(fix.clone())
                    .action(settings())
                    .into_any_element()
            }
            ServiceError::Off(_) => Unavailable::new(
                "The recorder is switched off",
                format!("This run of {APP_NAME} was started without it."),
            )
            .action(settings())
            .into_any_element(),
            ServiceError::Stopped(_) => Unavailable::new(
                "The recorder has stopped",
                "What was being recorded is saved.",
            )
            .into_any_element(),
        }
    }
}

impl Render for RecorderPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.tokens().text;
        let page = div()
            .key_context("Recorder")
            .track_focus(&self.focus)
            .size_full()
            .text_size(u(size::BODY))
            .text_color(color)
            .on_action(cx.listener(|this, _: &ToggleRecording, _, cx| this.toggle_recording(cx)))
            .on_action(cx.listener(|this, _: &TogglePause, _, _| this.toggle_pause()))
            .on_action(cx.listener(|this, _: &UndoRemoval, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &SetMark, _, _| this.mark()))
            .on_action(cx.listener(|this, _: &DuplicateItem, _, cx| {
                // Among the recordings nobody sees what would be copied.
                if this.view == View::Studio {
                    this.duplicate_item(cx);
                }
            }));
        self.follow_player(window, cx);
        if let Some(focus) = self.next_focus.take() {
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        let content = match (&self.recorder, self.view) {
            (_, View::Recordings) => self.render_recordings(window, cx),
            (Ok(_), View::Studio) => self.render_studio(window, cx),
            (Err(error), View::Studio) => self.render_unavailable(error),
        };
        let mut scaffold = PageScaffold::new(Self::TITLE);
        if self.recorder.is_ok() {
            for control in self.render_controls(window, cx) {
                scaffold = scaffold.action(control);
            }
        }
        // Beside the column they are above the main area alone, so that the column never moves; and in the
        // studio of a small window they are a part of what scrolls.
        let has_banners = !studio::is_stacked(window)
            || (self.view == View::Studio && studio::scrolls_whole(window));
        let content = match has_banners {
            true => content,
            false => self.below_banners(content, cx),
        };
        let content = div()
            .size_full()
            .relative()
            .child(content)
            .children(self.render_undo(cx));
        page.child(
            scaffold
                .views(self.render_views(cx))
                .toolbar(self.render_toolbar(window, cx))
                .content(content),
        )
    }
}
