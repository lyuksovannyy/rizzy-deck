//! The virtual devices for real. The test takes the devices for itself (`EVIOCGRAB`), so the
//! desktop never sees these events.
#![cfg(target_os = "linux")]

use deck_core::keys::{Key, MouseButton};
use deck_input::simulate::linux::uinput::{DEVICE_NAME_PREFIX, UinputBackend, check_access};
use deck_input::{DisplaySelector, InputSimulator, Position, Simulator, TextOptions};
use evdev::{Device, EventType};
use std::path::Path;
use std::time::{Duration, Instant};

/// Opens and grabs a device. udev needs a moment to give access to it.
fn grab(node: &Path) -> Device {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match Device::open(node) {
            Ok(mut device) => {
                device.grab().unwrap();
                device.set_nonblocking(true).unwrap();
                return device;
            }
            Err(error) if Instant::now() > deadline => panic!("{}: {error}", node.display()),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// The events since the last call, as (type, code, value), without the ends of the frames.
fn read(device: &mut Device) -> Vec<(EventType, u16, i32)> {
    std::thread::sleep(Duration::from_millis(20));
    match device.fetch_events() {
        Ok(events) => events
            .filter(|event| event.event_type() != EventType::SYNCHRONIZATION)
            .map(|event| (event.event_type(), event.code(), event.value()))
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Vec::new(),
        Err(error) => panic!("{error}"),
    }
}

#[test]
#[ignore = "needs write access to /dev/uinput and read access to /dev/input"]
fn events_come_out_of_the_kernel() {
    check_access().unwrap();
    let backend = UinputBackend::open(TextOptions::default()).unwrap();
    let mut input = Simulator::new(backend, Duration::from_millis(1));
    let nodes = input.backend_mut().nodes().unwrap();
    println!("{nodes:?}");
    let [mut keyboard, mut mouse, mut pointer] = nodes.each_ref().map(|node| grab(node));
    for device in [&keyboard, &mouse, &pointer] {
        let name = device.name().unwrap();
        println!("{name}: {:?}", device.input_id());
        assert!(name.starts_with(DEVICE_NAME_PREFIX));
    }

    // Every key of deck-core makes it through.
    for key in Key::all() {
        input.key_tap(key).unwrap();
        let code = key.to_evdev();
        assert_eq!(
            read(&mut keyboard),
            [(EventType::KEY, code, 1), (EventType::KEY, code, 0)],
            "{key}"
        );
    }

    input.shortcut("Ctrl+Shift+F24".parse().unwrap()).unwrap();
    assert_eq!(read(&mut keyboard).len(), 6);

    for number in 1..=16 {
        let button = MouseButton::from_number(number).unwrap();
        input.button_click(button).unwrap();
        let code = button.to_evdev().unwrap();
        assert_eq!(
            read(&mut mouse),
            [(EventType::KEY, code, 1), (EventType::KEY, code, 0)],
            "{button}"
        );
    }

    let relative = EventType::RELATIVE;
    input.move_rel(5, -7).unwrap();
    assert_eq!(read(&mut mouse), [(relative, 0, 5), (relative, 1, -7)]);
    input.scroll(1.0, 0.5).unwrap();
    assert_eq!(
        read(&mut mouse),
        [(relative, 11, -60), (relative, 12, 120), (relative, 6, 1)]
    );

    // The same place twice still gives events, or the pointer would stay where another mouse
    // moved it.
    let middle = Position::Fraction { x: 0.5, y: 0.5 };
    for _ in 0..2 {
        input.move_abs(&DisplaySelector::Desktop, middle).unwrap();
        let events = read(&mut pointer);
        println!("{events:?}");
        let (_, _, x) = events.iter().rfind(|(_, code, _)| *code == 0).unwrap();
        assert!((x - 32768).abs() < 64, "{events:?}");
    }

    // Dropping lets go.
    input.key_down(Key::ShiftLeft).unwrap();
    input.button_down(MouseButton::Left).unwrap();
    assert_eq!(read(&mut keyboard).len() + read(&mut mouse).len(), 2);
    drop(input);
    // The kernel reports releases too when a device goes away, so the device is what matters.
    assert!(Device::open(&nodes[0]).is_err());
}
