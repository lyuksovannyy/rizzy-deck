//! The window around the clipboard history: the same kind of window as the one of the palette, and it
//! goes the same way, with Escape or when it loses the focus.

use super::palette_window::{self, Popup};
use crate::clipboard::{HistoryEvent, HistoryView, Mode};
use gpui_kit::base::Root;
use gpui_kit::*;

/// The size, in design pixels.
const SIZE: (f32, f32) = (860.0, 540.0);

const POPUP: Popup = Popup {
    name: "the clipboard history",
    title: "Rizzy Deck clipboard history",
    size: SIZE,
    slot: |shell| &mut shell.clipboard,
    build,
};

/// Opens the history unless it is open.
pub(super) fn show(cx: &mut App) {
    // Two popups would take the focus from each other.
    palette_window::hide(cx);
    palette_window::show_popup(POPUP, cx);
}

/// Closes the history if it is open.
pub(super) fn hide(cx: &mut App) {
    palette_window::hide_popup(POPUP, cx);
}

fn build(window: &mut Window, cx: &mut App) -> Entity<Root> {
    let view = cx.new(|cx| HistoryView::new(Mode::Popup, window, cx));
    cx.subscribe(&view, |_, event, cx| match event {
        HistoryEvent::Dismiss => hide(cx),
    })
    .detach();
    view.update(cx, |view, cx| view.focus(window, cx));
    cx.new(|cx| Root::new(view, window, cx))
}
