use crate::keys;
use crate::theme::{ActiveTokens as _, radius, text, u};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The keys of a shortcut, each on its own cap: `Ctrl` `K`.
#[derive(IntoElement)]
pub struct Keycaps {
    parts: Vec<SharedString>,
    wraps: bool,
}

impl Keycaps {
    /// The keys as they are written on this system's keyboards.
    pub fn new(shortcut: Shortcut) -> Self {
        Self {
            parts: shortcut
                .parts_for(Platform::current())
                .into_iter()
                .map(Into::into)
                .collect(),
            wraps: false,
        }
    }

    /// A shortcut in its written form, such as "Mod+K", where `Mod` is Cmd on macOS and Ctrl
    /// elsewhere. Nothing is drawn for one that does not parse.
    pub fn parse(shortcut: &str) -> Self {
        match keys::parse(shortcut) {
            Some(shortcut) => Self::new(shortcut),
            None => Self {
                parts: Vec::new(),
                wraps: false,
            },
        }
    }

    /// Goes on in another line where there is no room for all of them, in the middle of it.
    pub fn wrap(mut self) -> Self {
        self.wraps = true;
        self
    }
}

impl RenderOnce for Keycaps {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .flex()
            .map(|this| {
                if self.wraps {
                    this.min_w_0().flex_wrap().justify_center()
                } else {
                    this.flex_none()
                }
            })
            .items_center()
            .gap(u(4.0))
            .children(self.parts.into_iter().map(|part| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .h(u(20.0))
                    .min_w(u(20.0))
                    .px(u(4.0))
                    .rounded(px(radius::SMALL))
                    .border_1()
                    .border_color(tokens.keycap_border)
                    .bg(tokens.keycap)
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_secondary)
                    .child(part)
            }))
    }
}
