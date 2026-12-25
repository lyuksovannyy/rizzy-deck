//! Displays on macOS. Not run on macOS yet; it compiles for it.
//!
//! Core Graphics has no names for people. AppKit has, but only on the main thread; elsewhere the
//! description is the same as the name.

use super::{Display, Point, Rect};
use crate::error::{InputError, Result};
use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_core_graphics::{
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGError, CGEvent,
    CGGetActiveDisplayList, CGMainDisplayID,
};
use objc2_foundation::{NSNumber, NSString};
use std::collections::HashMap;

const MOST: usize = 32;

pub(super) fn pointer() -> Result<Point> {
    let event = CGEvent::new(None)
        .ok_or_else(|| InputError::service("macOS", "it did not say where the pointer is"))?;
    let at = CGEvent::location(Some(&event));
    Ok(Point { x: at.x, y: at.y })
}

pub(super) fn displays() -> Result<Vec<Display>> {
    let mut ids = [0; MOST];
    let mut count = 0;
    // SAFETY: the array has room for as many as it says, and `count` is valid for writes.
    let status = unsafe { CGGetActiveDisplayList(MOST as u32, ids.as_mut_ptr(), &mut count) };
    if status != CGError::Success {
        return Err(InputError::service(
            "macOS",
            format!("it did not list the displays (error {})", status.0),
        ));
    }
    let main = CGMainDisplayID();
    let names = names();
    Ok(ids[..(count as usize).min(MOST)]
        .iter()
        .map(|id| {
            let bounds = CGDisplayBounds(*id);
            let mode = CGDisplayCopyDisplayMode(*id);
            let mode = mode.as_deref();
            let (width, height) = match mode {
                Some(_) => (
                    CGDisplayMode::pixel_width(mode),
                    CGDisplayMode::pixel_height(mode),
                ),
                None => (bounds.size.width as usize, bounds.size.height as usize),
            };
            let name = format!("display-{id}");
            Display {
                description: names.get(id).cloned().unwrap_or_else(|| name.clone()),
                name,
                primary: *id == main,
                rect: Rect {
                    x: bounds.origin.x,
                    y: bounds.origin.y,
                    width: bounds.size.width,
                    height: bounds.size.height,
                },
                pixel_width: width as u32,
                pixel_height: height as u32,
                scale: if bounds.size.width > 0.0 {
                    width as f64 / bounds.size.width
                } else {
                    1.0
                },
            }
        })
        .collect())
}

/// The names of the displays by their number, if this is the main thread.
fn names() -> HashMap<u32, String> {
    let Some(main_thread) = MainThreadMarker::new() else {
        return HashMap::new();
    };
    let key = NSString::from_str("NSScreenNumber");
    NSScreen::screens(main_thread)
        .iter()
        .filter_map(|screen| {
            let number = screen.deviceDescription().objectForKey(&key)?;
            let number = number.downcast::<NSNumber>().ok()?;
            Some((number.as_u32(), screen.localizedName().to_string()))
        })
        .collect()
}
