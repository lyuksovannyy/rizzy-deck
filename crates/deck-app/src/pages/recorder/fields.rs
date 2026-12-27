//! Fields for the values of something that is selected, with their names: for the source in the scene editor and for
//! a text on a recording.

use super::widgets::control_size;
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::{ROW_INSET, number};
use deck_core::color::Rgb;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState, NumberInput};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// The width of the names in front of the fields, in design pixels.
pub const LABEL: f32 = 72.0;
/// The height of a line: that of a switch with several choices, the highest there is.
pub const LINE: f32 = 28.0;

/// A number in a field.
pub struct NumberField {
    label: &'static str,
    /// Stands in the field.
    letter: &'static str,
    pub state: Entity<InputState>,
    /// What the field was made to show last.
    shown: Rc<Cell<f64>>,
    /// How many places behind the point are shown.
    places: i32,
}

impl NumberField {
    /// With its name, and a letter that stands in the field. `change` hears what the user types.
    pub fn new<V: 'static>(
        (label, letter): (&'static str, &'static str),
        (min, max): (f64, f64),
        places: i32,
        change: impl Fn(&mut V, f64, &mut Context<V>) + 'static,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let state = cx.new(|cx| InputState::new(window, cx).min(min).max(max).step(1.0));
        let shown = Rc::new(Cell::new(f64::NAN));
        let last = shown.clone();
        cx.subscribe(&state, move |view, state, event, cx| match event {
            InputEvent::Change => {
                let typed = state.read(cx).value().trim().parse::<f64>();
                if let Ok(value) = typed
                    && (min..=max).contains(&value)
                    && rounded(value, places) != rounded(last.get(), places)
                {
                    last.set(value);
                    change(view, value, cx);
                }
            }
            // Puts a number in place of what is none.
            InputEvent::Blur | InputEvent::PressEnter { .. } => {
                last.set(f64::NAN);
                cx.notify();
            }
            InputEvent::Focus => {}
        })
        .detach();
        Self {
            label,
            letter,
            state,
            shown,
            places,
        }
    }

    /// Shows a value, but not over what is being typed about the same thing.
    pub fn sync(&self, value: f64, is_new: bool, window: &mut Window, cx: &mut App) {
        if value == self.shown.get() {
            return;
        }
        let is_typing = self.state.focus_handle(cx).is_focused(window);
        if is_typing && !is_new && !self.shown.get().is_nan() {
            return;
        }
        self.shown.set(value);
        let text = number(rounded(value, self.places));
        if self.state.read(cx).value() != text.as_str() {
            // The field reports it as a change, which is no news then.
            self.state
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    pub fn render(&self, is_locked: bool, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let color = cx.tokens().text_tertiary;
        div().w(u(84.0)).flex_none().child(
            NumberInput::new(&self.state)
                .stepper(false)
                .with_size(control_size(window))
                .disabled(is_locked)
                .accessibility_label(self.label)
                .text_size(u(text::BODY))
                .when(!self.letter.is_empty(), |this| {
                    this.prefix(div().text_color(color).child(self.letter))
                }),
        )
    }
}

fn rounded(value: f64, places: i32) -> f64 {
    let scale = 10_f64.powi(places);
    (value * scale).round() / scale
}

pub fn show_color(
    picker: &Entity<ColorPickerState>,
    color: Rgb,
    window: &mut Window,
    cx: &mut App,
) {
    if picker.read(cx).value().map(theme::to_rgb) != Some(color) {
        picker.update(cx, |picker, cx| {
            picker.set_value(theme::color(color), window, cx);
        });
    }
}

/// A name and what belongs to it, which goes on in the next line where there is no room.
pub fn group(
    label: &'static str,
    width: f32,
    controls: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Div {
    div()
        .flex()
        .items_start()
        .gap(u(8.0))
        .child(
            div()
                .w(u(width))
                .h(u(LINE))
                .flex_none()
                .flex()
                .items_center()
                .text_color(cx.tokens().text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .gap(u(4.0))
                .children(controls.into_iter().map(|control| {
                    // Also in the first of several lines the name is beside its middle.
                    div()
                        .min_h(u(LINE))
                        .min_w_0()
                        .flex()
                        .items_center()
                        .child(control)
                })),
        )
}

/// The same in a row of its own.
pub fn row(
    label: &'static str,
    cx: &App,
    controls: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    group(label, LABEL, controls, cx)
        .w_full()
        .px(u(ROW_INSET))
        .py(u(2.0))
        .into_any_element()
}

/// A color with its value, as nobody can tell a dark one from the window behind it.
pub fn swatch(
    picker: &Entity<ColorPickerState>,
    color: Option<Rgb>,
    label: &'static str,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let value = color.map(|color| color.to_string()).unwrap_or_default();
    div()
        .flex()
        .items_center()
        .gap(u(8.0))
        .child(
            div()
                .rounded(px(radius::SMALL + 1.0))
                .border_1()
                .border_color(tokens.outline)
                .hover(|style| style.border_color(tokens.text_secondary))
                .child(
                    ColorPicker::new(picker)
                        .small()
                        .accessibility_label(format!("{label}: {value}")),
                ),
        )
        .child(div().text_color(tokens.text_secondary).child(value))
        .into_any_element()
}
