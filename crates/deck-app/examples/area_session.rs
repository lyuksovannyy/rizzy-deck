//! Selects a part of the screen of a real KWin that nobody sees, with the real window of the application.
//! The rest of the application is made up, and so is all that is on the screen. It says what happened and
//! writes pictures of it to a folder.
//!
//! ```sh
//! cargo build -p rizzy-deck --example area_session
//! DECK_TEST_KWIN="--output-count 2 --scale 1.25" crates/deck-input/tests/nested.sh \
//!     "$CARGO_TARGET_DIR/debug/examples/area_session" the-folder
//! ```
//!
//! With the name of a screen behind the folder, such as `Virtual-1`, the picture is said to be of that one.
//!
//! No input device is made and no key is sent: the drag and the keys are handed to the window inside of
//! the process. It never runs on a desktop that somebody uses, as the pictures would be of their screen.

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
    use deck_capture::{Capture, ScreenPlace, StillRequest};
    use deck_core::media::VideoFrame;
    use deck_core::paths::Paths;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::*;
    use rizzy_deck::assets::Assets;
    use rizzy_deck::services::headless::Headless;
    use rizzy_deck::services::{Request, Services};
    use rizzy_deck::shell::{self, AreaPicker, Wanted};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Longer than KWin takes to show a window, and to fade it.
    const SETTLE: Duration = Duration::from_millis(900);
    const LIMIT: Duration = Duration::from_secs(20);

    struct Log;

    impl log::Log for Log {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            let target = record.target();
            if target.starts_with("rizzy_deck") || target.starts_with("deck_capture") {
                println!("   {}", record.args());
            }
        }

        fn flush(&self) {}
    }

    pub fn main() {
        let is = |name: &str, wanted: &str| std::env::var(name).is_ok_and(|value| value == wanted);
        assert!(
            is("DECK_NESTED", "1"),
            "run this through crates/deck-input/tests/nested.sh only"
        );
        let argument = std::env::args().nth(1).expect("a folder for the pictures");
        match argument.as_str() {
            "--backdrop" => backdrop(),
            "--x11" => x11(),
            folder => {
                assert!(is("WAYLAND_DISPLAY", "wayland-deck"));
                session(PathBuf::from(folder));
            }
        }
    }

    /// Another program, whose window is what there is to see.
    struct Backdrop;

    impl Render for Backdrop {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let stripes = (0..12).map(|index| {
                let shade = hsla(index as f32 / 12.0, 0.5, 0.45, 1.0);
                div()
                    .flex_1()
                    .bg(shade)
                    .child(format!("Line {index} of a made-up text"))
            });
            div()
                .size_full()
                .flex()
                .flex_col()
                .text_color(white())
                .text_size(px(28.0))
                .children(stripes)
        }
    }

    fn backdrop() {
        gpui_kit::application().run(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Maximized(Bounds::new(
                    Point::default(),
                    size(px(900.0), px(600.0)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |_, cx| cx.new(|_| Backdrop))
                .detach();
        });
    }

    /// The way of X11, which sees only black here.
    fn x11() {
        let folder = tempfile::tempdir().unwrap();
        let capture = Capture::new(&Paths::with_root(folder.path()));
        let still = capture.still(&StillRequest::default(), LIMIT).unwrap();
        println!("X11 gave {:?} of {:?}", still.frame, still.screen);
    }

    fn save(frame: &VideoFrame, file: &Path) {
        let mut pixels: Vec<u8> = frame.rows(0).flatten().copied().collect();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let picture = image::RgbaImage::from_raw(frame.width(), frame.height(), pixels).unwrap();
        picture.save(file).unwrap();
        println!("wrote {}", file.display());
    }

    struct Ended(Child);

    impl Drop for Ended {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn session(out: PathBuf) {
        log::set_logger(&Log).unwrap();
        log::set_max_level(log::LevelFilter::Debug);
        let own = std::env::current_exe().unwrap();
        let mut x11 = Command::new(&own);
        x11.arg("--x11").env_remove("WAYLAND_DISPLAY");
        x11.env("XDG_SESSION_TYPE", "x11");
        println!("the way of X11: {}", x11.status().unwrap());
        let backdrop = Ended(Command::new(&own).arg("--backdrop").spawn().unwrap());

        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(&folder.path().join("deck")).unwrap();
        let capture = Arc::new(Capture::new(&app.services.paths));
        let mut backends = app.backends();
        if let Some(name) = std::env::args().nth(2) {
            let mut still = capture.still(&StillRequest::default(), LIMIT).unwrap();
            still.screen = Some(ScreenPlace { name, corner: None });
            app.screens.put_still(Ok(still));
        } else {
            let real = capture.clone();
            backends.capture = Some(Arc::new(move || Ok(real.clone())));
        }
        app.run(backends).unwrap();
        let (services, requests) = (app.services.clone(), app.requests.clone());
        gpui_kit::application()
            .with_assets(Assets)
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                rizzy_deck::app::install(services.clone(), requests, cx);
                cx.spawn(async move |cx| {
                    run(&services, &out, &capture, cx).await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        drop((app, backdrop));
        println!("the end");
    }

    /// The whole screen, with what is above it.
    async fn look(capture: &Arc<Capture>, file: PathBuf, cx: &mut AsyncApp) {
        cx.background_executor().timer(SETTLE).await;
        let capture = capture.clone();
        let look = cx.background_spawn(async move {
            let still = capture.still(&StillRequest::default(), LIMIT).unwrap();
            println!("{:?} of {:?}", still.frame, still.screen);
            save(&still.frame, &file);
        });
        look.await;
    }

    async fn picker(cx: &mut AsyncApp) -> AnyWindowHandle {
        let end = Instant::now() + LIMIT;
        loop {
            let found = cx.update(|cx| {
                let mut windows = cx.windows().into_iter();
                windows.find(|window| window.downcast::<AreaPicker>().is_some())
            });
            if let Some(found) = found {
                return found;
            }
            assert!(Instant::now() < end, "the selection did not open");
            cx.background_executor()
                .timer(Duration::from_millis(5))
                .await;
        }
    }

    async fn run(services: &Services, out: &Path, capture: &Arc<Capture>, cx: &mut AsyncApp) {
        cx.background_executor().timer(SETTLE * 2).await;
        look(capture, out.join("1-before.png"), cx).await;

        let began = Instant::now();
        let picked = cx.update(|cx| shell::pick(Wanted::Text, cx));
        let window = picker(cx).await;
        println!("the selection opened after {:?}", began.elapsed());
        look(capture, out.join("2-open.png"), cx).await;
        let (at, to) = (point(px(100.0), px(60.0)), point(px(520.0), px(300.0)));
        let modifiers = Modifiers::default();
        let button = MouseButton::Left;
        window
            .update(cx, |_, window, cx| {
                println!(
                    "{:?} large, a scale of {}, active: {}",
                    window.viewport_size(),
                    window.scale_factor(),
                    window.is_window_active()
                );
                let down = MouseDownEvent {
                    button,
                    position: at,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                };
                window.dispatch_event(down.to_platform_input(), cx);
                let moved = MouseMoveEvent {
                    position: to,
                    pressed_button: Some(button),
                    modifiers,
                };
                window.dispatch_event(moved.to_platform_input(), cx);
            })
            .unwrap();
        look(capture, out.join("3-dragged.png"), cx).await;
        window
            .update(cx, |_, window, cx| {
                let up = MouseUpEvent {
                    button,
                    position: to,
                    modifiers,
                    click_count: 1,
                };
                window.dispatch_event(up.to_platform_input(), cx);
            })
            .unwrap();
        let picture = picked.await.unwrap().expect("something was selected");
        println!("{picture:?}");
        save(picture.frame(), &out.join("4-selected.png"));

        let picked = cx.update(|cx| shell::pick(Wanted::Code, cx));
        let window = picker(cx).await;
        cx.background_executor().timer(SETTLE).await;
        window
            .update(cx, |_, window, cx| window.press("escape", cx))
            .unwrap();
        println!("after Escape: {:?}", picked.await.unwrap());
        look(capture, out.join("5-after.png"), cx).await;

        // A palette that closes for it must not be in the picture.
        services.request(Request::TogglePalette);
        look(capture, out.join("6-palette.png"), cx).await;
        let picked = cx.update(|cx| shell::pick(Wanted::Text, cx));
        let window = picker(cx).await;
        window
            .update(cx, |_, window, cx| window.press("enter", cx))
            .unwrap();
        let picture = picked.await.unwrap().expect("the whole screen");
        save(picture.frame(), &out.join("7-without-the-palette.png"));
    }
}
