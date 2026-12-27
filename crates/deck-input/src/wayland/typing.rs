//! Typing characters through a compositor: `virtual-keyboard-v1`, and KWin's fake input. The latter
//! also presses single keys.

use super::{connect, error};
use crate::error::{InputError, Result};
use crate::simulate::linux::exact::ExactKeys;
use crate::simulate::linux::text::{batches, keysym};
use deck_core::keys::Key;
use deck_core::platform::input_devices_allowed;
use std::fmt::Write as _;
use std::io::Write as _;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};
use wayland_client::globals::{BindError, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_keyboard::KeymapFormat, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

/// The bindings for `protocols/fake-input.xml`.
mod fake_input {
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
    #![allow(non_upper_case_globals, non_snake_case, unused_imports)]
    #![allow(missing_docs, clippy::all)]

    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("./protocols/fake-input.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("./protocols/fake-input.xml");
}
use fake_input::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
delegate_noop!(State: OrgKdeKwinFakeInput);

/// A connection that can type.
pub(crate) struct WaylandTypist {
    queue: EventQueue<State>,
    device: Device,
}

enum Device {
    Virtual {
        manager: ZwpVirtualKeyboardManagerV1,
        seat: wl_seat::WlSeat,
    },
    Kwin(OrgKdeKwinFakeInput),
}

impl WaylandTypist {
    /// Fails if the compositor has no `virtual-keyboard-v1`.
    pub fn virtual_keyboard() -> Result<Self> {
        let connection = connect()?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(error)?;
        let qh = queue.handle();
        let manager = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| missing("the virtual-keyboard-v1 protocol", &e))?;
        let seat = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| missing("a seat", &e))?;
        Ok(Self {
            queue,
            device: Device::Virtual { manager, seat },
        })
    }

    /// Fails if the compositor is not a KWin that takes keysyms. KWin 6.5 takes them but drops those
    /// that the layout does not have.
    pub fn kwin_fake_input() -> Result<Self> {
        let connection = connect()?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(error)?;
        let device: OrgKdeKwinFakeInput = globals
            .bind(&queue.handle(), 6..=6, ())
            .map_err(|e| missing("version 6 of KWin's fake input protocol", &e))?;
        device.authenticate("Rizzy Deck".into(), "typing text for the user".into());
        Ok(Self {
            queue,
            device: Device::Kwin(device),
        })
    }

    /// Types the text and returns once the compositor has handled it.
    pub fn type_text(&mut self, text: &str, delay: Duration) -> Result<()> {
        let _keymap = super::KEYMAP.lock();
        match &self.device {
            Device::Kwin(device) => {
                for character in text.chars() {
                    let keysym = keysym(character);
                    device.keyboard_keysym(keysym, 1);
                    device.keyboard_keysym(keysym, 0);
                    // A round trip per character makes the delay count from when KWin is done.
                    self.queue.roundtrip(&mut State).map_err(error)?;
                    std::thread::sleep(delay);
                }
            }
            Device::Virtual { manager, seat } => {
                let keyboard = manager.create_virtual_keyboard(seat, &self.queue.handle(), ());
                // An unprivileged client gets a protocol error here.
                let result = type_with_keymaps(&mut self.queue, &keyboard, text, delay);
                keyboard.destroy();
                result?;
            }
        }
        self.queue.roundtrip(&mut State).map_err(error)?;
        Ok(())
    }
}

/// Presses keys through KWin's fake input, which handles each before it answers. KWin lets go of what
/// is held when the connection ends.
pub(crate) struct KwinKeys {
    queue: EventQueue<State>,
    device: OrgKdeKwinFakeInput,
}

impl KwinKeys {
    /// Fails where there is no KWin.
    pub fn open() -> Result<Self> {
        crate::simulate::check_allowed(input_devices_allowed())?;
        let connection = connect()?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(error)?;
        let device: OrgKdeKwinFakeInput = globals
            .bind(&queue.handle(), 4..=6, ())
            .map_err(|e| missing("KWin's fake input protocol", &e))?;
        device.authenticate("Rizzy Deck".into(), "pressing keys for the user".into());
        Ok(Self { queue, device })
    }
}

impl ExactKeys for KwinKeys {
    fn is_alive(&mut self) -> bool {
        self.queue.roundtrip(&mut State).is_ok()
    }

    fn press(&mut self, key: Key, down: bool) -> Result<()> {
        self.device.keyboard_key(key.to_evdev().into(), down.into());
        self.queue.roundtrip(&mut State).map_err(error)?;
        Ok(())
    }
}

fn missing(what: &str, error: &BindError) -> InputError {
    let hint = match error {
        BindError::UnsupportedVersion => "the compositor only has an older version",
        BindError::NotPresent => "the compositor does not offer it",
    };
    InputError::unsupported(what, hint)
}

fn type_with_keymaps(
    queue: &mut EventQueue<State>,
    keyboard: &ZwpVirtualKeyboardV1,
    text: &str,
    delay: Duration,
) -> Result<()> {
    let start = Instant::now();
    let time = || start.elapsed().as_millis() as u32;
    for (characters, part) in batches(text, KEYCODES.len()) {
        let keymap = keymap(&characters);
        let file = keymap_file(&keymap)
            .map_err(|error| InputError::os("making a keymap for the virtual keyboard", error))?;
        // The size includes the final zero byte.
        let size = keymap.len() as u32 + 1;
        keyboard.keymap(KeymapFormat::XkbV1.into(), file.as_fd(), size);
        keyboard.modifiers(0, 0, 0, 0);
        queue.roundtrip(&mut State).map_err(error)?;
        for character in part.chars() {
            let index = characters.iter().position(|c| *c == character);
            let Some(code) = index.map(|index| KEYCODES[index]) else {
                continue; // Not possible: a batch lists all its characters.
            };
            keyboard.key(time(), code, 1);
            keyboard.key(time(), code, 0);
            queue.roundtrip(&mut State).map_err(error)?;
            std::thread::sleep(delay);
        }
    }
    Ok(())
}

/// The evdev codes that get characters: those that type one on common keyboards. Applications that
/// look at keycodes take other ones for Escape, arrows and so on.
const KEYCODES: [u32; 47] = {
    let mut codes = [0; 47];
    let ranges = [(2, 13), (16, 27), (30, 41), (43, 53)];
    let mut next = 0;
    let mut range = 0;
    while range < ranges.len() {
        let (mut code, last) = ranges[range];
        while code <= last {
            codes[next] = code;
            next += 1;
            code += 1;
        }
        range += 1;
    }
    codes
};

/// An XKB keymap where the n-th of [`KEYCODES`] types the n-th character.
fn keymap(characters: &[char]) -> String {
    let mut codes = String::new();
    let mut symbols = String::new();
    for (character, code) in characters.iter().zip(KEYCODES) {
        // An X11 keycode is the evdev code plus 8.
        let _ = writeln!(codes, "<K{code}> = {};", code + 8);
        let _ = writeln!(
            symbols,
            "key <K{code}> {{ [ {:#x} ] }};",
            keysym(*character)
        );
    }
    format!(
        "xkb_keymap {{\n\
         xkb_keycodes \"deck\" {{\nminimum = 8;\nmaximum = 255;\n{codes}}};\n\
         xkb_types \"deck\" {{ include \"complete\" }};\n\
         xkb_compatibility \"deck\" {{ include \"complete\" }};\n\
         xkb_symbols \"deck\" {{\n{symbols}}};\n\
         }};\n"
    )
}

fn keymap_file(keymap: &str) -> std::io::Result<std::fs::File> {
    let fd = rustix::fs::memfd_create("rizzy-deck-keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(keymap.as_bytes())?;
    file.write_all(&[0])?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keycodes_are_the_typing_keys() {
        use deck_core::keys::Key;
        assert!(KEYCODES.iter().all(|code| *code != 0));
        for code in KEYCODES {
            let key = Key::from_evdev(code as u16).unwrap();
            assert!(key.is_typing(), "{key}");
        }
    }

    #[test]
    fn keymap_lists_every_character() {
        let text = keymap(&['a', 'П', '\n']);
        assert!(text.contains("<K2> = 10;"), "{text}");
        assert!(text.contains("key <K2> { [ 0x61 ] };"), "{text}");
        assert!(text.contains("key <K3> { [ 0x100041f ] };"), "{text}");
        assert!(text.contains("key <K4> { [ 0xff0d ] };"), "{text}");
    }

    /// `xkbcli` ships with libxkbcommon, which compositors parse keymaps with.
    #[test]
    #[ignore = "needs xkbcli"]
    fn keymap_compiles() {
        let characters: Vec<char> = ('a'..='z').chain("Пґ你😀\n\t €\"\\".chars()).collect();
        let mut child = std::process::Command::new("xkbcli")
            .args(["compile-keymap", "--keymap"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(keymap(&characters).as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let compiled = String::from_utf8(output.stdout).unwrap();
        for name in ["U041F", "U1F600", "Return", "Tab", "U20AC", "quotedbl"] {
            let symbol = format!(" {name} ]");
            assert!(compiled.contains(&symbol), "no {name} in {compiled}");
        }
    }
}
