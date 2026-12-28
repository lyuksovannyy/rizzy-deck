//! Whether songs may be recognized through Shazam: the answer to the question, and how to change it.
//!
//! There is no switch, as a yes needs the text that says who gets what. The button opens the same question
//! as the first recognition.
//!
//! The short notice about where the method comes from (`crates/deck-songs/data/NOTICE.txt`) belongs below
//! this, once there is one.

use crate::services::{Request, Services, songs};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::Named as _;
use deck_songs::service::QUESTION_VERSION;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::*;

/// The state and the button.
pub(super) struct SongService;

impl SongService {
    fn withdraw(cx: &App) {
        let store = &Services::global(cx).settings;
        let changed = songs::change(store, |songs| songs.answer(QUESTION_VERSION, false));
        if let Err(error) = changed {
            let notify = &Services::global(cx).notify;
            notify.error("The setting was not changed", error);
        }
    }
}

impl Render for SongService {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_allowed = Services::global(cx).songs.is_allowed();
        let state = match is_allowed {
            true => "Shazam (unofficial) \u{b7} Allowed",
            false => "Shazam (unofficial) \u{b7} Not allowed",
        };
        let button = Button::new("song-service").outline().small();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(u(12.0))
            .child(
                div()
                    .id("song-service-state")
                    .role(Role::Label)
                    .aria_label(state)
                    .test_support()
                    .text_color(cx.tokens().text_secondary)
                    .child(state),
            )
            .child(match is_allowed {
                true => button
                    .named("Withdraw")
                    .on_click(|_, _, cx| Self::withdraw(cx)),
                // The question says the rest.
                false => button.named("Allow\u{2026}").on_click(|_, _, cx| {
                    Services::global(cx).request(Request::AskAboutSongs);
                }),
            })
    }
}
