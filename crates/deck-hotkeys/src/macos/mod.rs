//! macOS. Not run on this OS yet; it only passed the compiler.
//!
//! - [`hotkey`]: Carbon's `RegisterEventHotKey` for keys. It needs no permission, keeps the
//!   shortcut from the focused program and reports releases too. Its events arrive through the
//!   event loop of the main thread, so the app has to run one, as every app with windows does.
//! - [`tap`]: a `CGEventTap` for mouse buttons, lone modifiers, media keys, recordings and raw
//!   events. It needs the Input Monitoring permission, or Accessibility to keep keys from other
//!   programs during an exclusive recording.

mod ffi;
mod hotkey;
mod tap;

use crate::hub::{Backend, Hub};
use crate::{BackendKind, HotkeyConfig};
use std::sync::Arc;

pub(crate) fn backends(hub: &Arc<Hub>, config: &HotkeyConfig) -> Vec<Box<dyn Backend>> {
    let kinds = match config.backends.as_slice() {
        [] => &[BackendKind::MacHotkey, BackendKind::MacEventTap],
        chosen => chosen,
    };
    kinds
        .iter()
        .filter_map(|kind| -> Option<Box<dyn Backend>> {
            Some(match kind {
                BackendKind::MacHotkey => Box::new(hotkey::Hotkeys::new(hub)),
                BackendKind::MacEventTap => Box::new(tap::EventTap::new(hub, config)),
                _ => return None,
            })
        })
        .collect()
}
