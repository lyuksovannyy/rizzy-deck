//! The viewer: a window that shows a picture, an animation or a video or plays a sound, and the others in its folder one
//! after the other.
//!
//! | Module | What it has |
//! |---|---|
//! | `stage` | The place where the picture is, and what the mouse does there |
//! | `picture` | Where the picture is on it, and drawing it |
//! | `animation` | Which picture of an animation is shown |
//! | `playing` | Videos and sounds, with the player of the recordings |
//! | `edit` | Changing a picture and saving it |
//! | `versions` | The list of versions beside the picture |
//! | `files` | Deleting and renaming, and the way back |
//! | `bar` | The buttons over the picture, which go when nobody needs them |
//! | `menu`, `keys` | Everything that can be done, for the menu, the buttons and the keys |
//! | `states` | What there is in place of a picture |
//!
//! The window around it is made by the shell (`shell/viewer_window.rs`), and [`crate::services::viewer`] reads the
//! files. One viewer keeps the picture it shows and its neighbors, as far as they fit into its share of memory.

mod animation;
mod bar;
mod edit;
mod files;
mod keys;
mod menu;
pub mod picture;
mod playing;
mod stage;
mod states;
mod versions;

pub use bar::REST;
pub use edit::EditAct;
pub use edit::save::SaveAct;
pub(crate) use keys::loop_hint;
pub use menu::{Act, Goal};
pub use picture::Zoom;
pub(crate) use stage::drop_target;

use crate::pages::Page as _;
use crate::pages::media::{MediaPage, TAKE_PART, press_for_file};
use crate::pages::soundboard::{ADD_PART, SoundboardPage};
use crate::scan;
use crate::services::viewer::{
    Item, MOST_HELD, Ready, Shown, Stamp, ViewError, ViewJob, fits, png_of, prepare, stamp, turned,
};
use crate::services::{
    Known, KnownVersion, Request, ScanJob, ScanSource, Services, copy_text, sentence,
};
use crate::shell;
use crate::system::activation;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EntryMenus as _, Named as _, confirm, icon};
use animation::Playing;
use bar::Bar;
use deck_clipboard::content::{Content, PNG};
use deck_clipboard::{Entry, EntryId, Kind};
use deck_media::folder;
use deck_media::kind::{self, FileType};
use deck_media::save::is_same_file;
use deck_media::{PictureError, Source, Turn, names};
use deck_palette::open::OpenError;
use deck_recorder::RecorderSettings;
use deck_recorder::takes::Halt;
use edit::clip::ClipEditing;
use edit::{DrawnOn, Editing};
use files::{UNDO_NOTE, WayBack};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use keys::When;
use picture::Placement;
use playing::Clip;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use versions::VersionList;

/// How long the last picture stays while the next one is read. After that it would look as if nothing happened.
const PATIENCE: Duration = Duration::from_millis(300);
/// How long a note stays.
const NOTE: Duration = Duration::from_millis(1500);
/// The same for one that says what went wrong.
const LONG_NOTE: Duration = Duration::from_secs(6);
/// How many pictures are read at the same time.
const MOST_AT_ONCE: usize = 2;

/// What the window has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerEvent {
    /// The user is done with it.
    Close,
}

/// Something that is said for a while.
struct Note {
    words: SharedString,
    /// What the button in it says and does, if there is one.
    button: Option<(&'static str, Act)>,
    _ends: Task<()>,
}

/// What is on the stage.
enum State {
    /// Nothing was opened.
    Empty,
    /// A folder was opened that has nothing to show.
    NothingInFolder,
    Loading {
        /// Whether that takes so long that it has to be said.
        is_late: bool,
    },
    Picture,
    /// A video or a sound.
    Clip,
    Failed(Arc<ViewError>),
}

/// What Next and Previous go through.
enum Files {
    /// These, as they were given.
    Given(Vec<Item>),
    /// Those in the folder of the current one, once they are known.
    Folder(Option<Vec<PathBuf>>),
}

/// Something that was read.
struct Held {
    source: Source,
    /// How the picture is turned.
    turn: Turn,
    /// What the file was like.
    stamp: Option<Stamp>,
    ready: Result<Ready, Arc<ViewError>>,
}

impl Held {
    fn bytes(&self) -> usize {
        self.ready.as_ref().map_or(0, Ready::bytes)
    }
}

/// Something that is being read.
struct Reading {
    source: Source,
    halt: Halt,
}

impl Drop for Reading {
    fn drop(&mut self) {
        // Nobody waits for it any more. Another program may be at it, and take long.
        self.halt.set();
    }
}

/// The view of the window.
pub struct ViewerView {
    files: Files,
    current: Option<Item>,
    state: State,
    /// What is drawn. While something is read this is what was there before.
    shown: Option<Arc<Shown>>,
    playing: Option<Playing>,
    /// The video or the sound that is played, or about to be.
    clip: Option<Clip>,
    /// Whether these begin anew at their ends.
    loops: bool,
    placement: Placement,
    /// The file that somebody wanted, until it is shown and remembered as such. Those that are gone through are not.
    asked: Option<PathBuf>,
    /// What there is to know about the file that is shown, once somebody has looked.
    known: Option<(PathBuf, Known)>,
    looking: Option<Task<()>>,
    /// What can be taken back, the last thing at the end.
    ways: Vec<WayBack>,
    /// A file is being deleted, renamed or brought back.
    is_moving: bool,
    /// What is changed about the picture, while that is done.
    editing: Option<Editing>,
    /// The same about a video or a sound.
    clip_editing: Option<ClipEditing>,
    /// The player was asked to save this way, which needs the window.
    wants_save: Option<SaveAct>,
    /// The file that is read to be edited, once it is known which, and the work.
    beginning: Option<(Option<PathBuf>, Task<()>)>,
    /// The picture is to be edited as soon as it is shown.
    edits_next: Option<AnyWindowHandle>,
    /// What was drawn on a picture of the clipboard history, which is kept only here.
    drawn_on: Option<DrawnOn>,
    /// The versions of the file, the newest first.
    versions: Vec<KnownVersion>,
    list: VersionList,
    /// Whether that list is to be seen.
    has_list: bool,
    /// How the user has turned pictures while this window was open. Nothing of it is written to their files.
    turns: Vec<(Source, Turn)>,

    held: Vec<Held>,
    /// What is being read now.
    running: Vec<Reading>,
    /// Neighbors that are too large to be read before they are wanted.
    too_large: Vec<Source>,
    /// Turns the picture that is shown.
    turning: Option<Task<()>>,
    late: Option<Task<()>>,
    listing: Option<Task<()>>,

    bar: Bar,
    note: Option<Note>,
    is_full: bool,
    /// Whether files are dragged over the window.
    is_target: bool,
    /// Where the pointer was, while the picture is dragged.
    dragged: Option<Point<Pixels>>,
    /// How far the wheel was turned since the last file, in notches.
    wheel: f32,
    /// Where the stage is in the window, as it was drawn last.
    stage: Rc<Cell<Bounds<Pixels>>>,
    /// How many pixels of the screen one of the window has.
    scale_factor: f32,
    /// What the window is called now.
    titled: Option<SharedString>,
    focus: FocusHandle,
    /// Where the menu of the stage opens.
    menu_focus: FocusHandle,
}

impl EventEmitter<ViewerEvent> for ViewerView {}

impl Focusable for ViewerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Whether files of this type go together with one of this kind.
fn goes_with(shown: Option<&FileType>) -> impl Fn(&FileType) -> bool + Send + 'static {
    let kind = shown.map_or(kind::Kind::Picture, |shown| shown.kind);
    move |other| other.kind.goes_with(kind)
}

impl ViewerView {
    /// A viewer with these things, which begins with the first one.
    pub fn new(items: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            files: Files::Given(Vec::new()),
            current: None,
            state: State::Empty,
            shown: None,
            playing: None,
            clip: None,
            loops: false,
            placement: Placement::default(),
            asked: None,
            known: None,
            looking: None,
            ways: Vec::new(),
            is_moving: false,
            editing: None,
            clip_editing: None,
            wants_save: None,
            beginning: None,
            edits_next: None,
            drawn_on: None,
            versions: Vec::new(),
            list: VersionList::new(cx),
            has_list: false,
            turns: Vec::new(),
            held: Vec::new(),
            running: Vec::new(),
            too_large: Vec::new(),
            turning: None,
            late: None,
            listing: None,
            bar: Bar::new(cx),
            note: None,
            is_full: false,
            is_target: false,
            dragged: None,
            wheel: 0.0,
            stage: Rc::default(),
            scale_factor: window.scale_factor(),
            titled: None,
            focus: cx.focus_handle().tab_stop(true).tab_index(0),
            menu_focus: cx.focus_handle(),
        };
        // Files may have come and gone while the user was elsewhere.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.look_again(cx);
            }
        })
        .detach();
        cx.observe_window_visibility(window, |this, visibility, _, cx| {
            this.seen(visibility.is_visible(), cx);
        })
        .detach();
        // What has the keyboard goes when another file needs other buttons, or none.
        cx.on_focus_lost(window, |_, window, cx| {
            let lost = window.focused(cx);
            // Whoever gets it as planned gets it before this.
            cx.defer_in(window, move |this, window, cx| {
                if window.focused(cx) == lost {
                    this.focus.focus(window, cx);
                }
            });
        })
        .detach();
        this.open(items, cx);
        this
    }

    // Which file

    /// Shows these things in place of what there was.
    pub fn open(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        self.wake_bar(cx);
        self.listing = None;
        self.asked = None;
        match &items[..] {
            [] => {
                self.files = Files::Given(items);
                self.leave();
                self.current = None;
                self.shown = None;
                self.state = State::Empty;
                self.look_up(cx);
                cx.notify();
            }
            [
                item @ Item {
                    source: Source::File(file),
                    ..
                },
            ] => {
                self.files = Files::Folder(None);
                self.list(file.clone(), cx);
                if file.is_dir() {
                    self.leave();
                    self.current = None;
                    self.wait(cx);
                } else {
                    self.asked = Some(file.clone());
                    self.go_to(item.clone(), cx);
                }
            }
            [first, ..] => {
                let first = first.clone();
                self.files = Files::Given(items);
                self.go_to(first, cx);
            }
        }
    }

    /// Goes through these from now on, one of which is the current one. That stays as it is.
    pub fn go_through(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        self.listing = None;
        self.files = Files::Given(items);
        self.read_more(cx);
        cx.notify();
    }

    /// Finds out what is beside this file, or in it if it is a folder.
    fn list(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        let known = match &self.files {
            Files::Folder(Some(files)) => files.clone(),
            _ => Vec::new(),
        };
        let look = cx.background_spawn(async move {
            let shown = kind::by_name(&file);
            let is_folder = file.is_dir();
            let files = match is_folder {
                // Sounds only if there is nothing to see.
                true => folder::list(&file, goes_with(None)).and_then(|files| match files[..] {
                    [] => folder::list(&file, |it| it.kind == kind::Kind::Sound),
                    _ => Ok(files),
                }),
                false => folder::beside(&file, goes_with(shown)),
            };
            // The folder may be gone or closed to the user, who can still go through what was known of it.
            let files = files.unwrap_or_else(|error| {
                log::debug!("the folder of a picture cannot be read: {error}");
                known
            });
            (is_folder, files)
        });
        self.listing = Some(cx.spawn(async move |this, cx| {
            let (is_folder, files) = look.await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                let first = files.first().cloned();
                this.files = Files::Folder(Some(files));
                match first {
                    Some(first) if is_folder => {
                        this.asked = Some(first.clone());
                        this.go_to(Source::File(first).into(), cx);
                    }
                    None if is_folder => {
                        this.leave();
                        this.shown = None;
                        this.state = State::NothingInFolder;
                    }
                    _ => {}
                }
                this.read_more(cx);
                cx.notify();
            });
        }));
    }

    /// Reads the folder again, and what has changed in it.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        // What is edited stays as it was read. Saving looks whether the file did.
        if self.editing.is_some() {
            return;
        }
        let Some(current) = self.current.clone() else {
            return;
        };
        if let (Files::Folder(Some(_)), Some(file)) = (&self.files, current.source.file()) {
            self.list(file.to_owned(), cx);
        }
        self.look_up(cx);
        let sources: Vec<_> = self.held.iter().map(|held| held.source.clone()).collect();
        let look = cx.background_spawn(async move {
            let stamps = sources.into_iter().map(|source| {
                let stamp = stamp(&source);
                (source, stamp)
            });
            stamps.collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let stamps = look.await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                // A film that is still being written, or is gone, is watched to its end.
                let plays = |held: &Held| {
                    matches!(this.state, State::Clip) && matches!(held.ready, Ok(Ready::Clip(_)))
                };
                // A GIF that is edited goes on as well. Saving looks whether the file did.
                let current = this.current.as_ref().map(|it| it.source.clone());
                let edited = current.filter(|_| this.clip_editing.is_some());
                let has_changed = |held: &Held| {
                    if plays(held) || edited.as_ref() == Some(&held.source) {
                        return false;
                    }
                    let mut stamps = stamps.iter();
                    stamps.any(|(source, stamp)| *source == held.source && *stamp != held.stamp)
                };
                let is_other = (this.held.iter())
                    .any(|held| this.is_current(&held.source) && has_changed(held));
                this.held.retain(|held| !has_changed(held));
                if is_other && let Some(current) = this.current.clone() {
                    this.go_to(current, cx);
                }
            });
        })
        .detach();
    }

    /// The file `by` places further.
    fn neighbor(&self, by: isize) -> Option<Item> {
        let current = self.current.as_ref()?;
        match &self.files {
            Files::Given(items) => {
                let at = items.iter().position(|item| item == current)?;
                items.get(at.checked_add_signed(by)?).cloned()
            }
            Files::Folder(files) => {
                let file = folder::neighbor(files.as_ref()?, current.source.file()?, by)?;
                Some(Source::File(file.clone()).into())
            }
        }
    }

    /// The file at this place, counted from 0.
    fn file_at(&self, at: usize) -> Option<Item> {
        match &self.files {
            Files::Given(items) => items.get(at).cloned(),
            Files::Folder(files) => {
                let file = files.as_ref()?.get(at)?;
                Some(Source::File(file.clone()).into())
            }
        }
    }

    fn has_next(&self) -> bool {
        self.neighbor(1).is_some()
    }

    /// How many files there are to go through.
    pub fn count(&self) -> usize {
        match &self.files {
            Files::Given(items) => items.len(),
            Files::Folder(files) => files.as_ref().map_or(0, Vec::len),
        }
    }

    /// The place of the current file among them, counted from 1.
    pub fn position(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        let at = match &self.files {
            Files::Given(items) => items.iter().position(|item| item == current),
            Files::Folder(files) => {
                let file = current.source.file()?;
                files.as_ref()?.iter().position(|other| other == file)
            }
        };
        at.map(|at| at + 1)
    }

    fn go(&mut self, goal: Goal, cx: &mut Context<Self>) {
        if self.count() < 2 && self.position().is_some() {
            return;
        }
        // The current file may be gone, and is not among them then.
        let (item, end) = match goal {
            Goal::Next => (self.neighbor(1), "Last file"),
            Goal::Previous => (self.neighbor(-1), "First file"),
            Goal::First => (self.file_at(0), "First file"),
            Goal::Last => (self.file_at(self.count().saturating_sub(1)), "Last file"),
        };
        match item.filter(|item| self.current.as_ref() != Some(item)) {
            Some(item) => self.go_to(item, cx),
            // Not while the folder is still being read.
            None if self.count() > 0 => self.say(end, cx),
            None => {}
        }
    }

    /// Lets go of what belongs to the file that was shown.
    fn leave(&mut self) {
        self.keep_drawing();
        // What was changed is kept when this is dropped.
        self.editing = None;
        self.clip_editing = None;
        self.wants_save = None;
        self.beginning = None;
        self.edits_next = None;
        self.playing = None;
        self.clip = None;
        self.turning = None;
        self.late = None;
        self.note = None;
        self.dragged = None;
        self.wheel = 0.0;
    }

    /// Shows this. What is on the stage stays until it was read.
    fn go_to(&mut self, item: Item, cx: &mut Context<Self>) {
        self.leave();
        self.too_large.retain(|source| *source != item.source);
        // Something may have become of one that could not be read.
        self.held
            .retain(|held| held.ready.is_ok() || held.source != item.source);
        self.current = Some(item);
        self.look_up(cx);
        self.wait(cx);
        self.show_held(cx);
        self.read_more(cx);
        cx.notify();
    }

    /// Says that something is being read, once it takes long.
    fn wait(&mut self, cx: &mut Context<Self>) {
        self.state = State::Loading { is_late: false };
        self.late = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                if matches!(this.state, State::Loading { .. }) {
                    this.shown = None;
                    this.state = State::Loading { is_late: true };
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    // Reading

    fn is_current(&self, source: &Source) -> bool {
        let current = self.current.as_ref();
        current.is_some_and(|current| current.source == *source)
    }

    /// How the user has turned this.
    fn turn_of(&self, source: &Source) -> Turn {
        let turned = self.turns.iter().find(|(other, _)| other == source);
        turned.map_or(Turn::NONE, |(_, turn)| *turn)
    }

    /// Reads what is wanted and not here, the current file first. Forgets what is far away.
    fn read_more(&mut self, cx: &mut Context<Self>) {
        // Their memory is needed for that.
        if self.editing.is_some() {
            return;
        }
        let wanted = [0, 1, -1].map(|by| match by {
            0 => self.current.clone(),
            by => self.neighbor(by),
        });
        let wanted: Vec<Source> = (wanted.into_iter().flatten())
            .map(|item| item.source)
            .collect();
        self.held.retain(|held| wanted.contains(&held.source));
        self.too_large.retain(|source| wanted.contains(source));
        for reading in &self.running {
            if !wanted.contains(&reading.source) {
                reading.halt.set();
            }
        }
        for source in wanted {
            let is_known = self.held.iter().any(|held| held.source == source);
            let is_running = self.running.iter().any(|reading| reading.source == source);
            if is_known || is_running || self.too_large.contains(&source) {
                continue;
            }
            let is_current = self.is_current(&source);
            // What nobody waits for yet is read one by one, so that it is known how much room is left.
            let is_free = match is_current {
                true => self.running.len() < MOST_AT_ONCE,
                false => self.running.is_empty(),
            };
            if !is_free {
                return;
            }
            let held: usize = self.held.iter().map(Held::bytes).sum();
            let room = (!is_current).then(|| MOST_HELD.saturating_sub(held));
            self.read(source, room, cx);
        }
    }

    /// Reads this, unless it needs more than this much room.
    fn read(&mut self, source: Source, room: Option<usize>, cx: &mut Context<Self>) {
        let halt = Halt::default();
        self.running.push(Reading {
            source: source.clone(),
            halt: halt.clone(),
        });
        let turn = self.turn_of(&source);
        let playback = Services::global(cx).playback.clone();
        let read = cx.background_spawn({
            let (source, halt) = (source.clone(), halt.clone());
            async move {
                if room.is_some_and(|room| !fits(&source, room)) {
                    return None;
                }
                // Before the contents, so that a change in between is noticed.
                let stamp = stamp(&source);
                let ready = prepare(&source, turn, &playback, &halt).map_err(Arc::new);
                Some(Held {
                    source,
                    turn,
                    stamp,
                    ready,
                })
            }
        });
        cx.spawn(async move |this, cx| {
            let held = read.await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                // Before it is dropped, which gives it up as well.
                let is_given_up = halt.is_set();
                this.running.retain(|other| other.source != source);
                match held {
                    // It is read anew if it is wanted again.
                    Some(held) if held.ready.is_err() && is_given_up => {}
                    Some(held) => this.held.push(held),
                    // It is read once it is the current one.
                    None if !this.is_current(&source) => this.too_large.push(source.clone()),
                    None => {}
                }
                if this.is_current(&source) {
                    this.show_held(cx);
                }
                this.read_more(cx);
            });
        })
        .detach();
    }

    /// Shows the current file if it was read.
    fn show_held(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Loading { .. }) {
            return;
        }
        let Some(current) = self.current.clone() else {
            return;
        };
        let held = (self.held.iter()).find(|held| held.source == current.source);
        let Some(held) = held else {
            return;
        };
        let kind = match &held.ready {
            Ok(Ready::Still(_)) => Some(kind::Kind::Picture),
            Ok(Ready::Animation(_)) => Some(kind::Kind::Animation),
            Ok(Ready::Clip(kind)) => Some(*kind),
            Err(_) => None,
        };
        if let (Some(kind), Some(file)) = (kind, current.source.file()) {
            let was_asked_for = match &self.files {
                Files::Given(_) => true,
                Files::Folder(_) => self.asked.take_if(|asked| asked == file).is_some(),
            };
            if was_asked_for {
                (Services::global(cx).recent).add(file.to_owned(), kind);
            }
        }
        match &held.ready {
            Ok(Ready::Still(shown)) => {
                let shown = shown.clone();
                self.show(shown, cx);
                // It may have been turned while it was read.
                self.turn_shown(cx);
            }
            Ok(Ready::Animation(animation)) => {
                let animation = animation.clone();
                self.start(animation, self.turn_of(&current.source), cx);
            }
            Ok(Ready::Clip(kind)) => {
                let kind = *kind;
                self.begin_clip(&current.source, kind, cx);
            }
            Err(error) => self.fail(error.clone(), cx),
        }
    }

    /// Puts a picture onto the stage.
    fn show(&mut self, shown: Arc<Shown>, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Picture) {
            self.placement = Placement::default();
        }
        self.state = State::Picture;
        self.shown = Some(shown);
        if let Some(window) = self.edits_next.take() {
            self.begin_editing(window, cx);
        }
        cx.notify();
    }

    fn fail(&mut self, error: Arc<ViewError>, cx: &mut Context<Self>) {
        log::debug!("a file cannot be shown: {error}");
        self.playing = None;
        self.clip = None;
        self.late = None;
        self.shown = None;
        self.state = State::Failed(error);
        cx.notify();
    }

    // What can be done

    fn turn(&mut self, by: Turn, cx: &mut Context<Self>) {
        let has_picture = self.shown.is_some() || self.clip.is_some();
        let Some(current) = self.current.clone().filter(|_| has_picture) else {
            return;
        };
        let turn = self.turn_of(&current.source).then(by);
        self.turns.retain(|(other, _)| *other != current.source);
        if turn != Turn::NONE {
            self.turns.push((current.source, turn));
        }
        if self.clip.is_some() {
            self.turn_clip(turn, cx);
        } else if self.playing.is_some() {
            self.placement.turn(by);
            self.turn_animation(turn, cx);
        } else {
            self.turn_shown(cx);
        }
    }

    /// Turns the picture that is shown to where the user wants it, on a thread. Until then it stays as it is.
    fn turn_shown(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        let Some(source) = self.current.as_ref().map(|current| current.source.clone()) else {
            return;
        };
        let wanted = self.turn_of(&source);
        let held = self.held.iter().find(|held| held.source == source);
        let Some(Held {
            turn,
            ready: Ok(Ready::Still(shown)),
            ..
        }) = held
        else {
            return;
        };
        let by = turn.until(wanted);
        // One after the other: at its end this looks whether that was enough.
        if by == Turn::NONE || self.turning.is_some() {
            return;
        }
        let shown = shown.clone();
        let work = cx.background_spawn(async move { Arc::new(turned(&shown, by)) });
        self.turning = Some(cx.spawn(async move |this, cx| {
            let shown = work.await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                this.turning = None;
                if let Some(held) = this.held.iter_mut().find(|held| held.source == source) {
                    held.turn = held.turn.then(by);
                    held.ready = Ok(Ready::Still(shown.clone()));
                }
                this.placement.turn(by);
                this.show(shown, cx);
                this.turn_shown(cx);
            });
        }));
    }

    /// Begins to edit the picture, once it is there.
    pub(crate) fn edit_when_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.perform(Act::Edit, window, cx);
    }

    /// Does it, whoever asked for it.
    pub fn perform(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        let is_editing = self.is_editing();
        if is_editing && self.is_for_viewing(act) {
            return;
        }
        match act {
            Act::Edit if matches!(self.state, State::Loading { .. }) => {
                self.edits_next = Some(window.window_handle());
            }
            Act::Edit => self.begin_editing(window.window_handle(), cx),
            Act::Editor(act) => self.perform_edit(act, window, cx),
            Act::StopEditing => self.stop_editing(cx),
            Act::Versions => {
                self.has_list = !self.has_list && self.has_versions();
                let list = self.has_list;
                let focus = if list { &self.list.focus } else { &self.focus };
                focus.focus(window, cx);
                cx.notify();
            }
            Act::Go(goal) => self.go(goal, cx),
            Act::Sideways(way) if self.nudge((way, 0), cx) => {}
            Act::Up(way) if self.nudge((0, -way), cx) => {}
            Act::Sideways(way) => {
                if !self.pan_step((-way, 0), cx) && !is_editing {
                    let goal = if way > 0 { Goal::Next } else { Goal::Previous };
                    self.go(goal, cx);
                }
            }
            Act::Up(way) => {
                self.pan_step((0, way), cx);
            }
            Act::Open => self.choose(cx),
            Act::Copy if self.editing.is_some() => self.copy_edited(cx),
            Act::Copy => self.copy(cx),
            Act::CopyPath => {
                if let Some(file) = self.file() {
                    copy_text(file.display().to_string(), cx);
                    self.say("Path copied", cx);
                }
            }
            Act::ShowInFolder => self.show_in_folder(cx),
            Act::SaveFrame => self.save_frame(window, cx),
            Act::AddToSoundboard => self.add_to_soundboard(cx),
            Act::Rename => self.ask_new_name(window, cx),
            Act::Delete => self.delete(window, cx),
            Act::Undo => self.take_back(window, cx),
            Act::OpenInMedia => self.open_in_media(cx),
            Act::Read(wanted) => {
                let entry = self.current.as_ref().and_then(|current| current.entry);
                let source = match (entry, self.file()) {
                    (Some(entry), _) => ScanSource::Entry(entry),
                    (None, Some(file)) => ScanSource::File(Some(file.to_owned())),
                    (None, None) => return,
                };
                scan::begin(ScanJob::of(wanted, source), cx);
            }
            Act::Zoom(is_larger) => self.zoom_step(is_larger, cx),
            Act::Fit => self.zoom_to(Zoom::Fit, cx),
            Act::FullSize => self.zoom_to(Zoom::At(1.0), cx),
            Act::Turn(quarters) if is_editing => {
                self.turn_edited(Turn::quarters(quarters.into()), cx);
            }
            Act::Turn(quarters) => self.turn(Turn::quarters(quarters.into()), cx),
            Act::Again => {
                if let Some(current) = self.current.clone() {
                    self.go_to(current, cx);
                }
            }
            Act::Clip(press) => {
                self.press_clip(press, false, window, cx);
            }
            Act::Sound(at) => {
                if let Some(clip) = &self.clip {
                    clip.player
                        .update(cx, |player, cx| player.choose_sound(at, cx));
                }
            }
            Act::Play => self.toggle_playing(cx),
            Act::Loop if self.clip.is_some() => {
                self.loops = !self.loops;
                let loops = self.loops;
                if let Some(clip) = &self.clip {
                    clip.player
                        .update(cx, |player, cx| player.set_looping(loops, cx));
                }
                self.say(if loops { "Loop on" } else { "Loop off" }, cx);
            }
            Act::Loop => {
                if let Some(playing) = &mut self.playing {
                    playing.is_looping = !playing.is_looping;
                    let is_looping = playing.is_looping;
                    self.say(if is_looping { "Loop on" } else { "Loop off" }, cx);
                }
            }
            Act::Frame(by) => self.step_animation(by.into(), cx),
            Act::FullScreen => {
                // The desktop says whether it does it; see `render`.
                window.toggle_fullscreen();
                self.wake_bar(cx);
            }
            Act::OpenDeck => Services::global(cx).request(Request::ShowWindow),
            Act::Back if self.is_cropping() => {
                self.perform_edit(EditAct::Cancel, window, cx);
            }
            Act::Back if self.let_go_of_marks(cx) => {}
            Act::Back if self.has_list && self.has_versions() && !is_editing => {
                self.perform(Act::Versions, window, cx);
            }
            Act::Back if self.is_full => window.toggle_fullscreen(),
            Act::Back if is_editing => self.stop_editing(cx),
            Act::Back | Act::Close if self.would_lose_drawing() => {
                let view = cx.weak_entity();
                let text = "What you changed about this picture is neither copied nor saved.";
                confirm(
                    "Close without it?",
                    text,
                    "Close",
                    window,
                    cx,
                    move |_, cx| {
                        // Fails when the viewer is gone.
                        let _ = view.update(cx, |_, cx| cx.emit(ViewerEvent::Close));
                    },
                );
            }
            Act::Back | Act::Close => {
                // What is changed is written down now, and not when the window is gone.
                self.editing = None;
                self.clip_editing = None;
                cx.emit(ViewerEvent::Close);
            }
        }
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let answer = choose(cx).await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| match answer {
                Ok(items) if items.is_empty() => {}
                Ok(items) => this.open(items, cx),
                Err(problem) => this.say(problem, cx),
            });
        })
        .detach();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.clip.is_some() {
            return self.copy_from_video(cx);
        }
        let shown = self.shown.clone();
        let Some(shown) = shown.filter(|_| matches!(self.state, State::Picture)) else {
            return;
        };
        let png = cx.background_spawn(async move { Ok(png_of(&shown)?) });
        self.copy_png(png, None, cx);
    }

    /// Copies a picture once it is ready. `told` is what is said then, and what else can be done.
    fn copy_png(
        &self,
        png: Task<Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>>>,
        told: Option<(&'static str, (&'static str, Act))>,
        cx: &mut Context<Self>,
    ) {
        let copying = Services::global(cx).copying.clone();
        let copy = cx.background_spawn(async move {
            let png = png.await.map_err(|error| error.to_string())?;
            if copying.takes_pictures() {
                copying.copy(&Content::new().with(PNG, png)).map(|()| None)
            } else {
                Ok(Some(png))
            }
        });
        let view = cx.weak_entity();
        // The window may be closed before it is there, and the process would end with it.
        let done = async move |cx: &mut AsyncApp| {
            let copied = copy.await;
            cx.update(|cx| {
                let (words, time) = match copied {
                    Ok(png) => {
                        if let Some(png) = png {
                            let picture = Image::from_bytes(ImageFormat::Png, png);
                            cx.write_to_clipboard(ClipboardItem::new_image(&picture));
                        }
                        ("Copied".to_owned(), NOTE)
                    }
                    Err(error) => {
                        log::warn!("a picture was not copied: {error}");
                        let why = sentence(&error);
                        (format!("The picture could not be copied. {why}"), LONG_NOTE)
                    }
                };
                // Fails when the viewer is gone.
                let _ = view.update(cx, |view, cx| match told.filter(|_| time == NOTE) {
                    Some((words, button)) => view.say_with(words, button, cx),
                    None => view.say_for(words, time, cx),
                });
            });
        };
        shell::spawn_unseen(done, cx);
    }

    /// The name of the folder of the recording that has the file, if the page Media lists it.
    fn listed_recording(&self, cx: &App) -> Option<String> {
        let folder = self.known()?.recording.as_ref()?;
        let settings: RecorderSettings = Services::global(cx).settings.get();
        let is_listed = is_same_file(folder.parent()?, &settings.output_folder());
        is_listed.then(|| folder.file_name()?.to_str().map(str::to_owned))?
    }

    fn open_in_media(&mut self, cx: &mut Context<Self>) {
        if let Some(name) = self.listed_recording(cx) {
            Services::global(cx).request(Request::OpenAt {
                page: MediaPage::ID.to_owned(),
                part: format!("{TAKE_PART}{name}"),
            });
        }
    }

    /// Puts the sound onto the board that is open on the page Soundboard, which gets a copy of it.
    fn add_to_soundboard(&mut self, cx: &mut Context<Self>) {
        match self.file().map(Path::to_str) {
            Some(Some(name)) => Services::global(cx).request(Request::OpenAt {
                page: SoundboardPage::ID.to_owned(),
                part: format!("{ADD_PART}{name}"),
            }),
            Some(None) => self.say("Not added. Rename the file first", cx),
            None => {}
        }
    }

    fn show_in_folder(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file().map(Path::to_owned) else {
            return;
        };
        let opener = Services::global(cx).finder.opener().clone();
        let show = cx.background_spawn(async move { opener.reveal_path(&file) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = show.await {
                log::warn!("a folder was not shown: {}", without_path(&error));
                // Fails when the viewer is gone.
                let _ = this.update(cx, |this, cx| {
                    this.say("The folder could not be shown", cx);
                });
            }
        })
        .detach();
    }

    /// Says something for a moment.
    fn say(&mut self, words: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.say_for(words, NOTE, cx);
    }

    fn say_for(&mut self, words: impl Into<SharedString>, time: Duration, cx: &mut Context<Self>) {
        self.put_note(words.into(), time, None, cx);
    }

    /// The same about something that can be taken back.
    fn say_with_undo(&mut self, words: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.put_note(words.into(), UNDO_NOTE, Some(("Undo", Act::Undo)), cx);
    }

    /// The same with something else to do about it.
    fn say_with(
        &mut self,
        words: impl Into<SharedString>,
        button: (&'static str, Act),
        cx: &mut Context<Self>,
    ) {
        self.put_note(words.into(), UNDO_NOTE, Some(button), cx);
    }

    fn put_note(
        &mut self,
        words: SharedString,
        time: Duration,
        button: Option<(&'static str, Act)>,
        cx: &mut Context<Self>,
    ) {
        let ends = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                this.note = None;
                cx.notify();
            });
        });
        self.note = Some(Note {
            words,
            button,
            _ends: ends,
        });
        cx.notify();
    }

    // What is shown

    /// The picture is not in the clipboard history any more.
    fn forget_entry(&mut self, entry: EntryId) {
        if let Files::Given(items) = &mut self.files {
            for item in items.iter_mut().filter(|item| item.entry == Some(entry)) {
                item.entry = None;
            }
        }
        if let Some(current) = &mut self.current {
            current.entry = current.entry.filter(|own| *own != entry);
        }
    }

    /// The file that is shown, unless it is a picture in memory.
    pub fn file(&self) -> Option<&Path> {
        self.current.as_ref()?.source.file()
    }

    fn is_gone(&self) -> bool {
        let State::Failed(error) = &self.state else {
            return false;
        };
        matches!(**error, ViewError::Picture(PictureError::Gone))
    }

    fn name(&self) -> Option<SharedString> {
        let current = self.current.as_ref()?;
        Some(current.source.name().into())
    }

    /// What the window says that it shows: "photo v2.jpg", and what that is a version of.
    pub fn title(&self) -> Option<SharedString> {
        let name = self.name()?;
        let known = self.known();
        let has_draft = known.is_some_and(|known| known.has_draft);
        let unsaved = has_draft.then_some(edit::UNSAVED);
        let version = known.filter(|known| known.version.is_some());
        let original = version.and_then(|known| known.doc.as_ref());
        let original = original.map(|doc| names::shown(&doc.path.0));
        let about = match (original, unsaved) {
            (Some(original), Some(unsaved)) => format!("a version of {original}. {unsaved}"),
            (Some(original), None) => format!("a version of {original}"),
            (None, Some(unsaved)) => unsaved.to_owned(),
            (None, None) => return Some(name),
        };
        Some(format!("{name} \u{2013} {about}").into())
    }

    /// Whether this window is for these things, so that they need no other one.
    pub fn is_showing(&self, items: &[Item]) -> bool {
        match items {
            [] => self.current.is_none(),
            [item] => self.current.as_ref() == Some(item),
            items => matches!(&self.files, Files::Given(own) if own == items),
        }
    }

    /// The size of the picture that is shown, in its own pixels.
    pub fn picture_size(&self) -> Option<(u32, u32)> {
        let shown = self.picture_seen()?;
        matches!(self.state, State::Picture).then_some(shown.size)
    }

    /// Whether something is being read, for this file or for its neighbors.
    pub fn is_reading(&self) -> bool {
        let is_reading = !self.running.is_empty() || self.turning.is_some() || self.is_opening();
        is_reading || self.is_drawing_changes()
    }

    /// Whether the file that was asked for is still being read.
    pub(crate) fn is_opening(&self) -> bool {
        matches!(self.state, State::Loading { .. })
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // While a menu is open its keys are for it.
        if window
            .context_stack()
            .iter()
            .any(|it| it.contains("PopupMenu"))
        {
            return;
        }
        let is_ours = self.focus.is_focused(window);
        // On a button these press that button, and nothing else.
        if !is_ours && matches!(&*event.keystroke.key, "space" | "enter") {
            let modifiers = event.keystroke.modifiers;
            if !(modifiers.secondary(cx) || modifiers.control || modifiers.alt) {
                return;
            }
        }
        if self.is_in_fields(window, cx) {
            let modifiers = event.keystroke.modifiers;
            if crate::builtin_keys::LEAVE_VIEWER.pressed(&event.keystroke) {
                self.focus.focus(window, cx);
                cx.stop_propagation();
                return;
            }
            // What is typed is for the field.
            if !(modifiers.secondary(cx) || modifiers.control || modifiers.alt) {
                return;
            }
        }
        if self.clip_editing.is_some() {
            return self.on_key_of_clip(event, window, cx);
        }
        let now = match (&self.clip, &self.playing) {
            _ if self.editing.is_some() => When::Editing,
            (Some(_), _) => When::Clip,
            (None, Some(playing)) if playing.moves() => When::Animation,
            _ => When::Still,
        };
        if now == When::Clip
            && let Some(press) = press_for_file(&event.keystroke)
        {
            cx.stop_propagation();
            self.wake_bar(cx);
            self.press_clip(press, event.is_held, window, cx);
            return;
        }
        let Some(act) = keys::pressed(&event.keystroke, now) else {
            return;
        };
        cx.stop_propagation();
        // These go back and forth, so they do it once while a key is held.
        let is_once = matches!(
            act,
            Act::FullScreen
                | Act::Play
                | Act::Loop
                | Act::Open
                | Act::Copy
                | Act::CopyPath
                | Act::ShowInFolder
                | Act::Rename
                // Or a key that is held would delete the whole folder.
                | Act::Delete
                | Act::Undo
                | Act::Edit
                | Act::Editor(
                    EditAct::Crop
                        | EditAct::Apply
                        | EditAct::Mark(_)
                        | EditAct::Save(_)
                )
                | Act::Back
                | Act::Close
        );
        if !(is_once && event.is_held) {
            self.perform(act, window, cx);
        }
    }

    /// While a video or a sound is edited, the keys of the player come first.
    fn on_key_of_clip(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(player) = self.clip.as_ref().map(|clip| clip.player.clone()) else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        let is_plain = !(modifiers.secondary(cx) || modifiers.control || modifiers.alt);
        let is_typed = player.read(cx).is_typed_in(window, cx);
        let is_done = player.update(cx, |player, cx| player.take_key(event, window, cx));
        if is_done || is_typed && is_plain {
            return;
        }
        let Some(act) = keys::pressed(&event.keystroke, When::EditingClip) else {
            return;
        };
        cx.stop_propagation();
        if !event.is_held || matches!(act, Act::Turn(_)) {
            self.perform(act, window, cx);
        }
    }

    fn render_title(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let editor = self.render_edit_buttons(cx);
        let edited = self.render_edit_name(cx);
        let tokens = cx.tokens();
        let name = self.title();
        let place = self.position().filter(|_| self.count() > 1);
        let place = place.map(|at| format!("{at} of {}", self.count()));
        let view = cx.entity();
        let more = Button::new("viewer-menu")
            .ghost()
            .small()
            .icon(icon("ellipsis", 14.0, tokens.text_secondary))
            .tooltip("Actions")
            .accessibility_label("Actions")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                menu::fill(&view, menu, window, cx)
            });
        let is_editing = self.is_editing();
        let edit = self.edit_offer().filter(|_| !is_editing).map(|offer| {
            let act = offer.act;
            let about = offer.why_not.clone();
            Button::new("edit-picture")
                .ghost()
                .small()
                .named(offer.title)
                .disabled(offer.why_not.is_some())
                .tooltip(about.unwrap_or_else(|| keys::hint("Edit", act, cx).into()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.perform(act, window, cx);
                }))
        });
        let versions = (self.has_versions() && !is_editing).then(|| {
            Button::new("show-versions")
                .ghost()
                .small()
                .named("Versions")
                .toggled(self.has_list)
                .selected(self.has_list)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.perform(Act::Versions, window, cx);
                }))
        });
        TitleBar::new()
            .on_close_window(cx.listener(|this, _, window, cx| {
                this.perform(Act::Close, window, cx);
            }))
            .bg(tokens.window.opacity(0.0))
            .border_color(tokens.separator)
            .child(match edited {
                Some(edited) => edited,
                None => div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .text_size(u(text::BODY))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name.unwrap_or_else(|| deck_core::APP_NAME.into())),
                    )
                    .children(place.map(|place| {
                        div()
                            .flex_none()
                            .text_color(tokens.text_secondary)
                            .child(place)
                    }))
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_none()
                    .px(u(4.0))
                    // The bar moves the window.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .children(versions)
                    .children(edit)
                    .children(editor)
                    .child(more),
            )
    }
}

impl Render for ViewerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The desktop, too, can begin and end it.
        self.is_full = window.is_fullscreen();
        let title = self.name().unwrap_or_else(|| deck_core::APP_NAME.into());
        if self.titled.as_ref() != Some(&title) {
            window.set_window_title(&title);
            self.titled = Some(title);
        }
        let color = cx.tokens().text;
        if let Some(act) = self.wants_save.take() {
            // Drawing goes first, and then the question may open.
            cx.defer_in(window, move |this, window, cx| {
                this.perform(Act::Editor(EditAct::Save(act)), window, cx);
            });
        }
        let stage = self.render_stage(window, cx).into_any_element();
        let below = self.render_clip_editor(&cx.entity(), cx);
        let is_editing = self.is_editing();
        let panel = match self.render_edit_panel(window, cx) {
            Some(panel) => Some(panel),
            None if self.has_list && self.has_versions() => Some(self.render_versions(window, cx)),
            None => None,
        };
        let stage = match panel {
            Some(panel) => Self::beside(stage, panel, is_editing, window, cx),
            None => stage,
        };
        div()
            .id("viewer")
            .key_context("Viewer")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .entry_menus(&self.menu_focus)
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.pointer_moved(event.position, cx);
            }))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let is_over = event.bounds.contains(&event.event.position);
                    if std::mem::replace(&mut this.is_target, is_over) != is_over {
                        cx.notify();
                    }
                }),
            )
            // They left the window, about which no move tells.
            .on_file_drop_exit(cx.listener(|this, _, _, cx| {
                this.is_target = false;
                cx.notify();
            }))
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.is_target = false;
                let job = ViewJob::of_files(files.paths().iter().cloned());
                this.open(job.items, cx);
                this.focus.focus(window, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(color)
            .when(!self.is_full || is_editing, |this| {
                this.child(self.render_title(cx))
            })
            .child(stage)
            .children(below)
    }
}

/// Lets the user choose what to look at. Nothing if they have changed their mind.
async fn choose(cx: &mut AsyncApp) -> Result<Vec<Item>, String> {
    let files = scan::source::choose_files(true, "Open", cx).await?;
    Ok(ViewJob::of_files(files).items)
}

/// Lets the user choose what to look at, and opens a viewer with it.
pub(crate) fn choose_and_open(cx: &mut App) {
    let ask = async move |cx: &mut AsyncApp| {
        let answer = choose(cx).await;
        cx.update(|cx| {
            let services = Services::global(cx);
            match answer {
                Ok(items) if items.is_empty() => {}
                Ok(items) => services.request(Request::View(ViewJob {
                    items,
                    edits: false,
                    activation: None,
                })),
                Err(problem) => services.notify.error(problem, ""),
            }
        });
    };
    shell::spawn_unseen(ask, cx);
}

/// Opens a viewer with a picture of the clipboard history, which may be edited at once.
pub(crate) fn open_entry(entry: Arc<Entry>, edits: bool, cx: &mut App) {
    let services = Services::global(cx).clone();
    let read = move || {
        let source = if entry.kind == Kind::Image {
            let picture = services.clipboard.engine().map_err(|it| it.to_string());
            let picture = picture.and_then(|it| it.image(&entry).map_err(|it| it.to_string()));
            match picture {
                Ok(Some(data)) => Source::Memory {
                    name: "Copied picture".to_owned(),
                    data,
                },
                Ok(None) => return,
                Err(error) => {
                    return services
                        .notify
                        .error("The picture could not be opened", error);
                }
            }
        } else {
            // One path on each line, and there is one.
            Source::File(entry.text.lines().next().unwrap_or_default().into())
        };
        let entry = matches!(source, Source::Memory { .. }).then_some(entry.id);
        services.request(Request::View(ViewJob {
            items: vec![Item { source, entry }],
            edits,
            activation: None,
        }));
    };
    cx.background_spawn(async move { read() }).detach();
}

/// Why something was not opened, without its name, which is nobody's business in a log.
fn without_path(error: &OpenError) -> String {
    match error {
        OpenError::Refused { reason, .. } => reason.clone(),
        OpenError::Missing(_) => "it does not exist".to_owned(),
        error => error.to_string(),
    }
}

/// Brings a viewer to the front.
pub(crate) fn bring_to_front(window: &mut Window, token: Option<&str>) {
    window.activate_window();
    if let Some(token) = token {
        activation::activate(window, token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_folder_that_is_not_shown_is_not_named_in_the_log() {
        let refused = OpenError::Refused {
            target: "/home/you/a.png".into(),
            reason: "nothing opens it".into(),
        };
        assert_eq!(without_path(&refused), "nothing opens it");
        let missing = OpenError::Missing("/home/you/a.png".into());
        assert!(!without_path(&missing).contains("/home/you"));
    }
}
