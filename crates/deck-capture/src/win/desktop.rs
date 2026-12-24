//! Lists displays and windows.

use super::text;
use crate::error::CaptureError;
use crate::ffmpeg::{Area, FfmpegInput};
use crate::source::{CaptureSource, Size, SourceSpec, match_window};
use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetShellWindow, GetWindowLongW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, MONITORINFOF_PRIMARY, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

pub(super) struct Monitor {
    pub handle: HMONITOR,
    /// Such as `\\.\DISPLAY1`.
    device: [u16; 32],
    primary: bool,
    area: Area,
}

impl Monitor {
    fn id(&self) -> String {
        text(&self.device)
    }

    /// The model, as the driver calls it.
    fn model(&self) -> Option<String> {
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..DISPLAY_DEVICEW::default()
        };
        // SAFETY: the name is zero-terminated by the OS, and the struct has its size filled in.
        let found = unsafe { EnumDisplayDevicesW(PCWSTR(self.device.as_ptr()), 0, &mut device, 0) };
        found
            .as_bool()
            .then(|| text(&device.DeviceString))
            .filter(|name| !name.is_empty())
    }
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
    Ok(monitors()
        .iter()
        .map(|monitor| {
            let id = monitor.id();
            let mut detail = monitor.area.size.to_string();
            if monitor.primary {
                detail.push_str(", primary");
            }
            let name = monitor
                .model()
                .unwrap_or_else(|| id.trim_start_matches(r"\\.\").to_owned());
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
