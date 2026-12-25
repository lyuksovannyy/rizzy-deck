//! Displays on Windows. Not run on Windows yet; it compiles for it.
//!
//! The coordinates are pixels if the process is DPI-aware, which a GPUI application is. Otherwise
//! Windows pretends that every display has a scale of 100 %.

use super::{Display, Point, Rect};
use crate::error::{InputError, Result};
use deck_core::platform::windows_display_name;
use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, POINT, RECT, TRUE,
};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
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
    let models = models();
    let described = monitors.into_iter().filter_map(|m| describe(m, &models));
    Ok(described.collect())
}

/// The models of the active displays, as the displays themselves say (EDID), by the name of GDI.
/// The driver's description is "Generic PnP Monitor" for most of them.
fn models() -> Vec<(String, String)> {
    let (mut paths, mut modes) = (Vec::new(), Vec::new());
    // A display may be plugged in between the two calls.
    for _ in 0..3 {
        let (mut path_count, mut mode_count) = (0, 0);
        // SAFETY: both counts are valid for writes.
        let sizes = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if sizes != ERROR_SUCCESS {
            return Vec::new();
        }
        paths.resize(path_count as usize, DISPLAYCONFIG_PATH_INFO::default());
        modes.resize(mode_count as usize, DISPLAYCONFIG_MODE_INFO::default());
        // SAFETY: the arrays are as long as the counts say, and no topology is asked for.
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        match result {
            ERROR_SUCCESS => {
                paths.truncate(path_count as usize);
                return paths.iter().filter_map(model_of).collect();
            }
            ERROR_INSUFFICIENT_BUFFER => {}
            _ => return Vec::new(),
        }
    }
    Vec::new()
}

fn model_of(path: &DISPLAYCONFIG_PATH_INFO) -> Option<(String, String)> {
    let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        size: size_of_val(&source) as u32,
        adapterId: path.sourceInfo.adapterId,
        id: path.sourceInfo.id,
    };
    let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    target.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        size: size_of_val(&target) as u32,
        adapterId: path.targetInfo.adapterId,
        id: path.targetInfo.id,
    };
    // SAFETY: each header is the start of a structure of the type and size that it names.
    let named = unsafe {
        DisplayConfigGetDeviceInfo((&raw mut source).cast()) == 0
            && DisplayConfigGetDeviceInfo((&raw mut target).cast()) == 0
    };
    let model = text(&target.monitorFriendlyDeviceName);
    (named && !model.is_empty()).then(|| (text(&source.viewGdiDeviceName), model))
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

fn describe(monitor: HMONITOR, models: &[(String, String)]) -> Option<Display> {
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

    let model = (models.iter())
        .find(|(device, _)| *device == name)
        .map(|(_, model)| model.as_str());

    let RECT {
        left,
        top,
        right,
        bottom,
    } = info.monitorInfo.rcMonitor;
    Some(Display {
        description: windows_display_name(&name, model),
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
