//! Notices, where the user looks: a toast in the main window, or a notification of the system.

use super::{Shell, Slot};
use crate::services::{Level, Notice};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, SharedString, SystemNotification};

/// Gives the toasts of the application ids of their own.
struct Toast;

/// Shows the notice as a toast if the main window has the focus. Otherwise it goes to the system,
/// which shows nothing where it has no notifications; the log has it in any case.
pub(super) fn show(notice: Notice, cx: &mut App) {
    if let Slot::Open(window) = cx.global::<Shell>().main {
        let toast = notice.clone();
        let shown = window.update(cx, |_, window, cx| {
            let active = window.is_window_active();
            if active {
                // The window is being updated, and the toast updates its root.
                window.defer(cx, |window, cx| window.push_notification(note(toast), cx));
            }
            active
        });
        if shown.unwrap_or(false) {
            return;
        }
    }
    cx.show_system_notification(SystemNotification {
        tag: notice.tag.into(),
        title: notice.title.into(),
        body: notice.body.into(),
        actions: Vec::new(),
    });
}

fn note(notice: Notice) -> Notification {
    let new = match notice.level {
        Level::Info => Notification::info,
        Level::Success => Notification::success,
        Level::Warning => Notification::warning,
        Level::Error => Notification::error,
    };
    let note = if notice.body.is_empty() {
        new(notice.title)
    } else {
        new(notice.body).title(notice.title)
    };
    note.id1::<Toast>(SharedString::from(notice.tag))
}
