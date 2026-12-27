//! Virtual devices in the kernel, through `/dev/uinput`.
//!
//! Three devices, because desktops sort devices by what they can do: a keyboard, a mouse with
//! relative axes and wheels, and a pointer with absolute axes. The absolute one covers the whole
//! desktop: KWin, Mutter, wlroots, Hyprland and the libinput driver of X.Org all stretch such a
//! device over the rectangle around all displays.
//!
//! A desktop takes each of them for real hardware, with settings and sometimes a cursor of its own.
//! So a device is only created when something needs it: opening the backend creates none, keys only
//! the keyboard, buttons, wheels and relative motion the mouse, and [`move_to`](Backend::move_to)
//! the pointer. The first event of a device waits until the desktop has noticed the device. All of
//! them go away with the backend.
//!
//! A desktop does not keep the order of events from different devices if it reads them late. So the
//! backend waits up to 25 ms whenever the device changes, for example between Ctrl and a click or
//! between a click and [`move_to`](Backend::move_to), and once more when it is dropped. A desktop
//! that hangs for longer than that can still mix up the order or miss the last event.
//!
//! A key that belongs to one of our own shortcuts takes the way of [`exact`](super::exact) while that
//! shortcut is lifted, and is noted otherwise: see [`deck_core::injected`].
//!
//! The pointer capture of the radial menus, which reads `/dev/input`, tells these devices by
//! [`DEVICE_NAME_PREFIX`] and ignores them.

use super::exact::Exact;
use super::text::{Keys, Typist};
use crate::display::{Point, Rect};
use crate::error::{InputError, Result};
use crate::simulate::{ABS_MAX, Backend, Remainder, TextOptions, abs_value};
use deck_core::injected::{Out, OwnInput, Private};
use deck_core::keys::{Key, MouseButton};
use deck_core::platform::input_devices_allowed;
use deck_core::shortcut::{Shortcut, Trigger};
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode,
    RelativeAxisCode, UinputAbsSetup,
};
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// All virtual devices of this crate have names that start with this.
pub use deck_core::injected::DEVICE_NAME_PREFIX;

/// The udev rule that gives the person at the seat access to `/dev/uinput`.
pub const UDEV_RULE: &str =
    r#"KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess""#;

/// Where [`UDEV_RULE`] goes. The number has to be below 73, where systemd handles `uaccess`.
pub const UDEV_RULE_PATH: &str = "/etc/udev/rules.d/60-rizzy-deck-uinput.rules";

const UINPUT: &str = "/dev/uinput";

/// Where udev writes down the devices that it has processed.
const UDEV_DATA: &str = "/run/udev/data";

/// How long udev may take for a new device. Desktops hear of it only after that.
const ANNOUNCE_LIMIT: Duration = Duration::from_secs(2);

/// How long a desktop may take to notice a new device once udev is done with it. Events before that
/// are lost. KWin 6.8 was measured at 20 to 40 ms; the rest is for slower computers and other
/// desktops.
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

/// What makes the devices. The tests have another one, which creates nothing.
trait Kernel: Send {
    /// Whether it could make devices, without making one.
    fn check(&self) -> Result<()>;
    fn create(&self, target: Target) -> io::Result<Box<dyn Device>>;
}

/// A device, which exists until this is dropped.
trait Device: Send {
    fn emit(&mut self, events: &[InputEvent]) -> io::Result<()>;
    /// Whether the desktop has been told of it.
    fn is_announced(&mut self) -> bool;
    fn node(&mut self) -> io::Result<PathBuf>;
}

struct Devices {
    kernel: Box<dyn Kernel>,
    /// Those that were needed so far, in the order of [`Target`].
    created: [Option<Box<dyn Device>>; 3],
    /// Whether one could not be created.
    is_broken: bool,
    /// When the last event was written, and to which device.
    last_event: Option<(Instant, Target)>,
    last_abs: (i32, i32),
    wheel: Wheel,
    own: OwnInput,
    exact: Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Keyboard,
    Mouse,
    Pointer,
}

impl Target {
    const ALL: [Self; 3] = [Self::Keyboard, Self::Mouse, Self::Pointer];

    fn name(self) -> String {
        let kind = match self {
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
            Self::Pointer => "pointer",
        };
        format!("{DEVICE_NAME_PREFIX} {kind}")
    }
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
    /// Checks that devices can be created, and creates none. Refuses if
    /// [`NO_INPUT_DEVICES_ENV`](deck_core::platform::NO_INPUT_DEVICES_ENV) is set.
    pub fn open(text: TextOptions, own: OwnInput) -> Result<Self> {
        let exact = Exact::for_session();
        let is_allowed = input_devices_allowed();
        Self::open_on(Box::new(Uinput), is_allowed, text, own, exact)
    }

    fn open_on(
        kernel: Box<dyn Kernel>,
        is_allowed: bool,
        text: TextOptions,
        own: OwnInput,
        exact: Exact,
    ) -> Result<Self> {
        crate::simulate::check_allowed(is_allowed)?;
        kernel.check()?;
        Ok(Self {
            devices: Devices::new(kernel, own, exact),
            typist: Typist::new(text),
        })
    }

    /// The `/dev/input/event*` nodes of the devices: keyboard, mouse and absolute pointer. Creates
    /// those that do not exist yet.
    pub fn nodes(&mut self) -> Result<[PathBuf; 3]> {
        self.devices.create(&Target::ALL)?;
        let mut nodes = <[PathBuf; 3]>::default();
        for (node, device) in nodes
            .iter_mut()
            .zip(self.devices.created.iter_mut().flatten())
        {
            *node = device
                .node()
                .map_err(|error| InputError::os("finding the virtual devices", error))?;
        }
        Ok(nodes)
    }
}

/// The kernel of this computer.
struct Uinput;

impl Kernel for Uinput {
    fn check(&self) -> Result<()> {
        check_access()
    }

    fn create(&self, target: Target) -> io::Result<Box<dyn Device>> {
        // `open` has refused already. This is the only place that makes a device, so once more.
        if !input_devices_allowed() {
            return Err(io::Error::other("input devices are switched off"));
        }
        let buttons: AttributeSet<KeyCode> = (1..=16)
            .filter_map(MouseButton::from_number)
            .filter_map(|button| button.to_evdev().map(KeyCode::new))
            .collect();
        let id = |product| InputId::new(BusType::BUS_VIRTUAL, 0x7264, product, 1);
        let name = target.name();
        let builder = VirtualDevice::builder()?.name(&name);
        let device = match target {
            Target::Keyboard => {
                let keys: AttributeSet<KeyCode> =
                    Key::all().map(|key| KeyCode::new(key.to_evdev())).collect();
                builder.input_id(id(1)).with_keys(&keys)?.build()?
            }
            Target::Mouse => {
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
                builder
                    .input_id(id(2))
                    .with_keys(&buttons)?
                    .with_relative_axes(&relative)?
                    .build()?
            }
            // udev takes a device with absolute axes for a mouse only if it has mouse buttons.
            Target::Pointer => {
                let axis = |code| UinputAbsSetup::new(code, AbsInfo::new(0, 0, ABS_MAX, 0, 0, 0));
                builder
                    .input_id(id(3))
                    .with_keys(&buttons)?
                    .with_absolute_axis(&axis(AbsoluteAxisCode::ABS_X))?
                    .with_absolute_axis(&axis(AbsoluteAxisCode::ABS_Y))?
                    .build()?
            }
        };
        Ok(Box::new(device))
    }
}

impl Device for VirtualDevice {
    fn emit(&mut self, events: &[InputEvent]) -> io::Result<()> {
        VirtualDevice::emit(self, events)
    }

    fn is_announced(&mut self) -> bool {
        // Without udev nobody says.
        if !Path::new(UDEV_DATA).is_dir() {
            return true;
        }
        let Ok(number) = self.node().and_then(std::fs::metadata).map(|it| it.rdev()) else {
            return false;
        };
        let (major, minor) = (rustix::fs::major(number), rustix::fs::minor(number));
        Path::new(UDEV_DATA)
            .join(format!("c{major}:{minor}"))
            .exists()
    }

    fn node(&mut self) -> io::Result<PathBuf> {
        self.enumerate_dev_nodes_blocking()?
            .find_map(|path| path.ok())
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

impl Devices {
    fn new(kernel: Box<dyn Kernel>, own: OwnInput, exact: Exact) -> Self {
        Self {
            kernel,
            created: Default::default(),
            is_broken: false,
            last_event: None,
            // The kernel starts a device there.
            last_abs: (0, 0),
            wheel: Wheel::default(),
            own,
            exact,
        }
    }

    fn has(&self, target: Target) -> bool {
        self.created[target as usize].is_some()
    }

    /// Creates those of the devices that do not exist yet, and waits until the desktop knows them.
    fn create(&mut self, targets: &[Target]) -> Result<()> {
        let mut result = Ok(());
        let mut new = Vec::new();
        for target in targets {
            if self.has(*target) {
                continue;
            }
            match self.kernel.create(*target) {
                Ok(device) => {
                    log::info!("created the input device \"{}\"", target.name());
                    self.created[*target as usize] = Some(device);
                    new.push(*target);
                }
                Err(error) => {
                    self.is_broken = true;
                    result = Err(access_error(error));
                    break;
                }
            }
        }
        if new.is_empty() {
            return result;
        }
        let limit = Instant::now() + ANNOUNCE_LIMIT;
        for target in new {
            while let Some(device) = &mut self.created[target as usize]
                && !device.is_announced()
            {
                if Instant::now() >= limit {
                    log::warn!("udev has not processed \"{}\" yet", target.name());
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        std::thread::sleep(SETTLE);
        result
    }

    /// Creates what a shortcut takes, all at once.
    fn prepare(&mut self, shortcut: Shortcut) -> Result<()> {
        let trigger = match shortcut.trigger {
            Trigger::Key(_) => Target::Keyboard,
            Trigger::Mouse(button) => {
                button_code(button)?;
                Target::Mouse
            }
        };
        if shortcut.modifiers.is_empty() {
            self.create(&[trigger])
        } else {
            self.create(&[Target::Keyboard, trigger])
        }
    }

    /// Writes events for a device once they can follow: the desktop has to know the device and to
    /// have read the events of the others.
    fn emit(&mut self, target: Target, events: &[InputEvent]) -> Result<()> {
        self.create(&[target])?;
        if self.last_event.is_some_and(|(_, last)| last != target) {
            self.catch_up();
        }
        self.last_event = Some((Instant::now(), target));
        match &mut self.created[target as usize] {
            Some(device) => device.emit(events).map_err(write_error),
            None => Ok(()), // Not after `create`.
        }
    }

    /// Waits until the compositor has read what was written.
    fn catch_up(&self) {
        if let Some((at, _)) = self.last_event {
            std::thread::sleep(CATCH_UP.saturating_sub(at.elapsed()));
        }
    }

    fn press(&mut self, target: Target, code: u16, down: bool) -> Result<()> {
        // Nothing is down on a device that does not exist.
        if !down && !self.has(target) {
            return Ok(());
        }
        self.emit(
            target,
            &[InputEvent::new(EventType::KEY.0, code, down.into())],
        )
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        let own = self.own.clone();
        if !down {
            return own.release(key, &mut Press(self, key));
        }
        own.press(key, &mut Press(self, key))
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        self.press(Target::Mouse, button_code(button)?, down)
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let event =
            |code: AbsoluteAxisCode, value| InputEvent::new(EventType::ABSOLUTE.0, code.0, value);
        if self.last_abs == (x, y) {
            // The kernel drops absolute values that did not change, but another mouse may have
            // moved the pointer since. A step aside first makes the values change.
            let aside = if x > 0 { x - 1 } else { x + 1 };
            self.emit(Target::Pointer, &[event(AbsoluteAxisCode::ABS_X, aside)])?;
        }
        self.emit(
            Target::Pointer,
            &[
                event(AbsoluteAxisCode::ABS_X, x),
                event(AbsoluteAxisCode::ABS_Y, y),
            ],
        )?;
        self.last_abs = (x, y);
        Ok(())
    }

    fn relative(&mut self, moves: &[(RelativeAxisCode, i32)]) -> Result<()> {
        if moves.is_empty() {
            return Ok(());
        }
        let events: Vec<InputEvent> = moves
            .iter()
            .map(|(code, value)| InputEvent::new(EventType::RELATIVE.0, code.0, *value))
            .collect();
        self.emit(Target::Mouse, &events)
    }
}

/// A key on its way.
struct Press<'a>(&'a mut Devices, Key);

impl Out<InputError> for Press<'_> {
    fn write(&mut self, down: bool) -> Result<()> {
        self.0.press(Target::Keyboard, self.1.to_evdev(), down)
    }

    fn has_exact(&mut self) -> bool {
        let is_ready = self.0.exact.is_ready();
        if is_ready {
            self.0.catch_up();
        }
        is_ready
    }

    fn prepare(&mut self) {
        // A new device takes a while, and so do the events of the others.
        if let Err(error) = self.0.create(&[Target::Keyboard]) {
            // Writing the key says the same again.
            log::debug!("no keyboard yet: {error}");
        } else if (self.0.last_event).is_some_and(|(_, last)| last != Target::Keyboard) {
            self.0.catch_up();
        }
    }

    fn write_exact(&mut self, down: bool) -> Result<()> {
        self.0.catch_up();
        self.0.last_event = None;
        self.0.exact.press(self.1, down)
    }
}

impl Keys for Devices {
    fn prepare(&mut self) -> Result<()> {
        self.create(&[Target::Keyboard])
    }

    fn press(&mut self, key: Key, down: bool) -> Result<()> {
        self.key(key, down)
    }
}

impl Drop for Devices {
    /// The kernel throws away what nobody has read when a device goes away.
    fn drop(&mut self) {
        self.catch_up();
    }
}

fn button_code(button: MouseButton) -> Result<u16> {
    button.to_evdev().ok_or(InputError::UnmappedButton {
        backend: "uinput",
        button,
    })
}

fn write_error(error: io::Error) -> InputError {
    InputError::os("writing to a virtual input device", error)
}

impl Backend for UinputBackend {
    fn name(&self) -> &'static str {
        "uinput"
    }

    fn prepare(&mut self, shortcut: Shortcut) -> Result<()> {
        self.devices.prepare(shortcut)
    }

    fn is_broken(&self) -> bool {
        self.devices.is_broken
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        self.devices.key(key, down)
    }

    fn private(&self) -> Option<Private> {
        Some(self.devices.own.private())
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
        self.typist.type_text(text, &mut self.devices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulate::linux::exact::ExactKeys;
    use crate::simulate::{InputSimulator as _, Simulator, TextMethod};
    use deck_core::injected::{Gate, InForce, KeyEffect, Keys as Bound, Lift, Lifted, Source};
    use parking_lot::Mutex;
    use std::sync::Arc;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Did {
        Create(Target),
        Announce(Target),
        Emit(Target),
        Remove(Target),
        /// Through the desktop, which has then handled it.
        Exact(Key, bool),
        Lift(Key),
        Restore,
    }

    /// Stands in for `/dev/uinput` and touches nothing. Clones share what happened.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<FakeState>>);

    #[derive(Default)]
    struct FakeState {
        log: Vec<(Instant, Did)>,
        /// What `/dev/uinput` answers, if it refuses.
        refuses: Option<io::ErrorKind>,
        checks: usize,
        /// Whether the desktop takes keys directly.
        exact: bool,
        /// The desktop does not give our shortcuts back.
        keeps: bool,
        own: OwnInput,
    }

    impl Fake {
        fn open(&self) -> Simulator<UinputBackend> {
            self.open_with(TextOptions::default())
        }

        fn open_with(&self, text: TextOptions) -> Simulator<UinputBackend> {
            let backend = self.backend(true, text);
            Simulator::new(backend.unwrap(), Duration::ZERO)
        }

        fn backend(&self, is_allowed: bool, text: TextOptions) -> Result<UinputBackend> {
            let desktop = self.clone();
            let exact = Exact::new(move || match desktop.0.lock().exact {
                true => Ok(Box::new(FakeExact(desktop.clone()))),
                false => Err(InputError::unsupported("this", "the test has no such way")),
            });
            let own = self.0.lock().own.clone();
            UinputBackend::open_on(Box::new(self.clone()), is_allowed, text, own, exact)
        }

        fn did(&self, did: Did) {
            self.0.lock().log.push((Instant::now(), did));
        }

        fn log(&self) -> Vec<Did> {
            self.0.lock().log.iter().map(|(_, did)| *did).collect()
        }

        fn created(&self) -> Vec<Target> {
            let log = self.log().into_iter();
            log.filter_map(|did| match did {
                Did::Create(target) => Some(target),
                _ => None,
            })
            .collect()
        }

        fn removed(&self) -> Vec<Target> {
            let log = self.log().into_iter();
            log.filter_map(|did| match did {
                Did::Remove(target) => Some(target),
                _ => None,
            })
            .collect()
        }

        /// When it happened for the first time.
        fn at(&self, did: Did) -> Instant {
            let state = self.0.lock();
            let found = state.log.iter().find(|(_, other)| *other == did);
            found.unwrap_or_else(|| panic!("no {did:?}")).0
        }
    }

    impl Kernel for Fake {
        fn check(&self) -> Result<()> {
            let mut state = self.0.lock();
            state.checks += 1;
            state
                .refuses
                .map_or(Ok(()), |kind| Err(access_error(kind.into())))
        }

        fn create(&self, target: Target) -> io::Result<Box<dyn Device>> {
            if let Some(kind) = self.0.lock().refuses {
                return Err(kind.into());
            }
            self.did(Did::Create(target));
            Ok(Box::new(FakeDevice {
                kernel: self.clone(),
                target,
                looks: 0,
            }))
        }
    }

    struct FakeExact(Fake);

    impl ExactKeys for FakeExact {
        fn is_alive(&mut self) -> bool {
            self.0.0.lock().exact
        }
        fn press(&mut self, key: Key, down: bool) -> Result<()> {
            self.0.did(Did::Exact(key, down));
            Ok(())
        }
    }

    impl Gate for Fake {
        fn lift(&self, key: Key, _: &[u64]) -> Lift {
            if self.0.lock().keeps {
                return Lift::Kept;
            }
            self.did(Did::Lift(key));
            Lift::Lifted(Box::new(Away(self.clone())))
        }
        fn effect(&self, _: Option<u64>) -> KeyEffect {
            KeyEffect::PASSES
        }
    }

    /// Gives the shortcut back right after the press.
    struct Away(Fake);

    impl Lifted for Away {
        fn pressed(&mut self) {
            self.0.did(Did::Restore);
        }
    }

    struct FakeDevice {
        kernel: Fake,
        target: Target,
        looks: usize,
    }

    impl Device for FakeDevice {
        fn emit(&mut self, _: &[InputEvent]) -> io::Result<()> {
            self.kernel.did(Did::Emit(self.target));
            Ok(())
        }

        /// udev takes a while.
        fn is_announced(&mut self) -> bool {
            self.looks += 1;
            if self.looks == 10 {
                self.kernel.did(Did::Announce(self.target));
            }
            self.looks >= 10
        }

        fn node(&mut self) -> io::Result<PathBuf> {
            Ok(self.target.name().into())
        }
    }

    impl Drop for FakeDevice {
        fn drop(&mut self) {
            self.kernel.did(Did::Remove(self.target));
        }
    }

    const PASTE: &str = "Ctrl+V";
    const DESKTOP: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };

    #[test]
    fn starting_and_stopping_creates_no_device() {
        let fake = Fake::default();
        let mut input = fake.open();
        assert_eq!(fake.0.lock().checks, 1);
        // Nor does letting go of what was never pressed, or moving by nothing.
        input.key_up(Key::A).unwrap();
        input.button_up(MouseButton::Left).unwrap();
        input.move_rel(0, 0).unwrap();
        input.scroll(0.0, 0.0001).unwrap();
        input.type_text("").unwrap();
        input.release_all().unwrap();
        drop(input);
        assert_eq!(fake.log(), []);
    }

    #[test]
    fn a_shortcut_creates_the_keyboard_and_nothing_else() {
        let fake = Fake::default();
        let mut input = fake.open();
        input.shortcut(PASTE.parse().unwrap()).unwrap();
        input.shortcut(PASTE.parse().unwrap()).unwrap();
        assert_eq!(fake.created(), [Target::Keyboard]);
        let emitted = Did::Emit(Target::Keyboard);
        let count = |log: Vec<Did>| log.into_iter().filter(|did| *did == emitted).count();
        assert_eq!(count(fake.log()), 8);
        assert_eq!(fake.removed(), []);
        drop(input);
        assert_eq!(fake.removed(), [Target::Keyboard]);
    }

    #[test]
    fn the_first_key_waits_until_the_desktop_knows_the_keyboard() {
        let fake = Fake::default();
        let mut input = fake.open();
        input.shortcut(PASTE.parse().unwrap()).unwrap();
        let announced = fake.at(Did::Announce(Target::Keyboard));
        assert!(announced > fake.at(Did::Create(Target::Keyboard)));
        assert!(fake.at(Did::Emit(Target::Keyboard)) >= announced + SETTLE);
        // Only the first one.
        let start = Instant::now();
        input.shortcut(PASTE.parse().unwrap()).unwrap();
        assert!(start.elapsed() < SETTLE);
    }

    #[test]
    fn preparing_leaves_nothing_to_wait_for() {
        let fake = Fake::default();
        let mut input = fake.open();
        input.prepare(PASTE.parse().unwrap()).unwrap();
        assert_eq!(
            fake.log(),
            [
                Did::Create(Target::Keyboard),
                Did::Announce(Target::Keyboard)
            ]
        );
        let start = Instant::now();
        input.shortcut(PASTE.parse().unwrap()).unwrap();
        assert!(start.elapsed() < SETTLE);
        assert_eq!(fake.created(), [Target::Keyboard]);
    }

    #[test]
    fn buttons_wheels_and_relative_motion_create_the_mouse() {
        type Act = fn(&mut Simulator<UinputBackend>) -> Result<()>;
        let acts: [Act; 3] = [
            |input| input.button_click(MouseButton::Left),
            |input| input.move_rel(3, 0),
            |input| input.scroll(0.0, 1.0),
        ];
        for act in acts {
            let fake = Fake::default();
            let mut input = fake.open();
            act(&mut input).unwrap();
            assert_eq!(fake.created(), [Target::Mouse]);
            drop(input);
            assert_eq!(fake.removed(), [Target::Mouse]);
        }
    }

    #[test]
    fn an_absolute_move_creates_the_pointer() {
        let fake = Fake::default();
        let mut input = fake.open();
        // The corner is where the kernel starts, so it takes a step aside to be an event.
        let backend = input.backend_mut();
        backend.move_to(Point::default(), DESKTOP).unwrap();
        assert_eq!(
            fake.log(),
            [
                Did::Create(Target::Pointer),
                Did::Announce(Target::Pointer),
                Did::Emit(Target::Pointer),
                Did::Emit(Target::Pointer)
            ]
        );
    }

    #[test]
    fn a_click_with_ctrl_creates_both_before_ctrl_goes_down() {
        let fake = Fake::default();
        let mut input = fake.open();
        input.shortcut("Ctrl+MouseLeft".parse().unwrap()).unwrap();
        assert_eq!(
            fake.log()[..2],
            [Did::Create(Target::Keyboard), Did::Create(Target::Mouse)]
        );
        assert_eq!(fake.created().len(), 2);
        assert_eq!(fake.log()[4], Did::Emit(Target::Keyboard));
    }

    #[test]
    fn typing_with_keys_creates_the_keyboard() {
        let fake = Fake::default();
        let mut input = fake.open_with(TextOptions {
            method: TextMethod::UsKeys,
            assume_us_layout: true,
            ..TextOptions::default()
        });
        input.type_text("ab").unwrap();
        assert_eq!(fake.created(), [Target::Keyboard]);
    }

    #[test]
    fn a_panic_removes_what_was_created() {
        let fake = Fake::default();
        let mut input = fake.open();
        let thread = std::thread::spawn(move || {
            input.key_down(Key::A).unwrap();
            input.button_down(MouseButton::Left).unwrap();
            panic!("on purpose");
        });
        assert!(thread.join().is_err());
        assert_eq!(fake.created(), [Target::Keyboard, Target::Mouse]);
        assert_eq!(fake.removed(), fake.created());
    }

    #[test]
    fn the_switch_allows_no_device() {
        let fake = Fake::default();
        let options = TextOptions::default();
        let error = fake.backend(false, options).err();
        let error = error.unwrap().to_string();
        assert!(
            error.contains(deck_core::platform::NO_INPUT_DEVICES_ENV),
            "{error}"
        );
        assert_eq!(fake.0.lock().checks, 0);
        assert_eq!(fake.log(), []);
    }

    #[test]
    fn a_missing_permission_shows_at_the_start_and_later() {
        let fake = Fake::default();
        let mut input = fake.open();
        assert!(!input.is_broken());
        fake.0.lock().refuses = Some(io::ErrorKind::PermissionDenied);
        let error = input.key_tap(Key::A).unwrap_err();
        assert!(matches!(error, InputError::Permission { .. }), "{error}");
        assert!(input.is_broken());
        assert!(input.held_keys().is_empty());
        let again = fake.backend(true, TextOptions::default());
        let error = again.err().unwrap();
        assert!(matches!(error, InputError::Permission { .. }), "{error}");
        assert_eq!(fake.log(), []);
    }

    #[test]
    fn a_key_of_our_own_shortcut_goes_through_the_desktop_while_it_is_lifted() {
        let fake = Fake::default();
        fake.0.lock().exact = true;
        let own = fake.0.lock().own.clone();
        let gate: Arc<dyn Gate> = Arc::new(fake.clone());
        own.set_gate(Arc::downgrade(&gate));
        let keys = Bound::Known(vec!["F13".parse().unwrap()]);
        own.set_in_force(Source::Portal, vec![InForce { token: 1, keys }]);
        let mut input = fake.open();
        input.key_tap(Key::F13).unwrap();
        let through = [
            Did::Lift(Key::F13),
            Did::Exact(Key::F13, true),
            Did::Restore,
            Did::Exact(Key::F13, false),
        ];
        // Not even a device is made for it.
        assert_eq!(fake.log(), through);

        // It does not overtake what was written before, and other keys go the usual way.
        input.key_tap(Key::A).unwrap();
        let start = fake.0.lock().log.last().unwrap().0;
        input.key_tap(Key::F13).unwrap();
        let lifted = fake.0.lock().log.iter().rev().nth(3).unwrap().0;
        assert_eq!(fake.log()[fake.log().len() - 4..], through);
        assert!(lifted.duration_since(start) >= CATCH_UP - Duration::from_millis(1));

        // Without the direct way nothing is lifted.
        fake.0.lock().exact = false;
        let before = fake.log().len();
        input.key_tap(Key::F13).unwrap();
        let emit = Did::Emit(Target::Keyboard);
        assert_eq!(fake.log()[before..], [emit, emit]);
        assert!(own.is_echo(1, None), "but it is noted");
    }

    /// The keyboard takes a while to come up. What the user presses meanwhile is not the deck's key.
    #[test]
    fn a_keyboard_that_has_to_be_made_is_there_before_the_key_is_noted() {
        let fake = Fake::default();
        {
            let mut state = fake.0.lock();
            (state.exact, state.keeps) = (true, true);
        }
        let own = fake.0.lock().own.clone();
        let gate: Arc<dyn Gate> = Arc::new(fake.clone());
        own.set_gate(Arc::downgrade(&gate));
        let keys = Bound::Known(vec!["F13".parse().unwrap()]);
        own.set_in_force(Source::X11, vec![InForce { token: 1, keys }]);
        let mut input = fake.open();
        let before = own.now();
        input.key_tap(Key::F13).unwrap();
        assert_eq!(fake.created(), [Target::Keyboard]);
        assert!(own.now() - before >= SETTLE.as_millis() as u32);
        assert!(!own.is_echo(1, Some(before + 100)));
        assert!(own.is_echo(1, Some(own.now())));
    }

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
        assert!(Target::ALL.iter().all(|target| target.name().len() < 79));
    }
}
