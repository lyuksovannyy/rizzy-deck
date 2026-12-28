//! The list of the texts on a recording, and the fields for the one that is selected.

use super::RecordingPlayer;
use super::actions::Entry;
use super::effects::Tab;
use super::keys::{Press, hint};
use super::texts::{LARGEST, TextAct, name_of, time_of};
use crate::builtin_keys as all;
use crate::pages::recorder::fields::{NumberField, row, show_color, swatch};
use crate::pages::recorder::text::clock;
use crate::pages::recorder::widgets::{
    FocusRows, Lead, PANEL_INSET, Row, Titled as _, hint as advice, icon_button, reveal,
    toggle_button,
};
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::{EntryMenu as _, EntryMenus as _, FieldMenu as _, Segmented, icon};
use deck_core::color::Rgb;
use deck_core::fuzzy::fuzzy_match;
use deck_recorder::TextAlign;
use deck_recorder::takes::TextLayer;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use std::time::Duration;

/// The width at which a text that had none begins to wrap, as a part of that of its video.
const WRAP: f32 = 0.8;
/// The width of the field with the words, in design pixels.
const WORDS: f32 = 256.0;
/// The background that is turned on for a text without one.
const BEHIND: Rgb = Rgb::new(0, 0, 0);

/// A font to choose. The name of the first one, which the system decides on, is empty.
#[derive(Clone)]
struct FontName(String);

impl SearchableListItem for FontName {
    type Value = String;

    fn title(&self) -> SharedString {
        match self.0.is_empty() {
            true => "System font".into(),
            false => self.0.clone().into(),
        }
    }

    fn value(&self) -> &String {
        &self.0
    }

    fn matches(&self, query: &str) -> bool {
        query.is_empty() || fuzzy_match(query, &self.title()).is_some()
    }
}

/// The widgets that keep a state of their own.
pub(super) struct Fields {
    /// Whose values they show.
    shown: Option<String>,
    words: Entity<TextareaState>,
    font: Entity<SelectState<SearchableVec<FontName>>>,
    /// The fonts to choose from, so many as the system had, and the one that is not there.
    offered: (usize, Option<String>),
    size: NumberField,
    wrap: NumberField,
    from: NumberField,
    to: NumberField,
    color: Entity<ColorPickerState>,
    behind: Entity<ColorPickerState>,
    scroll: ScrollHandle,
    /// Keeps what has the keyboard in view.
    rows: FocusRows,
    /// Around all of them.
    focus: FocusHandle,
}

impl Fields {
    fn new(window: &mut Window, cx: &mut Context<RecordingPlayer>) -> Self {
        let words = cx.new(|cx| TextareaState::new(window, cx));
        cx.subscribe(&words, |player, field, event, cx| {
            if matches!(event, InputEvent::Change) {
                let typed = field.read(cx).value().to_string();
                player.change_selected("words", |text| text.text = typed, cx);
            }
        })
        .detach();
        let font = cx.new(|cx| {
            let list = SearchableVec::new(vec![FontName(String::new())]);
            SelectState::new(list, None, window, cx).searchable(true)
        });
        cx.subscribe(&font, |player, _, event, cx| {
            let SelectEvent::Confirm(chosen) = event;
            let chosen = chosen.clone().unwrap_or_default();
            player.change_selected("", |text| text.font = chosen, cx);
        })
        .detach();
        let color = cx.new(|cx| ColorPickerState::new(window, cx));
        cx.subscribe(&color, |player, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                let color = theme::to_rgb(*color);
                player.change_selected("color", |text| text.color = color, cx);
            }
        })
        .detach();
        let behind = cx.new(|cx| ColorPickerState::new(window, cx));
        cx.subscribe(&behind, |player, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                let color = theme::to_rgb(*color);
                let change = |text: &mut TextLayer| {
                    // The picker also reports the color it was given.
                    text.background = text.background.map(|_| color);
                };
                player.change_selected("background", change, cx);
            }
        })
        .detach();
        let size = NumberField::new(
            ("Size of the letters in pixels", ""),
            (4.0, 1000.0),
            0,
            |player: &mut RecordingPlayer, value, cx| {
                let Some(text) = player.selected_text() else {
                    return;
                };
                let height = player.canvas_of(text).height.max(1) as f32;
                let part = (value as f32 / height).min(LARGEST);
                player.change_selected("size", |text| text.height = part, cx);
            },
            window,
            cx,
        );
        let wrap = NumberField::new(
            ("Width of the lines in percent", ""),
            (1.0, 100.0),
            0,
            |player: &mut RecordingPlayer, value, cx| {
                let part = value as f32 / 100.0;
                player.change_selected("wrap", |text| text.wrap = part, cx);
            },
            window,
            cx,
        );
        // As long as a recording can be.
        const ANY_TIME: (f64, f64) = (0.0, 1e6);
        let from = NumberField::new(
            ("From, in seconds", ""),
            ANY_TIME,
            3,
            |player: &mut RecordingPlayer, value, cx| player.set_from(value, cx),
            window,
            cx,
        );
        let to = NumberField::new(
            ("To, in seconds", ""),
            ANY_TIME,
            3,
            |player: &mut RecordingPlayer, value, cx| player.set_to(value, cx),
            window,
            cx,
        );
        Self {
            shown: None,
            words,
            font,
            offered: (0, None),
            size,
            wrap,
            from,
            to,
            color,
            behind,
            scroll: ScrollHandle::new(),
            rows: FocusRows::default(),
            focus: cx.focus_handle(),
        }
    }

    /// They show something else now, whatever is typed into.
    pub fn outdate(&mut self) {
        self.shown = None;
    }

    /// Makes the widgets show a text.
    fn sync(
        &mut self,
        shown: &TextLayer,
        letters: u32,
        fonts: Option<&[String]>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let is_new = self.shown.as_ref() != Some(&shown.id);
        self.shown = Some(shown.id.clone());
        let is_typing = self.words.focus_handle(cx).is_focused(window) && !is_new;
        if !is_typing && self.words.read(cx).value() != shown.text.as_str() {
            let words = shown.text.clone();
            self.words
                .update(cx, |field, cx| field.set_value(words, window, cx));
        }
        let known = fonts.unwrap_or_default();
        // One that is not there still shows.
        let missing =
            (!shown.font.is_empty() && !known.contains(&shown.font)).then(|| shown.font.clone());
        let offered = (known.len(), missing);
        if self.offered != offered {
            let first = [String::new()].into_iter().chain(offered.1.clone());
            let list = first.chain(known.iter().cloned()).map(FontName);
            let list = SearchableVec::new(list.collect::<Vec<_>>());
            self.font
                .update(cx, |field, cx| field.set_items(list, window, cx));
            self.offered = offered;
        }
        if self.font.read(cx).selected_value() != Some(&shown.font) {
            self.font.update(cx, |field, cx| {
                field.set_selected_value(&shown.font, window, cx);
            });
        }
        self.size.sync(letters.into(), is_new, window, cx);
        let wrap = f64::from(shown.wrap) * 100.0;
        self.wrap.sync(wrap.max(1.0), is_new, window, cx);
        let seconds = |millis: u64| millis as f64 / 1000.0;
        self.from.sync(seconds(shown.start_ms), is_new, window, cx);
        self.to.sync(seconds(shown.end_ms), is_new, window, cx);
        show_color(&self.color, shown.color, window, cx);
        let behind = shown.background.unwrap_or(BEHIND);
        show_color(&self.behind, behind, window, cx);
    }
}

impl RecordingPlayer {
    /// Whether one of the fields has the keyboard. A letter is typed there, unless a listener keeps it from going on:
    /// the player has to leave it alone.
    pub(super) fn is_in_fields(&self, window: &Window, cx: &App) -> bool {
        let Some(editing) = &self.editing else {
            return false;
        };
        let (texts, effects) = (&editing.texts.fields, &editing.effects.fields);
        (texts.as_ref()).is_some_and(|fields| fields.focus.contains_focused(window, cx))
            || (effects.as_ref()).is_some_and(|fields| fields.is_typed_in(window, cx))
    }

    /// Changes the selected text; `kind` is that of [`Self::change_text`].
    fn change_selected(
        &mut self,
        kind: &str,
        change: impl FnOnce(&mut TextLayer),
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.selected_text().map(|text| text.id.clone()) else {
            return;
        };
        // What goes on is one step, but not with another text.
        let kind = match kind {
            "" => String::new(),
            kind => format!("{kind} {id}"),
        };
        self.change_text(&id, (&kind, false), change, cx);
    }

    fn set_from(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let Some(text) = self.selected_text() else {
            return;
        };
        let (id, time) = (text.id.clone(), time_of(text));
        let from = Duration::try_from_secs_f64(seconds).unwrap_or_default();
        // One that would be over by then moves.
        let to = match from < time.end {
            true => time.end,
            false => from + (time.end - time.start),
        };
        self.set_text_time(&id, from..to, (&format!("from {id}"), false), cx);
    }

    fn set_to(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let Some(text) = self.selected_text() else {
            return;
        };
        let (id, from) = (text.id.clone(), time_of(text).start);
        let to = Duration::try_from_secs_f64(seconds).unwrap_or_default();
        // A number that is being typed may be too small at first.
        if to > from {
            self.set_text_time(&id, from..to, (&format!("to {id}"), false), cx);
        }
    }

    /// The choice of what is edited, and what goes with it.
    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.tab()?;
        let has_video = !self.take.as_ref()?.tiles.is_empty();
        let tabs = Tab::ALL.into_iter();
        let tabs: Vec<_> = tabs.filter(|tab| has_video || *tab != Tab::Text).collect();
        let count = self.edit.texts.len();
        let titles = tabs.iter().map(|tab| match tab {
            Tab::Tracks => "Tracks".into(),
            Tab::Effects => "Effects".into(),
            Tab::Text if count == 0 => "Text".into(),
            Tab::Text => format!("Text ({count})").into(),
        });
        let player = cx.weak_entity();
        let choice = Segmented::new(
            "edit-tab",
            "What is edited",
            titles.collect(),
            tabs.iter().position(|tab| *tab == open),
        )
        .on_change(move |index, _, cx| {
            // Fails when the player is gone.
            let _ = player.update(cx, |player, cx| player.open_tab(tabs[index], cx));
        });
        let button = match open {
            Tab::Effects => Some(self.render_reset_all(cx)),
            _ => has_video.then(|| self.render_add_text(cx)),
        };
        let row = div()
            .size_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(u(8.0))
            .child(choice)
            .children(button);
        Some(row.into_any_element())
    }

    fn render_add_text(&self, cx: &mut Context<Self>) -> AnyElement {
        let target = self.text_target();
        let title = target.and_then(|tile| self.take.as_ref()?.tiles.get(tile));
        let about = match title {
            Some(tile) => format!("Add a text to {}", tile.label),
            None => "Turn a video on first".to_owned(),
        };
        Button::new("add-text")
            .outline()
            .small()
            .icon(icon("plus", 14.0, cx.tokens().text_secondary))
            .title("Add text")
            .tooltip(hint(&about, Press::AddText, cx))
            .disabled(target.is_none() || self.is_locked())
            .on_click(cx.listener(|this, _, window, cx| {
                this.press(Press::AddText, false, window, cx);
            }))
            .into_any_element()
    }

    fn render_reset_all(&self, cx: &mut Context<Self>) -> AnyElement {
        let offer = self.reset_all_offer();
        Button::new("reset-all-effects")
            .outline()
            .small()
            .title("Reset all")
            .tooltip("Take back the fades and every effect on a video or sound")
            .disabled(offer.is_none())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(offer) = &offer {
                    this.act(&offer.act, cx);
                }
            }))
            .into_any_element()
    }

    pub(super) fn render_text_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_text().cloned();
        let letters = selected
            .as_ref()
            .map(|text| text.letters(self.canvas_of(text)));
        let fonts = self.texts_mut().and_then(|texts| texts.fonts.clone());
        // It is taken out, as making it changes the player.
        let fields = self.texts_mut().and_then(|texts| texts.fields.take());
        let mut fields = fields.unwrap_or_else(|| Fields::new(window, cx));
        if let (Some(text), Some(letters)) = (&selected, letters) {
            fields.sync(text, letters, fonts.as_deref(), window, cx);
        }
        let wants_typing = self
            .texts_mut()
            .is_some_and(|texts| std::mem::take(&mut texts.wants_typing));
        if wants_typing && selected.is_some() {
            fields.words.update(cx, |field, cx| {
                field.select_all(window, cx);
                field.focus(window, cx);
            });
        }
        let shown = match &selected {
            Some(text) => Some(self.render_fields(text, &mut fields, wants_typing, window, cx)),
            None if self.edit.texts.is_empty() => None,
            // The list keeps its width when one is selected: a row must not move below the pointer.
            None => Some(advice("Select a text to change it.", cx)),
        };
        let scroll = fields.scroll.clone();
        if let Some(texts) = self.texts_mut() {
            texts.fields = Some(fields);
        }
        let has_moved = self
            .texts_mut()
            .is_some_and(|texts| std::mem::take(&mut texts.has_moved));
        let list = self.render_text_list(has_moved.then_some(&scroll), window, cx);
        let panel = div().size_full().relative();
        let page = (self.page_scroll.as_ref()).filter(|_| wants_typing || has_moved);
        let panel = match page {
            // Where the player is a part of what scrolls, the panel itself may be out of view.
            Some(page) => reveal(panel, page),
            None => panel,
        };
        panel
            .child(
                div()
                    .id("text-panel")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(u(PANEL_INSET))
                    .pb(u(PANEL_INSET))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .gap(u(8.0))
                            .child(div().flex_1().min_w(u(190.0)).child(list))
                            .children(shown.map(|shown| {
                                // Two thirds, or all of it below the list.
                                div().flex_basis(u(360.0)).flex_grow(2.0).child(shown)
                            })),
                    ),
            )
            .vertical_scrollbar(&scroll)
            .into_any_element()
    }

    /// `scroll` has to be moved to the selected one, if it is there.
    fn render_text_list(
        &self,
        scroll: Option<&ScrollHandle>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(focus) = self.editing.as_ref().map(|now| now.texts.list.clone()) else {
            return div().into_any_element();
        };
        if self.edit.texts.is_empty() {
            return advice(
                "No texts yet. A text is on the video it was added to, and is saved with it.",
                cx,
            );
        }
        let selected = self.selected_text().map(|text| text.id.clone());
        let has_keys = focus.is_focused(window) && window.last_input_was_keyboard();
        let tiles = self.take.iter().flat_map(|take| take.tiles.iter());
        let has_more_videos = tiles.count() > 1;
        // The top one covers the ones below.
        let rows = self.edit.texts.iter().enumerate().rev().map(|(at, text)| {
            let is_selected = selected.as_ref() == Some(&text.id);
            let time = time_of(text);
            let mut detail = format!("{} to {}", clock(time.start), clock(time.end));
            if has_more_videos {
                let take = self.take.as_ref();
                let video = take.and_then(|take| take.tile(&text.tile));
                let video = video.map_or("a video that is gone", |tile| &tile.label);
                detail = format!("{detail}, {video}");
            }
            let row = Row {
                about: detail.into(),
                is_selected,
                has_ring: is_selected && has_keys,
                ..Row::new(Lead::Icon("type"), name_of(text))
            };
            let id = text.id.clone();
            let player = cx.weak_entity();
            let menu_id = text.id.clone();
            let is_locked = self.is_locked();
            let delete = icon_button(
                ("delete-text", at),
                "trash",
                format!("Delete \u{201c}{}\u{201d}", name_of(text)),
                cx,
            )
            .disabled(is_locked)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                this.act_on_text(&id, TextAct::Delete, cx);
            }));
            let list = focus.clone();
            // The row would take the press as well.
            let delete = div()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(delete);
            let row = row
                .render(("text", at), Some(delete.into_any_element()), cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        list.focus(window, cx);
                        this.go_to_text(at, cx);
                        if event.click_count == 2
                            && let Some(id) = this.selected_text().map(|text| text.id.clone())
                        {
                            this.act_on_text(&id, TextAct::Type, cx);
                        }
                    }),
                )
                .entry_menu_of(
                    player,
                    is_selected.then_some(&focus),
                    move |player, _, cx| player.select_text(Some(&menu_id), cx),
                    move |player, menu, _, cx| {
                        Self::entry_menu(&player.downgrade(), Entry::Text(at), menu, cx)
                    },
                );
            match scroll.filter(|_| is_selected) {
                Some(scroll) => reveal(div().w_full().child(row), scroll).into_any_element(),
                None => row.into_any_element(),
            }
        });
        let rows: Vec<AnyElement> = rows.collect();
        div()
            .id("texts")
            .role(Role::ListBox)
            .aria_label("Texts on this recording")
            .test_support()
            .track_focus(&focus)
            .entry_menus(&focus)
            .w_full()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // Here these go through the list. All others are those of the player.
                let by = if all::MOVE_TEXT_UP.pressed(&event.keystroke) {
                    -1
                } else if all::MOVE_TEXT_DOWN.pressed(&event.keystroke) {
                    1
                } else {
                    return;
                };
                cx.stop_propagation();
                this.step_text(by, cx);
            }))
            .children(rows)
            .into_any_element()
    }

    fn render_fields(
        &self,
        shown: &TextLayer,
        fields: &mut Fields,
        wants_typing: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_locked = self.is_locked();
        let can = !is_locked;
        let toggle = |id: &'static str,
                      sign: &'static str,
                      title: &'static str,
                      is_on: bool,
                      change: fn(&mut TextLayer),
                      cx: &mut Context<Self>| {
            toggle_button(id, sign, title, (is_on, can), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.change_selected("", change, cx)))
                .into_any_element()
        };
        let words = div()
            .w(u(WORDS))
            .keeps_field_menu()
            .child(
                Textarea::new(&fields.words)
                    .aria_label("Text to show")
                    .disabled(is_locked)
                    .h(u(48.0))
                    .text_size(u(text::BODY)),
            )
            .into_any_element();
        let font = div()
            .w(u(200.0))
            .child(
                Select::new(&fields.font)
                    .id("text-font")
                    .accessibility_label("Font")
                    .search_placeholder("Search")
                    .disabled(is_locked)
                    .small()
                    .text_size(u(text::BODY)),
            )
            .into_any_element();
        let number = |field: &NumberField| field.render(is_locked, window, cx).into_any_element();
        let (size, wrap) = (number(&fields.size), number(&fields.wrap));
        let (from, to) = (number(&fields.from), number(&fields.to));
        let bold = toggle(
            "text-bold",
            "bold",
            "Bold",
            shown.bold,
            |text| {
                text.bold = !text.bold;
            },
            cx,
        );
        let italic = toggle(
            "text-italic",
            "italic",
            "Italic",
            shown.italic,
            |text| {
                text.italic = !text.italic;
            },
            cx,
        );
        const ALIGNS: [TextAlign; 3] = [TextAlign::Left, TextAlign::Center, TextAlign::Right];
        let player = cx.weak_entity();
        let align = Segmented::new(
            "text-align",
            "Where lines begin",
            vec!["Left".into(), "Center".into(), "Right".into()],
            ALIGNS.iter().position(|align| *align == shown.align),
        )
        .disabled(is_locked)
        .on_change(move |index, _, cx| {
            // Fails when the player is gone.
            let _ = player.update(cx, |player, cx| {
                player.change_selected("", |text| text.align = ALIGNS[index], cx);
            });
        })
        .into_any_element();
        let has_ground = shown.background.is_some();
        let ground = toggle(
            "text-background",
            "highlighter",
            "A color behind the text",
            has_ground,
            |text| {
                text.background = match text.background {
                    Some(_) => None,
                    None => Some(BEHIND),
                };
            },
            cx,
        );
        let ground_color = has_ground.then(|| {
            swatch(
                &fields.behind,
                shown.background,
                "Color behind the text",
                cx,
            )
        });
        let is_wrapped = shown.wrap > 0.0;
        let wraps = toggle(
            "text-wrap",
            "text-wrap",
            "Break lines at a width",
            is_wrapped,
            |text| text.wrap = if text.wrap > 0.0 { 0.0 } else { WRAP },
            cx,
        );
        let unit = |words: &'static str| {
            let color = cx.tokens().text_secondary;
            div().text_color(color).child(words).into_any_element()
        };
        let wrap_width = is_wrapped.then(|| [wrap, unit("% of the width")]);
        let here = |id: &'static str, title: &'static str, act: TextAct| {
            let id_of = shown.id.clone();
            Button::new(id)
                .ghost()
                .small()
                .title(title)
                .tooltip(hint(
                    match act {
                        TextAct::StartHere => "Begin with the picture that is shown",
                        _ => "End after the picture that is shown",
                    },
                    Press::Text(act),
                    cx,
                ))
                .disabled(is_locked)
                .on_click(cx.listener(move |this, _, _, cx| this.act_on_text(&id_of, act, cx)))
                .into_any_element()
        };
        let start_here = here("text-start-here", "Start here", TextAct::StartHere);
        let end_here = here("text-end-here", "End here", TextAct::EndHere);

        let color = swatch(&fields.color, Some(shown.color), "Color of the text", cx);
        let mut rows = vec![
            row("Text", cx, [words]),
            row("Font", cx, [font, size, bold, italic]),
            row("Color", cx, [color, ground].into_iter().chain(ground_color)),
            row(
                "Lines",
                cx,
                [align, wraps]
                    .into_iter()
                    .chain(wrap_width.into_iter().flatten()),
            ),
            row(
                "Time",
                cx,
                [from, unit("to"), to, unit("s"), start_here, end_here],
            ),
        ];
        rows.extend(self.render_video_choice(shown, cx));
        let scroll = fields.scroll.clone();
        let mut rows = fields.rows.wrap(rows, &scroll, window, cx);
        if wants_typing {
            // The words come first.
            let words = rows.remove(0);
            let words = reveal(div().w_full().child(words), &scroll);
            rows.insert(0, words.into_any_element());
        }
        div()
            .id("text-fields")
            .role(Role::Group)
            .aria_label("The selected text")
            .test_support()
            .track_focus(&fields.focus)
            .w_full()
            .children(rows)
            .into_any_element()
    }

    /// Which video the text is on, where there are more.
    fn render_video_choice(&self, shown: &TextLayer, cx: &mut Context<Self>) -> Option<AnyElement> {
        let take = self.take.as_ref().filter(|take| take.tiles.len() > 1)?;
        let now = take.tile(&shown.tile);
        let title = now.map_or_else(|| "None".to_owned(), |tile| tile.label.clone());
        let titles: Vec<(SharedString, bool)> = (take.tiles.iter())
            .map(|tile| (tile.label.clone().into(), tile.id == shown.tile))
            .collect();
        let (player, id) = (cx.weak_entity(), shown.id.clone());
        let choice = Button::new("text-video")
            .outline()
            .small()
            .title(title.clone())
            .dropdown_caret(true)
            .disabled(self.is_locked())
            .accessibility_label(format!("The video it is on: {title}"))
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                titles
                    .iter()
                    .enumerate()
                    .fold(menu, |menu, (tile, (title, is_on))| {
                        let item = PopupMenuItem::new(title.clone()).checked(*is_on);
                        let (player, id) = (player.clone(), id.clone());
                        menu.item(item.on_click(move |_, _, cx| {
                            // Fails when the player is gone.
                            let _ = player.update(cx, |player, cx| {
                                player.move_text_to(&id, tile, cx);
                            });
                        }))
                    })
            });
        Some(row("Video", cx, [choice.into_any_element()]))
    }
}
