//! The keymap of the compositor, and KWin's state of the modifiers.
//!
//! Neither reads a key: a client without a focused window gets the keymap and nothing else, and KWin
//! only tells which modifiers are down at the moment of the question.

use super::{connect, dispatch_until, error};
use crate::error::{InputError, Result};
use deck_core::keys::Modifiers;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_keyboard::{self, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols_plasma::keystate::client::org_kde_kwin_keystate::{
    self as keystate, OrgKdeKwinKeystate,
};

/// How long the compositor may take. It answers within some milliseconds.
const TIMEOUT: Duration = Duration::from_secs(2);
/// A larger keymap means that something is broken. Usual ones have about 60 KB.
const MAX_KEYMAP: u32 = 16 * 1024 * 1024;

#[derive(Default)]
struct State {
    /// `None` until the seat has said what it has.
    has_keyboard: Option<bool>,
    keymap: Option<Result<String>>,
    pressed: Modifiers,
    caps_lock: bool,
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            let has_keyboard = capabilities.contains(Capability::Keyboard);
            if has_keyboard && state.has_keyboard != Some(true) {
                seat.get_keyboard(queue, ());
            }
            state.has_keyboard = Some(has_keyboard);
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { format, fd, size } = event {
            state.keymap = Some(match format {
                WEnum::Value(KeymapFormat::XkbV1) => read_keymap(fd, size),
                _ => Err(error("it has no keymap in the format of XKB")),
            });
        }
    }
}

impl Dispatch<OrgKdeKwinKeystate, ()> for State {
    fn event(
        state: &mut Self,
        _: &OrgKdeKwinKeystate,
        event: keystate::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let keystate::Event::StateChanged { key, state: now } = event {
            if key == keystate::Key::Capslock as u32 {
                state.caps_lock = now == keystate::State::Locked as u32;
            } else if let Some(modifier) = modifier(key) {
                // One that sticky keys hold acts on the next key like one that is pressed.
                let is_up = now == keystate::State::Unlocked as u32;
                state.pressed.set(modifier, !is_up);
            }
        }
    }
}

/// The modifier that KWin has under this number. AltGr is none of ours.
fn modifier(key: u32) -> Option<Modifiers> {
    [
        (keystate::Key::Alt, Modifiers::ALT),
        (keystate::Key::Control, Modifiers::CTRL),
        (keystate::Key::Shift, Modifiers::SHIFT),
        (keystate::Key::Meta, Modifiers::META),
    ]
    .into_iter()
    .find_map(|(number, modifier)| (number as u32 == key).then_some(modifier))
}

/// `size` includes the zero byte at the end. The offset of the descriptor is shared with other
/// clients, so it is not used.
fn read_keymap(fd: OwnedFd, size: u32) -> Result<String> {
    if size > MAX_KEYMAP {
        return Err(error("its keymap is too large"));
    }
    let mut bytes = vec![0; size as usize];
    std::fs::File::from(fd)
        .read_exact_at(&mut bytes, 0)
        .map_err(|error| InputError::os("reading the keymap of the compositor", error))?;
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    String::from_utf8(bytes).map_err(error)
}

/// The keymap that windows get, as text. Waits until text that is being typed is through.
pub(crate) fn keymap() -> Result<String> {
    let _keymap = super::KEYMAP.lock();
    let connection = connect()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection).map_err(error)?;
    // Version 1 has the keymap already.
    let _seat: WlSeat = globals.bind(&queue.handle(), 1..=1, ()).map_err(error)?;
    let mut state = State::default();
    let deadline = Some(Instant::now() + TIMEOUT);
    dispatch_until(&mut queue, &mut state, deadline, |state| {
        state.keymap.is_some() || state.has_keyboard == Some(false)
    })
    .map_err(error)?;
    match state.keymap {
        Some(keymap) => keymap,
        None if state.has_keyboard == Some(false) => Err(error("no keyboard is connected")),
        None => Err(error("it did not send a keymap in time")),
    }
}

/// The modifiers that are held, and whether Caps Lock is on. `None` if the compositor is not KWin 6
/// or does not let this process ask.
pub(crate) fn kwin_modifiers() -> Result<Option<(Modifiers, bool)>> {
    let connection = connect()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection).map_err(error)?;
    // Older versions only know the locks.
    let Ok(states) = globals.bind::<OrgKdeKwinKeystate, _, _>(&queue.handle(), 5..=5, ()) else {
        return Ok(None);
    };
    let mut state = State::default();
    states.fetchStates();
    queue.roundtrip(&mut state).map_err(error)?;
    states.destroy();
    Ok(Some((state.pressed, state.caps_lock)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn file(bytes: &[u8]) -> OwnedFd {
        let mut file = tempfile::tempfile().unwrap();
        // Leaves the offset at the end, as another client may.
        file.write_all(bytes).unwrap();
        file.into()
    }

    #[test]
    fn keymaps_end_at_their_zero_byte() {
        let text = read_keymap(file(b"xkb_keymap {};\n\0"), 16).unwrap();
        assert_eq!(text, "xkb_keymap {};\n");
        assert!(read_keymap(file(b"short"), 100).is_err());
        assert!(read_keymap(file(b"\xff\0"), 2).is_err());
        assert!(read_keymap(file(b""), u32::MAX).is_err());
    }

    #[test]
    fn modifiers_have_their_numbers() {
        assert_eq!(modifier(4), Some(Modifiers::CTRL));
        assert_eq!(modifier(6), Some(Modifiers::META));
        assert_eq!(modifier(0), None, "Caps Lock");
        assert_eq!(modifier(7), None, "AltGr");
    }
}
