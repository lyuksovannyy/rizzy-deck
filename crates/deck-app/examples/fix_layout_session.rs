//! Fixes texts in real editors on a real KDE Plasma, with the palette's real window. Everything else of
//! the application is made up, so no device is opened. It switches the keyboard layout, presses keys and
//! uses the clipboard, so it runs only inside of `nested.sh`, and presses keys only through XTEST.
//!
//! No keyboard is read: the reader of typed text gets a pretended one, on which each key is pressed that
//! goes to the editor.
//!
//!
//! ```sh
//! cargo build -p rizzy-deck --example fix_layout_session
//! DECK_TEST_LAYOUTS=us,ru env -u RIZZY_DECK_NO_INPUT_DEVICES crates/deck-input/tests/nested.sh \
//!     "$CARGO_TARGET_DIR/debug/examples/fix_layout_session" kate
//! ```
//!
//! The editors are `kate`, `firefox` and `field`, which is a window of GTK, or with `GDK_BACKEND=x11` one
//! of Xwayland.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("this is for Linux");
}

#[cfg(target_os = "linux")]
fn main() {
    session::main();
}

#[cfg(target_os = "linux")]
mod session {
    use deck_clipboard::content::Content;
    use deck_core::command::Invocation;
    use deck_core::keys::Key;
    use deck_input::layouts::LayoutBackend;
    use deck_input::{
        BackendChoice, FocusedWindow, InputSimulator, SimulatorOptions, Stroke, StrokesEnd,
        open_simulator, open_watcher, own_input,
    };
    use deck_typing::{FakeSource, Status};
    use rizzy_deck::assets::Assets;
    use rizzy_deck::services::headless::Headless;
    use rizzy_deck::services::{Backends, FIX, LayoutSettings, Request, Services};
    use std::io::{BufRead as _, BufReader};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// How long the desktop gets to handle keys before something else happens.
    const SETTLE: Duration = Duration::from_millis(250);

    /// Shows what the application says, notices included.
    struct Log;

    impl log::Log for Log {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            if record.target().starts_with("rizzy_deck::services") {
                println!("   {}", record.args());
            }
        }

        fn flush(&self) {}
    }

    /// Never uinput: such a device would act on the desktop outside.
    fn simulator() -> Box<dyn InputSimulator> {
        let options = SimulatorOptions {
            backend: BackendChoice::X11,
            ..SimulatorOptions::default()
        };
        open_simulator(options, own_input()).unwrap()
    }

    pub fn main() {
        let is = |name: &str, wanted: &str| std::env::var(name).is_ok_and(|value| value == wanted);
        assert!(
            is("DECK_NESTED", "1") && is("WAYLAND_DISPLAY", "wayland-deck"),
            "run this through crates/deck-input/tests/nested.sh only"
        );
        log::set_logger(&Log).unwrap();
        log::set_max_level(log::LevelFilter::Debug);
        let editor = std::env::args().nth(1).expect("the name of an editor");
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::prepare(&folder.path().join("deck")).unwrap();
        let backends = Backends {
            input: Some(Arc::new(|| Ok(simulator()))),
            windows: Some(Arc::new(|| Ok(open_watcher().unwrap()))),
            clipboard_history: Some(Arc::new(|| {
                Ok(Arc::from(deck_clipboard::backend::open().unwrap()))
            })),
            layouts: Some(Arc::new(|| {
                Ok(Arc::from(deck_input::layouts::open().unwrap()))
            })),
            held_modifiers: Some(Arc::new(deck_input::layouts::held_modifiers)),
            ..app.backends()
        };
        let mut app = app;
        app.run(backends).unwrap();
        let (services, requests) = (app.services.clone(), app.requests.clone());
        let keyboard = app.keyboard.clone();
        let windows = Arc::new(AtomicUsize::new(0));
        let count = windows.clone();
        gpui_kit::application()
            .with_assets(Assets)
            .with_quit_mode(gpui_kit::QuitMode::Explicit)
            .run(move |cx| {
                rizzy_deck::app::install(services.clone(), requests, cx);
                cx.spawn(async move |cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        count.store(cx.update(|cx| cx.windows().len()), Ordering::Relaxed);
                    }
                })
                .detach();
                std::thread::spawn(move || {
                    let tried = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let window = Editor::open(&editor, folder.path());
                        let layouts = deck_input::layouts::open().unwrap();
                        Try {
                            services,
                            keyboard,
                            user: Mutex::new(simulator()),
                            layouts,
                            window,
                            windows,
                        }
                        .all();
                    }));
                    drop(folder);
                    // Quitting is not what this is about.
                    std::process::exit(i32::from(tried.is_err()));
                });
            });
    }

    /// Somebody else's window with a text in it.
    struct Editor {
        child: Child,
        /// The text that a window of GTK prints with every change.
        printed: Option<Arc<Mutex<String>>>,
        file: Option<std::path::PathBuf>,
    }

    impl Editor {
        fn open(name: &str, folder: &Path) -> Self {
            let home = folder.join("editor");
            std::fs::create_dir_all(&home).unwrap();
            let (mut command, mut file) = match name {
                "kate" => {
                    let file = home.join("text.txt");
                    std::fs::write(&file, "").unwrap();
                    // Saving would put a line break into the text that is tried here.
                    let settings = "[KTextEditor Document]\nNewline at End of File=false\n";
                    std::fs::write(home.join("katerc"), settings).unwrap();
                    let mut command = Command::new("kate");
                    command.args(["--new", "--startanon", "--block"]).arg(&file);
                    (command, Some(file))
                }
                "firefox" => {
                    let page = home.join("page.html");
                    // What it says is in the title, where it can be read.
                    let html = "<meta charset=utf-8><title>[]</title><textarea autofocus rows=9 \
                                oninput=\"document.title='['+value+']'\"></textarea>";
                    std::fs::write(&page, html).unwrap();
                    let mut command = Command::new("firefox");
                    command
                        .args(["--no-remote", "--new-instance", "--profile"])
                        .arg(&home)
                        .arg(&page);
                    (command, None)
                }
                "field" => {
                    let script = "/../deck-input/tests/field.py";
                    let mut command = Command::new("python3");
                    command.arg(format!("{}{script}", env!("CARGO_MANIFEST_DIR")));
                    (command, None)
                }
                other => panic!("there is no editor {other}"),
            };
            for name in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
                command.env(name, &home);
            }
            let mut child = command
                .env("MOZ_ENABLE_WAYLAND", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let printed: Arc<Mutex<String>> = Arc::default();
            let shared = printed.clone();
            std::thread::spawn(move || {
                for line in output.lines().map_while(Result::ok) {
                    if let Ok(text) = serde_json::from_str(&line) {
                        *shared.lock().unwrap() = text;
                    }
                }
            });
            Self {
                child,
                printed: (name == "field").then_some(printed),
                file: file.take(),
            }
        }
    }

    impl Drop for Editor {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// One more window, which takes the keyboard while it is there.
    struct Other(Child);

    impl Other {
        fn open() -> Self {
            // With an id of its own, or GTK would open the window in the first process.
            let script = "import gi\n\
                gi.require_version('Gtk', '4.0')\n\
                from gi.repository import Gtk\n\
                app = Gtk.Application(application_id='org.rizzydeck.Other')\n\
                open = lambda app: Gtk.ApplicationWindow(application=app).present()\n\
                app.connect('activate', open)\n\
                app.run()\n";
            let mut command = Command::new("python3");
            command.args(["-c", script]).stdin(Stdio::null());
            command.stdout(Stdio::null()).stderr(Stdio::null());
            Self(command.spawn().unwrap())
        }
    }

    impl Drop for Other {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Try {
        services: Services,
        /// What the reader of typed text reads.
        keyboard: FakeSource,
        /// Presses what the user presses, of which the services know nothing.
        user: Mutex<Box<dyn InputSimulator>>,
        layouts: Box<dyn LayoutBackend>,
        window: Editor,
        windows: Arc<AtomicUsize>,
    }

    impl Try {
        fn all(&self) {
            self.until("the editor has the keyboard", || {
                self.focused().is_some_and(|it| {
                    it.pid == Some(self.window.child.id())
                        && (self.window.printed.is_some()
                            || self.window.file.is_some()
                            || it.title.starts_with("[]"))
                })
            });
            std::thread::sleep(Duration::from_secs(1));
            // Another connection, so that it is somebody else's.
            let clipboard = deck_clipboard::backend::open().unwrap();
            clipboard.set(&Content::text("mine"), false).unwrap();
            let is_mine = || {
                let now = clipboard.current().unwrap().content.plain_text();
                now.as_deref() == Some("mine")
            };
            use Key::{B, D, Digit2, E, G, H, L, N, O, R, Space, T, V, W};

            println!("== a selection is fixed, and the layout is switched");
            self.press(&[G, H, B, D, T, N, Space, V, B, H]);
            self.is_there("ghbdtn vbh");
            self.fix("Ctrl+A");
            self.is_there("привет мир");
            self.until("the layout", || self.layouts.active().unwrap() == Some(1));
            self.until("the clipboard is back", is_mine);

            println!("== what is typed next comes out right");
            self.keys("End");
            self.press(&[Space, V, B, H]);
            self.is_there("привет мир мир");

            println!("== the other way, with the Russian layout active");
            self.empty(1);
            self.press(&[H, E, L, L, O, Space, W, O, R, L, D]);
            self.is_there("руддщ цщкдв");
            self.fix("Ctrl+A");
            self.is_there("hello world");
            self.until("the layout", || self.layouts.active().unwrap() == Some(0));
            self.until("the clipboard is back", is_mine);

            println!("== nothing is selected");
            self.fix("End");
            std::thread::sleep(Duration::from_secs(1));
            self.is_there("hello world");
            assert_eq!(self.layouts.active().unwrap(), Some(0));
            assert!(is_mine());

            println!("== the palette asks, and the selection is still there after it");
            self.empty(0);
            self.press(&[G, H, B, D, T, N, Digit2]);
            self.is_there("ghbdtn2");
            // The second one looks right as it is, so that comes first.
            for (text, keys) in [("привет2", None), ("ghbdtn2", Some("Down"))] {
                self.fix("Ctrl+A");
                self.until("the palette opens", || self.open_windows() == 1);
                std::thread::sleep(Duration::from_secs(1));
                assert!(is_mine());
                if let Some(keys) = keys {
                    self.keys(keys);
                }
                self.keys("Enter");
                self.until("the palette closes", || self.open_windows() == 0);
                self.is_there(text);
                self.until("the clipboard is back", is_mine);
            }

            let engine = self.services.clipboard.engine().unwrap();
            let kept = engine.snapshot().len();
            assert_eq!(kept, 0, "the history has only what others copied");
            self.typed();
            self.until("the clipboard is back", is_mine);
            println!("== all of it works");
        }

        /// What was just typed.
        fn typed(&self) {
            use Key::{A, B, D, Enter, F, G, H, I, K, L, N, O, R, Space, T, U, V, X, Y};
            const GREETING: [Key; 10] = [G, H, B, D, T, N, Space, V, B, H];
            println!("== what was just typed is fixed without a selection");
            self.empty(0);
            let typing = &self.services.typing;
            (self.services.settings)
                .update::<LayoutSettings>(|it| it.fix_typed = true)
                .unwrap();
            self.is_read();
            self.type_as_user(&GREETING);
            self.command();
            self.until("the layout", || self.layouts.active().unwrap() == Some(1));
            self.is_there("привет мир");

            println!("== what is typed next comes out right, and is typed text again");
            self.is_read();
            self.type_as_user(&[Space, V, B, H]);
            self.is_there("привет мир мир");

            println!("== pressing again takes it back");
            self.empty(0);
            self.is_read();
            self.type_as_user(&GREETING);
            for layout in [1, 0, 1, 0] {
                self.command();
                self.until("the layout", || {
                    self.layouts.active().unwrap() == Some(layout)
                });
                std::thread::sleep(Duration::from_secs(1));
            }
            self.is_there("ghbdtn vbh");

            println!("== from the palette, which is above the editor");
            self.empty(0);
            self.is_read();
            self.type_as_user(&GREETING);
            self.services.request(Request::ShowPalette);
            self.until("the palette opens", || self.open_windows() == 1);
            std::thread::sleep(Duration::from_secs(1));
            assert!(!self.keyboard.is_read());
            let name = [
                F,
                I,
                X,
                Space,
                K,
                Key::E,
                Y,
                B,
                O,
                A,
                R,
                D,
                Space,
                L,
                A,
                Y,
                O,
                U,
                T,
            ];
            self.type_as_user(&name);
            std::thread::sleep(SETTLE);
            // The palette closes on this, so the keyboard that is read never has it.
            self.press_as_user(Enter);
            self.until("the palette closes", || self.open_windows() == 0);
            // First this: looking at the text presses keys in Kate, which would end a fix that still waits.
            self.until("the layout", || self.layouts.active().unwrap() == Some(1));
            self.is_there("привет мир");

            println!("== another window in front ends the reading, and the text is forgotten");
            self.empty(0);
            self.is_read();
            self.type_as_user(&GREETING);
            {
                let _other = Other::open();
                self.until("the other window", || {
                    typing.settle();
                    self.focused()
                        .is_none_or(|it| it.pid != Some(self.window.child.id()))
                });
            }
            self.until("the editor again", || {
                self.focused()
                    .is_some_and(|it| it.pid == Some(self.window.child.id()))
            });
            self.is_read();
            self.command();
            std::thread::sleep(Duration::from_secs(2));
            self.is_there("ghbdtn vbh");
        }

        /// Waits until what is typed is read. The clock of the reader only moves by hand.
        fn is_read(&self) {
            let typing = &self.services.typing;
            self.until("the reader reads", || {
                typing.settle();
                self.keyboard.advance(Duration::from_millis(100));
                typing.settle();
                typing.status() == Status::Reading && self.keyboard.is_read()
            });
            // For so long a key may be an echo of ours.
            std::thread::sleep(Duration::from_millis(150));
        }

        /// Presses a key without the deck knowing of it.
        fn press_as_user(&self, key: Key) {
            let stroke = Stroke {
                key,
                shift: false,
                alt_gr: false,
            };
            let pressed = self.user.lock().unwrap().strokes(&[stroke], &mut || true);
            assert!(matches!(pressed.end, StrokesEnd::Done));
        }

        /// Types in the editor and on the keyboard that is read.
        fn type_as_user(&self, keys: &[Key]) {
            for key in keys {
                self.press_as_user(*key);
                self.keyboard.tap(*key);
                self.services.typing.settle();
                self.keyboard.advance(Duration::from_millis(100));
                self.services.typing.settle();
                std::thread::sleep(Duration::from_millis(15));
            }
            std::thread::sleep(SETTLE);
        }

        fn command(&self) {
            let command = Invocation::new(FIX);
            self.services.commands.invoke(&command).unwrap();
        }

        fn open_windows(&self) -> usize {
            self.windows.load(Ordering::Relaxed)
        }

        fn focused(&self) -> Option<FocusedWindow> {
            self.services.input.focused_window().unwrap()
        }

        fn until(&self, what: &str, done: impl Fn() -> bool) {
            let until = Instant::now() + Duration::from_secs(40);
            while !done() {
                assert!(Instant::now() < until, "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Selects with these keys, and runs the command.
        fn fix(&self, keys: &str) {
            self.keys(keys);
            self.command();
        }

        fn keys(&self, keys: &str) {
            let keys = keys.parse().unwrap();
            let pressed = self.services.input.simulate(move |it| it.shortcut(keys));
            pressed.unwrap();
            std::thread::sleep(SETTLE);
        }

        fn press(&self, keys: &[Key]) {
            let stroke = |key: &Key| Stroke {
                key: *key,
                shift: false,
                alt_gr: false,
            };
            let strokes: Vec<Stroke> = keys.iter().map(stroke).collect();
            let done = (self.services.input)
                .simulate(move |it| Ok(it.strokes(&strokes, &mut || true)))
                .unwrap();
            assert!(matches!(done.end, StrokesEnd::Done));
            std::thread::sleep(SETTLE);
        }

        fn empty(&self, layout: usize) {
            self.keys("Ctrl+A");
            self.keys("Backspace");
            self.layouts.activate(layout).unwrap();
        }

        fn text(&self) -> String {
            if let Some(printed) = &self.window.printed {
                return printed.lock().unwrap().clone();
            }
            if let Some(file) = &self.window.file {
                self.keys("Ctrl+S");
                return std::fs::read_to_string(file).unwrap();
            }
            let title = self.focused().map(|it| it.title).unwrap_or_default();
            let text = title.strip_prefix('[').and_then(|it| it.split(']').next());
            text.unwrap_or_default().to_owned()
        }

        fn is_there(&self, text: &str) {
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                let now = self.text();
                if now == text {
                    return;
                }
                assert!(Instant::now() < until, "{now:?} and not {text:?}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}
