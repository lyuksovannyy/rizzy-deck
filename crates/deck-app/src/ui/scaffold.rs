use super::Segmented;
use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::base::TestSupportExt as _;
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
    views: Option<Segmented>,
    toolbar: Option<AnyElement>,
    about: Option<SharedString>,
    content: Option<AnyElement>,
}

impl PageScaffold {
    /// A page with a title.
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            long_title: false,
            actions: Vec::new(),
            views: None,
            toolbar: None,
            about: None,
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

    /// The choice between the views of the page. It is always at the left of the row under the
    /// header, so that the right end of the header is for actions on every page.
    pub fn views(mut self, views: Segmented) -> Self {
        self.views = Some(views);
        self
    }

    /// A second row under the header, for controls that need the width.
    pub fn toolbar(mut self, toolbar: impl IntoElement) -> Self {
        self.toolbar = Some(toolbar.into_any_element());
        self
    }

    /// One line below that row, about what is chosen in it.
    pub fn about(mut self, about: impl Into<SharedString>) -> Self {
        self.about = Some(about.into());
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
            .when(self.views.is_some() || self.toolbar.is_some(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(u(12.0))
                        .gap_y(u(8.0))
                        .px(u(20.0))
                        .pb(u(12.0))
                        .children(self.views)
                        .children(self.toolbar.map(|toolbar| {
                            div()
                                .flex_grow_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .child(toolbar)
                        })),
                )
            })
            .children(self.about.map(|about| {
                div()
                    .id("page-about")
                    .role(Role::Label)
                    .aria_label(about.clone())
                    .test_support()
                    .flex_none()
                    .px(u(20.0))
                    // Closer to the row that it is about than to what follows.
                    .mt(u(-4.0))
                    .pb(u(12.0))
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_secondary)
                    .child(about)
            }))
            .child(div().h(px(1.0)).flex_none().bg(tokens.separator))
            .child(div().flex_1().min_h_0().children(self.content))
    }
}
