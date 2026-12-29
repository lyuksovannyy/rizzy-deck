//! Window details that GPUI has no option for.
//!
//! On Linux the application draws the rounded corners and the shadow of its windows itself; see
//! [`crate::theme::Frame`] for those and `system::blur` for the blur behind them.
//!
//! Windows and macOS blur the whole window rectangle, so the borderless
//! palette asks the system for round corners there. Not run on Windows or macOS yet.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use gpui_kit::size;
use gpui_kit::{App, Bounds, Pixels, Point, Window};
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
use gpui_kit::{point, px};

/// The part of a screen that panels and docks leave free, in the units of the desktop with y downwards.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenArea {
    /// What the system calls it, the same after a restart.
    pub name: String,
    pub area: Bounds<Pixels>,
}

/// Where a window is, in the units of the desktop: physical pixels on Windows and X11, points on macOS.
#[derive(Debug, Clone, PartialEq)]
pub struct OnDesktop {
    pub screens: Vec<ScreenArea>,
    /// With the shadow that the application draws.
    pub window: Bounds<Pixels>,
    /// How many units a pixel of GPUI has.
    pub scale: f32,
}

/// Where this window is. `None` on Wayland, which does not tell. Not run on Windows and macOS yet.
#[allow(unused_variables)]
pub fn on_desktop(window: &Window) -> Option<OnDesktop> {
    #[cfg(target_os = "linux")]
    return x11::on_desktop(window);
    #[cfg(windows)]
    return on_desktop_windows(window);
    #[cfg(target_os = "macos")]
    return on_desktop_macos(window);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    None
}

/// Moves a window to where [`on_desktop`] can say that it is. Not run on Windows and macOS yet.
#[allow(unused_variables)]
pub fn move_to(window: &Window, corner: Point<Pixels>) {
    #[cfg(target_os = "linux")]
    x11::move_to(window, corner);
    #[cfg(windows)]
    move_to_windows(window, corner);
    #[cfg(target_os = "macos")]
    if let Some(window) = window_macos(window) {
        let corner = objc2_foundation::NSPoint::new(corner.x.into(), -f64::from(corner.y));
        window.setFrameTopLeftPoint(corner);
    }
}

/// Lets the user move a window with the button of the mouse that they hold, by the system's own means. Not run on
/// Windows, macOS and X11 yet.
pub fn start_move(window: &Window) {
    #[cfg(not(windows))]
    window.start_window_move();
    // GPUI has it for the other systems only.
    #[cfg(windows)]
    start_move_windows(window);
}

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
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt as _, EventMask};
    use x11rb::wrapper::ConnectionExt as _;

    /// What the window managers read in the message, by the EWMH.
    const ADD: u32 = 1;
    const FROM_APPLICATION: u32 = 1;

    let id = x11::id(window).ok_or("it is not a window of X11")?;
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

#[cfg(target_os = "linux")]
mod x11 {
    use super::{OnDesktop, ScreenArea, point, px, size};
    use gpui_kit::{Bounds, Pixels, Point, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt as _};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    type Failed = Box<dyn std::error::Error>;

    pub fn id(window: &Window) -> Option<u32> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
            RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
            _ => None,
        }
    }

    fn bounds(x: i32, y: i32, width: u32, height: u32) -> Bounds<Pixels> {
        let length = |length: i32| px(length as f32);
        let corner = point(length(x), length(y));
        Bounds::new(corner, size(px(width as f32), px(height as f32)))
    }

    pub fn on_desktop(window: &Window) -> Option<OnDesktop> {
        let id = id(window)?;
        ask(id, window.scale_factor())
            .inspect_err(|error| log::warn!("where a window is, is not known: {error}"))
            .ok()
    }

    fn ask(id: u32, scale: f32) -> Result<OnDesktop, Failed> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let geometry = connection.get_geometry(id)?.reply()?;
        let corner = connection.translate_coordinates(id, root, 0, 0)?.reply()?;
        let free = work_area(&connection, root)?;
        let monitors = connection.randr_get_monitors(root, true)?.reply()?.monitors;
        let mut screens = Vec::new();
        for monitor in monitors {
            let name = connection.get_atom_name(monitor.name)?.reply()?.name;
            let (width, height) = (monitor.width.into(), monitor.height.into());
            let whole = bounds(monitor.x.into(), monitor.y.into(), width, height);
            let area = free.map_or(whole, |free| free.intersect(&whole));
            screens.push(ScreenArea {
                name: String::from_utf8_lossy(&name).into_owned(),
                area: if area.is_empty() { whole } else { area },
            });
        }
        let (width, height) = (geometry.width.into(), geometry.height.into());
        Ok(OnDesktop {
            screens,
            window: bounds(corner.dst_x.into(), corner.dst_y.into(), width, height),
            scale,
        })
    }

    /// What the panels leave free of all screens together, by the EWMH. Every desktop has four numbers for it.
    fn work_area(connection: &RustConnection, root: u32) -> Result<Option<Bounds<Pixels>>, Failed> {
        let number = |name: &str, length: u32| -> Result<Vec<u32>, Failed> {
            let atom = connection.intern_atom(false, name.as_bytes())?;
            let atom = atom.reply()?.atom;
            let kind = AtomEnum::CARDINAL;
            let reply = connection.get_property(false, root, atom, kind, 0, length)?;
            Ok(reply.reply()?.value32().into_iter().flatten().collect())
        };
        let desktop = number("_NET_CURRENT_DESKTOP", 1)?.first().copied();
        let areas = number("_NET_WORKAREA", 4 * 64)?;
        let areas = areas.as_chunks::<4>().0;
        let area = areas.get(desktop.unwrap_or(0) as usize).or(areas.first());
        Ok(area.map(|&[x, y, width, height]| bounds(x as i32, y as i32, width, height)))
    }

    pub fn move_to(window: &Window, corner: Point<Pixels>) {
        let Some(id) = id(window) else {
            return;
        };
        let ask = || -> Result<(), Failed> {
            let (connection, _) = x11rb::connect(None)?;
            let whole = |length: Pixels| f32::from(length).round() as i32;
            let place = ConfigureWindowAux::new()
                .x(whole(corner.x))
                .y(whole(corner.y));
            connection.configure_window(id, &place)?.check()?;
            connection.sync()?;
            Ok(())
        };
        if let Err(error) = ask() {
            log::warn!("a window was not moved: {error}");
        }
    }
}

#[cfg(windows)]
fn handle_windows(window: &Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as _),
        _ => None,
    }
}

#[cfg(windows)]
fn on_desktop_windows(window: &Window) -> Option<OnDesktop> {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    use windows_sys::core::BOOL;

    fn bounds(rect: RECT) -> Bounds<Pixels> {
        let at = |x: i32, y: i32| point(px(x as f32), px(y as f32));
        Bounds::from_corners(at(rect.left, rect.top), at(rect.right, rect.bottom))
    }

    unsafe extern "system" fn found(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        screens: LPARAM,
    ) -> BOOL {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: Windows gives the handle of a monitor, and `info` has the size that it says.
        if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) } != 0 {
            let name = info.szDevice.iter().copied().take_while(|unit| *unit != 0);
            let name: Vec<u16> = name.collect();
            // SAFETY: this is the list that the call below passes on. It outlives that call, which calls this
            // function on its own thread, and nothing else uses the list meanwhile.
            let screens = unsafe { &mut *(screens as *mut Vec<ScreenArea>) };
            screens.push(ScreenArea {
                name: String::from_utf16_lossy(&name),
                area: bounds(info.monitorInfo.rcWork),
            });
        }
        1
    }

    let handle = handle_windows(window)?;
    let mut rect = RECT::default();
    let mut screens: Vec<ScreenArea> = Vec::new();
    // SAFETY: the handle is of a live window, `rect` and `screens` outlive the calls, and `found` takes the last
    // argument as what it is.
    let is_known = unsafe {
        GetWindowRect(handle, &raw mut rect) != 0
            && EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(found),
                (&raw mut screens) as LPARAM,
            ) != 0
    };
    is_known.then(|| OnDesktop {
        screens,
        window: bounds(rect),
        scale: window.scale_factor(),
    })
}

#[cfg(windows)]
fn move_to_windows(window: &Window, corner: Point<Pixels>) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };

    let Some(handle) = handle_windows(window) else {
        return;
    };
    let whole = |length: Pixels| f32::from(length).round() as i32;
    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    // SAFETY: the handle is of a live window, and the flags leave out the window that is not given.
    let is_moved = unsafe {
        let (x, y) = (whole(corner.x), whole(corner.y));
        SetWindowPos(handle, std::ptr::null_mut(), x, y, 0, 0, flags)
    };
    if is_moved == 0 {
        log::warn!("a window was not moved");
    }
}

/// As if the user held the title of the window.
#[cfg(windows)]
fn start_move_windows(window: &Window) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HTCAPTION, PostMessageW, SC_MOVE, WM_SYSCOMMAND,
    };

    let Some(handle) = handle_windows(window) else {
        return;
    };
    // SAFETY: the handle is of a live window of this thread, and the message has no pointers. It is posted, as
    // the window is in use now and Windows moves it in a loop of its own.
    unsafe {
        ReleaseCapture();
        PostMessageW(handle, WM_SYSCOMMAND, (SC_MOVE | HTCAPTION) as usize, 0);
    }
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

/// AppKit counts from the lower left corner of the first screen upwards. Here y is turned around at that corner.
#[cfg(target_os = "macos")]
fn on_desktop_macos(window: &Window) -> Option<OnDesktop> {
    use objc2_app_kit::NSScreen;
    use objc2_foundation::{MainThreadMarker, NSRect};

    let bounds = |rect: NSRect| {
        let (corner, extent) = (rect.origin, rect.size);
        let top = -(corner.y + extent.height);
        Bounds::new(
            point(px(corner.x as f32), px(top as f32)),
            size(px(extent.width as f32), px(extent.height as f32)),
        )
    };
    let native = window_macos(window)?;
    let screens = NSScreen::screens(MainThreadMarker::new()?);
    let screens = screens.iter().map(|screen| ScreenArea {
        name: screen.localizedName().to_string(),
        area: bounds(screen.visibleFrame()),
    });
    Some(OnDesktop {
        screens: screens.collect(),
        window: bounds(native.frame()),
        scale: 1.0,
    })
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
