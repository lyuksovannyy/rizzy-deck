//! The user interface of the picker.

use super::forms::{Form, Forms};
use super::glyphs::{self, Coverage, Drawn, Gaps};
use super::layout::{Item, Layout, Line, Of, Section, Shape, Step};
use super::{EmojiStart, category_icon};
use crate::pages;
use crate::services::{Delivery, deliver};
use crate::services::{EmojiSettings, Services, StyleRows};
use crate::theme::{ActiveTokens as _, radius, text, to_px, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::{
    EmptyState, ICON_GAP, Keycaps, ListRow, ROW_INSET, SEARCH_HEIGHT, SectionHeader, icon,
};
use crate::{bridge, builtin_keys, mod_key};
use deck_core::settings::Section as _;
use deck_emoji::{Catalog, Found, Kind, Usage, search, style};
use gpui_kit::base::{
    ElementExt as _, TestSupportExt as _, VirtualListScrollHandle, v_virtual_list,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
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
        /// Goes to the beginning of the next category, and from the last one to the first.
        NextCategory,
        /// Goes to the beginning of the category before, and from the first one to the last.
        PreviousCategory,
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

const FOOTER_HEIGHT: f32 = 40.0;
/// The side of a cell, and the size of the emoji in it.
const CELL: f32 = 44.0;
const GLYPH: f32 = 28.0;
/// The most room a character takes in its cell.
const WIDEST: f32 = 30.0;
/// Kaomoji are text.
const WIDE_GLYPH: f32 = 14.0;
const LIST_PADDING: f32 = 8.0;
/// The height of the title of a section, with the space above it.
const TITLE: f32 = SectionHeader::HEIGHT + LIST_PADDING;
/// The space between the edge of a cell and an emoji in it, where the title above it begins, too.
const CELL_INSET: f32 = 6.0;
const RAIL: f32 = 48.0;
const RAIL_BUTTON: f32 = 32.0;
const RAIL_GAP: f32 = 2.0;
/// The space above and below the line between emojis and characters.
const RAIL_LINE: f32 = 6.0;
/// How many lines Page Up and Page Down move.
const PAGE: usize = 6;
/// How long the button is held for the skin tones.
const HOLD: Duration = Duration::from_millis(400);
/// The widest a collected entry is shown before the search field, and the room that is left for
/// typing.
const COLLECTED: f32 = 96.0;
const LEAST_INPUT: f32 = 160.0;
/// A picker with less room than this says less in the search field.
const NARROW: f32 = 480.0;
/// The least room for the shortcodes and code points in the footer.
const LEAST_DETAILS: f32 = 60.0;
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
            builtin_keys::PICK_EMOJI.bind(Pick, context, cx),
            builtin_keys::COLLECT_EMOJI.bind(Collect, context, cx),
            builtin_keys::EMOJI_VARIANTS.bind(ShowForms, context, cx),
            builtin_keys::COPY_EMOJI.bind(CopyPick, context, cx),
            builtin_keys::NEXT_CATEGORY.bind(NextCategory, context, cx),
            builtin_keys::PREVIOUS_CATEGORY.bind(PreviousCategory, context, cx),
            builtin_keys::NEXT_EMOJI_PART.bind(NextPart, context, cx),
            builtin_keys::PREVIOUS_EMOJI_PART.bind(PreviousPart, context, cx),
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
    gaps: Arc<Gaps>,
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
    /// Where the pointer was last. Only when it moves does what is under it get selected, not when
    /// the list moves.
    pointer: Option<Point<Pixels>>,
    scroll: VirtualListScrollHandle,
    settled: Rc<Cell<Settled>>,
    /// The first item of the category that was jumped to, whose title stays at the top while nothing
    /// else is selected.
    pinned: Option<usize>,
    /// Whether it still has to get there.
    pin_now: bool,
    /// Whether the list still has to scroll to the selected entry.
    reveal: bool,
    /// Where the selected cell was drawn last.
    cell: Rc<Cell<Bounds<Pixels>>>,
    rail_scroll: ScrollHandle,
    /// Whether the rail still has to scroll to the current category.
    reveal_stop: bool,
    /// Whether there is little room, so that the search field says less.
    narrow: bool,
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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(false)));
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
            this.gaps = Coverage::gaps(cx);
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
            gaps: Coverage::gaps(cx),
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
            pointer: None,
            scroll: VirtualListScrollHandle::new(),
            settled: Rc::new(Cell::new(Settled::Pending)),
            pinned: None,
            pin_now: false,
            reveal: false,
            cell: Rc::default(),
            rail_scroll: ScrollHandle::new(),
            reveal_stop: false,
            narrow: false,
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

    /// The place of the selected entry in the list, which is part of the id of its cell.
    pub fn selected_place(&self) -> usize {
        self.selected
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
        let typed = self.input.read(cx).value();
        let query = match typed.trim() {
            // One of the wide or narrow spaces may be looked for, but not the one of the keyboard.
            "" => typed.trim_matches(' ').to_owned(),
            query => query.to_owned(),
        };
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
        if !self.query.is_empty() {
            self.current = None;
        }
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
                (is_shown && !self.gaps.has(index))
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
            let entries = category
                .entries
                .clone()
                .filter(|index| catalog.entries()[*index].base.is_none() && !self.gaps.has(*index));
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
            // Its emoji is among the emojis.
            self.settings.shown.has(category.id) && !self.gaps.doubled.contains(&found.hit.index)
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
            None if self.gaps.missing.contains(&index) => {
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
        self.notice = None;
        self.reveal = true;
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

    /// The height of the list with the space below it.
    fn length(&self, window: &Window) -> Pixels {
        let last = self.sizes.last().map(|size| size.height);
        self.tops.last().copied().unwrap_or_default()
            + last.unwrap_or_default()
            + to_px(u(LIST_PADDING), window)
    }

    /// Takes the selection along when the list was scrolled away from it: Enter must not deliver
    /// what cannot be seen. It stays in its column.
    fn stay_in_view(&mut self) {
        let height = self.scroll.base_handle().bounds().size.height;
        let is_scrolled = match self.settled.get() {
            Settled::Pending => false,
            Settled::At(offset) => offset != self.scroll.base_handle().offset(),
        };
        if !is_scrolled || height <= px(0.0) || self.layout.items.is_empty() {
            return;
        }
        let (top, bottom) = (self.offset(), self.offset() + height);
        let line = self.layout.line_of(self.selected);
        let size = self.sizes[line].height;
        // Half of a line is enough to see what it is.
        if self.top_of(line) + size / 2.0 >= top && self.top_of(line) + size / 2.0 <= bottom {
            return;
        }
        let is_whole = |line: &usize| {
            matches!(self.layout.lines[*line], Line::Items { .. })
                && self.top_of(*line) >= top
                && self.top_of(*line) + self.sizes[*line].height <= bottom
        };
        let mut lines = 0..self.layout.lines.len();
        let next = if self.top_of(line) < top {
            lines.find(is_whole)
        } else {
            lines.rfind(is_whole)
        };
        let Some(next) = next else { return };
        if let (Line::Items { items: from, .. }, Line::Items { items: to, .. }) =
            (&self.layout.lines[line], &self.layout.lines[next])
        {
            let place = self.selected - from.start;
            self.selected = to.start + place.min(to.len() - 1);
            self.aim = None;
            self.pinned = None;
            // It was not chosen.
            self.fresh = false;
        }
    }

    /// Selects what the pointer moved onto. The list stays where it is.
    fn point_at(&mut self, item: usize, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let before = self.pointer.replace(event.position);
        // The first event may only say where the pointer has been all the time.
        if before.is_none_or(|before| before == event.position)
            || self.selected == item
            || self.forms.is_some()
            || self.hold.is_some()
        {
            return;
        }
        self.selected = item;
        self.aim = None;
        self.pinned = None;
        self.notice = None;
        cx.notify();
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

    /// Tab: goes to the category after or before the current one, around the ends. What has the
    /// keyboard keeps it. Results have no categories: there it does nothing, so that a query is not
    /// lost by accident.
    fn turn_category(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query.is_empty() {
            return;
        }
        self.close_forms(window, cx);
        // One that the fonts have nothing of is in the rail, but there is nowhere to go.
        let stops = self.rail.iter().map(|stop| stop.id);
        let ids: Vec<&'static str> = stops
            .filter(|id| self.layout.first_of(id).is_some())
            .collect();
        let Some(last) = ids.len().checked_sub(1) else {
            return;
        };
        let now = ids.iter().position(|id| Some(*id) == self.current);
        let next = match (now, forward) {
            (Some(now), true) if now < last => now + 1,
            (_, true) => 0,
            (Some(now), false) if now > 0 => now - 1,
            (_, false) => last,
        };
        self.notice = None;
        self.jump(ids[next], window, cx);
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
        self.reveal = false;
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
        let form = self.forms.as_ref().map(|forms| forms.current().cloned());
        let item = match form {
            Some(form) => form.map(|form| {
                self.remember_form(&form, cx);
                self.item(form.entry, Some(form.text.to_string()))
            }),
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
            let what = match Catalog::get().entries()[index].kind {
                Kind::Emoji => "This emoji has no variants.",
                Kind::Symbol | Kind::Kaomoji => "This character has no variants.",
            };
            self.notice = Some(what.into());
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
        let form = self.forms.as_ref().and_then(Forms::current).cloned();
        let Some(form) = form else {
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
            // The one that stays above the list is enough.
            Line::Header(0) => 0.0,
            Line::Header(_) => TITLE,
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
        let mut top = px(0.0);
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
                self.reveal = true;
            }
        }
    }

    /// Scrolls to where the list was asked to be: a category that was jumped to at the top, as far as
    /// the list goes, or the selected entry on the screen. Done here and not by the list, so that the
    /// title above it is right in the same frame.
    fn settle(&mut self, window: &Window) {
        let handle = self.scroll.base_handle();
        let height = handle.bounds().size.height;
        let most = (self.length(window) - height).max(px(0.0));
        let top = if std::mem::take(&mut self.pin_now)
            && let Some(item) = self.pinned
        {
            // Its title is the one above the list.
            self.top_of(self.layout.line_of(item))
        } else if self.reveal && height > px(0.0) {
            let line = self.layout.line_of(self.selected);
            let (top, bottom) = (
                self.top_of(line),
                self.top_of(line) + self.sizes[line].height,
            );
            let now = self.offset();
            if top < now {
                top
            } else if bottom > now + height {
                bottom - height
            } else {
                now
            }
        } else {
            return;
        };
        self.reveal = false;
        handle.set_offset(point(px(0.0), -top.min(most)));
        self.settled.set(Settled::Pending);
    }

    /// The section at the top of the list, and the next one with how far its title has pushed the
    /// first one away, if it does.
    fn titles(&self) -> Option<(usize, Option<(usize, Pixels)>)> {
        let offset = self.offset();
        // A line that begins half a pixel further down is there.
        let line = self.tops.partition_point(|top| *top <= offset + px(0.5));
        let line = line.saturating_sub(1);
        match self.layout.lines.get(line)? {
            Line::Header(section) if *section > 0 => {
                let pushed = (offset - self.top_of(line)).max(px(0.0));
                Some((section - 1, Some((*section, pushed))))
            }
            Line::Header(section) | Line::Items { section, .. } => Some((*section, None)),
        }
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
            // Half a title further, where the next category takes over.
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
            self.reveal_stop = true;
        }
    }

    /// Scrolls the rail so far that the categories before and behind the current one can be seen,
    /// too.
    fn settle_rail(&mut self, window: &Window) {
        let height = self.rail_scroll.bounds().size.height;
        if !self.reveal_stop || height <= px(0.0) {
            return;
        }
        self.reveal_stop = false;
        let place = self
            .rail
            .iter()
            .position(|stop| Some(stop.id) == self.current);
        let Some(place) = place else { return };
        let padding = to_px(u(LIST_PADDING), window);
        let count = self.rail.len();
        // A neighbor is whole with the padding behind it.
        let from = match place {
            0 => px(0.0),
            _ => self.stop_at(place - 1, window) - padding,
        };
        let button = to_px(u(RAIL_BUTTON), window);
        let to = self.stop_at((place + 1).min(count - 1), window) + button + padding;
        let now = -self.rail_scroll.offset().y;
        let next = if to > now + height { to - height } else { now };
        let next = next.min(from).max(px(0.0));
        self.rail_scroll.set_offset(point(px(0.0), -next));
    }

    /// Where the button of a category is in the rail.
    fn stop_at(&self, place: usize, window: &Window) -> Pixels {
        let first_symbol = self.rail.iter().position(|stop| stop.kind != Kind::Emoji);
        let line = first_symbol.filter(|first| *first > 0 && place >= *first);
        let line = line.map_or(px(0.0), |_| to_px(u(2.0 * RAIL_LINE), window) + px(1.0));
        to_px(u(LIST_PADDING), window)
            + to_px(u(RAIL_BUTTON + RAIL_GAP), window) * place as f32
            + line
    }

    fn render_cell(
        &self,
        item: usize,
        wide: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let Item { text, label, of } = &self.layout.items[item];
        let (kind, name, text) = match of {
            Of::Entry(index) => {
                let entry = &Catalog::get().entries()[*index];
                match entry.kind {
                    Kind::Symbol => (entry.kind, entry.name, glyphs::drawn_text(*index)),
                    kind => (kind, entry.name, text.clone()),
                }
            }
            Of::Styled(style) => (Kind::Symbol, style.title, text.clone()),
        };
        let glyph = to_px(u(GLYPH), window);
        let glyph = match (kind, wide) {
            (_, true) => to_px(u(WIDE_GLYPH), window),
            (Kind::Symbol, _) => {
                let most = to_px(u(WIDEST), window);
                glyphs::fitting(&text, kind, glyph, most, window.text_system())
            }
            _ => glyph,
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
            .h_full()
            .flex_1()
            .min_w_0()
            .when(wide, |this| this.px(u(8.0)))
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
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                this.point_at(item, event, cx);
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
                    .text_size(glyph)
                    .line_height(u(if wide { 20.0 } else { CELL }))
                    .when(wide, |this| this.max_w_full().truncate())
                    .when(!wide, |this| this.whitespace_nowrap())
                    .when_some(glyphs::font_of(kind), |this, font| this.font(font))
                    .child(text),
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
        let is_keycaps = matches!(of, Of::Styled(style) if style.id == KEYCAPS);
        let emoji_font = glyphs::font_of(Kind::Emoji).filter(|_| is_keycaps);
        let fonts = emoji_font.map(|font| {
            let ranges = style::keycap_ranges(text).into_iter();
            ranges.map(|range| (range, font.clone())).collect()
        });
        let row = ListRow::new(("emoji", item), text.clone())
            .label(format!("{title}: {text}"))
            .selected(selected)
            .title_fonts(fonts.unwrap_or_default())
            .trailing(div().text_color(color).child(title))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click(item, event, window, cx);
            }));
        div()
            .id(("emoji-styled", item))
            .size_full()
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                this.point_at(item, event, cx);
            }))
            .child(row)
            .into_any_element()
    }

    /// The title of a section, above what begins at the same place in the list.
    fn render_title(&self, section: usize) -> Div {
        let Section { title, shape, .. } = &self.layout.sections[section];
        let inset = match shape {
            Shape::Cells => LIST_PADDING + CELL_INSET - ROW_INSET,
            Shape::Wide | Shape::Rows => LIST_PADDING,
        };
        div()
            .h(u(TITLE))
            .w_full()
            .px(u(inset))
            .flex()
            .flex_col()
            .justify_end()
            .child(SectionHeader::new(title.clone()))
    }

    fn render_line(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let line = &self.layout.lines[index];
        let frame = div()
            .h(u(self.line_height(line)))
            .w_full()
            .px(u(LIST_PADDING))
            .flex();
        match line {
            Line::Header(0) => frame,
            Line::Header(section) => self.render_title(*section),
            Line::Items { section, items } => {
                let per_line = self.layout.per_line(*section);
                let gaps = per_line - items.len();
                let Section { shape, .. } = &self.layout.sections[*section];
                match shape {
                    Shape::Rows => {
                        frame.children(items.clone().map(|item| self.render_styled(item, cx)))
                    }
                    // They share the width, so that both edges are where those of a row are.
                    Shape::Cells | Shape::Wide => {
                        let wide = *shape == Shape::Wide;
                        let cells = items.clone();
                        frame
                            .children(cells.map(|item| self.render_cell(item, wide, window, cx)))
                            .children((0..gaps).map(|_| div().flex_1()))
                    }
                }
            }
        }
        .into_any_element()
    }

    /// What was collected, the newest at the end, as far as there is room for it, and how many come
    /// before that.
    fn render_collected(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        const PADDING: f32 = 8.0;
        const GAP: f32 = 2.0;
        let tokens = cx.tokens();
        let entries = Catalog::get().entries();
        let text_system = window.text_system();
        let shown = |item: &Item| {
            let kind = item.entry().map(|index| entries[index].kind);
            let kind = kind.filter(|_| item.label.is_none());
            let text = item.label.clone().unwrap_or_else(|| item.text.clone());
            (kind, text)
        };
        // The icon and the gaps around it, and the input.
        let taken = 2.0 * (LIST_PADDING + ROW_INSET) + 16.0 + 2.0 * ICON_GAP + LEAST_INPUT;
        let width = self.total_width(window);
        let most = (width - to_px(u(taken), window)).min(width * 0.5);
        let more = to_px(u(32.0), window);
        let mut room = most - to_px(u(2.0 * PADDING), window);
        let mut count = 0;
        for item in self.collected.iter().rev() {
            let (kind, text) = shown(item);
            let size = to_px(u(text::TITLE), window);
            let width = glyphs::width_of(&text, kind, size, text_system);
            room -= width.min(to_px(u(COLLECTED), window)) + to_px(u(GAP), window);
            let is_last = count + 1 == self.collected.len();
            if count > 0 && room < if is_last { px(0.0) } else { more } {
                break;
            }
            count += 1;
        }
        let hidden = self.collected.len() - count;
        let items = self.collected[hidden..].iter().map(|item| {
            let (kind, text) = shown(item);
            div()
                .flex_none()
                .max_w(u(COLLECTED))
                .truncate()
                .when_some(kind.and_then(glyphs::font_of), |this, font| this.font(font))
                .child(text)
        });
        div()
            .id("emoji-collected")
            .role(Role::Label)
            .aria_label(format!("{} collected", self.collected.len()))
            .test_support()
            .flex_none()
            .max_w(most.max(to_px(u(COLLECTED), window)))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(u(GAP))
            .px(u(PADDING))
            .h(u(32.0))
            .rounded(px(radius::CONTROL))
            .bg(tokens.raised)
            .text_size(u(text::TITLE))
            .when(hidden > 0, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_size(u(text::SMALL))
                        .text_color(tokens.text_secondary)
                        .child(format!("+{hidden}")),
                )
            })
            .children(items)
    }

    /// The width of the picker as it was drawn last.
    fn total_width(&self, window: &Window) -> Pixels {
        match self.width.get() {
            width if width > px(0.0) => width + to_px(u(RAIL), window) + px(1.0),
            _ => window.viewport_size().width,
        }
    }

    fn render_search(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
                this.child(self.render_collected(window, cx))
            })
            .child(
                div()
                    .id("emoji-input")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .child(
                        Input::new(&self.input)
                            .id("emoji-search")
                            .aria_label("Search emojis and symbols")
                            .appearance(false)
                            .px_0()
                            .text_size(u(match self.place {
                                Place::Popup => text::TITLE,
                                Place::Page => text::BODY,
                            })),
                    ),
            )
    }

    fn render_rail(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let has_keyboard = self.rail_focus.is_focused(window);
        // Tab does nothing in the results; see `turn_category`.
        let has_query = !self.query.is_empty();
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
                    this.child(
                        div()
                            .w(u(20.0))
                            .h(px(1.0))
                            .my(u(RAIL_LINE))
                            .bg(tokens.separator),
                    )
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
                        .steady_tooltip(move |window, cx| {
                            let title = title.clone();
                            if has_query {
                                return Tooltip::new(title).build(window, cx);
                            }
                            Tooltip::element(move |_, cx| {
                                hint(
                                    title.clone(),
                                    builtin_keys::NEXT_CATEGORY.keys,
                                    "goes to the next category",
                                    cx,
                                )
                            })
                            .build(window, cx)
                        })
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
            .gap(u(RAIL_GAP))
            .py(u(LIST_PADDING))
            .overflow_y_scroll()
            .children(stops)
    }

    fn render_grid(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.layout.items.is_empty() {
            return EmptyState::new(
                "search-x",
                "No results",
                format!(
                    "Nothing matches \u{201c}{}\u{201d}. Try another word, or type letters to style \
                     them.",
                    self.query
                ),
            )
            .into_any_element();
        }
        self.measure_lines(window);
        self.settle(window);
        self.stay_in_view();
        self.follow();
        let titles = self.titles().map(|(section, next)| {
            let pushed = next.map_or(px(0.0), |(_, pushed)| pushed);
            let below = to_px(u(TITLE), window) - pushed;
            let title = |section, top| self.render_title(section).absolute().left_0().top(top);
            let next = next.filter(|_| pushed > px(0.0));
            div()
                .id("emoji-section")
                .test_support()
                .relative()
                .h(u(TITLE))
                .flex_none()
                .overflow_hidden()
                .child(title(section, -pushed))
                .children(next.map(|(next, _)| title(next, below)))
        });
        let (settled, handle) = (self.settled.clone(), self.scroll.base_handle().clone());
        let list = div()
            .id("emoji-grid")
            .role(Role::ListBox)
            .aria_label("Emojis and symbols")
            .key_context(GRID_CONTEXT)
            .track_focus(&self.grid_focus)
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "emoji-list",
                    self.sizes.clone(),
                    |this, range, window, cx| {
                        range
                            .map(|index| this.render_line(index, window, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .pb(u(LIST_PADDING))
                .track_scroll(&self.scroll),
            )
            .vertical_scrollbar(self.scroll.base_handle())
            // After the list, which is where it was asked to be by now.
            .on_prepaint(move |_, _, _| {
                if settled.get() == Settled::Pending {
                    settled.set(Settled::At(handle.offset()));
                }
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(titles)
            .child(list)
            .into_any_element()
    }

    /// The name of what is selected, and what else is known about it.
    fn about(&self) -> Option<(SharedString, SharedString)> {
        if let Some(forms) = &self.forms {
            return Some((forms.current()?.name.clone(), SharedString::default()));
        }
        let item = self.selected_item()?;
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

    /// The buttons of the footer from the left to the right, the one for Enter last.
    fn footer_buttons(&self) -> Vec<FooterButton> {
        let mut buttons = Vec::new();
        let button = |id, label: &str, keys| FooterButton {
            id,
            label: label.to_owned().into(),
            keys,
        };
        let has_forms = self
            .selected_item()
            .and_then(Item::entry)
            .is_some_and(|index| Catalog::get().has_forms(index));
        if self.forms.is_some() {
            buttons.push(button(BACK, "Back", "Escape"));
        } else if has_forms {
            buttons.push(button(
                VARIANTS,
                "Variants",
                builtin_keys::EMOJI_VARIANTS.keys,
            ));
        }
        if self.layout.items.is_empty() {
            return buttons;
        }
        // The results have no categories.
        if self.query.is_empty() && self.forms.is_none() {
            buttons.push(button(
                CATEGORY,
                "Category",
                builtin_keys::NEXT_CATEGORY.keys,
            ));
        }
        buttons.push(button(ADD, "Add", builtin_keys::COLLECT_EMOJI.keys));
        let primary = match self.place {
            Place::Page => Delivery::Copy,
            Place::Popup => self.settings.delivery,
        };
        let count =
            self.collected.len() + usize::from(self.is_selected_chosen() || self.forms.is_some());
        let label = match self.collected.is_empty() {
            true => primary.name().to_owned(),
            false => format!("{} {count}", primary.name()),
        };
        buttons.push(button(PICK, &label, builtin_keys::PICK_EMOJI.keys));
        buttons
    }

    /// Leaves out of the footer what there is no room for beside the name: first how to go to the
    /// next category, then how to collect, and then what "Alt+Enter" is called. Returns how much room
    /// the name and the details have.
    fn fit_footer(
        &self,
        buttons: &mut Vec<FooterButton>,
        name: Pixels,
        window: &Window,
        cx: &App,
    ) -> Pixels {
        let settings = match self.place {
            Place::Popup => 28.0 + 1.0 + 2.0 * FOOTER_GAP,
            Place::Page => 0.0,
        };
        let taken = LIST_PADDING + ROW_INSET + 8.0 + settings;
        let all = self.total_width(window) - to_px(u(taken), window);
        let room = |buttons: &[FooterButton]| {
            let widths = buttons.iter().map(|button| button.width(window));
            all - widths.fold(px(0.0), |sum, width| sum + width)
        };
        for id in [CATEGORY, ADD] {
            if room(buttons) < name {
                buttons.retain(|button| button.id != id);
            }
        }
        // While the user's shortcut has the keys, only the word is left of it.
        if room(buttons) < name
            && !builtin_keys::are_replaced(builtin_keys::EMOJI_VARIANTS.keys, cx)
            && let Some(button) = buttons.iter_mut().find(|button| button.id == VARIANTS)
        {
            button.label = SharedString::default();
        }
        room(buttons)
    }

    fn render_footer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (hovered, pressed) = (tokens.hovered, tokens.pressed);
        let (name, more) = self.about().unwrap_or_default();
        let size = to_px(u(text::BODY), window);
        let name_width = glyphs::width_of(&name, None, size, window.text_system());
        let mut buttons = self.footer_buttons();
        let room = self.fit_footer(&mut buttons, name_width, window, cx);
        let has_details = room - name_width - to_px(u(ICON_GAP), window)
            >= to_px(u(LEAST_DETAILS), window)
            && !more.is_empty();
        let buttons = buttons.into_iter().map(|button| {
            let FooterButton { id, label, keys } = button;
            let is_primary = id == PICK;
            let spoken = match id {
                CATEGORY => "Next category".into(),
                _ if label.is_empty() => "Variants".into(),
                _ => label.clone(),
            };
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(spoken)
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
                .text_color(if is_primary {
                    tokens.text
                } else {
                    tokens.text_secondary
                })
                .when(!label.is_empty(), |this| this.child(label))
                .child(Keycaps::parse(keys))
                .when_some(tip(id), |this, (what, keys, does)| {
                    this.steady_tooltip(move |window, cx| {
                        Tooltip::element(move |_, cx| hint(what.into(), keys, does, cx))
                            .build(window, cx)
                    })
                })
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| match id {
                        BACK => this.close_forms(window, cx),
                        VARIANTS => this.show_forms(window, cx),
                        CATEGORY => this.turn_category(true, window, cx),
                        ADD => this.collect(window, cx),
                        _ => this.pick(window, cx),
                    }),
                )
        });
        div()
            .h(u(FOOTER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(FOOTER_GAP))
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
                            .child(
                                div()
                                    .map(|this| match has_details {
                                        // Measured, so nothing of it is cut off.
                                        true => this.flex_none(),
                                        false => this.min_w_0().truncate(),
                                    })
                                    .child(name),
                            )
                            .when(has_details, |this| {
                                this.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(tokens.text_tertiary)
                                        .child(more),
                                )
                            }),
                    }),
            )
            .children(buttons)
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
                            .steady_tooltip(|window, cx| Tooltip::new("Settings").build(window, cx))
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
                    let Some(form) = form else {
                        return div().size(u(CELL)).flex_none().into_any_element();
                    };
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
                        // Enter is for what the pointer is on, as in the grid.
                        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                            let before = this.pointer.replace(event.position);
                            if let Some(forms) = &mut this.forms
                                && before.is_some_and(|before| before != event.position)
                                && forms.selected != (line, place)
                            {
                                forms.selected = (line, place);
                                cx.notify();
                            }
                        }))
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
                        .into_any_element()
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
/// The style whose pictures are in the emoji fonts only as sequences. Its letters are text.
const KEYCAPS: &str = "keycap";

const BACK: &str = "emoji-back";
const VARIANTS: &str = "emoji-forms";
const CATEGORY: &str = "emoji-next-category";
const ADD: &str = "emoji-add";
const PICK: &str = "emoji-pick";
const FOOTER_GAP: f32 = 4.0;

/// A button of the footer. Without a label only the keys are there.
struct FooterButton {
    id: &'static str,
    label: SharedString,
    keys: &'static str,
}

impl FooterButton {
    /// How wide it is, with the gap beside it.
    fn width(&self, window: &Window) -> Pixels {
        let label = match self.label.is_empty() {
            true => px(0.0),
            false => {
                let size = to_px(u(text::BODY), window);
                glyphs::width_of(&self.label, None, size, window.text_system())
                    + to_px(u(8.0), window)
            }
        };
        label + Keycaps::parse(self.keys).width(window) + to_px(u(16.0 + FOOTER_GAP), window)
    }
}

/// What the tooltip of a button says: a title, and keys with what they do.
fn tip(id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match id {
        CATEGORY => Some((
            "Next category",
            builtin_keys::PREVIOUS_CATEGORY.keys,
            "goes to the previous one",
        )),
        ADD => Some((
            "Keep it and pick another",
            "Backspace",
            "removes the last one",
        )),
        PICK => Some((
            "Deliver and close",
            builtin_keys::COPY_EMOJI.keys,
            "always copies",
        )),
        VARIANTS => Some((
            "Skin tones and other variants",
            builtin_keys::EMOJI_VARIANTS.keys,
            "opens them",
        )),
        _ => None,
    }
}

/// A tooltip with a title, and below it keys with what they do.
fn hint(title: SharedString, keys: &str, does: &'static str, cx: &App) -> Div {
    let is_taken = builtin_keys::are_replaced(keys, cx);
    let line = (!is_taken).then(|| {
        div()
            .id("tooltip-keys")
            .test_support()
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_color(cx.tokens().text_secondary)
            .child(Keycaps::parse(keys))
            .child(does)
    });
    (div().flex().flex_col().gap(u(4.0)))
        .child(title)
        .children(line)
}

fn placeholder(narrow: bool) -> &'static str {
    match narrow {
        true => "Search emojis\u{2026}",
        false => "Search emojis, or type text to style\u{2026}",
    }
}

impl Focusable for EmojiPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for EmojiPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit(window);
        let narrow = self.total_width(window) < to_px(u(NARROW), window);
        if self.narrow != narrow {
            self.narrow = narrow;
            self.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder(narrow), window, cx);
            });
        }
        let separator = cx.tokens().separator;
        let grid = self.render_grid(window, cx);
        self.settle_rail(window);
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
                if let Some(form) = this.forms.as_ref().and_then(Forms::current).cloned() {
                    this.remember_form(&form, cx);
                }
                this.finish(Delivery::Copy, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowForms, window, cx| {
                this.show_forms(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowContextMenu, window, cx| {
                this.show_forms(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextCategory, window, cx| {
                this.turn_category(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousCategory, window, cx| {
                this.turn_category(false, window, cx);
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
            .child(self.render_search(window, cx))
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
            .child(self.render_footer(window, cx))
            .children(self.render_forms(window, cx))
    }
}
