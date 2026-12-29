//! The window in which a song is recognized; see [`SongView`]. How it looks is in [`super::render`].

use super::actions::{self, Act, Item, items};
use super::morph::{Morph, Spin, size_at};
use super::place::Placement;
use super::source::{SourceButton, SourceChosen};
use crate::bridge;
use crate::builtin_keys::{self, BuiltinKey};
use crate::pages::settings;
use crate::services::{Began, Cover, CoverSize, Request, Services, SongNews, SongState, songs};
use crate::system::permissions;
use crate::theme::{self, Frame};
use deck_macos::Permission;
use deck_songs::{Access, Song, SongSettings, Stage};
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::component::window_paddings;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How many bars show how loud it was.
pub(super) const BARS: usize = 48;
/// How long one of them collects.
const BAR: Duration = Duration::from_millis(60);
/// What counts as silence, in dBFS.
const FLOOR: f32 = -60.0;

/// Where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongPlace {
    /// In a window of its own, which goes as soon as the user went elsewhere from it. It is a small bar while it
    /// listens, and grows into a card for everything else.
    Window,
    /// At the top of the page Songs, which says what is listened to.
    Page,
}

/// What the window or the page around it needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongEvent {
    /// There is nothing to see any longer.
    Dismiss,
    /// The user wants to recognize a song again, from what the page says. Only on the page.
    ListenAgain,
}

/// Asks whether songs may be recognized, listens, and shows the song.
pub struct SongView {
    pub(super) place: SongPlace,
    pub(super) state: SongState,
    /// Which question or recognition that is about.
    turn: u64,
    pub(super) source: Entity<SourceButton>,
    /// How loud it was, from 0 to 1, the latest last.
    pub(super) levels: VecDeque<f32>,
    /// When the last of them began.
    bar: Option<Instant>,
    /// The picture that was drawn, which the graphics card has as well.
    cover: Option<Arc<RenderImage>>,
    /// Something that did not work.
    pub(super) problem: Option<SharedString>,
    /// Something that was done.
    pub(super) said: Option<SharedString>,
    pub(super) focus: FocusHandle,
    /// Where the menu of the song opens. It never has the keyboard.
    pub(super) current: FocusHandle,
    pub(super) scroll: ScrollHandle,
    /// Between the bar and the card. Only in the window.
    pub(super) morph: Morph,
    pub(super) spin: Spin,
    /// What was or is being done, also for the bar that is on its way out.
    pub(super) stage: Stage,
    /// Whether the disk becomes the cover, or the other way round.
    pub(super) is_cover: bool,
    /// Where the cover is in the window, once it was laid out, and where the content of the window begins.
    pub(super) cover_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) begins_at: Rc<Cell<Point<Pixels>>>,
    /// The size that the window has or was asked to have.
    pub(super) size: Size<Pixels>,
    /// Where the window is. Only in the window.
    pub(super) placement: Placement,
    /// What draws nothing around a window that is a layer, and puts the blur behind what is in it.
    pub(super) frame: Option<Entity<Frame>>,
    /// The button of the mouse went down on something that uses it.
    pub(super) is_control_pressed: bool,
}

impl EventEmitter<SongEvent> for SongView {}

/// What the user has to allow on macOS.
pub(super) fn permission(access: Access) -> Permission {
    match access {
        Access::Input => Permission::Microphone,
        Access::OtherApps => Permission::SystemAudio,
    }
}

impl SongView {
    /// Shows what is going on, from now on.
    pub fn new(place: SongPlace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let songs = Services::global(cx).songs.clone();
        let source = cx.new(|cx| {
            let button = SourceButton::new(songs.source(), cx);
            match place {
                SongPlace::Window => button.narrow(),
                SongPlace::Page => button,
            }
        });
        cx.subscribe_in(&source, window, |this, _, SourceChosen(id), window, cx| {
            Services::global(cx).songs.listen_to(id.clone());
            this.focus(window, cx);
        })
        .detach();
        bridge::deliver(songs.subscribe(), cx, |this: &mut Self, news, cx| {
            if news.contains(&SongNews::Changed) {
                this.look(cx);
            }
            cx.notify();
        })
        .detach();
        bridge::deliver(songs.levels(), cx, |this: &mut Self, _, cx| {
            this.hear(Services::global(cx).songs.level(), Instant::now());
            cx.notify();
        })
        .detach();
        cx.on_release(|this, cx| {
            if let Some(cover) = this.cover.take() {
                cx.drop_image(cover, None);
            }
            Services::global(cx).songs.leave(this.turn);
        })
        .detach();
        let state = songs.state();
        let running = match state {
            SongState::Running(stage) => Some(stage),
            _ => None,
        };
        let mut spin = Spin::default();
        if running.is_some() {
            spin.start(cx.background_executor().now());
        }
        Self {
            place,
            state,
            turn: songs.turn(),
            source,
            levels: VecDeque::with_capacity(BARS),
            bar: None,
            cover: None,
            problem: None,
            said: None,
            focus: cx.focus_handle(),
            current: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            morph: Morph::at(if running.is_some() { 0.0 } else { 1.0 }),
            spin,
            stage: running.unwrap_or(Stage::Opening),
            is_cover: false,
            cover_at: Rc::default(),
            begins_at: Rc::default(),
            size: window.viewport_size(),
            placement: Placement::new(),
            frame: None,
            is_control_pressed: false,
        }
    }

    /// Gives it the keyboard.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// What it shows.
    pub fn state(&self) -> &SongState {
        &self.state
    }

    /// Looks at what is going on now.
    fn look(&mut self, cx: &mut Context<Self>) {
        let songs = Services::global(cx).songs.clone();
        let state = songs.state();
        let now = cx.background_executor().now();
        let runs = |state: &SongState| matches!(state, SongState::Running(_));
        let has_song = |state: &SongState| matches!(state, SongState::Found(_));
        match (runs(&self.state), runs(&state)) {
            (false, true) => {
                self.levels.clear();
                self.scroll = ScrollHandle::new();
                self.is_cover = has_song(&self.state);
                self.spin.start(now);
            }
            (true, false) => {
                self.is_cover = has_song(&state);
                self.spin.stop(now);
            }
            _ => {}
        }
        if let SongState::Running(stage) = state {
            self.stage = stage;
        }
        // One that closes stays as it is.
        if state != SongState::Idle {
            let share = if runs(&state) { 0.0 } else { 1.0 };
            self.morph.go_to(share, now, !cx.reduce_motion());
        }
        if state != self.state {
            (self.problem, self.said) = (None, None);
        }
        self.state = state;
        self.turn = songs.turn();
        let source = songs.source();
        self.source
            .update(cx, |button, cx| button.set_chosen(source, cx));
        if self.state == SongState::Idle {
            cx.emit(SongEvent::Dismiss);
        }
    }

    /// How much of the card there is now. It makes the window as large as that, and sees to the next frame
    /// while something moves.
    pub(super) fn share(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        let now = cx.background_executor().now();
        let end = self.morph.end();
        let share = match cx.reduce_motion() {
            true => end,
            false => self.morph.share(now),
        };
        if !cx.reduce_motion() && (share != end || matches!(self.state, SongState::Running(_))) {
            window.request_animation_frame();
        }
        if self.is_on_layer() {
            // The window always has the size of the screen.
            return share;
        }
        // The shadow is a part of the window where the application draws it.
        let around = window_paddings(window);
        let around = size(around.left + around.right, around.top + around.bottom);
        let wanted = theme::window_size(size_at(share), cx) + around;
        if wanted != self.size {
            self.size = wanted;
            // Not while it is being drawn.
            let this = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                window.resize(wanted);
                // Fails when the window is closing.
                let _ = this.update(cx, |this, _| this.put_on_desktop(wanted - around, window));
            });
        }
        if share == end {
            // Whatever size the desktop gave it.
            return end;
        }
        // The desktop is a moment behind. What is drawn waits for it, or the disk would be outside of the window.
        let height = |share| theme::window_size(size_at(share), cx).height;
        let (bar, card) = (height(0.0), height(1.0));
        let there = (window.viewport_size().height - around.height - bar) / (card - bar);
        match end > 0.5 {
            true => share.min(there.max(0.0)),
            false => share.max(there.min(1.0)),
        }
    }

    fn hear(&mut self, level: f32, now: Instant) {
        let level = ((level - FLOOR) / -FLOOR).clamp(0.0, 1.0);
        match (self.bar, self.levels.back_mut()) {
            (Some(begun), Some(last)) if now.saturating_duration_since(begun) < BAR => {
                *last = last.max(level);
            }
            _ => {
                if self.levels.len() == BARS {
                    self.levels.pop_front();
                }
                self.levels.push_back(level);
                self.bar = Some(now);
            }
        }
    }

    pub(super) fn song(&self) -> Option<&Arc<Song>> {
        match &self.state {
            SongState::Found(song) => Some(song),
            _ => None,
        }
    }

    /// The cover of the song.
    pub(super) fn cover(&mut self, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let cover = match self.song() {
            Some(song) => Services::global(cx).songs.cover(song, CoverSize::Large),
            None => Cover::Missing,
        };
        let cover = match cover {
            Cover::Ready(cover) => Some(cover),
            Cover::Loading | Cover::Missing => None,
        };
        let is_other = |old: &Arc<RenderImage>| cover.as_ref().is_none_or(|it| it.id != old.id);
        if let Some(old) = self.cover.take_if(|old| is_other(old)) {
            cx.defer(move |cx| cx.drop_image(old, None));
        }
        self.cover.clone_from(&cover);
        cover
    }

    pub(super) fn settings(&self, cx: &App) -> SongSettings {
        Services::global(cx).settings.get()
    }

    /// What can be done now. The first is what Enter does.
    pub(super) fn items(&self, cx: &App) -> Vec<Item> {
        items(&self.state, &self.settings(cx))
    }

    pub(super) fn perform(&mut self, act: &Act, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        (self.problem, self.said) = (None, None);
        cx.notify();
        match act {
            Act::OpenIn(id) => self.open_in(id, cx),
            Act::CopyName | Act::CopyLink => {
                let song = self.song().cloned();
                let said = song.and_then(|song| actions::copy(&song, act, cx));
                self.said = said.map(Into::into);
            }
            Act::ListenAgain => match self.place {
                SongPlace::Window => services.songs.listen_to(services.songs.source()),
                // It has the button that says what is listened to.
                SongPlace::Page => cx.emit(SongEvent::ListenAgain),
            },
            Act::TryAgain => {
                services.songs.try_again();
            }
            Act::Providers => {
                settings::focus(songs::PROVIDERS, cx);
                self.close_window(cx);
            }
            Act::Permission(access) => permissions::open_settings(permission(*access), cx),
            Act::Diagnostics => {
                services.request(Request::OpenPage("diagnostics".into()));
                self.close_window(cx);
            }
            // The song is not an entry of a list here.
            Act::Remove => {}
        }
    }

    fn open_in(&mut self, id: &str, cx: &mut Context<Self>) {
        let opened = self.song().and_then(|song| actions::open(song, id, cx));
        let Some(opened) = opened else {
            return;
        };
        let services = Services::global(cx).clone();
        cx.spawn(async move |this, cx| {
            let Err(error) = opened.await else {
                // Fails when the user closed it meanwhile.
                let _ = this.update(cx, |this, cx| this.close_window(cx));
                return;
            };
            let problem = format!("The song could not be opened. {error}");
            let shown = this.update(cx, |this, cx| {
                this.problem = Some(problem.into());
                cx.notify();
            });
            if shown.is_err() {
                services.notify.error("The song could not be opened", error);
            }
        })
        .detach();
    }

    /// What the user says to the question.
    pub(super) fn answer(&mut self, is_yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        match Services::global(cx).songs.answer(is_yes) {
            Some(Began::Show) => self.focus(window, cx),
            // The page goes on showing it.
            Some(_) if self.place == SongPlace::Page => self.focus(window, cx),
            // Nothing more to see here.
            _ => cx.emit(SongEvent::Dismiss),
        }
    }

    /// Something was done that ends the use of the window. On the page the song stays.
    fn close_window(&self, cx: &mut Context<Self>) {
        if self.place == SongPlace::Window {
            cx.emit(SongEvent::Dismiss);
        }
    }

    /// The keys that open the menu of the song.
    pub(super) fn actions_key(&self) -> &'static BuiltinKey {
        match self.place {
            SongPlace::Window => &builtin_keys::SONG_ACTIONS,
            SongPlace::Page => &builtin_keys::SONG_PAGE_ACTIONS,
        }
    }

    /// Whether the keyboard is in it.
    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Opens the menu of the song. False if there is no song.
    pub fn open_menu(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let has_song = self.song().is_some();
        if has_song {
            self.current.dispatch_action(&ShowContextMenu, window, cx);
        }
        has_song
    }

    /// Ends everything.
    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        Services::global(cx).songs.cancel();
        cx.emit(SongEvent::Dismiss);
    }

    pub(super) fn key_pressed(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The list has keys of its own.
        if self.source.read(cx).is_open() {
            return;
        }
        let key = &event.keystroke;
        // Enter presses a button that has the keyboard. The question needs one of its buttons: an Enter
        // that was meant for something else is no yes.
        let is_ours = self.focus.is_focused(window);
        if builtin_keys::CLOSE_SONG.pressed(key) {
            // One that is held down was for a window above this one, which is gone.
            if !event.is_held {
                self.stop(cx);
            }
        } else if self.actions_key().pressed(key) && self.song().is_some() {
            self.current.dispatch_action(&ShowContextMenu, window, cx);
        } else if self.move_with(key, window, cx) {
            // It is done.
        } else {
            let items = self.items(cx);
            let item = (items.iter()).find(|item| item.key.is_some_and(|it| it.pressed(key)));
            // Where Enter listens again, the other key does so, too.
            let again = || items.iter().find(|item| item.act == Act::ListenAgain);
            let item = item.or_else(|| again().filter(|_| builtin_keys::LISTEN_AGAIN.pressed(key)));
            let Some(item) = item.filter(|_| is_ours || key.modifiers.secondary(cx)) else {
                return;
            };
            self.perform(&item.act.clone(), cx);
        }
        cx.stop_propagation();
    }
}

impl Focusable for SongView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
