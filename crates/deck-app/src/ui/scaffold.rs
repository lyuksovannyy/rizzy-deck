use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The frame every page is built in: a header with the title, slots for controls, and the content
/// below.
///
/// The content fills the page and scrolls on its own if it needs to.
#[derive(IntoElement)]
pub struct PageScaffold {
    title: SharedString,
    long_title: bool,
    actions: Vec<AnyElement>,
    toolbar: Option<AnyElement>,
    content: Option<AnyElement>,
}

impl PageScaffold {
    /// A page with a title.
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            long_title: false,
            actions: Vec::new(),
            toolbar: None,
            content: None,
        }
    }

    /// Cuts the title where there is no room for it. For one the user wrote.
    pub fn long_title(mut self) -> Self {
        self.long_title = true;
        self
    }

    /// Adds a control at the right end of the header, such as a search field or the page's main
    /// button.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// A second row under the header, for controls that need the width.
    pub fn toolbar(mut self, toolbar: impl IntoElement) -> Self {
        self.toolbar = Some(toolbar.into_any_element());
        self
    }

    /// What the page is about.
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }
}

impl RenderOnce for PageScaffold {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(52.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .px(u(20.0))
                    .child(
                        div()
                            .flex_grow_1()
                            .map(|this| {
                                if self.long_title {
                                    this.flex_basis(px(0.0)).min_w_0().truncate()
                                } else {
                                    this.flex_shrink_0()
                                }
                            })
                            .text_size(u(text::TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text)
                            .child(self.title),
                    )
                    .children(self.actions),
            )
            .when_some(self.toolbar, |this, toolbar| {
                this.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .px(u(20.0))
                        .pb(u(12.0))
                        .child(toolbar),
                )
            })
            .child(div().h(px(1.0)).flex_none().bg(tokens.separator))
            .child(div().flex_1().min_h_0().children(self.content))
    }
}
