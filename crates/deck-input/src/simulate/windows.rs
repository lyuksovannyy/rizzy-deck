//! `SendInput`. Not run on Windows yet; it compiles for it.
//!
//! Keys go out as scan codes, which name positions like [`Key`] does and which games read. The few
//! keys without a scan code use their virtual-key code, and so do Pause and Num Lock. Rewind, fast
//! forward, microphone mute and the brightness keys have neither and return
//! [`InputError::UnmappedKey`]. Text goes out as `KEYEVENTF_UNICODE`
//! events, which carry the characters themselves, so the layout does not matter.
//!
//! Every event has the deck's mark, so that its own hooks and recordings skip it. A key that belongs to
//! a shortcut registered with Windows is announced first, which takes that shortcut away for the moment
//! of the press. See [`deck_core::injected`].
//!
//! Windows drops input for programs that run as administrator, unless this program does too, and it
//! does not say so. Mouse buttons are the physical ones: with swapped buttons in the settings, the
//! left one is a right click.

use super::{Backend, abs_value, wipe};
use crate::display::{Point, Rect};
use crate::error::{InputError, Result};
use deck_core::injected::{MARKER, Out, OwnInput, Private};
use deck_core::keys::{Key, MouseButton};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput, VK_RETURN, VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{WHEEL_DELTA, XBUTTON1, XBUTTON2};

/// How many events go out in one call. Windows does not mix anything else in between them.
const BATCH: usize = 64;

/// The `SendInput` [`Backend`].
pub(super) struct SendInputBackend {
    wheel: (super::Remainder, super::Remainder),
    own: OwnInput,
}

impl SendInputBackend {
    pub fn new(own: OwnInput) -> Self {
        Self {
            wheel: Default::default(),
            own,
        }
    }
}

fn send(events: &[INPUT]) -> Result<()> {
    events
        .chunks(BATCH)
        .try_for_each(|events| send_at_once(events).1)
}

/// Sends all of them in one call, between which Windows puts nothing else. Returns how many went out.
fn send_at_once(events: &[INPUT]) -> (usize, Result<()>) {
    let count = events.len() as u32;
    // SAFETY: the pointer and the count describe a live slice of initialized structures, and the size
    // is that of one of them.
    let sent = unsafe { SendInput(count, events.as_ptr(), size_of::<INPUT>() as i32) };
    if sent == count {
        return (events.len(), Ok(()));
    }
    let error = std::io::Error::last_os_error();
    // ERROR_ACCESS_DENIED: another desktop, such as the lock screen or a UAC prompt.
    let error = if error.raw_os_error() == Some(5) {
        InputError::Permission {
            what: "sending input".into(),
            fix: "Windows refuses it while the screen is locked or an administrator prompt is \
                  open. Close it and try again"
                .into(),
        }
    } else {
        InputError::os("sending input", error)
    };
    (sent as usize, Err(error))
}

/// The clock of the messages that report a shortcut.
pub(super) fn clock() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetTickCount() }
}

/// A press and the release that goes with it, on their way. `SendInput` returns once Windows has put
/// the key into its queue, where it has been compared with the registered shortcuts, as far as is
/// known: not run on Windows yet.
struct Press([INPUT; 2]);

impl Out<InputError> for Press {
    fn write(&mut self, down: bool) -> Result<()> {
        send(&self.0[usize::from(!down)..][..1])
    }

    fn has_exact(&mut self) -> bool {
        true
    }
}

fn keyboard(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MARKER,
            },
        },
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                // Negative wheel turns are passed as the same bits.
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MARKER,
            },
        },
    }
}

fn key_event(key: Key, down: bool) -> Result<INPUT> {
    let up = if down { 0 } else { KEYEVENTF_KEYUP };
    if let Some((code, extended)) = key.to_windows_scancode() {
        let extended = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
        // The codes of these two are what a keyboard hook gets. Windows does not find the keys by
        // them: it takes 0x45 for Num Lock and does not know 0x45 as extended. So the virtual-key
        // code names the key, and the scan code only goes along for programs that read it.
        if let (Key::Pause | Key::NumLock, Some(vk)) = (key, key.to_windows_vk()) {
            return Ok(keyboard(vk, code, extended | up));
        }
        return Ok(keyboard(0, code, KEYEVENTF_SCANCODE | extended | up));
    }
    let vk = key.to_windows_vk().ok_or(InputError::UnmappedKey {
        backend: "sendinput",
        key,
    })?;
    let extended = if key.is_windows_extended() {
        KEYEVENTF_EXTENDEDKEY
    } else {
        0
    };
    Ok(keyboard(vk, 0, extended | up))
}

fn text_events(text: &str) -> Vec<INPUT> {
    let mut events = Vec::with_capacity(text.len() * 2);
    let mut units = [0; 2];
    for character in text.chars() {
        let vk = match character {
            '\n' => VK_RETURN,
            '\t' => VK_TAB,
            _ => 0,
        };
        if vk != 0 {
            events.extend([keyboard(vk, 0, 0), keyboard(vk, 0, KEYEVENTF_KEYUP)]);
            continue;
        }
        // Characters outside of the BMP take two units: both go down, then both up.
        let units = character.encode_utf16(&mut units);
        for up in [0, KEYEVENTF_KEYUP] {
            events.extend(
                units
                    .iter()
                    .map(|unit| keyboard(0, *unit, KEYEVENTF_UNICODE | up)),
            );
        }
    }
    events
}

impl Backend for SendInputBackend {
    fn name(&self) -> &'static str {
        "sendinput"
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        let mut out = Press([key_event(key, true)?, key_event(key, false)?]);
        if down {
            self.own.press(key, &mut out)
        } else {
            self.own.release(key, &mut out)
        }
    }

    fn takes_at_once(&self, keys: &[(Key, bool)]) -> bool {
        // One at a time, a shortcut can be taken away for the moment of its key.
        (keys.iter()).all(|(key, down)| key_event(*key, *down).is_ok() && !self.own.could_run(*key))
    }

    fn keys_at_once(&mut self, keys: &[(Key, bool)]) -> (usize, Result<()>) {
        let mut events = Vec::with_capacity(keys.len());
        for (key, down) in keys {
            match key_event(*key, *down) {
                Ok(event) => events.push(event),
                Err(error) => return (0, Err(error)),
            }
        }
        let sent = send_at_once(&events);
        // They are what somebody typed.
        wipe(&mut events, keyboard(0, 0, 0));
        sent
    }

    fn private(&self) -> Option<Private> {
        Some(self.own.private())
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        let (press, release, data) = match button {
            MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
            MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
            MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
            MouseButton::Back => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1),
            MouseButton::Forward => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2),
            MouseButton::Other(_) => {
                return Err(InputError::UnmappedButton {
                    backend: "sendinput",
                    button,
                });
            }
        };
        send(&[mouse(0, 0, data.into(), if down { press } else { release })])
    }

    fn move_to(&mut self, point: Point, desktop: Rect) -> Result<()> {
        send(&[mouse(
            abs_value(point.x, desktop.x, desktop.width),
            abs_value(point.y, desktop.y, desktop.height),
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        )])
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        send(&[mouse(dx, dy, 0, MOUSEEVENTF_MOVE)])
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()> {
        let notch = f64::from(WHEEL_DELTA);
        // Windows has up as positive.
        let x = self.wheel.0.take(dx * notch);
        let y = self.wheel.1.take(-dy * notch);
        let events: Vec<INPUT> = [(y, MOUSEEVENTF_WHEEL), (x, MOUSEEVENTF_HWHEEL)]
            .into_iter()
            .filter(|(amount, _)| *amount != 0)
            .map(|(amount, flag)| mouse(0, 0, amount, flag))
            .collect();
        send(&events)
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        // These two are keys, which a shortcut may have. Everything else is characters.
        let keys = [('\n', Key::Enter), ('\t', Key::Tab)];
        let keys = keys.map(|(sign, key)| (sign, key, self.own.could_run(key)));
        let key_of = |sign| {
            let mut keys = keys.iter();
            keys.find_map(|&(other, key, runs)| (runs && other == sign).then_some(key))
        };
        for part in text.split_inclusive(|sign| key_of(sign).is_some()) {
            let key = part.chars().next_back().and_then(key_of);
            let plain = match key {
                Some(_) => &part[..part.len() - 1],
                None => part,
            };
            send(&text_events(plain))?;
            if let Some(key) = key {
                self.key(key, true)?;
                self.key(key, false)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_NUMLOCK, VK_PAUSE};

    fn parts(input: &INPUT) -> (u16, u16, u32) {
        assert_eq!(input.r#type, INPUT_KEYBOARD);
        // SAFETY: the type says that this is the member in use.
        let key = unsafe { input.Anonymous.ki };
        assert_eq!(key.dwExtraInfo, MARKER);
        (key.wVk, key.wScan, key.dwFlags)
    }

    #[test]
    fn keys_are_scan_codes() {
        let a = key_event(Key::A, true).unwrap();
        assert_eq!(parts(&a), (0, 0x1e, KEYEVENTF_SCANCODE));
        let up = key_event(Key::Up, false).unwrap();
        assert_eq!(
            parts(&up),
            (
                0,
                0x48,
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
            )
        );
    }

    /// Nothing is sent here.
    #[test]
    fn strokes_go_at_once_unless_one_runs_a_shortcut() {
        use deck_core::injected::{InForce, Keys, Source};
        let own = OwnInput::default();
        let backend = SendInputBackend::new(own.clone());
        let shift = [(Key::ShiftLeft, true), (Key::ShiftLeft, false)];
        let tap = |key| [shift[0], (key, true), (key, false), shift[1]];
        assert!(backend.takes_at_once(&tap(Key::B)));
        assert!(!backend.takes_at_once(&tap(Key::MicMute)), "no code");
        let keys = Keys::Known(vec!["Ctrl+Shift+B".parse().unwrap()]);
        own.set_in_force(Source::WindowsHotkey, vec![InForce { token: 1, keys }]);
        assert!(!backend.takes_at_once(&tap(Key::B)), "Ctrl may be held");
        assert!(backend.takes_at_once(&tap(Key::A)));
    }

    #[test]
    fn clicks_are_marked() {
        let input = mouse(0, 0, 0, MOUSEEVENTF_LEFTDOWN);
        assert_eq!(input.r#type, INPUT_MOUSE);
        // SAFETY: the type says that this is the member in use.
        assert_eq!(unsafe { input.Anonymous.mi }.dwExtraInfo, MARKER);
    }

    #[test]
    fn pause_and_num_lock_go_by_virtual_key() {
        let event = |key, down| parts(&key_event(key, down).unwrap());
        let (extended, up) = (KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP);
        assert_eq!(event(Key::Pause, true), (VK_PAUSE, 0x45, 0));
        assert_eq!(event(Key::Pause, false), (VK_PAUSE, 0x45, up));
        assert_eq!(event(Key::NumLock, true), (VK_NUMLOCK, 0x45, extended));
        assert_eq!(
            event(Key::NumLock, false),
            (VK_NUMLOCK, 0x45, extended | up)
        );
    }

    #[test]
    fn keys_unknown_to_windows_are_errors() {
        let unmapped: Vec<Key> = Key::all()
            .filter(|key| match key_event(*key, true) {
                Ok(_) => false,
                Err(InputError::UnmappedKey { key: named, .. }) if named == *key => true,
                Err(error) => panic!("{error}"),
            })
            .collect();
        assert_eq!(
            unmapped,
            [
                Key::MediaRewind,
                Key::MediaFastForward,
                Key::MicMute,
                Key::BrightnessUp,
                Key::BrightnessDown,
            ]
        );
    }

    #[test]
    fn text_is_utf_16() {
        let events: Vec<_> = text_events("ї😀\n").iter().map(parts).collect();
        let unicode_up = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
        assert_eq!(
            events,
            [
                (0, 0x457, KEYEVENTF_UNICODE),
                (0, 0x457, unicode_up),
                (0, 0xd83d, KEYEVENTF_UNICODE),
                (0, 0xde00, KEYEVENTF_UNICODE),
                (0, 0xd83d, unicode_up),
                (0, 0xde00, unicode_up),
                (VK_RETURN, 0, 0),
                (VK_RETURN, 0, KEYEVENTF_KEYUP),
            ]
        );
    }
}
