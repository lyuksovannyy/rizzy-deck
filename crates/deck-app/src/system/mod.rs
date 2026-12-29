//! Integration with the desktop: the tray icon, starting at login, and window details that GPUI
//! does not cover.

pub mod activation;
pub mod associations;
pub mod autostart;
#[cfg(target_os = "linux")]
pub mod blur;
#[cfg(test)]
mod bundle;
pub mod console;
pub mod elevated;
pub mod foreground;
pub mod icon;
pub mod lock;
pub mod native_window;
pub mod permissions;
pub mod signals;
pub mod tray;
pub mod wheel;
