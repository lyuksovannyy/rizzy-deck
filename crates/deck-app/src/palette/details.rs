use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::*;

/// A list of names and values, for "Show Details" actions.
pub struct Details {
    rows: Vec<(SharedString, SharedString)>,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Details {
    /// A view of these names and values.
    pub fn new(rows: Vec<(SharedString, SharedString)>, cx: &mut Context<Self>) -> Self {
        Self {
            rows,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    fn scroll_by(&self, lines: f32, window: &Window, cx: &mut Context<Self>) {
        let mut offset = self.scroll.offset();
        offset.y = (offset.y - u(lines * 36.0).to_pixels(window.rem_size()))
            .clamp(-self.scroll.max_offset().y, px(0.0));
        self.scroll.set_offset(offset);
        cx.notify();
    }
}

impl Focusable for Details {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Details {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .id("details")
            .test_support()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "down" => this.scroll_by(1.0, window, cx),
                    "up" => this.scroll_by(-1.0, window, cx),
                    "pagedown" => this.scroll_by(8.0, window, cx),
                    "pageup" => this.scroll_by(-8.0, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(u(20.0))
            .py(u(8.0))
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .children(self.rows.iter().map(|(name, value)| {
                div()
                    .flex()
                    .gap(u(16.0))
                    .py(u(8.0))
                    .child(
                        div()
                            .w(u(144.0))
                            .flex_none()
                            .text_color(tokens.text_tertiary)
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(tokens.text)
                            .child(value.clone()),
                    )
            }))
    }
}
