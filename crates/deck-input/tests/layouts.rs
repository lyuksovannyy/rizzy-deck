//! Keyboard layouts on a real KDE Plasma and on a real X server. They switch the layout and press keys,
//! so they run only inside of `nested.sh`, and press keys only through XTEST:
//!
//! ```text
//! export DECK_TEST_LAYOUTS=us,ru,nl
//! env -u RIZZY_DECK_NO_INPUT_DEVICES tests/nested.sh cargo test -p deck-input --test layouts -- \
//!     --ignored --nocapture --test-threads 1 kde
//! # The same with an X11 window, for the tests that open one:
//! GDK_BACKEND=x11 …
//! # One layout, for which KWin has no service:
//! DECK_TEST_LAYOUTS=us … one_layout
//! # A real X server instead of the one of KWin:
//! … tests/nested.sh sh -c 'Xwayland :77 -noreset & sleep 2; \
//!     env -u WAYLAND_DISPLAY DISPLAY=:77 XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=none \
//!     cargo test -p deck-input --test layouts -- --ignored x11'
//! ```
#![cfg(target_os = "linux")]

use deck_core::keys::{Key, Modifiers};
use deck_input::layouts::{self, linux};
use deck_input::{
    BackendChoice, InputSimulator, LayoutBackend, LayoutEvent, SimulatorOptions, Stroke,
    StrokesEnd, TextMethod, TextOptions, WindowWatcher, open_simulator, open_watcher, own_input,
};
use deck_layout::testing;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
use x11rb::wrapper::ConnectionExt as _;

/// Fails outside of `nested.sh`, where these tests would switch the layout of the user.
fn only_nested() {
    let is_nested = std::env::var_os("DECK_NESTED").is_some_and(|value| value == "1");
    assert!(is_nested, "run this through tests/nested.sh only");
}

fn open() -> Box<dyn LayoutBackend> {
    only_nested();
    layouts::open().unwrap()
}

/// XTEST, whatever happens: a uinput device made here would act on the desktop outside.
fn simulator(method: TextMethod) -> Box<dyn InputSimulator> {
    only_nested();
    let options = SimulatorOptions {
        backend: BackendChoice::X11,
        text: TextOptions {
            method,
            ..TextOptions::default()
        },
        ..SimulatorOptions::default()
    };
    open_simulator(options, own_input()).unwrap()
}

fn ids(layouts: &dyn LayoutBackend) -> Vec<String> {
    let list = layouts.list().unwrap();
    list.iter().map(|it| it.id.to_string()).collect()
}

/// The layouts are us, ru and nl.
fn lists_switches_and_reports(backend: &str) {
    let layouts = open();
    assert_eq!(layouts.name(), backend);
    let started = Instant::now();
    assert_eq!(ids(layouts.as_ref()), ["us", "ru", "nl"]);
    println!("listed in {:?}", started.elapsed());
    assert_eq!(layouts.active().unwrap(), Some(0));
    let mut state = linux::KeyState::open().unwrap();
    assert!(state.resume(&[], false, 1));
    assert!(state.press(Key::Q).character == Some('й'));

    let events = layouts.watch().unwrap();
    for index in [1, 2, 0] {
        let started = Instant::now();
        layouts.activate(index).unwrap();
        println!("switched in {:?}", started.elapsed());
        assert_eq!(layouts.active().unwrap(), Some(index));
        let event = events.receiver().recv_timeout(Duration::from_secs(2));
        assert_eq!(event, Ok(LayoutEvent::Active(index)));
    }
    let error = layouts.activate(7).unwrap_err();
    println!("{error}");
    assert_eq!(layouts.active().unwrap(), Some(0));

    // The thread ends with the stream and takes the sender with it.
    let receiver = events.receiver().clone();
    drop(events);
    let end = receiver.recv_timeout(Duration::from_secs(5));
    assert_eq!(end, Err(flume::RecvTimeoutError::Disconnected));
}

#[test]
#[ignore = "switches the keyboard layout: only through nested.sh"]
fn kde_lists_switches_and_reports() {
    lists_switches_and_reports("kwin");
}

/// Writes the names of the layouts, as `setxkbmap` does, which refuses to load a keymap into Xwayland.
/// Xwayland itself has the keymap of KWin, but not its names.
fn name_layouts(layouts: &str) {
    only_nested();
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
    let (x, screen) = x11rb::connect(None).unwrap();
    let root = x.setup().roots[screen].root;
    let atom = x.intern_atom(false, b"_XKB_RULES_NAMES").unwrap();
    let atom = atom.reply().unwrap().atom;
    let names = format!("evdev\0pc105\0{layouts}\0\0\0");
    x.change_property8(
        PropMode::REPLACE,
        root,
        atom,
        AtomEnum::STRING,
        names.as_bytes(),
    )
    .unwrap()
    .check()
    .unwrap();
}

#[test]
#[ignore = "needs a private X server that nested.sh started"]
fn x11_lists_switches_and_reports() {
    name_layouts("us,ru,nl");
    lists_switches_and_reports("x11");
}

#[test]
#[ignore = "needs a private X server that nested.sh started"]
fn x11_reports_other_layouts() {
    let layouts = open();
    let events = layouts.watch().unwrap();
    let rename = |list: &str| {
        name_layouts(list);
        let event = events.receiver().recv_timeout(Duration::from_secs(2));
        assert_eq!(event, Ok(LayoutEvent::ListChanged));
    };
    rename("de,ua,us");
    assert_eq!(ids(layouts.as_ref()), ["de", "ua", "us"]);
    // Two names for the three layouts that are loaded.
    rename("de,ua");
    println!("{}", layouts.list().unwrap_err());
    rename("us,ru,nl");
    assert_eq!(ids(layouts.as_ref()), ["us", "ru", "nl"]);
    assert_eq!(layouts::held_modifiers().unwrap(), Some(Modifiers::NONE));
    assert_eq!(linux::caps_lock().unwrap(), Some(false));
}

#[test]
#[ignore = "needs KDE Plasma with one layout: only through nested.sh"]
fn one_layout_needs_no_service() {
    let layouts = open();
    assert_eq!(ids(layouts.as_ref()), ["us"]);
    assert_eq!(layouts.active().unwrap(), Some(0));
    layouts.activate(0).unwrap();
    assert!(layouts.activate(1).is_err());
    drop(layouts.watch().unwrap());
}

#[test]
#[ignore = "presses keys: only through nested.sh"]
fn kde_tells_a_modifier_that_stays_down() {
    let mut input = simulator(TextMethod::Auto);
    let held = || layouts::held_modifiers().unwrap().expect("KWin tells it");
    assert_eq!(held(), Modifiers::NONE);
    for (key, modifier) in [
        (Key::ControlLeft, Modifiers::CTRL),
        (Key::ShiftRight, Modifiers::SHIFT),
        (Key::AltLeft, Modifiers::ALT),
        (Key::MetaLeft, Modifiers::META),
    ] {
        input.key_down(key).unwrap();
        assert_eq!(held(), modifier);
        // The main key of a shortcut goes up first.
        input.key_tap(Key::F9).unwrap();
        assert_eq!(held(), modifier, "after the main key was released");
        input.key_up(key).unwrap();
        assert_eq!(held(), Modifiers::NONE);
    }
    input.key_down(Key::ControlLeft).unwrap();
    input.key_down(Key::AltLeft).unwrap();
    assert_eq!(held(), Modifiers::CTRL.union(Modifiers::ALT));
    input.release_all().unwrap();
    assert_eq!(held(), Modifiers::NONE);

    assert_eq!(linux::caps_lock().unwrap(), Some(false));
    input.key_tap(Key::CapsLock).unwrap();
    assert_eq!(linux::caps_lock().unwrap(), Some(true));
    assert_eq!(held(), Modifiers::NONE);
    input.key_tap(Key::CapsLock).unwrap();
    assert_eq!(linux::caps_lock().unwrap(), Some(false));
}

/// A window to type into.
trait Editor {
    fn pid(&self) -> u32;
    /// The text once it stops changing.
    fn text(&mut self, input: &mut dyn InputSimulator) -> String;

    fn wait_for_focus(&self, watcher: &dyn WindowWatcher) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let has_focus = || {
            let window = watcher.current().unwrap();
            window.is_some_and(|window| window.pid == Some(self.pid()))
        };
        while !has_focus() {
            assert!(Instant::now() < deadline, "the window got no focus");
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(has_focus(), "the window lost the focus");
    }
}

/// See `field.py`. `GDK_BACKEND=x11` makes it a window of Xwayland.
struct Field {
    child: Child,
    texts: flume::Receiver<String>,
}

impl Field {
    fn open() -> Self {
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
        Self { child, texts }
    }
}

impl Editor for Field {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn text(&mut self, _: &mut dyn InputSimulator) -> String {
        let mut last = String::new();
        while let Ok(text) = self.texts.recv_timeout(Duration::from_millis(700)) {
            last = text;
        }
        last
    }
}

/// Kate with a file of its own. Its text is what it saves.
struct Kate {
    child: Child,
    folder: tempfile::TempDir,
}

impl Kate {
    fn open() -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("text.txt"), "").unwrap();
        let mut command = Command::new("kate");
        for name in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            command.env(name, folder.path());
        }
        let child = command
            .args(["--new", "--startanon", "--block"])
            .arg(folder.path().join("text.txt"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self { child, folder }
    }
}

impl Editor for Kate {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn text(&mut self, input: &mut dyn InputSimulator) -> String {
        std::thread::sleep(Duration::from_millis(500));
        input.shortcut("Ctrl+S".parse().unwrap()).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let text = std::fs::read_to_string(self.folder.path().join("text.txt")).unwrap();
        // Kate ends a file with a line break.
        text.trim_end_matches('\n').to_owned()
    }
}

fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for Field {
    fn drop(&mut self) {
        kill(&mut self.child);
    }
}

impl Drop for Kate {
    fn drop(&mut self) {
        kill(&mut self.child);
    }
}

fn strokes(keys: &[Key]) -> Vec<Stroke> {
    let stroke = |key| Stroke {
        key,
        shift: false,
        alt_gr: false,
    };
    keys.iter().copied().map(stroke).collect()
}

/// How long the desktop gets to handle what was pressed. XTEST and uinput return before that, so a switch
/// right after the last key can overtake keys: "ghbdtn" was seen to end in Russian.
const SETTLE: Duration = Duration::from_millis(150);

/// Types the same keys again and again, each time in another layout and without any pause after the
/// switch, and deletes some with Backspace in between, as a fix does.
fn keys_follow_the_switch(mut editor: impl Editor) {
    let layouts = open();
    let mut input = simulator(TextMethod::Auto);
    let watcher = open_watcher().unwrap();
    editor.wait_for_focus(watcher.as_ref());
    // `ghbdtn` is `привет`.
    let word = [Key::G, Key::H, Key::B, Key::D, Key::T, Key::N];
    let mut expected = String::new();
    for round in 0..60 {
        let index = [1, 0, 2, 1, 2, 0][round % 6];
        layouts.activate(index).unwrap();
        // The first letters are typed, deleted and typed anew in the same breath.
        let keys = [
            &word[..],
            &[Key::Backspace, Key::Backspace],
            &word[4..],
            &[Key::Space],
        ];
        let done = input.strokes(&strokes(&keys.concat()), &mut || true);
        assert!(matches!(done.end, StrokesEnd::Done));
        std::thread::sleep(SETTLE);
        expected += ["ghbdtn ", "привет ", "ghbdtn "][index];
    }
    // Kate leaves out spaces at the end of a line.
    assert_eq!(editor.text(input.as_mut()).trim_end(), expected.trim_end());
}

#[test]
#[ignore = "switches the keyboard layout and types: only through nested.sh"]
fn kde_keys_after_a_switch_arrive_in_the_new_layout() {
    keys_follow_the_switch(Field::open());
}

#[test]
#[ignore = "switches the keyboard layout and types, needs Kate: only through nested.sh"]
fn kde_keys_after_a_switch_arrive_in_kate() {
    keys_follow_the_switch(Kate::open());
}

/// Pastes, waits until the text was read, and switches at once.
fn switch_after_paste(mut editor: impl Editor) {
    let layouts = open();
    let mut input = simulator(TextMethod::ClipboardPaste);
    let watcher = open_watcher().unwrap();
    editor.wait_for_focus(watcher.as_ref());
    let mut expected = String::new();
    for round in 0..12 {
        let (index, text) =
            [(1, "привет мир; "), (0, "hello wereld! "), (2, "één [a] ")][round % 3];
        input.type_text(text).unwrap();
        layouts.activate(index).unwrap();
        expected += text;
    }
    assert_eq!(editor.text(input.as_mut()).trim_end(), expected.trim_end());
}

#[test]
#[ignore = "switches the keyboard layout and pastes: only through nested.sh"]
fn kde_a_switch_after_a_paste_leaves_the_text_alone() {
    switch_after_paste(Field::open());
}

#[test]
#[ignore = "switches the keyboard layout and pastes, needs Kate: only through nested.sh"]
fn kde_a_switch_after_a_paste_leaves_the_text_alone_in_kate() {
    switch_after_paste(Kate::open());
}

/// KWin shows a keymap of its own while it types characters that no layout has.
#[test]
#[ignore = "types into a window: only through nested.sh"]
fn kde_typing_any_text_does_not_disturb_the_tables() {
    let layouts = open();
    let before = layouts.list().unwrap();
    assert_eq!(before[0].kind, testing::us().kind);
    let mut input = simulator(TextMethod::KwinFakeInput);
    let mut field = Field::open();
    let watcher = open_watcher().unwrap();
    field.wait_for_focus(watcher.as_ref());
    let typing = std::thread::spawn(move || {
        input.type_text("你好 ґ αβγ 😀 你好 ґ αβγ 😀").unwrap();
        input
    });
    while !typing.is_finished() {
        assert_eq!(layouts.list().unwrap(), before);
    }
    let mut input = typing.join().unwrap();
    assert_eq!(layouts.list().unwrap(), before);
    assert_eq!(field.text(input.as_mut()), "你好 ґ αβγ 😀 你好 ґ αβγ 😀");
}
