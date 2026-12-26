//! macOS. Not run on this OS yet; it only passed the compiler.
//!
//! - [`hotkey`]: Carbon's `RegisterEventHotKey` for keys. It needs no permission, keeps the
//!   shortcut from the focused program and reports releases too. Its events arrive through the
//!   event loop of the main thread, so the app has to run one, as every app with windows does.
//! - [`tap`]: a `CGEventTap` for mouse buttons, lone modifiers, media keys, recordings and raw
//!   events. It needs the Input Monitoring permission, or Accessibility to keep keys from other
//!   programs during an exclusive recording.
//!
//! The deck's own keys have a mark ([`deck_core::injected`]) that the tap can read, but Carbon does
//! not show it and keeps the key from the focused program. Events are posted without a sign of when
//! they are done, so a shortcut cannot be given back just for the press. Therefore the first time the
//! deck presses the key of a shortcut, that shortcut moves from Carbon to the tap and stays there: the
//! tap keeps the user's keys from other programs and lets those with the mark through. That takes
//! Accessibility, which pressing keys needs anyway. Without it the shortcut stays with Carbon, and the
//! activation that follows our own key is dropped.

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
