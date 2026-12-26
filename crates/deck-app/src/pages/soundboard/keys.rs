//! The shortcuts of the soundboard as a whole. Those of single sounds are in their details.

use super::SoundboardPage;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{ShortcutField, icon};
use deck_core::command::CommandId;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::*;

/// The command that stops every sound.
pub(super) const STOP_ALL: &str = "soundboard.stop_all";

/// What can have a shortcut here, with its command.
const EVERY: [(&str, &str); 3] = [
    ("Stop all sounds", STOP_ALL),
    ("Next board", "soundboard.board.next"),
    ("Previous board", "soundboard.board.previous"),
];

/// The fields that record them, which are the shortcuts of commands: the Shortcuts page shows the
/// same ones.
pub(super) struct BoardKeys([Entity<ShortcutField>; 3]);

impl BoardKeys {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self(EVERY.map(|(title, command)| {
            ShortcutField::for_command(title, CommandId::new(command), window, cx)
        }))
    }
}

impl SoundboardPage {
    /// The button that has them behind it.
    pub(super) fn render_keys_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let fields = self.keys.0.clone();
        let quiet = cx.tokens().text_secondary;
        Popover::new("board-keys")
            .anchor(Anchor::TopRight)
            .trigger(
                Button::new("board-keys-button")
                    .ghost()
                    .small()
                    .icon(icon("keyboard", 16.0, quiet))
                    .tooltip("Shortcuts for stopping sounds and changing boards")
                    .accessibility_label("Shortcuts for stopping sounds and changing boards"),
            )
            .content(move |_, _, cx| {
                let tokens = cx.tokens();
                let rows = EVERY.iter().zip(&fields).map(|((title, command), field)| {
                    div()
                        .id(*command)
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(u(16.0))
                        .min_h(u(40.0))
                        .text_color(tokens.text)
                        .child(*title)
                        .child(field.clone())
                });
                div()
                    .w(u(336.0))
                    .text_size(u(text::BODY))
                    .flex()
                    .flex_col()
                    .children(rows)
                    .child(
                        div()
                            .pt(u(8.0))
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_tertiary)
                            .child(
                                "They work in every program. A sound has its own in its details.",
                            ),
                    )
            })
    }
}
