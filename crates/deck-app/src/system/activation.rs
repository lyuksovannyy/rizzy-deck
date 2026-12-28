//! The right to come to the front on Wayland, which goes from one process to another as a token.
//!
//! A desktop puts a token into the environment of a program that the user has just started. GPUI uses the one of
//! its own process for its first window. When a second process hands its command to the running deck, the token
//! has to go along, and GPUI has no way to use it for a window: so this asks the compositor, over GPUI's own
//! connection, as [`super::blur`] does. On Windows [`super::foreground`] passes the right on; other systems have no
//! such rule.

use gpui_kit::Window;

/// Where a desktop puts the token.
const VARIABLE: &str = "XDG_ACTIVATION_TOKEN";

/// The token this process was started with. It is for the window that the command opens or shows.
pub fn take_token() -> Option<String> {
    let token = std::env::var(VARIABLE).ok()?;
    (cfg!(target_os = "linux") && !token.is_empty()).then_some(token)
}

/// Brings a window to the front with a token of another process.
pub fn activate(window: &Window, token: &str) {
    #[cfg(target_os = "linux")]
    if let Err(problem) = wayland::activate(window, token) {
        log::debug!("a window may stay behind others: {problem}");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, token);
}

#[cfg(target_os = "linux")]
mod wayland {
    use gpui_kit::Window;
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, EventQueue, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

    pub fn activate(window: &Window, token: &str) -> Result<(), Box<dyn std::error::Error>> {
        let surface = HasWindowHandle::window_handle(window)?.as_raw();
        let display = HasDisplayHandle::display_handle(window)?.as_raw();
        let (RawWindowHandle::Wayland(surface), RawDisplayHandle::Wayland(display)) =
            (surface, display)
        else {
            // On X11, where GPUI's own way is enough.
            return Ok(());
        };
        // SAFETY: the display is of GPUI's connection, which stays open as long as a window is, and this one is
        // borrowed. A guest backend does not close the display, and has an event queue of its own.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        // SAFETY: the surface belongs to the window, which is borrowed for the whole function, and is not used
        // after it.
        let surface =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }?;
        let surface = WlSurface::from_id(&connection, surface)?;
        let (globals, queue): (GlobalList, EventQueue<Events>) = registry_queue_init(&connection)?;
        let activation: XdgActivationV1 = globals.bind(&queue.handle(), 1..=1, ())?;
        activation.activate(token.to_owned(), &surface);
        activation.destroy();
        connection.flush()?;
        Ok(())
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

    delegate_noop!(Events: ignore XdgActivationV1);
}
