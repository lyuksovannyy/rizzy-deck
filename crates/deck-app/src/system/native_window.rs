//! Window details that GPUI has no option for.
//!
//! On Linux GPUI draws the rounded corners and shadow of client-decorated windows itself, and asks
//! Wayland to blur what is inside them. KWin 6.8 moves that area of a normal window by the width of
//! the shadow, so the upper and left 20 px of the main window are translucent without a blur; the
//! palette, a layer, is not affected. Nothing here can move it back: GPUI computes the area.
//!
//! Windows and macOS blur the whole window rectangle, so the borderless
//! palette asks the system for round corners there. Not run on Windows or macOS yet.

use gpui_kit::Window;

/// Rounds the corners of a borderless window where the system does that. `radius` is in points;
/// Windows has one radius of its own.
#[allow(unused_variables)]
pub fn round_corners(window: &Window, radius: f32) {
    #[cfg(windows)]
    round_corners_windows(window);
    #[cfg(target_os = "macos")]
    round_corners_macos(window, radius);
}

#[cfg(windows)]
fn round_corners_windows(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };

    let Ok(RawWindowHandle::Win32(handle)) =
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    else {
        return;
    };
    let preference = DWMWCP_ROUND;
    // SAFETY: the handle is of a live window, and the attribute takes one value of this type.
    let result = unsafe {
        DwmSetWindowAttribute(
            handle.hwnd.get() as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const preference).cast(),
            size_of_val(&preference) as u32,
        )
    };
    if result < 0 {
        // Windows 10 has no round corners.
        log::debug!("no round corners: {result:#x}");
    }
}

#[cfg(target_os = "macos")]
fn round_corners_macos(window: &Window, radius: f32) {
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(RawWindowHandle::AppKit(handle)) =
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    else {
        return;
    };
    // SAFETY: GPUI's window owns this view and is borrowed for the call, which is on the main
    // thread, as every use of a GPUI window is.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    // The content view holds both the blur and GPUI's view.
    let Some(content) = view.window().and_then(|window| window.contentView()) else {
        return;
    };
    content.setWantsLayer(true);
    if let Some(layer) = content.layer() {
        layer.setCornerRadius(f64::from(radius));
        layer.setMasksToBounds(true);
    }
}
