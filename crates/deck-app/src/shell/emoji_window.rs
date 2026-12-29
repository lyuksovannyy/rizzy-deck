//! The window around the emoji picker: the same kind of window as the one of the palette, and it goes
//! the same way, with Escape or when it loses the focus.

use super::overlay::stack::Kind;
use super::palette_window::{self, Popup};
use super::{Shell, Slot};
use crate::emoji::{EmojiPicker, EmojiStart, PickerEvent, Place};
use gpui_kit::base::Root;
use gpui_kit::*;

/// The size, in design pixels.
const SIZE: (f32, f32) = (750.0, 480.0);

pub(super) const POPUP: Popup = Popup {
    kind: Kind::Emoji,
    name: "the emoji picker",
    title: "Rizzy Deck emoji picker",
    size: SIZE,
    slot: |shell| &mut shell.emoji,
    build,
    grows: None,
    moves: None,
};

/// Opens the picker, or leads the open one to where `start` says.
pub(super) fn show(start: EmojiStart, cx: &mut App) {
    if let Slot::Open(window) = &cx.global::<Shell>().emoji {
        // Fails when the window is closing already.
        let _ = window.clone().update(cx, |root, window, cx| {
            if let Ok(picker) = root.view().clone().downcast::<EmojiPicker>() {
                picker.update(cx, |picker, cx| picker.begin(&start, window, cx));
            }
        });
    } else {
        cx.global_mut::<Shell>().start = Some(start);
    }
    palette_window::show_popup(POPUP, cx);
}

/// Closes the picker if it is open.
pub(super) fn hide(cx: &mut App) {
    palette_window::hide_popup(POPUP, cx);
}

fn build(window: &mut Window, cx: &mut App) -> Entity<Root> {
    let picker = cx.new(|cx| EmojiPicker::new(Place::Popup, window, cx));
    cx.subscribe(&picker, |_, event, cx| match event {
        PickerEvent::Dismiss => hide(cx),
    })
    .detach();
    let start = cx.global_mut::<Shell>().start.take().unwrap_or_default();
    picker.update(cx, |picker, cx| {
        picker.focus(window, cx);
        picker.begin(&start, window, cx);
    });
    cx.new(|cx| Root::new(picker, window, cx))
}
