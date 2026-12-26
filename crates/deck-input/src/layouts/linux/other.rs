//! Wayland desktops that only give the keymap.

use super::super::{LayoutBackend, LayoutEvents};
use super::wayland_layouts;
use crate::error::{InputError, Result};
use deck_layout::Layout;

pub(super) struct OtherWayland {
    desktop: String,
}

impl OtherWayland {
    pub fn new(desktop: String) -> Self {
        Self { desktop }
    }

    fn unsupported(&self, what: &str, hint: &str) -> InputError {
        InputError::unsupported(format!("{what} on \"{}\"", self.desktop), hint)
    }
}

impl LayoutBackend for OtherWayland {
    fn name(&self) -> &'static str {
        "wayland"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        wayland_layouts()
    }

    fn active(&self) -> Result<Option<usize>> {
        Ok((self.list()?.len() == 1).then_some(0))
    }

    fn activate(&self, _: usize) -> Result<()> {
        Err(self.unsupported(
            "Switching the keyboard layout",
            "this desktop has no way for an app to do it",
        ))
    }

    fn watch(&self) -> Result<LayoutEvents> {
        Err(self.unsupported(
            "Watching the keyboard layout",
            "this desktop does not tell when it changes",
        ))
    }
}
