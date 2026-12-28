//! The window in which a song is recognized; see [`SongView`]. How it looks is in [`super::render`].

use super::actions::{Act, Item, items};
use super::source::{SourceButton, SourceChosen};
use crate::pages::settings;
use crate::services::{Began, Cover, Request, Services, SongNews, SongState, songs};
use crate::system::permissions;
use crate::{bridge, builtin_keys};
use deck_core::media::SourceKind;
use deck_macos::Permission;
use deck_songs::{Song, SongSettings};
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::*;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many bars show how loud it was.
pub(super) const BARS: usize = 48;
/// How long one of them collects.
const BAR: Duration = Duration::from_millis(60);
/// What counts as silence, in dBFS.
const FLOOR: f32 = -60.0;

/// What the window around it needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongEvent {
    /// The user is done; close the window.
    Dismiss,
}

/// Asks whether songs may be recognized, listens, and shows the song.
pub struct SongView {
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
}

impl EventEmitter<SongEvent> for SongView {}

impl SongView {
    /// Shows what is going on, from now on.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let songs = Services::global(cx).songs.clone();
        let source = cx.new(|cx| SourceButton::new(songs.source(), cx));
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
        Self {
            state: songs.state(),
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
        let begins = |state: &SongState| matches!(state, SongState::Running(_));
        if begins(&state) && !begins(&self.state) {
            self.levels.clear();
            self.scroll = ScrollHandle::new();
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
            Some(song) => Services::global(cx).songs.cover(song),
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
            Act::CopyName => {
                if let Some(song) = self.song() {
                    cx.write_to_clipboard(ClipboardItem::new_string(song.label()));
                    self.said = Some("Copied artist and title".into());
                }
            }
            Act::CopyLink => {
                if let (Some(song), Some(provider)) = (self.song(), self.settings(cx).opens_in()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(provider.link(song)));
                    self.said = Some(format!("Copied the link to {}", provider.name).into());
                }
            }
            Act::ListenAgain => services.songs.listen_to(services.songs.source()),
            Act::TryAgain => {
                services.songs.try_again();
            }
            Act::Providers => {
                settings::focus(songs::PROVIDERS, cx);
                cx.emit(SongEvent::Dismiss);
            }
            Act::Permission => {
                let is_input = self.is_microphone(cx);
                let permission = match is_input {
                    true => Permission::Microphone,
                    false => Permission::SystemAudio,
                };
                permissions::open_settings(permission, cx);
            }
            Act::Diagnostics => {
                services.request(Request::OpenPage("diagnostics".into()));
                cx.emit(SongEvent::Dismiss);
            }
        }
    }

    pub(super) fn is_microphone(&self, cx: &App) -> bool {
        let source = Services::global(cx).songs.source();
        crate::services::Audio::kind_of(&source) == SourceKind::Microphone
    }

    fn open_in(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut offered = self.settings(cx).offered().into_iter();
        let (Some(song), Some(provider)) =
            (self.song(), offered.find(|provider| provider.id == id))
        else {
            return;
        };
        let url = provider.link(song);
        let services = Services::global(cx).clone();
        let finder = services.finder.clone();
        let opened = cx.background_spawn(async move { songs::open(&finder, url) });
        cx.spawn(async move |this, cx| {
            let Err(error) = opened.await else {
                // Fails when the browser took the focus, which closes the window as well.
                let _ = this.update(cx, |_, cx| cx.emit(SongEvent::Dismiss));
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
            // Nothing more to see here.
            _ => cx.emit(SongEvent::Dismiss),
        }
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
            self.stop(cx);
        } else if builtin_keys::SONG_ACTIONS.pressed(key) && self.song().is_some() {
            self.current.dispatch_action(&ShowContextMenu, window, cx);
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
