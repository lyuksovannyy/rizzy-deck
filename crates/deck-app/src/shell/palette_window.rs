//! The window around the palette, and what every small window that opens above the others has in
//! common with it: a [`Popup`].
//!
//! - **Linux, Wayland**: a layer above every window, centered on the active screen by the
//!   compositor. Where the compositor has no layers (GNOME), a normal borderless window.
//! - **Linux, X11**: a floating window. Not run yet.
//! - **Windows and macOS**: a popup above other windows; on macOS a panel that leaves the previous
//!   application active. Not run on these systems yet.
//!
//! All of them close when they lose the focus, but for the one in which a song is recognized
//! ([`Popup::stays`]). What keeps that one above the others is in [`super::song_window`].
//!
//! Closing a window gives the focus back to the previous one on every system, so nothing has to be
//! remembered for that.

use super::{
    APP_ID, Shell, Slot, area_window, camera_window, clipboard_window, emoji_window, scan_window,
    song_window,
};
use crate::palette::{self, After, PaletteEvent, PaletteView, SubView};
use crate::services::input::{HAND_OVER, LOOK, LOOKS};
use crate::services::{Services, TextToFix};
use crate::system::{foreground, native_window};
use crate::theme::{self, radius};
use deck_ext::{ExtensionSurface, Target};
use gpui_kit::base::Root;
use gpui_kit::*;
use std::time::Duration;

/// The size of the palette, in design pixels.
const SIZE: (f32, f32) = (750.0, 480.0);
/// The shadow that the Kit draws around client-decorated windows on Linux, inside the window.
pub(super) const SHADOW: f32 = if cfg!(target_os = "linux") { 20.0 } else { 0.0 };

/// How long Windows gets to bring the palette to the front, before it is asked again.
const FRONT: Duration = Duration::from_millis(80);
/// How often it is asked.
const FRONT_TRIES: usize = 4;

/// A window that opens above the others, on the screen the user is at, and closes when it loses the
/// focus unless it [stays](Self::stays).
#[derive(Clone, Copy)]
pub(super) struct Popup {
    /// What it is called in the log: "the palette".
    pub name: &'static str,
    /// The title of the window, for the desktop.
    pub title: &'static str,
    /// The size, in design pixels.
    pub size: (f32, f32),
    /// Where the shell keeps the window.
    pub slot: fn(&mut Shell) -> &mut Slot,
    /// Makes the view, with the keyboard where it belongs.
    pub build: fn(&mut Window, &mut App) -> Entity<Root>,
    /// For a window that stays open and above the others when it loses the focus: the size, in design
    /// pixels, that it can grow to.
    pub stays: Option<(f32, f32)>,
    /// For a window that the user can move. Where windows are layers, which nothing can move, it gets one as
    /// large as the screen, and this tells its view to draw itself somewhere in it.
    pub moves: Option<fn(&Root, &Window, &mut App)>,
}

impl Popup {
    fn slot(self, cx: &mut App) -> &mut Slot {
        (self.slot)(cx.global_mut::<Shell>())
    }

    /// Whether it is in this window.
    fn is_in(self, window: WindowHandle<Root>, cx: &mut App) -> bool {
        matches!(self.slot(cx), Slot::Open(open) if *open == window)
    }
}

/// All of them. Only one is open at a time, as two would take the focus from each other. One that stays may be
/// open besides.
const POPUPS: [Popup; 6] = [
    PALETTE,
    clipboard_window::POPUP,
    emoji_window::POPUP,
    scan_window::POPUP,
    camera_window::POPUP,
    song_window::POPUP,
];

const PALETTE: Popup = Popup {
    name: "the palette",
    title: "Rizzy Deck palette",
    size: SIZE,
    slot: |shell| &mut shell.palette,
    build,
    stays: None,
    moves: None,
};

/// Opens the palette unless it is open.
pub(super) fn show(cx: &mut App) {
    show_popup(PALETTE, cx);
}

/// Opens a popup, or brings it to the front if it is open.
pub(super) fn show_popup(popup: Popup, cx: &mut App) {
    // It covers the screen and has the keyboard to itself.
    area_window::hide(cx);
    for other in POPUPS {
        if other.name != popup.name && other.stays.is_none() {
            hide_popup(other, cx);
        }
    }
    foreground::claim();
    match popup.slot(cx) {
        Slot::Closed => {}
        Slot::Opening => return,
        Slot::Open(window) => {
            let window = *window;
            // Fails when the window is closing already.
            let _ = window.update(cx, |_, window, _| window.activate_window());
            return;
        }
    }
    *popup.slot(cx) = Slot::Opening;
    let unread = Services::global(cx).typing.popup();
    (cx.global_mut::<Shell>().unread).push((popup.name, unread));
    cx.spawn(async move |cx| {
        let kinds = cx.update(|cx| window_kinds(cx));
        for kind in kinds {
            let kind = match popup.moves {
                Some(_) => over_the_screen(kind),
                None => kind,
            };
            let opened = cx.update(|cx| open(popup, kind.clone(), cx)).await;
            match opened {
                Ok(window) => {
                    cx.update(|cx| {
                        let slot = popup.slot(cx);
                        if matches!(slot, Slot::Opening) {
                            *slot = Slot::Open(window);
                            bring_to_front(popup, window, cx);
                            if popup.stays.is_some() {
                                // Fails when the window is closing already.
                                let _ = window.update(cx, |_, window, cx| {
                                    native_window::keep_above(window, cx);
                                });
                            }
                        } else {
                            // Asked to hide while it was opening, or even to show again, and then
                            // another window was faster.
                            close(window, cx);
                        }
                    });
                    return;
                }
                Err(error) => log::warn!("{} did not open as {kind:?}: {error:#}", popup.name),
            }
        }
        cx.update(|cx| {
            *popup.slot(cx) = Slot::Closed;
            give_back(popup, cx);
        });
    })
    .detach();
}

/// Sees to it that a popup gets the keyboard, which Windows may refuse. One that does not would
/// stay on top of everything, as it closes when it loses the focus. One that stays anyway has a button to
/// close it.
fn bring_to_front(popup: Popup, window: WindowHandle<Root>, cx: &mut App) {
    if !cfg!(windows) {
        return;
    }
    cx.spawn(async move |cx| {
        for _ in 0..FRONT_TRIES {
            cx.background_executor().timer(FRONT).await;
            // The user may have closed it, and opened another one.
            let done = cx.update(|cx| {
                if !popup.is_in(window, cx) || foreground::is_ours() {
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
            if popup.is_in(window, cx) && !foreground::is_ours() {
                log::warn!(
                    "Windows did not let {} have the keyboard; a program that runs as \
                     administrator may be in front",
                    popup.name
                );
                if popup.stays.is_none() {
                    hide_popup(popup, cx);
                }
            }
        });
    })
    .detach();
}

/// Shows a panel of an extension in the palette, which opens if it has to.
pub(super) fn show_panel(target: Target, cx: &mut App) {
    cx.global_mut::<Shell>().panel = Some(target);
    show_with(push_panel, cx);
}

/// Shows the view that fixes the keyboard layout of this text in the palette, which opens if it has
/// to.
pub(super) fn fix_text(text: TextToFix, cx: &mut App) {
    cx.global_mut::<Shell>().fix = Some(text);
    show_with(open_fix, cx);
}

/// Opens the palette, or does this in the one that is open.
fn show_with(act: fn(&mut PaletteView, &mut Window, &mut Context<PaletteView>), cx: &mut App) {
    if let Slot::Open(window) = &cx.global::<Shell>().palette {
        // Fails when the window is closing already.
        let _ = window.clone().update(cx, |root, window, cx| {
            if let Ok(view) = root.view().clone().downcast::<PaletteView>() {
                view.update(cx, |view, cx| act(view, window, cx));
            }
        });
    }
    show(cx);
}

/// Shows the view for the text that waits, if any.
fn open_fix(view: &mut PaletteView, window: &mut Window, cx: &mut Context<PaletteView>) {
    if let Some(text) = cx.global_mut::<Shell>().fix.take() {
        view.open_search(palette::fix_layout(text), window, cx);
    }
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
    // Not for the next time.
    cx.global_mut::<Shell>().fix = None;
    hide_popup(PALETTE, cx);
}

/// Closes a popup if it is open.
pub(super) fn hide_popup(popup: Popup, cx: &mut App) {
    let slot = std::mem::replace(popup.slot(cx), Slot::Closed);
    if let Slot::Open(window) = slot {
        close(window, cx);
    }
    give_back(popup, cx);
}

/// Says whether what is typed from now on is typed in the popup.
fn keyboard_changed(popup: Popup, has_keyboard: bool, cx: &mut App) {
    let find = |cx: &App| {
        let unread = &cx.global::<Shell>().unread;
        unread.iter().position(|(name, _)| *name == popup.name)
    };
    if find(cx).is_none() && has_keyboard && popup.stays.is_some() {
        // It is back in a window that had given it back.
        let unread = Services::global(cx).typing.popup();
        (cx.global_mut::<Shell>().unread).push((popup.name, unread));
    }
    let Some(at) = find(cx) else {
        return;
    };
    let window = &cx.global::<Shell>().unread[at].1;
    match has_keyboard {
        true => window.has_keyboard(),
        false => window.lost_keyboard(),
    }
    if !has_keyboard && popup.stays.is_some() {
        // It is open, but what is typed is for another window until it has the keyboard again.
        give_back(popup, cx);
    }
}

fn give_back(popup: Popup, cx: &mut App) {
    let unread = &mut cx.global_mut::<Shell>().unread;
    if let Some(at) = unread.iter().position(|(name, _)| *name == popup.name) {
        let (_, window) = unread.remove(at);
        super::give_back(window, cx);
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
        cx.background_executor().timer(HAND_OVER).await;
        for _ in 0..LOOKS {
            if cx.update(|cx| Services::global(cx).input.focus().is_settled()) {
                break;
            }
            cx.background_executor().timer(LOOK).await;
        }
        cx.update(|cx| after.run(cx));
    })
    .detach();
}

pub(super) fn close(window: WindowHandle<Root>, cx: &mut App) {
    // A popup hides itself while its window is being updated.
    cx.defer(move |cx| {
        // Fails when the system closed the window first.
        let _ = window.update(cx, |_, window, _| window.remove_window());
    });
}

/// The kinds of window to try, best first.
#[cfg(not(target_os = "linux"))]
pub(super) fn window_kinds(_: &App) -> Vec<WindowKind> {
    vec![WindowKind::PopUp]
}

/// The kinds of window to try, best first.
#[cfg(target_os = "linux")]
pub(super) fn window_kinds(cx: &App) -> Vec<WindowKind> {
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

/// Makes a layer as large as what the panels leave free of the screen.
#[cfg(target_os = "linux")]
fn over_the_screen(kind: WindowKind) -> WindowKind {
    use gpui_kit::layer_shell::{Anchor, LayerShellOptions};

    match kind {
        WindowKind::LayerShell(options) => WindowKind::LayerShell(LayerShellOptions {
            anchor: Anchor::all(),
            ..options
        }),
        kind => kind,
    }
}

#[cfg(not(target_os = "linux"))]
fn over_the_screen(kind: WindowKind) -> WindowKind {
    kind
}

/// For tests, whose windows are never layers: a window that would be one over the whole screen is treated as
/// such, on the pretended display.
#[derive(Default)]
pub struct PretendLayers;

impl Global for PretendLayers {}

/// The size of a window with this one of its content, in design pixels: with the shadow, and not larger than
/// the display.
fn outer_size(content: (f32, f32), cx: &App) -> Size<Pixels> {
    theme::window_size(content, cx) + size(px(2.0 * SHADOW), px(2.0 * SHADOW))
}

fn open(popup: Popup, kind: WindowKind, cx: &mut App) -> Task<Result<WindowHandle<Root>>> {
    let mut bounds = WindowBounds::centered(None, outer_size(popup.size, cx), cx).get_bounds();
    if let Some(largest) = popup.stays {
        // Where the system does not place it, it grows downwards. Then it is in the middle.
        let largest = WindowBounds::centered(None, outer_size(largest, cx), cx);
        bounds.origin.y = largest.get_bounds().origin.y;
    }
    let is_layer = is_layer(&kind);
    let is_pretended = cx.has_global::<PretendLayers>();
    let ground = popup.moves.filter(|_| is_layer || is_pretended);
    if ground.is_some() {
        // Anchored to every edge and without a size of its own, it gets that of the screen.
        let display = cx.primary_display().filter(|_| is_pretended);
        bounds = display.map_or(Bounds::default(), |display| display.bounds());
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind,
        is_movable: popup.moves.is_some(),
        is_resizable: false,
        is_minimizable: false,
        window_background: theme::window_background(cx),
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        window.set_window_title(popup.title);
        native_window::round_corners(window, radius::PANEL);
        theme::follow_system(window);
        let root = (popup.build)(window, cx);
        if let Some(ground) = ground {
            root.update(cx, |root, cx| ground(root, window, cx));
        }
        root.update(cx, |root, cx| {
            if is_layer {
                theme::Frame::set_layer(root, cx);
            }
            if window.is_window_active() {
                keyboard_changed(popup, true, cx);
            }
            // The first change is the window getting the focus.
            cx.observe_window_activation(window, move |_, window, cx| {
                keyboard_changed(popup, window.is_window_active(), cx);
                if !window.is_window_active() && popup.stays.is_none() {
                    log::debug!("{} lost the focus", popup.name);
                    cx.defer(move |cx| hide_popup(popup, cx));
                }
            })
            .detach();
        });
        // The system may close it by itself, such as a layer with its screen.
        let handle = window.window_handle().downcast::<Root>();
        cx.observe_release(&root, move |_, cx| {
            cx.defer(move |cx| {
                if handle.is_some_and(|window| popup.is_in(window, cx)) {
                    hide_popup(popup, cx);
                }
            });
        })
        .detach();
        window.on_window_should_close(cx, move |_, cx| {
            cx.defer(move |cx| hide_popup(popup, cx));
            false
        });
        root
    })
}

fn build(window: &mut Window, cx: &mut App) -> Entity<Root> {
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
        open_fix(view, window, cx);
    });
    cx.new(|cx| Root::new(view, window, cx))
}

#[cfg(target_os = "linux")]
fn is_layer(kind: &WindowKind) -> bool {
    matches!(kind, WindowKind::LayerShell(_))
}

#[cfg(not(target_os = "linux"))]
fn is_layer(_: &WindowKind) -> bool {
    false
}
