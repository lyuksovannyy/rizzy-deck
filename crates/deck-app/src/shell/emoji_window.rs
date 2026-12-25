//! The window around the emoji picker: the same kind as the [palette's](super::palette_window), and
//! it goes the same way, with Escape or when it loses the focus.

use super::palette_window::{bring_to_front, close, popup_options, window_kinds};
use super::{Shell, Slot};
use crate::emoji::{EmojiPicker, EmojiStart, PickerEvent, Place};
use crate::system::{foreground, native_window};
use crate::theme::{self, radius};
use gpui_kit::base::Root;
use gpui_kit::*;

/// The size of the picker, in design pixels.
const SIZE: (f32, f32) = (750.0, 480.0);

/// Opens the picker, or leads the open one to where `start` says.
pub(super) fn show(start: EmojiStart, cx: &mut App) {
    foreground::claim();
    match &cx.global::<Shell>().emoji {
        Slot::Closed => {}
        Slot::Opening => return,
        Slot::Open(window) => {
            // Fails when the window is closing already.
            let _ = window.clone().update(cx, |root, window, cx| {
                window.activate_window();
                if let Ok(picker) = root.view().clone().downcast::<EmojiPicker>() {
                    picker.update(cx, |picker, cx| picker.begin(&start, window, cx));
                }
            });
            return;
        }
    }
    cx.global_mut::<Shell>().emoji = Slot::Opening;
    cx.spawn(async move |cx| {
        let kinds = cx.update(|cx| window_kinds(cx));
        for kind in kinds {
            let opened = cx.update(|cx| open(kind.clone(), start.clone(), cx)).await;
            match opened {
                Ok(window) => {
                    cx.update(|cx| {
                        let slot = &mut cx.global_mut::<Shell>().emoji;
                        if matches!(slot, Slot::Opening) {
                            *slot = Slot::Open(window);
                            bring_to_front(window, |shell| &shell.emoji, hide, cx);
                        } else {
                            // Asked to hide while it was opening.
                            close(window, cx);
                        }
                    });
                    return;
                }
                Err(error) => log::warn!("the emoji picker did not open as {kind:?}: {error:#}"),
            }
        }
        cx.update(|cx| cx.global_mut::<Shell>().emoji = Slot::Closed);
    })
    .detach();
}

/// Closes the picker if it is open.
pub(super) fn hide(cx: &mut App) {
    let slot = std::mem::replace(&mut cx.global_mut::<Shell>().emoji, Slot::Closed);
    if let Slot::Open(window) = slot {
        close(window, cx);
    }
}

fn open(kind: WindowKind, start: EmojiStart, cx: &mut App) -> Task<Result<WindowHandle<Root>>> {
    let options = popup_options(kind, SIZE, cx);
    cx.open_window(options, move |window, cx| {
        window.set_window_title("Rizzy Deck emoji picker");
        native_window::round_corners(window, radius::PANEL);
        theme::follow_system(window);
        let picker = cx.new(|cx| EmojiPicker::new(Place::Popup, window, cx));
        cx.subscribe(&picker, |_, event, cx| match event {
            PickerEvent::Dismiss => hide(cx),
        })
        .detach();
        picker.update(cx, |picker, cx| {
            picker.focus(window, cx);
            picker.begin(&start, window, cx);
            // The first change is the window getting the focus.
            cx.observe_window_activation(window, |_, window, cx| {
                if !window.is_window_active() {
                    log::debug!("the emoji picker lost the focus");
                    cx.defer(hide);
                }
            })
            .detach();
        });
        window.on_window_should_close(cx, |_, cx| {
            cx.defer(hide);
            false
        });
        cx.new(|cx| Root::new(picker, window, cx))
    })
}
