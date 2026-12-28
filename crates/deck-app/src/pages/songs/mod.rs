//! The page Songs: the songs that were recognized, and recognizing another one.
//!
//! What goes on is at the top, in the same [`SongView`] as in the window that opens elsewhere: the question,
//! the listening, the song. Without the page in front, that window or a notification shows it; see
//! [`crate::songs`]. The view goes when the page does, and a recognition goes on without it.
//!
//! What a song offers is in [`actions::of_entry`], for the menus, the buttons and the keys. The history and
//! the covers belong to [`crate::services::Songs`].

mod list;

use super::{Page, settings};
use crate::builtin_keys;
use crate::services::{
    Cover, CoverSize, Level, Notice, ServiceError, ServiceId, Services, SongJob, SongNews,
    SongState, sentence, songs as service,
};
use crate::shell::{self, page_width};
use crate::songs::actions::{self, Act};
use crate::songs::{self, SongEvent, SongPlace, SongView, SourceButton, SourceChosen, about};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EmptyState, EntryMenu as _, EntryMenus as _, ICON_GAP, PageScaffold, ROW_INSET, Removed,
    SearchField, SectionHeader, Unavailable, UndoBar, Weight, does, icon, page_action, row_frame,
};
use deck_core::flume::Receiver;
use deck_core::settings::Section as _;
use deck_math::SystemClock;
use deck_songs::{EntryId, HistoryEntry, RemovedEntry, SongSettings};
use gpui_kit::base::{TestSupportExt as _, VirtualListScrollHandle, v_virtual_list};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, ShowContextMenu};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use list::{Line, List, heard_from, time_of};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

const CONTEXT: &str = "SongsPage";
/// Below this width, in design pixels, the buttons of the header are icons.
const NARROW: f32 = 640.0;
/// Below this one, a row does not say what the song was heard from.
const TIGHT: f32 = 520.0;
const ROW_HEIGHT: f32 = 56.0;
const COVER: f32 = 40.0;
const LIST_PADDING: f32 = 8.0;
/// The space above a day that is not the first.
const DAY_GAP: f32 = 8.0;
/// How many songs the page keys pass.
const PAGE: isize = 8;
/// How many covers the graphics card keeps before it forgets them all. Those that are seen come back at
/// once.
const MOST_DRAWN: usize = 200;

actions!(
    songs_page,
    [
        /// Puts the cursor in the search field.
        Search,
        /// Recognizes the song that plays.
        Recognize,
        /// Brings back the song that was removed last.
        Undo,
        /// Opens the menu of the song.
        ShowActions,
        /// Ends the listening.
        Stop,
    ]
);

/// The page's view.
pub struct SongsPage {
    list: List,
    search: Entity<InputState>,
    /// What is listened to from here.
    source: Entity<SourceButton>,
    source_in_settings: String,
    /// What goes on, while there is something.
    now: Option<Entity<SongView>>,
    removed: Option<Removed<RemovedEntry>>,
    is_shown: bool,
    list_focus: FocusHandle,
    /// Where the selected song is in the list, for its menu.
    current_row: FocusHandle,
    scroll: VirtualListScrollHandle,
    /// The heights of the lines at the interface scale they were made for.
    sizes: Rc<Vec<Size<Pixels>>>,
    sized_for: Pixels,
    /// The covers that were drawn, which the graphics card has as well.
    covers: HashMap<EntryId, Arc<RenderImage>>,
}

impl Page for SongsPage {
    const ID: &'static str = "songs";
    const TITLE: &'static str = "Songs";
    const ICON: &'static str = "disc-3";

    fn install(cx: &mut App) {
        // The second context beats what a text field does with the keys.
        let field = format!("{CONTEXT} > Input");
        for context in [CONTEXT, &field] {
            let context = Some(context);
            cx.bind_keys([
                builtin_keys::SEARCH_SONGS.bind(Search, context, cx),
                builtin_keys::LISTEN_AGAIN.bind(Recognize, context, cx),
                builtin_keys::SONG_PAGE_ACTIONS.bind(ShowActions, context, cx),
                builtin_keys::CLOSE_SONG.bind(Stop, context, cx),
            ]);
        }
        // The field has an undo of its own.
        cx.bind_keys([builtin_keys::UNDO_SONG.bind(Undo, Some(CONTEXT), cx)]);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let search = SearchField::state("songs", window, cx);
        cx.subscribe_in(&search, window, |this, input, event, window, cx| {
            match event {
                InputEvent::Change => {
                    let query = input.read(cx).value();
                    this.list.search(&query, &SystemClock);
                    this.lines_changed(cx);
                    this.reveal();
                }
                InputEvent::PressEnter { .. } => this.list_focus.focus(window, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            };
        })
        .detach();
        let chosen = services.settings.get::<SongSettings>().source;
        let source = cx.new(|cx| SourceButton::new(chosen.clone(), cx));
        cx.subscribe(&source, |_, source, SourceChosen(id), cx| {
            source.update(cx, |source, cx| source.set_chosen(id.clone(), cx));
            // What is listened to now is the wrong thing.
            let songs = &Services::global(cx).songs;
            if songs.is_running() {
                songs.listen_to(id.clone());
            }
        })
        .detach();
        follow(
            services.songs.subscribe(),
            window,
            cx,
            |this, news, window, cx| {
                if news.contains(&SongNews::History) {
                    this.reload(cx);
                }
                if news.contains(&SongNews::Changed) {
                    this.look(window, cx);
                }
                cx.notify();
            },
        );
        follow(
            services.changes(),
            window,
            cx,
            |this, changed, window, cx| {
                if changed.contains(&ServiceId::Songs) {
                    this.reload(cx);
                    this.look(window, cx);
                }
            },
        );
        follow(
            services.settings.subscribe(),
            window,
            cx,
            |this, changes, _, cx| {
                if (changes.iter()).any(|change| change.section == SongSettings::NAME) {
                    this.settings_changed(cx);
                }
            },
        );
        cx.observe_window_activation(window, |this, window, cx| {
            songs::on_page(cx.entity_id(), this.is_shown, window.is_window_active(), cx);
        })
        .detach();
        let id = cx.entity_id();
        cx.on_release(move |this, cx| {
            songs::on_page(id, false, false, cx);
            for (_, cover) in this.covers.drain() {
                cx.drop_image(cover, None);
            }
        })
        .detach();
        let mut this = Self {
            list: List::default(),
            search,
            source,
            source_in_settings: chosen,
            now: None,
            removed: None,
            is_shown: false,
            list_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            current_row: cx.focus_handle(),
            scroll: VirtualListScrollHandle::new(),
            sizes: Rc::default(),
            sized_for: px(0.0),
            covers: HashMap::new(),
        };
        this.reload(cx);
        this
    }

    fn shown(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_shown = visible;
        songs::on_page(cx.entity_id(), visible, window.is_window_active(), cx);
        match visible {
            true => self.look(window, cx),
            // A recognition goes on, and ends as a notification.
            false => self.now = None,
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.list_focus.clone())
    }
}

/// Calls the handler for what a service reports, for as long as the page lives.
fn follow<M: 'static>(
    receiver: Receiver<M>,
    window: &Window,
    cx: &Context<SongsPage>,
    handler: impl Fn(&mut SongsPage, Vec<M>, &mut Window, &mut Context<SongsPage>) + 'static,
) {
    cx.spawn_in(window, async move |page, cx| {
        while let Ok(first) = receiver.recv_async().await {
            let mut batch = vec![first];
            batch.extend(receiver.try_iter());
            let update = page.update_in(cx, |page, window, cx| handler(page, batch, window, cx));
            if update.is_err() {
                break;
            }
        }
    })
    .detach();
}

impl SongsPage {
    /// What goes on, at the top of the page.
    pub fn now(&self) -> Option<&Entity<SongView>> {
        self.now.as_ref()
    }

    /// The titles of the songs that are shown.
    pub fn titles(&self) -> Vec<String> {
        let entries = (0..self.list.count()).filter_map(|row| self.list.entry(row));
        entries.map(|entry| entry.song.title.clone()).collect()
    }

    /// The selected song.
    pub fn current(&self) -> Option<&HistoryEntry> {
        self.list.current_entry()
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let history = Services::global(cx).songs.history();
        self.list.take(history, &SystemClock);
        self.lines_changed(cx);
    }

    fn lines_changed(&mut self, cx: &mut Context<Self>) {
        self.sized_for = px(0.0);
        cx.notify();
    }

    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let source = Services::global(cx).settings.get::<SongSettings>().source;
        // A change of something else keeps what was chosen here.
        if self.source_in_settings != source {
            self.source_in_settings.clone_from(&source);
            self.source
                .update(cx, |button, cx| button.set_chosen(source, cx));
        }
        cx.notify();
    }

    /// Shows what goes on now, if it is not shown elsewhere.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let songs = Services::global(cx).songs.clone();
        let state = songs.state();
        if matches!(state, SongState::Running(_)) {
            let chosen = songs.source();
            self.source
                .update(cx, |source, cx| source.set_chosen(chosen, cx));
        }
        if state == SongState::Idle {
            self.close_now(window, cx);
        } else if self.now.is_none() && self.is_shown && !shell::shows_songs(cx) {
            let now = cx.new(|cx| SongView::new(SongPlace::Page, window, cx));
            cx.subscribe_in(&now, window, |this, _, event, window, cx| match event {
                SongEvent::Dismiss => this.close_now(window, cx),
                SongEvent::ListenAgain => this.recognize(cx),
            })
            .detach();
            // Nobody loses the field that they type in.
            if !self.search.read(cx).focus_handle(cx).is_focused(window) {
                now.update(cx, |now, cx| now.focus(window, cx));
            }
            self.now = Some(now);
        }
        cx.notify();
    }

    fn close_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(now) = self.now.take()
            && now.read(cx).has_keyboard(window, cx)
        {
            self.list_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Recognizes what plays now, from the source that the page names.
    fn recognize(&mut self, cx: &mut Context<Self>) {
        let source = self.source.read(cx).chosen().to_owned();
        Services::global(cx).songs.recognize(SongJob {
            source: Some(source),
            is_quiet: false,
        });
    }

    // The list.

    /// Brings the selected song into view.
    fn reveal(&self) {
        let row = self.list.current();
        // The first day comes along.
        let line = if row == 0 { 0 } else { self.list.line_of(row) };
        self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
    }

    fn move_by(&mut self, by: isize, cx: &mut Context<Self>) {
        self.list.move_by(by);
        self.reveal();
        cx.notify();
    }

    fn select(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.list.go_to(row);
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    /// Does something with a song of the list.
    fn perform(&mut self, act: &Act, id: EntryId, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        let Some(entry) = self.list.find(id) else {
            return;
        };
        match act {
            Act::OpenIn(provider) => {
                let Some(opened) = actions::open(&entry.song, provider, cx) else {
                    return;
                };
                cx.background_spawn(async move {
                    if let Err(error) = opened.await {
                        services.notify.error("The song could not be opened", error);
                    }
                })
                .detach();
            }
            Act::CopyName | Act::CopyLink => {
                let song = entry.song.clone();
                if let Some(said) = actions::copy(&song, act, cx) {
                    let notice = Notice::new(Level::Success, said, "");
                    services.notify.show(notice.with_tag(songs::TAG));
                }
            }
            Act::Providers => settings::focus(service::PROVIDERS, cx),
            Act::Remove => self.remove(id, cx),
            // These are about a recognition.
            Act::ListenAgain | Act::TryAgain | Act::Permission(_) | Act::Diagnostics => {}
        }
    }

    fn remove(&mut self, id: EntryId, cx: &mut Context<Self>) {
        let songs = Services::global(cx).songs.clone();
        // So that the next one takes its place, also if nobody chose this one.
        self.list.choose(id);
        let removed = cx.background_spawn(async move { songs.remove(id) });
        cx.spawn(async move |this, cx| {
            let Some(removed) = removed.await else {
                return;
            };
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.removed = Some(Removed::new(removed, cx, |this, cx| {
                    this.removed = None;
                    cx.notify();
                }));
                cx.notify();
            });
        })
        .detach();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(removed) = self.removed.take() else {
            return;
        };
        self.list.choose(removed.what.entry().id);
        let songs = Services::global(cx).songs.clone();
        let entry = removed.what;
        cx.background_spawn(async move { songs.restore(entry) })
            .detach();
        cx.notify();
    }

    fn ask_to_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let songs = match self.list.total() {
            1 => "The song is deleted for good, with its cover.".to_owned(),
            count => format!("All {count} songs are deleted for good, with their covers."),
        };
        let page = cx.weak_entity();
        let (title, ok) = ("Clear the history?", "Clear history");
        crate::ui::confirm(title, songs, ok, window, cx, move |_, cx| {
            // Nothing of it may come back. Fails when the page is gone.
            let _ = page.update(cx, |page, cx| {
                page.removed = None;
                cx.notify();
            });
            let services = Services::global(cx).clone();
            cx.background_spawn(async move {
                if let Err(error) = services.songs.clear_history() {
                    let title = "Not everything was deleted";
                    services.notify.error(title, error);
                }
            })
            .detach();
        });
    }

    /// The menu of a song, for the right click, the keys and its button.
    fn entry_menu(this: &Entity<Self>, id: EntryId, menu: PopupMenu, cx: &App) -> PopupMenu {
        let settings: SongSettings = Services::global(cx).settings.get();
        actions::menu(actions::of_entry(&settings), menu, cx, |entry, act| {
            does(this, entry, move |page, _, cx| page.perform(&act, id, cx))
        })
    }

    /// Carries out a key press in the list. False if it means nothing there.
    fn press(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let is_plain = !keystroke.modifiers.modified();
        let by = match keystroke.key.as_str() {
            _ if !is_plain => None,
            "up" => Some(-1),
            "down" => Some(1),
            "pageup" => Some(-PAGE),
            "pagedown" => Some(PAGE),
            "home" => Some(isize::MIN),
            "end" => Some(isize::MAX),
            _ => None,
        };
        if let Some(by) = by {
            self.move_by(by, cx);
            return true;
        }
        let Some(id) = self.list.current_entry().map(|entry| entry.id) else {
            return false;
        };
        let settings: SongSettings = Services::global(cx).settings.get();
        let mut items = actions::of_entry(&settings).into_iter();
        let act = match items.find(|item| item.key.is_some_and(|key| key.pressed(keystroke))) {
            Some(item) => item.act,
            None if is_plain && keystroke.key == "backspace" => Act::Remove,
            None => return false,
        };
        self.perform(&act, id, cx);
        true
    }

    fn show_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(now) = &self.now
            && now.read(cx).has_keyboard(window, cx)
        {
            now.update(cx, |now, cx| now.open_menu(window, cx));
            return;
        }
        self.current_row
            .dispatch_action(&ShowContextMenu, window, cx);
    }

    // Drawing.

    fn measure_lines(&mut self, window: &Window) {
        let rem = window.rem_size();
        if self.sized_for == rem {
            return;
        }
        self.sized_for = rem;
        let lines = self.list.lines().iter().enumerate();
        let heights = lines.map(|(index, line)| {
            let height = line_height(index, line);
            size(px(0.0), u(height).to_pixels(rem))
        });
        self.sizes = Rc::new(heights.collect());
    }

    /// The cover of a song, if it is there already.
    fn cover(
        &mut self,
        entry: &HistoryEntry,
        window: &mut Window,
        cx: &App,
    ) -> Option<Arc<RenderImage>> {
        let songs = &Services::global(cx).songs;
        let Cover::Ready(cover) = songs.cover(&entry.song, CoverSize::Small) else {
            return None;
        };
        let before = self.covers.insert(entry.id, cover.clone());
        if let Some(before) = before.filter(|before| before.id != cover.id) {
            forget(before, window);
        }
        Some(cover)
    }

    fn render_line(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(line) = self.list.lines().get(index).cloned() else {
            return div().into_any_element();
        };
        let frame = div()
            .h(u(line_height(index, &line)))
            .w_full()
            .px(u(LIST_PADDING));
        match line {
            Line::Day(day) => frame
                .flex()
                .flex_col()
                .justify_end()
                .child(SectionHeader::new(day))
                .into_any_element(),
            Line::Song(row) => {
                let Some(entry) = self.list.entry(row).cloned() else {
                    return frame.into_any_element();
                };
                let cover = self.cover(&entry, window, cx);
                let is_tight = page_width(window) < TIGHT;
                let row = self.render_row(row, &entry, cover, is_tight, cx);
                frame.pb(px(2.0)).child(row).into_any_element()
            }
        }
    }

    fn render_row(
        &self,
        row: usize,
        entry: &HistoryEntry,
        cover: Option<Arc<RenderImage>>,
        is_tight: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens().clone();
        let (id, song) = (entry.id, &entry.song);
        let is_current = self.list.current() == row;
        // The faintest text would be lost on the background of the selected row.
        let quiet = match is_current {
            true => tokens.text_secondary,
            false => tokens.text_tertiary,
        };
        let time = time_of(entry, &SystemClock);
        let source = heard_from(entry.source);
        let origin = match is_tight {
            true => time.clone(),
            false => format!("{source} \u{b7} {time}"),
        };
        let album = about(song);
        let below = match album.is_empty() {
            true => song.artist.clone(),
            false => format!("{} \u{b7} {album}", song.artist),
        };
        let spoken = [&song.title, &song.artist, &album, &time].map(String::as_str);
        let spoken = spoken.into_iter().chain([source]);
        let spoken: Vec<_> = spoken.filter(|part| !part.is_empty()).collect();
        let picture = div()
            .size(u(COVER))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(radius::SMALL))
            .bg(tokens.raised)
            .map(|this| match cover {
                Some(cover) => this.child(
                    img(ImageSource::Render(cover))
                        .size_full()
                        .rounded(px(radius::SMALL))
                        .object_fit(ObjectFit::Cover),
                ),
                None => this.child(icon("disc-3", 18.0, tokens.text_tertiary)),
            });
        let default = Services::global(cx)
            .settings
            .get::<SongSettings>()
            .opens_in();
        let open = default.map(|provider| {
            let title = format!("Open in {}", provider.name);
            let act = Act::OpenIn(provider.id);
            Button::new(("open-song", row))
                .ghost()
                .small()
                .tab_stop(false)
                .icon(icon("external-link", 14.0, tokens.text_secondary))
                .accessibility_label(title.clone())
                .tooltip(title)
                .on_click(cx.listener(move |this, _, _, cx| this.perform(&act, id, cx)))
        });
        let more = {
            let this = cx.weak_entity();
            Button::new(("more-song", row))
                .ghost()
                .small()
                .tab_stop(false)
                .icon(icon("ellipsis", 14.0, tokens.text_secondary))
                .accessibility_label(format!("More for {}", song.title))
                .tooltip("More")
                .dropdown_menu(move |menu, _, cx| match this.upgrade() {
                    Some(this) => Self::entry_menu(&this, id, menu, cx),
                    None => menu,
                })
        };
        let buttons = div()
            .id("buttons")
            .flex_none()
            .flex()
            .items_center()
            // The menu of the button names the keys of the selected song.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.list.go_to(row);
                    cx.notify();
                }),
            )
            // A click on them is not one on the row.
            .on_click(|_, _, cx| cx.stop_propagation())
            .children(open)
            .child(more);
        row_frame(div().id(("song", row)), is_current, &tokens)
            .role(Role::ListBoxOption)
            .aria_label(spoken.join(", "))
            .aria_selected(is_current)
            .aria_position_in_set(row + 1)
            .aria_size_of_set(self.list.count())
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            // The border is a part of it.
            .pl(u(LIST_PADDING - 1.0))
            .pr(u(LIST_PADDING - 1.0))
            .child(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(u(20.0))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(song.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_secondary)
                            .child(below),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(u(text::SMALL))
                    .text_color(quiet)
                    .child(origin),
            )
            .child(buttons)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.select(row, window, cx);
                if event.click_count() == 2 {
                    this.open_default(id, cx);
                }
            }))
            .entry_menu_of(
                cx.weak_entity(),
                is_current.then_some(&self.current_row),
                move |page, window, cx| page.select(row, window, cx),
                move |page, menu, _, cx| Self::entry_menu(page, id, menu, cx),
            )
            .into_any_element()
    }

    /// What a double click does.
    fn open_default(&mut self, id: EntryId, cx: &mut Context<Self>) {
        let settings: SongSettings = Services::global(cx).settings.get();
        if let Some(provider) = settings.opens_in() {
            self.perform(&Act::OpenIn(provider.id), id, cx);
        }
    }

    fn render_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.covers.len() > MOST_DRAWN {
            for (_, cover) in self.covers.drain() {
                forget(cover, window);
            }
        }
        if self.list.is_empty() {
            let is_quiet = self.now.is_some();
            let state = EmptyState::new(
                Self::ICON,
                "No songs yet",
                "Play some music and press Recognize Song.",
            );
            return match is_quiet {
                true => state.into_any_element(),
                false => state
                    .action(
                        page_action(
                            "recognize-first",
                            "Recognize Song",
                            None,
                            Weight::Main,
                            false,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.recognize(cx))),
                    )
                    .into_any_element(),
            };
        }
        if self.list.count() == 0 {
            let words = format!("Nothing matches \u{201c}{}\u{201d}.", self.list.query());
            let words = SharedString::from(words);
            return div()
                .id("songs-nothing")
                .role(Role::Status)
                .aria_label(words.clone())
                .test_support()
                .px(u(ROW_INSET + LIST_PADDING))
                .py(u(16.0))
                .text_color(cx.tokens().text_secondary)
                .child(words)
                .into_any_element();
        }
        self.list_lines(window, cx)
    }

    fn list_lines(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.list.follow_day(&SystemClock) {
            self.sized_for = px(0.0);
        }
        self.measure_lines(window);
        div()
            .id("songs-list")
            .role(Role::ListBox)
            .aria_label("Songs")
            .test_support()
            .size_full()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "songs-lines",
                    self.sizes.clone(),
                    |this, range, window, cx| {
                        range
                            .map(|index| this.render_line(index, window, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .py(u(LIST_PADDING))
                .track_scroll(&self.scroll),
            )
            .vertical_scrollbar(self.scroll.base_handle())
            .into_any_element()
    }

    fn render_undo(&self, cx: &mut Context<Self>) -> Option<UndoBar> {
        let removed = self.removed.as_ref()?;
        let title = &removed.what.entry().song.title;
        let bar = UndoBar::new(title, "a song", cx.listener(|this, _, _, cx| this.undo(cx)));
        Some(bar.action(Undo, CONTEXT))
    }

    /// Why there is nothing to see, if the service does not run.
    fn render_problem(error: ServiceError) -> AnyElement {
        let (problem, fix) = match error {
            ServiceError::Starting(_) => {
                let words = "This takes a moment.";
                return EmptyState::new(Self::ICON, "Songs are starting", words).into_any_element();
            }
            ServiceError::Unavailable { problem, fix, .. } => (problem, fix),
            error => (sentence(&error.to_string()), None),
        };
        Unavailable::new("Songs cannot be recognized", problem)
            .fix(fix)
            .into_any_element()
    }
}

/// The graphics card forgets a picture.
fn forget(cover: Arc<RenderImage>, window: &mut Window) {
    if let Err(error) = window.drop_image(cover) {
        log::warn!("the cover of a song stays in memory: {error}");
    }
}

fn line_height(index: usize, line: &Line) -> f32 {
    match line {
        Line::Day(_) if index > 0 => SectionHeader::HEIGHT + DAY_GAP,
        Line::Day(_) => SectionHeader::HEIGHT,
        Line::Song(_) => ROW_HEIGHT,
    }
}

impl Render for SongsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let songs = Services::global(cx).songs.clone();
        let scaffold = PageScaffold::new(Self::TITLE);
        if let Err(error) = songs.check() {
            let content = Self::render_problem(error);
            return scaffold.content(content).into_any_element();
        }
        let compact = page_width(window) < NARROW;
        let is_empty = self.list.is_empty();
        let list = self.render_list(window, cx);
        let ring = cx.tokens().accent;
        let (separator, raised) = (cx.tokens().separator, cx.tokens().panel);
        // The question comes first, and its text is long.
        let share = match songs.state() {
            SongState::Question => 1.0,
            _ => 0.75,
        };
        let now = self.now.clone().map(|now| {
            div()
                .flex_none()
                .max_h(relative(share))
                .flex()
                .flex_col()
                .p(u(12.0))
                .border_b_1()
                .border_color(separator)
                .child(
                    div()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .rounded(px(radius::CONTROL))
                        .border_1()
                        .border_color(separator)
                        .bg(raised)
                        .overflow_hidden()
                        .child(now),
                )
        });
        let list = div()
            .id("songs-area")
            .track_focus(&self.list_focus)
            .entry_menus(&self.current_row)
            .flex_1()
            .min_h_0()
            .border_1()
            .border_color(ring.opacity(0.0))
            .focus_visible(|style| style.border_color(ring))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.list_focus.is_focused(window) && this.press(&event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(list);
        let is_running = songs.is_running();
        let weight = Weight::beside_empty(is_empty && self.now.is_none());
        let toolbar = div()
            .w_full()
            .flex()
            .items_center()
            .gap(u(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().w_full().max_w(u(360.0)).child(SearchField::new(
                        "songs-search",
                        &self.search,
                        "Search songs",
                    ))),
            )
            .when(!compact, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_color(cx.tokens().text_secondary)
                        .child("Listen to"),
                )
            })
            .child(div().flex_none().child(self.source.clone()));
        div()
            .id("songs-page")
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &Recognize, _, cx| this.recognize(cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
            // Wherever the keyboard is on the page, as the button names the key.
            .on_action(cx.listener(|_, _: &Stop, _, cx| {
                let songs = &Services::global(cx).songs;
                match songs.is_running() {
                    true => drop(songs.cancel()),
                    // It means something else then.
                    false => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &ShowActions, window, cx| {
                this.show_actions(window, cx);
            }))
            .relative()
            .size_full()
            .child(
                scaffold
                    .when(!is_empty, |this| {
                        this.action(
                            page_action(
                                "clear-songs",
                                "Clear History\u{2026}",
                                Some("trash"),
                                Weight::Side,
                                compact,
                                cx,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.ask_to_clear(window, cx)),
                            ),
                        )
                    })
                    .action(
                        page_action(
                            "providers",
                            "Music Providers",
                            Some("list-music"),
                            Weight::Side,
                            compact,
                            cx,
                        )
                        .on_click(|_, _, cx| settings::focus(service::PROVIDERS, cx)),
                    )
                    .action(
                        page_action(
                            "recognize",
                            "Recognize Song",
                            Some(Self::ICON),
                            weight,
                            compact,
                            cx,
                        )
                        .disabled(is_running)
                        .on_click(cx.listener(|this, _, _, cx| this.recognize(cx))),
                    )
                    .toolbar(toolbar)
                    .when(!songs.keeps_history(), |this| {
                        this.about(
                            "The history is off in the settings: only the last song is here, until \
                             Rizzy Deck quits.",
                        )
                    })
                    .content(
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .text_size(u(text::BODY))
                            .children(now)
                            .child(list),
                    ),
            )
            .children(self.render_undo(cx))
            .into_any_element()
    }
}
