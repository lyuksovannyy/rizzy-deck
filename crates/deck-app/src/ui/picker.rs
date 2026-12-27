//! A list to choose from that opens from a button: search field on top, sections below, and the
//! keyboard does everything.

use super::{ICON_GAP, ListRow, ROW_INSET, SectionHeader, SteadyTooltip as _, icon};
use crate::theme::{ActiveTokens as _, text, u};
use deck_core::fuzzy::FuzzyMatcher;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

/// How wide the list is, in design pixels.
const WIDTH: f32 = 344.0;
/// How high its rows may get together.
const MAX_HEIGHT: f32 = 304.0;
const ROW: f32 = 32.0;
/// The space above the first row and below the last.
const PADDING: f32 = 4.0;
/// How many rows are drawn at most. Whoever wants more types a letter.
/// Enough for all currencies.
const MAX_ROWS: usize = 240;

actions!(
    picker,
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
    for context in ["Picker", "Picker > Input"] {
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
    /// Not in the list until something is typed that fits it, such as one of all programs there are.
    pub only_found: bool,
}

/// What becomes of a text that is typed and is none of the entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typed {
    /// What the id of the choice starts with; the text follows.
    pub prefix: SharedString,
    /// The words in front of the text: "Add".
    pub verb: SharedString,
    pub detail: SharedString,
    pub icon: SharedString,
    /// Also offered if an entry has that name.
    pub always: bool,
}

/// Something that is not in the list, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub title: SharedString,
    pub reason: SharedString,
}

/// What the user did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerEvent {
    /// Chose the entry with this id, or typed it, where that is allowed.
    Chosen(String),
    /// Wants nothing.
    Closed,
}

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// By its index.
    Choice(usize),
    /// What was typed, taken in one of the ways there are.
    Typed(usize),
    /// Shows the rest of the section that this choice is in, which has as many entries.
    More(usize, usize),
}

struct Found {
    row: Row,
    highlights: Vec<Range<usize>>,
}

/// The list in the popover.
pub struct Picker {
    search: Entity<InputState>,
    label: SharedString,
    choices: Vec<Choice>,
    found: Vec<Found>,
    selected: usize,
    /// The ways in which what is typed can be chosen as it is.
    typed: Vec<Typed>,
    note: Option<SharedString>,
    left_out: Vec<LeftOut>,
    /// How many entries of a section are shown before something is typed.
    limit: usize,
    /// The sections that are shown whole.
    whole: Vec<SharedString>,
    min_width: Pixels,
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
            typed: Vec::new(),
            note: None,
            left_out: Vec::new(),
            limit: usize::MAX,
            whole: Vec::new(),
            min_width: px(0.0),
            scroll: ScrollHandle::new(),
            is_shown: false,
        };
        this.find(cx);
        this
    }

    /// Lets the user take what is typed; `verb` is in front of it: "Add".
    pub fn with_free_text(self, verb: impl Into<SharedString>) -> Self {
        self.with_typed(vec![Typed {
            prefix: SharedString::default(),
            verb: verb.into(),
            detail: SharedString::default(),
            icon: "plus".into(),
            always: false,
        }])
    }

    /// The same with several meanings of what is typed.
    pub fn with_typed(mut self, typed: Vec<Typed>) -> Self {
        self.typed = typed;
        self
    }

    /// Shows only the first entries of a long section, and a row that shows the others.
    pub fn with_limit(mut self, limit: usize, cx: &mut Context<Self>) -> Self {
        self.limit = limit;
        self.find(cx);
        self
    }

    /// At least as wide as this.
    pub fn set_min_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
        if self.min_width != width {
            self.min_width = width;
            cx.notify();
        }
    }

    /// What is missing in the list. The user is told why when they look for it.
    /// Until then the quiet line is `note`.
    pub fn set_left_out(
        &mut self,
        left_out: Vec<LeftOut>,
        note: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        (self.left_out, self.note) = (left_out, note);
        self.find(cx);
    }

    /// The line at the bottom: why something that the user looks for is not in the list, or else
    /// what the owner has to say.
    fn bottom_line(&self, cx: &App) -> Option<SharedString> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        // Letters that are somewhere in it do not mean that it was asked for.
        let fits = |left_out: &&LeftOut| {
            let title = left_out.title.to_lowercase();
            let starts = title.match_indices(&query).map(|(at, _)| at);
            let mut words = starts.map(|at| title[..at].chars().next_back());
            words.any(|before| before.is_none_or(|c| !c.is_alphanumeric()))
        };
        let mut missing = self.left_out.iter().filter(fits);
        let asked = match query.is_empty() {
            // Nothing to choose at all has a reason as well.
            true => self.left_out.first().filter(|_| self.found.is_empty()),
            false => missing.next(),
        };
        let Some(LeftOut { title, reason }) = asked else {
            return self.note.clone();
        };
        Some(format!("\u{201c}{title}\u{201d} is not offered. {reason}").into())
    }

    /// The line at the bottom, as it is shown.
    pub fn note(&self, cx: &App) -> Option<SharedString> {
        self.bottom_line(cx)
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

    /// Looks for this, as if the user had typed it.
    pub fn search_for(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.search
            .update(cx, |search, cx| search.set_value(text, window, cx));
        self.selected = 0;
        self.find(cx);
    }

    /// Replaces the entries, such as when a slow list has arrived.
    pub fn set_choices(&mut self, choices: Vec<Choice>, cx: &mut Context<Self>) {
        self.choices = choices;
        self.find(cx);
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        self.found = search(&self.choices, &query);
        if query.is_empty() {
            self.shorten();
        } else {
            let is_same = |title: &str| title.to_lowercase() == query.to_lowercase();
            let mut choices = self.choices.iter();
            let is_known = choices.any(|choice| choice.id == query || is_same(&choice.title))
                || self
                    .left_out
                    .iter()
                    .any(|left_out| is_same(&left_out.title));
            let typed = self.typed.iter().enumerate();
            let typed = typed.filter(|(_, typed)| typed.always || !is_known);
            self.found.extend(typed.map(|(index, _)| Found {
                row: Row::Typed(index),
                highlights: Vec::new(),
            }));
        }
        self.selected = self.selected.min(self.found.len().saturating_sub(1));
        cx.notify();
    }

    /// Leaves out what goes beyond the limit of each section.
    fn shorten(&mut self) {
        let mut counts: Vec<(SharedString, usize)> = Vec::new();
        for found in &self.found {
            let Row::Choice(choice) = found.row else {
                continue;
            };
            let section = &self.choices[choice].section;
            match counts.iter_mut().find(|(known, _)| known == section) {
                Some((_, count)) => *count += 1,
                None => counts.push((section.clone(), 1)),
            }
        }
        for (section, count) in counts {
            // A row that shows one more could be that one.
            if count <= self.limit.saturating_add(1) || self.whole.contains(&section) {
                continue;
            }
            let choices = &self.choices;
            let in_section = |found: &Found| match found.row {
                Row::Choice(choice) => choices[choice].section == section,
                _ => false,
            };
            let Some(first) = self.found.iter().position(in_section) else {
                continue;
            };
            let rest = first + self.limit;
            if let Row::Choice(choice) = self.found[rest].row {
                self.found[rest] = Found {
                    row: Row::More(choice, count),
                    highlights: Vec::new(),
                };
                self.found.drain(rest + 1..first + count);
            }
        }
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
        let choice = match self.found.get(index)?.row {
            Row::Choice(choice) | Row::More(choice, _) => &self.choices[choice],
            Row::Typed(_) => return None,
        };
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
        let id = match found.row {
            Row::Choice(choice) => self.choices[choice].id.clone(),
            Row::Typed(typed) => {
                let text = self.search.read(cx).value();
                format!("{}{}", self.typed[typed].prefix, text.trim())
            }
            Row::More(choice, _) => {
                self.whole.push(self.choices[choice].section.clone());
                self.selected = index;
                self.find(cx);
                return;
            }
        };
        cx.emit(PickerEvent::Chosen(id));
    }

    /// How high the list is: all of it, or as much as there is room for. Half of a row at the end
    /// shows that there is more.
    fn height(&self) -> f32 {
        let mut y = PADDING;
        let mut cut = None;
        for index in 0..self.found.len() {
            if self.has_header(index) {
                y += SectionHeader::HEIGHT;
            }
            if y + ROW / 2.0 <= MAX_HEIGHT {
                cut = Some(y + ROW / 2.0);
            }
            y += ROW;
        }
        match y + PADDING <= MAX_HEIGHT {
            true => y + PADDING,
            false => cut.unwrap_or(MAX_HEIGHT),
        }
    }
}

/// The entries for a query. The sections stay together, the one with the best entry first.
fn search(choices: &[Choice], query: &str) -> Vec<Found> {
    let matcher = FuzzyMatcher::new(query);
    let mut found: Vec<(i32, usize, Vec<Range<usize>>)> = choices
        .iter()
        .enumerate()
        .filter(|(_, choice)| !query.is_empty() || !choice.only_found)
        .filter_map(|(index, choice)| {
            // Whoever types an id, such as the code of a currency, means that and nothing like it.
            if !query.is_empty() && choice.id.eq_ignore_ascii_case(query) {
                let found = matcher.matches(&choice.title);
                let highlights = found.map(|found| found.ranges(&choice.title));
                return Some((i32::MAX, index, highlights.unwrap_or_default()));
            }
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
            row: Row::Choice(index),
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
        let rem = window.rem_size();
        let width = u(WIDTH).to_pixels(rem).max(self.min_width);
        let mut lines: Vec<AnyElement> = Vec::new();
        let count = self.found.len();
        for (index, found) in self.found.iter().enumerate() {
            if self.has_header(index)
                && let Some(section) = self.section(index)
            {
                lines.push(SectionHeader::new(section.clone()).into_any_element());
            }
            let mut cut = None;
            let row = match found.row {
                Row::Choice(choice) => {
                    let choice = &self.choices[choice];
                    // The room for a title: without the insets of the row and the list, and the icon.
                    let room = width - u(ROW_INSET * 2.0 + 16.0 + ICON_GAP + 8.0).to_pixels(rem);
                    let is_cut = is_wider(&choice.title, room, window);
                    cut = is_cut.then(|| choice.title.clone());
                    let row = ListRow::new(("choice", index), choice.title.clone())
                        .highlights(found.highlights.clone())
                        .subtitle(choice.detail.clone());
                    match &choice.image {
                        Some(image) => row.image(image.clone()),
                        None if choice.icon.is_empty() => row,
                        None => row.icon(choice.icon.clone()),
                    }
                }
                Row::Typed(typed) => {
                    let typed = &self.typed[typed];
                    let text = self.search.read(cx).value();
                    let title = format!("{} \u{201c}{}\u{201d}", typed.verb, text.trim());
                    ListRow::new(("choice", index), title)
                        .subtitle(typed.detail.clone())
                        .icon(typed.icon.clone())
                }
                Row::More(_, all) => {
                    ListRow::new(("choice", index), format!("Show all {all}")).icon("chevron-down")
                }
            };
            let row = row
                .height(ROW)
                .selected(index == self.selected)
                .position(index, count)
                .on_click(cx.listener(move |this, _, _, cx| this.take(index, cx)));
            // One element for each line, or the list would scroll to another one.
            lines.push(match cut {
                None => row.into_any_element(),
                Some(title) => div()
                    .id(("cut", index))
                    .flex_none()
                    .steady_tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                    .child(row)
                    .into_any_element(),
            });
        }
        let is_empty = lines.is_empty();
        let note = self.bottom_line(cx);
        div()
            .key_context("Picker")
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Take, _, cx| this.take(this.selected, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PickerEvent::Closed)))
            .w(width)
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
                            .h(u(self.height()))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .p(u(PADDING))
                            .children(lines),
                    )
                    .child(
                        // Seen without scrolling, or nobody would know that there is more.
                        div()
                            .absolute()
                            .inset_0()
                            .child(Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Always)),
                    )
                    .into_any_element()
            })
            .children(note.map(|note| {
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

/// Whether a line of text in the size of a list takes more room than there is.
pub fn is_wider(line: &SharedString, room: Pixels, window: &Window) -> bool {
    let size = u(text::BODY).to_pixels(window.rem_size());
    let run = window.text_style().to_run(line.len());
    let shaped = (window.text_system()).shape_line(line.clone(), size, &[run], None);
    shaped.width > room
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
