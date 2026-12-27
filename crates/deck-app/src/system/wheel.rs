//! How far a notch of the mouse wheel goes in the scroll events of GPUI.

/// The lines of one notch, of a turn `sideways` or up and down. `None` where the system speeds the wheel
/// up, so that the lines say nothing about the notches.
#[cfg(target_os = "linux")]
pub fn lines_per_notch(_sideways: bool) -> Option<f32> {
    // Fixed in GPUI, for Wayland and X11.
    Some(3.0)
}

/// The lines of one notch, of a turn `sideways` or up and down: a setting of the user, which GPUI has
/// multiplied the notches with. Not run on this OS yet.
#[cfg(windows)]
pub fn lines_per_notch(sideways: bool) -> Option<f32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES, SystemParametersInfoW,
    };
    /// What Windows starts with.
    const USUAL: u32 = 3;
    let action = match sideways {
        true => SPI_GETWHEELSCROLLCHARS,
        false => SPI_GETWHEELSCROLLLINES,
    };
    let mut lines = USUAL;
    // SAFETY: both actions write one `u32` to the pointer, which is to a live one.
    let is_read = unsafe { SystemParametersInfoW(action, 0, (&raw mut lines).cast(), 0) } != 0;
    // With none, GPUI tells of no movement. A page at a time has a delta of its own.
    let lines = match lines {
        lines if is_read && lines > 0 => lines,
        _ => USUAL,
    };
    Some(lines as f32)
}

/// The lines of one notch: unknown, as the system speeds the wheel up. Not run on this OS yet.
#[cfg(not(any(target_os = "linux", windows)))]
pub fn lines_per_notch(_sideways: bool) -> Option<f32> {
    None
}
