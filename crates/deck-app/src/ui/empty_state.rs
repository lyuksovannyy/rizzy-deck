use super::icon;
use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::*;

/// What a page or a list shows when it has nothing: what belongs here, and optionally how to get
/// it.
#[derive(IntoElement)]
pub struct EmptyState {
    icon: SharedString,
    title: SharedString,
    text: SharedString,
    action: Option<AnyElement>,
}

impl EmptyState {
    /// An empty state with a Lucide icon, a title and a sentence or two.
    pub fn new(
        icon: impl Into<SharedString>,
        title: impl Into<SharedString>,
        text: impl Into<SharedString>,
    ) -> Self {
        Self {
            icon: icon.into(),
            title: title.into(),
            text: text.into(),
            action: None,
        }
    }

    /// Something to do about it, such as a button.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .id("empty-state")
            .role(Role::Status)
            .aria_label(format!("{}. {}", self.title, self.text))
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(4.0))
            .p(u(24.0))
            .child(
                div()
                    .mb(u(8.0))
                    .child(icon(&self.icon, 24.0, tokens.text_tertiary)),
            )
            .child(
                div()
                    .text_size(u(text::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tokens.text)
                    .child(self.title),
            )
            .child(
                div()
                    .max_w(u(360.0))
                    .text_center()
                    .text_size(u(text::BODY))
                    .line_height(u(20.0))
                    .text_color(tokens.text_secondary)
                    .child(self.text),
            )
            .children(self.action.map(|action| div().mt(u(12.0)).child(action)))
    }
}
