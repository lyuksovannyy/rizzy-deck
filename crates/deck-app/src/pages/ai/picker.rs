//! A list to choose from, with a search field: the providers, or the models of one.

use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ListRow, icon};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

actions!(
    ai_picker,
    [
        /// Selects the row above.
        Up,
        /// Selects the row below.
        Down,
        /// Closes the list without a choice.
        Close
    ]
);

const CONTEXT: &str = "AiPicker";
const ROW: f32 = 32.0;
/// How many rows are drawn at most. A long list is for searching.
const MOST: usize = 60;

pub(super) fn bind_keys(cx: &mut App) {
    let field = Some("AiPicker > Input");
    cx.bind_keys([
        KeyBinding::new("up", Up, field),
        KeyBinding::new("down", Down, field),
        KeyBinding::new("escape", Close, field),
        KeyBinding::new("escape", Close, Some(CONTEXT)),
    ]);
}

/// Something to choose.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// What is reported when it is chosen.
    pub id: SharedString,
    /// The name.
    pub title: SharedString,
    /// More about it, such as a version.
    pub detail: SharedString,
    /// The Lucide name of its icon, if it has one that says something.
    pub icon: Option<&'static str>,
    /// Whether it cannot be used now. It can be chosen still, which leads to what is missing.
    pub dim: bool,
}

/// What came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerEvent {
    /// This one was chosen, or the text that was typed.
    Picked(SharedString),
    /// It was closed.
    Closed,
}

/// The list. The view that shows it places it, and drops it on every [`PickerEvent`].
pub struct Picker {
    label: SharedString,
    search: Entity<InputState>,
    choices: Vec<Choice>,
    /// Whether what is typed can be chosen, too, for models no list has.
    free: bool,
    /// Stands above the rows, such as why there are none.
    note: Option<SharedString>,
    busy: bool,
    current: Option<SharedString>,
    selected: usize,
    /// Whether the user went to another row, or typed.
    moved: bool,
    scroll: ScrollHandle,
    opener: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    /// A list with the keyboard in its search field.
    pub fn new(
        label: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        choices: Vec<Choice>,
        current: Option<SharedString>,
        free: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = format!("{}\u{2026}", placeholder.into());
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        cx.subscribe(&search, |this, _, event, cx| match event {
            InputEvent::Change => {
                this.selected = 0;
                this.moved = true;
                this.scroll.scroll_to_item(0);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.pick(this.selected, cx),
            _ => {}
        })
        .detach();
        search.update(cx, |search, cx| search.focus(window, cx));
        let selected = choices
            .iter()
            .position(|choice| Some(&choice.id) == current.as_ref())
            .unwrap_or(0);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(selected);
        Self {
            label: label.into(),
            search,
            choices,
            free,
            note: None,
            busy: false,
            current,
            selected,
            moved: false,
            scroll,
            opener: Rc::default(),
        }
    }

    /// Where the button is that opened the list, to be kept up to date by who shows it. A click there
    /// is left to the button, which would open the list again otherwise.
    pub fn opener(&self) -> Rc<Cell<Bounds<Pixels>>> {
        self.opener.clone()
    }

    /// Whether the list has the keyboard still.
    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.focus_handle(cx).is_focused(window)
    }

    /// Replaces the rows, when more is known.
    pub fn set_choices(
        &mut self,
        choices: Vec<Choice>,
        note: Option<SharedString>,
        busy: bool,
        cx: &mut Context<Self>,
    ) {
        if self.choices != choices || self.note != note || self.busy != busy {
            // The rows may have another order by now; the selected one stays selected.
            let selected = self.rows(cx).get(self.selected).map(|row| row.id.clone());
            self.choices = choices;
            self.note = note;
            self.busy = busy;
            let rows = self.rows(cx);
            let place = |id: &Option<SharedString>| {
                let id = id.as_ref()?;
                rows.iter().position(|row| row.id == *id)
            };
            let current = place(&self.current).filter(|_| !self.moved);
            self.selected = current
                .or_else(|| place(&selected))
                .unwrap_or_else(|| self.selected.min(rows.len().saturating_sub(1)));
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }

    /// The rows that match what was typed.
    fn rows(&self, cx: &App) -> Vec<Choice> {
        let typed = self.search.read(cx).value();
        let typed = typed.trim();
        let mut rows: Vec<Choice> = self
            .choices
            .iter()
            .filter(|choice| matches(choice, typed))
            .take(MOST)
            .cloned()
            .collect();
        if self.free && !typed.is_empty() && !rows.iter().any(|row| *row.id == *typed) {
            rows.push(Choice {
                id: typed.to_owned().into(),
                title: format!("Use \u{201c}{typed}\u{201d}").into(),
                detail: SharedString::default(),
                icon: Some("corner-down-left"),
                dim: false,
            });
        }
        rows
    }

    fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(choice) = self.rows(cx).get(index) {
            cx.emit(PickerEvent::Picked(choice.id.clone()));
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.rows(cx).len();
        if count > 0 {
            self.moved = true;
            self.selected = (self.selected as isize + by).rem_euclid(count as isize) as usize;
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }
}

fn matches(choice: &Choice, typed: &str) -> bool {
    let text = format!("{} {}", choice.title, choice.id).to_lowercase();
    typed
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let tokens = cx.tokens();
        let count = rows.len();
        div()
            .id("ai-picker")
            .key_context(CONTEXT)
            .role(Role::ListBox)
            .aria_label(self.label.clone())
            .test_support()
            .occlude()
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PickerEvent::Closed)))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if !this.opener.get().contains(&event.position) {
                    cx.emit(PickerEvent::Closed);
                }
            }))
            .w(u(304.0))
            .flex()
            .flex_col()
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .when(cx.theme().shadow, |this| this.shadow_lg())
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(
                div()
                    .px(u(8.0))
                    .py(u(4.0))
                    .border_b_1()
                    .border_color(tokens.separator)
                    .child(
                        Input::new(&self.search)
                            .id("ai-picker-search")
                            .aria_label(self.label.clone())
                            .appearance(false)
                            .text_size(u(text::BODY))
                            .prefix(icon("search", 14.0, tokens.text_tertiary)),
                    ),
            )
            .child(
                div()
                    .id("ai-picker-rows")
                    .max_h(u(264.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .p(u(4.0))
                    .children(rows.into_iter().enumerate().map(|(index, choice)| {
                        let chosen = self.current.as_ref() == Some(&choice.id);
                        let detail = choice.detail.clone();
                        let color = choice.dim.then_some(tokens.text_tertiary);
                        let dim = choice.dim;
                        let row = ListRow::new(("choice", index), choice.title).height(ROW);
                        let row = match choice.icon {
                            Some(icon) => row.icon(icon).icon_color(color),
                            None => row,
                        };
                        let row = row
                            .selected(index == self.selected)
                            .position(index, count)
                            .trailing(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(u(8.0))
                                    .text_size(u(text::SMALL))
                                    .text_color(tokens.text_secondary)
                                    .child(div().min_w_0().truncate().child(detail))
                                    .when(chosen, |this| {
                                        this.child(icon("check", 14.0, tokens.accent_text))
                                    }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(index, cx)));
                        // It can be read and chosen, and stands back.
                        div().when(dim, |this| this.opacity(0.7)).child(row)
                    }))
                    .when(self.busy || self.note.is_some() || count == 0, |this| {
                        let note = self.note.clone().unwrap_or_else(|| {
                            if self.busy {
                                "Asking for the models".into()
                            } else {
                                "Nothing matches.".into()
                            }
                        });
                        this.child(
                            div()
                                .px(u(12.0))
                                .py(u(8.0))
                                .flex()
                                .items_center()
                                .gap(u(8.0))
                                .line_height(u(18.0))
                                .text_color(tokens.text_secondary)
                                .when(self.busy, |this| {
                                    this.child(Spinner::new().xsmall().color(tokens.text_tertiary))
                                })
                                .child(div().min_w_0().flex_1().child(note)),
                        )
                    }),
            )
    }
}
