//! How the window in which a song is recognized looks.

use super::actions::{self, Act, Item};
use super::morph::{bar_opacity, card_opacity, mix, mix_color};
use super::moving::layer_area;
use super::view::{BARS, SongPlace, SongView, permission};
use super::{BAR, CARD, FAILED_TITLE, NOT_FOUND, NOT_FOUND_TITLE, about, why};
use crate::assets::Mark;
use crate::builtin_keys::{self, Where};
use crate::pages::settings::provider_icon;
use crate::services::{Services, SongState};
use crate::system::permissions;
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::{
    EntryMenu as _, EntryMenus as _, ICON_GAP, Named as _, ROW_INSET, does, edge_fades, icon,
    key_button, mark_icon,
};
use deck_songs::service::{QUESTION, QUESTION_TITLE};
use deck_songs::{RecognizeError, Song, Stage, WHAT_I_HEAR};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem, ShowContextMenu};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const HEADER_HEIGHT: f32 = 48.0;
const FOOTER_HEIGHT: f32 = 40.0;
/// The heights of what has a fixed one on the page: the bars, and the reason why there is no song.
const RUNNING_HEIGHT: f32 = 136.0;
const NOTHING_HEIGHT: f32 = 152.0;
const PADDING: f32 = 20.0;
const COVER: f32 = 120.0;
/// The icon that stands for a cover, in the place of one.
const NO_COVER: f32 = 40.0;
/// The disk in the bar, and what is around it there.
const DISK: f32 = 36.0;
const BAR_PADDING: f32 = 12.0;
/// The height of the loudest bar.
const LOUDEST: f32 = 56.0;
/// How many steps the meter has that stands in for the bars where motion is reduced.
const STEPS: usize = 10;

/// The actions as a menu.
fn menu(view: &Entity<SongView>, menu: PopupMenu, cx: &App) -> PopupMenu {
    let items = view.read(cx).items(cx);
    let has_items = !items.is_empty();
    let menu = actions::menu(items, menu, cx, |entry, act| {
        does(view, entry, move |view, _, cx| view.perform(&act, cx))
    });
    if !view.read(cx).can_be_put() {
        return menu;
    }
    let menu = if has_items { menu.separator() } else { menu };
    let reset = PopupMenuItem::new("Reset Position");
    menu.item(does(view, reset, |view, window, cx| {
        view.reset_place(window, cx)
    }))
}

fn line(cx: &App) -> Div {
    div().h(px(1.0)).flex_none().bg(cx.tokens().separator)
}

impl SongView {
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let close = self.close_button("Close", cx);
        let tokens = cx.tokens();
        let is_question = self.state == SongState::Question;
        let title = match is_question {
            true => QUESTION_TITLE,
            false => "Recognize Song",
        };
        let is_moved = self.place == SongPlace::Window;
        div()
            .when(is_moved, |this| {
                this.cursor(self.grip_cursor())
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed_header))
            })
            .h(u(HEADER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .pl(u(PADDING))
            .pr(u(ROW_INSET))
            .child(icon("disc-3", 16.0, tokens.text_secondary))
            .child(
                div()
                    .id("song-heading")
                    .role(Role::Heading)
                    .aria_label(title)
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when(!is_question, |this| this.child(self.source.clone()))
            .child(close)
            .map(|this| self.with_menu(this.id("song-header"), None, cx))
    }

    /// Opens the menu on a right click. Only the entry with `current` opens it from the keyboard.
    fn with_menu(
        &self,
        entry: Stateful<Div>,
        current: Option<&FocusHandle>,
        cx: &Context<Self>,
    ) -> AnyElement {
        entry
            .entry_menu_of(
                cx.weak_entity(),
                current,
                |view, window, cx| view.focus(window, cx),
                |view, popup, _, cx| menu(view, popup, cx),
            )
            .into_any_element()
    }

    /// Ends what is going on, and closes the window or this part of the page.
    fn close_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        let color = cx.tokens().text_secondary;
        Button::new("song-close")
            .ghost()
            .small()
            .icon(icon("x", 14.0, color))
            .accessibility_label(label)
            .tooltip(label)
            .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
    }

    fn render_question(&self, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .id("song-question")
            .role(Role::Group)
            .aria_label(QUESTION.join(" "))
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(u(PADDING))
            .py(u(16.0))
            .flex()
            .flex_col()
            .gap(u(12.0))
            .line_height(u(20.0))
            .text_color(tokens.text)
            // The window has it in its header.
            .when(self.place == SongPlace::Page, |this| {
                this.child(
                    div()
                        .id("song-heading")
                        .role(Role::Heading)
                        .aria_label(QUESTION_TITLE)
                        .test_support()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .child(QUESTION_TITLE),
                )
            })
            .children(QUESTION.map(|words| div().flex_none().child(words)))
            .into_any_element()
    }

    /// How loud it was in the last seconds. In the bar of the window it is as wide as there is room. Nothing
    /// moves in it unless there is more sound.
    fn render_levels(&self, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let is_wide = self.place == SongPlace::Window;
        let loud = match self.stage {
            // It does not listen then.
            Stage::Waiting if is_wide => tokens.text_tertiary,
            _ => tokens.accent,
        };
        let frame = div()
            .id("song-levels")
            .test_support()
            .h(u(LOUDEST))
            .flex()
            .items_center()
            .when(is_wide, |this| this.w_full());
        let part = |width: f32| match is_wide {
            true => div().flex_1().min_w_0(),
            false => div().w(u(width)),
        };
        if cx.reduce_motion() {
            let level = self.levels.back().copied().unwrap_or_default();
            let lit = (level * STEPS as f32).round() as usize;
            let steps = (0..STEPS).map(|step| {
                let color = match step < lit {
                    true => loud,
                    false => tokens.control_off,
                };
                part(16.0).h(u(8.0)).rounded(px(2.0)).bg(color)
            });
            return frame.gap(u(4.0)).children(steps).into_any_element();
        }
        let missing = BARS - self.levels.len().min(BARS);
        let levels = std::iter::repeat_n(0.0, missing).chain(self.levels.iter().copied());
        let bars = levels.map(|level| {
            let color = match level > 0.0 {
                true => loud,
                false => tokens.control_off,
            };
            let height = 3.0 + level * (LOUDEST - 3.0);
            part(3.0).h(u(height)).rounded(px(2.0)).bg(color)
        });
        frame.gap(u(3.0)).children(bars).into_any_element()
    }

    /// What is being done, in words.
    fn doing(&self, stage: Stage, cx: &App) -> SharedString {
        let songs = &Services::global(cx).songs;
        let source = songs.source();
        let words = match stage {
            Stage::Opening => "Getting ready\u{2026}".to_owned(),
            Stage::Listening if source == WHAT_I_HEAR => {
                "Listening to what you hear\u{2026}".to_owned()
            }
            Stage::Listening => format!("Listening to {}\u{2026}", songs.name_of(&source)),
            Stage::Asking => "Asking Shazam\u{2026}".to_owned(),
            Stage::ListeningOn => "Listening a little longer\u{2026}".to_owned(),
            Stage::Waiting => "Waiting to ask again\u{2026}".to_owned(),
        };
        words.into()
    }

    /// The bar of the window: what is being done, what is listened to, and below that how loud it is. The disk
    /// in it is drawn by [`Self::render_disk`]. One that is on its way out has nothing to press.
    fn render_bar(&self, share: f32, cx: &mut Context<Self>) -> AnyElement {
        let is_live = matches!(self.state, SongState::Running(_));
        let words = self.doing(self.stage, cx);
        let close = is_live.then(|| self.close_button("Stop listening", cx));
        let title = div().flex_1().min_w_0().truncate();
        let title = match is_live {
            true => title
                .id("song-status")
                .role(Role::Status)
                .aria_label(words.clone())
                .test_support()
                .child(words)
                .into_any_element(),
            false => title.child(words).into_any_element(),
        };
        let bar = div()
            .opacity(bar_opacity(share))
            .when(is_live, |this| {
                this.cursor(self.grip_cursor())
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed_header))
            })
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(u(BAR.1))
            .p(u(BAR_PADDING))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .h(u(DISK))
                    .pl(u(DISK + ICON_GAP))
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(title)
                    .children(close.map(|close| {
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .child(self.source.clone())
                            .child(close)
                    })),
            )
            .child(self.render_levels(cx));
        match is_live {
            true => self.with_menu(bar.id("song-bar"), Some(&self.current), cx),
            false => bar.into_any_element(),
        }
    }

    /// The disk that turns while it listens, on its way to the cover or there and back. In the card at rest,
    /// the cover itself takes its place.
    fn render_disk(
        &mut self,
        share: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let turns = match cx.reduce_motion() {
            true => 0.0,
            false => self.spin.turns(cx.background_executor().now(), share),
        };
        let cover = self.cover(cx);
        let tokens = cx.tokens();
        let length = |design: f32| u(design).to_pixels(window.rem_size());
        // One that becomes no cover stays where it is.
        let way = if self.is_cover { share } else { 0.0 };
        // The first frame of the card comes before anything is known of its places. This is where the cover is
        // unless the text beside it is higher.
        let (corner, width) = match self.cover_at.get() {
            Some(at) => (at.origin - self.begins_at.get(), at.size.width),
            None => {
                let top = length(HEADER_HEIGHT + PADDING) + px(1.0);
                (point(length(PADDING), top), length(COVER))
            }
        };
        let between = |bar: Pixels, card: Pixels| bar + (card - bar) * way;
        let side = between(length(DISK), width);
        let left = between(length(BAR_PADDING), corner.x);
        let top = between(length(BAR_PADDING), corner.y);
        let color = mix_color(tokens.text_secondary, tokens.text_tertiary, way);
        div()
            .id("song-disk")
            .test_support()
            .absolute()
            .left(left)
            .top(top)
            .size(side)
            .rounded(between(side / 2.0, px(radius::CONTROL)))
            .overflow_hidden()
            .bg(tokens.raised.opacity(way))
            .when(!self.is_cover, |this| this.opacity(bar_opacity(share)))
            .flex()
            .items_center()
            .justify_center()
            .child(
                icon("disc-3", mix(DISK, NO_COVER, way), color)
                    .flex_none()
                    .transform(Transformation::rotate(percentage(turns))),
            )
            .children(cover.map(|cover| {
                img(ImageSource::Render(cover))
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(between(side / 2.0, px(radius::CONTROL)))
                    .object_fit(ObjectFit::Cover)
                    .opacity(way)
            }))
    }

    fn render_running(&self, stage: Stage, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let words = self.doing(stage, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(20.0))
            .child(self.render_levels(cx))
            .child(
                div()
                    .id("song-status")
                    .role(Role::Status)
                    .aria_label(words.clone())
                    .test_support()
                    .h(u(20.0))
                    .max_w_full()
                    .px(u(PADDING))
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .text_color(tokens.text_secondary)
                    .when(stage == Stage::Asking, |this| {
                        this.child(Spinner::new().small().color(tokens.text_secondary))
                    })
                    .child(div().min_w_0().truncate().child(words)),
            )
            .into_any_element()
    }

    /// Why there is no song.
    fn render_nothing(
        &self,
        name: &'static str,
        title: &'static str,
        words: String,
        is_error: bool,
        cx: &App,
    ) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .id("song-nothing")
            .role(match is_error {
                true => Role::Alert,
                false => Role::Status,
            })
            .aria_label(format!("{title}. {words}"))
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(4.0))
            .px(u(PADDING))
            .line_height(u(20.0))
            .text_center()
            .child(
                div()
                    .mb(u(8.0))
                    .child(icon(name, 24.0, tokens.text_tertiary)),
            )
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
            .child(
                div()
                    .max_w(u(400.0))
                    .text_color(tokens.text_secondary)
                    .child(words),
            )
            .into_any_element()
    }

    /// The cover, or only its place while the disk is on its way there.
    fn render_cover(&mut self, song: &Song, share: f32, cx: &mut Context<Self>) -> AnyElement {
        let at = self.cover_at.clone();
        let place = canvas(move |bounds, _, _| at.set(Some(bounds)), |_, (), _, _| {});
        let place = place.absolute().inset_0().size_full();
        if share < 1.0 && self.is_cover {
            let empty = div().relative().size(u(COVER)).flex_none();
            return empty.child(place).into_any_element();
        }
        let cover = self.cover(cx);
        let tokens = cx.tokens();
        let frame = div()
            .id("song-cover")
            .relative()
            .child(place)
            .size(u(COVER))
            .flex_none()
            .rounded(px(radius::CONTROL))
            .overflow_hidden()
            .bg(tokens.raised);
        match cover {
            Some(cover) => frame
                .role(Role::Image)
                .aria_label(format!(
                    "Cover of {}",
                    song.album.as_ref().unwrap_or(&song.title)
                ))
                .test_support()
                .child(
                    img(ImageSource::Render(cover))
                        .size_full()
                        .rounded(px(radius::CONTROL))
                        .object_fit(ObjectFit::Cover),
                )
                .into_any_element(),
            None => {
                let missing = icon("disc-3", NO_COVER, tokens.text_tertiary);
                let frame = frame.flex().items_center().justify_center();
                frame.child(missing).into_any_element()
            }
        }
    }

    fn render_song(&mut self, song: &Song, share: f32, cx: &mut Context<Self>) -> AnyElement {
        let cover = self.render_cover(song, share, cx);
        let offered = self.settings(cx).offered();
        let tokens = cx.tokens();
        let (secondary, tertiary) = (tokens.text_secondary, tokens.text_tertiary);
        let about = about(song);
        let label = [&song.title, &song.artist, &about].map(String::as_str);
        let label: Vec<_> = label.into_iter().filter(|part| !part.is_empty()).collect();
        let facts = div()
            .id("song-found")
            .role(Role::Status)
            .aria_label(label.join(", "))
            .test_support()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .line_height(u(20.0))
            .child(
                div()
                    .text_size(u(text::TITLE))
                    .line_height(u(24.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(song.title.clone()),
            )
            .child(
                div()
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(song.artist.clone()),
            )
            .when(!about.is_empty(), |this| {
                this.child(
                    div()
                        .line_clamp(2)
                        .text_ellipsis()
                        .text_color(secondary)
                        .child(about),
                )
            });
        let is_empty = offered.is_empty();
        let providers: Vec<_> = offered
            .into_iter()
            .map(|provider| {
                let act = Act::OpenIn(provider.id.clone());
                Button::new(SharedString::from(format!("song-open-{}", provider.id)))
                    .outline()
                    .small()
                    .accessibility_label(format!("Open in {}", provider.name))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.0))
                            .text_size(u(text::BODY))
                            .child(provider_icon(&provider, secondary, cx))
                            .child(provider.name),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.perform(&act, cx)))
            })
            .collect();
        let card = div()
            .id("song-card")
            .role(Role::Group)
            .aria_label("Song")
            .test_support()
            .w_full()
            .min_h_full()
            .p(u(PADDING))
            .flex()
            .flex_col()
            .gap(u(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(16.0))
                    .child(cover)
                    .child(facts),
            )
            .child(match is_empty {
                false => div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.0))
                    .children(providers)
                    .into_any_element(),
                true => div()
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .text_color(tertiary)
                    .child("All music providers are off.")
                    .child(
                        Button::new("song-providers")
                            .outline()
                            .small()
                            .named("Music Providers\u{2026}")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.perform(&Act::Providers, cx);
                            })),
                    )
                    .into_any_element(),
            })
            .entry_menu_of(
                cx.weak_entity(),
                Some(&self.current),
                |view, window, cx| view.focus(window, cx),
                |view, popup, _, cx| menu(view, popup, cx),
            );
        div()
            .id("song-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(card)
            .into_any_element()
    }

    /// What is going on, at the left of the footer.
    fn render_message(&self, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let (words, role, color): (SharedString, _, _) = match (&self.problem, &self.said) {
            (Some(problem), _) => (problem.clone(), Role::Alert, tokens.danger),
            (_, Some(said)) => (said.clone(), Role::Status, tokens.text_secondary),
            _ => {
                let words = match &self.state {
                    SongState::Found(_) => "Found by Shazam",
                    SongState::Running(_) => "The recording stays on this computer",
                    _ => "",
                };
                (words.into(), Role::Label, tokens.text_tertiary)
            }
        };
        let is_credit = role == Role::Label && self.song().is_some();
        div()
            .id("song-message")
            .role(role)
            .aria_label(words.clone())
            .test_support()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(u(6.0))
            .text_color(color)
            .when(is_credit, |this| {
                this.child(mark_icon(Mark::SHAZAM, 14.0, cx).flex_none())
            })
            .child(div().min_w_0().truncate().child(words))
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (strong, quiet, separator) = (tokens.text, tokens.text_secondary, tokens.separator);
        let place = Where::Songs;
        let footer = div()
            .h(u(FOOTER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .pl(u(PADDING))
            .pr(u(ROW_INSET))
            .child(self.render_message(cx));
        match &self.state {
            SongState::Question => {
                return footer
                    .gap(u(8.0))
                    .child(
                        Button::new("song-refuse")
                            .outline()
                            .small()
                            .named("Not Now")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.answer(false, window, cx);
                            })),
                    )
                    .child(
                        Button::new("song-allow")
                            .primary()
                            .small()
                            .named("Allow")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.answer(true, window, cx);
                            })),
                    );
            }
            SongState::Running(_) => {
                let keys = builtin_keys::CLOSE_SONG.keys;
                return footer.child(
                    key_button("song-cancel", "Cancel", keys, quiet, place, cx)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx))),
                );
            }
            _ => {}
        }
        let items = self.items(cx);
        let is_song = self.song().is_some();
        let has_first = |item: &&Item| item.key == Some(&builtin_keys::OPEN_SONG);
        let shown = match is_song {
            true => items.iter().take(1).filter(has_first).count(),
            false => items.len(),
        };
        let buttons: Vec<_> = (items.into_iter().take(shown).enumerate())
            .filter_map(|(index, item)| {
                let (act, key) = (item.act, item.key?);
                let color = if index == 0 { strong } else { quiet };
                let title = match act {
                    Act::Permission(access) => permissions::button_label(permission(access)),
                    _ => item.title.to_string(),
                };
                let id = match index {
                    0 => "song-primary",
                    _ => "song-second",
                };
                Some(
                    key_button(id, &title, key.keys, color, place, cx)
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::control_pressed))
                        .on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| this.perform(&act, cx)),
                        ),
                )
            })
            .collect();
        footer
            .children(buttons)
            .when(is_song && shown > 0, |this| {
                this.child(div().w(px(1.0)).h(u(16.0)).bg(separator))
            })
            .when(is_song, |this| {
                let keys = self.actions_key().keys;
                this.child(
                    key_button("song-actions", "Actions", keys, quiet, place, cx)
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::control_pressed))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.current.dispatch_action(&ShowContextMenu, window, cx);
                        })),
                )
            })
            // The window has it in its header.
            .when(self.place == SongPlace::Page, |this| {
                this.child(self.close_button("Close", cx))
            })
    }

    /// Everything but the listening in the window, and what is under the header of the page.
    fn render_body(&mut self, share: f32, cx: &mut Context<Self>) -> AnyElement {
        match self.state.clone() {
            // The window is about to close.
            SongState::Idle => div().into_any_element(),
            SongState::Question => self.render_question(cx),
            SongState::Running(stage) => self.render_running(stage, cx),
            SongState::Found(song) => self.render_song(&song, share, cx),
            SongState::NotFound => {
                let words = NOT_FOUND.to_owned();
                self.render_nothing("disc-3", NOT_FOUND_TITLE, words, false, cx)
            }
            SongState::Failed { error, .. } => {
                let (name, title) = match error {
                    RecognizeError::Silent => ("volume-x", "Nothing to hear"),
                    _ => ("circle-alert", FAILED_TITLE),
                };
                self.render_nothing(name, title, why(&error), true, cx)
            }
        }
    }

    /// The bar, the card, or both on the way from one to the other. Both have their full size from the first
    /// moment on and the window shows a part of them, so that nothing in them moves but the disk.
    fn fill_window(
        &mut self,
        root: Stateful<Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let share = self.share(window, cx);
        let bounds = match self.is_on_layer() {
            true => match self.bounds_on_layer(share, window, cx) {
                Some(bounds) => Some(bounds),
                // It does not show itself in one place to go to another.
                None => return root.into_any_element(),
            },
            false => None,
        };
        let begins_at = self.begins_at.clone();
        let origin = canvas(
            move |bounds, _, _| begins_at.set(bounds.origin),
            |_, (), _, _| {},
        );
        let is_running = matches!(self.state, SongState::Running(_));
        let has_bar = is_running || share < 1.0;
        let bar = has_bar.then(|| self.render_bar(share, cx));
        let has_card = !is_running && self.state != SongState::Idle;
        let card = has_card.then(|| {
            let header = self.render_header(cx);
            let body = self.render_body(share, cx);
            let footer = self.render_footer(cx);
            let size = theme::window_size(CARD, cx);
            div()
                .id("song-window")
                .absolute()
                .top_0()
                .left_0()
                .w(size.width)
                .h(size.height)
                .flex()
                .flex_col()
                .opacity(card_opacity(share))
                .child(header)
                .child(line(cx))
                .child(match self.song() {
                    // It has a menu of its own.
                    Some(_) => div().flex_1().min_h_0().child(body).into_any_element(),
                    None => {
                        let body = div().flex_1().min_h_0().child(body);
                        self.with_menu(body.id("song-body"), Some(&self.current), cx)
                    }
                })
                .child(line(cx))
                .child(footer)
        });
        let disk = has_bar.then(|| self.render_disk(share, window, cx));
        let content = root
            .h_full()
            .relative()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .when(self.placement.is_dragged(), |this| {
                this.cursor(self.grip_cursor())
            })
            .child(origin.absolute().inset_0().size_full())
            .children(bar)
            .children(card)
            .children(disk)
            .children(self.follow_pointer(cx));
        let Some(bounds) = bounds else {
            return content.test_support().into_any_element();
        };
        // The content of the window begins there.
        let at = bounds.origin - layer_area(window).origin;
        let shown = theme::floating(content.test_support(), window, cx)
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(bounds.size.width)
            .h(bounds.size.height);
        div().relative().size_full().child(shown).into_any_element()
    }

    fn fill_page(&mut self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let height = match self.state {
            SongState::Running(_) => Some(RUNNING_HEIGHT),
            SongState::NotFound | SongState::Failed { .. } => Some(NOTHING_HEIGHT),
            _ => None,
        };
        let body = self.render_body(1.0, cx);
        let footer = self.render_footer(cx);
        root.max_h_full()
            .flex()
            .flex_col()
            .child(match height {
                Some(height) => div().h(u(height)).min_h_0().child(body),
                // Whoever answers the question has to see that there is more of it.
                None => div()
                    .relative()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body)
                    .child(edge_fades(&self.scroll, Axis::Vertical, cx.tokens().panel))
                    .vertical_scrollbar(&self.scroll),
            })
            .child(line(cx))
            .child(footer)
    }
}

impl Render for SongView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("songs")
            .role(Role::Group)
            .aria_label("Recognize Song")
            .track_focus(&self.focus)
            .entry_menus(&self.current)
            .on_key_down(cx.listener(Self::key_pressed))
            .w_full()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text);
        match self.place {
            SongPlace::Window => self.fill_window(root, window, cx),
            SongPlace::Page => self.fill_page(root, cx).into_any_element(),
        }
    }
}
