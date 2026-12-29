//! The soundboard: boards of sounds, as pads to click or to play with the keyboard.
//!
//! The library, the player, the global shortcuts and the commands belong to
//! [`crate::services::Soundboard`]; this page shows them. It keeps a copy of the boards, taken again
//! whenever the library changes. Copying, changing and playing wait for the library, so all of it
//! goes through the queues in `edits`, off the main thread.
//!
//! - `boards`: the tabs, and what can be done to a board.
//! - `grid`: the pads, how they are played, and how they are arranged.
//! - `details` and `waveform`: the panel in which one sound is changed.
//! - `import`: files, folders and exported boards, from a dialog or dropped onto the page.
//! - `keys`: the shortcuts that stop sounds and change boards.
//! - `outputs` and `level`: the volumes, and whether others can hear anything.

mod boards;
mod details;
mod edits;
mod grid;
mod import;
mod keys;
mod level;
mod look;
mod outputs;
mod waveform;

pub use details::SoundDetails;

use super::Page;
use crate::services::{Notifier, ServiceError, ServiceId, Services};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    DISABLED, EmptyState, Keycaps, PageScaffold, SearchField, Unavailable, Weight, icon,
    page_action,
};
use crate::{bridge, builtin_keys};
use boards::Renaming;
use deck_core::APP_NAME;
use deck_core::command::CommandId;
use deck_core::fuzzy::FuzzyMatcher;
use deck_core::platform::Platform;
use deck_soundboard::{Board, BoardId, EndReason, PlayerEvent, Sound, SoundId, Soundboard};
use edits::{Edits, Plays, Snapshot};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use grid::{Found, HeldBy, Item};
use import::{Import, Imports};
use keys::BoardKeys;
use look::{Named as _, stop_mark};
use outputs::{Outputs, Volumes};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

/// The width of the page, in design pixels, below which there is one thing at a time.
const NARROW_BELOW: f32 = 640.0;
/// The width of the panel for one sound, in design pixels.
const PANEL: f32 = 320.0;
/// The list of the sounds, in their folder.
const LIBRARY_FILE: &str = "library.json";

actions!(
    soundboard,
    [
        /// Puts the cursor in the search field.
        Search,
        /// Asks for sound files to add.
        AddSounds,
        /// Adds an empty board.
        AddBoard,
    ]
);

/// How a sound plays now.
#[derive(Clone, Debug, PartialEq)]
struct Playing {
    /// How often at once.
    voices: usize,
    /// How far the newest one is; `None` while its length is not known.
    progress: Option<f32>,
    /// What is left of it, unless it repeats.
    left: Option<Duration>,
}

/// The page's view.
pub struct SoundboardPage {
    notify: Notifier,
    /// The soundboard, once it runs.
    pad: Option<Soundboard>,
    edits: Option<Edits>,
    plays: Option<Plays>,
    imports: Option<Imports>,
    /// Why there is none.
    missing: Option<ServiceError>,
    boards: Vec<Board>,
    /// The index of the open board.
    current: usize,
    /// What the pads show: the open board, or what was found.
    items: Vec<Item>,
    query: String,
    search: Entity<InputState>,
    /// Its placeholder is the short one of a narrow page.
    search_is_short: bool,
    selected: Option<SoundId>,
    /// A sound to select as soon as it is in the library.
    select_soon: Option<SoundId>,
    /// A board to name as soon as it is in the library.
    rename_soon: Option<BoardId>,
    details: Option<Entity<SoundDetails>>,
    playing: HashMap<SoundId, Playing>,
    /// Why sounds did not play the last time.
    failures: HashMap<SoundId, SharedString>,
    /// The pads that are held down, by what holds them.
    held: HashMap<HeldBy, SoundId>,
    /// The pad that was dragged last.
    dragged: Option<SoundId>,
    /// While a pad is dragged: it lands before the pad with this index.
    drop_before: Option<usize>,
    /// Files are over the page.
    files_over: bool,
    renaming: Option<Renaming>,
    import: Option<Import>,
    import_news: Option<Task<()>>,
    /// Files to add once the soundboard is there.
    add_soon: Vec<PathBuf>,
    outputs: Outputs,
    volumes: Volumes,
    keys: BoardKeys,
    /// Pads next to each other in the grid that was drawn last.
    columns: usize,
    /// How wide each of them is, in design pixels.
    pad_width: f32,
    focus: FocusHandle,
    tabs_focus: FocusHandle,
    /// Where the pad and the tab are that the keyboard is at, for their menus.
    current_pad: FocusHandle,
    current_tab: FocusHandle,
    tabs_scroll: ScrollHandle,
    scroll: UniformListScrollHandle,
    /// Follows the library.
    library: Option<Task<()>>,
    /// Follows what plays, while somebody looks.
    player: Option<Task<()>>,
    visible: bool,
}

/// What the name of a part of the page begins with that adds a file to the open board.
pub(crate) const ADD_PART: &str = "add/";

impl Page for SoundboardPage {
    const ID: &'static str = "soundboard";
    const TITLE: &'static str = "Soundboard";
    const ICON: &'static str = "music";
    const TAKES_FILES: bool = true;

    fn install(cx: &mut App) {
        let context = Some("Soundboard");
        cx.bind_keys([
            builtin_keys::SEARCH_SOUNDS.bind(Search, context, cx),
            // Beats the search inside a text field.
            builtin_keys::SEARCH_SOUNDS.bind(Search, Some("Soundboard > Input"), cx),
            builtin_keys::ADD_SOUNDS.bind(AddSounds, context, cx),
            builtin_keys::ADD_BOARD.bind(AddBoard, context, cx),
        ]);
    }

    /// The part [`ADD_PART`] and the path of a file adds that.
    fn go_to(&mut self, part: &str, _: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = part.strip_prefix(ADD_PART).map(PathBuf::from) else {
            return;
        };
        match self.imports {
            Some(_) => self.import(vec![file], cx),
            None => self.add_soon.push(file),
        }
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let search = SearchField::state("sounds", window, cx);
        cx.subscribe_in(&search, window, |this, search, event, window, cx| {
            match event {
                InputEvent::Change => {
                    let query = search.read(cx).value().trim().to_owned();
                    if query != this.query {
                        this.query = query;
                        this.selected = None;
                        this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                        this.find();
                        cx.notify();
                    }
                }
                // The best match is the one that is meant.
                InputEvent::PressEnter { .. } if !this.query.is_empty() => {
                    if let Some(cursor) = this.cursor() {
                        let id = this.items[cursor].sound.id.clone();
                        this.select(&id, window, cx);
                        this.press_pad(&id, None, cx);
                    }
                }
                _ => {}
            }
        })
        .detach();

        let states = services.changes();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(service) = states.recv_async().await {
                let updated = this.update_in(cx, |this, window, cx| {
                    if service == ServiceId::Soundboard {
                        this.connect(window, cx);
                    }
                    this.look_at_outputs(cx);
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Whatever may open or close the way to the ears of others.
        bridge::deliver(
            services.diagnostics.subscribe(),
            cx,
            |this: &mut Self, _, cx| {
                this.look_at_outputs(cx);
            },
        )
        .detach();
        bridge::deliver(services.audio.subscribe(), cx, |this: &mut Self, _, cx| {
            this.look_at_outputs(cx);
        })
        .detach();
        bridge::deliver(
            services.routing.subscribe(),
            cx,
            |this: &mut Self, _, cx| {
                this.look_at_outputs(cx);
            },
        )
        .detach();
        let settings = services.settings.subscribe();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(change) = settings.recv_async().await {
                if !["soundboard", "audio", "routing"].contains(&change.section.as_str()) {
                    continue;
                }
                let is_own = change.section == "soundboard";
                let updated = this.update_in(cx, |this, window, cx| {
                    // They may silence sounds, or end that.
                    this.look_at_outputs(cx);
                    if !is_own {
                        return;
                    }
                    this.volumes.sync(window, cx);
                    this.redraw_details(cx);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Nobody sees the key or the button go up in a window that lost the keyboard.
        cx.observe_window_activation(window, |this, window, _| {
            if !window.is_window_active() {
                this.release_all();
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            this.release_all();
            this.store_renaming(true, cx);
        })
        .detach();
        let focus = cx.focus_handle().tab_index(0).tab_stop(true);
        // Whatever has the keyboard now is told of the key that goes up.
        cx.on_blur(&focus, window, |this, _, _| this.release_keys())
            .detach();

        let mut this = Self {
            notify: services.notify.clone(),
            pad: None,
            edits: None,
            plays: None,
            imports: None,
            missing: None,
            boards: Vec::new(),
            current: 0,
            items: Vec::new(),
            query: String::new(),
            search,
            search_is_short: false,
            selected: None,
            select_soon: None,
            rename_soon: None,
            details: None,
            playing: HashMap::new(),
            failures: HashMap::new(),
            held: HashMap::new(),
            dragged: None,
            drop_before: None,
            files_over: false,
            renaming: None,
            import: None,
            import_news: None,
            add_soon: Vec::new(),
            outputs: Outputs::look(&services),
            volumes: Volumes::new(cx),
            keys: BoardKeys::new(window, cx),
            columns: 1,
            pad_width: 0.0,
            focus,
            tabs_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            current_pad: cx.focus_handle(),
            current_tab: cx.focus_handle(),
            tabs_scroll: ScrollHandle::new(),
            scroll: UniformListScrollHandle::new(),
            library: None,
            player: None,
            visible: false,
        };
        this.connect(window, cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.visible = visible;
        if !visible {
            self.release_all();
        }
        self.watch_player(cx);
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl SoundboardPage {
    /// Takes the soundboard of the service, or the reason that there is none.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match Services::global(cx).soundboard.pad() {
            Ok(pad) => {
                self.missing = None;
                if self.pad.is_none() {
                    let events = pad.subscribe();
                    let edits = Edits::new(pad.clone(), self.notify.clone(), cx);
                    self.edits = Some(edits.clone());
                    self.plays = Some(Plays::new(pad.clone(), cx));
                    self.open_imports(&pad, cx);
                    // Once on this thread, so that the page does not begin empty.
                    self.take(Snapshot::take(&pad), window, cx);
                    self.library = Some(cx.spawn_in(window, async move |this, cx| {
                        while events.recv_async().await.is_ok() {
                            // One copy is enough for all that has happened, also while the last one
                            // was made: an import does not ask for one per file.
                            for _ in events.try_iter() {}
                            let Ok(snapshot) = edits.read().recv_async().await else {
                                break;
                            };
                            let updated = this.update_in(cx, |this, window, cx| {
                                if edits.has_all(&snapshot) {
                                    this.take(snapshot, window, cx);
                                }
                            });
                            if updated.is_err() {
                                break;
                            }
                        }
                    }));
                    self.pad = Some(pad);
                    self.watch_player(cx);
                    let files = std::mem::take(&mut self.add_soon);
                    self.import(files, cx);
                }
            }
            Err(error) => {
                self.missing = Some(error);
                self.pad = None;
                self.edits = None;
                self.plays = None;
                self.imports = None;
                self.library = None;
                self.player = None;
                self.details = None;
                self.playing.clear();
            }
        }
        cx.notify();
    }

    /// Shows the library as it is in the copy.
    fn take(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let Snapshot { boards, open, .. } = snapshot;
        let was = self.board_id();
        self.current = (boards.iter()).position(|b| b.id == open).unwrap_or(0);
        self.boards = boards;
        if was.as_ref() != Some(&open) {
            self.tabs_scroll.scroll_to_item(self.current);
            if self.query.is_empty() && was.is_some() {
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
        self.find();
        self.go_to_new(window, cx);
        if (self.selected.as_ref()).is_some_and(|id| self.sound(id).is_none()) {
            self.selected = None;
        }
        self.failures
            .retain(|id, _| (self.boards.iter().flat_map(|b| &b.sounds)).any(|s| s.id == *id));
        self.sync_details(window, cx);
        cx.notify();
    }

    /// Selects a sound that was just added, once it is here.
    fn select_new(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.select_soon.clone()
            && let Some(index) = self.items.iter().position(|item| item.sound.id == id)
        {
            self.select_soon = None;
            self.selected = Some(id);
            let row = index / self.columns.max(1);
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    /// Goes to what was just added, once it is here.
    fn go_to_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_new(cx);
        if let Some(id) = self.rename_soon.clone()
            && self.boards.iter().any(|board| board.id == id)
        {
            self.rename_soon = None;
            self.rename_board(&id, window, cx);
        }
    }

    /// Fills the grid: with the open board, or with what matches the search on any board.
    fn find(&mut self) {
        if self.query.is_empty() {
            let sounds = self.boards.get(self.current).map(|board| &board.sounds);
            self.items = (sounds.into_iter().flatten())
                .map(|sound| Item {
                    sound: sound.clone(),
                    found: None,
                })
                .collect();
            return;
        }
        let matcher = FuzzyMatcher::new(&self.query);
        let mut found: Vec<(i32, Item)> = Vec::new();
        for board in &self.boards {
            for sound in &board.sounds {
                let by_name = matcher.matches(&sound.name);
                let by_tag = (sound.tags.iter())
                    .filter_map(|tag| Some((tag, matcher.matches(tag)?)))
                    .max_by_key(|(_, found)| found.score);
                let score = by_name.as_ref().map(|found| found.score);
                let tag_score = by_tag.as_ref().map(|(_, found)| found.score / 2);
                let Some(score) = score.max(tag_score) else {
                    continue;
                };
                let item = Item {
                    sound: sound.clone(),
                    found: Some(Found {
                        board: board.name.clone(),
                        // Otherwise the name already shows why it is here.
                        tag: by_tag
                            .filter(|_| by_name.is_none())
                            .map(|(tag, found)| (tag.clone(), found.ranges(tag))),
                        name: by_name.map(|found| found.ranges(&sound.name)),
                    }),
                };
                found.push((score, item));
            }
        }
        // Equal ones stay in the order of the boards.
        found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        self.items = found.into_iter().map(|(_, item)| item).collect();
    }

    fn look_at_outputs(&mut self, cx: &mut Context<Self>) {
        let outputs = Outputs::look(Services::global(cx));
        if self.outputs != outputs {
            self.outputs = outputs;
            self.outputs.log();
            self.redraw_details(cx);
            cx.notify();
        }
    }

    /// Follows the player while the page is on the screen.
    fn watch_player(&mut self, cx: &mut Context<Self>) {
        let Some(pad) = self.pad.as_ref().filter(|_| self.visible) else {
            self.player = None;
            return;
        };
        let events = pad.player().subscribe();
        self.player = Some(bridge::deliver(
            events,
            cx,
            |this: &mut Self, events, cx| {
                for event in events {
                    match event {
                        PlayerEvent::Started { sound, .. } => {
                            this.failures.remove(&sound);
                        }
                        PlayerEvent::Finished { sound, reason, .. } => match reason {
                            EndReason::Failed(reason) => this.on_failed(&sound, reason),
                            EndReason::NoOutput => {
                                let reason = "No audio output is running for this sound.";
                                this.on_failed(&sound, reason.into());
                            }
                            EndReason::Completed | EndReason::Stopped | EndReason::Stolen => {}
                        },
                        _ => {}
                    }
                }
                this.look_at_player(cx);
            },
        ));
        self.look_at_player(cx);
    }

    fn look_at_player(&mut self, cx: &mut Context<Self>) {
        let Some(pad) = &self.pad else { return };
        let mut playing: HashMap<SoundId, Playing> = HashMap::new();
        // The oldest come first, so the newest one is what is left in the end.
        for voice in pad.player().voices() {
            let left = (voice.duration.filter(|_| !voice.looped))
                .map(|length| length.saturating_sub(voice.position));
            let progress = voice.progress();
            let voices = playing.get(&voice.sound).map_or(0, |known| known.voices);
            playing.insert(
                voice.sound,
                Playing {
                    voices: voices + 1,
                    progress,
                    left,
                },
            );
        }
        if self.playing != playing {
            self.playing = playing;
            cx.notify();
        }
        self.tell_details(cx);
    }

    fn tell_details(&self, cx: &mut Context<Self>) {
        if let Some(details) = &self.details {
            let id = details.read(cx).sound().id.clone();
            let playing = self.playing.get(&id).map(|playing| playing.progress);
            let failure = self.failures.get(&id).cloned();
            details.update(cx, |details, cx| details.follow(playing, failure, cx));
        }
    }

    /// For what the panel shows that is not of its sound.
    fn redraw_details(&self, cx: &mut Context<Self>) {
        if let Some(details) = &self.details {
            details.update(cx, |_, cx| cx.notify());
        }
    }

    /// Notes why a sound does not play, and says it.
    fn on_failed(&mut self, id: &SoundId, reason: String) {
        let Some(name) = self.sound(id).map(|sound| sound.name.clone()) else {
            return;
        };
        let reason = crate::services::sentence(&reason);
        self.notify
            .error(format!("\u{201c}{name}\u{201d} did not play"), &reason);
        self.failures.insert(id.clone(), reason.into());
    }

    fn sound(&self, id: &SoundId) -> Option<&Sound> {
        let mut sounds = self.boards.iter().flat_map(|board| &board.sounds);
        sounds.find(|sound| sound.id == *id)
    }

    /// The open board.
    fn board_id(&self) -> Option<BoardId> {
        self.boards.get(self.current).map(|board| board.id.clone())
    }

    /// The names on the pads, in their order.
    pub fn sound_names(&self) -> Vec<String> {
        let names = self.items.iter().map(|item| item.sound.name.clone());
        names.collect()
    }

    /// The panel for one sound, if it is open.
    pub fn details(&self) -> Option<&Entity<SoundDetails>> {
        self.details.as_ref()
    }

    /// How many sounds play.
    pub fn playing_count(&self) -> usize {
        self.playing.len()
    }

    /// Selects a sound. An open panel changes to it.
    fn select(&mut self, id: &SoundId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id.clone());
        if self.details.is_some() {
            self.open_details(id, window, cx);
        }
        cx.notify();
    }

    /// Opens the panel for a sound.
    pub fn open_details(&mut self, id: &SoundId, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pad), Some(edits), Some(sound)) =
            (self.pad.clone(), self.edits.clone(), self.sound(id))
        else {
            return;
        };
        let sound = sound.clone();
        self.selected = Some(id.clone());
        if details::shown(self.details.as_ref(), cx).as_ref() != Some(id) {
            let page = cx.weak_entity();
            let details = cx.new(|cx| SoundDetails::new(sound, pad, edits, page, window, cx));
            self.details = Some(details);
            self.tell_details(cx);
        }
        cx.notify();
    }

    fn close_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.details = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn sync_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(details) = self.details.clone() else {
            return;
        };
        let id = details.read(cx).sound().id.clone();
        match self.sound(&id).cloned() {
            Some(sound) => details.update(cx, |details, cx| details.sync(&sound, window, cx)),
            None => self.close_details(window, cx),
        }
    }

    /// Opens a board, for every part of the application.
    fn open_board(&self, id: &BoardId) {
        if let Some(edits) = &self.edits {
            let id = id.clone();
            edits.run(move |library| library.set_current_board(&id));
        }
    }

    /// Shows a board, instead of what was searched.
    fn show_board(&mut self, id: &BoardId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.boards.iter().position(|board| board.id == *id) {
            if index != self.current {
                self.current = index;
                self.selected = None;
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
            self.clear_search(window, cx);
            self.find();
            self.open_board(id);
            cx.notify();
        }
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.find();
        cx.notify();
    }

    /// Stops every sound.
    fn stop_all(&mut self) {
        // The soundboard has to know that nothing is held any more, or it takes the next press for a
        // repeated one.
        self.release_all();
        if let Some(plays) = &self.plays {
            plays.tell(|pad| {
                pad.stop_all();
            });
        }
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex_shrink_1()
            .w(u(200.0))
            .min_w(u(72.0))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "down" => {}
                    "escape" => this.clear_search(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
                this.focus.focus(window, cx);
            }))
            .child(SearchField::new(
                "sound-search",
                &self.search,
                "Search the sounds of every board",
            ))
    }

    fn render_actions(&self, narrow: bool, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let tokens = cx.tokens();
        let keys = (Services::global(cx).shortcuts).of(&CommandId::new(keys::STOP_ALL));
        let tooltip = match keys {
            Some(keys) => {
                let keys = keys.display_for(Platform::current());
                format!("Stop every sound (Esc here, {keys} anywhere)")
            }
            None => "Stop every sound (Esc)".to_owned(),
        };
        let silent = self.playing.is_empty();
        let quiet = if silent {
            tokens.text_secondary.opacity(DISABLED)
        } else {
            tokens.text
        };
        let stop = Button::new("stop-all")
            .outline()
            .child(stop_mark(12.0, quiet))
            .when(!narrow, |this| this.named("Stop all"))
            .tooltip(tooltip)
            .accessibility_label("Stop all sounds")
            .disabled(silent)
            .on_click(cx.listener(|this, _, _, _| this.stop_all()));
        // An empty board has the same button in its middle.
        let weight = Weight::beside_empty(self.items.is_empty() && self.query.is_empty());
        let add = page_action("add-sounds", "Add sounds", Some("plus"), weight, narrow, cx)
            .tooltip("Choose files, or drop files and folders onto the page")
            .on_click(cx.listener(|this, _, _, cx| this.choose_files(cx)));
        [stop.into_any_element(), add.into_any_element()]
    }

    /// What is there instead of pads.
    fn render_nothing(&self, cx: &mut Context<Self>) -> EmptyState {
        if !self.query.is_empty() {
            return EmptyState::new(
                "search-x",
                "No sounds found",
                format!(
                    "No name or tag on any board matches \u{201c}{}\u{201d}.",
                    self.query
                ),
            );
        }
        let quiet = cx.tokens().text_secondary;
        let empty = EmptyState::new(
            Self::ICON,
            "No sounds on this board",
            "Drop sound files or folders here, or choose them. MP3, WAV, FLAC, Ogg, Opus and M4A work.",
        );
        empty.action(
            div()
                .flex()
                .flex_wrap()
                .justify_center()
                .gap(u(8.0))
                .child(
                    page_action(
                        "choose-files",
                        "Choose files\u{2026}",
                        None,
                        Weight::Main,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.choose_files(cx))),
                )
                .child(
                    Button::new("choose-folder")
                        .outline()
                        .icon(icon("folder-open", 16.0, quiet))
                        .named("Choose a folder\u{2026}")
                        .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
                ),
        )
    }

    /// What the page says when there is no soundboard.
    fn render_missing(&self, cx: &mut Context<Self>) -> AnyElement {
        let services = Services::global(cx);
        let (problem, fix) = match &self.missing {
            Some(ServiceError::Starting(_)) => {
                return EmptyState::new(Self::ICON, "Opening the sounds\u{2026}", "")
                    .into_any_element();
            }
            Some(ServiceError::Unavailable { problem, fix, .. }) => {
                let known = services.diagnostics.of(ServiceId::Soundboard);
                let known = || known.into_iter().find_map(|known| known.fix);
                (problem.clone(), fix.clone().or_else(known))
            }
            Some(error) => (format!("{error}."), None),
            None => return div().into_any_element(),
        };
        let list = deck_soundboard::Library::find(&services.paths);
        // The library names its file when it is the file that is wrong. It must not be moved away:
        // the soundboard would begin a new list, and delete the copies of sounds that are not in it.
        let is_list = problem.contains(LIBRARY_FILE);
        let (title, text, fix) = if is_list && problem.contains("newer version") {
            (
                format!("The list of your sounds is from a newer {APP_NAME}"),
                "Your sounds are still there.".to_owned(),
                Some(format!("Update {APP_NAME} to use them.")),
            )
        } else if is_list {
            (
                "The list of your sounds cannot be read".to_owned(),
                "Your sound files are still there.".to_owned(),
                Some("Repair the list or put a backup in its place, then restart.".to_owned()),
            )
        } else {
            let title = "The soundboard did not start".to_owned();
            (title, problem.clone(), fix)
        };
        let show = is_list.then(|| {
            page_action("show-list", "Show the file", None, Weight::Main, false, cx).on_click(
                cx.listener(move |_, _, _, cx| {
                    let services = Services::global(cx);
                    let (opener, notify) =
                        (services.finder.opener().clone(), services.notify.clone());
                    let list = list.clone();
                    let show = async move {
                        if let Err(error) = opener.reveal_path(&list) {
                            notify.error("The file could not be shown", error);
                        }
                    };
                    cx.background_executor().spawn(show).detach();
                }),
            )
        });
        Unavailable::new(title, text)
            .fix(fix)
            .when(is_list, |this| this.detail(problem))
            .when_some(show, |this, show| this.action(show))
            .into_any_element()
    }

    /// Covers the page while files are over it.
    fn render_drop(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        if !self.files_over || !cx.has_active_drag() {
            return None;
        }
        let tokens = cx.tokens();
        let board = self.boards.get(self.current)?;
        Some(
            div()
                .id("drop-files")
                .test_support()
                .absolute()
                .inset_0()
                .p(u(8.0))
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(radius::PANEL))
                        .border_2()
                        .border_color(tokens.accent)
                        .bg(tokens.panel.opacity(0.92))
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("Drop to add to \u{201c}{}\u{201d}", board.name)),
                ),
        )
    }

    fn render_hint(&self, cx: &App) -> impl IntoElement + use<> {
        let hints = [
            builtin_keys::PLAY_SOUND,
            builtin_keys::EDIT_SOUND,
            builtin_keys::MOVE_SOUND_RIGHT,
        ];
        let hints = hints.into_iter();
        let hints = hints.filter(|hint| !builtin_keys::are_replaced(hint.keys, cx));
        div()
            .id("sound-keys")
            .test_support()
            .flex_none()
            .flex()
            .gap(u(16.0))
            .text_size(u(text::SMALL))
            .text_color(cx.tokens().text_tertiary)
            .children(hints.map(|hint| {
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(Keycaps::parse(hint.keys))
                    .child(hint.title)
            }))
    }
}

impl Render for SoundboardPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = page_width(window);
        let narrow = width < NARROW_BELOW;
        if self.search_is_short != narrow {
            self.search_is_short = narrow;
            let text = if narrow {
                "Search\u{2026}"
            } else {
                "Search sounds\u{2026}"
            };
            (self.search).update(cx, |search, cx| search.set_placeholder(text, window, cx));
        }
        let text_color = cx.tokens().text;
        let root = div()
            .key_context("Soundboard")
            .size_full()
            .relative()
            .text_size(u(text::BODY))
            .text_color(text_color);
        if self.pad.is_none() {
            let scaffold = PageScaffold::new(Self::TITLE).content(self.render_missing(cx));
            return root.track_focus(&self.focus).child(scaffold);
        }

        let separator = cx.tokens().separator;
        let details = self.details.clone();
        let scaffold = if let Some(details) = details.clone().filter(|_| narrow) {
            // One thing at a time.
            let [stop, _] = self.render_actions(narrow, cx);
            PageScaffold::new(Self::TITLE)
                .action(stop)
                .action(
                    Button::new("back-to-sounds")
                        .outline()
                        .named("Back to sounds")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_details(window, cx);
                        })),
                )
                .content(div().size_full().px(u(4.0)).child(details))
        } else {
            let panel = details.is_some();
            let searching = !self.query.is_empty();
            let grid_width = if panel { width - PANEL - 1.0 } else { width };
            let pads = if self.items.is_empty() {
                div()
                    .size_full()
                    .track_focus(&self.focus)
                    .child(self.render_nothing(cx))
                    .into_any_element()
            } else {
                self.render_grid(grid_width, window, cx).into_any_element()
            };
            let hints = !narrow
                && !self.items.is_empty()
                && self.focus.is_focused(window)
                && window.last_input_was_keyboard();
            let toolbar = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(self.render_boards(searching, narrow, cx))
                .when(hints, |this| this.child(self.render_hint(cx)))
                .child(self.render_keys_button(cx))
                .when(narrow, |this| this.child(self.render_volume_button(cx)));
            let [stop, add] = self.render_actions(narrow, cx);
            PageScaffold::new(Self::TITLE)
                .action(self.render_search(cx))
                .action(stop)
                .action(add)
                .toolbar(toolbar)
                .content(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .children(self.render_silence(cx))
                        .children(self.render_import(cx))
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .child(div().flex_1().min_w_0().h_full().child(pads))
                                .when_some(details, |this, details| {
                                    this.child(
                                        div()
                                            .w(u(PANEL))
                                            .flex_none()
                                            .h_full()
                                            .border_l_1()
                                            .border_color(separator)
                                            .child(details),
                                    )
                                }),
                        )
                        .when(!narrow, |this| this.child(self.render_bar(width, cx))),
                )
        };
        root.on_action(cx.listener(|this, _: &Search, window, cx| {
            this.search
                .update(cx, |search, cx| search.focus(window, cx));
        }))
        .on_action(cx.listener(|this, _: &AddSounds, _, cx| this.choose_files(cx)))
        .on_action(cx.listener(|this, _: &AddBoard, window, cx| this.add_board(window, cx)))
        // Wherever the keyboard is by the time the key goes up.
        .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
            if let Some(key) = HeldBy::key(&event.keystroke.key) {
                this.release(key);
            }
        }))
        .capture_any_mouse_up(cx.listener(|this, event: &MouseUpEvent, _, _| {
            if event.button == MouseButton::Left {
                this.release(HeldBy::Pointer);
            }
        }))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.release(HeldBy::Pointer)),
        )
        .on_drag_move(
            cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let over = event.bounds.contains(&event.event.position);
                this.dragged = None;
                if this.files_over != over {
                    this.files_over = over;
                    cx.notify();
                }
            }),
        )
        // They left the window, about which no move tells.
        .on_file_drop_exit(cx.listener(|this, _, _, cx| {
            this.files_over = false;
            cx.notify();
        }))
        .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
            this.files_over = false;
            this.import(paths.paths().to_vec(), cx);
        }))
        .child(scaffold)
        .children(self.render_drop(cx))
    }
}
