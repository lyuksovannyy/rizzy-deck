use super::*;
use crate::{CaptureOptions, HotkeyEvent, HotkeySpec, HotkeyState};
use x11rb::protocol::xproto;
use x11rb::protocol::xtest::ConnectionExt as _;

/// The usual `xmodmap -pm`: Shift, Lock, Control, Alt, Num Lock, -, Super, -.
const USUAL: [u8; 16] = [50, 62, 66, 0, 37, 105, 64, 108, 77, 0, 0, 0, 133, 134, 0, 0];

#[test]
fn reads_the_modifier_mapping() {
    let usual = ModifierBits::new(&USUAL, 2);
    let all = Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT | Modifiers::META;
    assert_eq!(usual.mask_of(all), 0b0100_1101);
    assert_eq!(
        usual.modifiers_in(0b0101_1010),
        Modifiers::META | Modifiers::ALT
    );
    assert_eq!(usual.lock_states(), [0, 0b10, 0b1_0000, 0b1_0010]);

    // Alt and Super trade places; no Num Lock.
    let odd = [50, 0, 66, 0, 37, 0, 133, 0, 0, 0, 0, 0, 64, 0, 0, 0];
    let odd = ModifierBits::new(&odd, 2);
    assert_eq!(odd.mask_of(Modifiers::ALT), 1 << 6);
    assert_eq!(odd.mask_of(Modifiers::META), 1 << 3);
    assert_eq!(odd.lock_states(), [0, 0b10]);
    // An empty mapping falls back to the usual one.
    assert_eq!(ModifierBits::new(&[], 0).mask_of(all), 0b0100_1101);
}

/// Types with XTEST. It has a window, as Xwayland only hears of input while it has the focus. KWin
/// also needs `XwaylandEisNoPrompt=true` in the `[Xwayland]` group of kwinrc.
struct Typist(RustConnection, Window, Window);

impl Typist {
    fn new() -> Self {
        let (connection, screen) = x11rb::connect(None).unwrap();
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id().unwrap();
        let (class, look) = (
            xproto::WindowClass::INPUT_OUTPUT,
            xproto::CreateWindowAux::new(),
        );
        connection
            .create_window(0, window, root, 0, 0, 200, 200, 0, class, 0, &look)
            .unwrap();
        connection.map_window(window).unwrap().check().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        Self(connection, root, window)
    }

    /// Asks for the keys that the window gets.
    fn listen(&self) {
        let keys =
            xproto::ChangeWindowAttributesAux::new().event_mask(xproto::EventMask::KEY_PRESS);
        (self.0.change_window_attributes(self.2, &keys).unwrap())
            .check()
            .unwrap();
    }

    fn send(&self, inputs: &[(Trigger, bool)]) {
        for &(trigger, down) in inputs {
            let (kind, code) = match (trigger, down) {
                (Trigger::Key(key), true) => (xproto::KEY_PRESS_EVENT, keycode(key)),
                (Trigger::Key(key), false) => (xproto::KEY_RELEASE_EVENT, keycode(key)),
                (Trigger::Mouse(b), true) => (xproto::BUTTON_PRESS_EVENT, b.to_x11()),
                (Trigger::Mouse(b), false) => (xproto::BUTTON_RELEASE_EVENT, b.to_x11()),
            };
            (self
                .0
                .xtest_fake_input(kind, code.unwrap(), 0, self.1, 0, 0, 0))
            .unwrap()
            .check()
            .unwrap();
        }
    }
}

fn start() -> Arc<Hub> {
    let hub = Arc::new(Hub::new());
    hub.set_backends(vec![Box::new(X11::new(&hub))]);
    hub
}

fn bind(hub: &Hub, id: &str, keys: &str) {
    let spec = HotkeySpec::new(id, keys.parse().unwrap(), "");
    hub.update(false, |router, _| router.insert(spec, vec![KIND]))
        .unwrap();
    assert!(hub.wait_settled(Duration::from_secs(5)));
}

fn heard(events: &flume::Receiver<HotkeyEvent>) -> String {
    let mut all = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_millis(400)) {
        let sign = if event.state == HotkeyState::Pressed {
            '+'
        } else {
            '-'
        };
        all.push(format!("{sign}{}", event.id));
    }
    all.join(" ")
}

const F16: Trigger = Trigger::Key(Key::F16);
const CTRL: Trigger = Trigger::Key(Key::ControlLeft);
const SIDE: Trigger = Trigger::Mouse(MouseButton::Back);

#[test]
#[ignore = "sends input (XTEST): run only when asked by the user"]
fn real_grabs_and_raw_events() {
    let typist = Typist::new();
    let hub = start();
    let events = hub.events();
    bind(&hub, "key", "Ctrl+F16");
    bind(&hub, "button", "Mouse4");
    let states: Vec<_> = hub.status().0.iter().map(|it| it.state).collect();
    assert_eq!(
        states,
        [crate::BindingState::Active; 2],
        "{:#?}",
        hub.status()
    );

    typist.send(&[(CTRL, true), (F16, true)]);
    // Longer than it takes for a key to repeat.
    std::thread::sleep(Duration::from_millis(900));
    typist.send(&[(F16, false), (CTRL, false)]);
    assert_eq!(heard(&events), "+key -key");
    typist.send(&[(F16, true), (F16, false), (SIDE, true), (SIDE, false)]);
    assert_eq!(heard(&events), "+button -button");

    // Someone else wants the same key.
    let other = start();
    bind(&other, "key", "Ctrl+F16");
    let status = &other.status().0[0];
    assert_eq!(status.state, crate::BindingState::Failed);
    assert!(status.reason.contains("Another program"), "{status:?}");
    hub.update(false, |router, _| router.remove("key")).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    bind(&other, "key2", "Ctrl+F16");
    assert_eq!(other.status().0[1].state, crate::BindingState::Active);
    other.close();
    hub.close();
}

#[test]
#[ignore = "sends input (XTEST): run only when asked by the user"]
fn records_real_keys() {
    let typist = Typist::new();
    let hub = start();
    // With a binding, whose grab must not hide the key.
    let events = hub.events();
    bind(&hub, "a", "Ctrl+F16");
    let raw = hub.raw_events().unwrap();
    for exclusive in [false, true] {
        let options = CaptureOptions {
            exclusive,
            ..CaptureOptions::new(Duration::from_secs(5))
        };
        let recorder = Arc::clone(&hub);
        let thread = std::thread::spawn(move || recorder.capture(options, |_| ()));
        std::thread::sleep(Duration::from_millis(300));
        typist.send(&[(CTRL, true), (F16, true), (F16, false), (CTRL, false)]);
        assert_eq!(thread.join().unwrap(), Ok("Ctrl+F16".parse().unwrap()));
    }
    assert_eq!(heard(&events), "", "recorded, not run");
    let inputs: Vec<_> = raw.drain().map(|event| event.input).collect();
    assert_eq!(inputs, [CTRL, F16, F16, CTRL, CTRL, F16, F16, CTRL]);
    hub.close();
}

#[test]
fn a_key_held_before_the_grab_hides_only_its_repeats() {
    let mut held = HeldBefore(HashMap::from([(9, None)]));
    assert!(held.hides(9, 100) && held.is_waiting());
    assert!(!held.hides(10, 100));
    held.released(9, 250);
    assert!(!held.is_waiting());
    // Read late, but it happened before the release.
    assert!(held.hides(9, 249));
    assert!(!held.hides(9, 251));
    // From now on it is a key like any other.
    assert!(!held.hides(9, 240));

    let mut held = HeldBefore(HashMap::from([(9, Some(5))]));
    assert!(held.hides(9, u32::MAX - 5), "the clock wrapped around");
}

#[test]
fn orders_during_an_outage_include_what_to_observe() {
    let hub = Arc::new(Hub::new());
    let observe = Observe {
        all: true,
        exclusive: true,
    };
    let news = News {
        bindings: None,
        observe,
    };
    let mut client = Client::new(Arc::clone(&hub), Mailbox::with(&hub, KIND, news));
    assert_eq!(client.obey(), Some(false));
    assert_eq!(client.observe, observe);
}

#[test]
fn keys_to_pass_on_are_watched_and_not_grabbed() {
    let binding = |keys: &str, pass_through| Binding {
        token: 1,
        id: "a".into(),
        shortcut: keys.parse().unwrap(),
        pass_through,
        description: String::new(),
    };
    assert!(!is_watched(&binding("Ctrl+F9", false)));
    assert!(is_watched(&binding("Ctrl+F9", true)));
    assert!(is_watched(&binding("Mouse4", false)));
}

/// Key presses the focused window gets.
fn leaked(typist: &Typist) -> usize {
    let mut presses = 0;
    while let Some(event) = typist.0.poll_for_event().unwrap() {
        presses += usize::from(matches!(event, Event::KeyPress(_)));
    }
    presses
}

#[test]
#[ignore = "sends input (XTEST): run only when asked by the user"]
fn what_is_recorded_neither_runs_nor_leaks_while_it_is_held() {
    let typist = Typist::new();
    typist.listen();
    let hub = start();
    let events = hub.events();
    // The window does hear what nobody takes.
    typist.send(&[(F16, true), (F16, false)]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(leaked(&typist), 1);

    for exclusive in [false, true] {
        let options = CaptureOptions {
            exclusive,
            ..CaptureOptions::new(Duration::from_secs(5))
        };
        let recorder = Arc::clone(&hub);
        let thread = std::thread::spawn(move || recorder.capture(options, |_| ()));
        std::thread::sleep(Duration::from_millis(300));
        typist.send(&[(CTRL, true), (F16, true)]);
        assert_eq!(thread.join().unwrap(), Ok("Ctrl+F16".parse().unwrap()));
        // Longer than it takes for a key to repeat. Without a binding that would take it.
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(leaked(&typist) == 0, exclusive);
        bind(&hub, "new", "Ctrl+F16");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(heard(&events), "", "exclusive: {exclusive}");
        typist.send(&[(F16, false), (F16, true)]);
        assert_eq!(heard(&events), "+new", "exclusive: {exclusive}");
        typist.send(&[(F16, false), (CTRL, false)]);
        assert_eq!(heard(&events), "-new");

        // Released before it repeats, which the grab does not notice.
        hub.update(false, |router, _| router.remove("new")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        typist.send(&[(CTRL, true), (F16, true)]);
        bind(&hub, "new", "Ctrl+F16");
        typist.send(&[(F16, false), (F16, true), (F16, false), (CTRL, false)]);
        assert_eq!(heard(&events), "+new -new");
        hub.update(false, |router, _| router.remove("new")).unwrap();
        std::thread::sleep(Duration::from_millis(200));

        // The keyboard is back.
        leaked(&typist);
        typist.send(&[(F16, true), (F16, false)]);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(leaked(&typist), 1, "exclusive: {exclusive}");
    }
    hub.close();
}

#[test]
#[ignore = "sends input (XTEST): run only when asked by the user"]
fn keys_to_pass_on_run_and_reach_the_window() {
    let typist = Typist::new();
    typist.listen();
    let hub = start();
    let events = hub.events();
    for (pass_through, reached) in [(true, 1), (false, 0), (true, 1)] {
        let spec = HotkeySpec::new("a", "F16".parse().unwrap(), "");
        let spec = spec.with_pass_through(pass_through);
        hub.update(false, |router, _| router.insert(spec, vec![KIND]))
            .unwrap();
        assert!(hub.wait_settled(Duration::from_secs(5)));
        assert_eq!(hub.status().0[0].consumed, !pass_through);
        std::thread::sleep(Duration::from_millis(200));
        typist.send(&[(F16, true), (F16, false)]);
        assert_eq!(heard(&events), "+a -a");
        assert_eq!(leaked(&typist), reached);
    }
    hub.close();
}
