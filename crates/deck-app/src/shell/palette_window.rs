//! The window around the palette.
//!
//! - **Linux, Wayland**: a layer above every window, centered on the active screen by the
//!   compositor. Where the compositor has no layers (GNOME), a normal borderless window.
//! - **Linux, X11**: a floating window. Not run yet.
//! - **Windows and macOS**: a popup above other windows; on macOS a panel that leaves the previous
//!   application active. Not run on these systems yet.
//!
//! Closing a window gives the focus back to the previous one on every system, so nothing has to be
//! remembered for that.

use super::{APP_ID, Shell, Slot};
use crate::palette::{After, PaletteEvent, PaletteView, SubView};
use crate::services::Services;
use crate::system::{foreground, native_window};
use crate::theme::{self, radius};
use deck_ext::{ExtensionSurface, Target};
use gpui_kit::base::Root;
use gpui_kit::*;
use std::time::Duration;

/// The size of the palette, in design pixels.
const SIZE: (f32, f32) = (750.0, 480.0);
/// The shadow that the Kit draws around client-decorated windows on Linux, inside the window.
const SHADOW: f32 = if cfg!(target_os = "linux") { 20.0 } else { 0.0 };

/// How long the desktop gets to give the focus back, at least.
const HAND_OVER: Duration = Duration::from_millis(60);
/// How often to look whether it has.
const LOOK: Duration = Duration::from_millis(20);
/// How often to look at most, so that a macro runs even if no other window ever gets the focus.
const LOOKS: usize = 25;

/// How long Windows gets to bring the palette to the front, before it is asked again.
const FRONT: Duration = Duration::from_millis(80);
/// How often it is asked.
const FRONT_TRIES: usize = 4;

/// Opens the palette unless it is open.
pub(super) fn show(cx: &mut App) {
    foreground::claim();
    match &cx.global::<Shell>().palette {
        Slot::Closed => {}
        Slot::Opening => return,
        Slot::Open(window) => {
            // Fails when the window is closing already.
            let _ = window
                .clone()
                .update(cx, |_, window, _| window.activate_window());
            return;
        }
    }
    cx.global_mut::<Shell>().palette = Slot::Opening;
    cx.spawn(async move |cx| {
        let kinds = cx.update(|cx| window_kinds(cx));
        for kind in kinds {
            let opened = cx.update(|cx| open(kind.clone(), cx)).await;
            match opened {
                Ok(window) => {
                    cx.update(|cx| {
                        let slot = &mut cx.global_mut::<Shell>().palette;
                        if matches!(slot, Slot::Opening) {
                            *slot = Slot::Open(window);
                            bring_to_front(window, cx);
                        } else {
                            // Asked to hide while it was opening, or even to show again, and then
                            // another window was faster.
                            close(window, cx);
                        }
                    });
                    return;
                }
                Err(error) => log::warn!("the palette did not open as {kind:?}: {error:#}"),
            }
        }
        cx.update(|cx| cx.global_mut::<Shell>().palette = Slot::Closed);
    })
    .detach();
}

/// Sees to it that the palette gets the keyboard, which Windows may refuse. One that does not would
/// stay on top of everything, as it closes when it loses the focus.
fn bring_to_front(window: WindowHandle<Root>, cx: &mut App) {
    if !cfg!(windows) {
        return;
    }
    cx.spawn(async move |cx| {
        for _ in 0..FRONT_TRIES {
            cx.background_executor().timer(FRONT).await;
            // The user may have closed it, and opened another one.
            let done = cx.update(|cx| {
                let is_open =
                    matches!(&cx.global::<Shell>().palette, Slot::Open(open) if *open == window);
                if !is_open || foreground::is_ours() {
                    return true;
                }
                foreground::claim();
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .is_err()
            });
            if done {
                return;
            }
        }
        cx.background_executor().timer(FRONT).await;
        cx.update(|cx| {
            let is_open =
                matches!(&cx.global::<Shell>().palette, Slot::Open(open) if *open == window);
            if is_open && !foreground::is_ours() {
                log::warn!(
                    "Windows did not let the palette have the keyboard; a program that runs as \
                     administrator may be in front"
                );
                hide(cx);
            }
        });
    })
    .detach();
}

/// Shows a panel of an extension in the palette, which opens if it has to.
pub(super) fn show_panel(target: Target, cx: &mut App) {
    cx.global_mut::<Shell>().panel = Some(target);
    if let Slot::Open(window) = &cx.global::<Shell>().palette {
        // Fails when the window is closing already.
        let _ = window.clone().update(cx, |root, window, cx| {
            if let Ok(view) = root.view().clone().downcast::<PaletteView>() {
                view.update(cx, |view, cx| push_panel(view, window, cx));
            }
        });
    }
    show(cx);
}

/// Shows the panel that waits, if any.
fn push_panel(view: &mut PaletteView, window: &mut Window, cx: &mut Context<PaletteView>) {
    let Some(target) = cx.global_mut::<Shell>().panel.take() else {
        return;
    };
    let host = match Services::global(cx).extensions.host() {
        Ok(host) => host,
        Err(error) => {
            log::warn!("a panel was not shown: {error}");
            return;
        }
    };
    let surface = cx.new(|cx| ExtensionSurface::new(host, target, window, cx));
    let panel = SubView {
        title: surface.read(cx).title(),
        focus: Some(surface.focus_handle(cx)),
        view: surface.into(),
    };
    view.push(panel, window, cx);
}

/// Closes the palette if it is open.
pub(super) fn hide(cx: &mut App) {
    let slot = std::mem::replace(&mut cx.global_mut::<Shell>().palette, Slot::Closed);
    if let Slot::Open(window) = slot {
        close(window, cx);
    }
}

/// Does what was left to do for when the palette is gone.
fn follow(after: After, cx: &mut App) {
    if !after.needs_focus {
        // Behind the closing of the window, which is deferred, too.
        cx.defer(|cx| after.run(cx));
        return;
    }
    cx.spawn(async move |cx| {
        // Not all watchers notice the palette, so the window that had the focus before may be the
        // focused one all the time. That it has the keyboard again takes a moment even so.
        cx.background_executor().timer(HAND_OVER).await;
        for _ in 0..LOOKS {
            if cx.update(|cx| another_window_has_focus(cx)) {
                break;
            }
            cx.background_executor().timer(LOOK).await;
        }
        cx.update(|cx| after.run(cx));
    })
    .detach();
}

/// Whether keys go to a window that is not ours. True as well where nobody can tell.
fn another_window_has_focus(cx: &App) -> bool {
    match Services::global(cx).input.focused_window() {
        Ok(Some(window)) => window.pid != Some(std::process::id()) && window.app_id != APP_ID,
        Ok(None) => false,
        Err(_) => true,
    }
}

fn close(window: WindowHandle<Root>, cx: &mut App) {
    // The palette hides itself while its window is being updated.
    cx.defer(move |cx| {
        // Fails when the system closed the window first.
        let _ = window.update(cx, |_, window, _| window.remove_window());
    });
}

/// The kinds of window to try, best first.
#[cfg(not(target_os = "linux"))]
fn window_kinds(_: &App) -> Vec<WindowKind> {
    vec![WindowKind::PopUp]
}

/// The kinds of window to try, best first.
#[cfg(target_os = "linux")]
fn window_kinds(cx: &App) -> Vec<WindowKind> {
    use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};

    if cx.compositor_name() != "Wayland" {
        // An X11 popup bypasses the window manager and never gets the keyboard.
        return vec![WindowKind::Floating];
    }
    let layer = LayerShellOptions {
        namespace: APP_ID.to_owned(),
        layer: Layer::Overlay,
        // Anchored nowhere is centered.
        anchor: Anchor::empty(),
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        ..Default::default()
    };
    vec![WindowKind::LayerShell(layer), WindowKind::Normal]
}

fn open(kind: WindowKind, cx: &mut App) -> Task<Result<WindowHandle<Root>>> {
    let size = theme::window_size(SIZE, cx) + size(px(2.0 * SHADOW), px(2.0 * SHADOW));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size, cx)),
        titlebar: None,
        focus: true,
        show: true,
        kind,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: theme::window_background(cx),
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };
    let is_layer = is_layer(&options.kind);
    cx.open_window(options, move |window, cx| {
        window.set_window_title("Rizzy Deck palette");
        native_window::round_corners(window, radius::PANEL);
        theme::follow_system(window);
        let view = cx.new(|cx| PaletteView::new(window, cx));
        cx.subscribe(&view, |view, event, cx| match event {
            PaletteEvent::Dismiss => {
                let after = view.update(cx, |view, _| view.take_after());
                hide(cx);
                if let Some(after) = after {
                    follow(after, cx);
                }
            }
        })
        .detach();
        view.update(cx, |view, cx| {
            view.focus(window, cx);
            push_panel(view, window, cx);
            // The first change is the window getting the focus.
            cx.observe_window_activation(window, |_, window, cx| {
                if !window.is_window_active() {
                    log::debug!("the palette lost the focus");
                    cx.defer(hide);
                }
            })
            .detach();
        });
        window.on_window_should_close(cx, |_, cx| {
            cx.defer(hide);
            false
        });
        cx.new(|cx| {
            let root = Root::new(view, window, cx);
            if is_layer {
                theme::Frame::set_layer(&root, cx);
            }
            root
        })
    })
}

#[cfg(target_os = "linux")]
fn is_layer(kind: &WindowKind) -> bool {
    matches!(kind, WindowKind::LayerShell(_))
}

#[cfg(not(target_os = "linux"))]
fn is_layer(_: &WindowKind) -> bool {
    false
}
