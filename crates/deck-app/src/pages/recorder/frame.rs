//! Where the parts of the pages Recorder and Media stand: a list at the left with something beside it, and notes
//! above that.

use crate::theme::{ActiveTokens as _, to_px, u};
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// The width of the column at the left.
pub const PANEL_WIDTH: f32 = 288.0;
/// Space around the notes above a page.
const GAP: f32 = 12.0;

/// Draws a [`Section`].
pub type RenderSection<P> = fn(&mut P, &mut Window, &mut Context<P>) -> AnyElement;

/// A part of a page that is drawn when the page changes, but not for every picture that moves on it.
pub struct Section<P> {
    page: WeakEntity<P>,
    render: RenderSection<P>,
    renders: usize,
}

impl<P: 'static> Section<P> {
    pub fn new(page: &Entity<P>, render: RenderSection<P>, cx: &mut Context<Self>) -> Self {
        cx.observe(page, |_, _, cx| cx.notify()).detach();
        Self {
            page: page.downgrade(),
            render,
            renders: 0,
        }
    }

    pub fn renders(&self) -> usize {
        self.renders
    }
}

impl<P: 'static> Render for Section<P> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let render = self.render;
        self.page
            .update(cx, |page, cx| render(page, window, cx))
            // The page is gone, and this with the next picture.
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// The list at the left, and what it is about beside it.
pub fn beside_list(list: impl IntoElement, main: AnyElement, cx: &App) -> AnyElement {
    div()
        .size_full()
        .flex()
        .child(
            div()
                .id("left-column")
                .test_support()
                .w(u(PANEL_WIDTH))
                .h_full()
                .flex_none()
                .child(list),
        )
        .child(
            div()
                .w(px(1.0))
                .h_full()
                .flex_none()
                .bg(cx.tokens().separator),
        )
        .child(
            div()
                .id("main-area")
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .child(main),
        )
        .into_any_element()
}

/// What is wrong, and a part of the page below it. `room` gets the height of that part in design pixels, and the page
/// is drawn again when it changes.
pub fn below_banners<P: 'static>(
    banners: Option<AnyElement>,
    content: AnyElement,
    room: &Rc<Cell<f32>>,
    cx: &Context<P>,
) -> AnyElement {
    let room = room.clone();
    let page = cx.weak_entity();
    div()
        .size_full()
        .flex()
        .flex_col()
        .children(banners)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .relative()
                .on_prepaint(move |bounds, window, _| {
                    let unit = f32::from(to_px(u(1.0), window));
                    let height = f32::from(bounds.size.height) / unit;
                    if (room.replace(height) - height).abs() > 0.5 {
                        let page = page.clone();
                        window.on_next_frame(move |_, cx| {
                            // Fails when the page is gone.
                            let _ = page.update(cx, |_, cx| cx.notify());
                        });
                    }
                })
                .child(content),
        )
        .into_any_element()
}

/// The notes above a page, if there are any. With `is_beside` the page is below them at the same time, and gets at
/// least half of the room.
pub fn banners(notes: Vec<AnyElement>, is_beside: bool, cx: &App) -> Option<AnyElement> {
    (!notes.is_empty()).then(|| {
        div()
            .id("banners")
            .flex_none()
            .when(is_beside, |this| {
                this.max_h(relative(0.5)).overflow_y_scroll()
            })
            .flex()
            .flex_col()
            .gap(u(8.0))
            .px(u(GAP))
            .py(u(8.0))
            .border_b_1()
            .border_color(cx.tokens().separator)
            .children(notes)
            .into_any_element()
    })
}
