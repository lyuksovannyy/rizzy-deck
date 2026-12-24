use crate::theme::{ActiveTokens as _, radius, text, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

type ChangeHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A choice between a few options that are all visible.
///
/// One stop for Tab; the arrow keys change the choice.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    label: SharedString,
    options: Vec<SharedString>,
    selected: Option<usize>,
    on_change: Option<ChangeHandler>,
}

impl Segmented {
    /// The control; `label` names it for assistive technology.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        options: Vec<SharedString>,
        selected: Option<usize>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            options,
            selected,
            on_change: None,
        }
    }

    /// Called with the index of the option chosen.
    pub fn on_change(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

/// The option an arrow key leads to from `selected` in a group of `count`, or `None` for another
/// key. The ends are connected.
pub fn step(key: &str, selected: Option<usize>, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "right" | "down" => Some(selected.map_or(0, |index| (index + 1) % count)),
        "left" | "up" => Some(selected.map_or(count - 1, |index| (index + count - 1) % count)),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

impl RenderOnce for Segmented {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        let (selected, count) = (self.selected, self.options.len());
        let on_key = self.on_change.clone();
        div()
            .id(self.id)
            .role(Role::RadioGroup)
            .aria_label(self.label)
            .test_support()
            .tab_index(0)
            .flex()
            .flex_none()
            .items_center()
            .gap(u(2.0))
            .p(px(1.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.separator)
            .bg(tokens.raised)
            .focus_visible(|style| style.border_color(tokens.accent))
            .on_key_down(move |event, window, cx| {
                let Some(handler) = &on_key else { return };
                if !event.keystroke.modifiers.modified()
                    && let Some(index) = step(&event.keystroke.key, selected, count)
                {
                    cx.stop_propagation();
                    handler(index, window, cx);
                }
            })
            .children(self.options.into_iter().enumerate().map(|(index, option)| {
                let is_selected = selected == Some(index);
                let (hovered, pressed) = (tokens.hovered, tokens.pressed);
                div()
                    .id(index)
                    .role(Role::RadioButton)
                    .aria_label(option.clone())
                    .aria_selected(is_selected)
                    .test_support()
                    .h(u(24.0))
                    .px(u(12.0))
                    .flex()
                    .items_center()
                    .rounded(px(radius::CONTROL - 2.0))
                    .text_size(u(text::BODY))
                    .text_color(if is_selected {
                        tokens.text
                    } else {
                        tokens.text_secondary
                    })
                    .when(is_selected, |this| this.bg(tokens.selected))
                    .when(!is_selected, |this| {
                        this.hover(|style| style.bg(hovered))
                            .active(|style| style.bg(pressed))
                    })
                    .child(option)
                    .when_some(self.on_change.clone(), |this, handler| {
                        this.on_click(move |_, window, cx| handler(index, window, cx))
                    })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn arrow_keys_go_around() {
        assert_eq!(step("right", Some(2), 3), Some(0));
        assert_eq!(step("left", Some(0), 3), Some(2));
        assert_eq!(step("down", None, 3), Some(0));
        assert_eq!(step("end", Some(0), 3), Some(2));
        assert_eq!(step("a", Some(0), 3), None);
        assert_eq!(step("right", None, 0), None);
    }
}
