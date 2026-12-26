//! Radial shortcut menus: a ring of up to nine actions around the pointer, over whatever
//! application is focused. The wheel turns to more pages.
//!
//! This crate has everything but the drawing:
//!
//! - [`model`] and [`library`]: menus, pages and items, their file and the operations of an editor.
//! - [`geometry`]: where the slots are, and which one the pointer means.
//! - [`cursor`]: the shape that shows what is pointed at, and how it moves.
//! - [`clip`]: what that shape covers, for texts that need another color on it.
//! - [`session`]: one opened menu as a state machine, without a clock or a device.
//! - [`capture`]: takes the pointer from the application underneath while a menu is open.
//! - [`controller`]: ties those together, and never forgets to give the pointer back.
//! - [`position`]: where the pointer is, on systems that tell.
//! - [`settings`]: what the user can choose for all menus.
//!
//! [`RadialController`] is the place to start.
//!
//! # Escape and the keyboard
//!
//! Keyboards are never captured. An overlay window that takes no focus gets no keys, so Escape has
//! to come from the hotkeys (`HotkeyManager::raw_events` while a menu is open); the focused
//! application sees it as well. On Wayland the hotkeys have no such events, so there a right click,
//! the shortcut again or the app closes a menu, but Escape does not.
#![warn(missing_docs)]

pub mod capture;
pub mod clip;
pub mod controller;
pub mod cursor;
pub mod geometry;
pub mod library;
pub mod model;
pub mod position;
pub mod session;
pub mod settings;

pub use capture::{
    CaptureError, CaptureLevel, CaptureOptions, CaptureReport, PointerCapture, PointerEvent,
};
pub use controller::RadialController;
pub use cursor::Cursor;
pub use geometry::{Point, Rect, Ring, SlotLayout};
pub use library::{EditError, ItemPlace, LibraryChange, LibraryError, RadialLibrary, RadialStore};
pub use model::{
    Activation, Appearance, Icon, ItemId, MAX_SLOTS, MenuId, PageId, Paging, RadialItem,
    RadialMenu, RadialPage, Slots,
};
pub use position::{Located, PointerLocator, Screen};
pub use session::{CloseReason, Effect, RadialSession, SessionEvent, SessionOptions};
pub use settings::{CaptureMode, OpenAt, OpenPosition, RadialSettings};
