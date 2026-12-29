//! The surface that is always there, with real rings in it, on a real KWin that nobody sees: who has the keyboard and
//! whose a point of the screen is, how long a ring takes to appear, and how evenly it is drawn. The same with a window
//! for each ring, to compare.
//!
//! ```sh
//! cargo build -p rizzy-deck --example overlay_session
//! export DECK_TEST_KWIN="--width 2560 --height 1440"
//! crates/deck-input/tests/nested.sh "$CARGO_TARGET_DIR/debug/examples/overlay_session" surface the-folder
//! crates/deck-input/tests/nested.sh "$CARGO_TARGET_DIR/debug/examples/overlay_session" window the-folder
//! ```
//!
//! With `--output-count 2` in `DECK_TEST_KWIN` it also takes the second screen away and brings it back, for which it
//! needs `kscreen-doctor`.
//!
//! No input device is made and nothing is clicked: the mouse of the ring is pretended, and KWin is asked whose window
//! is under a point. It never runs on a desktop that somebody uses.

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
    use deck_capture::{Capture, StillRequest};
    use deck_core::command::{Command, Invocation};
    use deck_core::flume;
    use deck_radial::capture::PointerEvent;
    use deck_radial::{Activation, Located, MenuId, RadialItem, RadialMenu, Rect, Screen};
    use gpui_kit::*;
    use rizzy_deck::assets::Assets;
    use rizzy_deck::pages::radial::overlay::OverlayView;
    use rizzy_deck::services::headless::Headless;
    use rizzy_deck::services::{ExperimentalSettings, Request};
    use rizzy_deck::shell::overlay::host::HostView;
    use std::io::BufRead as _;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const OPENINGS: usize = 30;

    pub fn main() {
        let is = |name: &str, wanted: &str| std::env::var(name).is_ok_and(|value| value == wanted);
        assert!(
            is("DECK_NESTED", "1") && is("WAYLAND_DISPLAY", "wayland-deck"),
            "run this through crates/deck-input/tests/nested.sh only"
        );
        match std::env::args().nth(1).as_deref() {
            Some("--below") => below(),
            Some(way @ ("surface" | "window")) => {
                let folder = std::env::args().nth(2).expect("a folder for the picture");
                session(way == "surface", PathBuf::from(folder));
            }
            _ => panic!("\"surface\" or \"window\", and a folder"),
        }
    }

    /// Another program in full screen, which says when it gets and loses the keyboard.
    struct Below;

    impl Render for Below {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().bg(hsla(0.6, 0.3, 0.35, 1.0))
        }
    }

    fn below() {
        gpui_kit::application().run(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Fullscreen(Bounds::new(
                    Point::default(),
                    size(px(800.0), px(600.0)),
                ))),
                app_id: Some("below".into()),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                window.set_window_title("below");
                cx.new(|cx| {
                    cx.observe_window_activation(window, |_, window, _| {
                        println!("{}", window.is_window_active());
                    })
                    .detach();
                    Below
                })
            })
            .detach();
        });
    }

    struct Program {
        child: Child,
        /// How often it lost the keyboard.
        lost: Arc<AtomicUsize>,
    }

    impl Program {
        fn start() -> Self {
            let own = std::env::current_exe().unwrap();
            let mut command = std::process::Command::new(own);
            command.arg("--below").stdout(Stdio::piped());
            let mut child = command.spawn().unwrap();
            let out = child.stdout.take().unwrap();
            let lost = Arc::new(AtomicUsize::new(0));
            let counter = lost.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(out).lines() {
                    if line.is_ok_and(|line| line == "false") {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                }
            });
            Self { child, lost }
        }
    }

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// What the application logs about its overlay.
    static DRAWN: Mutex<Vec<(f64, f64)>> = Mutex::new(Vec::new());

    struct Log;

    impl log::Log for Log {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            let text = record.args().to_string();
            if text.starts_with("the overlay was drawn") {
                let mut numbers = text.split(' ').filter_map(|word| word.parse::<f64>().ok());
                if let (Some(first), Some(second)) = (numbers.next(), numbers.next()) {
                    DRAWN.lock().unwrap().push((first, second));
                }
            } else if record.level() <= log::Level::Warn {
                println!("log: {text}");
            }
        }

        fn flush(&self) {}
    }

    struct Say(flume::Sender<String>);

    #[zbus::interface(name = "org.rizzydeck.Session")]
    impl Say {
        fn say(&self, text: String) {
            let _ = self.0.send(text);
        }
    }

    /// Asks KWin with scripts.
    struct Kwin(zbus::blocking::Connection, flume::Receiver<String>, PathBuf);

    impl Kwin {
        fn new(folder: &Path) -> Self {
            let (sender, answers) = flume::unbounded();
            let bus = zbus::blocking::connection::Builder::session()
                .and_then(|it| it.name("org.rizzydeck.Session"))
                .and_then(|it| it.serve_at("/session", Say(sender)))
                .and_then(|it| it.build())
                .unwrap();
            Self(bus, answers, folder.join("ask.js"))
        }

        fn ask(&self, expression: &str) -> String {
            static NUMBER: AtomicUsize = AtomicUsize::new(0);
            let name = format!("session{}", NUMBER.fetch_add(1, Ordering::Relaxed));
            let text = format!(
                "function name(w) {{ return w ? String(w.resourceClass || w.resourceName || '?') : 'nobody'; }}\n\
                 let answer; try {{ answer = {expression}; }} catch (e) {{ answer = 'error: ' + e; }}\n\
                 callDBus('org.rizzydeck.Session', '/session', 'org.rizzydeck.Session', 'Say', String(answer));"
            );
            std::fs::write(&self.2, text).unwrap();
            let kwin = Some("org.kde.KWin");
            let scripting = Some("org.kde.kwin.Scripting");
            let file = (self.2.to_string_lossy(), name.as_str());
            let reply = self
                .0
                .call_method(kwin, "/Scripting", scripting, "loadScript", &file)
                .unwrap();
            let id: i32 = reply.body().deserialize().unwrap();
            let path = format!("/Scripting/Script{id}");
            self.0
                .call_method(kwin, path, Some("org.kde.kwin.Script"), "run", &())
                .unwrap();
            let answer = self.1.recv_timeout(Duration::from_secs(3)).unwrap();
            self.0
                .call_method(kwin, "/Scripting", scripting, "unloadScript", &(name,))
                .unwrap();
            answer
        }

        fn active(&self) -> String {
            self.ask("name(workspace.activeWindow)")
        }

        /// Whose window the pointer would be over.
        fn at(&self, x: f64, y: f64) -> String {
            self.ask(&format!(
                "name(workspace.windowAt({{ x: {x}, y: {y} }}, 1)[0])"
            ))
        }

        fn screen(&self) -> Screen {
            let of = |what: &str| self.ask(&format!("workspace.activeScreen.{what}"));
            let number = |what: &str| -> f64 { of(&format!("geometry.{what}")).parse().unwrap() };
            Screen {
                name: of("name"),
                bounds: Rect::new(number("x"), number("y"), number("width"), number("height")),
            }
        }
    }

    fn add_menu(app: &Headless) -> MenuId {
        let handler = Arc::new(|_: &Invocation| Ok(()));
        (app.services.commands).register(Command::new("test.one", "One"), handler);
        let mut menu = RadialMenu::new("Main");
        menu.activation = Activation::Tap;
        let page = menu.initial_page.clone();
        let store = app.services.radial.store().unwrap();
        let add = store.edit(|library| {
            let id = library.add_menu(menu)?;
            for slot in 0..6 {
                let item = RadialItem::new(format!("Item {slot}"), Invocation::new("test.one"));
                library.add_item(&page, Some(slot), item)?;
            }
            Ok(id)
        });
        add.unwrap()
    }

    fn session(has_surface: bool, out: PathBuf) {
        log::set_logger(&Log).unwrap();
        log::set_max_level(log::LevelFilter::Debug);
        std::fs::create_dir_all(&out).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(&folder.path().join("deck")).unwrap();
        let choose = |settings: &mut ExperimentalSettings| settings.overlay_surface = has_surface;
        app.services.settings.update(choose).unwrap();
        let menu = add_menu(&app);
        let kwin = Kwin::new(folder.path());
        let (services, requests) = (app.services.clone(), app.requests.clone());
        let app = Arc::new(app);
        let kept = app.clone();
        gpui_kit::application()
            .with_assets(Assets)
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                rizzy_deck::app::install(services, requests, cx);
                rizzy_deck::shell::show_overlay(cx);
                cx.spawn(async move |cx| {
                    run(&app, &menu, &kwin, has_surface, &out, cx).await;
                    drop(app);
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        drop(kept);
        println!("the end");
    }

    async fn pause(ms: u64, cx: &AsyncApp) {
        let time = Duration::from_millis(ms);
        cx.background_executor().timer(time).await;
    }

    fn show(what: &str, mut times: Vec<f64>) {
        times.sort_by(f64::total_cmp);
        let at = |share: usize| times.get((times.len() * share / 100).min(times.len() - 1));
        match (times.first(), at(50), at(95), times.last()) {
            (Some(least), Some(middle), Some(high), Some(most)) => println!(
                "{what}: median {middle:.1} ms, least {least:.1}, 95% {high:.1}, most {most:.1} ({} times)",
                times.len()
            ),
            _ => println!("{what}: never"),
        }
    }

    /// The window that the ring is in.
    fn ring(cx: &mut AsyncApp) -> Option<AnyWindowHandle> {
        cx.update(|cx| {
            cx.windows().into_iter().find(|window| {
                let host = window.downcast::<HostView>();
                window.downcast::<OverlayView>().is_some()
                    || host.is_some_and(|host| host.read(cx).is_ok_and(|host| !host.is_empty()))
            })
        })
    }

    async fn until(what: &str, cx: &mut AsyncApp, done: impl Fn(&mut AsyncApp) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done(cx) {
            assert!(Instant::now() < end, "{what} did not happen");
            pause(1, cx).await;
        }
    }

    async fn run(
        app: &Arc<Headless>,
        menu: &MenuId,
        kwin: &Kwin,
        has_surface: bool,
        out: &Path,
        cx: &mut AsyncApp,
    ) {
        let below = Program::start();
        pause(1500, cx).await;
        let screen = kwin.screen();
        println!("{screen:?}");
        let middle = screen.bounds.center();
        app.radial.put_pointer(Some(Located {
            pointer: middle,
            screen: Some(screen.clone()),
        }));
        until("the capture", cx, |_| app.radial.pointer().is_some()).await;
        let mouse = app.radial.pointer().unwrap();
        // Of its start.
        below.lost.store(0, Ordering::SeqCst);
        let look = |what: &str| {
            println!(
                "{what}: the keyboard is with {:?}, in the middle is {:?}, in the corner {:?}",
                kwin.active(),
                kwin.at(middle.x, middle.y),
                kwin.at(screen.bounds.x + 5.0, screen.bounds.y + 5.0)
            );
        };
        println!(
            "surfaces: {}",
            kwin.ask("workspace.stackingOrder.map(name).join(' < ')")
        );
        look("without a ring");
        let open = || app.services.radial.open(menu, None).unwrap();
        let close = || app.services.radial.cancel().unwrap();

        open();
        until("the ring", cx, |cx| ring(cx).is_some()).await;
        pause(500, cx).await;
        look("with a ring");
        still(app, out.join("ring.png"), cx).await;
        close();
        until("the end of it", cx, |cx| ring(cx).is_none()).await;
        pause(500, cx).await;
        look("after it");
        still(app, out.join("after.png"), cx).await;

        DRAWN.lock().unwrap().clear();
        for _ in 0..OPENINGS {
            let before = DRAWN.lock().unwrap().len();
            open();
            until("a frame", cx, |_| DRAWN.lock().unwrap().len() > before).await;
            pause(60, cx).await;
            close();
            until("the end of it", cx, |cx| ring(cx).is_none()).await;
            pause(120, cx).await;
        }
        let drawn = std::mem::take(&mut *DRAWN.lock().unwrap());
        let (first, second) = drawn.into_iter().unzip();
        show("opening, first frame begun", first);
        show("opening, first frame handed over", second);

        // Round and round, as a mouse with 1000 reports in a second would.
        open();
        until("the ring", cx, |cx| ring(cx).is_some()).await;
        pause(300, cx).await;
        let frames = Arc::new(Mutex::new(vec![Instant::now()]));
        let window = ring(cx).unwrap();
        let chain = frames.clone();
        window
            .update(cx, |_, window, _| follow_frames(chain, window))
            .unwrap();
        let began = Instant::now();
        let is_moving = Arc::new(());
        let moving = Arc::downgrade(&is_moving);
        let hand = std::thread::spawn(move || {
            let mut step = 0_u32;
            while moving.strong_count() > 0 {
                let angle = |step: u32| f64::from(step) / 300.0 * std::f64::consts::TAU;
                let at = |step| deck_radial::Point::new(angle(step).cos(), angle(step).sin());
                let (from, to) = (at(step), at(step + 1));
                let by = deck_radial::Point::new((to.x - from.x) * 90.0, (to.y - from.y) * 90.0);
                mouse.send(PointerEvent::Moved(by));
                step += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        pause(3000, cx).await;
        drop(is_moving);
        hand.join().unwrap();
        let took = began.elapsed().as_secs_f64();
        let frames: Vec<_> = frames.lock().unwrap().clone();
        let gaps = frames
            .windows(2)
            .map(|it| (it[1] - it[0]).as_secs_f64() * 1e3);
        println!("{:.1} frames in a second", (frames.len() - 1) as f64 / took);
        show("from frame to frame", gaps.collect());
        close();
        until("the end of it", cx, |cx| ring(cx).is_none()).await;

        println!(
            "the window below lost the keyboard {} times",
            below.lost.load(Ordering::SeqCst)
        );
        next_in_line(app, kwin, cx).await;
        let before = cpu();
        pause(5000, cx).await;
        println!("processor time in 5 idle seconds: {} ms", cpu() - before);
        if has_surface {
            screens(app, menu, cx).await;
        }
    }

    /// Who gets the keyboard when the window that has it closes. KWin must not take the surface for the next in line.
    async fn next_in_line(app: &Arc<Headless>, kwin: &Kwin, cx: &mut AsyncApp) {
        for request in [
            Request::ShowPalette,
            Request::ToggleClipboard,
            Request::ToggleEmoji(Default::default()),
        ] {
            let what = format!("{request:?}");
            app.services.request(request);
            pause(700, cx).await;
            let during = kwin.active();
            app.services.request(Request::HideAll);
            pause(500, cx).await;
            println!(
                "{what}: {during:?} has the keyboard, and then {:?}",
                kwin.active()
            );
        }
        for _ in 0..3 {
            let second = Program::start();
            pause(1200, cx).await;
            let number = "workspace.stackingOrder.filter(w => name(w) == 'below').length";
            let is_second = "workspace.activeWindow.pid";
            let (there, pid) = (kwin.ask(number), kwin.ask(is_second));
            let had_it = pid == second.child.id().to_string();
            drop(second);
            pause(500, cx).await;
            println!(
                "{there} programs, the new one has the keyboard: {had_it}; it ends, and then {:?} has it",
                kwin.active()
            );
        }
    }

    /// Of this process, in milliseconds.
    fn cpu() -> u64 {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let fields: Vec<&str> = stat.rsplit(") ").next().unwrap().split(' ').collect();
        // User and system, in hundredths of a second.
        let ticks = |at: usize| fields[at].parse::<u64>().unwrap();
        (ticks(11) + ticks(12)) * 10
    }

    fn follow_frames(frames: Arc<Mutex<Vec<Instant>>>, window: &mut Window) {
        window.on_next_frame(move |window, _| {
            frames.lock().unwrap().push(Instant::now());
            follow_frames(frames, window);
        });
    }

    async fn still(app: &Arc<Headless>, file: PathBuf, cx: &mut AsyncApp) {
        let paths = app.services.paths.clone();
        let taken = cx.background_spawn(async move {
            let limit = Duration::from_secs(10);
            Capture::new(&paths).still(&StillRequest::default(), limit)
        });
        let frame = match taken.await {
            Ok(still) => still.frame,
            Err(error) => return println!("no picture: {error}"),
        };
        let mut pixels: Vec<u8> = frame.rows(0).flatten().copied().collect();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let picture = image::RgbaImage::from_raw(frame.width(), frame.height(), pixels).unwrap();
        picture.save(&file).unwrap();
    }

    /// A screen goes and comes back, with a ring open on it.
    async fn screens(app: &Arc<Headless>, menu: &MenuId, cx: &mut AsyncApp) {
        let count = |cx: &mut AsyncApp| {
            let is_host = |window: &AnyWindowHandle| window.downcast::<HostView>().is_some();
            cx.update(|cx| {
                (
                    cx.displays().len(),
                    cx.windows().iter().filter(|it| is_host(it)).count(),
                )
            })
        };
        println!("(screens, surfaces): {:?}", count(cx));
        if count(cx).0 < 2 {
            return;
        }
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let name = "Virtual-1".to_owned();
        app.radial.put_pointer(Some(Located {
            pointer: bounds.center(),
            screen: Some(Screen { name, bounds }),
        }));
        let doctor = |what: &str| {
            let mut command = std::process::Command::new("kscreen-doctor");
            let done = command.arg(format!("output.Virtual-1.{what}")).output();
            println!("{what}: {:?}", done.map(|done| done.status.success()));
        };
        let mouse = app.radial.pointer().unwrap();
        app.services.radial.open(menu, None).unwrap();
        until("the ring", cx, |cx| ring(cx).is_some()).await;
        doctor("disable");
        pause(1500, cx).await;
        println!(
            "gone with a ring on it: {:?}, the mouse is taken: {}",
            count(cx),
            mouse.is_captured()
        );
        doctor("enable");
        pause(1500, cx).await;
        println!("back: {:?}", count(cx));
        app.services.radial.open(menu, None).unwrap();
        until("the ring", cx, |cx| ring(cx).is_some()).await;
        let window = ring(cx).unwrap();
        println!(
            "a ring on it is in the surface: {}",
            window.downcast::<HostView>().is_some()
        );
        app.services.radial.cancel().unwrap();
        pause(200, cx).await;
    }
}
