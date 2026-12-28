//! That recognizing a song writes nothing about it into the log. In a file of its own, because a process
//! has one logger.

use deck_core::command::Invocation;
use deck_songs::service::QUESTION_VERSION;
use deck_songs::{Song, SongSettings};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{RECOGNIZE, RECOGNIZE_QUIETLY, Request, SongState};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::songs::SongView;
use std::sync::Mutex;
use std::time::Duration;

struct Log(Mutex<String>);

static LOG: Log = Log(Mutex::new(String::new()));

impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let mut all = self.0.lock().unwrap();
        all.push_str(&format!("{}: {}\n", record.target(), record.args()));
    }

    fn flush(&self) {}
}

fn shown(cx: &mut TestAppContext) -> Option<(Entity<SongView>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<SongView>().ok()?, window))
    })
}

#[test]
fn nothing_about_a_song_is_logged() {
    log::set_logger(&LOG).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let mut cx = TestAppContext::single();
    let cx = &mut cx;
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let settings = &app.services.settings;
    settings
        .update::<SongSettings>(|songs| songs.answer(QUESTION_VERSION, true))
        .unwrap();
    let know = || {
        let mut song = Song::new("Canary", "The Nest");
        song.album = Some("Feathers".into());
        song.pictures.cover = Some("https://images.example.com/canary.jpg".into());
        app.songs.know(song);
    };
    let run = |id: &str| {
        let commands = &app.services.commands;
        commands.invoke(&Invocation::new(id)).unwrap();
    };
    let wait = |cx: &mut TestAppContext, what: &str, done: &dyn Fn(&mut TestAppContext) -> bool| {
        settle(cx, what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            done(cx)
        });
    };

    // As a notification.
    know();
    run(RECOGNIZE_QUIETLY);
    wait(cx, "the notification", &|cx| {
        !cx.shown_system_notifications().is_empty()
    });

    // In the window: the cover does not load, the song is copied, and the browser starts only the first time.
    for works in [true, false] {
        if !works {
            app.opened.refuse();
        }
        know();
        run(RECOGNIZE);
        wait(cx, "the song", &|cx| {
            shown(cx).is_some_and(|(view, _)| {
                view.read_with(cx, |view, _| matches!(view.state(), SongState::Found(_)))
            })
        });
        let (_, window) = shown(cx).unwrap();
        for key in [
            rizzy_deck::mod_key!("c"),
            rizzy_deck::mod_key!("shift-c"),
            "enter",
        ] {
            cx.update_window(window, |_, window, cx| {
                window.activate_window();
                window.render_frame(cx);
                window.press(key, cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
        std::thread::sleep(Duration::from_millis(300));
        cx.run_until_parked();
        if let Some((_, window)) = shown(cx) {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.press("escape", cx);
            })
            .unwrap();
        }
        wait(cx, "the window closing", &|cx| shown(cx).is_none());
    }
    assert_eq!(app.songs.fetched().len(), 1);

    // A cover that loads and cannot be written: the name of its file is a hash of the address, which could be
    // compared with those of known covers.
    let paths = deck_core::paths::Paths::with_root(folder.path());
    std::fs::write(paths.data_dir.join("songs/covers"), "not a folder").unwrap();
    let mut file = std::io::Cursor::new(Vec::new());
    let red = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 0, 0]));
    red.write_to(&mut file, image::ImageFormat::Jpeg).unwrap();
    app.songs.put_picture(file.into_inner());
    let mut song = Song::new("Canary Two", "The Nest");
    song.pictures.cover = Some("https://images.example.com/canary-two.jpg".into());
    app.songs.know(song);
    run(RECOGNIZE);
    wait(cx, "the cover", &|cx| {
        if let Some((_, window)) = shown(cx) {
            let _ = cx.update_window(window, |_, window, cx| window.render_frame(cx));
        }
        LOG.0.lock().unwrap().contains("was not kept")
    });
    let (_, window) = shown(cx).unwrap();
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    wait(cx, "the window closing", &|cx| shown(cx).is_none());

    // On the page: searched for, copied, opened in vain, removed, brought back, removed again.
    app.services.request(Request::OpenPage("songs".into()));
    let page = |cx: &mut TestAppContext| {
        cx.windows().into_iter().find(|window| {
            let root = window.downcast::<Root>();
            let view = root.and_then(|root| root.read_with(cx, |root, _| root.view().clone()).ok());
            view.is_some_and(|view| view.downcast::<MainWindow>().is_ok())
        })
    };
    wait(cx, "the page", &|cx| page(cx).is_some());
    let window = page(cx).unwrap();
    for key in [
        rizzy_deck::mod_key!("f"),
        "c",
        "a",
        "enter",
        rizzy_deck::mod_key!("c"),
        rizzy_deck::mod_key!("shift-c"),
        "enter",
        "delete",
        rizzy_deck::mod_key!("z"),
        "delete",
        "delete",
    ] {
        cx.update_window(window, |_, window, cx| {
            window.activate_window();
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
    }
    let songs = app.services.songs.clone();
    wait(cx, "the empty history", &|_| songs.history().is_empty());
    drop(app);

    let log = LOG.0.lock().unwrap().to_lowercase();
    let is_hash = |word: &str| word.len() >= 64 && word.chars().all(|c| c.is_ascii_hexdigit());
    let mut words = log.split(|c: char| !c.is_alphanumeric());
    assert!(!words.any(is_hash), "{log}");
    assert!(log.contains("a notice about \"song\""), "{log}");
    for word in ["canary", "nest", "feathers", "images.example"] {
        assert!(!log.contains(word), "{word}: {log}");
    }
}
