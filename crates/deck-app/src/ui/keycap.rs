use crate::builtin_keys::{self, Where};
use crate::keys;
use crate::theme::{ActiveTokens as _, radius, text, to_px, u};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const SIDE: f32 = 20.0;
const PADDING: f32 = 4.0;
const GAP: f32 = 4.0;

/// The keys of a shortcut, each on its own cap: `Ctrl` `K`.
#[derive(IntoElement)]
pub struct Keycaps {
    parts: Vec<SharedString>,
    /// The keys of something that this application does in its own window.
    builtin: Option<Shortcut>,
    /// Where it does that.
    place: Option<Where>,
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
            builtin: None,
            place: None,
            wraps: false,
        }
    }

    /// The keys of something in a window of this application, not of a shortcut of the user. Nothing
    /// is drawn while such a shortcut [has them](builtin_keys), because they do nothing here then.
    pub fn builtin(shortcut: Shortcut) -> Self {
        Self {
            builtin: Some(shortcut),
            ..Self::new(shortcut)
        }
    }

    /// The same in the written form, such as "Mod+K", where `Mod` is Cmd on macOS and Ctrl
    /// elsewhere. Nothing is drawn for one that does not parse.
    pub fn parse(shortcut: &str) -> Self {
        match keys::parse(shortcut) {
            Some(shortcut) => Self::builtin(shortcut),
            None => Self {
                parts: Vec::new(),
                builtin: None,
                place: None,
                wraps: false,
            },
        }
    }

    /// Says where the keys work. They are still drawn then when the user's shortcut is for a command
    /// that does the same as they do there.
    pub fn at(mut self, place: Where) -> Self {
        self.place = Some(place);
        self
    }

    /// How wide they are, for a row that leaves something out when there is no room.
    pub fn width(&self, window: &Window) -> Pixels {
        let size = to_px(u(text::SMALL), window);
        let widths = self.parts.iter().map(|part| {
            let run = TextRun {
                len: part.len(),
                font: window.text_style().font(),
                color: black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let system = window.text_system();
            let text = system.layout_line(part, size, &[run], None).width;
            let padding = to_px(u(2.0 * PADDING), window) + px(2.0);
            (text + padding).max(to_px(u(SIDE), window))
        });
        let gaps = self.parts.len().saturating_sub(1) as f32;
        widths.fold(to_px(u(GAP), window) * gaps, |sum, width| sum + width)
    }

    /// Goes on in another line where there is no room for all of them, in the middle of it.
    pub fn wrap(mut self) -> Self {
        self.wraps = true;
        self
    }
}

impl RenderOnce for Keycaps {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if (self.builtin).is_some_and(|keys| builtin_keys::is_taken_at(keys, self.place, cx)) {
            // Without a gap around it, either.
            return div().hidden();
        }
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
            .gap(u(GAP))
            .children(self.parts.into_iter().map(|part| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .h(u(SIDE))
                    .min_w(u(SIDE))
                    .px(u(PADDING))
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
