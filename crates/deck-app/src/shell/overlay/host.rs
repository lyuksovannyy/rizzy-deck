//! A surface over each screen that is always there, so that what is drawn above the other windows needs no window of
//! its own first. That takes about 0.08 s, in which a quick flick on a radial menu is over.
//!
//! It is for Wayland with layers (KDE Plasma, Hyprland, Sway, COSMIC). Elsewhere everything keeps a window of its own.
//!
//! - It is empty and lets every click through. It never has the keyboard: a layer that may have it takes it from the
//!   window below as soon as it is there, and which it is can only be said when it is made (gpui-fast 0.1.24).
//! - The desktop puts the window that had the keyboard last above it. So it is only used while nothing else of ours is
//!   open; see [`super::is_alone`].
//! - It is not drawn while nothing in it changes. But it is there, also above a full screen game, which can cost the
//!   game the direct way to the screen. Whoever finds that it does writes this into the settings file, and it counts
//!   from the next start on:
//!
//!   ```toml
//!   [experimental]
//!   overlay_surface = false
//!   ```

use crate::services::{ExperimentalSettings, Services};
use crate::shell::screen_window::wayland_display;
use crate::shell::{APP_ID, PretendLayers};
use crate::theme::Tokens;
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::*;

/// What the desktop calls it.
const NAME: &str = "overlay";

#[derive(Default)]
struct Hosts {
    is_on: bool,
    surfaces: Vec<Surface>,
    /// How many were asked for.
    count: u64,
}

struct Surface {
    id: u64,
    display: DisplayId,
    /// `None` while it is on its way.
    window: Option<WindowHandle<HostView>>,
}

impl Global for Hosts {}

/// What is in the surface of a screen.
#[derive(Default)]
pub struct HostView {
    content: Option<AnyView>,
}

impl HostView {
    /// Whether nothing is drawn in it.
    pub fn is_empty(&self) -> bool {
        self.content.is_none()
    }
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.content.clone())
    }
}

/// Whether windows are layers here, or a test says so.
fn has_layers(cx: &App) -> bool {
    cx.compositor_name() == "Wayland" || cx.has_global::<PretendLayers>()
}

/// The display with this name.
pub(crate) fn display_named(name: &str, cx: &App) -> Option<DisplayId> {
    if cx.has_global::<PretendLayers>() {
        return cx.primary_display().map(|display| display.id());
    }
    wayland_display(name, cx)
}

/// Opens one over each screen, and over each that comes, where the desktop can and the settings do not say no.
pub(in crate::shell) fn start(cx: &mut App) {
    let settings: ExperimentalSettings = Services::global(cx).settings.get();
    if !has_layers(cx) || cx.has_global::<Hosts>() {
        return;
    }
    if !settings.overlay_surface {
        log::info!("the settings say no to an overlay that is always there");
        return;
    }
    cx.set_global(Hosts {
        is_on: true,
        ..Hosts::default()
    });
    cx.observe_displays(|event, cx| {
        if let DisplayEvent::Removed(gone) = event {
            let surfaces = &mut cx.global_mut::<Hosts>().surfaces;
            let at = surfaces.iter().position(|it| it.display == gone);
            if let Some(window) = at.and_then(|at| surfaces.remove(at).window) {
                remove(window, cx);
            }
        }
        // One that comes back has another id.
        cover_screens(cx);
    })
    .detach();
    cover_screens(cx);
}

/// Closes them for good.
pub(in crate::shell) fn stop(cx: &mut App) {
    if !cx.has_global::<Hosts>() {
        return;
    }
    let hosts = cx.global_mut::<Hosts>();
    hosts.is_on = false;
    for surface in std::mem::take(&mut hosts.surfaces) {
        if let Some(window) = surface.window {
            remove(window, cx);
        }
    }
}

fn remove(window: WindowHandle<HostView>, cx: &mut App) {
    // Behind the update that may be going on. Fails when the desktop closed it first, as it does with its screen.
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    });
}

fn cover_screens(cx: &mut App) {
    if !cx.global::<Hosts>().is_on {
        return;
    }
    for display in cx.displays() {
        let display = display.id();
        let hosts = cx.global_mut::<Hosts>();
        if !hosts.surfaces.iter().any(|it| it.display == display) {
            hosts.count += 1;
            let id = hosts.count;
            hosts.surfaces.push(Surface {
                id,
                display,
                window: None,
            });
            cover(id, display, cx);
        }
    }
}

fn cover(id: u64, display: DisplayId, cx: &mut App) {
    let opened = open(id, display, cx);
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| {
            let hosts = cx.global_mut::<Hosts>();
            let at = hosts.surfaces.iter().position(|it| it.id == id);
            match (opened, at) {
                (Ok(window), Some(at)) => hosts.surfaces[at].window = Some(window),
                // Its screen is gone, or the application ends.
                (Ok(window), None) => remove(window, cx),
                (Err(error), at) => {
                    log::info!("no overlay that is always there: {error:#}");
                    if let Some(at) = at {
                        hosts.surfaces.remove(at);
                    }
                    if hosts.surfaces.iter().all(|it| it.window.is_none()) {
                        // This desktop has no layers.
                        hosts.is_on = false;
                    }
                }
            }
        });
    })
    .detach();
}

fn open(id: u64, display: DisplayId, cx: &mut App) -> Task<Result<WindowHandle<HostView>>> {
    let options = WindowOptions {
        // Anchored to every edge and without a size of its own, it gets that of the screen.
        window_bounds: Some(WindowBounds::Windowed(Bounds::default())),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: format!("{APP_ID}-{NAME}"),
            layer: Layer::Overlay,
            anchor: Anchor::all(),
            // Over panels as well.
            exclusive_zone: Some(px(-1.0)),
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }),
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(display),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        // It never has the keyboard, so GPUI takes it for a window in the background and would draw it at 30
        // frames per second. Nothing is drawn while nothing changes.
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        window.set_window_title("Rizzy Deck overlay");
        window.set_input_region(Some(&[]));
        cx.new(|cx| {
            // A change of the theme blurs the background of every window.
            cx.observe_global_in::<Tokens>(window, |_, window, _| {
                window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            })
            .detach();
            // The desktop may close it by itself.
            cx.on_release(move |_, cx| {
                cx.defer(move |cx| {
                    let surfaces = &mut cx.global_mut::<Hosts>().surfaces;
                    surfaces.retain(|surface| surface.id != id);
                });
            })
            .detach();
            HostView::default()
        })
    })
}

/// Draws this above everything on a screen, with the corner of the screen as its corner. `None` if there is no surface
/// over that screen: then it needs a window of its own.
pub(crate) fn put(
    display: DisplayId,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> AnyView,
) -> Option<WindowHandle<HostView>> {
    let hosts = cx.try_global::<Hosts>()?;
    let surface = hosts.surfaces.iter().find(|it| it.display == display);
    let Some(surface) = surface else {
        // The desktop has closed it. The next one finds a new one.
        cover_screens(cx);
        return None;
    };
    let window = surface.window?;
    let put = window.update(cx, |host, window, cx| {
        host.content = Some(build(window, cx));
        cx.notify();
    });
    put.is_ok().then_some(window)
}

/// Takes it away again.
pub(crate) fn clear(window: WindowHandle<HostView>, cx: &mut App) {
    // Fails when the desktop closed it first.
    let _ = window.update(cx, |host, _, cx| {
        host.content = None;
        cx.notify();
    });
}
