use super::icon;
use crate::builtin_keys::Replaced;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::SteadyTooltip as _;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

/// Says below a shortcut what its keys no longer do in this application. Everything there is to know
/// is in the tooltip. Nothing is wrong, so it neither interrupts nor asks.
pub fn replaced_note(replaced: Replaced, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let Replaced { text, detail } = replaced;
    div()
        .id("replaces")
        .role(Role::Label)
        .aria_label(detail.clone())
        .test_support()
        .max_w_full()
        .flex()
        .items_start()
        .gap(u(6.0))
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(tokens.text_secondary)
        .child(
            div()
                .flex_none()
                .pt(u(1.0))
                .child(icon("triangle-alert", 14.0, tokens.warning)),
        )
        .child(div().min_w_0().child(text))
        .steady_tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
}
