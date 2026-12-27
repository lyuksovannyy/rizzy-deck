//! `CGEventPost`. Not run on macOS yet; it compiles for it.
//!
//! macOS drops events from applications without the Accessibility permission, so it is checked
//! first. Text goes out as keyboard events that carry the characters, so the layout does not
//! matter. Media keys are not on the keyboard for macOS; they are system events that AppKit makes.

use super::{Backend, Remainder};
use crate::display::{Point, Rect};
use crate::error::{InputError, Result};
use deck_core::injected::{MARKER, Out, OwnInput, Private};
use deck_core::keys::{Key, Modifiers, MouseButton};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGMouseButton, CGPreflightPostEventAccess, CGScrollEventUnit,
};
use objc2_foundation::NSPoint;
use std::time::{Duration, Instant};

/// Clicks closer together than this, at about the same place, are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// The most UTF-16 units that one event can carry.
const TEXT_UNITS: usize = 20;

/// Some applications lose text events that come faster.
const TEXT_PAUSE: Duration = Duration::from_millis(3);

/// A notch of the wheel, as on Windows and most Linux desktops.
const LINES_PER_NOTCH: f64 = 3.0;

/// `NX_SUBTYPE_AUX_CONTROL_BUTTONS`, the subtype of media key events.
const MEDIA_KEYS: i16 = 8;

/// The `CGEventPost` [`Backend`].
pub(super) struct CgEventBackend {
    /// Modifier keys that are down; events have to repeat them.
    modifiers: Vec<Key>,
    /// Buttons that are down, because moving the mouse is dragging then.
    buttons: Vec<MouseButton>,
    last_click: Option<Click>,
    wheel: (Remainder, Remainder),
    own: OwnInput,
}

struct Click {
    button: MouseButton,
    at: Instant,
    place: CGPoint,
    count: i64,
}

impl CgEventBackend {
    /// Fails until the user has given the permission. Does not ask for it, because this runs when
    /// the application starts, and there is no telling then what it is for.
    pub fn new(own: OwnInput) -> Result<Self> {
        if !CGPreflightPostEventAccess() {
            return Err(InputError::Permission {
                what: "pressing keys and buttons in other applications, which macros do".into(),
                fix: "Allow Rizzy Deck in System Settings > Privacy & Security > Accessibility. \
                      If macros still do nothing after a few seconds, start it again"
                    .into(),
            });
        }
        Ok(Self {
            modifiers: Vec::new(),
            buttons: Vec::new(),
            last_click: None,
            wheel: Default::default(),
            own,
        })
    }

    fn flags(&self) -> CGEventFlags {
        let held: Modifiers = self.modifiers.iter().copied().collect();
        let mut flags = CGEventFlags(0);
        for (modifier, flag) in [
            (Modifiers::SHIFT, CGEventFlags::MaskShift),
            (Modifiers::CTRL, CGEventFlags::MaskControl),
            (Modifiers::ALT, CGEventFlags::MaskAlternate),
            (Modifiers::META, CGEventFlags::MaskCommand),
        ] {
            if held.contains(modifier) {
                flags.0 |= flag.0;
            }
        }
        flags
    }

    /// Sets the held modifiers on an event and posts it.
    fn post(&self, event: &CGEvent) {
        let modifiers = CGEventFlags::MaskShift.0
            | CGEventFlags::MaskControl.0
            | CGEventFlags::MaskAlternate.0
            | CGEventFlags::MaskCommand.0;
        // Other flags mark arrows and the number pad, and have to stay.
        let others = CGEvent::flags(Some(event)).0 & !modifiers;
        CGEvent::set_flags(Some(event), CGEventFlags(others | self.flags().0));
        send(event);
    }

    fn mouse_event(&self, kind: CGEventType, place: CGPoint, button: MouseButton) -> Result<Event> {
        let number = button.to_macos().ok_or(InputError::UnmappedButton {
            backend: "cgevent",
            button,
        })?;
        let number = CGMouseButton(number.into());
        made(CGEvent::new_mouse_event(
            source().as_deref(),
            kind,
            place,
            number,
        ))
    }

    /// A move, or a drag if a button is down.
    fn moved(&self, place: CGPoint) -> Result<Event> {
        let button = self.buttons.first().copied().unwrap_or(MouseButton::Left);
        let kind = match (self.buttons.is_empty(), button) {
            (true, _) => CGEventType::MouseMoved,
            (_, MouseButton::Left) => CGEventType::LeftMouseDragged,
            (_, MouseButton::Right) => CGEventType::RightMouseDragged,
            _ => CGEventType::OtherMouseDragged,
        };
        self.mouse_event(kind, place, button)
    }

    /// Posts a key that has a code.
    fn post_key(&mut self, key: Key, code: u16, down: bool) -> Result<()> {
        let event = key_event(code, down)?;
        if key.as_modifier().is_some() {
            // The event of a modifier has the state after it.
            self.modifiers.retain(|held| *held != key);
            if down {
                self.modifiers.push(key);
            }
        }
        self.post(&event);
        Ok(())
    }

    fn media_key(&self, code: u8, down: bool) -> Result<()> {
        autoreleasepool(|_| {
            let state = if down { 0xa } else { 0xb };
            let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::SystemDefined,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags(state << 8),
                0.0,
                0,
                None,
                MEDIA_KEYS,
                isize::from(code) << 16 | (state as isize) << 8,
                -1,
            )
            .and_then(|event| event.CGEvent())
            .ok_or_else(|| InputError::service("macOS", "it made no media key event"))?;
            send(&event);
            Ok(())
        })
    }
}

/// A key on its way. Posting returns before anybody has handled the event, so a lifted shortcut stays
/// away from Carbon for good and moves to the event tap, which skips what has our mark.
struct Press<'a>(&'a mut CgEventBackend, Key, u16);

impl Out<InputError> for Press<'_> {
    fn write(&mut self, down: bool) -> Result<()> {
        self.0.post_key(self.1, self.2, down)
    }

    fn has_exact(&mut self) -> bool {
        true
    }
}

type Event = CFRetained<CGEvent>;

/// Posts an event with the mark by which our own shortcuts tell it from the user's input.
fn send(event: &CGEvent) {
    mark(event);
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
}

fn mark(event: &CGEvent) {
    let marker = MARKER as i64;
    CGEvent::set_integer_value_field(Some(event), CGEventField::EventSourceUserData, marker);
}

fn source() -> Option<CFRetained<CGEventSource>> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState)
}

fn made(event: Option<Event>) -> Result<Event> {
    event.ok_or_else(|| InputError::service("macOS", "it could not make an input event"))
}

fn key_event(code: u16, down: bool) -> Result<Event> {
    made(CGEvent::new_keyboard_event(source().as_deref(), code, down))
}

/// Where the pointer is, in the coordinates of the displays.
fn pointer() -> Result<CGPoint> {
    let event = made(CGEvent::new(None))?;
    Ok(CGEvent::location(Some(&event)))
}

/// Parts of a text that fit into one event. Enter and Tab stand alone, because they are keys.
fn text_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut units = 0;
    for (index, character) in text.char_indices() {
        let alone = matches!(character, '\n' | '\t');
        let after_key = text[start..index].ends_with(['\n', '\t']);
        if index > start && (alone || after_key || units + character.len_utf16() > TEXT_UNITS) {
            parts.push(&text[start..index]);
            start = index;
            units = 0;
        }
        units += character.len_utf16();
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

impl Backend for CgEventBackend {
    fn name(&self) -> &'static str {
        "cgevent"
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        if let Some(code) = key.to_macos_media() {
            return self.media_key(code, down);
        }
        let code = key.to_macos().ok_or(InputError::UnmappedKey {
            backend: "cgevent",
            key,
        })?;
        // A registered shortcut arrives without the mark.
        let own = self.own.clone();
        let mut out = Press(self, key, code);
        if down {
            own.press(key, &mut out)
        } else {
            own.release(key, &mut out)
        }
    }

    fn private(&self) -> Option<Private> {
        Some(self.own.private())
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        let place = pointer()?;
        let kind = match (button, down) {
            (MouseButton::Left, true) => CGEventType::LeftMouseDown,
            (MouseButton::Left, false) => CGEventType::LeftMouseUp,
            (MouseButton::Right, true) => CGEventType::RightMouseDown,
            (MouseButton::Right, false) => CGEventType::RightMouseUp,
            (_, true) => CGEventType::OtherMouseDown,
            (_, false) => CGEventType::OtherMouseUp,
        };
        let event = self.mouse_event(kind, place, button)?;
        // Applications do not count clicks themselves.
        let again = self.last_click.as_ref().filter(|last| {
            last.button == button
                && (!down || last.at.elapsed() < DOUBLE_CLICK)
                && (last.place.x - place.x).abs() < 4.0
                && (last.place.y - place.y).abs() < 4.0
        });
        let count = match (again, down) {
            (Some(last), true) => last.count + 1,
            (Some(last), false) => last.count,
            (None, _) => 1,
        };
        CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventClickState, count);
        self.buttons.retain(|held| *held != button);
        if down {
            self.buttons.push(button);
            self.last_click = Some(Click {
                button,
                at: Instant::now(),
                place,
                count,
            });
        }
        self.post(&event);
        Ok(())
    }

    fn move_to(&mut self, point: Point, _desktop: Rect) -> Result<()> {
        let event = self.moved(CGPoint {
            x: point.x,
            y: point.y,
        })?;
        self.post(&event);
        Ok(())
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        let from = pointer()?;
        let event = self.moved(CGPoint {
            x: from.x + f64::from(dx),
            y: from.y + f64::from(dy),
        })?;
        // Games read these instead of the position.
        CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventDeltaX, dx.into());
        CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventDeltaY, dy.into());
        self.post(&event);
        Ok(())
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()> {
        // macOS has up and left as positive.
        let x = self.wheel.0.take(-dx * LINES_PER_NOTCH);
        let y = self.wheel.1.take(-dy * LINES_PER_NOTCH);
        if (x, y) == (0, 0) {
            return Ok(());
        }
        let event = made(CGEvent::new_scroll_wheel_event2(
            source().as_deref(),
            CGScrollEventUnit::Line,
            2,
            y,
            x,
            0,
        ))?;
        self.post(&event);
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        for part in text_parts(text) {
            let key = match part {
                "\n" => Key::Enter,
                "\t" => Key::Tab,
                _ => {
                    let units: Vec<u16> = part.encode_utf16().collect();
                    for down in [true, false] {
                        let event = key_event(0, down)?;
                        // SAFETY: the pointer and the length describe a live vector, which macOS
                        // copies.
                        unsafe {
                            CGEvent::keyboard_set_unicode_string(
                                Some(&event),
                                units.len() as _,
                                units.as_ptr(),
                            );
                        }
                        self.post(&event);
                    }
                    std::thread::sleep(TEXT_PAUSE);
                    continue;
                }
            };
            self.key(key, true)?;
            self.key(key, false)?;
            std::thread::sleep(TEXT_PAUSE);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_carry_the_mark() {
        // Made and never posted.
        let event = key_event(0, true).unwrap();
        mark(&event);
        let field = CGEventField::EventSourceUserData;
        let marked = CGEvent::integer_value_field(Some(&event), field);
        assert_eq!(usize::try_from(marked), Ok(MARKER));
    }

    #[test]
    fn text_is_split_for_events() {
        assert_eq!(text_parts("ab\n\tcd"), ["ab", "\n", "\t", "cd"]);
        let long = "x".repeat(19) + "😀y";
        let parts = text_parts(&long);
        // The pair of units of the emoji stays together.
        assert_eq!(parts, ["x".repeat(19).as_str(), "😀y"]);
        assert!(text_parts("").is_empty());
    }
}
