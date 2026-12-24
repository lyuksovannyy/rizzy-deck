//! Systems without a backend: every call says so.

use crate::HotkeyConfig;
use crate::hub::{Backend, Hub};
use std::sync::Arc;

pub(crate) fn backends(_hub: &Arc<Hub>, _config: &HotkeyConfig) -> Vec<Box<dyn Backend>> {
    Vec::new()
}
