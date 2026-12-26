//! The focused window on macOS. Not run on macOS yet; it compiles for it.
//!
//! `NSWorkspace` knows the frontmost application without a permission. The title of its window
//! needs Accessibility; without it the title is empty.
//!
//! macOS announces a new frontmost application only through the main thread's run loop, and title
//! changes only per application, so [`watch`](WindowWatcher::watch) asks four times a second.

use super::{FocusedWindow, WindowEvents, WindowWatcher, poll};
use crate::error::Result;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{CFRetained, CFString, CFType};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::time::Duration;

const INTERVAL: Duration = Duration::from_millis(250);

/// How long an application may take to tell its title. One that hangs must not hold up the watcher
/// for the default of six seconds.
const TITLE_TIMEOUT: f32 = 0.2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> Option<NonNull<CFType>>;
    fn AXUIElementSetMessagingTimeout(element: &CFType, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: &CFType,
        attribute: &CFString,
        value: *mut Option<NonNull<CFType>>,
    ) -> i32;
}

/// Watches the frontmost application.
pub(super) struct WorkspaceWatcher;

impl WindowWatcher for WorkspaceWatcher {
    fn backend(&self) -> &'static str {
        "nsworkspace"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        Ok(frontmost())
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        Ok(autoreleasepool(|_| {
            let apps = NSWorkspace::sharedWorkspace().runningApplications();
            // The others are helpers without windows, or live in the menu bar.
            let regular = NSApplicationActivationPolicy::Regular;
            apps.iter()
                .filter(|app| app.activationPolicy() == regular)
                .map(|app| describe(&app, String::new()))
                .collect()
        }))
    }

    fn watch(&self) -> Result<WindowEvents> {
        poll(INTERVAL, || Ok(frontmost()))
    }
}

fn frontmost() -> Option<FocusedWindow> {
    autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let title = title(app.processIdentifier()).unwrap_or_default();
        Some(describe(&app, title))
    })
}

fn describe(app: &NSRunningApplication, title: String) -> FocusedWindow {
    let executable = app
        .executableURL()
        .and_then(|url| url.path())
        .map(|path| PathBuf::from(path.to_string()));
    FocusedWindow {
        app_id: app
            .bundleIdentifier()
            .map(|id| id.to_string())
            .unwrap_or_default(),
        title,
        pid: u32::try_from(app.processIdentifier()).ok(),
        process: executable
            .as_ref()
            .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
            .or_else(|| app.localizedName().map(|name| name.to_string())),
        executable,
        ..FocusedWindow::default()
    }
}

/// The title of the focused window of an application.
fn title(pid: i32) -> Option<String> {
    // SAFETY: no arguments.
    if pid < 0 || unsafe { AXIsProcessTrusted() } == 0 {
        return None;
    }
    // SAFETY: "Create" functions return an object that the caller owns, or null.
    let app = unsafe { CFRetained::from_raw(AXUIElementCreateApplication(pid)?) };
    // SAFETY: `app` is an AXUIElement.
    unsafe { AXUIElementSetMessagingTimeout(&app, TITLE_TIMEOUT) };
    let window = attribute(&app, "AXFocusedWindow")?;
    // The timeout of the application does not count for its window.
    // SAFETY: the value of AXFocusedWindow is an AXUIElement.
    unsafe { AXUIElementSetMessagingTimeout(&window, TITLE_TIMEOUT) };
    let title = attribute(&window, "AXTitle")?;
    Some(title.downcast_ref::<CFString>()?.to_string())
}

/// An attribute of an AXUIElement.
fn attribute(element: &CFType, name: &str) -> Option<CFRetained<CFType>> {
    let mut value = None;
    let name = CFString::from_str(name);
    // SAFETY: `element` is an AXUIElement: the application, or the value of AXFocusedWindow, which
    // always is one. `value` is valid for writes.
    let status = unsafe { AXUIElementCopyAttributeValue(element, &name, &mut value) };
    if status != 0 {
        return None;
    }
    // SAFETY: "Copy" functions return an object that the caller owns.
    Some(unsafe { CFRetained::from_raw(value?) })
}
