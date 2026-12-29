//! The window that looks for a code in front of a camera: the same kind of window as the one of the palette,
//! and it goes the same way, with Escape or when it loses the focus. The camera is off as soon as it is gone.

use super::overlay::stack::Kind;
use super::palette_window::{self, Popup};
use super::scan_window;
use crate::scan::{CameraEvent, CameraView};
use gpui_kit::base::Root;
use gpui_kit::*;

/// The size, in design pixels: a picture of 16:9, and what is above and below it.
const SIZE: (f32, f32) = (640.0, 450.0);

pub(super) const POPUP: Popup = Popup {
    kind: Kind::Camera,
    name: "the camera window",
    title: "Rizzy Deck code scanner",
    size: SIZE,
    slot: |shell| &mut shell.camera,
    build,
    grows: None,
    moves: None,
};

/// Opens the window, and the camera with it.
pub fn show_camera(cx: &mut App) {
    palette_window::show_popup(POPUP, cx);
}

/// Closes the window if it is open.
pub(super) fn hide(cx: &mut App) {
    palette_window::hide_popup(POPUP, cx);
}

fn build(window: &mut Window, cx: &mut App) -> Entity<Root> {
    let view = cx.new(CameraView::new);
    cx.subscribe(&view, |_, event, cx| match event {
        CameraEvent::Dismiss => hide(cx),
        // It takes the place of this window.
        CameraEvent::Found(session) => scan_window::show_scan((**session).clone(), cx),
    })
    .detach();
    view.update(cx, |view, cx| view.focus(window, cx));
    cx.new(|cx| Root::new(view, window, cx))
}
