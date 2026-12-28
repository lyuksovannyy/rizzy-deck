//! Window details that GPUI has no option for.
//!
//! On Linux the application draws the rounded corners and the shadow of its windows itself; see
//! [`crate::theme::Frame`] for those and `system::blur` for the blur behind them.
//!
//! Windows and macOS blur the whole window rectangle, so the borderless
//! palette asks the system for round corners there. Not run on Windows or macOS yet.

use gpui_kit::{App, Window};

/// Rounds the corners of a borderless window where the system does that. `radius` is in points;
/// Windows has one radius of its own.
#[allow(unused_variables)]
pub fn round_corners(window: &Window, radius: f32) {
    #[cfg(windows)]
    round_corners_windows(window);
    #[cfg(target_os = "macos")]
    round_corners_macos(window, radius);
}

/// Keeps a window from ever becoming the active one, on systems where not asking for the focus is
/// not enough: on Windows a click would activate it. With `is_click_through`, clicks go to what is
/// behind it.
///
/// On macOS GPUI's popups are panels that do not activate the application, and on X11 they bypass
/// the window manager. On Wayland the kind of the window decides.
#[allow(unused_variables)]
pub fn never_activate(window: &Window, is_click_through: bool) {
    #[cfg(windows)]
    never_activate_windows(window, is_click_through);
}

/// Keeps a window that opened as a popup above the others also when it does not have the focus, as far as the
/// kind of the window does not do that by itself.
///
/// - Wayland: a layer is above every window. A normal window cannot ask for it.
/// - X11: the window manager is asked with `_NET_WM_STATE_ABOVE`. It may not do it.
/// - Windows: a popup has `WS_EX_TOPMOST`.
/// - macOS: a popup has a level above normal windows, but a panel hides when its application is no longer the
///   active one, unless told otherwise.
#[allow(unused_variables)]
pub fn keep_above(window: &Window, cx: &App) {
    #[cfg(target_os = "linux")]
    if cx.compositor_name() == "X11"
        && let Err(error) = keep_above_x11(window)
    {
        log::warn!("a window does not stay above the others: {error}");
    }
    #[cfg(target_os = "macos")]
    if let Some(window) = window_macos(window) {
        window.setHidesOnDeactivate(false);
    }
}

#[cfg(target_os = "linux")]
fn keep_above_x11(window: &Window) -> Result<(), Box<dyn std::error::Error>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt as _, EventMask};
    use x11rb::wrapper::ConnectionExt as _;

    /// What the window managers read in the message, by the EWMH.
    const ADD: u32 = 1;
    const FROM_APPLICATION: u32 = 1;

    let id = match HasWindowHandle::window_handle(window)?.as_raw() {
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window)?,
        _ => return Err("it is not a window of X11".into()),
    };
    let (connection, screen) = x11rb::connect(None)?;
    let atom = |name: &str| connection.intern_atom(false, name.as_bytes());
    let (state, above) = (atom("_NET_WM_STATE")?, atom("_NET_WM_STATE_ABOVE")?);
    let (state, above) = (state.reply()?.atom, above.reply()?.atom);
    let data = [ADD, above, 0, FROM_APPLICATION, 0];
    let message = ClientMessageEvent::new(32, id, state, data);
    let root = connection.setup().roots[screen].root;
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    connection.send_event(false, root, mask, message)?.check()?;
    // The connection closes after this.
    connection.sync()?;
    Ok(())
}

#[cfg(windows)]
fn never_activate_windows(window: &Window, is_click_through: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
    };

    let Ok(RawWindowHandle::Win32(handle)) =
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    else {
        return;
    };
    let mut wanted = WS_EX_NOACTIVATE;
    if is_click_through {
        wanted |= WS_EX_TRANSPARENT;
    }
    let handle = handle.hwnd.get() as _;
    // SAFETY: the handle is of a live window of this thread, and only flags are added.
    unsafe {
        let style = GetWindowLongPtrW(handle, GWL_EXSTYLE);
        SetWindowLongPtrW(handle, GWL_EXSTYLE, style | wanted as isize);
    }
}

/// How many of the desktop's units a pixel of GPUI has at this position. Windows counts the desktop
/// in physical pixels and every screen has a scale of its own; macOS counts as GPUI does.
///
/// On X11 the one scale there is cannot be asked for without a window, so this is 1 there.
#[allow(unused_variables)]
pub fn desktop_scale(x: f64, y: f64) -> f64 {
    #[cfg(windows)]
    return desktop_scale_windows(x, y);
    #[cfg(not(windows))]
    1.0
}

#[cfg(windows)]
fn desktop_scale_windows(x: f64, y: f64) -> f64 {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    let at = POINT {
        x: x as i32,
        y: y as i32,
    };
    let (mut across, mut down) = (0, 0);
    // SAFETY: the nearest monitor always exists, and the two numbers outlive the call.
    let result = unsafe {
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut across, &raw mut down)
    };
    if result < 0 || across == 0 {
        return 1.0;
    }
    f64::from(across) / 96.0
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

/// The window of AppKit.
#[cfg(target_os = "macos")]
fn window_macos(window: &Window) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(RawWindowHandle::AppKit(handle)) =
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    else {
        return None;
    };
    // SAFETY: GPUI's window owns this view and is borrowed for the call, which is on the main
    // thread, as every use of a GPUI window is.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    view.window()
}

#[cfg(target_os = "macos")]
fn round_corners_macos(window: &Window, radius: f32) {
    // The content view holds both the blur and GPUI's view.
    let Some(content) = window_macos(window).and_then(|window| window.contentView()) else {
        return;
    };
    content.setWantsLayer(true);
    if let Some(layer) = content.layer() {
        layer.setCornerRadius(f64::from(radius));
        layer.setMasksToBounds(true);
    }
}
