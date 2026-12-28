//! Lists displays and windows.

use super::text;
use crate::error::CaptureError;
use crate::ffmpeg::{Area, FfmpegInput};
use crate::source::{CaptureSource, Size, SourceSpec, match_window};
use crate::still::screen_at;
use deck_core::platform::windows_display_name;
use std::path::Path;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HWND, LPARAM, POINT, RECT,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetCursorPos, GetShellWindow, GetWindowLongW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, MONITORINFOF_PRIMARY, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

pub(super) struct Monitor {
    pub handle: HMONITOR,
    /// Such as `\\.\DISPLAY1`.
    device: [u16; 32],
    primary: bool,
    area: Area,
}

impl Monitor {
    pub fn id(&self) -> String {
        text(&self.device)
    }

    /// Where it is on the desktop, in pixels.
    pub fn corner(&self) -> (i32, i32) {
        (self.area.x, self.area.y)
    }
}

/// The models of the active displays, as the displays themselves say (EDID), by [`Monitor::id`].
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
                None,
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

fn area_of(rect: RECT) -> Area {
    let side = |from: i32, to: i32| u32::try_from(i64::from(to) - i64::from(from)).unwrap_or(0);
    Area {
        x: rect.left,
        y: rect.top,
        size: Size::new(side(rect.left, rect.right), side(rect.top, rect.bottom)),
    }
}

fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: the parameter is the vector below, which outlives the enumeration and is not
        // used otherwise during it.
        let list = unsafe { &mut *(list.0 as *mut Vec<HMONITOR>) };
        list.push(monitor);
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback matches the parameter, see there.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(add),
            LPARAM(std::ptr::from_mut(&mut handles) as isize),
        )
    };
    handles
        .into_iter()
        .filter_map(|handle| {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            let pointer = std::ptr::from_mut(&mut info).cast::<MONITORINFO>();
            // SAFETY: the size says that this is the extended struct, which starts with the plain
            // one.
            if !unsafe { GetMonitorInfoW(handle, pointer) }.as_bool() {
                return None;
            }
            Some(Monitor {
                handle,
                device: info.szDevice,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                area: area_of(info.monitorInfo.rcMonitor),
            })
        })
        .collect()
}

pub(super) fn displays() -> Result<Vec<CaptureSource>, CaptureError> {
    let models = models();
    Ok(monitors()
        .iter()
        .map(|monitor| {
            let id = monitor.id();
            let mut detail = monitor.area.size.to_string();
            if monitor.primary {
                detail.push_str(", primary");
            }
            let model = models.iter().find(|(device, _)| *device == id);
            let name = windows_display_name(&id, model.map(|(_, model)| model.as_str()));
            CaptureSource::new(SourceSpec::Display { id: id.clone() }, &id, name)
                .detail(detail)
                .sized(monitor.area.size)
        })
        .collect())
}

pub(super) fn find_monitor(id: &str) -> Result<Monitor, CaptureError> {
    monitors()
        .into_iter()
        .find(|monitor| monitor.id() == id)
        .ok_or_else(|| CaptureError::NotFound(format!("the display {id}")))
}

/// The display that the pointer is on. The primary one if Windows does not say where it is, as while the
/// screen is locked.
pub(super) fn monitor_of_pointer() -> Result<Monitor, CaptureError> {
    let mut at = POINT::default();
    // SAFETY: a valid place for the answer.
    if let Err(error) = unsafe { GetCursorPos(&mut at) } {
        log::debug!("Windows does not say where the pointer is: {error}");
    }
    let mut monitors = monitors();
    let screens: Vec<_> = (monitors.iter())
        .map(|monitor| (monitor.area, monitor.primary))
        .collect();
    screen_at(&screens, (at.x, at.y))
        .map(|index| monitors.swap_remove(index))
        .ok_or_else(|| CaptureError::NotFound("a display".into()))
}

pub(super) fn windows() -> Result<Vec<CaptureSource>, CaptureError> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: as in `monitors`.
        let list = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
        list.push(window);
        true.into()
    }
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: the callback matches the parameter, see there.
    unsafe { EnumWindows(Some(add), LPARAM(std::ptr::from_mut(&mut handles) as isize)) }
        .map_err(|error| CaptureError::backend("cannot list windows", error))?;
    Ok(handles.into_iter().filter_map(describe).collect())
}

/// A window as a user understands it; `None` for helpers, tool windows and suspended store apps.
fn describe(window: HWND) -> Option<CaptureSource> {
    let mut cloaked = 0u32;
    let mut bounds = RECT::default();
    let mut title = [0u16; 512];
    // SAFETY: the calls take a handle, which may be stale without harm, and valid places to write
    // to with their sizes.
    unsafe {
        if !IsWindowVisible(window).as_bool()
            || window == GetShellWindow()
            || GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
            || GetWindowTextW(window, &mut title) <= 0
        {
            return None;
        }
        let _ = DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            std::ptr::from_mut(&mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            std::ptr::from_mut(&mut bounds).cast(),
            size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    let size = area_of(bounds).size;
    if cloaked != 0 || size.pixels() == 0 {
        return None;
    }
    let (title, app) = (text(&title), program_of(window).unwrap_or_default());
    let id = format!("hwnd:{}", window.0 as isize);
    let spec = SourceSpec::Window {
        id: id.clone(),
        app: app.clone(),
        title: title.clone(),
    };
    Some(CaptureSource::new(spec, &id, title).detail(app).sized(size))
}

/// The file name of the program a window belongs to, without extension.
fn program_of(window: HWND) -> Option<String> {
    let mut process_id = 0;
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: all pointers are to local variables, `len` is the size of `path`, and the process
    // handle is closed on every way out.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process_id));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
    }
    let path = String::from_utf16_lossy(path.get(..len as usize)?);
    Some(Path::new(&path).file_stem()?.to_str()?.to_owned())
}

fn find(id: &str, app: &str, title: &str) -> Result<CaptureSource, CaptureError> {
    match_window(&windows()?, id, app, title)
        .cloned()
        .ok_or_else(|| CaptureError::NotFound(format!("the window \"{title}\"")))
}

/// The handle as a number, which unlike `HWND` may go to another thread.
pub(super) fn find_window(id: &str, app: &str, title: &str) -> Result<isize, CaptureError> {
    let source = find(id, app, title)?;
    let id = source.info.id.as_str();
    id.strip_prefix("hwnd:")
        .and_then(|number| number.parse().ok())
        .ok_or_else(|| CaptureError::NotFound(format!("the window {id}")))
}

/// Desktop duplication if the display belongs to the first graphics card, which is all that
/// `ddagrab` can reach by default, else GDI.
pub(super) fn ffmpeg_display(id: &str) -> Result<FfmpegInput, CaptureError> {
    let monitor = find_monitor(id)?;
    Ok(match duplication_index(id) {
        Some(output) => FfmpegInput::DesktopDuplication { output },
        None => FfmpegInput::GdiDesktop {
            area: Some(monitor.area),
        },
    })
}

fn duplication_index(id: &str) -> Option<u32> {
    // SAFETY: plain COM calls on objects that live until the end of the function.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapter = factory.EnumAdapters1(0).ok()?;
        (0..16)
            .map_while(|index| Some((index, adapter.EnumOutputs(index).ok()?)))
            .find(|(_, output)| {
                output
                    .GetDesc()
                    .is_ok_and(|description| text(&description.DeviceName) == id)
            })
            .map(|(index, _)| index)
    }
}

pub(super) fn ffmpeg_window(id: &str, app: &str, title: &str) -> Result<FfmpegInput, CaptureError> {
    let source = find(id, app, title)?;
    Ok(FfmpegInput::GdiWindow {
        title: source.info.name,
    })
}
