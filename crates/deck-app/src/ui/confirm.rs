use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::*;
use std::rc::Rc;

/// Asks before something is lost for good, such as a file, a conversation or a device. What the
/// application can bring back is removed without a question, with an [`UndoBar`](super::UndoBar).
///
/// `ok` names what happens, such as "Delete board"; its button has the color of danger.
pub fn confirm(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    ok: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(&mut Window, &mut App) + 'static,
) {
    let (title, text, ok) = (title.into(), text.into(), ok.into());
    let done = Rc::new(done);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let done = done.clone();
        dialog
            .confirm()
            .title(title.clone())
            .description(text.clone())
            .ok_text(ok.clone())
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("Cancel")
            .on_ok(move |_, window, cx| {
                done(window, cx);
                true
            })
    });
}
