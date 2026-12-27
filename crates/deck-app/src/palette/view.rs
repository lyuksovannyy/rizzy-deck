//! The palette's user interface.

use super::model::*;
use super::{SharedModel, model};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EmptyState, ICON_GAP, Keycaps, ListRow, ROW_INSET, SEARCH_HEIGHT, SectionHeader, icon,
};
use crate::{bridge, builtin_keys, keys};
use deck_core::flume;
use gpui_kit::base::{
    ElementExt as _, TestSupportExt as _, VirtualListScrollHandle, v_virtual_list,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, window_paddings};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

actions!(
    palette,
    [
        /// Selects the row below.
        SelectNext,
        /// Selects the row above.
        SelectPrevious,
        /// Moves the selection a page down.
        PageDown,
        /// Moves the selection a page up.
        PageUp,
        /// Takes the best completion of what is typed, or selects the row below.
        Complete,
        /// Carries out the first action of the selected row, or the selected action.
        Confirm,
        /// Opens or closes the list of actions.
        ToggleActions,
        /// Closes the innermost thing that is open, in the end the palette.
        Back,
    ]
);

/// Around the search field and the results.
const LIST_CONTEXT: &str = "PaletteList";
/// Around the actions panel.
const ACTIONS_CONTEXT: &str = "PaletteActions";
/// Around everything, sub-views included.
const CONTEXT: &str = "Palette";

const FOOTER_HEIGHT: f32 = 40.0;
const CALCULATION_HEIGHT: f32 = 96.0;
/// The widest a text at the end of a row gets, in design pixels: the title matters more.
const MAX_ACCESSORY: f32 = 280.0;
const ACTION_HEIGHT: f32 = 32.0;
const ACTIONS_WIDTH: f32 = 320.0;
/// The space around the list and between its sections.
const LIST_PADDING: f32 = 8.0;
const PAGE: usize = 8;

/// Registers the palette's keys. After the Kit's, which they take precedence over in the search
/// field.
pub(super) fn bind_keys(cx: &mut App) {
    let field = format!("{LIST_CONTEXT} > Input");
    let mut bindings = Vec::new();
    for context in [field.as_str(), LIST_CONTEXT, ACTIONS_CONTEXT] {
        let context = Some(context);
        bindings.extend([
            KeyBinding::new("down", SelectNext, context),
            KeyBinding::new("ctrl-n", SelectNext, context),
            KeyBinding::new("up", SelectPrevious, context),
            KeyBinding::new("ctrl-p", SelectPrevious, context),
            KeyBinding::new("shift-tab", SelectPrevious, context),
            KeyBinding::new("pagedown", PageDown, context),
            KeyBinding::new("pageup", PageUp, context),
            KeyBinding::new("enter", Confirm, context),
            builtin_keys::PALETTE_ACTIONS.bind(ToggleActions, context, cx),
            KeyBinding::new("escape", Back, context),
        ]);
    }
    for context in [field.as_str(), LIST_CONTEXT] {
        bindings.push(builtin_keys::COMPLETE_QUERY.bind(Complete, Some(context), cx));
    }
    bindings.push(KeyBinding::new("tab", SelectNext, Some(ACTIONS_CONTEXT)));
    bindings.push(KeyBinding::new("escape", Back, Some(CONTEXT)));
    cx.bind_keys(bindings);
}

/// What stands in the field of the usual search.
const USUAL: &str = "Search, calculate or run a command\u{2026}";

/// Tells a model that nobody waits for it any more. The palette may go while it works.
fn close(model: SharedModel, cx: &mut App) {
    cx.defer(move |cx| model.borrow_mut().closed(cx));
}

/// What the window around the palette needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteEvent {
    /// The palette is done; close it, and then do what [`PaletteView::take_after`] says.
    Dismiss,
}

/// A line of the virtual list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Header(usize),
    Row { section: usize, row: usize },
}

/// The search field, the results and everything that opens from them.
///
/// One is made each time the palette opens, so it always starts empty.
pub struct PaletteView {
    model: SharedModel,
    input: Entity<InputState>,
    /// The usual search, while there is [another one](Search) in its place.
    usual: Option<(SharedModel, Entity<InputState>)>,
    /// The number of the search shown, so that late answers to an older one are dropped.
    search: Arc<AtomicU64>,
    updates: flume::Sender<(u64, Results)>,
    results: Results,
    lines: Vec<Line>,
    /// Indices into `lines` of the rows.
    rows: Vec<usize>,
    /// The heights of the lines at the interface scale they were made for.
    sizes: Rc<Vec<Size<Pixels>>>,
    sized_for: Pixels,
    /// Index into `rows`.
    selected: usize,
    /// Whether the user chose the row, so that it stays selected when results arrive.
    chosen: bool,
    scroll: VirtualListScrollHandle,
    /// The selected action while the actions panel is open.
    actions: Option<usize>,
    /// Where the pointer was when a right click opened that panel. It is above its button otherwise.
    actions_at: Option<Point<Pixels>>,
    actions_focus: FocusHandle,
    actions_scroll: ScrollHandle,
    pushed: Vec<SubView>,
    notice: Option<Notice>,
    /// What the last action wants done once the palette is gone.
    after: Option<After>,
    /// Where the button that opens the actions was drawn last.
    actions_button: Rc<Cell<Bounds<Pixels>>>,
    _keystrokes: Subscription,
    /// Ends with the palette, so that a search can tell that nobody waits for it any more.
    _updates: Task<()>,
}

/// The types of the sub-views that have a footer of their own.
#[derive(Default)]
struct OwnFooters(HashSet<TypeId>);

impl Global for OwnFooters {}

/// Leaves out the footer of the palette below sub-views of this type, because they have one. The
/// way back is in the header, and Escape.
pub fn has_own_footer<V: 'static>(cx: &mut App) {
    cx.default_global::<OwnFooters>()
        .0
        .insert(TypeId::of::<V>());
}

/// A line in the footer about the last action.
enum Notice {
    Done(SharedString),
    Failed(SharedString),
}

impl EventEmitter<PaletteEvent> for PaletteView {}

impl PaletteView {
    /// A palette over the application's model, with the results for no query.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = Self::field(USUAL.into(), window, cx);

        let (updates, receiver) = flume::unbounded();
        let delivery = bridge::deliver(receiver, cx, |this: &mut Self, answers, cx| {
            let current = this.search.load(Ordering::Relaxed);
            // Each answer is complete, so only the newest matters.
            if let Some((_, results)) = answers.into_iter().rev().find(|(id, _)| *id == current) {
                this.show(results);
                cx.notify();
            }
        });
        cx.on_release(|this, cx| {
            this.search.fetch_add(1, Ordering::Relaxed);
            let usual = this.usual.take().map(|(model, _)| model);
            for model in std::iter::once(this.model.clone()).chain(usual) {
                close(model, cx);
            }
        })
        .detach();

        let handle = window.window_handle();
        let palette = cx.weak_entity();
        let keystrokes = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == handle {
                // Fails only while the palette is being closed.
                let _ = palette.update(cx, |this, cx| {
                    this.on_keystroke(&event.keystroke, window, cx);
                });
            }
        });

        let mut this = Self {
            _keystrokes: keystrokes,
            _updates: delivery,
            actions_button: Rc::default(),
            model: model(cx),
            input,
            usual: None,
            search: Arc::default(),
            updates,
            results: Results::default(),
            lines: Vec::new(),
            rows: Vec::new(),
            sizes: Rc::default(),
            sized_for: px(0.0),
            selected: 0,
            chosen: false,
            scroll: VirtualListScrollHandle::new(),
            actions: None,
            actions_at: None,
            actions_focus: cx.focus_handle(),
            actions_scroll: ScrollHandle::new(),
            pushed: Vec::new(),
            notice: None,
            after: None,
        };
        this.refresh(cx);
        this
    }

    /// A search field.
    fn field(
        placeholder: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.chosen = false;
                this.notice = None;
                this.actions = None;
                this.refresh(cx);
            }
        })
        .detach();
        input
    }

    /// Puts another search in the place of the usual one, or of the last such search.
    pub fn open_search(&mut self, search: Search, window: &mut Window, cx: &mut Context<Self>) {
        let input = Self::field(search.placeholder, window, cx);
        let model = Rc::new(RefCell::new(search.model));
        let last = (
            std::mem::replace(&mut self.model, model),
            std::mem::replace(&mut self.input, input),
        );
        match self.usual {
            Some(_) => close(last.0, cx),
            None => self.usual = Some(last),
        }
        self.pushed.clear();
        self.start_over(window, cx);
        self.set_query(&search.query, window, cx);
    }

    /// Goes back to the usual search, with what was typed there. False if it is the one that is shown.
    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((model, input)) = self.usual.take() else {
            return false;
        };
        close(std::mem::replace(&mut self.model, model), cx);
        self.input = input;
        self.start_over(window, cx);
        self.refresh(cx);
        true
    }

    fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.actions = None;
        self.notice = None;
        self.chosen = false;
        self.focus(window, cx);
    }

    /// What to do once the palette is gone, for whoever closes it.
    pub fn take_after(&mut self) -> Option<After> {
        self.after.take()
    }

    /// Puts the cursor in the search field.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Types `query` into the search field.
    pub fn set_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(query.to_owned(), window, cx);
        });
        // The field reports only what the user types.
        self.refresh(cx);
    }

    /// The selected row.
    pub fn selected_row(&self) -> Option<&Row> {
        match self.lines[*self.rows.get(self.selected)?] {
            Line::Row { section, row } => Some(&self.results.sections[section].rows[row]),
            Line::Header(_) => None,
        }
    }

    /// All rows, from the top.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.results
            .sections
            .iter()
            .flat_map(|section| &section.rows)
    }

    /// What is in the field.
    pub fn query(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    /// Searches for what is in the field.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let search = self.search.fetch_add(1, Ordering::Relaxed) + 1;
        let updates = Updates {
            search,
            current: self.search.clone(),
            results: self.updates.clone(),
        };
        let query = self.input.read(cx).value();
        let results = self.model.borrow_mut().search(&query, updates, cx);
        self.show(results);
        cx.notify();
    }

    fn show(&mut self, results: Results) {
        let kept = self
            .chosen
            .then(|| self.selected_row().map(|row| row.id.clone()))
            .flatten();
        self.results = results;
        self.lines.clear();
        self.rows.clear();
        self.sized_for = px(0.0);
        for (section_ix, section) in self.results.sections.iter().enumerate() {
            if section.rows.is_empty() {
                continue;
            }
            if !section.title.is_empty() {
                self.lines.push(Line::Header(section_ix));
            }
            for row in 0..section.rows.len() {
                self.rows.push(self.lines.len());
                self.lines.push(Line::Row {
                    section: section_ix,
                    row,
                });
            }
        }
        let place = kept.and_then(|id| {
            self.rows.iter().position(|line| match self.lines[*line] {
                Line::Row { section, row } => self.results.sections[section].rows[row].id == id,
                Line::Header(_) => false,
            })
        });
        self.select(place.unwrap_or(if self.chosen { self.selected } else { 0 }));
    }

    /// Selects a row, or the last one if there are fewer, and brings it into view.
    fn select(&mut self, row: usize) {
        self.selected = row.min(self.rows.len().saturating_sub(1));
        if let Some(line) = self.rows.get(self.selected) {
            // The header of the first row comes along.
            let line = if self.selected == 0 { 0 } else { *line };
            self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
        }
    }

    /// Moves the selection, of the actions if they are open. Single steps go around at the ends.
    fn move_by(&mut self, by: isize, cx: &mut Context<Self>) {
        let moved = |from: usize, count: usize| {
            let to = from.saturating_add_signed(by);
            match by {
                _ if count == 0 => 0,
                1 => (from + 1) % count,
                -1 => (from + count - 1) % count,
                _ => to.min(count - 1),
            }
        };
        if let Some(action) = self.actions {
            let count = self.selected_row().map_or(0, |row| row.actions.len());
            let action = moved(action, count);
            self.actions = Some(action);
            self.actions_scroll.scroll_to_item(action);
        } else {
            self.chosen = true;
            self.notice = None;
            self.select(moved(self.selected, self.rows.len()));
        }
        cx.notify();
    }

    /// Puts the completion of the selected row into the field. Before the user has selected one, that is the
    /// best completion there is. Without any, this selects the row below.
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_row().and_then(|row| row.completion.clone());
        let completion = match self.chosen {
            true => selected,
            false => selected.or_else(|| self.rows().find_map(|row| row.completion.clone())),
        };
        match completion {
            Some(query) => self.conclude(Outcome::SetQuery(query), window, cx),
            None => self.move_by(1, cx),
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.perform(self.actions.unwrap_or(0), window, cx);
    }

    /// Carries out an action of the selected row.
    fn perform(&mut self, action: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let Some(action) = row.actions.get(action).cloned() else {
            return;
        };
        let row = row.id.clone();
        if self.actions.is_some() {
            self.close_actions(window, cx);
        }
        self.chosen = true;
        self.notice = None;
        let outcome = self
            .model
            .borrow_mut()
            .activate(&row, &action.id, window, cx);
        self.conclude(outcome, window, cx);
    }

    fn conclude(&mut self, outcome: Outcome, window: &mut Window, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Hide => cx.emit(PaletteEvent::Dismiss),
            Outcome::HideThen(after) => {
                self.after = Some(after);
                cx.emit(PaletteEvent::Dismiss);
            }
            Outcome::Stay => self.refresh(cx),
            Outcome::Done(text) => self.notice = Some(Notice::Done(text)),
            Outcome::Failed(text) => self.notice = Some(Notice::Failed(text)),
            Outcome::Push(view) => self.push(view, window, cx),
            Outcome::Search(search) => self.open_search(search, window, cx),
            Outcome::SetQuery(query) => {
                self.chosen = false;
                self.set_query(&query, window, cx);
            }
            Outcome::Later(finished) => {
                cx.spawn_in(window, async move |this, cx| {
                    // An error means that the work ended without a word, by a panic.
                    let finish = finished.recv_async().await;
                    // Fails when the palette was closed meanwhile.
                    let _ = this.update_in(cx, |this, window, cx| {
                        let outcome = match finish {
                            Ok(finish) => finish(window, cx),
                            Err(_) => Outcome::Failed("That did not work.".into()),
                        };
                        this.conclude(outcome, window, cx);
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Shows a view above the results, with a way back.
    pub fn push(&mut self, view: SubView, window: &mut Window, cx: &mut Context<Self>) {
        self.actions = None;
        match &view.focus {
            Some(focus) => focus.focus(window, cx),
            None => window.blur(cx),
        }
        self.pushed.push(view);
        cx.notify();
    }

    fn toggle_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.is_some() {
            self.close_actions(window, cx);
        } else if self.selected_row().is_some() {
            self.actions = Some(0);
            self.actions_at = None;
            self.actions_scroll.scroll_to_item(0);
            self.actions_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Selects a row and opens its actions at the pointer. The palette has a panel of its own for them,
    /// because it closes when another window gets the keyboard, which a menu of the Kit may be.
    fn right_click(
        &mut self,
        place: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.actions = None;
        self.notice = None;
        self.chosen = true;
        // Without bringing it into view, so that it stays below the pointer.
        self.selected = place;
        self.toggle_actions(window, cx);
        self.actions_at = Some(at);
    }

    fn close_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.actions = None;
        self.focus(window, cx);
        cx.notify();
    }

    /// Closes the innermost thing: the actions, a sub-view, another search, then the palette itself.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.is_some() {
            self.close_actions(window, cx);
        } else if self.pushed.pop().is_some() {
            match self.pushed.last().and_then(|view| view.focus.clone()) {
                Some(focus) => focus.focus(window, cx),
                None => self.focus(window, cx),
            }
            cx.notify();
        } else if !self.close_search(window, cx) {
            cx.emit(PaletteEvent::Dismiss);
        }
    }

    /// Carries out the action whose shortcut was pressed. Comes before the key bindings, because the
    /// search field has some of its own.
    fn on_keystroke(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        // Every reader of key presses hears of one, also after another has stopped it.
        if !self.pushed.is_empty() || builtin_keys::is_replaced(keystroke, cx) {
            return;
        }
        let Some(shortcut) = keys::shortcut_of(keystroke) else {
            return;
        };
        let action = self.selected_row().and_then(|row| {
            row.actions
                .iter()
                .position(|action| action.shortcut == Some(shortcut))
        });
        if let Some(action) = action {
            cx.stop_propagation();
            self.perform(action, window, cx);
        }
    }

    fn line_height(&self, line: Line) -> f32 {
        match line {
            // Room between the sections; the first has the padding of the list.
            Line::Header(0) => SectionHeader::HEIGHT,
            Line::Header(_) => SectionHeader::HEIGHT + LIST_PADDING,
            Line::Row { section, row } => match self.results.sections[section].rows[row].kind {
                RowKind::Item => ListRow::HEIGHT,
                RowKind::Detailed(_) => ListRow::TWO_LINES,
                RowKind::Calculation { .. } => CALCULATION_HEIGHT,
            },
        }
    }

    fn measure_lines(&mut self, window: &Window) {
        let rem = window.rem_size();
        if self.sized_for != rem {
            self.sized_for = rem;
            self.sizes = Rc::new(
                self.lines
                    .iter()
                    .map(|line| size(px(0.0), u(self.line_height(*line)).to_pixels(rem)))
                    .collect(),
            );
        }
    }

    fn render_line(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let line = self.lines[index];
        let (section, row) = match line {
            Line::Header(section) => {
                let title = self.results.sections[section].title.clone();
                return div()
                    .h(u(self.line_height(line)))
                    .w_full()
                    .px(u(LIST_PADDING))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(SectionHeader::new(title))
                    .into_any_element();
            }
            Line::Row { section, row } => (section, row),
        };
        let row = &self.results.sections[section].rows[row];
        // The rows are in order, so this is found quickly.
        let place = self.rows.binary_search(&index).unwrap_or_default();
        let selected = place == self.selected;
        let on_click = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.select(place);
            this.perform(0, window, cx);
        });
        let element = match &row.kind {
            RowKind::Item | RowKind::Detailed(_) => {
                let (name, color) = match &row.icon {
                    RowIcon::Named(name) => (Some(name.clone()), None),
                    RowIcon::Tinted(name, color) => (Some(name.clone()), Some(*color)),
                    RowIcon::File(_) | RowIcon::Emoji(_) => (None, None),
                };
                let mut element = ListRow::new(("row", place), row.title.clone())
                    .highlights(row.matches.clone())
                    .subtitle(row.subtitle.clone())
                    .selected(selected)
                    .position(place, self.rows.len())
                    .icon_color(color)
                    .on_click(on_click);
                if let RowKind::Detailed(detail) = &row.kind {
                    element = element.detail(detail.clone());
                }
                if let Some(name) = name {
                    element = element.icon(name);
                }
                match &row.icon {
                    RowIcon::File(path) => element = element.image(path.clone()),
                    RowIcon::Emoji(emoji) => element = element.emoji(emoji.clone()),
                    RowIcon::Named(_) | RowIcon::Tinted(..) => {}
                }
                match &row.accessory {
                    Accessory::None => element,
                    Accessory::Text(text) => element.trailing(
                        div()
                            .min_w_0()
                            .max_w(u(MAX_ACCESSORY))
                            .truncate()
                            .text_color(if selected {
                                cx.tokens().text_secondary
                            } else {
                                cx.tokens().text_tertiary
                            })
                            .child(text.clone()),
                    ),
                    Accessory::Shortcut(shortcut) => element.trailing(Keycaps::new(*shortcut)),
                }
                .into_any_element()
            }
            RowKind::Calculation {
                input,
                input_label,
                output,
                output_label,
            } => {
                let tokens = cx.tokens();
                let (rest, hovered, pressed, label_color) = if selected {
                    (
                        tokens.selected,
                        tokens.selected_hover,
                        tokens.selected_pressed,
                        tokens.text_secondary,
                    )
                } else {
                    (
                        tokens.raised,
                        tokens.pressed,
                        tokens.pressed,
                        tokens.text_tertiary,
                    )
                };
                let side = |value: &SharedString, label: &SharedString, color| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(u(4.0))
                        .px(u(12.0))
                        .child(
                            div()
                                .max_w_full()
                                .truncate()
                                .text_size(u(text::TITLE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color)
                                .child(value.clone()),
                        )
                        .child(
                            div()
                                .max_w_full()
                                .truncate()
                                .text_size(u(text::SMALL))
                                .text_color(label_color)
                                .child(label.clone()),
                        )
                };
                div()
                    .id(("row", place))
                    .role(Role::ListBoxOption)
                    .aria_label(format!("{input} = {output}"))
                    .aria_selected(selected)
                    .aria_position_in_set(place + 1)
                    .aria_size_of_set(self.rows.len())
                    .test_support()
                    .size_full()
                    .flex()
                    .items_center()
                    .rounded(px(radius::CONTROL))
                    .bg(rest)
                    .hover(|style| style.bg(hovered))
                    .active(|style| style.bg(pressed))
                    .child(side(input, input_label, tokens.text_secondary))
                    .child(icon("arrow-right", 16.0, label_color))
                    .child(side(output, output_label, tokens.text))
                    .on_click(on_click)
                    .into_any_element()
            }
        };
        div()
            .h(u(self.line_height(line)))
            .w_full()
            .px(u(LIST_PADDING))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // What is around it would take the keyboard from the actions.
                    window.prevent_default();
                    this.right_click(place, event.position, window, cx);
                }),
            )
            .child(element)
            .into_any_element()
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let back = self.usual.is_some().then(|| self.render_back(cx));
        let tokens = cx.tokens();
        div()
            .h(u(SEARCH_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .map(|this| match back {
                None => this.px(u(LIST_PADDING + ROW_INSET)).child(icon(
                    "search",
                    16.0,
                    tokens.text_tertiary,
                )),
                // Where the way back from a sub-view is.
                Some(back) => this.pl(u(12.0)).pr(u(LIST_PADDING + ROW_INSET)).child(back),
            })
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.input)
                        .id("palette-search")
                        .aria_label(match self.usual {
                            None => "Search".into(),
                            Some(_) => self.input.read(cx).presentation().placeholder().clone(),
                        })
                        .appearance(false)
                        .px_0()
                        .text_size(u(text::TITLE)),
                ),
            )
            .when(self.results.loading, |this| {
                this.child(Spinner::new().small().color(tokens.text_tertiary))
            })
    }

    fn render_results(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            if self.results.loading {
                return div().size_full().into_any_element();
            }
            let query = self.input.read(cx).value();
            let nothing = match &self.results.nothing {
                Some(nothing) => nothing.clone(),
                None if query.trim().is_empty() => Nothing {
                    icon: "search".into(),
                    title: "Nothing to show yet".into(),
                    text: "Type to search, or press Escape to close.".into(),
                },
                None => Nothing {
                    icon: "search-x".into(),
                    title: "No results".into(),
                    text: format!("Nothing matches \u{201c}{}\u{201d}.", query.trim()).into(),
                },
            };
            let Nothing { icon, title, text } = nothing;
            return div()
                .id("palette-nothing")
                .role(Role::Status)
                .aria_label(format!("{title}. {text}"))
                .test_support()
                .size_full()
                .child(EmptyState::new(icon, title, text))
                .into_any_element();
        }
        self.measure_lines(window);
        div()
            .id("palette-results")
            .test_support()
            .role(Role::ListBox)
            .aria_label("Results")
            .size_full()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "palette-list",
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
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let row = self.selected_row();
        let pushed = !self.pushed.is_empty();
        let message = match &self.notice {
            Some(Notice::Failed(text)) => Some((text.clone(), tokens.danger)),
            Some(Notice::Done(text)) => Some((text.clone(), tokens.text_secondary)),
            None => None,
        };
        let key_button = |id: &'static str, label: SharedString, keycap: &str, color| {
            let (hovered, pressed) = (tokens.hovered, tokens.pressed);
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
                .child(Keycaps::parse(keycap))
        };

        div()
            .h(u(FOOTER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .pl(u(LIST_PADDING + ROW_INSET))
            .pr(u(8.0))
            .text_size(u(text::BODY))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when_some(message, |this, (text, color)| {
                        this.text_color(color).child(text)
                    }),
            )
            .when(pushed, |this| {
                this.child(
                    key_button("palette-back", "Back".into(), "Escape", tokens.text).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.back(window, cx)),
                    ),
                )
            })
            .when_some(row.filter(|_| !pushed), |this, row| {
                this.when_some(row.actions.first(), |this, action| {
                    this.child(
                        key_button(
                            "palette-primary",
                            action.title.clone(),
                            "Enter",
                            tokens.text,
                        )
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                this.perform(0, window, cx);
                            },
                        )),
                    )
                })
                .child(div().w(px(1.0)).h(u(16.0)).bg(tokens.separator))
                .child(
                    key_button(
                        "palette-actions",
                        "Actions".into(),
                        builtin_keys::PALETTE_ACTIONS.keys,
                        tokens.text_secondary,
                    )
                    .on_prepaint({
                        let button = self.actions_button.clone();
                        move |bounds, _, _| button.set(bounds)
                    })
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.toggle_actions(window, cx);
                        },
                    )),
                )
            })
    }

    fn render_actions(
        &self,
        selected: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let row = self.selected_row()?;
        let tokens = cx.tokens();
        let count = row.actions.len();
        let at = self.actions_at;
        let panel = div()
            .id("palette-actions-panel")
            .role(Role::ListBox)
            .aria_label("Actions")
            .key_context(ACTIONS_CONTEXT)
            .test_support()
            .track_focus(&self.actions_focus)
            .occlude()
            .when(at.is_none(), |this| {
                let this = this.absolute().right(u(8.0));
                this.bottom(u(FOOTER_HEIGHT + 8.0))
            })
            .w(u(ACTIONS_WIDTH))
            .flex()
            .flex_col()
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .shadow_lg()
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                // The click on the button closes the actions; closing them now would make it
                // open them again.
                if !this.actions_button.get().contains(&event.position) {
                    this.close_actions(window, cx);
                }
            }))
            .child(
                div()
                    .px(u(LIST_PADDING))
                    .child(SectionHeader::new(row.title.clone())),
            )
            .child(
                div()
                    .id("palette-actions-list")
                    .track_scroll(&self.actions_scroll)
                    .overflow_y_scroll()
                    .max_h(u(ACTION_HEIGHT * 8.5))
                    .px(u(LIST_PADDING))
                    .pt(u(4.0))
                    .pb(u(LIST_PADDING))
                    .children(row.actions.iter().enumerate().map(|(index, action)| {
                        let mut element =
                            ListRow::new(("palette-action", index), action.title.clone())
                                .height(ACTION_HEIGHT)
                                .selected(index == selected)
                                .destructive(action.destructive)
                                .position(index, count)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.perform(index, window, cx);
                                }));
                        if index == 0 {
                            element = element.trailing(Keycaps::parse("Enter"));
                        } else if let Some(shortcut) = action.shortcut {
                            element = element.trailing(Keycaps::builtin(shortcut));
                        }
                        element
                    })),
            );
        let Some(at) = at else {
            return Some(panel.into_any_element());
        };
        // Moved as far as it takes to be whole. The shadow around the window is a part of it.
        let margins = window_paddings(window).map(|side| *side + px(8.0));
        let panel = anchored()
            .position(at)
            .snap_to_window_with_margin(margins)
            .child(panel);
        Some(deferred(panel).into_any_element())
    }

    /// The button in front of the header.
    fn render_back(&self, cx: &mut Context<Self>) -> Button {
        Button::new("palette-back-icon")
            .ghost()
            .small()
            .icon(icon("arrow-left", 16.0, cx.tokens().text_secondary))
            .accessibility_label("Back")
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)))
    }

    fn render_pushed(&self, view: &SubView, cx: &mut Context<Self>) -> impl IntoElement {
        let back = self.render_back(cx);
        let tokens = cx.tokens();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(SEARCH_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .px(u(12.0))
                    .child(back)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(u(text::TITLE))
                            .font_weight(FontWeight::MEDIUM)
                            .child(view.title.clone()),
                    ),
            )
            .child(div().h(px(1.0)).flex_none().bg(tokens.separator))
            .child(div().flex_1().min_h_0().child(view.view.clone()))
    }
}

impl Focusable for PaletteView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for PaletteView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let separator = cx.tokens().separator;
        let body = match self.pushed.last() {
            Some(view) => self.render_pushed(view, cx).into_any_element(),
            None => {
                let results = self.render_results(window, cx);
                div()
                    .key_context(LIST_CONTEXT)
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(self.render_search(cx))
                    .child(div().h(px(1.0)).flex_none().bg(separator))
                    .child(div().flex_1().min_h_0().relative().child(results))
                    .into_any_element()
            }
        };
        let own_footer = self.pushed.last().is_some_and(|pushed| {
            let own = cx.try_global::<OwnFooters>();
            own.is_some_and(|own| own.0.contains(&pushed.view.entity_type()))
        });
        let actions = self
            .actions
            .and_then(|selected| self.render_actions(selected, window, cx));

        div()
            .id("palette")
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_by(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_by(-1, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.move_by(PAGE as isize, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.move_by(-(PAGE as isize), cx)))
            .on_action(cx.listener(|this, _: &Complete, window, cx| this.complete(window, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleActions, window, cx| {
                this.toggle_actions(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowContextMenu, window, cx| {
                if this.pushed.is_empty() {
                    this.toggle_actions(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(div().flex_1().min_h_0().child(body))
            .when(!own_footer, |this| {
                this.child(div().h(px(1.0)).flex_none().bg(separator))
                    .child(self.render_footer(cx))
            })
            .children(actions)
    }
}
