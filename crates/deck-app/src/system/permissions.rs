//! What the user has to allow in the system's settings. Only macOS asks like this.

use crate::services::Services;
use deck_macos::Permission;
use gpui_kit::{App, AppContext as _};

/// Opens the page of the system's settings where a permission is given, away from the main thread.
pub fn open_settings(permission: Permission, cx: &App) {
    let services = Services::global(cx).clone();
    let job = cx.background_spawn(async move {
        if let Err(error) = services.finder.opener().open_url(permission.address()) {
            let services = &services;
            (services.notify).error("The system settings did not open", error);
        }
    });
    job.detach();
}

/// What the button that calls [`open_settings`] says.
pub fn button_label(permission: Permission) -> String {
    match permission {
        // The name of the page has another one since macOS 15, and is too long for a button.
        Permission::ScreenRecording | Permission::SystemAudio => "Open recording settings".into(),
        other => format!("Open {} settings", other.page()),
    }
}
