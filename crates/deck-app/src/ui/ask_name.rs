use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// Asks for a name in a dialog, and calls `done` with it unless it is empty.
pub fn ask_name(
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    ok: impl Into<SharedString>,
    initial: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let (title, hint, ok) = (title.into(), hint.into(), ok.into());
    let initial = initial.into();
    let field = cx.new(|cx| InputState::new(window, cx).default_value(initial));
    let done = Rc::new(done);
    let finish = {
        let field = field.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let name = field.read(cx).value().trim().to_owned();
            if name.is_empty() {
                return false;
            }
            done(name, window, cx);
            true
        })
    };
    let focused = Cell::new(false);
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        if !focused.replace(true) {
            field.update(cx, |field, cx| field.focus(window, cx));
        }
        let finish = finish.clone();
        dialog
            .title(title.clone())
            .confirm()
            .width(px(360.0))
            .ok_text(ok.clone())
            .cancel_text("Cancel")
            .on_ok(move |_, window, cx| finish(window, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .child(
                        Input::new(&field)
                            .id("name")
                            .aria_label(title.clone())
                            .text_size(u(text::BODY)),
                    )
                    .child(
                        div()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(cx.tokens().text_secondary)
                            .child(hint.clone()),
                    ),
            )
    });
}
