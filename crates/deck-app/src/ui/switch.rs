use super::DISABLED;
use crate::theme::{ActiveTokens as _, u};
use gpui_kit::base::{Switch as BaseSwitch, spring};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

type ChangeHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// The least size of what can be clicked, in design pixels.
const TARGET: f32 = 24.0;

/// A control that is on or off.
///
/// It is used like the Kit's own, which has the same size at every interface scale. This one grows
/// with the text next to it, and can be hit in at least 24 by 24 design pixels.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    small: bool,
    tab_stop: bool,
    on_click: Option<ChangeHandler>,
}

impl Switch {
    /// A switch that is off.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: SharedString::default(),
            checked: false,
            disabled: false,
            small: false,
            tab_stop: true,
            on_click: None,
        }
    }

    /// Whether it is on.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Dims it and takes it out of reach.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The size for the rows of a dense list.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// Whether Tab reaches it, which it does by default.
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    /// Names it for assistive technology.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    /// Called with the value that the user wants.
    pub fn on_click(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens().clone();
        let (width, height) = if self.small {
            (28.0, 16.0)
        } else {
            (36.0, 20.0)
        };
        // The track has a border of one pixel, and the same space again inside of it.
        let thumb = height - 4.0;
        let travel = if self.checked { width - height } else { 0.0 };
        let motion = cx.theme().motion_tokens().spring_move;
        let place = spring(
            (self.id.clone(), "thumb"),
            u(travel).to_pixels(window.rem_size()),
            motion.with_travel(!self.disabled),
            window,
            cx,
        );
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let has_ring = focus.is_focused(window) && window.last_input_was_keyboard();
        let (rest, hovered) = if self.checked {
            (tokens.accent, tokens.accent_hover)
        } else {
            (tokens.control_off, tokens.text_tertiary)
        };
        let track = div()
            .relative()
            .w(u(width))
            .h(u(height))
            .flex_none()
            .flex()
            .items_center()
            .rounded_full()
            .px(u(2.0))
            .bg(rest)
            .when(!self.disabled, |this| {
                this.group_hover("switch", |style| style.bg(hovered))
            })
            .child(
                div()
                    .relative()
                    .left(place)
                    .size(u(thumb))
                    .flex_none()
                    .rounded_full()
                    .bg(tokens.on_accent),
            )
            .when(has_ring, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(-3.0))
                        .bottom(px(-3.0))
                        .left(px(-3.0))
                        .right(px(-3.0))
                        .rounded_full()
                        .border_1()
                        .border_color(tokens.accent),
                )
            });
        BaseSwitch::new(self.id)
            .group("switch")
            .checked(self.checked)
            .disabled(self.disabled)
            .accessibility_label(self.label)
            .tab_stop(self.tab_stop)
            .track_focus(&focus)
            .when_some(self.on_click, |this, handler| {
                this.on_change(move |next, _, window, cx| handler(&next, window, cx))
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(u(TARGET))
            .min_w(u(TARGET))
            .when(self.disabled, |this| this.opacity(DISABLED))
            .child(track)
    }
}
