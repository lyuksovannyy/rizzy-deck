//! How the window in which a song is recognized looks.

use super::actions::{self, Act, Item};
use super::view::{BARS, SongPlace, SongView};
use super::{FAILED_TITLE, NOT_FOUND, NOT_FOUND_TITLE, about, why};
use crate::builtin_keys::{self, Where};
use crate::pages::settings::provider_icon;
use crate::services::{Services, SongState};
use crate::system::permissions;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EntryMenu as _, EntryMenus as _, ICON_GAP, Named as _, ROW_INSET, does, edge_fades, icon,
    key_button,
};
use deck_macos::Permission;
use deck_songs::service::{QUESTION, QUESTION_TITLE};
use deck_songs::{RecognizeError, Song, Stage, WHAT_I_HEAR};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, ShowContextMenu};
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
/// The height of the loudest bar.
const LOUDEST: f32 = 56.0;
/// How many steps the meter has that stands in for the bars where motion is reduced.
const STEPS: usize = 10;

/// The actions as a menu.
fn menu(view: &Entity<SongView>, menu: PopupMenu, cx: &App) -> PopupMenu {
    actions::menu(view.read(cx).items(cx), menu, cx, |entry, act| {
        does(view, entry, move |view, _, cx| view.perform(&act, cx))
    })
}

fn line(cx: &App) -> Div {
    div().h(px(1.0)).flex_none().bg(cx.tokens().separator)
}

impl SongView {
    fn render_header(&self, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let is_question = self.state == SongState::Question;
        let title = match is_question {
            true => QUESTION_TITLE,
            false => "Recognize Song",
        };
        div()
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

    /// How loud it was in the last seconds.
    fn render_levels(&self, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let frame = div().h(u(LOUDEST)).flex().items_center();
        if cx.reduce_motion() {
            let level = self.levels.back().copied().unwrap_or_default();
            let lit = (level * STEPS as f32).round() as usize;
            let steps = (0..STEPS).map(|step| {
                let color = match step < lit {
                    true => tokens.accent,
                    false => tokens.control_off,
                };
                div().w(u(16.0)).h(u(8.0)).rounded(px(2.0)).bg(color)
            });
            return frame.gap(u(4.0)).children(steps).into_any_element();
        }
        let missing = BARS - self.levels.len().min(BARS);
        let levels = std::iter::repeat_n(0.0, missing).chain(self.levels.iter().copied());
        let bars = levels.map(|level| {
            let color = match level > 0.0 {
                true => tokens.accent,
                false => tokens.control_off,
            };
            let height = 3.0 + level * (LOUDEST - 3.0);
            div().w(u(3.0)).h(u(height)).rounded(px(2.0)).bg(color)
        });
        frame.gap(u(3.0)).children(bars).into_any_element()
    }

    fn render_running(&self, stage: Stage, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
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
        };
        let words = SharedString::from(words);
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

    fn render_cover(&mut self, song: &Song, cx: &mut Context<Self>) -> AnyElement {
        let cover = self.cover(cx);
        let tokens = cx.tokens();
        let frame = div()
            .id("song-cover")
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
                let missing = icon("disc-3", 40.0, tokens.text_tertiary);
                let frame = frame.flex().items_center().justify_center();
                frame.child(missing).into_any_element()
            }
        }
    }

    fn render_song(&mut self, song: &Song, cx: &mut Context<Self>) -> AnyElement {
        let cover = self.render_cover(song, cx);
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
                            .child(provider_icon(provider.icon_name(), secondary))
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
        div()
            .id("song-message")
            .role(role)
            .aria_label(words.clone())
            .test_support()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(color)
            .child(words)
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
                    Act::Permission if cfg!(target_os = "macos") => {
                        let is_input = self.is_microphone(cx);
                        permissions::button_label(match is_input {
                            true => Permission::Microphone,
                            false => Permission::SystemAudio,
                        })
                    }
                    _ => item.title.to_string(),
                };
                let id = match index {
                    0 => "song-primary",
                    _ => "song-second",
                };
                Some(key_button(id, &title, key.keys, color, place, cx).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.perform(&act, cx)),
                ))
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
                    key_button("song-actions", "Actions", keys, quiet, place, cx).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.current.dispatch_action(&ShowContextMenu, window, cx);
                        }),
                    ),
                )
            })
            // A window closes by itself.
            .when(self.place == SongPlace::Page, |this| {
                this.child(
                    Button::new("song-close")
                        .ghost()
                        .small()
                        .icon(icon("x", 14.0, quiet))
                        .accessibility_label("Close")
                        .tooltip("Close")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
    }
}

impl Render for SongView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_page = self.place == SongPlace::Page;
        let header = (!is_page).then(|| self.render_header(cx));
        let height = match self.state {
            SongState::Running(_) if is_page => Some(RUNNING_HEIGHT),
            SongState::NotFound | SongState::Failed { .. } if is_page => Some(NOTHING_HEIGHT),
            _ => None,
        };
        let body = match self.state.clone() {
            // The window is about to close.
            SongState::Idle => div().into_any_element(),
            SongState::Question => self.render_question(cx),
            SongState::Running(stage) => self.render_running(stage, cx),
            SongState::Found(song) => self.render_song(&song, cx),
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
        };
        let footer = self.render_footer(cx);
        let above = header.is_some().then(|| line(cx));
        let below = line(cx);
        div()
            .id("songs")
            .role(Role::Group)
            .aria_label("Recognize Song")
            .track_focus(&self.focus)
            .entry_menus(&self.current)
            .on_key_down(cx.listener(Self::key_pressed))
            .w_full()
            .map(|this| match is_page {
                true => this.max_h_full(),
                false => this.h_full(),
            })
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .children(header)
            .children(above)
            .child(match (is_page, height) {
                (true, Some(height)) => div().h(u(height)).min_h_0().child(body),
                // Whoever answers the question has to see that there is more of it.
                (true, None) => div()
                    .relative()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body)
                    .child(edge_fades(&self.scroll, Axis::Vertical, cx.tokens().panel))
                    .vertical_scrollbar(&self.scroll),
                (false, _) => div().flex_1().min_h_0().child(body),
            })
            .child(below)
            .child(footer)
    }
}
