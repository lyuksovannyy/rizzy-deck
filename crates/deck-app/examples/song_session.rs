//! Recognizes a made-up song on a real KWin that nobody sees, with the real window of the application: whether
//! the window stays above another one that takes the keyboard, and how the bar becomes the card. Shazam, the
//! sound and the cover are pretended. It says what happened and writes pictures of the screen to a folder.
//!
//! ```sh
//! cargo build -p rizzy-deck --example song_session
//! crates/deck-input/tests/nested.sh "$CARGO_TARGET_DIR/debug/examples/song_session" the-folder
//! ```
//!
//! `env -u WAYLAND_DISPLAY` in front of the program makes it one of X11 in that session, and more than one screen
//! comes from `DECK_TEST_KWIN="--output-count 2 --scale 1.25"`.
//!
//! No input device is made and no key is sent: clicks and keys are handed to the window inside of the process.
//! It never runs on a desktop that somebody uses, as the pictures would be of their screen.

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
    use deck_core::command::Invocation;
    use deck_core::media::VideoFrame;
    use deck_songs::service::QUESTION_VERSION;
    use deck_songs::{SongSettings, fake};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::*;
    use rizzy_deck::assets::Assets;
    use rizzy_deck::services::headless::{FakeSongs, Headless};
    use rizzy_deck::services::{RECOGNIZE, Services, SongState};
    use rizzy_deck::songs::SongView;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Longer than KWin takes to show a window, and to fade it.
    const SETTLE: Duration = Duration::from_millis(900);
    const LIMIT: Duration = Duration::from_secs(20);

    pub fn main() {
        let is = |name: &str, wanted: &str| std::env::var(name).is_ok_and(|value| value == wanted);
        assert!(
            is("DECK_NESTED", "1") && (is("WAYLAND_DISPLAY", "wayland-deck") || is_x11()),
            "run this through crates/deck-input/tests/nested.sh only"
        );
        let argument = std::env::args().nth(1).expect("a folder for the pictures");
        match argument.as_str() {
            "--other" => other(),
            folder => session(PathBuf::from(folder)),
        }
    }

    /// Without a Wayland of its own, it is a window of the X server in that session.
    fn is_x11() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_none()
    }

    /// Another program.
    struct Other;

    impl Render for Other {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let stripes = (0..12).map(|index| {
                let shade = hsla(index as f32 / 12.0, 0.4, 0.45, 1.0);
                div().flex_1().bg(shade)
            });
            div().size_full().flex().flex_col().children(stripes)
        }
    }

    fn other() {
        gpui_kit::application().run(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Maximized(Bounds::new(
                    Point::default(),
                    size(px(900.0), px(600.0)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |_, cx| cx.new(|_| Other)).detach();
        });
    }

    struct Ended(Child);

    impl Ended {
        fn start() -> Self {
            let own = std::env::current_exe().unwrap();
            Self(Command::new(own).arg("--other").spawn().unwrap())
        }
    }

    impl Drop for Ended {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn session(out: PathBuf) {
        std::fs::create_dir_all(&out).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(&folder.path().join("deck")).unwrap();
        let capture = Arc::new(Capture::new(&app.services.paths));
        app.services
            .settings
            .update::<SongSettings>(|songs| songs.answer(QUESTION_VERSION, true))
            .unwrap();
        let (services, requests) = (app.services.clone(), app.requests.clone());
        let songs = app.songs.clone();
        gpui_kit::application()
            .with_assets(Assets)
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                rizzy_deck::app::install(services.clone(), requests, cx);
                cx.spawn(async move |cx| {
                    run(&services, &songs, &out, &capture, cx).await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        drop(app);
        println!("the end");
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

    /// The whole screen now.
    async fn still(capture: &Arc<Capture>, cx: &mut AsyncApp) -> VideoFrame {
        let capture = capture.clone();
        let still = move || capture.still(&StillRequest::default(), LIMIT).unwrap();
        cx.background_spawn(async move { still().frame }).await
    }

    async fn look(capture: &Arc<Capture>, file: PathBuf, cx: &mut AsyncApp) {
        cx.background_executor().timer(SETTLE).await;
        save(&still(capture, cx).await, &file);
    }

    fn shown(cx: &mut AsyncApp) -> Option<(Entity<SongView>, AnyWindowHandle)> {
        cx.update(|cx| {
            cx.windows().into_iter().find_map(|window| {
                let root = window.downcast::<Root>()?;
                let view = root.read(cx).ok()?.view().clone();
                Some((view.downcast::<SongView>().ok()?, window))
            })
        })
    }

    fn tell(what: &str, cx: &mut AsyncApp) {
        let Some((view, window)) = shown(cx) else {
            println!("{what}: the window is closed");
            return;
        };
        let state = view.read_with(cx, |view, _| match view.state() {
            SongState::Found(_) => "found".to_owned(),
            state => format!("{state:?}"),
        });
        let (size, is_active) = window
            .update(cx, |_, window, _| {
                (window.viewport_size(), window.is_window_active())
            })
            .unwrap();
        println!("{what}: {state}, {size:?} large, has the keyboard: {is_active}");
    }

    async fn run(
        services: &Services,
        songs: &FakeSongs,
        out: &Path,
        capture: &Arc<Capture>,
        cx: &mut AsyncApp,
    ) {
        let _behind = Ended::start();
        cx.background_executor().timer(SETTLE * 2).await;
        songs.know(fake::song());
        songs.put_picture(cover());
        songs.take_time(true);
        // It has to wait for this before it has an answer.
        let gate = songs.hold();
        services
            .commands
            .invoke(&Invocation::new(RECOGNIZE))
            .unwrap();
        for index in 0..6 {
            cx.background_executor().timer(SETTLE / 3).await;
            save(
                &still(capture, cx).await,
                &out.join(format!("0-opening-{index}.png")),
            );
        }
        look(capture, out.join("1-bar.png"), cx).await;
        tell("the bar", cx);
        let (_, window) = shown(cx).expect("the window");

        let act = |act: fn(&mut Window, &mut App), cx: &mut AsyncApp| {
            window
                .update(cx, |_, window, cx| {
                    window.render_frame(cx);
                    act(window, cx);
                })
                .unwrap();
        };
        act(|window, cx| window.click("song-source", cx), cx);
        look(capture, out.join("2-sources.png"), cx).await;
        act(|window, cx| window.press("escape", cx), cx);

        if is_x11() {
            // There the window manager would do it, with the real pointer.
            for key in ["alt-right"; 12].into_iter().chain(["alt-down"; 40]) {
                window
                    .update(cx, |_, window, cx| window.press(key, cx))
                    .unwrap();
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
            }
            look(capture, out.join("2-dragged.png"), cx).await;
        } else {
            drag(window, capture, out, cx).await;
        }
        act(|window, cx| window.click("song-source", cx), cx);
        look(capture, out.join("2-sources-below.png"), cx).await;
        act(|window, cx| window.press("escape", cx), cx);

        // A program that starts takes the keyboard.
        let _other = Ended::start();
        cx.background_executor().timer(SETTLE).await;
        look(capture, out.join("3-elsewhere.png"), cx).await;
        tell("after another window came", cx);

        songs.take_time(false);
        let end = Instant::now() + LIMIT;
        while songs.asked() == 0 {
            assert!(Instant::now() < end, "nobody asked");
            cx.background_executor()
                .timer(Duration::from_millis(10))
                .await;
        }
        look(capture, out.join("4-asking.png"), cx).await;
        drop(gate);
        let began = Instant::now();
        let mut stills = Vec::new();
        while began.elapsed() < Duration::from_millis(600) {
            let at = began.elapsed();
            stills.push((at, still(capture, cx).await));
        }
        for (index, (at, frame)) in stills.iter().enumerate() {
            println!("still {index} was asked for after {at:?}");
            save(frame, &out.join(format!("5-growing-{index}.png")));
        }
        look(capture, out.join("6-found.png"), cx).await;
        tell("the card", cx);
        act(|window, cx| window.press("escape", cx), cx);
        cx.background_executor().timer(SETTLE).await;
        tell("after Escape", cx);
    }

    fn pointer(window: AnyWindowHandle, event: PlatformInput, cx: &mut AsyncApp) {
        let sent = window.update(cx, |_, window, cx| window.dispatch_event(event, cx));
        sent.unwrap();
    }

    /// Drags the bar down to the lower edge as a mouse with 125 reports in a second would, and says how far behind
    /// the pointer it is drawn.
    async fn drag(window: AnyWindowHandle, capture: &Arc<Capture>, out: &Path, cx: &mut AsyncApp) {
        const STEPS: usize = 125;
        let status = |cx: &mut AsyncApp| {
            let find = |window: &mut Window| window.try_find("song-status").map(|it| it.bounds());
            window.update(cx, |_, window, _| find(window)).unwrap()
        };
        let from = status(cx).expect("the bar").center();
        let way = point(px(300.0), px(560.0));
        let at = |step: usize| from + way * (step as f32 / STEPS as f32);
        let moved = |position| {
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            })
        };
        let down = MouseDownEvent {
            position: from,
            click_count: 1,
            ..Default::default()
        };
        pointer(window, PlatformInput::MouseDown(down), cx);
        let mut frames = Vec::new();
        let mut last = Instant::now();
        let mut shown = from;
        let mut behind: Vec<f32> = Vec::new();
        for step in 1..=STEPS {
            pointer(window, moved(at(step)), cx);
            cx.background_executor()
                .timer(Duration::from_millis(8))
                .await;
            let now = status(cx).expect("the bar").center();
            if now != shown {
                frames.push(last.elapsed());
                (last, shown) = (Instant::now(), now);
            }
            // Before it comes to the edge.
            if step < STEPS * 7 / 10 {
                behind.push((at(step).y - now.y).into());
            }
            // Taking a picture holds everything up, so it is not measured.
            if step == STEPS * 7 / 10 {
                let still = still(capture, cx).await;
                save(&still, &out.join("2-dragged-half.png"));
                last = Instant::now();
            }
        }
        frames.sort();
        println!(
            "dragged: {} pictures, one after {:?} in the middle and {:?} at most",
            frames.len(),
            frames[frames.len() / 2],
            frames[frames.len() - 1]
        );
        println!(
            "the bar was {:.1} px behind the pointer at most, which goes {:.1} px in a report",
            behind.iter().copied().fold(0.0, f32::max),
            f32::from(way.y) / STEPS as f32
        );
        let up = MouseUpEvent {
            position: at(STEPS),
            click_count: 1,
            ..Default::default()
        };
        pointer(window, PlatformInput::MouseUp(up), cx);
        look(capture, out.join("2-dragged.png"), cx).await;
    }

    /// A made-up cover.
    fn cover() -> Vec<u8> {
        let picture = image::RgbImage::from_fn(200, 200, |x, y| {
            image::Rgb([200, (x + 20) as u8, (y + 20) as u8])
        });
        let mut file = std::io::Cursor::new(Vec::new());
        picture
            .write_to(&mut file, image::ImageFormat::Png)
            .unwrap();
        file.into_inner()
    }
}
