//! Small pieces that several parts of the page use.

use super::picker::Picker;
use crate::theme::{text, u};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;

/// A button with a label, in the text size of the rows around it.
pub fn labeled(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    with_text(Button::new(id).outline().small(), label.into())
}

/// A button with a label that has no outline, for bars that have many.
pub fn quiet(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    with_text(Button::new(id).ghost().small(), label.into())
}

/// The one button that leads on.
pub fn primary(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    with_text(Button::new(id).primary().small(), label.into())
}

/// The label of the Kit's button is of a size of its own.
fn with_text(button: Button, label: SharedString) -> Button {
    button
        .accessibility_label(label.clone())
        .child(div().text_size(u(text::BODY)).child(label))
}

/// A list to choose from, above the button that comes after it.
pub fn above(picker: &Entity<Picker>) -> impl IntoElement + use<> {
    deferred(
        anchored()
            .anchor(Anchor::BottomLeft)
            .snap_to_window_with_margin(px(8.0))
            .child(div().pb(u(8.0)).child(picker.clone())),
    )
    .with_priority(1)
}
