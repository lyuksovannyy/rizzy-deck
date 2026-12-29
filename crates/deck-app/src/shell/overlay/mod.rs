//! What is above the other windows: the palette and the other cards, the ring of a radial menu, the selection of an
//! area. Each has a window of its own; here is what they have to know of each other. The rules are in [`stack`].
//!
//! It also keeps, for each of them, that what is typed is not read while it is there ([`OwnWindow`]).

#[cfg(target_os = "linux")]
pub mod host;
pub(crate) mod stack;

use super::{
    Shell, area_window, camera_window, clipboard_window, emoji_window, palette_window, scan_window,
    song_window,
};
use crate::services::{OwnWindow, Services};
use deck_radial::{CloseReason, Rect, Screen};
use gpui_kit::{App, Global};
use stack::{Escape, Kind, Stack};

/// What is open.
#[derive(Default)]
struct Overlays {
    stack: Stack,
    /// For each that is open or on its way: nothing that is typed is read.
    unread: Vec<(Kind, OwnWindow)>,
}

impl Global for Overlays {}

fn overlays(cx: &mut App) -> &mut Overlays {
    cx.default_global()
}

/// Sees to it that Escape closes one thing for each press.
pub(super) fn install(cx: &mut App) {
    cx.intercept_keystrokes(|event, _, cx| {
        if event.keystroke.key != "escape" {
            return;
        }
        let now = cx.background_executor().now();
        match overlays(cx).stack.escape(now) {
            Escape::Window => {}
            Escape::Ring => {
                // The ring may have heard of it itself. Then this finds nothing to close.
                close(Kind::Ring, cx);
                cx.stop_propagation();
            }
            Escape::Nobody => cx.stop_propagation(),
        }
    })
    .detach();
}

/// Something opens, or comes to the front. What has to close for it does.
pub(crate) fn opens(kind: Kind, cx: &mut App) {
    let gone = overlays(cx).stack.opens(kind);
    close_these(gone, cx);
}

/// Opens the surfaces that are always there, where the desktop has such.
pub(super) fn start(cx: &mut App) {
    #[cfg(target_os = "linux")]
    host::start(cx);
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
}

/// Closes everything for good.
pub(super) fn stop(cx: &mut App) {
    close_all(cx);
    #[cfg(target_os = "linux")]
    host::stop(cx);
}

/// Whether nothing else of ours is open, which the desktop would keep above the surface that is always there.
#[cfg(target_os = "linux")]
pub(crate) fn is_alone(kind: Kind, cx: &mut App) -> bool {
    overlays(cx).stack.is_alone(kind)
}

/// A usual window opens, such as the main one.
pub(super) fn window_opens(cx: &mut App) {
    let gone = overlays(cx).stack.window_opens();
    close_these(gone, cx);
}

/// Closes everything.
pub(super) fn close_all(cx: &mut App) {
    let gone = overlays(cx).stack.close_all();
    close_these(gone, cx);
    // One that has the mouse already may still wait for its place on the screen, and nobody has heard of it here.
    close(Kind::Ring, cx);
}

fn close_these(kinds: Vec<Kind>, cx: &mut App) {
    for kind in kinds {
        close(kind, cx);
    }
}

fn close(kind: Kind, cx: &mut App) {
    if kind == Kind::Ring {
        // Fails when it does not run, and then no menu is open. The ring goes when the service says so.
        let _ = Services::global(cx).radial.cancel();
        return;
    }
    if !cx.has_global::<Shell>() {
        return;
    }
    match kind {
        Kind::Palette => palette_window::hide(cx),
        Kind::Clipboard => clipboard_window::hide(cx),
        Kind::Emoji => emoji_window::hide(cx),
        Kind::Scan => scan_window::hide(cx),
        Kind::Camera => camera_window::hide(cx),
        Kind::Songs => song_window::hide(cx),
        Kind::Area => area_window::hide(cx),
        Kind::Ring => {}
    }
}

/// Nothing that is typed is read from now on, until it is [closed].
pub(crate) fn covers(kind: Kind, cx: &mut App) {
    let typing = &Services::global(cx).typing;
    let unread = match kind {
        // It never gets the keyboard.
        Kind::Ring => typing.overlay(),
        _ => typing.popup(),
    };
    let all = &mut overlays(cx).unread;
    // The one of a menu that was open until now goes after the new one is there.
    let last = all.iter().position(|(other, _)| *other == kind);
    let _last = last.map(|at| all.remove(at));
    all.push((kind, unread));
}

/// It is gone, and what is typed is read again once the window below has the keyboard.
pub(crate) fn closed(kind: Kind, cx: &mut App) {
    overlays(cx).stack.closed(kind);
    uncovers(kind, cx);
}

/// The ring is gone.
pub(crate) fn ring_closed(reason: CloseReason, cx: &mut App) {
    if reason == CloseReason::Cancelled {
        let now = cx.background_executor().now();
        overlays(cx).stack.ring_cancelled(now);
    }
    closed(Kind::Ring, cx);
}

/// The screen that the user is at, if the desktop tells: nobody has to be asked, so nothing waits for it. Only KDE
/// Plasma tells so far.
pub(crate) fn active_screen(cx: &App) -> Option<Screen> {
    let screen = Services::global(cx).input.active_screen()?;
    let (x, y, width, height) = screen.area;
    Some(Screen {
        name: screen.name,
        bounds: Rect::new(x, y, width, height),
    })
}

fn uncovers(kind: Kind, cx: &mut App) {
    let unread = &mut overlays(cx).unread;
    if let Some(at) = unread.iter().position(|(other, _)| *other == kind) {
        let (_, window) = unread.remove(at);
        super::give_back(window, cx);
    }
}

/// Says whether what is typed from now on is typed in it.
pub(super) fn keyboard_changed(kind: Kind, has_keyboard: bool, cx: &mut App) {
    if has_keyboard {
        overlays(cx).stack.raise(kind);
    }
    let is_covered = |cx: &mut App| (overlays(cx).unread.iter()).any(|(other, _)| *other == kind);
    if has_keyboard && kind.stays() && !is_covered(cx) {
        // It is back in a window that had given it back.
        covers(kind, cx);
    }
    let unread = &overlays(cx).unread;
    if let Some((_, window)) = unread.iter().find(|(other, _)| *other == kind) {
        match has_keyboard {
            true => window.has_keyboard(),
            false => window.lost_keyboard(),
        }
    }
    if !has_keyboard && kind.stays() {
        // It is open, but what is typed is for another window until it has the keyboard again.
        uncovers(kind, cx);
    }
}
