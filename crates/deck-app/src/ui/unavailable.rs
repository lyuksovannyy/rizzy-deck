use super::{EmptyState, Named as _};
use crate::services::{Request, Services};
use crate::theme::{ActiveTokens as _, text, u};
use deck_core::APP_NAME;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// What a page shows when what it needs does not run: what is wrong, how to fix it, and the way to
/// try again.
///
/// Closing the window leaves the application running in the tray, so "start it again" is a button
/// here and never only a text.
#[derive(IntoElement)]
pub struct Unavailable {
    title: SharedString,
    problem: SharedString,
    fix: Option<SharedString>,
    detail: Option<SharedString>,
    actions: Vec<AnyElement>,
}

impl Unavailable {
    /// The state with a title and a sentence that says what is wrong.
    pub fn new(title: impl Into<SharedString>, problem: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            problem: problem.into(),
            fix: None,
            detail: None,
            actions: Vec::new(),
        }
    }

    /// How to put it right, if that is known.
    pub fn fix(mut self, fix: Option<impl Into<SharedString>>) -> Self {
        self.fix = fix.map(Into::into);
        self
    }

    /// The error in the words of the system, below everything.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A button that helps, before the one that restarts.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// Everything it says, for a page that names itself with it.
    pub fn words(&self) -> SharedString {
        let mut words = format!("{} {}", self.title, self.problem);
        for more in [&self.fix, &self.detail].into_iter().flatten() {
            words.push(' ');
            words.push_str(more);
        }
        words.into()
    }
}

impl RenderOnce for Unavailable {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        let words = self.words();
        let text = match &self.fix {
            Some(fix) => format!("{}\n{fix}", self.problem),
            None => self.problem.to_string(),
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(u(8.0))
            .children(self.actions)
            .child(
                Button::new("restart")
                    .outline()
                    .named(format!("Restart {APP_NAME}"))
                    .on_click(|_, _, cx| Services::global(cx).request(Request::Restart)),
            );
        let below = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(u(16.0))
            .child(buttons)
            .when_some(self.detail, |this, detail| {
                this.child(
                    div()
                        .max_w(u(480.0))
                        .text_center()
                        .text_size(u(text::SMALL))
                        .line_height(u(16.0))
                        .text_color(tokens.text_tertiary)
                        .child(detail),
                )
            });
        div()
            .id("unavailable")
            .role(Role::Alert)
            .aria_label(words)
            .test_support()
            .size_full()
            .child(
                EmptyState::new("triangle-alert", self.title, text.trim().to_owned()).action(below),
            )
    }
}
