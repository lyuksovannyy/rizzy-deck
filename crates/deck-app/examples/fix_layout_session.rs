//! Fixes texts in real editors on a real KDE Plasma, with the palette's real window. Everything else of
//! the application is made up, so no device is opened. It switches the keyboard layout, presses keys and
//! uses the clipboard, so it runs only inside of `nested.sh`, and presses keys only through XTEST:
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
        BackendChoice, FocusedWindow, SimulatorOptions, Stroke, StrokesEnd, open_simulator,
        open_watcher, own_input,
    };
    use rizzy_deck::assets::Assets;
    use rizzy_deck::services::headless::Headless;
    use rizzy_deck::services::{Backends, FIX, Services};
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
            // Never uinput: such a device would act on the desktop outside.
            input: Some(Arc::new(|| {
                let options = SimulatorOptions {
                    backend: BackendChoice::X11,
                    ..SimulatorOptions::default()
                };
                Ok(open_simulator(options, own_input()).unwrap())
            })),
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

    struct Try {
        services: Services,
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
            println!("== all of it works");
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
            let command = Invocation::new(FIX);
            self.services.commands.invoke(&command).unwrap();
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
