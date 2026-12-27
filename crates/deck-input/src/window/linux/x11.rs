//! X11. The window manager keeps the focused window in `_NET_ACTIVE_WINDOW` on the root window.
//! Under Xwayland the property only knows X11 windows.

use super::with_process;
use crate::display::Rect;
use crate::display::linux::x11_displays;
use crate::error::{InputError, Result};
use crate::window::{FocusedWindow, WindowEvents, WindowWatcher, events};
use crate::x11::{connect, error};
use std::sync::Arc;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt, CreateWindowAux,
    EventMask, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

x11rb::atom_manager! {
    /// The atoms that are needed.
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _MOTIF_WM_HINTS,
        _NET_CLIENT_LIST,
        _NET_FRAME_EXTENTS,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        UTF8_STRING,
        RIZZY_DECK_STOP,
    }
}

/// How many open windows are listed at most.
const MAX_CLIENTS: u32 = 1024;

/// Watches the focused window of an X server.
pub struct X11Watcher(Arc<Server>);

struct Server {
    connection: RustConnection,
    screen: usize,
    root: Window,
    atoms: Atoms,
}

impl X11Watcher {
    /// Connects to `DISPLAY`. Fails if the window manager does not keep the property.
    pub fn open() -> Result<Self> {
        let server = Server::connect()?;
        if server
            .windows(server.root, server.atoms._NET_ACTIVE_WINDOW, 1)?
            .is_none()
        {
            return Err(InputError::unsupported(
                "finding the focused window",
                "the window manager does not set _NET_ACTIVE_WINDOW",
            ));
        }
        Ok(Self(Arc::new(server)))
    }
}

/// The process of an X11 window.
pub(super) fn window_pid(window: Window) -> Option<u32> {
    Server::connect().ok()?.pid(window)
}

impl Server {
    fn connect() -> Result<Self> {
        let (connection, screen) = connect()?;
        let root = connection.setup().roots[screen].root;
        let atoms = Atoms::new(&connection)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        Ok(Self {
            connection,
            screen,
            root,
            atoms,
        })
    }

    /// The first numbers of a property of type window. `None` if the property is not there.
    fn windows(&self, window: Window, property: Atom, most: u32) -> Result<Option<Vec<Window>>> {
        let reply = self
            .connection
            .get_property(false, window, property, AtomEnum::WINDOW, 0, most)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        // An empty list is one, too; a property that is not there has no type.
        Ok(reply.value32().map(Iterator::collect))
    }

    /// A property as bytes. A window can go away at any time, so errors mean nothing.
    fn bytes(&self, window: Window, property: Atom, kind: Atom) -> Option<Vec<u8>> {
        let reply = self
            .connection
            .get_property(false, window, property, kind, 0, 64 * 1024)
            .ok()?
            .reply()
            .ok()?;
        (!reply.value.is_empty()).then_some(reply.value)
    }

    fn title(&self, window: Window) -> String {
        if let Some(name) = self.bytes(window, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING) {
            return String::from_utf8_lossy(&name).into_owned();
        }
        // Old programs only have the Latin-1 name.
        self.bytes(window, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into())
            .map(|name| name.into_iter().map(char::from).collect())
            .unwrap_or_default()
    }

    /// The first numbers of a property, for what may be gone. `None` if it is not there.
    fn numbers(&self, window: Window, property: Atom) -> Option<Vec<u32>> {
        let reply = self
            .connection
            .get_property(false, window, property, AtomEnum::ANY, 0, 64)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.value32()?.collect())
    }

    fn pid(&self, window: Window) -> Option<u32> {
        self.numbers(window, self.atoms._NET_WM_PID)?
            .first()
            .copied()
    }

    /// Whether a window is full screen, or does the same without saying so, as many games do. `None`
    /// if the window is gone.
    fn is_fullscreen(&self, window: Window) -> Option<bool> {
        let atoms = &self.atoms;
        // A window without any state may not have the property.
        let state = self.numbers(window, atoms._NET_WM_STATE);
        let state = state.unwrap_or_default();
        if state.contains(&atoms._NET_WM_STATE_FULLSCREEN) {
            return Some(true);
        }
        let area = self.area(window)?;
        let is_maximized = state.contains(&atoms._NET_WM_STATE_MAXIMIZED_HORZ)
            || state.contains(&atoms._NET_WM_STATE_MAXIMIZED_VERT);
        // Maximized windows can have the size of the screen as well, and so has the desktop.
        if is_maximized
            || !has_no_frame(
                self.numbers(window, atoms._MOTIF_WM_HINTS).as_deref(),
                self.numbers(window, atoms._NET_FRAME_EXTENTS).as_deref(),
            )
            || (self.numbers(window, atoms._NET_WM_WINDOW_TYPE))
                .is_some_and(|kinds| kinds.contains(&atoms._NET_WM_WINDOW_TYPE_DESKTOP))
        {
            return Some(false);
        }
        let displays = x11_displays(&self.connection, self.screen).ok()?;
        Some(displays.iter().any(|display| display.rect == area))
    }

    /// Where a window is on the desktop.
    fn area(&self, window: Window) -> Option<Rect> {
        let size = self.connection.get_geometry(window).ok()?.reply().ok()?;
        let place = self
            .connection
            .translate_coordinates(window, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect {
            x: place.dst_x.into(),
            y: place.dst_y.into(),
            width: size.width.into(),
            height: size.height.into(),
        })
    }

    /// The focused window.
    fn active(&self) -> Result<Option<Window>> {
        Ok(self
            .windows(self.root, self.atoms._NET_ACTIVE_WINDOW, 1)?
            .and_then(|windows| windows.first().copied())
            .filter(|window| *window != 0))
    }

    fn describe(&self, window: Window) -> FocusedWindow {
        let class = self
            .bytes(window, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())
            .map(|value| class_name(&value))
            .unwrap_or_default();
        FocusedWindow {
            id: Some(window.to_string()),
            fullscreen: self.is_fullscreen(window),
            ..with_process(class, self.title(window), self.pid(window))
        }
    }

    fn select(&self, window: Window, mask: EventMask) -> Result<()> {
        self.connection
            .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask))
            .map_err(error)?
            .check()
            .map_err(error)
    }
}

/// Whether a window has no frame of the window manager: it asks for none in the hints of Motif, or the
/// window manager says that it gave it none. If neither says a thing, nobody knows, and that is no.
fn has_no_frame(motif: Option<&[u32]>, extents: Option<&[u32]>) -> bool {
    // The flags, of which the second bit says that the third number, the decorations, counts.
    let asks_for_none = matches!(motif, Some([flags, _, 0, ..]) if flags & 2 != 0);
    let has_none = matches!(extents, Some([0, 0, 0, 0]));
    asks_for_none || has_none
}

/// `WM_CLASS` has the instance and the class, each with a zero byte after it.
fn class_name(value: &[u8]) -> String {
    let mut parts = value.split(|byte| *byte == 0);
    let instance = parts.next().unwrap_or_default();
    let class = parts.next().filter(|class| !class.is_empty());
    class
        .unwrap_or(instance)
        .iter()
        .copied()
        .map(char::from)
        .collect()
}

impl WindowWatcher for X11Watcher {
    fn backend(&self) -> &'static str {
        "x11"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        Ok(self.0.active()?.map(|window| self.0.describe(window)))
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        let server = &self.0;
        let clients = server
            .windows(server.root, server.atoms._NET_CLIENT_LIST, MAX_CLIENTS)?
            .ok_or_else(|| {
                InputError::unsupported(
                    "listing the open windows",
                    "the window manager does not set _NET_CLIENT_LIST",
                )
            })?;
        let windows = clients.into_iter().map(|window| server.describe(window));
        // Panels and windows that were closed meanwhile have no name.
        Ok(windows
            .filter(|window| !window.app_id.is_empty() && !window.title.is_empty())
            .collect())
    }

    fn watch(&self) -> Result<WindowEvents> {
        // A connection of its own, because each event goes to one reader only.
        let server = Arc::new(Server::connect()?);
        server.select(server.root, EventMask::PROPERTY_CHANGE)?;
        // An invisible window, to which `stop` sends a message that wakes the thread.
        let inbox = server.connection.generate_id().map_err(error)?;
        server
            .connection
            .create_window(
                0,
                inbox,
                server.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new(),
            )
            .map_err(error)?
            .check()
            .map_err(error)?;

        let waker = server.clone();
        let (mut publisher, events) = events(move || {
            let stop = waker.atoms.RIZZY_DECK_STOP;
            let message = ClientMessageEvent::new(32, inbox, stop, [0; 5]);
            let connection = &waker.connection;
            // An empty mask sends it to the client that made the window.
            let _ = connection.send_event(false, inbox, EventMask::NO_EVENT, message);
            let _ = connection.flush();
        });
        std::thread::Builder::new()
            .name("deck-x11-focus".into())
            .spawn(move || {
                let mut active = None;
                let mut fullscreen = None;
                let mut refresh = true;
                loop {
                    if refresh {
                        let now = server.active().unwrap_or_default();
                        if now != active {
                            // Title changes come from the window itself. It may be gone already.
                            if let Some(window) = active {
                                let _ = server.select(window, EventMask::NO_EVENT);
                            }
                            if let Some(window) = now {
                                let mask = EventMask::PROPERTY_CHANGE;
                                let mask = mask | EventMask::STRUCTURE_NOTIFY;
                                let _ = server.select(window, mask);
                            }
                            active = now;
                        }
                        let window = active.map(|window| server.describe(window));
                        fullscreen = window.as_ref().and_then(|window| window.fullscreen);
                        if !publisher.publish(window) {
                            break;
                        }
                    }
                    refresh = match server.connection.wait_for_event() {
                        Ok(Event::PropertyNotify(event)) => {
                            let names = [
                                server.atoms._NET_WM_NAME,
                                AtomEnum::WM_NAME.into(),
                                server.atoms._NET_WM_STATE,
                            ];
                            if event.window == server.root {
                                event.atom == server.atoms._NET_ACTIVE_WINDOW
                            } else {
                                Some(event.window) == active && names.contains(&event.atom)
                            }
                        }
                        // Comes many times a second while a window is moved.
                        Ok(Event::ConfigureNotify(event)) => {
                            Some(event.window) == active
                                && server.is_fullscreen(event.window) != fullscreen
                        }
                        Ok(Event::ClientMessage(event))
                            if event.type_ == server.atoms.RIZZY_DECK_STOP =>
                        {
                            break;
                        }
                        Ok(_) => false,
                        Err(error) => {
                            log::debug!("the X server is gone: {error}");
                            break;
                        }
                    };
                }
            })
            .map_err(|error| InputError::os("starting the window watcher", error))?;
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_is_the_second_name() {
        assert_eq!(class_name(b"navigator\0Firefox\0"), "Firefox");
        assert_eq!(class_name(b"xterm\0\0"), "xterm");
        assert_eq!(class_name(b"xterm"), "xterm");
        assert_eq!(class_name(b""), "");
    }

    #[test]
    fn a_window_has_no_frame_only_if_somebody_says_so() {
        assert!(has_no_frame(Some(&[2, 0, 0, 0, 0]), None));
        assert!(has_no_frame(None, Some(&[0; 4])));
        assert!(!has_no_frame(None, None));
        assert!(!has_no_frame(Some(&[2, 0, 1, 0, 0]), Some(&[1, 1, 20, 1])));
        // The hints are about something else.
        assert!(!has_no_frame(Some(&[1, 0, 0, 0, 0]), None));
        assert!(!has_no_frame(Some(&[]), Some(&[])));
    }

    #[test]
    #[ignore = "needs an X server with a window manager"]
    fn watching_starts_and_stops() {
        let watcher = X11Watcher::open().unwrap();
        let current = watcher.current().unwrap();
        println!("{current:?}");
        println!("{:?}", watcher.windows().unwrap());
        let events = watcher.watch().unwrap();
        let receiver = events.receiver().clone();
        assert_eq!(receiver.recv(), Ok(current));
        drop(events);
        // The thread ends and takes the sender with it.
        let end = receiver.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(end, Err(flume::RecvTimeoutError::Disconnected));
    }
}
