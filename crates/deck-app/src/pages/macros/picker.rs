//! A list to choose from that opens from a button: search field on top, sections below, and the
//! keyboard does everything.

use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{ICON_GAP, ListRow, ROW_INSET, SectionHeader, icon};
use deck_core::fuzzy::FuzzyMatcher;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::*;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

/// How wide the list is, in design pixels.
const WIDTH: f32 = 344.0;
/// How high its rows may get together.
const MAX_HEIGHT: f32 = 288.0;
const ROW: f32 = 32.0;
/// How many rows are drawn at most. Whoever wants more types a letter.
const MAX_ROWS: usize = 160;

actions!(
    macro_picker,
    [
        /// Selects the entry below.
        Next,
        /// Selects the entry above.
        Previous,
        /// Takes the selected entry.
        Take,
        /// Closes the list.
        Close,
    ]
);

/// Registers the keys of the list.
pub fn bind_keys(cx: &mut App) {
    for context in ["MacroPicker", "MacroPicker > Input"] {
        let context = Some(context);
        cx.bind_keys([
            KeyBinding::new("down", Next, context),
            KeyBinding::new("up", Previous, context),
            KeyBinding::new("enter", Take, context),
            KeyBinding::new("escape", Close, context),
        ]);
    }
}

/// Something to choose.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Choice {
    /// What the owner knows it by.
    pub id: String,
    pub title: SharedString,
    /// Quiet text after the title, which is searched, too.
    pub detail: SharedString,
    pub icon: SharedString,
    /// An image file in place of the icon, such as that of an application.
    pub image: Option<Arc<Path>>,
    /// The title above it and the others that have the same. Entries of a section stand together.
    pub section: SharedString,
}

/// What the user did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerEvent {
    /// Chose the entry with this id, or typed it, where that is allowed.
    Chosen(String),
    /// Wants nothing.
    Closed,
}

struct Found {
    /// Index into the choices; `None` for what was typed.
    choice: Option<usize>,
    highlights: Vec<Range<usize>>,
}

/// The list in the popover.
pub struct Picker {
    search: Entity<InputState>,
    label: SharedString,
    choices: Vec<Choice>,
    found: Vec<Found>,
    selected: usize,
    /// Whether what is typed can be chosen as it is, with these words in front of it.
    free_text: Option<SharedString>,
    note: Option<SharedString>,
    scroll: ScrollHandle,
    /// Whether the search field has been given the keyboard.
    is_shown: bool,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    /// A list with these entries. The label is in the empty search field.
    pub fn new(
        label: impl Into<SharedString>,
        choices: Vec<Choice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let label = label.into();
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(format!("{label}\u{2026}")));
        cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.selected = 0;
                this.find(cx);
            }
        })
        .detach();
        let mut this = Self {
            search,
            label,
            choices,
            found: Vec::new(),
            selected: 0,
            free_text: None,
            note: None,
            scroll: ScrollHandle::new(),
            is_shown: false,
        };
        this.find(cx);
        this
    }

    /// Lets the user take what is typed; `verb` is in front of it: "Add".
    pub fn with_free_text(mut self, verb: impl Into<SharedString>) -> Self {
        self.free_text = Some(verb.into());
        self
    }

    /// A quiet line at the bottom.
    pub fn with_note(mut self, note: Option<SharedString>) -> Self {
        self.note = note;
        self
    }

    /// Changes the quiet line at the bottom.
    pub fn set_note(&mut self, note: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.note = Some(note.into());
        cx.notify();
    }

    /// Replaces the entries, such as when a slow list has arrived.
    pub fn set_choices(&mut self, choices: Vec<Choice>, cx: &mut Context<Self>) {
        self.choices = choices;
        self.find(cx);
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        self.found = search(&self.choices, &query);
        let is_known = |choice: &Choice| choice.id == query || choice.title == *query;
        if self.free_text.is_some() && !query.is_empty() && !self.choices.iter().any(is_known) {
            self.found.push(Found {
                choice: None,
                highlights: Vec::new(),
            });
        }
        self.selected = self.selected.min(self.found.len().saturating_sub(1));
        cx.notify();
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.found.len();
        if count > 0 {
            self.selected = (self.selected + if down { 1 } else { count - 1 }) % count;
            self.scroll.scroll_to_item(self.line_of(self.selected));
            cx.notify();
        }
    }

    /// The place among the lines, headers included, of an entry.
    fn line_of(&self, index: usize) -> usize {
        let headers = (0..=index).filter(|index| self.has_header(*index)).count();
        // The first header comes along.
        if index == 0 { 0 } else { index + headers }
    }

    fn section(&self, index: usize) -> Option<&SharedString> {
        let choice = &self.choices[self.found.get(index)?.choice?];
        Some(&choice.section).filter(|section| !section.is_empty())
    }

    fn has_header(&self, index: usize) -> bool {
        let section = self.section(index);
        section.is_some() && (index == 0 || self.section(index - 1) != section)
    }

    fn take(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(found) = self.found.get(index) else {
            return;
        };
        let id = match found.choice {
            Some(choice) => self.choices[choice].id.clone(),
            None => self.search.read(cx).value().trim().to_owned(),
        };
        cx.emit(PickerEvent::Chosen(id));
    }
}

/// The entries for a query. The sections stay together, the one with the best entry first.
fn search(choices: &[Choice], query: &str) -> Vec<Found> {
    let matcher = FuzzyMatcher::new(query);
    let mut found: Vec<(i32, usize, Vec<Range<usize>>)> = choices
        .iter()
        .enumerate()
        .filter_map(|(index, choice)| {
            let in_title = matcher.matches(&choice.title);
            // What is only in the details counts less than anything in a title.
            in_title
                .map(|found| (found.score, index, found.ranges(&choice.title)))
                .or_else(|| {
                    let all = format!("{} {}", choice.title, choice.detail);
                    let found = matcher.matches(&all)?;
                    Some((found.score / 2, index, Vec::new()))
                })
        })
        .collect();
    if !query.is_empty() {
        found.sort_by_key(|(score, index, _)| (std::cmp::Reverse(*score), *index));
        let mut sections: Vec<&SharedString> = Vec::new();
        for (_, index, _) in &found {
            let section = &choices[*index].section;
            if !sections.contains(&section) {
                sections.push(section);
            }
        }
        found.sort_by_cached_key(|(_, index, _)| {
            let section = &choices[*index].section;
            sections.iter().position(|known| *known == section)
        });
    }
    found
        .into_iter()
        .take(MAX_ROWS)
        .map(|(_, index, highlights)| Found {
            choice: Some(index),
            highlights,
        })
        .collect()
}

impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.is_shown {
            self.is_shown = true;
            // A popover that a click opens focuses itself before this list exists. Not at once:
            // the popover still has to note where the focus goes back to.
            let search = self.search.focus_handle(cx);
            window.defer(cx, move |window, cx| search.focus(window, cx));
        }
        let tokens = cx.tokens().clone();
        let mut lines: Vec<AnyElement> = Vec::new();
        let count = self.found.len();
        for (index, found) in self.found.iter().enumerate() {
            if self.has_header(index)
                && let Some(section) = self.section(index)
            {
                lines.push(SectionHeader::new(section.clone()).into_any_element());
            }
            let row = match found.choice {
                Some(choice) => {
                    let choice = &self.choices[choice];
                    let row = ListRow::new(("choice", index), choice.title.clone())
                        .highlights(found.highlights.clone())
                        .subtitle(choice.detail.clone());
                    match &choice.image {
                        Some(image) => row.image(image.clone()),
                        None if choice.icon.is_empty() => row,
                        None => row.icon(choice.icon.clone()),
                    }
                }
                None => {
                    let verb = self.free_text.clone().unwrap_or_default();
                    let typed = self.search.read(cx).value();
                    let title = format!("{verb} \u{201c}{}\u{201d}", typed.trim());
                    ListRow::new(("choice", index), title).icon("plus")
                }
            };
            lines.push(
                row.height(ROW)
                    .selected(index == self.selected)
                    .position(index, count)
                    .on_click(cx.listener(move |this, _, _, cx| this.take(index, cx)))
                    .into_any_element(),
            );
        }
        let is_empty = lines.is_empty();
        div()
            .key_context("MacroPicker")
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Take, _, cx| this.take(this.selected, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PickerEvent::Closed)))
            .w(u(WIDTH))
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(
                div()
                    .h(u(40.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(ICON_GAP))
                    .px(u(ROW_INSET + 4.0))
                    .child(icon("search", 14.0, tokens.text_tertiary))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .id("picker-search")
                                .aria_label(self.label.clone())
                                .appearance(false)
                                .px_0()
                                .text_size(u(text::BODY)),
                        ),
                    ),
            )
            .child(div().h(px(1.0)).flex_none().bg(tokens.separator))
            .child(if is_empty {
                let text = if self.choices.is_empty() {
                    "Nothing to choose from."
                } else {
                    "Nothing matches."
                };
                div()
                    .px(u(ROW_INSET + 4.0))
                    .py(u(12.0))
                    .text_color(tokens.text_secondary)
                    .child(text)
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .child(
                        div()
                            .id("choices")
                            .role(Role::ListBox)
                            .aria_label(self.label.clone())
                            .test_support()
                            .max_h(u(MAX_HEIGHT))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .p(u(4.0))
                            .children(lines),
                    )
                    .vertical_scrollbar(&self.scroll)
                    .into_any_element()
            })
            .children(self.note.clone().map(|note| {
                div()
                    .flex_none()
                    .id("note")
                    .role(Role::Label)
                    .aria_label(note.clone())
                    .test_support()
                    .border_t_1()
                    .border_color(tokens.separator)
                    .px(u(ROW_INSET + 4.0))
                    .py(u(8.0))
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_tertiary)
                    .child(note)
            }))
    }
}

/// The button that opens the list, with the list while it is open.
pub fn picker_button(
    id: impl Into<ElementId>,
    trigger: Button,
    open: Option<Entity<Picker>>,
    on_open: impl Fn(bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Popover {
    let is_open = open.is_some();
    let popover = Popover::new(id)
        .p_0()
        .open(is_open)
        .on_open_change(move |open, window, cx| on_open(*open, window, cx))
        .trigger(trigger);
    match open {
        Some(picker) => popover
            .track_focus(&picker.focus_handle(cx))
            .content(move |_, _, _| picker.clone()),
        None => popover,
    }
}
