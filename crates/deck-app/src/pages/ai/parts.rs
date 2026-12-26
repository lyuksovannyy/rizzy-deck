//! Small pieces that several parts of the page use.

use super::picker::Picker;
use crate::assets::icon_path;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ActionTooltip as _, Keycaps};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// How long a button says that it has copied something.
const COPIED: Duration = Duration::from_secs(2);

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

/// A quiet button that is only an icon, which gets brighter under the pointer.
/// The Kit does that by itself.
pub fn icon_button(
    id: impl Into<ElementId>,
    name: &str,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    // Without a color of its own, the icon has the one of the button in each of its states.
    let icon = Icon::empty().path(icon_path(name)).size(u(14.0));
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(icon)
        .text_color(cx.tokens().text_secondary)
        .accessibility_label(label)
}

/// An [`icon_button`] that copies a text and says so for a moment. `action` is what a key does that
/// copies the same.
#[derive(IntoElement)]
pub struct CopyButton {
    id: ElementId,
    label: SharedString,
    value: SharedString,
    action: Option<(Box<dyn Action>, &'static str)>,
}

impl CopyButton {
    /// The button; `label` says what it copies.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: value.into(),
            action: None,
        }
    }

    /// Shows the key of an action in the tooltip.
    pub fn action(mut self, action: impl Action, context: &'static str) -> Self {
        self.action = Some((Box::new(action), context));
        self
    }
}

impl RenderOnce for CopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let copied = window.use_keyed_state((self.id.clone(), "copied"), cx, |_, _| false);
        let done = *copied.read(cx);
        let value = self.value;
        icon_button(
            self.id,
            if done { "check" } else { "copy" },
            self.label.clone(),
            cx,
        )
        .map(|this| match self.action {
            Some((action, context)) => {
                this.tooltip_with_keys(self.label, action.as_ref(), context, cx)
            }
            None => this.tooltip(self.label),
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
            copied.update(cx, |copied, cx| {
                *copied = true;
                cx.notify();
            });
            let copied = copied.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(COPIED).await;
                copied.update(cx, |copied, cx| {
                    *copied = false;
                    cx.notify();
                });
            })
            .detach();
        })
    }
}

/// A line of a menu in the text size of the page, with the key that does the same.
pub fn menu_item(
    label: impl Into<SharedString>,
    key: Option<&'static str>,
    danger: bool,
) -> PopupMenuItem {
    let label = label.into();
    PopupMenuItem::element({
        let label = label.clone();
        move |_, cx| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(u(16.0))
                .text_size(u(text::BODY))
                .when(danger, |this| this.text_color(cx.tokens().danger))
                .child(div().flex_1().child(label.clone()))
                .children(key.map(Keycaps::parse))
        }
    })
    .accessibility_label(label)
}

/// A character as it stands on a key, for what is typed and not pressed as a shortcut.
pub fn typed_key(character: &'static str, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(u(20.0))
        .rounded(px(radius::SMALL))
        .border_1()
        .border_color(tokens.keycap_border)
        .bg(tokens.keycap)
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(tokens.text_secondary)
        .child(character)
}

/// Whether a text on one line is wider than this many design pixels.
pub fn is_cut(line: &str, width: f32, window: &Window) -> bool {
    let size = u(text::BODY).to_pixels(window.rem_size());
    // One line is all that can be measured.
    let line: SharedString = line.replace(['\n', '\r'], " ").into();
    let run = window.text_style().to_run(line.len());
    let shaped = window.text_system().shape_line(line, size, &[run], None);
    shaped.width() > u(width).to_pixels(window.rem_size())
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

/// A list to choose from, below the button with these bounds, or above it where there is more room.
pub fn beside(
    picker: &Entity<Picker>,
    button: Bounds<Pixels>,
    align_left: bool,
) -> impl IntoElement + use<> {
    let (corner, anchor) = if align_left {
        (Anchor::BottomLeft, Anchor::TopLeft)
    } else {
        (Anchor::BottomRight, Anchor::TopRight)
    };
    deferred(
        anchored()
            .attach(button, corner)
            .anchor(anchor)
            .offset(point(px(0.0), px(4.0)))
            .snap_to_window_with_margin(px(8.0))
            .child(picker.clone()),
    )
    .with_priority(1)
}
