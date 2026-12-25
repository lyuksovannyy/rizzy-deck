//! Displays on Windows. Not run on Windows yet; it compiles for it.
//!
//! The coordinates are pixels if the process is DPI-aware, which a GPUI application is. Otherwise
//! Windows pretends that every display has a scale of 100 %.

use super::{Display, Point, Rect};
use crate::error::{InputError, Result};
use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT, TRUE};
use windows_sys::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITORINFOEXW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, MONITORINFOF_PRIMARY};
use windows_sys::core::BOOL;

pub(super) fn pointer() -> Result<Point> {
    let mut point = POINT::default();
    // SAFETY: the pointer is valid for writes.
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return Err(InputError::os(
            "finding the pointer",
            std::io::Error::last_os_error(),
        ));
    }
    Ok(Point {
        x: point.x.into(),
        y: point.y.into(),
    })
}

pub(super) fn displays() -> Result<Vec<Display>> {
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback gets the pointer to `monitors`, which outlives the call and is not used
    // here meanwhile.
    let done = unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect),
            &raw mut monitors as LPARAM,
        )
    };
    if done == 0 {
        return Err(InputError::os(
            "listing the displays",
            std::io::Error::last_os_error(),
        ));
    }
    // One can be unplugged in between.
    Ok(monitors.into_iter().filter_map(describe).collect())
}

unsafe extern "system" fn collect(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    monitors: LPARAM,
) -> BOOL {
    // SAFETY: `displays` passes a pointer to its vector, and Windows calls this before
    // `EnumDisplayMonitors` returns, on the same thread.
    let monitors = unsafe { &mut *(monitors as *mut Vec<HMONITOR>) };
    monitors.push(monitor);
    TRUE
}

fn describe(monitor: HMONITOR) -> Option<Display> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: a MONITORINFOEXW starts with a MONITORINFO, and `cbSize` says which one it is.
    if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) } == 0 {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (96, 96);
    // SAFETY: both pointers are valid for writes. On an error they keep the default.
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let name = text(&info.szDevice);

    let mut device = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..DISPLAY_DEVICEW::default()
    };
    // SAFETY: `szDevice` ends with a zero, and `device` has its size set.
    let found = unsafe { EnumDisplayDevicesW(info.szDevice.as_ptr(), 0, &mut device, 0) } != 0;
    let model = if found {
        text(&device.DeviceString)
    } else {
        String::new()
    };

    let RECT {
        left,
        top,
        right,
        bottom,
    } = info.monitorInfo.rcMonitor;
    Some(Display {
        description: if model.is_empty() {
            name.clone()
        } else {
            model
        },
        name,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        rect: Rect {
            x: left.into(),
            y: top.into(),
            width: (right - left).into(),
            height: (bottom - top).into(),
        },
        pixel_width: (right - left).max(0) as u32,
        pixel_height: (bottom - top).max(0) as u32,
        scale: f64::from(dpi_x) / 96.0,
    })
}

/// The text up to the first zero.
fn text(units: &[u16]) -> String {
    let end = units.iter().position(|unit| *unit == 0);
    String::from_utf16_lossy(&units[..end.unwrap_or(units.len())])
}
