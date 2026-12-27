use super::Keycaps;
use crate::builtin_keys::Where;
use crate::theme::{ActiveTokens as _, radius, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::*;

/// A button in the footer of a popup: what it does, and the keys that do the same there.
pub fn key_button(
    id: &'static str,
    label: &str,
    keycap: &str,
    color: Hsla,
    place: Where,
    cx: &App,
) -> impl StatefulInteractiveElement + ParentElement + IntoElement + use<> {
    let tokens = cx.tokens();
    let (hovered, pressed) = (tokens.hovered, tokens.pressed);
    let label = SharedString::from(label.to_owned());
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
        .hover(move |style| style.bg(hovered))
        .active(move |style| style.bg(pressed))
        .text_color(color)
        .child(label)
        .child(Keycaps::parse(keycap).at(place))
}
