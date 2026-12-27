//! That fixing the keyboard layout of a text writes nothing about the text into the log. In a file of its
//! own, because a process has one logger.

use deck_clipboard::content::Content;
use deck_core::command::Invocation;
use deck_layout::testing::{ru, us};
use gpui_kit::TestAppContext;
use rizzy_deck::services::headless::{FakeEditor, Headless, settle};
use rizzy_deck::services::{Backends, FIX, Request};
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

#[test]
fn nothing_of_a_text_is_logged() {
    log::set_logger(&LOG).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let mut cx = TestAppContext::single();
    let cx = &mut cx;
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    app.layouts.set_up(vec![us(), ru()]);
    app.desktop.focus_app("org.kde.kate");
    let backends = Backends {
        windows: Some(app.desktop.opener()),
        ..app.backends()
    };
    app.run(backends).unwrap();
    app.install(cx);
    let input = app.services.input.clone();
    settle(cx, "the focused window", |_| {
        input.focused_window().is_ok_and(|window| window.is_some())
    });
    app.clipboard.copy(Content::text("mine"));
    let editor = FakeEditor::open(&app.typed, &app.clipboard);
    let fix = || {
        // Longer than the end of the last one takes.
        std::thread::sleep(Duration::from_millis(400));
        let commands = &app.services.commands;
        commands.invoke(&Invocation::new(FIX)).unwrap();
    };

    // "a canary flies" in the wrong layout is fixed.
    editor.select("ф сфтфкн адшуы");
    fix();
    settle(cx, "a fix", |_| editor.pasted() == ["a canary flies"]);
    // This opens the palette.
    editor.select("сфтфкн7");
    fix();
    settle(cx, "the palette", |cx| !cx.windows().is_empty());
    app.services.request(Request::HidePalette);
    settle(cx, "closing it", |cx| cx.windows().is_empty());
    // The paste is refused.
    let key = deck_input::SimulatedEvent::Key(deck_core::keys::Key::V, true);
    app.typed.fail_on(Some(key));
    editor.select("ф сфтфкн адшуы");
    fix();
    let is_logged = |text: &str| LOG.0.lock().unwrap().to_lowercase().contains(text);
    settle(cx, "the notice", |_| is_logged("nothing was changed"));
    assert!(is_logged("keyboard layouts come from"));
    for word in ["canary", "сфтфкн", "org.kde.kate"] {
        assert!(!is_logged(word), "{}", LOG.0.lock().unwrap());
    }
}
