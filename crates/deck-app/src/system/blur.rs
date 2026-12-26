//! The blurred area behind a window on Wayland.
//!
//! GPUI asks for a blur itself, through `ext-background-effect-v1`, and gets the shape right: the
//! rounded frame of the window, relative to the surface as the protocol wants it. KWin before
//! 6.8.5 misplaces that. It takes the area as relative to the frame of the window, and for a window
//! that draws its own shadow the frame starts a shadow's width inside the surface. So the blurred
//! area is too far right and down by 20 pixels: the upper and left 20 pixels of the window are not
//! blurred, and at the lower right the blur is cut off at the frame, without the round corner.
//! KDE bug 529559, fixed by KWin's commit 8bd45988 (66623b13 in Plasma 6.8). A layer has no frame
//! apart from its surface and was never affected.
//!
//! GPUI cannot be told another area, and a surface has one area only. So where the protocol is
//! there, windows open without GPUI's blur and [`Blur`] asks for it, over GPUI's own connection,
//! in the coordinates that the running KWin goes by. Once nobody has a KWin before 6.8.5, this
//! module can go and [`crate::theme::window_background`] can ask GPUI again.

use crate::theme::rounded::{self, Radii};
use gpui_kit::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::time::Duration;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1;
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1;

/// The first KWin that takes the area as relative to the surface.
const FIXED_KWIN: [u32; 3] = [6, 8, 5];

/// How long KWin gets to say its version.
const PATIENCE: Duration = Duration::from_millis(500);

/// What the running compositor does with the area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compositor {
    /// Whether it takes the area as relative to the frame of the window, and not to the surface.
    from_frame: bool,
}

impl Compositor {
    /// Asks the compositor. `None` if it does not have the protocol; GPUI may know another.
    pub fn detect(is_kwin: bool) -> Option<Self> {
        let connection = Connection::connect_to_env()
            .inspect_err(|error| log::warn!("the blur of windows is left to GPUI: {error}"))
            .ok()?;
        let (globals, _queue) = registry_queue_init::<Events>(&connection).ok()?;
        let wanted = ExtBackgroundEffectManagerV1::interface().name;
        let has_protocol = globals
            .contents()
            .with_list(|list| list.iter().any(|global| global.interface == wanted));
        if !has_protocol {
            return None;
        }
        let version = if is_kwin { kwin_version() } else { None };
        let from_frame = version.is_some_and(|version| version < FIXED_KWIN);
        log::debug!("blurs behind windows; KWin {version:?}, relative to frames: {from_frame}");
        Some(Self { from_frame })
    }
}

/// The version of the KWin that runs, which need not be the installed one.
fn kwin_version() -> Option<[u32; 3]> {
    let ask = || -> zbus::Result<String> {
        let bus = zbus::blocking::connection::Builder::session()?
            .method_timeout(PATIENCE)
            .build()?;
        let name = "org.kde.KWin";
        let reply = bus.call_method(Some(name), "/KWin", Some(name), "supportInformation", &())?;
        reply.body().deserialize()
    };
    match ask() {
        Ok(text) => parse_version(&text),
        Err(error) => {
            log::warn!("KWin did not say its version: {error}");
            None
        }
    }
}

fn parse_version(text: &str) -> Option<[u32; 3]> {
    let version = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("KWin version:"))?;
    let mut numbers = version.trim().split('.').map(|part| part.parse().ok());
    Some([numbers.next()??, numbers.next()??, numbers.next()??])
}

/// The visible part of a window, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// Where it starts on the surface: after the shadow.
    pub origin: (i32, i32),
    pub size: (i32, i32),
    pub radii: Radii,
    /// Whether the shadow is part of the window for the compositor, as it is for a layer.
    pub is_layer: bool,
}

impl Shape {
    /// The area to ask this compositor for.
    fn region(&self, compositor: Compositor) -> Vec<[i32; 4]> {
        let (left, top) = if compositor.from_frame && !self.is_layer {
            (0, 0)
        } else {
            self.origin
        };
        let mut region = rounded::rectangles(self.size.0, self.size.1, self.radii);
        for [x, y, ..] in &mut region {
            *x += left;
            *y += top;
        }
        region
    }
}

/// The blur of one window. Dropping it ends the blur.
pub struct Blur {
    compositor: Compositor,
    shape: Option<Shape>,
    effect: ExtBackgroundEffectSurfaceV1,
    wl_compositor: WlCompositor,
    queue: EventQueue<Events>,
    /// Behind everything that uses it.
    _connection: Connection,
}

impl Blur {
    /// Blurs what is behind this window, once it has a shape. GPUI must not have asked for a blur
    /// of the window: a second request is an error that ends the connection.
    pub fn new(window: &Window, compositor: Compositor) -> Option<Self> {
        let RawWindowHandle::Wayland(surface) =
            HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        let RawDisplayHandle::Wayland(display) =
            HasDisplayHandle::display_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        // SAFETY: the display is of GPUI's connection, which stays open as long as a window is.
        // `Frame`, which owns this, belongs to the window and drops it before the application
        // ends. A guest backend does not close the display, and has an event queue of its own.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        // SAFETY: the surface belongs to the window, which is borrowed for the whole function, and
        // is not used after it.
        let surface =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(&connection, surface).ok()?;

        let (globals, queue): (GlobalList, _) = registry_queue_init(&connection)
            .inspect_err(|error| log::warn!("no blur behind the window: {error}"))
            .ok()?;
        let handle: QueueHandle<Events> = queue.handle();
        let wl_compositor: WlCompositor = globals.bind(&handle, 1..=4, ()).ok()?;
        let manager: ExtBackgroundEffectManagerV1 = globals.bind(&handle, 1..=1, ()).ok()?;
        let effect = manager.get_background_effect(&surface, &handle, ());
        manager.destroy();
        Some(Self {
            compositor,
            shape: None,
            effect,
            wl_compositor,
            queue,
            _connection: connection,
        })
    }

    /// Makes the blur follow the window. It shows with the next frame, as the size of the window
    /// does. To be called while that is drawn.
    pub fn set_shape(&mut self, shape: Shape) {
        if self.shape == Some(shape) {
            return;
        }
        self.shape = Some(shape);
        let region = self.wl_compositor.create_region(&self.queue.handle(), ());
        for [x, y, width, height] in shape.region(self.compositor) {
            region.add(x, y, width, height);
        }
        self.effect.set_blur_region(Some(&region));
        region.destroy();
        // Events of these objects have nothing to say, but would pile up.
        if let Err(error) = self.queue.dispatch_pending(&mut Events) {
            log::debug!("the blur of a window: {error}");
        }
    }
}

impl Drop for Blur {
    fn drop(&mut self) {
        // Allowed after the surface is gone, too.
        self.effect.destroy();
    }
}

/// Takes the events, none of which matter.
struct Events;

impl wayland_client::Dispatch<WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Events: ignore WlCompositor);
delegate_noop!(Events: ignore WlRegion);
delegate_noop!(Events: ignore ExtBackgroundEffectManagerV1);
delegate_noop!(Events: ignore ExtBackgroundEffectSurfaceV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version_of_kwin() {
        let text = "KWin Support Information:\n\nVersion\n=======\nKWin version: 6.8.4\nQt \
                    Version: 6.12.1\n";
        assert_eq!(parse_version(text), Some([6, 8, 4]));
        assert_eq!(parse_version("KWin version: 6.8"), None);
        assert_eq!(parse_version("Qt Version: 6.12.1"), None);
        for (version, is_fixed) in [
            ([6, 7, 6], false),
            ([6, 8, 4], false),
            ([6, 8, 5], true),
            ([6, 8, 90], true),
            ([6, 9, 0], true),
        ] {
            assert_eq!(version >= FIXED_KWIN, is_fixed, "{version:?}");
        }
    }

    /// The bounds of what a compositor blurs, relative to the frame of the window: it cuts the
    /// area off there.
    fn blurred(shape: Shape, from_frame: bool) -> Vec<[i32; 4]> {
        let shadow = if shape.is_layer { (0, 0) } else { shape.origin };
        let mut region = shape.region(Compositor { from_frame });
        if !from_frame {
            for [x, y, ..] in &mut region {
                *x -= shadow.0;
                *y -= shadow.1;
            }
        }
        region
    }

    #[test]
    fn every_kwin_blurs_the_same_area() {
        let mut shape = Shape {
            origin: (20, 20),
            size: (900, 600),
            radii: [12; 4],
            is_layer: false,
        };
        for size in [(900, 600), (901, 640), (300, 200)] {
            shape.size = size;
            let frame = rounded::rectangles(size.0, size.1, shape.radii);
            assert_eq!(blurred(shape, true), frame);
            assert_eq!(blurred(shape, false), frame);
        }
        // Tiled to the left half of the screen: no shadow and no round corners there.
        shape.origin = (0, 20);
        shape.radii = [0, 12, 0, 12];
        assert_eq!(blurred(shape, true), blurred(shape, false));
        // Maximized.
        shape.origin = (0, 0);
        shape.radii = [0; 4];
        assert_eq!(blurred(shape, true), [[0, 0, 300, 200]]);
    }

    /// Fullscreen, or with the compositor's own decoration: the surface is all of the content.
    #[test]
    fn without_a_frame_of_its_own_all_of_the_window_is_blurred() {
        let shape = Shape {
            origin: (0, 0),
            size: (1800, 1200),
            radii: [0; 4],
            is_layer: false,
        };
        for from_frame in [true, false] {
            let region = shape.region(Compositor { from_frame });
            assert_eq!(region, [[0, 0, 1800, 1200]]);
        }
    }

    #[test]
    fn a_layer_includes_its_shadow() {
        let shape = Shape {
            origin: (20, 20),
            size: (750, 480),
            radii: [0; 4],
            is_layer: true,
        };
        for from_frame in [true, false] {
            let region = shape.region(Compositor { from_frame });
            assert_eq!(region, [[20, 20, 750, 480]]);
        }
    }
}
