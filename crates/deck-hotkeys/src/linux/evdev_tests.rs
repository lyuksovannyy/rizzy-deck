use super::*;
use crate::{CaptureOptions, HotkeyEvent, HotkeySpec, HotkeyState};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU32, Ordering};

const GROUPS: &str = "root:x:0:\ninput:x:992:ann,bob\nplugdev:x:46:\n";

#[test]
fn explains_the_missing_group() {
    let text = |user, own: &[u32]| no_access(GROUPS, 992, user, own).to_string();
    let missing = text("eve", &[1000]);
    assert!(missing.contains("needs the \"input\" group"), "{missing}");
    assert!(
        missing.contains("sudo usermod -aG input $USER"),
        "{missing}"
    );
    let relogin = text("bob", &[1000]);
    assert!(relogin.ends_with("Log out and in again."), "{relogin}");
    let odd = text("bob", &[1000, 992]);
    assert!(odd.contains("Check the permissions"), "{odd}");
    // An unknown group is most likely called what it is called everywhere.
    assert!(no_access("", 5, "", &[]).to_string().contains("\"input\""));
    let nobody = no_access("nobody:x:65534:\n", 65534, "", &[]);
    assert!(nobody.to_string().contains("\"input\""));
}

/// Two directories like those of the kernel. The files of `dev` are plain ones, so only their
/// permissions count.
struct FakeNodes {
    dir: tempfile::TempDir,
}

impl FakeNodes {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn add(&self, number: u32, name: &str, keys: &str, mode: u32) {
        let about = self.dir.path().join(format!("sys/event{number}/device"));
        fs::create_dir_all(about.join("capabilities")).unwrap();
        fs::write(about.join("name"), format!("{name}\n")).unwrap();
        fs::write(about.join("capabilities/key"), format!("{keys}\n")).unwrap();
        let dev = self.dir.path().join("dev");
        fs::create_dir_all(&dev).unwrap();
        let node = dev.join(format!("event{number}"));
        if !node.exists() {
            fs::write(&node, "").unwrap();
        }
        fs::set_permissions(&node, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn access(&self, filter: &Filter) -> Result<(), HotkeyError> {
        let (dev, sys) = (self.dir.path().join("dev"), self.dir.path().join("sys"));
        let nodes = Nodes {
            dev: &dev,
            sys: &sys,
            settle: Duration::ZERO,
        };
        nodes.access(filter).result
    }
}

#[test]
#[cfg(target_pointer_width = "64")]
fn looking_for_access_opens_no_device() {
    let nodes = FakeNodes::new();
    let dev = nodes.dir.path().join("dev");
    fs::create_dir_all(&dev).unwrap();
    // A socket has permissions like any file but cannot be opened.
    let _socket = std::os::unix::net::UnixListener::bind(dev.join("event0")).unwrap();
    assert!(open(&dev.join("event0")).is_err());
    let keyboard = "1000000000007 ff98007a000007ff febeffdfffefffff fffffffffffffffe";
    nodes.add(0, "Keyboard", keyboard, 0o600);
    assert_eq!(nodes.access(&Filter::default()), Ok(()));
}

#[test]
#[cfg(target_pointer_width = "64")]
fn a_readable_gamepad_does_not_hide_that_the_keyboard_is_not() {
    // SAFETY: always succeeds.
    if unsafe { libc::geteuid() } == 0 {
        return; // Root can read everything.
    }
    // From a real machine: only the first two are open to every program.
    let puck = "30000 0 0 e080ffdf01cfffff fffffffffffffffe";
    let system = "c000 0 0 40000001000000 1200000000 0 100000800000000 40000010cc00 \
                  10168000000000 0";
    let keyboard = "1000000000007 ff98007a000007ff febeffdfffefffff fffffffffffffffe";
    let (open, denied) = (0o600, 0o000);
    let nodes = FakeNodes::new();
    let all = Filter::default();
    nodes.add(14, "Valve Software Steam Controller Puck", puck, open);
    nodes.add(10, "Dongle System Control", system, open);
    assert_eq!(nodes.access(&all), Ok(()));
    // Nobody misses these.
    nodes.add(0, "Power Button", "8000 10000000000000 0", denied);
    nodes.add(7, "Video Bus", "3e000b00000000 0 0 0", denied);
    nodes.add(13, "PC Speaker", "0", denied);
    assert_eq!(nodes.access(&all), Ok(()));

    nodes.add(12, "Dongle Keyboard", keyboard, denied);
    let error = nodes.access(&all).unwrap_err();
    assert!(matches!(error, HotkeyError::Permission { .. }), "{error}");
    let ignored = Filter {
        ignored: vec!["Dongle Key".into()],
        only: None,
    };
    assert_eq!(nodes.access(&ignored), Ok(()));
    nodes.add(12, "Dongle Keyboard", keyboard, open);
    assert_eq!(nodes.access(&all), Ok(()));
    nodes.add(9, "Mouse", "ff0000 0 0 0 0", denied);
    assert!(nodes.access(&all).is_err());

    let only_a_button = FakeNodes::new();
    only_a_button.add(0, "Power Button", "8000 10000000000000 0", open);
    let error = only_a_button.access(&all).unwrap_err();
    assert_eq!(error, HotkeyError::System(NOTHING_CONNECTED.to_owned()));
}

#[test]
fn filters_devices_by_name() {
    let filter = Filter {
        ignored: vec!["rizzy-deck".into(), String::new()],
        only: None,
    };
    assert!(filter.accepts("AT Keyboard") && !filter.accepts("rizzy-deck virtual keyboard"));
    let only = Filter {
        only: Some("x".into()),
        ..filter
    };
    assert!(only.accepts("x") && !only.accepts("AT Keyboard"));
}

#[test]
fn every_key_and_button_has_a_code() {
    for trigger in ["Ctrl+A", "F24", "Mouse1", "Mouse8", "MediaPlayPause"] {
        let trigger = trigger.parse::<Shortcut>().unwrap().trigger;
        assert_eq!(trigger_of(code_of(trigger).unwrap()), Some(trigger));
    }
    // BTN_SOUTH, a gamepad.
    assert_eq!(trigger_of(0x130), None);
}

/// A keyboard and mouse in one, made with `/dev/uinput`. The desktop hears it as well, so the
/// tests stick to keys nothing uses.
struct VirtualDevice {
    file: File,
    name: String,
}

const F16: u16 = 186;
const F17: u16 = 187;
const F18: u16 = 188;
const CTRL: u16 = 97;
const TASK: u16 = 0x117;

impl VirtualDevice {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        Self::named(&format!("hotkey test {} {count}", std::process::id()))
    }

    fn named(name: &str) -> Self {
        let file = OpenOptions::new().write(true).open("/dev/uinput").unwrap();
        let fd = file.as_raw_fd();
        // struct uinput_setup: input_id, name[80], ff_effects_max.
        let mut setup = [0u8; 92];
        setup[..2].copy_from_slice(&3u16.to_ne_bytes());
        setup[8..8 + name.len()].copy_from_slice(name.as_bytes());
        let io = |number: u32| (u32::from(b'U') << 8) | number;
        let iow = |number, size: u32| (1 << 30) | (size << 16) | io(number);
        // SAFETY: the requests of uinput.h with the arguments they take.
        unsafe {
            assert_eq!(libc::ioctl(fd, iow(100, 4) as _, i32::from(EV_KEY)), 0);
            for code in [F16, F17, F18, CTRL, TASK, 0x110] {
                assert_eq!(libc::ioctl(fd, iow(101, 4) as _, i32::from(code)), 0);
            }
            assert_eq!(libc::ioctl(fd, iow(3, 92) as _, setup.as_ptr()), 0);
            assert_eq!(libc::ioctl(fd, io(1) as _), 0);
        }
        let name = name.to_owned();
        Self { file, name }
    }

    fn send(&self, events: &[(u16, i32)]) {
        for &(code, value) in events {
            for (kind, code, value) in [(EV_KEY, code, value), (EV_SYN, 0, 0)] {
                let mut bytes = vec![0; size_of::<libc::timeval>()];
                bytes.extend(kind.to_ne_bytes());
                bytes.extend(code.to_ne_bytes());
                bytes.extend(value.to_ne_bytes());
                (&self.file).write_all(&bytes).unwrap();
            }
        }
    }

    fn only(&self) -> Filter {
        Filter {
            ignored: Vec::new(),
            only: Some(self.name.clone()),
        }
    }
}

fn start(filter: Filter) -> Arc<Hub> {
    let hub = Arc::new(Hub::new());
    hub.set_backends(vec![Box::new(Evdev::with_filter(&hub, filter))]);
    hub
}

fn bind(hub: &Hub, id: &str, keys: &str) {
    let spec = HotkeySpec::new(id, keys.parse().unwrap(), "");
    hub.update(false, |router, _| router.insert(spec, vec![KIND]))
        .unwrap();
}

fn settle(hub: &Hub) {
    assert!(hub.wait_settled(Duration::from_secs(5)));
}

/// The next events as "+id" and "-id", until nothing comes for a while.
fn heard(events: &flume::Receiver<HotkeyEvent>) -> String {
    let mut all = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_millis(300)) {
        let sign = if event.state == HotkeyState::Pressed {
            '+'
        } else {
            '-'
        };
        assert!(event.at.elapsed() < Duration::from_secs(2));
        all.push(format!("{sign}{}", event.id));
    }
    all.join(" ")
}

#[test]
#[ignore = "creates input devices: run only when asked by the user"]
fn real_keys_and_buttons() {
    let device = VirtualDevice::new();
    let hub = start(device.only());
    let events = hub.events();
    bind(&hub, "key", "Ctrl+F16");
    bind(&hub, "button", "Mouse8");
    settle(&hub);
    device.send(&[(CTRL, 1), (F16, 1), (F16, 2), (F16, 2), (F16, 0), (CTRL, 0)]);
    assert_eq!(heard(&events), "+key -key");
    device.send(&[
        (F16, 1),
        (F16, 0),
        (CTRL, 1),
        (TASK, 1),
        (TASK, 0),
        (CTRL, 0),
    ]);
    assert_eq!(heard(&events), "+button -button");
    // Unregistered while held.
    device.send(&[(TASK, 1)]);
    assert_eq!(heard(&events), "+button");
    hub.update(false, |router, _| router.remove("button"))
        .unwrap();
    device.send(&[(TASK, 0), (TASK, 1), (TASK, 0)]);
    assert_eq!(heard(&events), "-button");
    // Closed while held.
    device.send(&[(CTRL, 1), (F16, 1)]);
    assert_eq!(heard(&events), "+key");
    hub.close();
    device.send(&[(F16, 0), (CTRL, 0)]);
    assert_eq!(heard(&events), "-key");
}

#[test]
#[ignore = "creates input devices: run only when asked by the user"]
fn the_kernel_keeps_other_keys_to_itself() {
    let device = VirtualDevice::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let reader = loop {
        let mut files = Nodes::system().files().into_iter();
        if let Some(reader) = files.find_map(|path| Device::open(&path, &device.only())) {
            break reader;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    };
    sys::mask_device(&reader.file, &[F16].into_iter().collect()).unwrap();
    device.send(&[(F17, 1), (F17, 0), (F16, 1), (F16, 0)]);
    std::thread::sleep(Duration::from_millis(50));
    let events = sys::read_events(&reader.file).unwrap();
    let keys: Vec<_> = events.iter().filter(|event| event.kind == EV_KEY).collect();
    let codes: Vec<_> = keys.iter().map(|event| event.code).collect();
    assert_eq!(codes, [F16, F16]);
}

#[test]
#[ignore = "creates input devices: run only when asked by the user"]
fn devices_come_and_go() {
    let name = format!("hotkey plug {}", std::process::id());
    let hub = start(Filter {
        ignored: Vec::new(),
        only: Some(name.clone()),
    });
    let events = hub.events();
    bind(&hub, "a", "F17");
    settle(&hub);
    assert_eq!(hub.status().0[0].state, crate::BindingState::Failed);
    let changes = hub.changes();
    let device = VirtualDevice::named(&name);
    let change = changes.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(change.state, crate::BindingState::Active);
    device.send(&[(F17, 1)]);
    assert_eq!(heard(&events), "+a");
    // Unplugged with the key down.
    drop(device);
    assert_eq!(heard(&events), "-a");
}

#[test]
#[ignore = "creates input devices: run only when asked by the user"]
fn one_press_on_two_devices_counts_once() {
    let name = format!("hotkey twin {}", std::process::id());
    let (a, b) = (VirtualDevice::named(&name), VirtualDevice::named(&name));
    let hub = start(a.only());
    let events = hub.events();
    bind(&hub, "a", "F17");
    settle(&hub);
    a.send(&[(F17, 1)]);
    std::thread::sleep(Duration::from_millis(30));
    b.send(&[(F17, 1)]);
    a.send(&[(F17, 0)]);
    std::thread::sleep(Duration::from_millis(30));
    b.send(&[(F17, 0)]);
    assert_eq!(heard(&events), "+a -a");
}

#[test]
#[ignore = "creates input devices: run only when asked by the user"]
fn records_and_streams_real_keys() {
    let device = VirtualDevice::new();
    let hub = start(device.only());
    let events = hub.events();
    bind(&hub, "a", "Ctrl+F18");
    settle(&hub);

    let raw = hub.raw_events().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    device.send(&[(F16, 1), (F16, 2), (F16, 0), (TASK, 1), (TASK, 0)]);
    let next = || raw.recv_timeout(Duration::from_secs(2)).unwrap();
    let got: Vec<_> = (0..4).map(|_| next()).collect();
    let names: Vec<_> = got.iter().map(|event| event.input.to_string()).collect();
    assert_eq!(names, ["F16", "F16", "Mouse8", "Mouse8"]);
    assert!(got.is_sorted_by_key(|event| event.at));
    drop(raw);

    for exclusive in [false, true] {
        let options = CaptureOptions {
            exclusive,
            ..CaptureOptions::new(Duration::from_secs(5))
        };
        let recorder = Arc::clone(&hub);
        let thread = std::thread::spawn(move || recorder.capture(options, |_| ()));
        std::thread::sleep(Duration::from_millis(300));
        device.send(&[(CTRL, 1), (F18, 1), (F18, 0), (CTRL, 0)]);
        assert_eq!(thread.join().unwrap(), Ok("Ctrl+F18".parse().unwrap()));
        assert_eq!(heard(&events), "", "recorded, not run");
        device.send(&[(CTRL, 1), (F18, 1), (F18, 0), (CTRL, 0)]);
        assert_eq!(heard(&events), "+a -a");
    }
}
