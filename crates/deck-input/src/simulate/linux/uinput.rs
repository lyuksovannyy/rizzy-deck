//! Virtual devices in the kernel, through `/dev/uinput`.
//!
//! Three devices, because desktops sort devices by what they can do: a keyboard, a mouse with
//! relative axes and wheels, and a pointer with absolute axes. The absolute one covers the whole
//! desktop: KWin, Mutter, wlroots, Hyprland and the libinput driver of X.Org all stretch such a
//! device over the rectangle around all displays.
//!
//! A desktop does not keep the order of events from different devices if it reads them late. So the
//! backend waits up to 25 ms whenever the device changes, for example between Ctrl and a click or
//! between a click and [`move_to`](Backend::move_to), and once more when it is dropped. A desktop
//! that hangs for longer than that can still mix up the order or miss the last event.
//!
//! Other parts of the app that read `/dev/input`, such as global shortcuts, can tell these devices
//! by [`DEVICE_NAME_PREFIX`] and ignore them.

use super::text::Typist;
use crate::display::{Point, Rect};
use crate::error::{InputError, Result};
use crate::simulate::{ABS_MAX, Backend, Remainder, TextOptions, abs_value};
use deck_core::keys::{Key, MouseButton};
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode,
    RelativeAxisCode, UinputAbsSetup,
};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// All virtual devices of this crate have names that start with this.
pub const DEVICE_NAME_PREFIX: &str = "rizzy-deck virtual";

/// The udev rule that gives the person at the seat access to `/dev/uinput`.
pub const UDEV_RULE: &str =
    r#"KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess""#;

/// Where [`UDEV_RULE`] goes. The number has to be below 73, where systemd handles `uaccess`.
pub const UDEV_RULE_PATH: &str = "/etc/udev/rules.d/60-rizzy-deck-uinput.rules";

const UINPUT: &str = "/dev/uinput";

/// How long a desktop may take to notice new devices. Events before that are lost. KWin 6.8 was
/// measured at 20 to 40 ms; the rest is for slower computers and other desktops.
const SETTLE: Duration = Duration::from_millis(300);

/// How long the compositor may take to read an event that was already written. Text can go another
/// way than keys, and must not overtake them. The same goes for events of two devices: libinput
/// reads all that one device has before it looks at the next.
const CATCH_UP: Duration = Duration::from_millis(25);

/// The uinput [`Backend`].
pub struct UinputBackend {
    devices: Devices,
    typist: Typist,
}

struct Devices {
    keyboard: VirtualDevice,
    mouse: VirtualDevice,
    pointer: VirtualDevice,
    ready_at: Instant,
    /// When the last event was written, and to which device.
    last_event: Option<(Instant, Target)>,
    last_abs: Option<(i32, i32)>,
    wheel: Wheel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Keyboard,
    Mouse,
    Pointer,
}

/// The wheels, in the 120ths of a notch that `REL_WHEEL_HI_RES` counts.
#[derive(Debug, Default)]
struct Wheel {
    fine: (Remainder, Remainder),
    notches: (Remainder, Remainder),
}

impl Wheel {
    /// The events for a scroll, with `dy` down as positive. The kernel has up as positive.
    fn events(&mut self, dx: f64, dy: f64) -> Vec<(RelativeAxisCode, i32)> {
        let fine_x = self.fine.0.take(dx * 120.0);
        let fine_y = self.fine.1.take(-dy * 120.0);
        let notch_x = self.notches.0.take(f64::from(fine_x) / 120.0);
        let notch_y = self.notches.1.take(f64::from(fine_y) / 120.0);
        [
            (RelativeAxisCode::REL_WHEEL_HI_RES, fine_y),
            (RelativeAxisCode::REL_WHEEL, notch_y),
            (RelativeAxisCode::REL_HWHEEL_HI_RES, fine_x),
            (RelativeAxisCode::REL_HWHEEL, notch_x),
        ]
        .into_iter()
        .filter(|(_, value)| *value != 0)
        .collect()
    }
}

/// Checks that `/dev/uinput` can be used, without creating a device.
pub fn check_access() -> Result<()> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(UINPUT)
        .map(drop)
        .map_err(access_error)
}

/// Says how to get access.
fn access_error(error: io::Error) -> InputError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => InputError::Permission {
            what: UINPUT.into(),
            fix: format!(
                "Allow it for the person at this computer with: \
                 echo '{UDEV_RULE}' | sudo tee {UDEV_RULE_PATH} && \
                 sudo udevadm control --reload && \
                 sudo udevadm trigger --action=add /dev/uinput . \
                 On a system without systemd-logind, let the group \"input\" write to {UINPUT} \
                 instead (GROUP=\"input\", MODE=\"0660\" in place of the TAG), add yourself with: \
                 sudo usermod -aG input \"$USER\", and log in again"
            ),
        },
        // ENODEV and ENXIO: the node is there but the module is not.
        _ if error.kind() == io::ErrorKind::NotFound
            || matches!(error.raw_os_error(), Some(6 | 19)) =>
        {
            InputError::unsupported(
                "the uinput kernel module",
                "load it with: sudo modprobe uinput, and at every start with: \
                 echo uinput | sudo tee /etc/modules-load.d/uinput.conf",
            )
        }
        _ => InputError::os(format!("opening {UINPUT}"), error),
    }
}

impl UinputBackend {
    /// Creates the devices, unless [`NO_INPUT_DEVICES_ENV`](deck_core::platform::NO_INPUT_DEVICES_ENV)
    /// is set.
    pub fn open(text: TextOptions) -> Result<Self> {
        crate::simulate::check_allowed()?;
        Ok(Self {
            devices: Devices::create().map_err(access_error)?,
            typist: Typist::new(text),
        })
    }

    /// The `/dev/input/event*` nodes of the devices: keyboard, mouse and absolute pointer.
    pub fn nodes(&mut self) -> Result<[PathBuf; 3]> {
        let node = |device: &mut VirtualDevice| -> io::Result<PathBuf> {
            device
                .enumerate_dev_nodes_blocking()?
                .find_map(|path| path.ok())
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        };
        let devices = &mut self.devices;
        Ok([
            node(&mut devices.keyboard),
            node(&mut devices.mouse),
            node(&mut devices.pointer),
        ]
        .into_iter()
        .collect::<io::Result<Vec<_>>>()
        .map_err(|error| InputError::os("finding the virtual devices", error))?
        .try_into()
        .unwrap_or_default())
    }
}

impl Devices {
    fn create() -> io::Result<Self> {
        let id = |product| InputId::new(BusType::BUS_VIRTUAL, 0x7264, product, 1);
        let keys: AttributeSet<KeyCode> =
            Key::all().map(|key| KeyCode::new(key.to_evdev())).collect();
        let buttons: AttributeSet<KeyCode> = (1..=16)
            .filter_map(MouseButton::from_number)
            .filter_map(|button| button.to_evdev().map(KeyCode::new))
            .collect();
        let relative: AttributeSet<RelativeAxisCode> = [
            RelativeAxisCode::REL_X,
            RelativeAxisCode::REL_Y,
            RelativeAxisCode::REL_WHEEL,
            RelativeAxisCode::REL_WHEEL_HI_RES,
            RelativeAxisCode::REL_HWHEEL,
            RelativeAxisCode::REL_HWHEEL_HI_RES,
        ]
        .into_iter()
        .collect();
        let axis = |code| UinputAbsSetup::new(code, AbsInfo::new(0, 0, ABS_MAX, 0, 0, 0));

        let keyboard = VirtualDevice::builder()?
            .name(&format!("{DEVICE_NAME_PREFIX} keyboard"))
            .input_id(id(1))
            .with_keys(&keys)?
            .build()?;
        let mouse = VirtualDevice::builder()?
            .name(&format!("{DEVICE_NAME_PREFIX} mouse"))
            .input_id(id(2))
            .with_keys(&buttons)?
            .with_relative_axes(&relative)?
            .build()?;
        // udev takes a device with absolute axes for a mouse only if it has mouse buttons.
        let pointer = VirtualDevice::builder()?
            .name(&format!("{DEVICE_NAME_PREFIX} pointer"))
            .input_id(id(3))
            .with_keys(&buttons)?
            .with_absolute_axis(&axis(AbsoluteAxisCode::ABS_X))?
            .with_absolute_axis(&axis(AbsoluteAxisCode::ABS_Y))?
            .build()?;
        Ok(Self {
            keyboard,
            mouse,
            pointer,
            ready_at: Instant::now() + SETTLE,
            last_event: None,
            last_abs: None,
            wheel: Wheel::default(),
        })
    }

    /// Waits until an event for this device can follow: the desktop has to know the devices and to
    /// have read the events of the others.
    fn ready(&mut self, target: Target) {
        std::thread::sleep(self.ready_at.saturating_duration_since(Instant::now()));
        if self.last_event.is_some_and(|(_, last)| last != target) {
            self.catch_up();
        }
        self.last_event = Some((Instant::now(), target));
    }

    /// Waits until the compositor has read what was written.
    fn catch_up(&self) {
        if let Some((at, _)) = self.last_event {
            std::thread::sleep(CATCH_UP.saturating_sub(at.elapsed()));
        }
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        self.ready(Target::Keyboard);
        let event = InputEvent::new(EventType::KEY.0, key.to_evdev(), down.into());
        self.keyboard.emit(&[event]).map_err(write_error)
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        let code = button.to_evdev().ok_or(InputError::UnmappedButton {
            backend: "uinput",
            button,
        })?;
        self.ready(Target::Mouse);
        let event = InputEvent::new(EventType::KEY.0, code, down.into());
        self.mouse.emit(&[event]).map_err(write_error)
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        self.ready(Target::Pointer);
        let event =
            |code: AbsoluteAxisCode, value| InputEvent::new(EventType::ABSOLUTE.0, code.0, value);
        if self.last_abs == Some((x, y)) {
            // The kernel drops absolute values that did not change, but another mouse may have
            // moved the pointer since. A step aside first makes the values change.
            let aside = if x > 0 { x - 1 } else { x + 1 };
            self.pointer
                .emit(&[event(AbsoluteAxisCode::ABS_X, aside)])
                .map_err(write_error)?;
        }
        self.pointer
            .emit(&[
                event(AbsoluteAxisCode::ABS_X, x),
                event(AbsoluteAxisCode::ABS_Y, y),
            ])
            .map_err(write_error)?;
        self.last_abs = Some((x, y));
        Ok(())
    }

    fn relative(&mut self, moves: &[(RelativeAxisCode, i32)]) -> Result<()> {
        if moves.is_empty() {
            return Ok(());
        }
        self.ready(Target::Mouse);
        let events: Vec<InputEvent> = moves
            .iter()
            .map(|(code, value)| InputEvent::new(EventType::RELATIVE.0, code.0, *value))
            .collect();
        self.mouse.emit(&events).map_err(write_error)
    }
}

impl Drop for Devices {
    /// The kernel throws away what nobody has read when a device goes away.
    fn drop(&mut self) {
        self.catch_up();
    }
}

fn write_error(error: io::Error) -> InputError {
    InputError::os("writing to a virtual input device", error)
}

impl Backend for UinputBackend {
    fn name(&self) -> &'static str {
        "uinput"
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        self.devices.key(key, down)
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        self.devices.button(button, down)
    }

    fn move_to(&mut self, point: Point, desktop: Rect) -> Result<()> {
        self.devices.move_to(
            abs_value(point.x, desktop.x, desktop.width),
            abs_value(point.y, desktop.y, desktop.height),
        )
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        let moves: Vec<_> = [(RelativeAxisCode::REL_X, dx), (RelativeAxisCode::REL_Y, dy)]
            .into_iter()
            .filter(|(_, value)| *value != 0)
            .collect();
        self.devices.relative(&moves)
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()> {
        let events = self.devices.wheel.events(dx, dy);
        self.devices.relative(&events)
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.devices.catch_up();
        let devices = &mut self.devices;
        self.typist
            .type_text(text, &mut |key, down| devices.key(key, down))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_sends_fine_and_whole_steps() {
        use RelativeAxisCode as R;
        let mut wheel = Wheel::default();
        assert_eq!(
            wheel.events(0.0, 1.0),
            [(R::REL_WHEEL_HI_RES, -120), (R::REL_WHEEL, -1)]
        );
        assert_eq!(wheel.events(0.5, 0.0), [(R::REL_HWHEEL_HI_RES, 60)]);
        assert_eq!(
            wheel.events(0.5, 0.0),
            [(R::REL_HWHEEL_HI_RES, 60), (R::REL_HWHEEL, 1)]
        );
        assert_eq!(wheel.events(0.0, 0.001), []);
    }

    #[test]
    fn errors_say_how_to_get_access() {
        let error = access_error(io::ErrorKind::PermissionDenied.into()).to_string();
        assert!(error.contains(UDEV_RULE), "{error}");
        assert!(error.contains(UDEV_RULE_PATH), "{error}");
        for code in [2, 6, 19] {
            let error = access_error(io::Error::from_raw_os_error(code)).to_string();
            assert!(error.contains("modprobe uinput"), "{error}");
        }
    }

    #[test]
    fn device_names_fit() {
        // The evdev crate panics on names of 79 bytes and more.
        assert!(DEVICE_NAME_PREFIX.len() < 60);
    }
}
