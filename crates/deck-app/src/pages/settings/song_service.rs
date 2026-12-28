//! Whether songs may be recognized through Shazam: the answer to the question, and how to change it.
//!
//! There is no switch, as a yes needs the text that says who gets what. The button opens the same question
//! as the first recognition.
//!
//! [`SongCredits`] is below it: who has no part in this app, where the method comes from, and where the full notice
//! is for the program that runs.

use crate::services::notices::{self, Notice};
use crate::services::{Request, Services, songs};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::Named as _;
use deck_songs::service::QUESTION_VERSION;
use deck_songs::{NOTICE_FILE, NOTICE_IN_PACKAGE, NOTICE_SUMMARY};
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

/// The notice about Shazam and the credits, in short.
pub(super) struct SongCredits {
    /// The full notice, if this copy of the program has it.
    notice: Option<Notice>,
}

impl SongCredits {
    pub(super) fn new() -> Self {
        Self {
            notice: notices::find(NOTICE_IN_PACKAGE, NOTICE_FILE),
        }
    }

    /// Opens the folder of the notices, away from the main thread, because that starts a program.
    fn open_folder(&self, cx: &App) {
        let Some(notice) = self.notice.clone() else {
            return;
        };
        let services = Services::global(cx).clone();
        let job = cx.background_spawn(async move {
            if let Err(error) = services.finder.opener().open_path(notice.folder()) {
                (services.notify).error("The folder was not opened", error);
            }
        });
        job.detach();
    }

    /// Where the full notice is, and the way there.
    fn render_place(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let place = match &self.notice {
            Some(notice) => format!("Full notice: {}", notice.shown),
            None => format!(
                "Full notice: {NOTICE_IN_PACKAGE} in the folder \u{201c}licenses\u{201d} of every package. It did \
                 not come along with this copy."
            ),
        };
        let place = SharedString::from(place);
        let button = self.notice.is_some().then(|| {
            Button::new("song-notice-folder")
                .outline()
                .small()
                .named("Open folder")
                .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx)))
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(12.0))
            .gap_y(u(8.0))
            .child(
                div()
                    .id("song-notice")
                    .role(Role::Label)
                    .aria_label(place.clone())
                    .test_support()
                    .min_w_0()
                    .child(place),
            )
            .children(button)
    }
}

impl Render for SongCredits {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let paragraphs = NOTICE_SUMMARY.split("\n\n").enumerate();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(cx.tokens().text_tertiary)
            .children(paragraphs.map(|(index, paragraph)| {
                div()
                    .id(("song-credits", index))
                    .role(Role::Label)
                    .aria_label(paragraph)
                    .test_support()
                    .child(paragraph)
            }))
            .child(self.render_place(cx))
    }
}
