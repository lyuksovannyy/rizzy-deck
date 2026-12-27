//! X11 sessions. The server knows the active layout and switches; the layouts themselves are made from
//! the names that `setxkbmap` and the desktops leave on the root window.
//!
//! Run against a separate Xwayland server, not on X.Org yet.

use super::super::{LayoutBackend, LayoutEvent, LayoutEvents};
use super::keymap::{self, Names};
use super::{mismatch, not_switched, with_locales};
use crate::error::{InputError, Result};
use crate::x11::{connect, error};
use deck_core::keys::Modifiers;
use deck_layout::Layout;
use std::sync::Arc;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xkb::{
    ConnectionExt as _, EventType, Group, ID, MapPart, NKNDetail, SelectEventsAux,
    SelectEventsAuxNewKeyboardNotify, SelectEventsAuxStateNotify, StatePart,
};
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, KeyButMask,
    ModMask, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use xkbcommon::xkb;

const SERVICE: &str = "the X server";
const NAMES: &[u8] = b"_XKB_RULES_NAMES";
const STOP: &[u8] = b"RIZZY_DECK_STOP";

pub(super) struct X11 {
    connection: RustConnection,
    root: Window,
}

fn keyboard() -> u16 {
    ID::USE_CORE_KBD.into()
}

impl X11 {
    pub fn open() -> Result<Self> {
        let (connection, screen) = connect()?;
        let root = connection.setup().roots[screen].root;
        let reply = connection
            .xkb_use_extension(1, 0)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        if !reply.supported {
            return Err(InputError::unsupported(
                "Reading the keyboard layouts",
                "the X server does not have the XKB extension",
            ));
        }
        Ok(Self { connection, root })
    }

    fn names(&self) -> Result<Names> {
        let atom = self.connection.intern_atom(false, NAMES).map_err(error)?;
        let atom = atom.reply().map_err(error)?.atom;
        let property = self
            .connection
            .get_property(false, self.root, atom, AtomEnum::STRING, 0, 1024)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        names(&property.value).ok_or_else(|| {
            InputError::service(SERVICE, "it does not have the names of the layouts")
        })
    }

    /// How many layouts are loaded.
    fn count(&self) -> Result<usize> {
        let controls = self
            .connection
            .xkb_get_controls(keyboard())
            .map_err(error)?
            .reply()
            .map_err(error)?;
        Ok(controls.num_groups.into())
    }

    /// The layouts as one keymap.
    pub fn keymap(&self) -> Result<xkb::Keymap> {
        let names = self.names()?;
        // `xkbcomp` and some tools load others without leaving names.
        match self.count()? {
            count if count == names.layouts.len() => keymap::compile(&names),
            count => Err(mismatch(SERVICE, names.layouts.len(), count)),
        }
    }

    fn group(&self) -> Result<usize> {
        let state = self
            .connection
            .xkb_get_state(keyboard())
            .map_err(error)?
            .reply()
            .map_err(error)?;
        Ok(u8::from(state.group).into())
    }
}

/// Reads the property: rules, model, layouts, variants and options, each with a zero byte after it.
fn names(property: &[u8]) -> Option<Names> {
    let text = std::str::from_utf8(property).ok()?;
    let mut fields = text.split('\0');
    let mut field = || fields.next().unwrap_or_default().to_owned();
    let (rules, model, layouts, variants, options) = (field(), field(), field(), field(), field());
    if layouts.is_empty() {
        return None;
    }
    let layouts: Vec<String> = layouts.split(',').map(str::to_owned).collect();
    let mut variants: Vec<String> = variants.split(',').map(str::to_owned).collect();
    variants.resize(layouts.len(), String::new());
    Some(Names {
        rules,
        model,
        layouts,
        variants,
        options,
    })
}

/// The modifiers that are held, and whether Caps Lock is on.
pub(super) fn modifiers() -> Result<(Modifiers, bool)> {
    let (connection, screen) = connect()?;
    let root = connection.setup().roots[screen].root;
    let pointer = connection.query_pointer(root).map_err(error)?;
    let mask = pointer.reply().map_err(error)?.mask;
    Ok(from_mask(mask))
}

fn from_mask(mask: KeyButMask) -> (Modifiers, bool) {
    let has = |bit: KeyButMask| u16::from(mask) & u16::from(bit) != 0;
    // Where every keymap of xkeyboard-config has them.
    let held = Modifiers::new(
        has(KeyButMask::CONTROL),
        has(KeyButMask::SHIFT),
        has(KeyButMask::MOD1),
        has(KeyButMask::MOD4),
    );
    (held, has(KeyButMask::LOCK))
}

impl LayoutBackend for X11 {
    fn name(&self) -> &'static str {
        "x11"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        Ok(with_locales(keymap::layouts(&self.keymap()?)))
    }

    fn active(&self) -> Result<Option<usize>> {
        self.group().map(Some)
    }

    fn activate(&self, index: usize) -> Result<()> {
        if index >= self.count()? {
            return Err(not_switched(SERVICE));
        }
        let group = u8::try_from(index).map_err(|_| not_switched(SERVICE))?;
        let none = ModMask::from(0u16);
        self.connection
            .xkb_latch_lock_state(
                keyboard(),
                none,
                none,
                true,
                Group::from(group),
                none,
                false,
                0,
            )
            .map_err(error)?
            .check()
            .map_err(error)?;
        if self.group()? == index {
            Ok(())
        } else {
            Err(not_switched(SERVICE))
        }
    }

    fn watch(&self) -> Result<LayoutEvents> {
        // A connection of its own, because each event goes to one reader only.
        let server = Arc::new(Self::open()?);
        let connection = &server.connection;
        let (state, new) = (StatePart::GROUP_STATE, NKNDetail::KEYCODES);
        let details = SelectEventsAux::new()
            .state_notify(SelectEventsAuxStateNotify {
                affect_state: state,
                state_details: state,
            })
            .new_keyboard_notify(SelectEventsAuxNewKeyboardNotify {
                affect_new_keyboard: new,
                new_keyboard_details: new,
            });
        let (nothing, no_map) = (EventType::from(0u16), MapPart::from(0u16));
        connection
            .xkb_select_events(keyboard(), nothing, nothing, no_map, no_map, &details)
            .map_err(error)?
            .check()
            .map_err(error)?;
        // The names are written after the new keymap, or before it.
        let atom = |name| -> Result<u32> {
            let atom = connection.intern_atom(false, name).map_err(error)?;
            Ok(atom.reply().map_err(error)?.atom)
        };
        let (names, stop) = (atom(NAMES)?, atom(STOP)?);
        let mask = x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
            .event_mask(EventMask::PROPERTY_CHANGE);
        connection
            .change_window_attributes(server.root, &mask)
            .map_err(error)?
            .check()
            .map_err(error)?;
        // An invisible window, to which `stop` sends a message that wakes the thread.
        let inbox = connection.generate_id().map_err(error)?;
        let (class, aux) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
        connection
            .create_window(0, inbox, server.root, 0, 0, 1, 1, 0, class, 0, &aux)
            .map_err(error)?
            .check()
            .map_err(error)?;

        let waker = server.clone();
        let (sender, receiver) = flume::unbounded();
        std::thread::Builder::new()
            .name("deck-x11-layout".into())
            .spawn(move || {
                loop {
                    let event = match server.connection.wait_for_event() {
                        Ok(Event::XkbStateNotify(event)) => {
                            LayoutEvent::Active(u8::from(event.group).into())
                        }
                        Ok(Event::XkbNewKeyboardNotify(_)) => LayoutEvent::ListChanged,
                        Ok(Event::PropertyNotify(event)) if event.atom == names => {
                            LayoutEvent::ListChanged
                        }
                        Ok(Event::ClientMessage(event)) if event.type_ == stop => break,
                        Ok(_) => continue,
                        Err(error) => {
                            log::debug!("the X server is gone: {error}");
                            break;
                        }
                    };
                    if sender.send(event).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| InputError::os("starting the layout watcher", error))?;
        Ok(LayoutEvents::new(receiver, move || {
            let message = ClientMessageEvent::new(32, inbox, stop, [0; 5]);
            let connection = &waker.connection;
            // An empty mask sends it to the client that made the window.
            let _ = connection.send_event(false, inbox, EventMask::NO_EVENT, message);
            let _ = connection.flush();
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read() {
        let found = names(b"evdev\0pc105\0us,ru,nl\0,phonetic\0grp:alt_shift_toggle\0").unwrap();
        assert_eq!(found.rules, "evdev");
        assert_eq!(found.layouts, ["us", "ru", "nl"]);
        assert_eq!(found.variants, ["", "phonetic", ""]);
        assert_eq!(found.options, "grp:alt_shift_toggle");
        assert_eq!(names(b"evdev\0pc105\0us\0\0\0").unwrap().variants, [""]);
        assert_eq!(names(b""), None);
        assert_eq!(names(b"evdev\0pc105\0\0\0\0"), None);
    }

    #[test]
    fn masks_are_modifiers() {
        let mask = KeyButMask::SHIFT | KeyButMask::LOCK | KeyButMask::BUTTON1;
        assert_eq!(from_mask(mask), (Modifiers::SHIFT, true));
        let (held, caps_lock) = from_mask(KeyButMask::CONTROL | KeyButMask::MOD4);
        assert_eq!(held, Modifiers::CTRL.union(Modifiers::META));
        assert!(!caps_lock);
    }
}
