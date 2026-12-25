//! Scenes, sources and recordings.
//!
//! [`RecorderPage`] holds what the recorder service last said and passes on what the user does. It
//! is split by what is on the screen: the canvas ([`stage`]), the list of sources, the inspector,
//! the sound, the output and the recordings. Recording itself needs none of it: the commands and
//! their shortcuts belong to the service.

mod audio;
mod avatars;
mod geometry;
mod inspector;
mod library;
mod meters;
mod output;
mod recordings;
mod sources;
mod stage;
mod studio;
mod text;
mod widgets;

pub(crate) use text::avatar_hash;

use self::audio::AudioPanel;
use self::avatars::Avatars;
use self::inspector::Inspector;
use self::output::OutputPanel;
use self::recordings::Recordings;
use self::stage::{Message, Stage, StageEvent};
use super::Page;
use crate::bridge;
use crate::mod_key;
use crate::services::{Media, MediaSource, ServiceError, ServiceId, Services};
use crate::theme::{ActiveTokens as _, text as size, u};
use crate::ui::{EmptyState, PageScaffold};
use deck_core::media::SourceId;
use deck_recorder::{
    ItemId, Phase, RecorderEvent, RecorderHandle, RecorderSettings, RecorderState, RecordingSetup,
    Scene, SceneCollection, SceneId, SceneItem, SourceSpec, SourceStatus, StartOptions,
};
use deck_sunbird::protocol::{Call, Participant};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// How often the page looks how the sources of the scene are doing.
const POLL: Duration = Duration::from_millis(500);

actions!(
    recorder,
    [
        /// Starts or stops the recording.
        ToggleRecording,
        /// Sets a mark in the recording.
        SetMark,
        /// Copies the selected source.
        DuplicateItem,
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

/// The panel beside the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Sources,
    Audio,
    Output,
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
    renaming: Option<SceneId>,
    scene_name: Entity<InputState>,
    /// A size or frame rate that waits for the end of the recording.
    is_format_deferred: bool,
    listed: Vec<MediaSource>,
    people: Vec<Participant>,
    call: Option<Call>,
    avatars: Avatars,
    inspector: Inspector,
    audio: AudioPanel,
    output: OutputPanel,
    recordings: Recordings,
    is_shown: bool,
    focus: FocusHandle,
    side_scroll: ScrollHandle,
    main_scroll: ScrollHandle,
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
            KeyBinding::new(mod_key!("r"), ToggleRecording, Some("Recorder")),
            KeyBinding::new(mod_key!("b"), SetMark, Some("Recorder")),
            KeyBinding::new(mod_key!("d"), DuplicateItem, Some("Recorder")),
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
                let name = field.read(cx).value().trim().to_owned();
                this.finish_renaming(Some(name), cx);
            }
        })
        .detach();

        bridge::deliver(services.changes(), cx, |this: &mut Self, changed, cx| {
            if changed.contains(&ServiceId::Recorder) {
                this.connect(cx);
            }
            if changed.contains(&ServiceId::Capture) || changed.contains(&ServiceId::Audio) {
                this.media().refresh();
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
        bridge::deliver(
            services.media.discord().subscribe(),
            cx,
            |this: &mut Self, _, cx| this.follow_call(cx),
        )
        .detach();
        bridge::deliver(services.camera.subscribe(), cx, |_: &mut Self, _, cx| {
            cx.notify();
        })
        .detach();
        bridge::deliver(
            services.diagnostics.subscribe(),
            cx,
            |_: &mut Self, _, cx| cx.notify(),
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
            renaming: None,
            scene_name,
            is_format_deferred: false,
            listed: Vec::new(),
            people: Vec::new(),
            call: None,
            avatars,
            inspector: Inspector::new(window, cx),
            audio: AudioPanel::default(),
            output: OutputPanel::new(window, cx),
            recordings: Recordings::default(),
            is_shown: false,
            focus: cx.focus_handle(),
            side_scroll: ScrollHandle::new(),
            main_scroll: ScrollHandle::new(),
            _events: None,
            _poll: None,
            services,
        };
        this.connect(cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.is_shown = visible;
        if visible {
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
        }
        self.follow_view(cx);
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
            RecorderEvent::State(state) => self.state = *state,
            RecorderEvent::SceneChanged(_) => self.scenes_changed(cx),
            RecorderEvent::SourceFailed { .. } => self.poll(cx),
            RecorderEvent::FormatDeferred { .. } => self.is_format_deferred = true,
            RecorderEvent::Finished { .. } => {
                self.is_format_deferred = false;
                self.scan_recordings(cx);
            }
            RecorderEvent::ReplaySaved { .. } => self.scan_recordings(cx),
            RecorderEvent::Started { .. }
            | RecorderEvent::Marked { .. }
            | RecorderEvent::EncoderReplaced { .. }
            | RecorderEvent::LowDiskSpace { .. }
            | RecorderEvent::Failed { .. } => {}
        }
    }

    fn follow_settings(&mut self, cx: &mut Context<Self>) {
        let settings: RecorderSettings = self.services.settings.get();
        let moved = settings.output_dir != self.settings.output_dir;
        let codec = settings.codec != self.settings.codec;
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
        self.sync_stage(cx);
        if self.is_shown && self.view == View::Recordings {
            self.scan_recordings(cx);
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
        self.side_scroll.set_offset(point(px(0.0), px(0.0)));
        self.follow_view(cx);
    }

    /// The scene that is on.
    pub fn scene(&self) -> Option<&Scene> {
        self.scenes.active_scene()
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
        self.sync_stage(cx);
        self.poll(cx);
        cx.notify();
    }

    /// The items that would open a dialog of the desktop nobody asked for.
    fn unchosen(&self) -> Vec<SourceId> {
        let items = self.scene().into_iter().flat_map(|scene| &scene.items);
        items
            .filter(|item| item.visible)
            .filter_map(|item| match &item.source {
                SourceSpec::Display { id } | SourceSpec::Window { id, .. } => Some(id),
                _ => None,
            })
            .filter(|id| !self.asked.contains(id) && !self.media().remembers_choice(id))
            .cloned()
            .collect()
    }

    /// Whether the scene waits for the user to pick a screen or window.
    pub fn needs_choice(&self) -> bool {
        // A source that is open already, for a recording, has been picked.
        self.unchosen().iter().any(|id| {
            let mut items = self.scene().into_iter().flat_map(|scene| &scene.items);
            !items.any(|item| {
                matches!(&item.source, SourceSpec::Display { id: other } | SourceSpec::Window { id: other, .. } if other == id)
                    && self.statuses.get(&item.id).is_some_and(|status| status.live)
            })
        })
    }

    fn stage_message(&self) -> Option<Message> {
        if self.needs_choice() {
            return Some(Message {
                icon: "monitor",
                title: "Nothing chosen to capture yet".into(),
                text: "Your desktop asks which screen or window this scene may show. It \
                       remembers the answer."
                    .into(),
                action: Some("Choose\u{2026}".into()),
            });
        }
        let scene = self.scene()?;
        if scene.items.is_empty() {
            return Some(Message {
                icon: "layers",
                title: "This scene is empty".into(),
                text: "Add a screen, a window, a camera, or something else to show.".into(),
                action: (!self.adding || self.tab != Tab::Sources).then(|| "Add source".into()),
            });
        }
        if scene.items.iter().all(|item| !item.visible) {
            return Some(Message {
                icon: "eye-off",
                title: "Everything in this scene is hidden".into(),
                text: SharedString::default(),
                action: None,
            });
        }
        None
    }

    fn sync_stage(&mut self, cx: &mut Context<Self>) {
        let wanted = self.is_shown && self.view == View::Studio && !self.needs_choice();
        let recorder = self.recorder.as_ref().ok().filter(|_| wanted).cloned();
        let message = self.stage_message();
        let scene = self.scene().cloned();
        let selected = self.selected.clone();
        let source_size = (selected.as_ref())
            .and_then(|id| self.statuses.get(id))
            .and_then(|status| status.size);
        self.stage.update(cx, |stage, cx| {
            stage.set_scene(scene, selected);
            stage.set_source_size(source_size);
            stage.set_message(message);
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
            StageEvent::Remove(item) => self.remove_item(&item.clone(), cx),
            StageEvent::Act => {
                if self.needs_choice() {
                    let ids = self.unchosen();
                    self.asked.extend(ids);
                    self.sync_stage(cx);
                    self.retry_failed();
                } else {
                    self.open_tab(Tab::Sources, cx);
                    self.adding = true;
                    self.sync_stage(cx);
                }
                cx.notify();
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
        let statuses: HashMap<ItemId, SourceStatus> = scene
            .items
            .iter()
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

    /// Tries the sources that failed or were refused again.
    fn retry_failed(&self) {
        let (Ok(recorder), Some(scene)) = (&self.recorder, self.scene()) else {
            return;
        };
        for item in &scene.items {
            let status = self.statuses.get(&item.id);
            if status.is_some_and(|status| status.error.is_some()) {
                recorder.retry_source(&item.source);
            }
        }
    }

    /// Selects an item of the scene.
    pub fn select(&mut self, item: Option<ItemId>, cx: &mut Context<Self>) {
        self.selected = item;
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
        let mut gone = Vec::new();
        self.edit_scenes(
            |scenes| {
                let Some(at) = scenes.scenes.iter().position(|scene| scene.id == *id) else {
                    return;
                };
                gone = scenes.scenes.remove(at).items;
                if scenes.active == *id {
                    let next = at.min(scenes.scenes.len() - 1);
                    scenes.active = scenes.scenes[next].id.clone();
                }
            },
            cx,
        );
        for item in &gone {
            self.forget_choice(&item.source);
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
            if recorder.is_recording() {
                drop(recorder.stop());
            } else {
                drop(recorder.start(StartOptions::default()));
            }
            self.state = recorder.state();
        }
        cx.notify();
    }

    fn is_recording(&self) -> bool {
        self.state.phase != Phase::Idle
    }

    /// Forgets what the user picked for a source that no scene has any more.
    fn forget_choice(&mut self, source: &SourceSpec) {
        let (SourceSpec::Display { id } | SourceSpec::Window { id, .. }) = source else {
            return;
        };
        let mut items = self.scenes.scenes.iter().flat_map(|scene| &scene.items);
        if !Media::is_picker(id) || items.any(|item| item.source == *source) {
            return;
        }
        self.asked.remove(id);
        if let Err(error) = self.media().forget_choice(id) {
            log::warn!("the choice for {id} is still known: {error}");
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
            .on_action(cx.listener(|this, _: &SetMark, _, _| this.mark()))
            .on_action(cx.listener(|this, _: &DuplicateItem, _, cx| this.duplicate_item(cx)));
        if let Err(error) = &self.recorder {
            let content = match error {
                ServiceError::Starting(_) => {
                    EmptyState::new(Self::ICON, "The recorder is starting\u{2026}", "")
                }
                ServiceError::Unavailable { problem, fix, .. } => EmptyState::new(
                    "triangle-alert",
                    "The recorder is not available",
                    match fix {
                        Some(fix) => format!("{problem} {fix}"),
                        None => problem.clone(),
                    },
                ),
                ServiceError::Off(_) | ServiceError::Stopped(_) => EmptyState::new(
                    "video-off",
                    "The recorder is off",
                    "It does not run in this session. Restart rizzy-deck to use it.",
                ),
            };
            return page.child(PageScaffold::new(Self::TITLE).content(content));
        }
        let content = match self.view {
            View::Studio => self.render_studio(window, cx),
            View::Recordings => self.render_recordings(window, cx),
        };
        let mut scaffold = PageScaffold::new(Self::TITLE);
        for control in self.render_controls(window, cx) {
            scaffold = scaffold.action(control);
        }
        page.child(scaffold.toolbar(self.render_toolbar(cx)).content(content))
    }
}
