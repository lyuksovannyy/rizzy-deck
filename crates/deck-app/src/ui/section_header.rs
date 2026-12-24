use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::*;

/// The quiet title above a group of rows.
#[derive(IntoElement)]
pub struct SectionHeader {
    title: SharedString,
}

impl SectionHeader {
    /// The height, in design pixels, for lists that need to know it.
    pub const HEIGHT: f32 = 28.0;

    /// A header with this title.
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
        }
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .h(u(Self::HEIGHT))
            .flex_none()
            .flex()
            .items_end()
            .px(u(10.0))
            .pb(u(4.0))
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.tokens().text_tertiary)
            .child(self.title)
    }
}
