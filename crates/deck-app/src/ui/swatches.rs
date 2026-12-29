use super::{RevealOnTab as _, icon, step};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::SteadyTooltip as _;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

type ChangeHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// What the choice before the colors is.
#[derive(Debug, Clone, Copy)]
enum First {
    /// The accent, whatever that is.
    Accent,
    /// Nothing.
    None,
}

/// A choice between colors.
///
/// One stop for Tab; the arrow keys change the choice. Any other color can be picked with a
/// [`color_button`], which is a stop of its own.
#[derive(IntoElement)]
pub struct Swatches {
    id: ElementId,
    label: SharedString,
    first: Option<(SharedString, First)>,
    colors: Vec<(SharedString, Hsla)>,
    selected: Option<usize>,
    custom: Option<AnyElement>,
    focus: Option<FocusHandle>,
    on_change: Option<ChangeHandler>,
}

impl Swatches {
    /// The colors with their names; `label` names the whole for assistive technology.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        colors: Vec<(SharedString, Hsla)>,
        selected: Option<usize>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            first: None,
            custom: None,
            colors,
            selected,
            focus: None,
            on_change: None,
        }
    }

    /// Adds a first choice that is no color of its own: a hollow ring of the accent, which it
    /// follows. The colors count from 1 then.
    pub fn follow(mut self, title: impl Into<SharedString>) -> Self {
        self.first = Some((title.into(), First::Accent));
        self
    }

    /// Adds a first choice that is no color at all: an empty ring that is struck through. The colors count from 1 then.
    pub fn none(mut self, title: impl Into<SharedString>) -> Self {
        self.first = Some((title.into(), First::None));
        self
    }

    /// Adds a [`color_button`] at the end, which wraps with the others.
    pub fn custom(mut self, button: impl IntoElement) -> Self {
        self.custom = Some(button.into_any_element());
        self
    }

    /// A handle to give the control the keyboard with.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// Called with the index of the choice.
    pub fn on_change(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Swatches {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = self.focus.unwrap_or_else(|| {
            let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle());
            state.read(cx).clone()
        });
        let tokens = cx.tokens();
        let (accent, hovered) = (tokens.accent, tokens.outline);
        let hidden = accent.opacity(0.0);
        let (selected, on_change) = (self.selected, self.on_change);
        let first = usize::from(self.first.is_some());
        let count = first + self.colors.len();
        let on_key = on_change.clone();
        let swatch = |index: usize, title: SharedString, circle: Div| {
            let is_selected = selected == Some(index);
            let handler = on_change.clone();
            div()
                .id(title.clone())
                .role(Role::RadioButton)
                .aria_label(title.clone())
                .aria_selected(is_selected)
                .test_support()
                .flex_none()
                .p(px(2.0))
                .rounded_full()
                .border_2()
                .border_color(if is_selected { accent } else { hidden })
                .when(!is_selected, |this| {
                    this.hover(|style| style.border_color(hovered))
                })
                .child(circle.size(u(16.0)).rounded_full())
                .steady_tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                .when_some(handler, |this, handler| {
                    this.on_click(move |_, window, cx| handler(index, window, cx))
                })
        };
        let (empty, struck) = (tokens.outline, tokens.text_secondary);
        let follow = self.first.map(|(title, first)| {
            let circle = match first {
                First::Accent => div().border_2().border_color(accent),
                First::None => (div().border_1().border_color(empty))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("slash", 12.0, struck)),
            };
            div()
                .flex()
                .items_center()
                .child(swatch(0, title, circle))
                .child(swatch_separator(cx))
        });
        let colors: Vec<_> = (self.colors.into_iter().enumerate())
            .map(|(index, (title, color))| swatch(first + index, title, div().bg(color)))
            .collect();
        div()
            .id(self.id)
            .role(Role::RadioGroup)
            .aria_label(self.label)
            .test_support()
            .track_focus(&focus.clone().tab_stop(true))
            .tab_index(0)
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(u(14.0))
            .border_1()
            .border_color(hidden)
            .focus_visible(|style| style.border_color(accent))
            .on_key_down(move |event, window, cx| {
                let Some(handler) = &on_key else { return };
                // Not what is typed into the picker of the last button.
                if focus.is_focused(window)
                    && !event.keystroke.modifiers.modified()
                    && let Some(index) = step(&event.keystroke.key, selected, count)
                {
                    cx.stop_propagation();
                    handler(index, window, cx);
                }
            })
            .children(follow)
            .children(colors)
            .children(self.custom.map(|custom| {
                div()
                    .flex()
                    .items_center()
                    .child(swatch_separator(cx))
                    .child(custom)
            }))
            .reveal_on_tab()
    }
}

/// The line between colors and a choice of another kind.
fn swatch_separator(cx: &App) -> Div {
    div()
        .w(px(1.0))
        .h(u(16.0))
        .mx(u(4.0))
        .flex_none()
        .bg(cx.tokens().separator)
}

/// A round button that shows a color and opens a picker for it. Without a color it shows that one
/// can be picked.
pub fn color_button(
    picker: &Entity<ColorPickerState>,
    color: Option<Hsla>,
    selected: bool,
    featured: Vec<Hsla>,
    label: SharedString,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let hidden = tokens.accent.opacity(0.0);
    // The Kit's picker draws no focus ring of its own.
    let focused = picker.focus_handle(cx).is_focused(window) && window.last_input_was_keyboard();
    let (ring, hovered) = (tokens.accent, tokens.outline);
    let tooltip = label.clone();
    div()
        .id("custom-color")
        .test_support()
        .relative()
        .flex_none()
        // The circle lines up with the other controls; the ring around it sticks out.
        .mr(px(-4.0))
        .p(px(2.0))
        .rounded_full()
        .border_2()
        .border_color(if selected || focused { ring } else { hidden })
        .when(focused, |this| this.bg(tokens.selected))
        .when(!selected && !focused, |this| {
            this.hover(|style| style.border_color(hovered))
        })
        .steady_tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(
            div()
                .size(u(16.0))
                .rounded_full()
                .border_1()
                .border_color(tokens.outline)
                .flex()
                .items_center()
                .justify_center()
                .map(|this| match color {
                    Some(color) => this.bg(color),
                    None => this
                        .bg(tokens.raised)
                        .child(icon("plus", 12.0, tokens.text_secondary)),
                }),
        )
        // The picker's own swatch is square, so its button is laid over the circle, invisible.
        .child(
            div().absolute().top(px(-2.0)).left(px(-2.0)).child(
                ColorPicker::new(picker)
                    .icon(icon("plus", 24.0, hidden))
                    .anchor(Anchor::TopRight)
                    .when(!featured.is_empty(), |this| this.featured_colors(featured))
                    .accessibility_label(label),
            ),
        )
}
