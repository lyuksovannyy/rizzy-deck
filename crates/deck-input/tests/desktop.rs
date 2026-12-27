//! What a desktop makes of the simulated input. The pointer tests need KDE Plasma and move the
//! pointer for a moment. The others open a small window and type only once it has the focus.
//!
//! `nested.sh` runs the typing tests without touching the desktop:
//!
//! ```text
//! export DECK_TEST_BACKEND=x11
//! tests/nested.sh cargo test -p deck-input --test desktop -- --ignored --test-threads 1 auto watcher
//! GDK_BACKEND=x11 tests/nested.sh cargo test -p deck-input --test desktop -- --ignored \
//!     --test-threads 1 xtest us_keys clipboard
//! # Full screen, which sends no input, once more with GDK_BACKEND=x11:
//! tests/nested.sh cargo test -p deck-input --test desktop -- --ignored full_screen
//! # The layout must not matter:
//! DECK_TEST_LAYOUTS=ru,us tests/nested.sh cargo test -p deck-input --test desktop -- --ignored auto
//! # A real X server instead of the one of KWin, with a tiny window manager in the test:
//! tests/nested.sh sh -c 'Xwayland :77 -geometry 800x600 & sleep 1; env -u WAYLAND_DISPLAY \
//!     DISPLAY=:77 GDK_BACKEND=x11 XDG_SESSION_TYPE=x11 DECK_TEST_WM=1 cargo test -p deck-input \
//!     --test desktop -- --ignored --test-threads 1 auto xtest watcher x11'
//! ```
#![cfg(target_os = "linux")]

use deck_core::keys::{Key, MouseButton};
use deck_input::{
    BackendChoice, DisplaySelector, InputSimulator, Position, SimulatorOptions, TextMethod,
    TextOptions, WindowWatcher, displays, open_simulator, open_watcher, own_input,
};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
    EventMask, InputFocus, KeyButMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use zbus::blocking::{Connection, connection};

/// Lets a KWin script say where the pointer is.
struct Pointer {
    connection: Connection,
    answers: flume::Receiver<(f64, f64)>,
}

struct Answer(flume::Sender<(f64, f64)>);

#[zbus::interface(name = "org.rizzydeck.Test")]
impl Answer {
    fn pointer(&self, x: String, y: String) {
        self.0
            .send((x.parse().unwrap(), y.parse().unwrap()))
            .unwrap();
    }
}

impl Pointer {
    fn new() -> Self {
        let (tx, answers) = flume::unbounded();
        let connection = connection::Builder::session()
            .unwrap()
            .serve_at("/test", Answer(tx))
            .unwrap()
            .build()
            .unwrap();
        Self {
            connection,
            answers,
        }
    }

    fn position(&self) -> (f64, f64) {
        let mut file = tempfile::Builder::new().suffix(".js").tempfile().unwrap();
        let service = self.connection.unique_name().unwrap();
        std::io::Write::write_all(
            &mut file,
            format!(
                "callDBus('{service}', '/test', 'org.rizzydeck.Test', 'Pointer', \
                 String(workspace.cursorPos.x), String(workspace.cursorPos.y));"
            )
            .as_bytes(),
        )
        .unwrap();
        let name = "rizzy-deck-test-pointer";
        let scripting = |method: &str, body: &[&str]| {
            let reply = match body {
                [one] => self.call("/Scripting", "org.kde.kwin.Scripting", method, &(one,)),
                [one, two] => {
                    self.call("/Scripting", "org.kde.kwin.Scripting", method, &(one, two))
                }
                _ => unreachable!(),
            };
            reply.unwrap()
        };
        let path = file.path().to_str().unwrap();
        let id: i32 = scripting("loadScript", &[path, name])
            .body()
            .deserialize()
            .unwrap();
        self.call(
            &format!("/Scripting/Script{id}"),
            "org.kde.kwin.Script",
            "run",
            &(),
        )
        .unwrap();
        let answer = self.answers.recv_timeout(Duration::from_secs(3)).unwrap();
        scripting("unloadScript", &[name]);
        answer
    }

    /// Waits until nobody moves the pointer.
    fn at_rest(&self) -> (f64, f64) {
        let mut last = self.position();
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(50));
            let now = self.position();
            if now == last {
                return now;
            }
            last = now;
        }
        panic!("somebody keeps moving the pointer");
    }

    fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> zbus::Result<zbus::Message> {
        self.connection
            .call_method(Some("org.kde.KWin"), path, Some(interface), method, body)
    }
}

#[test]
#[ignore = "needs KDE Plasma and moves the pointer"]
fn pointer_lands_on_the_pixel() {
    let pointer = Pointer::new();
    let before = pointer.at_rest();
    let mut input = open_simulator(SimulatorOptions::default(), own_input()).unwrap();
    let mut check = |selector: &DisplaySelector, position, expected: (f64, f64)| {
        // Somebody may use the mouse at the same time, so one miss means nothing.
        for _ in 0..5 {
            pointer.at_rest();
            input.move_abs(selector, position).unwrap();
            std::thread::sleep(Duration::from_millis(10));
            let (x, y) = pointer.position();
            println!("{selector:?} {position:?}: {x}, {y}, expected {expected:?}");
            if (x.floor(), y.floor()) == expected {
                return;
            }
        }
        panic!("the pointer missed five times");
    };
    for display in displays().unwrap() {
        let selector = DisplaySelector::Named(display.name.clone());
        let rect = display.rect;
        for (x, y) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)] {
            let (px, py) = (x * (rect.width - 1.0), y * (rect.height - 1.0));
            check(
                &selector,
                Position::Fraction { x, y },
                ((rect.x + px).floor(), (rect.y + py).floor()),
            );
        }
    }
    // Back to where it was, through the coordinates of the desktop.
    let back = Position::Pixels {
        x: before.0,
        y: before.1,
    };
    check(
        &DisplaySelector::Desktop,
        back,
        (before.0.floor(), before.1.floor()),
    );
}

#[test]
#[ignore = "needs KDE Plasma and moves the pointer"]
fn relative_moves_arrive() {
    let pointer = Pointer::new();
    let mut input = open_simulator(SimulatorOptions::default(), own_input()).unwrap();
    let middle = Position::Fraction { x: 0.5, y: 0.5 };
    // Somebody may use the mouse at the same time, so one miss means nothing.
    for _ in 0..5 {
        pointer.at_rest();
        input.move_abs(&DisplaySelector::Primary, middle).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let before = pointer.position();
        input.move_rel(40, -20).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let after = pointer.position();
        println!("{before:?} moved by (40, -20) to {after:?}");
        if after.0 > before.0 && after.1 < before.1 {
            return;
        }
    }
    panic!("the pointer went elsewhere five times");
}

/// Gives X11 windows the focus when they open and keeps `_NET_ACTIVE_WINDOW`, which is all that
/// these tests need from a window manager. Runs until the process ends.
fn manage_windows() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if std::env::var_os("DECK_TEST_WM").is_none() {
        return;
    }
    ONCE.call_once(|| {
        let (x, screen) = x11rb::connect(None).unwrap();
        let root = x.setup().roots[screen].root;
        let property = x.intern_atom(false, b"_NET_ACTIVE_WINDOW").unwrap();
        let property = property.reply().unwrap().atom;
        let activate = move |x: &RustConnection, window: u32| {
            x.change_property32(
                PropMode::REPLACE,
                root,
                property,
                AtomEnum::WINDOW,
                &[window],
            )
            .unwrap()
            .check()
            .unwrap();
        };
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        x.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(mask))
            .unwrap()
            .check()
            .unwrap();
        activate(&x, 0);
        std::thread::spawn(move || {
            let mut focused = 0;
            while let Ok(event) = x.wait_for_event() {
                match event {
                    Event::ConfigureRequest(event) => {
                        let aux = ConfigureWindowAux::from_configure_request(&event);
                        x.configure_window(event.window, &aux).unwrap();
                    }
                    Event::MapRequest(event) => {
                        focused = event.window;
                        x.map_window(focused).unwrap().check().unwrap();
                        x.set_input_focus(InputFocus::PARENT, focused, 0u32)
                            .unwrap();
                        activate(&x, focused);
                    }
                    Event::UnmapNotify(event) if event.window == focused => activate(&x, 0),
                    _ => {}
                }
                x.flush().unwrap();
            }
        });
    });
}

/// A window with a text field, see `field.py`.
struct Field {
    child: Child,
    texts: flume::Receiver<String>,
}

impl Field {
    fn open(watcher: &dyn WindowWatcher) -> Self {
        let mut child = Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/field.py"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (tx, texts) = flume::unbounded();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).unwrap());
            }
        });
        let field = Self { child, texts };
        let deadline = Instant::now() + Duration::from_secs(15);
        while !field.focused(watcher) {
            assert!(Instant::now() < deadline, "the test window got no focus");
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(300));
        assert!(field.focused(watcher), "the test window lost the focus");
        field
    }

    fn focused(&self, watcher: &dyn WindowWatcher) -> bool {
        let window = watcher.current().unwrap();
        window.is_some_and(|window| window.pid == Some(self.child.id()))
    }

    /// The text once it stops changing.
    fn text(&self) -> String {
        let mut last = String::new();
        while let Ok(text) = self.texts.recv_timeout(Duration::from_millis(500)) {
            last = text;
        }
        last
    }
}

impl Drop for Field {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn simulator(method: TextMethod) -> Box<dyn InputSimulator> {
    let backend = match std::env::var("DECK_TEST_BACKEND").as_deref() {
        Ok("x11") => BackendChoice::X11,
        _ => BackendChoice::Uinput,
    };
    let options = SimulatorOptions {
        backend,
        text: TextOptions {
            method,
            ..TextOptions::default()
        },
        ..SimulatorOptions::default()
    };
    open_simulator(options, own_input()).unwrap()
}

fn type_into_field(method: TextMethod, text: &str) -> String {
    manage_windows();
    let watcher = open_watcher().unwrap();
    let mut input = simulator(method);
    let field = Field::open(watcher.as_ref());
    let started = Instant::now();
    input.type_text(text).unwrap();
    println!("{method:?} typed in {:?}", started.elapsed());
    field.text()
}

const ASCII: &str = "Hello, World! ~`{}[]|\\\"':;<>?/ 0123456789 @#$%^&*()_+-=";
const UNICODE: &str = "Hello Привет ґЇ ñß€ — 你好 😀\n\tsecond line, aAaA";

#[test]
#[ignore = "types into a window, needs a desktop and GTK 4 for Python"]
fn auto_types_any_text() {
    assert_eq!(type_into_field(TextMethod::Auto, UNICODE), UNICODE);
    // More different characters than fit in one keymap.
    let long: String = ('a'..='z').chain('А'..='я').chain('α'..='ω').collect();
    assert_eq!(type_into_field(TextMethod::Auto, &long), long);
}

#[test]
#[ignore = "types into an X11 window, needs GDK_BACKEND=x11 and GTK 4 for Python"]
fn xtest_types_any_text() {
    assert_eq!(type_into_field(TextMethod::X11, UNICODE), UNICODE);
    let long: String = ('a'..='z').chain('А'..='я').chain('α'..='ω').collect();
    assert_eq!(type_into_field(TextMethod::X11, &long), long);
}

#[test]
#[ignore = "types into a window with a US layout, needs a desktop and GTK 4 for Python"]
fn us_keys_type_ascii() {
    assert_eq!(type_into_field(TextMethod::UsKeys, ASCII), ASCII);
}

#[test]
#[ignore = "pastes into a window, needs a desktop and GTK 4 for Python"]
fn clipboard_pastes_and_comes_back() {
    let watcher = open_watcher().unwrap();
    let mut input = simulator(TextMethod::ClipboardPaste);
    let field = Field::open(watcher.as_ref());
    input.type_text("first ").unwrap();
    assert_eq!(field.text(), "first ");
    // Select and cut, so that the clipboard has something to come back.
    input.shortcut("Ctrl+A".parse().unwrap()).unwrap();
    input.shortcut("Ctrl+X".parse().unwrap()).unwrap();
    assert_eq!(field.text(), "");
    input.type_text(UNICODE).unwrap();
    assert_eq!(field.text(), UNICODE);
    input.shortcut("Ctrl+V".parse().unwrap()).unwrap();
    assert_eq!(field.text(), format!("{UNICODE}first "));
}

#[test]
#[ignore = "opens a window, needs a desktop and GTK 4 for Python"]
fn watcher_sees_windows_come_and_go() {
    manage_windows();
    let watcher = open_watcher().unwrap();
    println!("backend {}", watcher.backend());
    let events = watcher.watch().unwrap();
    let field = Field::open(watcher.as_ref());
    let pid = field.child.id();
    let window = loop {
        let window = events.recv_timeout(Duration::from_secs(2)).unwrap();
        println!("{window:?}");
        match window {
            Some(window) if window.pid == Some(pid) => break window,
            _ => {}
        }
    };
    assert_eq!(window.title, "rizzy-deck typing test");
    assert!(window.is_app("org.rizzydeck.Field") || window.is_app("python3"));
    assert!(
        window
            .executable
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .contains("python")
    );
    // Starting it again opens a second window of the same process, with the same title.
    let one = window.key();
    let id = window.id.expect("this desktop tells the windows apart");
    let mut again = Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/field.py"))
        .spawn()
        .unwrap();
    let second = loop {
        let window = events.recv_timeout(Duration::from_secs(15)).unwrap();
        println!("{window:?}");
        match window {
            Some(window) if window.id.as_ref() != Some(&id) => break window,
            _ => {}
        }
    };
    again.wait().unwrap();
    assert_eq!(second.pid, Some(pid));
    assert!(second.key() != one);
    let second = second.id.unwrap();
    // The tiny window manager of these tests keeps no list.
    if std::env::var_os("DECK_TEST_WM").is_none() {
        let listed = watcher.windows().unwrap().into_iter();
        let listed: Vec<_> = listed.filter_map(|window| window.id).collect();
        assert!(listed.contains(&id) && listed.contains(&second));
    }
    drop(field);
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let next = events.recv_deadline(until).unwrap();
        println!("{next:?}");
        if next.is_none_or(|window| window.pid != Some(pid)) {
            break;
        }
    }
}

/// Sends no input. A maximized window covers the screen of `nested.sh` too, as it has no panel.
#[test]
#[ignore = "opens a window that covers the screen, needs nested.sh and GTK 4 for Python"]
fn full_screen_is_told() {
    assert!(
        std::env::var_os("DECK_NESTED").is_some(),
        "only in nested.sh"
    );
    let watcher = open_watcher().unwrap();
    println!("backend {}", watcher.backend());
    let events = watcher.watch().unwrap();
    let mut child = Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/covering.py"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut steps = child.stdin.take().unwrap();
    // Until the stream says so. The size changes some time after the title.
    let becomes = |title: &str, fullscreen: bool| {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let window = events.recv_deadline(until);
            let window = window.unwrap_or_else(|_| panic!("{title} never was {fullscreen}"));
            println!("{title}: {window:?}");
            if window.is_some_and(|it| it.title == title && it.fullscreen == Some(fullscreen)) {
                break;
            }
        }
        // And it stays like that.
        std::thread::sleep(Duration::from_millis(700));
        let now = watcher.current().unwrap().unwrap();
        assert_eq!((&*now.title, now.fullscreen), (title, Some(fullscreen)));
    };
    becomes("small", false);
    for (step, fullscreen) in [
        ("fullscreen", true),
        ("unfullscreen", false),
        ("maximize", false),
        ("unmaximize", false),
        ("borderless", true),
        ("small", false),
    ] {
        std::io::Write::write_all(&mut steps, format!("{step}\n").as_bytes()).unwrap();
        becomes(step, fullscreen);
    }
    drop(steps);
    child.wait().unwrap();
}

#[test]
#[ignore = "moves the pointer of an X11 session"]
fn x11_pointer_and_wheel() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        panic!("this needs a real X11 session");
    }
    let (x, screen) = x11rb::connect(None).unwrap();
    let root = x.setup().roots[screen].root;
    let pointer = || {
        let reply = x.query_pointer(root).unwrap().reply().unwrap();
        ((reply.root_x, reply.root_y), u16::from(reply.mask))
    };
    println!("{:#?}", displays().unwrap());
    let mut input = simulator(TextMethod::Auto);
    let position = Position::Pixels { x: 123.0, y: 45.0 };
    input.move_abs(&DisplaySelector::Primary, position).unwrap();
    assert_eq!(pointer().0, (123, 45));
    input.move_rel(10, -5).unwrap();
    println!("moved by (10, -5) to {:?}", pointer().0);
    assert_eq!(pointer().0, (133, 40));

    input.button_down(MouseButton::Left).unwrap();
    input.key_down(Key::ShiftLeft).unwrap();
    // Whether button 1 and the key are down. Not whether Shift counts as a modifier: Xwayland was
    // seen to leave that to the compositor and to ignore modifiers from XTEST.
    let held = || {
        let keys = x.query_keymap().unwrap().reply().unwrap().keys;
        let code = usize::from(Key::ShiftLeft.to_evdev()) + 8;
        let key = keys[code / 8] & (1 << (code % 8)) != 0;
        (pointer().1 & u16::from(KeyButMask::BUTTON1) != 0, key)
    };
    // The server queues events, so the state follows a moment later.
    let becomes = |expected| {
        let deadline = Instant::now() + Duration::from_secs(1);
        while held() != expected {
            assert!(Instant::now() < deadline, "{:?}", held());
        }
    };
    becomes((true, true));
    input.release_all().unwrap();
    becomes((false, false));

    // A window under the pointer gets the wheel as buttons.
    let window = x.generate_id().unwrap();
    let aux = CreateWindowAux::new()
        .override_redirect(1)
        .event_mask(EventMask::BUTTON_PRESS | EventMask::EXPOSURE);
    x.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        window,
        root,
        0,
        0,
        300,
        300,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &aux,
    )
    .unwrap()
    .check()
    .unwrap();
    x.map_window(window).unwrap().check().unwrap();
    input.move_abs(&DisplaySelector::Primary, position).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    input.scroll(-1.0, 2.0).unwrap();
    let mut buttons = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    while buttons.len() < 3 && Instant::now() < deadline {
        match x.poll_for_event().unwrap() {
            Some(Event::ButtonPress(event)) => buttons.push(event.detail),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!(buttons, [5, 5, 6]);
}
