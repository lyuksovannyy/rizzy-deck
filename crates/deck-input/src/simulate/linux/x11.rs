//! The XTEST extension of an X server.
//!
//! It needs no permission in an X11 session. In a Wayland session, use uinput: there the events end
//! in Xwayland and reach X11 windows at most, and on KDE Plasma Xwayland hands them to KWin, which
//! drops them without an error until the person allows it.
//!
//! It was run against a separate Xwayland server with a window manager of the tests: pointer,
//! buttons, keys and text arrive. That server ignores modifier keys from XTEST, so shortcuts were
//! only seen working through KWin. It was not run against X.Org.

use super::exact::ExactKeys;
use super::text::{Typist, batches, keysym};
use crate::display::{self, Display, Point, Rect};
use crate::error::{InputError, Result};
use crate::simulate::{Backend, Remainder, TextOptions};
use crate::x11::{connect, error};
use deck_core::injected::{Out, OwnInput, Private};
use deck_core::keys::{Key, MouseButton};
use std::time::Duration;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::{self, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;

/// How long applications get to read a changed keyboard mapping. They ask the server for it when
/// they see the change, so a character sent too early would use the old one.
const MAPPING_PAUSE: Duration = Duration::from_millis(30);

/// How long applications get to read the last characters before their keycodes mean something else.
/// With 30 ms, a computer under heavy load was seen to mix up long texts.
const READ_PAUSE: Duration = Duration::from_millis(100);

/// The XTEST [`Backend`].
pub struct XtestBackend {
    connection: Xtest,
    typist: Typist,
    wheel: (Remainder, Remainder),
    own: OwnInput,
}

/// A connection to a server that has XTEST.
pub(super) struct Xtest {
    connection: RustConnection,
    screen: usize,
}

impl Xtest {
    pub(super) fn open() -> Result<Self> {
        let (connection, screen) = connect()?;
        let present = connection
            .extension_information(xtest::X11_EXTENSION_NAME)
            .map_err(error)?
            .is_some();
        if !present {
            return Err(InputError::unsupported(
                "simulating input through X11",
                "the X server has no XTEST extension",
            ));
        }
        connection
            .xtest_get_version(2, 2)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        Ok(Self { connection, screen })
    }

    fn root(&self) -> u32 {
        self.connection.setup().roots[self.screen].root
    }

    /// Sends an event and waits until the server has handled it.
    fn send(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        self.connection
            .xtest_fake_input(kind, detail, 0, self.root(), x, y, 0)
            .map_err(error)?
            .check()
            .map_err(error)
    }

    fn key(&self, key: Key, down: bool) -> Result<()> {
        let kind = if down {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        self.send(kind, keycode(key)?, 0, 0)
    }

    fn click(&self, button: u8) -> Result<()> {
        self.send(BUTTON_PRESS_EVENT, button, 0, 0)?;
        self.send(BUTTON_RELEASE_EVENT, button, 0, 0)
    }
}

impl XtestBackend {
    /// Connects to `DISPLAY`, unless
    /// [`NO_INPUT_DEVICES_ENV`](deck_core::platform::NO_INPUT_DEVICES_ENV) is set.
    pub fn open(text: TextOptions, own: OwnInput) -> Result<Self> {
        crate::simulate::check_allowed(deck_core::platform::input_devices_allowed())?;
        Ok(Self {
            connection: Xtest::open()?,
            typist: Typist::new(text),
            wheel: Default::default(),
            own,
        })
    }
}

/// The X11 keycode, which is the evdev code plus 8 in every X server of the last decade.
fn keycode(key: Key) -> Result<u8> {
    u8::try_from(key.to_evdev() + 8).map_err(|_| InputError::UnmappedKey {
        backend: "xtest",
        key,
    })
}

fn coordinate(value: f64) -> i16 {
    value.floor().clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

/// The wheel is four buttons that click once per notch: up, down, left and right.
fn wheel_buttons(dx: i32, dy: i32) -> impl Iterator<Item = u8> {
    [(dy, 4, 5), (dx, 6, 7)]
        .into_iter()
        .flat_map(|(count, back, forward)| {
            let button = if count < 0 { back } else { forward };
            std::iter::repeat_n(button, count.unsigned_abs() as usize)
        })
}

impl ExactKeys for Xtest {
    fn is_alive(&mut self) -> bool {
        let sent = self.connection.get_input_focus();
        sent.is_ok_and(|cookie| cookie.reply().is_ok())
    }

    fn press(&mut self, key: Key, down: bool) -> Result<()> {
        self.key(key, down)
    }
}

/// A key on its way to the server, which has always handled it when this returns.
struct Press<'a>(&'a Xtest, Key);

impl Out<InputError> for Press<'_> {
    fn write(&mut self, down: bool) -> Result<()> {
        self.0.key(self.1, down)
    }

    fn has_exact(&mut self) -> bool {
        true
    }
}

fn press_key(own: &OwnInput, connection: &Xtest, key: Key, down: bool) -> Result<()> {
    let mut out = Press(connection, key);
    if down {
        own.press(key, &mut out)
    } else {
        own.release(key, &mut out)
    }
}

impl Backend for XtestBackend {
    fn name(&self) -> &'static str {
        "xtest"
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        press_key(&self.own, &self.connection, key, down)
    }

    fn private(&self) -> Option<Private> {
        Some(self.own.private())
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        let detail = button.to_x11().ok_or(InputError::UnmappedButton {
            backend: "xtest",
            button,
        })?;
        let kind = if down {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        self.connection.send(kind, detail, 0, 0)
    }

    fn move_to(&mut self, point: Point, _desktop: Rect) -> Result<()> {
        // A detail of 0 makes the position absolute.
        self.connection.send(
            MOTION_NOTIFY_EVENT,
            0,
            coordinate(point.x),
            coordinate(point.y),
        )
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        let part = |value: i32| value.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        self.connection
            .send(MOTION_NOTIFY_EVENT, 1, part(dx), part(dy))
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()> {
        let notches = (self.wheel.0.take(dx), self.wheel.1.take(dy));
        wheel_buttons(notches.0, notches.1).try_for_each(|button| self.connection.click(button))
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        let (own, connection) = (&self.own, &self.connection);
        self.typist
            .type_text(text, &mut |key, down| press_key(own, connection, key, down))
    }

    fn displays(&mut self) -> Result<Vec<Display>> {
        display::linux::x11_displays(&self.connection.connection, self.connection.screen)
    }
}

/// Types characters by lending them keycodes that the layout does not use.
pub(super) struct X11Typist(Xtest);

impl X11Typist {
    pub fn open() -> Result<Self> {
        Xtest::open().map(Self)
    }

    pub fn type_text(&mut self, text: &str, delay: Duration) -> Result<()> {
        let connection = &self.0.connection;
        let setup = connection.setup();
        let first = setup.min_keycode;
        let count = setup.max_keycode - first + 1;
        let mapping = connection
            .get_keyboard_mapping(first, count)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        let columns = mapping.keysyms_per_keycode;
        let unused = unused_keycodes(first, columns.into(), &mapping.keysyms);
        if unused.is_empty() {
            return Err(InputError::unsupported(
                "typing any character through X11",
                "the keyboard layout uses every keycode",
            ));
        }
        let mut result = Ok(());
        let mut borrowed = 0;
        for (index, (characters, part)) in batches(text, unused.len()).into_iter().enumerate() {
            if index > 0 {
                std::thread::sleep(READ_PAUSE);
            }
            borrowed = borrowed.max(characters.len());
            result = self.type_batch(&characters, part, &unused, columns, delay);
            if result.is_err() {
                break;
            }
        }
        // The last characters have to be read with the mapping they were sent for.
        std::thread::sleep(READ_PAUSE);
        for code in &unused[..borrowed] {
            result = result.and(self.map(*code, columns, 0));
        }
        result
    }

    fn type_batch(
        &self,
        characters: &[char],
        text: &str,
        keycodes: &[u8],
        columns: u8,
        delay: Duration,
    ) -> Result<()> {
        for (character, code) in characters.iter().zip(keycodes) {
            self.map(*code, columns, keysym(*character))?;
        }
        std::thread::sleep(MAPPING_PAUSE);
        for character in text.chars() {
            let index = characters.iter().position(|c| *c == character);
            let Some(code) = index.and_then(|index| keycodes.get(index)) else {
                continue; // Not possible: a batch lists all its characters.
            };
            self.0.send(KEY_PRESS_EVENT, *code, 0, 0)?;
            self.0.send(KEY_RELEASE_EVENT, *code, 0, 0)?;
            std::thread::sleep(delay);
        }
        Ok(())
    }

    /// Gives a keycode the same keysym in every column, so that Shift and the layout do not matter.
    fn map(&self, keycode: u8, columns: u8, keysym: u32) -> Result<()> {
        self.0
            .connection
            .change_keyboard_mapping(1, keycode, columns, &vec![keysym; columns.into()])
            .map_err(error)?
            .check()
            .map_err(error)
    }
}

/// The keycodes without any keysym, highest first: low ones are more likely to be real keys.
fn unused_keycodes(first: u8, columns: usize, keysyms: &[u32]) -> Vec<u8> {
    if columns == 0 {
        return Vec::new();
    }
    keysyms
        .chunks(columns)
        .zip(first..=u8::MAX)
        .filter(|(symbols, _)| symbols.iter().all(|symbol| *symbol == 0))
        .map(|(_, code)| code)
        .rev()
        .collect::<Vec<_>>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_unused_keycodes() {
        let keysyms = [0x61, 0x41, 0, 0, 0, 0x20, 0, 0];
        assert_eq!(unused_keycodes(8, 2, &keysyms), [11, 9]);
        assert!(unused_keycodes(8, 0, &[]).is_empty());
        // The list may go up to the last keycode.
        assert_eq!(unused_keycodes(254, 1, &[0, 0]), [255, 254]);
    }

    #[test]
    fn keycodes_are_evdev_plus_eight() {
        assert_eq!(keycode(Key::Escape).unwrap(), 9);
        assert_eq!(keycode(Key::A).unwrap(), 38);
    }

    #[test]
    fn wheel_buttons_have_a_direction() {
        let buttons = |dx, dy| wheel_buttons(dx, dy).collect::<Vec<_>>();
        assert_eq!(buttons(-1, 2), [5, 5, 6]);
        assert_eq!(buttons(3, -1), [4, 7, 7, 7]);
        assert!(buttons(0, 0).is_empty());
    }

    #[test]
    fn coordinates_stay_in_range() {
        assert_eq!(coordinate(100.7), 100);
        assert_eq!(coordinate(1e9), i16::MAX);
    }
}
