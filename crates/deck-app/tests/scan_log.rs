//! That reading text and codes writes nothing of what was read into the log. In a file of its own, because
//! a process has one logger.

#[path = "support/screens.rs"]
mod screens;

use deck_clipboard::content::{Content, PNG};
use deck_core::command::Invocation;
use deck_vision::ocr::OcrError;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use rizzy_deck::pages::scan::{
    SCAN_CAMERA_CODE, SCAN_CODE, SCAN_COPIED_CODE, SCAN_COPIED_TEXT, SCAN_FILE_CODE, SCAN_TEXT,
};
use rizzy_deck::scan::ScanView;
use rizzy_deck::services::headless::{Headless, settle};
use serde_json::{Value, json};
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

type Shown = (Entity<ScanView>, AnyWindowHandle);

fn result(cx: &mut TestAppContext) -> Option<Shown> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<ScanView>().ok()?, window))
    })
}

#[test]
fn nothing_that_was_read_is_logged() {
    log::set_logger(&LOG).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let mut cx = TestAppContext::single();
    let cx = &mut cx;
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    app.run(app.backends()).unwrap();
    app.install(cx);
    app.reader.install(&["en"]);
    app.reader.put_text("The canary flies\nto its nest");
    let languages = vec!["en".to_owned()];
    (app.services.settings)
        .update::<rizzy_deck::services::ScanSettings>(|scan| scan.languages = languages)
        .unwrap();

    let scan = |cx: &mut TestAppContext, command: &str, args: Value, codes: &[&str]| {
        app.screens.put_still(Ok(screens::selected(codes)));
        let invocation = Invocation::with_args(command, args);
        app.services.commands.invoke(&invocation).unwrap();
        cx.run_until_parked();
    };
    // Shows a result, presses keys in it, and waits until it is gone.
    let show = |cx: &mut TestAppContext, command: &str, codes: &[&str], keys: &[&str]| {
        scan(cx, command, json!(null), codes);
        settle(cx, "the result", |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            result(cx).is_some_and(|(view, _)| {
                view.read_with(cx, |view, _| !view.is_reading() && !view.is_looking())
            })
        });
        let (_, window) = result(cx).unwrap();
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        for key in keys {
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.press(key, cx);
            })
            .unwrap();
        }
        settle(cx, "closing", |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            result(cx).is_none()
        });
    };
    let puts = |cx: &mut TestAppContext, count: usize| {
        settle(cx, "the clipboard", |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            app.clipboard.puts().len() == count
        });
    };

    // Copied, copied at once, pasted, and pasted where the keys do not work.
    show(cx, SCAN_TEXT, &["https://canary.example"], &["enter"]);
    puts(cx, 1);
    scan(cx, SCAN_TEXT, json!({"delivery": "copy"}), &[]);
    puts(cx, 2);
    show(cx, SCAN_TEXT, &[], &["shift-enter"]);
    settle(cx, "the paste", |_| !app.typed.events().is_empty());
    std::thread::sleep(Duration::from_millis(400));
    let key = deck_input::SimulatedEvent::Key(deck_core::keys::Key::V, true);
    app.typed.fail_on(Some(key));
    show(cx, SCAN_TEXT, &[], &["shift-enter"]);
    app.typed.fail_on(None);
    // A reader that does not work.
    app.reader.fail(Some(OcrError::TimedOut));
    scan(cx, SCAN_TEXT, json!({"delivery": "copy"}), &[]);
    let is_logged = |text: &str| LOG.0.lock().unwrap().to_lowercase().contains(text);
    settle(cx, "the notice", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        is_logged("took too long")
    });

    // Codes: a password, a link that opens, and one that does not.
    let wifi = "WIFI:T:WPA;S:Canary;P:canary-secret;;";
    show(
        cx,
        SCAN_CODE,
        &[wifi],
        &[rizzy_deck::mod_key!("r"), "enter"],
    );
    let link = "https://me:canary@example.org/nest";
    let open = rizzy_deck::mod_key!("o");
    show(cx, SCAN_CODE, &[link, "canary"], &["down", "up", "escape"]);
    show(cx, SCAN_CODE, &[link], &[open]);
    app.opened.refuse();
    show(cx, SCAN_CODE, &[link], &[open, "escape"]);

    // Other pictures: copied, in a file with a telling name, and one that is no picture.
    let mail = "mailto:canary@example.org?subject=nest";
    let png = screens::png(&screens::with_codes(&[mail]));
    app.clipboard.copy(Content::new().with(PNG, png.clone()));
    show(cx, SCAN_COPIED_CODE, &[], &["escape"]);
    show(cx, SCAN_COPIED_CODE, &[], &[open, "escape"]);
    app.reader.fail(None);
    show(cx, SCAN_COPIED_TEXT, &[], &["escape"]);
    let file = folder.path().join("canary.png");
    std::fs::write(&file, png).unwrap();
    scan(cx, SCAN_FILE_CODE, json!({"path": file}), &[]);
    settle(cx, "the result", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        result(cx).is_some()
    });
    std::fs::write(&file, "canary").unwrap();
    scan(cx, SCAN_FILE_CODE, json!({"path": file}), &[]);
    settle(cx, "the notice", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        is_logged("not a picture")
    });

    settle(cx, "closing", |cx| {
        if let Some((_, window)) = result(cx) {
            let _ = cx.update_window(window, |_, window, _| window.remove_window());
        }
        cx.run_until_parked();
        result(cx).is_none()
    });

    // In front of the camera.
    let camera = deck_capture::SourceSpec::Camera { id: "test".into() };
    let frames = app.screens.feed(&camera);
    frames.send(screens::with_codes(&[wifi]).frame).unwrap();
    show(cx, SCAN_CAMERA_CODE, &[], &["escape"]);

    // It does listen.
    assert!(!LOG.0.lock().unwrap().is_empty());
    for word in ["canary", "flies", "nest", "example.org"] {
        assert!(!is_logged(word), "{word}: {}", LOG.0.lock().unwrap());
    }
}
