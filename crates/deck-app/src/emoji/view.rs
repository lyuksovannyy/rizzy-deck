//! The user interface of the picker.

use super::forms::{Form, Forms};
use super::glyphs::{self, Coverage, Drawn};
use super::layout::{Item, Layout, Line, Of, Section, Shape, Step};
use super::{EmojiStart, category_icon};
use crate::bridge;
use crate::mod_key;
use crate::pages;
use crate::services::deliver::{Delivery, deliver};
use crate::services::{EmojiSettings, Services, StyleRows};
use crate::theme::{ActiveTokens as _, radius, text, to_px, u};
use crate::ui::{EmptyState, ICON_GAP, Keycaps, ListRow, ROW_INSET, SectionHeader, icon};
use deck_core::settings::Section as _;
use deck_emoji::{Catalog, Found, Kind, Usage, search, style};
use gpui_kit::base::{
    ElementExt as _, TestSupportExt as _, VirtualListScrollHandle, v_virtual_list,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

actions!(
    emoji,
    [
        /// Selects what is above.
        GoUp,
        /// Selects what is below.
        GoDown,
        /// Selects what is to the left.
        GoLeft,
        /// Selects what is to the right.
        GoRight,
        /// Moves the selection a page up.
        GoPageUp,
        /// Moves the selection a page down.
        GoPageDown,
        /// Selects the first entry.
        GoFirst,
        /// Selects the last entry.
        GoLast,
        /// Delivers the selected entry, or the ones that were collected, and closes the picker.
        Pick,
        /// Adds the selected entry to the ones that are delivered together.
        Collect,
        /// Removes the entry that was collected last.
        Uncollect,
        /// Copies instead of what the settings say.
        CopyPick,
        /// Shows the skin tones and variants of the selected emoji.
        ShowForms,
        /// Goes on to the next part: the search, the grid, the categories.
        NextPart,
        /// Goes back to the part before.
        PreviousPart,
        /// Closes the innermost thing that is open, in the end the picker.
        Leave,
    ]
);

/// Around everything.
const CONTEXT: &str = "EmojiPicker";
/// Around the search field. With "moving" the arrow keys move the selection and not the cursor, and
/// with "empty" there is nothing to delete. With "end" it is behind the last letter.
const SEARCH_CONTEXT: &str = "EmojiSearch";
/// The grid, while it has the keyboard.
const GRID_CONTEXT: &str = "EmojiGrid";
/// The categories, while they have the keyboard.
const RAIL_CONTEXT: &str = "EmojiRail";
/// The skin tones, while they are open.
const FORMS_CONTEXT: &str = "EmojiForms";

const SEARCH_HEIGHT: f32 = 56.0;
const FOOTER_HEIGHT: f32 = 40.0;
/// The side of a cell, and the size of the emoji in it.
const CELL: f32 = 44.0;
const GLYPH: f32 = 28.0;
/// Kaomoji are text.
const WIDE_GLYPH: f32 = 14.0;
const LIST_PADDING: f32 = 8.0;
const RAIL: f32 = 48.0;
const RAIL_BUTTON: f32 = 32.0;
/// How many lines Page Up and Page Down move.
const PAGE: usize = 6;
/// How long the button is held for the skin tones.
const HOLD: Duration = Duration::from_millis(400);
/// The most collected entries that are shown before the search field; the newest are.
const SHOWN_COLLECTED: usize = 8;
/// How often to look for the text to style, and how long to wait before each time.
const TEXT_LOOKS: usize = 6;
const TEXT_LOOK: Duration = Duration::from_millis(50);
/// The longest text taken from the selection to be styled.
const LONGEST_TEXT: usize = 200;

/// Registers the keys. After the Kit's, which they take precedence over in the search field.
pub(super) fn bind_keys(cx: &mut App) {
    let search = format!("{SEARCH_CONTEXT} > Input");
    let moving = format!("({SEARCH_CONTEXT} && moving) > Input");
    let empty = format!("({SEARCH_CONTEXT} && empty) > Input");
    let mut keys = Vec::new();
    for context in [search.as_str(), GRID_CONTEXT, RAIL_CONTEXT, FORMS_CONTEXT] {
        let context = Some(context);
        keys.extend([
            KeyBinding::new("up", GoUp, context),
            KeyBinding::new("down", GoDown, context),
            KeyBinding::new("pageup", GoPageUp, context),
            KeyBinding::new("pagedown", GoPageDown, context),
            KeyBinding::new(mod_key!("home"), GoFirst, context),
            KeyBinding::new(mod_key!("end"), GoLast, context),
            KeyBinding::new("enter", Pick, context),
            KeyBinding::new("shift-enter", Collect, context),
            KeyBinding::new("alt-enter", ShowForms, context),
            KeyBinding::new(mod_key!("c"), CopyPick, context),
            KeyBinding::new("tab", NextPart, context),
            KeyBinding::new("shift-tab", PreviousPart, context),
            KeyBinding::new("escape", Leave, context),
        ]);
    }
    for context in [moving.as_str(), GRID_CONTEXT, RAIL_CONTEXT, FORMS_CONTEXT] {
        let context = Some(context);
        keys.extend([
            KeyBinding::new("left", GoLeft, context),
            KeyBinding::new("right", GoRight, context),
        ]);
    }
    let end = format!("({SEARCH_CONTEXT} && end) > Input");
    keys.push(KeyBinding::new("right", GoRight, Some(&end)));
    for context in [empty.as_str(), GRID_CONTEXT] {
        keys.push(KeyBinding::new("backspace", Uncollect, Some(context)));
    }
    keys.push(KeyBinding::new("escape", Leave, Some(CONTEXT)));
    cx.bind_keys(keys);
}

/// Where a picker is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// In a window over the application that gets what is picked.
    Popup,
    /// On a page of the main window, where picking copies.
    Page,
}

/// What the owner of a picker needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerEvent {
    /// It is done; close it.
    Dismiss,
}

/// Where the list was when the selection moved last.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Settled {
    /// It has not been drawn since.
    Pending,
    At(Point<Pixels>),
}

/// A category in the rail.
struct Stop {
    id: &'static str,
    title: SharedString,
    kind: Kind,
}

/// The search field, the categories and the grid.
pub struct EmojiPicker {
    place: Place,
    input: Entity<InputState>,
    /// What the grid shows the results for.
    query: String,
    settings: EmojiSettings,
    usage: Usage,
    missing: Arc<HashSet<usize>>,
    layout: Layout,
    rail: Vec<Stop>,
    /// The heights of the lines at the interface scale they were made for, and where each begins.
    sizes: Rc<Vec<Size<Pixels>>>,
    tops: Vec<Pixels>,
    sized_for: Pixels,
    /// The width of the grid as it was drawn last.
    width: Rc<Cell<Pixels>>,
    /// Index into the items of the layout.
    selected: usize,
    /// Where in the line the way up or down began.
    aim: Option<f32>,
    /// Whether the user moves the selection rather than the cursor.
    moving: bool,
    /// Whether the user selected something since the last entry was collected, so that it goes along
    /// with the collected ones.
    fresh: bool,
    hovered: Option<usize>,
    scroll: VirtualListScrollHandle,
    settled: Rc<Cell<Settled>>,
    /// The first item of the category that was jumped to, whose title stays at the top while nothing
    /// else is selected.
    pinned: Option<usize>,
    /// Whether it still has to get there.
    pin_now: bool,
    /// Where the selected cell was drawn last.
    cell: Rc<Cell<Bounds<Pixels>>>,
    rail_scroll: ScrollHandle,
    /// The category the rail shows as the current one.
    current: Option<&'static str>,
    rail_focus: FocusHandle,
    grid_focus: FocusHandle,
    forms_focus: FocusHandle,
    forms: Option<Forms>,
    forms_scroll: ScrollHandle,
    /// Runs while a mouse button is down on a cell.
    hold: Option<Task<()>>,
    /// Whether the button was held long enough, so that letting go is no click.
    was_held: bool,
    collected: Vec<Item>,
    notice: Option<SharedString>,
    /// Whether the selected text is to be styled as soon as the window may read it.
    wants_text: bool,
}

impl EventEmitter<PickerEvent> for EmojiPicker {}

impl EmojiPicker {
    /// A picker with everything in it. The first one of a run also looks for what the fonts lack.
    pub fn new(place: Place, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search emojis and symbols, or type a text to style\u{2026}")
        });
        cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.moving = false;
                this.refresh(cx);
            }
        })
        .detach();
        bridge::deliver(
            services.settings.subscribe(),
            cx,
            |this: &mut Self, changes, cx| {
                if changes.iter().any(|it| it.section == EmojiSettings::NAME) {
                    this.reload(cx);
                }
            },
        )
        .detach();
        cx.observe_global::<Coverage>(|this, cx| {
            this.missing = Coverage::missing(cx);
            this.rebuild(cx);
            this.warn(cx);
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && std::mem::take(&mut this.wants_text) {
                this.wait_for_text(window, cx);
            }
        })
        .detach();
        // Not while this one is being made: what observes the global would miss the result.
        cx.defer(Coverage::find);

        let mut this = Self {
            place,
            input,
            query: String::new(),
            settings: services.emoji.settings(),
            usage: services.emoji.usage(),
            missing: Coverage::missing(cx),
            layout: Layout::default(),
            rail: Vec::new(),
            sizes: Rc::default(),
            tops: Vec::new(),
            sized_for: px(0.0),
            width: Rc::default(),
            selected: 0,
            aim: None,
            moving: false,
            fresh: true,
            hovered: None,
            scroll: VirtualListScrollHandle::new(),
            settled: Rc::new(Cell::new(Settled::Pending)),
            pinned: None,
            pin_now: false,
            cell: Rc::default(),
            rail_scroll: ScrollHandle::new(),
            current: None,
            rail_focus: cx.focus_handle(),
            grid_focus: cx.focus_handle(),
            forms_focus: cx.focus_handle(),
            forms: None,
            forms_scroll: ScrollHandle::new(),
            hold: None,
            was_held: false,
            collected: Vec::new(),
            notice: None,
            wants_text: false,
        };
        this.rebuild(cx);
        this.warn(cx);
        this
    }

    /// Says it if there can be no emojis.
    fn warn(&mut self, cx: &mut Context<Self>) {
        if Coverage::lacks_emojis(cx) {
            let hint = "No font here has emojis. Install one, such as Noto Color Emoji.";
            self.notice = Some(hint.into());
            cx.notify();
        }
    }

    /// Puts the cursor in the search field.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Goes to a category, or takes the selected text, as `start` says.
    pub fn begin(&mut self, start: &EmojiStart, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(category) = &start.category {
            self.jump(category, window, cx);
        }
        if start.style_text {
            if window.is_window_active() {
                self.wait_for_text(window, cx);
            } else {
                // Wayland tells only the focused window what is on the clipboard.
                self.wants_text = true;
            }
        }
    }

    /// Types `query` into the search field.
    pub fn set_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(query.to_owned(), window, cx);
        });
        // The field reports only what the user types.
        self.moving = false;
        self.refresh(cx);
    }

    /// Reads the settings and what was picked again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let emoji = Services::global(cx).emoji.clone();
        self.settings = emoji.settings();
        self.usage = emoji.usage();
        self.rebuild(cx);
    }

    /// The text that would be delivered now.
    pub fn chosen(&self) -> String {
        let collected = self.collected.iter().map(|item| item.text.as_ref());
        let selected = self.is_selected_chosen().then(|| self.selected_item());
        let selected = selected.flatten().map(|item| item.text.as_ref());
        collected.chain(selected).collect()
    }

    /// The category that the rail shows as the current one.
    pub fn current_category(&self) -> Option<&'static str> {
        self.current
    }

    /// The titles of the sections and how many entries each has.
    pub fn sections(&self) -> Vec<(SharedString, usize)> {
        let sections = self.layout.sections.iter();
        sections
            .map(|section| (section.title.clone(), section.items.len()))
            .collect()
    }

    /// Moves the list by hand, as a wheel does, and draws nothing. For measuring.
    #[doc(hidden)]
    pub fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        let handle = self.scroll.base_handle();
        let offset = handle.offset();
        handle.set_offset(point(offset.x, (offset.y - distance).min(px(0.0))));
        cx.notify();
    }

    /// Takes the selected or copied text as soon as it is there: a Wayland desktop tells what there
    /// is a moment after the window has got the keyboard.
    fn wait_for_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..TEXT_LOOKS {
                cx.background_executor().timer(TEXT_LOOK).await;
                // Fails when the picker was closed meanwhile.
                let done = this.update_in(cx, |this, window, cx| this.take_text(window, cx));
                if done.unwrap_or(true) {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.notice = Some("No text is selected or copied.".into());
                cx.notify();
            });
        })
        .detach();
    }

    fn take_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "linux")]
        let selected = cx.read_from_primary().and_then(|item| item.text());
        #[cfg(not(target_os = "linux"))]
        let selected: Option<String> = None;
        let has_text = |text: &String| !text.trim().is_empty();
        let text = selected
            .filter(has_text)
            .or_else(|| cx.read_from_clipboard()?.text().filter(has_text));
        let Some(text) = text else {
            return false;
        };
        let words: Vec<&str> = text.split_whitespace().collect();
        let text: String = words.join(" ").chars().take(LONGEST_TEXT).collect();
        self.set_query(&text, window, cx);
        if let Some(first) = self.layout.first_of(STYLES) {
            self.select(first, cx);
        }
        true
    }

    fn is_selected_chosen(&self) -> bool {
        self.fresh || self.collected.is_empty()
    }

    fn selected_item(&self) -> Option<&Item> {
        self.layout.items.get(self.selected)
    }

    /// Searches for what is in the field.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_owned();
        if query != self.query {
            self.query = query;
            // Nothing of the old list is to be found again.
            self.layout = Layout {
                columns: self.layout.columns,
                ..Layout::default()
            };
            self.selected = 0;
            // An emptied field selects the first of all, which nobody asked for.
            self.fresh = !self.query.is_empty();
            self.scroll.base_handle().set_offset(Point::default());
        }
        self.notice = None;
        self.pinned = None;
        self.pin_now = false;
        self.rebuild(cx);
    }

    /// Makes the sections anew. The same entry stays selected if it is still there, or else what is
    /// in its place.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let columns = self.layout.columns;
        let was = self
            .layout
            .section_of(self.selected)
            .map(|section| section.id);
        // The very first place stays the first, whatever comes before now.
        let was = was.zip(self.selected_item().map(|item| item.of));
        let was = was.filter(|_| self.selected > 0);
        let pinned = self.pinned.and_then(|item| self.layout.section_of(item));
        let pinned = pinned.map(|section| section.id);
        self.rail = self.stops();
        self.layout = if self.query.is_empty() {
            self.everything()
        } else {
            self.results()
        };
        self.hovered = None;
        self.forms = None;
        self.arrange(columns);
        let last = self.layout.items.len().saturating_sub(1);
        let again = was.and_then(|(section, was)| {
            let mut items = self.layout.items_of(section)?;
            items.find(|item| self.layout.items[*item].of == was)
        });
        self.selected = again.unwrap_or(self.selected).min(last);
        if let Some(pinned) = pinned {
            self.pinned = self.layout.first_of(pinned);
            self.pin_now = true;
            // The first one of the category may be one of those that cannot be drawn.
            if again.is_none() {
                self.selected = self.pinned.unwrap_or(self.selected);
            }
        }
        self.settled.set(Settled::Pending);
        cx.notify();
    }

    fn arrange(&mut self, columns: usize) {
        self.layout.arrange(columns.max(1));
        // Measured when they are drawn.
        self.sized_for = px(0.0);
    }

    /// The recent entries and the categories, without the ones that are switched off.
    fn stops(&self) -> Vec<Stop> {
        let categories = Catalog::get().categories().iter();
        let shown = categories.filter(|category| self.settings.shown.has(category.id));
        let stops = shown.map(|category| Stop {
            id: category.id,
            title: category.title.into(),
            kind: category.kind,
        });
        let has_recent = self.settings.recents > 0 && !self.usage.is_empty();
        let recent = has_recent.then(|| Stop {
            id: RECENT,
            title: "Recently used".into(),
            kind: Kind::Emoji,
        });
        recent.into_iter().chain(stops).collect()
    }

    /// The layout without a query.
    fn everything(&self) -> Layout {
        let catalog = Catalog::get();
        let mut layout = Layout::default();
        let count = self.settings.recents as usize;
        let recent = self.usage.recent(count);
        let used = |texts: &[&str]| -> Vec<Item> {
            let known = texts.iter().filter_map(|text| {
                let index = Usage::entry_of(catalog, text)?;
                let is_shown = self.settings.shown.has(catalog.category_of(index).id);
                (is_shown && !self.missing.contains(&index))
                    .then(|| self.item(index, Some((*text).to_owned())))
            });
            known.collect()
        };
        layout.push(RECENT, "Recently used", Shape::Cells, used(&recent));
        let frequent = self.usage.frequent(count, &recent);
        layout.push(FREQUENT, "Frequently used", Shape::Cells, used(&frequent));
        for stop in self.rail.iter().filter(|stop| stop.id != RECENT) {
            let Some(category) = catalog.category(stop.id) else {
                continue;
            };
            let entries = category.entries.clone().filter(|index| {
                catalog.entries()[*index].base.is_none() && !self.missing.contains(index)
            });
            let items = entries.map(|index| self.item(index, None)).collect();
            let shape = match category.kind {
                Kind::Kaomoji => Shape::Wide,
                Kind::Emoji | Kind::Symbol => Shape::Cells,
            };
            layout.push(category.id, category.title, shape, items);
        }
        layout
    }

    /// The layout for the query.
    fn results(&self) -> Layout {
        let catalog = Catalog::get();
        let found = search(catalog, &self.query, &self.usage);
        let symbols_first = found.symbols_first();
        let is_shown = |found: &&Found| {
            let category = catalog.category_of(found.hit.index);
            self.settings.shown.has(category.id)
        };
        let items = |list: &[Found], kaomoji: bool| -> Vec<Item> {
            let list = list.iter().filter(is_shown);
            let list = list.filter(|found| (found.entry.kind == Kind::Kaomoji) == kaomoji);
            list.map(|found| self.item(found.hit.index, found.hit.form.clone()))
                .collect()
        };
        let emojis = items(&found.emojis, false);
        let symbols = items(&found.symbols, false);
        let kaomoji = items(&found.symbols, true);
        let mut layout = Layout::default();
        if symbols_first {
            layout.push("symbols", "Characters", Shape::Cells, symbols);
            layout.push("kaomoji", "Kaomoji", Shape::Wide, kaomoji);
            layout.push("emojis", "Emojis", Shape::Cells, emojis);
        } else {
            layout.push("emojis", "Emojis", Shape::Cells, emojis);
            layout.push("symbols", "Characters", Shape::Cells, symbols);
            layout.push("kaomoji", "Kaomoji", Shape::Wide, kaomoji);
        }
        let wants_styles = layout.items.is_empty() || self.settings.style_rows == StyleRows::Always;
        if wants_styles && style::is_plain_text(&self.query) {
            let styled = style::styled(&self.query).map(|styled| Item {
                text: styled.text.into(),
                label: None,
                of: Of::Styled(styled.style),
            });
            layout.push(STYLES, "Style text", Shape::Rows, styled.collect());
        }
        layout
    }

    /// The item of an entry, in the form the user wants if no other was asked for.
    fn item(&self, index: usize, form: Option<String>) -> Item {
        let catalog = Catalog::get();
        let entry = &catalog.entries()[index];
        let text = form.unwrap_or_else(|| {
            let form = self.usage.form(catalog, index, self.settings.skin_tone);
            form.to_owned()
        });
        let label = match entry.label {
            Some(label) => Some(label.into()),
            // Only in the results: it was looked for, so it should be found.
            None if self.missing.contains(&index) => {
                let first = text.chars().next().unwrap_or_default();
                Some(format!("{:X}", u32::from(first)).into())
            }
            None => None,
        };
        Item {
            text: text.into(),
            label,
            of: Of::Entry(index),
        }
    }

    fn select(&mut self, item: usize, cx: &mut Context<Self>) {
        self.selected = item.min(self.layout.items.len().saturating_sub(1));
        self.pinned = None;
        self.pin_now = false;
        self.fresh = true;
        self.hovered = None;
        self.notice = None;
        if !self.layout.items.is_empty() {
            let line = self.layout.line_of(self.selected);
            // The title of the first line of a section comes along.
            let above = line.saturating_sub(1);
            let is_first = matches!(self.layout.lines.get(above), Some(Line::Header(_)));
            let line = if is_first && self.top_of(above) < self.offset() {
                above
            } else {
                line
            };
            self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
        }
        self.settled.set(Settled::Pending);
        cx.notify();
    }

    /// How far the list is scrolled.
    fn offset(&self) -> Pixels {
        -self.scroll.base_handle().offset().y
    }

    fn top_of(&self, line: usize) -> Pixels {
        self.tops.get(line).copied().unwrap_or_default()
    }

    /// The first item on the screen, if the selected one was scrolled off it.
    fn first_visible(&self) -> Option<usize> {
        let height = self.scroll.base_handle().bounds().size.height;
        if self.tops.is_empty() || height <= px(0.0) {
            return None;
        }
        let (top, bottom) = (self.offset(), self.offset() + height);
        let line = self.layout.line_of(self.selected);
        if self.top_of(line) < bottom && self.top_of(line) + self.sizes[line].height > top {
            return None;
        }
        let first = self.tops.partition_point(|line| *line < top);
        self.layout.lines[first.min(self.layout.lines.len())..]
            .iter()
            .find_map(|line| match line {
                Line::Items { items, .. } => Some(items.start),
                Line::Header(_) => None,
            })
    }

    fn go(&mut self, step: Step, times: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(forms) = &mut self.forms {
            for _ in 0..times {
                forms.step(step);
            }
            self.forms_scroll.scroll_to_item(forms.selected.0);
            return cx.notify();
        }
        if self.rail_focus.is_focused(window) {
            return match step {
                Step::Up | Step::Down => self.go_category(step, window, cx),
                Step::Right => self.grid_focus.focus(window, cx),
                Step::Left => {}
            };
        }
        self.moving = true;
        if let Some(first) = self.first_visible() {
            self.aim = None;
            return self.select(first, cx);
        }
        let mut item = self.selected;
        let mut aim = self.aim;
        for _ in 0..times {
            item = self.layout.step(item, step, &mut aim);
        }
        self.aim = aim;
        self.select(item, cx);
    }

    fn go_category(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.rail.iter().map(|stop| stop.id);
        let ids: Vec<&'static str> = stops.collect();
        let now = ids.iter().position(|id| Some(*id) == self.current);
        let next = match (now, step) {
            (Some(now), Step::Up) => now.saturating_sub(1),
            (Some(now), _) => (now + 1).min(ids.len().saturating_sub(1)),
            (None, _) => 0,
        };
        if let Some(id) = ids.get(next) {
            self.jump(id, window, cx);
        }
    }

    /// Shows a category from its beginning, without the search if there is one.
    pub fn jump(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query.is_empty() {
            self.set_query("", window, cx);
        }
        let Some(first) = self.layout.first_of(id) else {
            return log::warn!("the emoji picker has no category {id:?}");
        };
        self.selected = first;
        self.aim = None;
        self.moving = true;
        self.fresh = false;
        self.hovered = None;
        self.pinned = Some(first);
        self.pin_now = true;
        self.settled.set(Settled::Pending);
        cx.notify();
    }

    fn next_part(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_forms(window, cx);
        let parts = [
            self.input.focus_handle(cx),
            self.grid_focus.clone(),
            self.rail_focus.clone(),
        ];
        let now = parts.iter().position(|part| part.is_focused(window));
        let next = match (now.unwrap_or_default(), forward) {
            (now, true) => (now + 1) % parts.len(),
            (now, false) => (now + parts.len() - 1) % parts.len(),
        };
        if next == 0 {
            self.focus(window, cx);
        } else {
            parts[next].focus(window, cx);
        }
        cx.notify();
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.forms.is_some() {
            self.close_forms(window, cx);
        } else if self.place == Place::Popup {
            cx.emit(PickerEvent::Dismiss);
        } else {
            self.collected.clear();
            self.set_query("", window, cx);
        }
    }

    /// Enter: delivers what was chosen.
    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.forms.is_some() {
            return self.pick_form(window, cx);
        }
        if self.rail_focus.is_focused(window) {
            self.fresh = true;
            self.grid_focus.focus(window, cx);
            return cx.notify();
        }
        self.finish(self.settings.delivery, window, cx);
    }

    fn finish(&mut self, delivery: Delivery, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = std::mem::take(&mut self.collected);
        if (self.fresh || items.is_empty())
            && let Some(item) = self.selected_item()
        {
            items.push(item.clone());
        }
        if items.is_empty() {
            return;
        }
        let catalog = Catalog::get();
        Services::global(cx).emoji.clone().update(|usage| {
            // Styled text is not remembered: it may be anything, and is made again in a moment.
            for item in items.iter().filter(|item| item.entry().is_some()) {
                if catalog.find(&item.text).is_some() {
                    usage.record(&item.text);
                }
            }
        });
        let text: String = items.iter().map(|item| item.text.as_ref()).collect();
        match self.place {
            Place::Popup => {
                deliver(text, delivery, cx);
                cx.emit(PickerEvent::Dismiss);
            }
            Place::Page => {
                self.notice = Some(format!("Copied {text}").into());
                deliver(text, Delivery::Copy, cx);
                self.close_forms(window, cx);
                cx.notify();
            }
        }
    }

    /// Shift+Enter: keeps the selected entry for later. The query is selected, so that typing begins
    /// the next one, while the arrow keys go on from here.
    fn collect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let item = match &self.forms {
            Some(forms) => {
                let form = forms.current().clone();
                self.remember_form(&form, cx);
                Some(self.item(form.entry, Some(form.text.to_string())))
            }
            None => self.selected_item().cloned(),
        };
        self.close_forms(window, cx);
        if let Some(item) = item {
            self.collected.push(item);
            self.fresh = false;
            self.moving = true;
            self.notice = None;
            self.input
                .update(cx, |input, cx| input.select_all(window, cx));
            cx.notify();
        }
    }

    fn uncollect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.collected.pop();
        if self.grid_focus.is_focused(window) {
            self.focus(window, cx);
        }
        cx.notify();
    }

    fn show_forms(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let Some(index) = item.entry() else { return };
        let text_system = window.text_system().clone();
        self.forms = Forms::new(Catalog::get(), index, &item.text, self.cell.get(), |text| {
            glyphs::look(text, Kind::Emoji, &text_system) != Drawn::Missing
        });
        if let Some(forms) = &self.forms {
            self.forms_scroll.scroll_to_item(forms.selected.0);
            self.forms_focus.focus(window, cx);
        } else {
            self.notice = Some("There is no other form of this one.".into());
        }
        cx.notify();
    }

    fn close_forms(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.forms.take().is_some() {
            self.focus(window, cx);
            cx.notify();
        }
    }

    /// Remembers the form for its emoji from now on.
    fn remember_form(&mut self, form: &Form, cx: &mut Context<Self>) {
        let Some(forms) = &self.forms else { return };
        let entries = Catalog::get().entries();
        let of = forms.of;
        let change = |usage: &mut Usage| {
            usage.prefer(&entries[of], &form.text);
            if form.entry != of {
                usage.prefer(&entries[form.entry], &form.text);
            }
        };
        change(&mut self.usage);
        Services::global(cx).emoji.clone().update(change);
        let form = Some(form.text.to_string());
        for item in 0..self.layout.items.len() {
            if self.layout.items[item].entry() == Some(of) {
                self.layout.items[item] = self.item(of, form.clone());
            }
        }
    }

    fn pick_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.forms.as_ref().map(|forms| forms.current().clone()) else {
            return;
        };
        self.remember_form(&form, cx);
        // The cell has the form now.
        self.fresh = true;
        self.finish(self.settings.delivery, window, cx);
    }

    fn press(&mut self, item: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.was_held = false;
        self.hold = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(HOLD).await;
            // Fails when the window was closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| {
                this.was_held = true;
                this.selected = item;
                this.show_forms(window, cx);
            });
        }));
        // Its place is known once it is drawn as the selected one.
        self.selected = item;
        self.settled.set(Settled::Pending);
        cx.notify();
    }

    fn click(
        &mut self,
        item: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hold = None;
        if std::mem::take(&mut self.was_held) {
            return;
        }
        self.selected = item;
        self.fresh = true;
        self.close_forms(window, cx);
        if event.modifiers().shift {
            self.collect(window, cx);
        } else {
            self.finish(self.settings.delivery, window, cx);
        }
    }

    /// Typing goes to the search field, whatever has the keyboard.
    fn type_ahead(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let has_modifier = keys.modifiers.control || keys.modifiers.alt || keys.modifiers.platform;
        let is_elsewhere = [&self.grid_focus, &self.rail_focus, &self.forms_focus]
            .into_iter()
            .any(|part| part.is_focused(window));
        let Some(text) = keys.key_char.clone() else {
            return;
        };
        if has_modifier || !is_elsewhere || text.chars().any(char::is_control) {
            return;
        }
        cx.stop_propagation();
        self.forms = None;
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.replace_text_in_range(None, &text, window, cx);
        });
    }

    fn line_height(&self, line: &Line) -> f32 {
        match line {
            Line::Header(0) => SectionHeader::HEIGHT,
            Line::Header(_) => SectionHeader::HEIGHT + LIST_PADDING,
            Line::Items { section, .. } => match self.layout.sections[*section].shape {
                Shape::Cells => CELL,
                Shape::Wide | Shape::Rows => ListRow::HEIGHT,
            },
        }
    }

    fn measure_lines(&mut self, window: &Window) {
        let rem = window.rem_size();
        if self.sized_for == rem {
            return;
        }
        self.sized_for = rem;
        let heights = self.layout.lines.iter();
        let heights = heights.map(|line| u(self.line_height(line)).to_pixels(rem));
        self.sizes = Rc::new(heights.map(|height| size(px(0.0), height)).collect());
        let mut top = u(LIST_PADDING).to_pixels(rem);
        self.tops.clear();
        for size in self.sizes.iter() {
            self.tops.push(top);
            top += size.height;
        }
    }

    /// Breaks the lines anew when the grid got another width.
    fn fit(&mut self, window: &Window) {
        let width = self.width.get() - to_px(u(2.0 * LIST_PADDING), window);
        let columns = (width / to_px(u(CELL), window)) as usize;
        if columns > 0 && columns != self.layout.columns {
            let is_settled = matches!(
                self.settled.get(),
                Settled::At(at) if at == self.scroll.base_handle().offset()
            );
            self.arrange(columns);
            if self.pinned.is_some() && is_settled {
                self.pin_now = true;
            } else if self.offset() != px(0.0) {
                let line = self.layout.line_of(self.selected);
                self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
            }
        }
    }

    /// Brings the category that was jumped to to the top, as far as the list goes. The list's own way
    /// moves only as much as is needed to see it.
    fn pin(&mut self) {
        let Some(item) = self.pinned.filter(|_| std::mem::take(&mut self.pin_now)) else {
            return;
        };
        // The title is the line above.
        let line = self.layout.line_of(item).saturating_sub(1);
        let padding = self.tops.first().copied().unwrap_or_default();
        let end = self.top_of(self.tops.len().saturating_sub(1))
            + self
                .sizes
                .last()
                .map(|size| size.height)
                .unwrap_or_default()
            + padding;
        let handle = self.scroll.base_handle();
        let most = (end - handle.bounds().size.height).max(px(0.0));
        let top = (self.top_of(line) - padding).min(most);
        handle.set_offset(point(px(0.0), -top));
        self.settled.set(Settled::Pending);
    }

    /// Finds the category that is on the screen, and shows it in the rail.
    fn follow(&mut self) {
        let is_settled = match self.settled.get() {
            Settled::Pending => true,
            Settled::At(offset) => offset == self.scroll.base_handle().offset(),
        };
        let line = if is_settled {
            self.layout.line_of(self.selected)
        } else {
            let top = self.offset() + self.sized_for;
            self.tops
                .partition_point(|line| *line <= top)
                .saturating_sub(1)
        };
        let current = match self.layout.section_at(line).map(|section| section.id) {
            _ if !self.query.is_empty() => None,
            Some(FREQUENT) => Some(RECENT),
            id => id,
        };
        if current != self.current {
            self.current = current;
            let place = self.rail.iter().position(|stop| Some(stop.id) == current);
            if let Some(place) = place {
                self.rail_scroll.scroll_to_item(place);
            }
        }
    }

    fn render_cell(&self, item: usize, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let Item { text, label, of } = &self.layout.items[item];
        let (kind, name) = match of {
            Of::Entry(index) => {
                let entry = &Catalog::get().entries()[*index];
                (entry.kind, entry.name)
            }
            Of::Styled(style) => (Kind::Symbol, style.title),
        };
        let selected = item == self.selected && !self.layout.items.is_empty();
        let (rest, hovered, pressed) = if selected {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        let ring = if selected { tokens.accent } else { rest };
        div()
            .id(("emoji", item))
            .role(Role::ListBoxOption)
            .aria_label(name)
            .aria_selected(selected)
            .test_support()
            .map(|this| match wide {
                false => this.size(u(CELL)).flex_none(),
                true => this.h_full().flex_1().min_w_0().px(u(8.0)),
            })
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(ring)
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .when(selected, |this| {
                let cell = self.cell.clone();
                this.on_prepaint(move |bounds, _, _| cell.set(bounds))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.press(item, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.selected = item;
                    // Once the cell was drawn as the selected one, its place is known.
                    cx.notify();
                    cx.on_next_frame(window, |this, window, cx| this.show_forms(window, cx));
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.hold = None),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click(item, event, window, cx);
            }))
            .on_hover(cx.listener(move |this, is_over: &bool, _, cx| {
                if *is_over {
                    this.hovered = Some(item);
                } else if this.hovered == Some(item) {
                    this.hovered = None;
                }
                cx.notify();
            }))
            .child(match label {
                Some(label) => div()
                    .max_w_full()
                    .px(u(3.0))
                    .truncate()
                    .rounded(px(radius::SMALL))
                    .border_1()
                    .border_color(tokens.outline)
                    .text_size(u(9.0))
                    .line_height(u(14.0))
                    .text_color(tokens.text_secondary)
                    .child(label.clone()),
                None => div()
                    .text_size(u(if wide { WIDE_GLYPH } else { GLYPH }))
                    .line_height(u(if wide { 20.0 } else { CELL }))
                    .when(wide, |this| this.max_w_full().truncate())
                    .when(!wide, |this| this.whitespace_nowrap())
                    .when_some(glyphs::font_of(kind), |this, font| this.font(font))
                    .child(text.clone()),
            })
            .into_any_element()
    }

    fn render_styled(&self, item: usize, cx: &mut Context<Self>) -> AnyElement {
        let Item { text, of, .. } = &self.layout.items[item];
        let title = match of {
            Of::Styled(style) => style.title,
            Of::Entry(_) => "",
        };
        let selected = item == self.selected;
        let color = match selected {
            true => cx.tokens().text_secondary,
            false => cx.tokens().text_tertiary,
        };
        let is_pictures = matches!(of, Of::Styled(style) if PICTURES.contains(&style.id));
        let row = ListRow::new(("emoji", item), text.clone())
            .label(format!("{title}: {text}"))
            .selected(selected)
            .trailing(
                div()
                    .font(font(cx.theme().font_family.clone()))
                    .text_color(color)
                    .child(title),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click(item, event, window, cx);
            }));
        div()
            .size_full()
            .when_some(
                glyphs::font_of(Kind::Emoji).filter(|_| is_pictures),
                |this, font| this.font(font),
            )
            .child(row)
            .into_any_element()
    }

    fn render_line(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let line = &self.layout.lines[index];
        let frame = div()
            .h(u(self.line_height(line)))
            .w_full()
            .px(u(LIST_PADDING))
            .flex();
        match line {
            Line::Header(section) => {
                let title = self.layout.sections[*section].title.clone();
                frame
                    .flex_col()
                    .justify_end()
                    .child(SectionHeader::new(title))
            }
            Line::Items { section, items } => {
                let per_line = self.layout.per_line(*section);
                let gaps = per_line - items.len();
                let Section { shape, .. } = &self.layout.sections[*section];
                match shape {
                    Shape::Rows => {
                        frame.children(items.clone().map(|item| self.render_styled(item, cx)))
                    }
                    Shape::Cells => {
                        frame.children(items.clone().map(|item| self.render_cell(item, false, cx)))
                    }
                    Shape::Wide => frame
                        .children(items.clone().map(|item| self.render_cell(item, true, cx)))
                        .children((0..gaps).map(|_| div().flex_1())),
                }
            }
        }
        .into_any_element()
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let is_empty = self.input.read(cx).value().is_empty();
        let mut context = KeyContext::default();
        context.add(SEARCH_CONTEXT);
        if self.moving || is_empty {
            context.add("moving");
        }
        if is_empty {
            context.add("empty");
        }
        // There is nothing for the cursor to go to on the right.
        let end = self.input.read(cx).value().len();
        if self.input.read(cx).selected_range() == (end..end) {
            context.add("end");
        }
        let hidden = self.collected.len().saturating_sub(SHOWN_COLLECTED);
        let collected = self.collected[hidden..].iter().map(|item| {
            let is_emoji = item
                .entry()
                .is_some_and(|index| Catalog::get().entries()[index].kind == Kind::Emoji);
            let font = glyphs::font_of(Kind::Emoji).filter(|_| is_emoji);
            div()
                .max_w(u(96.0))
                .truncate()
                .when_some(font, |this, font| this.font(font))
                .child(item.label.clone().unwrap_or_else(|| item.text.clone()))
        });
        div()
            .key_context(context)
            .h(u(SEARCH_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .px(u(LIST_PADDING + ROW_INSET))
            .child(icon("search", 16.0, tokens.text_tertiary))
            .when(!self.collected.is_empty(), |this| {
                this.child(
                    div()
                        .id("emoji-collected")
                        .role(Role::Label)
                        .aria_label(format!("{} collected", self.collected.len()))
                        .test_support()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(u(2.0))
                        .px(u(8.0))
                        .h(u(32.0))
                        .rounded(px(radius::CONTROL))
                        .bg(tokens.raised)
                        .text_size(u(text::TITLE))
                        .when(hidden > 0, |this| {
                            this.child(
                                div()
                                    .text_size(u(text::SMALL))
                                    .text_color(tokens.text_secondary)
                                    .child(format!("+{hidden}")),
                            )
                        })
                        .children(collected),
                )
            })
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.input)
                        .id("emoji-search")
                        .aria_label("Search emojis and symbols")
                        .appearance(false)
                        .px_0()
                        .text_size(u(text::TITLE)),
                ),
            )
    }

    fn render_rail(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let has_keyboard = self.rail_focus.is_focused(window);
        let first_symbol = self.rail.iter().position(|stop| stop.kind != Kind::Emoji);
        let stops = self.rail.iter().enumerate().map(|(index, stop)| {
            let is_current = self.current == Some(stop.id);
            let (rest, hovered, pressed) = if is_current {
                (
                    tokens.selected,
                    tokens.selected_hover,
                    tokens.selected_pressed,
                )
            } else {
                (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
            };
            let color = match is_current {
                true => tokens.text,
                false => tokens.text_secondary,
            };
            let ring = match is_current && has_keyboard {
                true => tokens.accent,
                false => rest,
            };
            let (id, title) = (stop.id, stop.title.clone());
            div()
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                // Emojis, and then characters.
                .when(Some(index) == first_symbol && index > 0, |this| {
                    this.child(div().w(u(20.0)).h(px(1.0)).my(u(6.0)).bg(tokens.separator))
                })
                .child(
                    div()
                        .id(SharedString::from(format!("emoji-category-{id}")))
                        .role(Role::Tab)
                        .aria_label(title.clone())
                        .aria_selected(is_current)
                        .test_support()
                        .size(u(RAIL_BUTTON))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(radius::CONTROL))
                        .border_1()
                        .border_color(ring)
                        .bg(rest)
                        .hover(|style| style.bg(hovered))
                        .active(|style| style.bg(pressed))
                        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                        .child(icon(category_icon(id), 16.0, color))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.jump(id, window, cx);
                        })),
                )
        });
        div()
            .id("emoji-rail")
            .role(Role::TabList)
            .aria_label("Categories")
            .key_context(RAIL_CONTEXT)
            .track_focus(&self.rail_focus)
            .track_scroll(&self.rail_scroll)
            .w(u(RAIL))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(u(2.0))
            .py(u(LIST_PADDING))
            .overflow_y_scroll()
            .children(stops)
    }

    fn render_grid(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.layout.items.is_empty() {
            return EmptyState::new(
                "search-x",
                "No results",
                format!("Nothing matches \u{201c}{}\u{201d}.", self.query),
            )
            .into_any_element();
        }
        self.measure_lines(window);
        self.pin();
        self.follow();
        let (settled, handle) = (self.settled.clone(), self.scroll.base_handle().clone());
        div()
            .id("emoji-grid")
            .role(Role::ListBox)
            .aria_label("Emojis and symbols")
            .key_context(GRID_CONTEXT)
            .track_focus(&self.grid_focus)
            .test_support()
            .relative()
            .size_full()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "emoji-list",
                    self.sizes.clone(),
                    |this, range, _, cx| {
                        range
                            .map(|index| this.render_line(index, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .py(u(LIST_PADDING))
                .track_scroll(&self.scroll),
            )
            .vertical_scrollbar(self.scroll.base_handle())
            // After the list, which is where it was asked to be by now.
            .on_prepaint(move |_, _, _| {
                if settled.get() == Settled::Pending {
                    settled.set(Settled::At(handle.offset()));
                }
            })
            .into_any_element()
    }

    /// The name of what is selected or under the pointer, and what else is known about it.
    fn about(&self) -> Option<(SharedString, SharedString)> {
        if let Some(forms) = &self.forms {
            return Some((forms.current().name.clone(), SharedString::default()));
        }
        let item = self
            .layout
            .items
            .get(self.hovered.unwrap_or(self.selected))?;
        let entry = match item.of {
            Of::Styled(style) => return Some((style.title.into(), SharedString::default())),
            Of::Entry(index) => &Catalog::get().entries()[index],
        };
        let mut more = Vec::new();
        match entry.kind {
            Kind::Emoji => {
                let codes = entry.shortcodes().take(2);
                more.extend(codes.map(|code| format!(":{code}:")));
            }
            Kind::Symbol => more.extend(entry.shortcodes().take(1).map(|code| format!("&{code};"))),
            Kind::Kaomoji => {}
        }
        if entry.kind != Kind::Kaomoji {
            let codes = item.text.chars().map(|c| format!("U+{:04X}", u32::from(c)));
            more.push(codes.collect::<Vec<_>>().join(" "));
        }
        if entry.label.is_none() && item.label.is_some() {
            more.insert(0, "not in your fonts".to_owned());
        }
        let name = entry.name_of(&item.text);
        Some((name.into(), more.join("   ").into()))
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (hovered, pressed) = (tokens.hovered, tokens.pressed);
        let button = |id: &'static str, label: SharedString, keys: &str, color| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .test_support()
                .h(u(28.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(u(8.0))
                .px(u(8.0))
                .rounded(px(radius::CONTROL))
                .hover(|style| style.bg(hovered))
                .active(|style| style.bg(pressed))
                .text_color(color)
                .child(label)
                .child(Keycaps::parse(keys))
        };
        let has_forms = self
            .selected_item()
            .and_then(Item::entry)
            .is_some_and(|index| Catalog::get().has_forms(index));
        let primary = match self.place {
            Place::Page => Delivery::Copy,
            Place::Popup => self.settings.delivery,
        };
        let count = self.collected.len() + usize::from(self.is_selected_chosen());
        let primary = match self.collected.is_empty() {
            true => primary.title().to_owned(),
            false => format!("{} {count}", primary.title()),
        };
        let (name, more) = self.about().unwrap_or_default();
        div()
            .h(u(FOOTER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .pl(u(LIST_PADDING + ROW_INSET))
            .pr(u(8.0))
            .child(
                div()
                    .id("emoji-about")
                    .role(Role::Status)
                    .aria_label(self.notice.clone().unwrap_or_else(|| name.clone()))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(u(ICON_GAP))
                    .map(|this| match &self.notice {
                        Some(notice) => this.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(tokens.text_secondary)
                                .child(notice.clone()),
                        ),
                        None => this
                            .child(div().flex_shrink_1().min_w_0().truncate().child(name))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(tokens.text_tertiary)
                                    .child(more),
                            ),
                    }),
            )
            .when(has_forms, |this| {
                this.child(
                    button(
                        "emoji-forms",
                        "Variants".into(),
                        "Alt+Enter",
                        tokens.text_secondary,
                    )
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.show_forms(window, cx);
                        },
                    )),
                )
            })
            .when(!self.layout.items.is_empty(), |this| {
                this.child(
                    button("emoji-pick", primary.into(), "Enter", tokens.text).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.pick(window, cx)),
                    ),
                )
            })
            .when(self.place == Place::Popup, |this| {
                this.child(div().w(px(1.0)).h(u(16.0)).bg(tokens.separator))
                    .child(
                        div()
                            .id("emoji-settings")
                            .role(Role::Button)
                            .aria_label("Settings")
                            .test_support()
                            .size(u(28.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(radius::CONTROL))
                            .hover(|style| style.bg(hovered))
                            .active(|style| style.bg(pressed))
                            .tooltip(|window, cx| Tooltip::new("Settings").build(window, cx))
                            .child(icon("settings-2", 16.0, tokens.text_secondary))
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                pages::emoji::open_settings(cx);
                                cx.emit(PickerEvent::Dismiss);
                            })),
                    )
            })
    }

    fn render_forms(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let forms = self.forms.as_ref()?;
        let tokens = cx.tokens();
        let font = glyphs::font_of(Kind::Emoji);
        let lines = forms.lines.iter().enumerate().map(|(line, row)| {
            div()
                .flex_none()
                .flex()
                .children(row.iter().enumerate().map(|(place, form)| {
                    let selected = forms.selected == (line, place);
                    let (rest, hovered) = match selected {
                        true => (tokens.selected, tokens.selected_hover),
                        false => (tokens.hovered.opacity(0.0), tokens.hovered),
                    };
                    div()
                        .id(SharedString::from(format!("emoji-form-{line}-{place}")))
                        .role(Role::ListBoxOption)
                        .aria_label(form.name.clone())
                        .aria_selected(selected)
                        .test_support()
                        .size(u(CELL))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(radius::CONTROL))
                        .border_1()
                        .border_color(if selected { tokens.accent } else { rest })
                        .bg(rest)
                        .hover(|style| style.bg(hovered))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            if let Some(forms) = &mut this.forms {
                                forms.selected = (line, place);
                            }
                            if event.modifiers().shift {
                                this.collect(window, cx);
                            } else {
                                this.pick_form(window, cx);
                            }
                        }))
                        .child(
                            div()
                                .text_size(u(GLYPH))
                                .line_height(u(CELL))
                                .whitespace_nowrap()
                                .when_some(font.clone(), |this, font| this.font(font))
                                .child(form.text.clone()),
                        )
                }))
        });
        let panel = div()
            .id("emoji-form-panel")
            .role(Role::ListBox)
            .aria_label("Variants")
            .key_context(FORMS_CONTEXT)
            .test_support()
            .track_focus(&self.forms_focus)
            .occlude()
            .flex()
            .flex_col()
            .max_h(u(CELL * 6.5))
            .overflow_y_scroll()
            .track_scroll(&self.forms_scroll)
            .p(u(4.0))
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.close_forms(window, cx);
            }))
            .children(lines);
        // Around the cell, moved so that all of it is inside of the window.
        let at = point(forms.at.left(), forms.at.bottom());
        Some(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(to_px(u(FOOTER_HEIGHT), window))
                    .child(panel),
            )
            .into_any_element(),
        )
    }
}

/// The section of the last entries, and of the ones used most.
const RECENT: &str = "recent";
const FREQUENT: &str = "frequent";
/// The section of the query in other letters.
const STYLES: &str = "styles";
/// The styles that are made of emojis.
const PICTURES: [&str; 2] = ["regional", "keycap"];

impl Focusable for EmojiPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for EmojiPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit(window);
        let separator = cx.tokens().separator;
        let grid = self.render_grid(window, cx);
        let (width, picker) = (self.width.clone(), cx.weak_entity());
        div()
            .id("emoji-picker")
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &GoUp, window, cx| this.go(Step::Up, 1, window, cx)))
            .on_action(cx.listener(|this, _: &GoDown, window, cx| {
                this.go(Step::Down, 1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoLeft, window, cx| {
                this.go(Step::Left, 1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoRight, window, cx| {
                this.go(Step::Right, 1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoPageUp, window, cx| {
                this.go(Step::Up, PAGE, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoPageDown, window, cx| {
                this.go(Step::Down, PAGE, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoFirst, _, cx| {
                this.moving = true;
                this.aim = None;
                this.select(0, cx);
            }))
            .on_action(cx.listener(|this, _: &GoLast, _, cx| {
                this.moving = true;
                this.aim = None;
                this.select(usize::MAX, cx);
            }))
            .on_action(cx.listener(|this, _: &Pick, window, cx| this.pick(window, cx)))
            .on_action(cx.listener(|this, _: &Collect, window, cx| this.collect(window, cx)))
            .on_action(cx.listener(|this, _: &Uncollect, window, cx| this.uncollect(window, cx)))
            .on_action(cx.listener(|this, _: &CopyPick, window, cx| {
                if let Some(form) = this.forms.as_ref().map(|it| it.current().clone()) {
                    this.remember_form(&form, cx);
                }
                this.finish(Delivery::Copy, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowForms, window, cx| {
                this.show_forms(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextPart, window, cx| {
                this.next_part(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousPart, window, cx| {
                this.next_part(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Leave, window, cx| this.leave(window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.type_ahead(event, window, cx);
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(self.render_search(cx))
            .child(div().h(px(1.0)).flex_none().bg(separator))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_rail(window, cx))
                    .child(div().w(px(1.0)).h_full().flex_none().bg(separator))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            .child(grid)
                            .on_prepaint(move |bounds, _, cx| {
                                if width.replace(bounds.size.width) != bounds.size.width {
                                    // Fails only while the picker is being closed.
                                    cx.defer(move |cx| {
                                        let _ = picker.update(cx, |_, cx| cx.notify());
                                    });
                                }
                            }),
                    ),
            )
            .child(div().h(px(1.0)).flex_none().bg(separator))
            .child(self.render_footer(cx))
            .children(self.render_forms(window, cx))
    }
}
