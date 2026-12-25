//! What the program and the camera component, a DLL in the camera service, agree on.

use windows::core::{GUID, PCWSTR, w};

/// The class of the camera.
#[cfg(any(feature = "camera-source", test))]
pub const CLSID: GUID = GUID::from_u128(0xba86e33b_21bc_4006_bf20_dc5024933e9e);
/// The same as text, as in the registry.
pub(super) const CLSID_TEXT: &str = "{BA86E33B-21BC-4006-BF20-DC5024933E9E}";
/// What cargo names the DLL.
pub(super) const DLL_NAME: &str = "rizzy_deck_camera_source.dll";
/// Shared memory with a [`FrameChannel`](crate::shared_memory::FrameChannel). `Global` makes it
/// visible in all sessions.
pub(super) const CHANNEL_NAME: PCWSTR = w!("Global\\RizzyDeckCameraFrames");

/// Attributes that the program sets on its camera: width in the upper half and height in the lower
/// half of a number, and frames per second.
pub(super) const ATTRIBUTE_SIZE: GUID = GUID::from_u128(0x11872716_5a52_46bf_8221_5ec6755cbbd5);
pub(super) const ATTRIBUTE_FPS: GUID = GUID::from_u128(0x4a48d0cf_fa68_4d0b_aa04_5202ee7b617b);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_has_one_name() {
        assert_eq!(CLSID_TEXT, format!("{{{CLSID:?}}}"));
    }
}
