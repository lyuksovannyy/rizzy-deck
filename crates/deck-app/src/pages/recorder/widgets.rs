//! Small pieces that several parts of the page are made of.

use super::RecorderPage;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ROW_INSET, icon};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::Size;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// A one pixel line across.
pub fn line(cx: &App) -> Div {
    div()
        .h(px(1.0))
        .w_full()
        .flex_none()
        .bg(cx.tokens().separator)
}

/// A small button with only an icon. Its name is its tooltip.
pub fn icon_button(
    id: impl Into<ElementId>,
    name: &'static str,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    let label = label.into();
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(name, 14.0, cx.tokens().text_secondary))
        .tooltip(label.clone())
        .accessibility_label(label)
}

/// Buttons with the text size of everything around them; the Kit's own is a little larger.
pub trait Titled {
    /// Gives the button a text, which is its name as well.
    fn title(self, title: impl Into<SharedString>) -> Self;
}

impl Titled for Button {
    fn title(self, title: impl Into<SharedString>) -> Self {
        let title = title.into();
        self.accessibility_label(title.clone()).child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(u(text::BODY))
                .child(title),
        )
    }
}

/// The size of a small Kit control whose text is as large as everything around it. A size of its
/// own is taken for the height of a line there, the text is 7/8 of it.
pub fn control_size(window: &Window) -> Size {
    Size::Size(crate::theme::to_px(u(text::BODY / 0.875), window))
}

/// A button that shows a value and opens a menu with the others.
pub fn choice<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    options: Vec<(T, SharedString)>,
    current: &T,
    set: impl Fn(&mut RecorderPage, T, &mut Context<RecorderPage>) + Clone + 'static,
    cx: &Context<RecorderPage>,
) -> AnyElement {
    let page = cx.weak_entity();
    let label = label.into();
    let shown = options
        .iter()
        .find(|(value, _)| value == current)
        .map_or_else(SharedString::default, |(_, title)| title.clone());
    let current = current.clone();
    Button::new(id)
        .outline()
        .small()
        .title(shown.clone())
        .dropdown_caret(true)
        .accessibility_label(format!("{label}: {shown}"))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, title)| {
                let (page, value, set) = (page.clone(), value.clone(), set.clone());
                let checked = value == current;
                menu.item(PopupMenuItem::new(title.clone()).checked(checked).on_click(
                    move |_, _, cx| {
                        // Fails when the page is gone.
                        let _ = page.update(cx, |page, cx| set(page, value.clone(), cx));
                    },
                ))
            })
        })
        .into_any_element()
}

/// A label with a control at the right end.
pub fn field(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_h(u(32.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(u(8.0))
        .px(u(ROW_INSET))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .child(div().flex_none().max_w(relative(0.7)).child(control))
}

/// A sentence that explains what is above it.
pub fn hint(content: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px(u(ROW_INSET))
        .pb(u(8.0))
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(cx.tokens().text_secondary)
        .child(content.into())
}

/// What is wrong, and what to do about it.
pub fn problem(
    id: impl Into<ElementId>,
    problem: impl Into<SharedString>,
    fix: Option<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let problem = problem.into();
    let label = match &fix {
        Some(fix) => format!("{problem} {fix}").into(),
        None => problem.clone(),
    };
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(label)
        .test_support()
        .w_full()
        .flex()
        .items_start()
        .gap(u(8.0))
        .p(u(ROW_INSET))
        .rounded(px(radius::CONTROL))
        .bg(tokens.raised)
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .child(icon("triangle-alert", 14.0, tokens.danger).mt(u(1.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .gap(u(4.0))
                .child(div().w_full().text_color(tokens.text).child(problem))
                .when_some(fix, |this, fix| {
                    this.child(div().w_full().text_color(tokens.text_secondary).child(fix))
                })
                .children(action.map(|action| div().pt(u(4.0)).child(action))),
        )
        .into_any_element()
}

/// A thin bar that is filled as far as something is loud.
pub fn meter(level: f32, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    div()
        .h(px(3.0))
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(tokens.control_off)
        .child(
            div()
                .h_full()
                .w(relative(level))
                .rounded_full()
                .bg(if level > 0.97 {
                    tokens.danger
                } else {
                    tokens.accent
                }),
        )
}
