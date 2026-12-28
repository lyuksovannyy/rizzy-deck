//! Reading text and codes on the screen, from the command to the clipboard, and the page Scan. The screen
//! is a made-up picture, the text comes from a pretended reader, and the codes are really read.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/screens.rs"]
mod screens;

use deck_capture::{CaptureError, SourceSpec};
use deck_clipboard::content::{Content, PNG};
use deck_core::command::Invocation;
use deck_core::media::VideoFrame;
use deck_vision::language::Tag;
use deck_vision::ocr::{DownloadError, OcrError};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ClipboardEntry, ClipboardItem, Entity, ExternalPaths,
    FileDropEvent, Image, ImageFormat, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, TestAppContext, VisualTestContext, Window, point, px, size,
};
use menu::Menus;
use rizzy_deck::clipboard::HistoryView;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::scan::{
    SCAN_CAMERA_CODE, SCAN_CODE, SCAN_COPIED_CODE, SCAN_COPIED_TEXT, SCAN_FILE_CODE,
    SCAN_FILE_TEXT, SCAN_TEXT, ScanPage,
};
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::scan::{CameraView, ScanView};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, Condition, Delivery, Request, ScanSettings, ServiceId};
use rizzy_deck::shell::AreaPicker;
use serde_json::json;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Only two pictures are looked through for codes at a time in a process, and each has five seconds, which
/// a development build needs. So one test runs after the other.
static ONE_BY_ONE: Mutex<()> = Mutex::new(());

const TEXT: &str = "First line\nsecond wrod?\n\nAnother paragraph";
const READ: &str = "First line\nsecond wrod\n\nAnother paragraph";

struct Stage<'a> {
    cx: &'a mut TestAppContext,
    app: Headless,
    folder: tempfile::TempDir,
    _turn: MutexGuard<'static, ()>,
}

type Shown = (Entity<ScanView>, AnyWindowHandle);

impl<'a> Stage<'a> {
    /// English is chosen and installed, and there is a text on the screen.
    fn new(cx: &'a mut TestAppContext) -> Self {
        Self::with(cx, |_, backends| backends)
    }

    fn with(
        cx: &'a mut TestAppContext,
        change: impl FnOnce(&Headless, Backends) -> Backends,
    ) -> Self {
        let turn = ONE_BY_ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let backends = change(&app, app.backends());
        app.run(backends).unwrap();
        app.reader.install(&["en", "de"]);
        app.reader.put_text(TEXT);
        app.screens.put_still(Ok(screens::selected(&[])));
        app.install(cx);
        let stage = Self {
            cx,
            app,
            folder,
            _turn: turn,
        };
        stage.set(|scan| scan.languages = vec!["en".into()]);
        stage
    }

    fn set(&self, change: impl FnOnce(&mut ScanSettings)) {
        let settings = &self.app.services.settings;
        settings.update::<ScanSettings>(change).unwrap();
    }

    /// Runs a command, as the palette, a shortcut and a macro do.
    fn run(&self, id: &str, args: serde_json::Value) {
        let commands = &self.app.services.commands;
        commands.invoke(&Invocation::with_args(id, args)).unwrap();
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        settle(self.cx, what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            done(cx)
        });
    }

    fn result(&mut self) -> Shown {
        self.until("the result", |cx| result(cx).is_some());
        let (view, window) = result(self.cx).unwrap();
        // The first change is that it gets the keyboard.
        self.act(window, |window, _| window.activate_window());
        (view, window)
    }

    /// The result once it was read, and looked through for codes.
    fn read(&mut self) -> Shown {
        let (view, window) = self.result();
        self.until("reading", |cx| {
            view.read_with(cx, |view, _| !view.is_reading() && !view.is_looking())
        });
        (view, window)
    }

    /// Reads the text on the screen and shows it.
    fn text(&mut self) -> Shown {
        self.run(SCAN_TEXT, json!(null));
        self.read()
    }

    /// Reads these codes on the screen and shows them.
    fn codes(&mut self, texts: &[&str]) -> Shown {
        (self.app.screens).put_still(Ok(screens::selected(texts)));
        self.run(SCAN_CODE, json!(null));
        self.read()
    }

    fn act<T>(
        &mut self,
        window: AnyWindowHandle,
        act: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> T {
        let result = self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        });
        // It may have closed.
        let _ = (self.cx).update_window(window, |_, window, cx| window.render_frame(cx));
        self.cx.run_until_parked();
        result.unwrap()
    }

    fn press(&mut self, window: AnyWindowHandle, key: &str) {
        self.act(window, |window, cx| window.press(key, cx));
    }

    /// What an element says.
    fn label(&mut self, window: AnyWindowHandle, id: &'static str) -> Option<String> {
        self.act(window, |window, _| {
            let found = window.try_find(id)?;
            found.label().map(str::to_owned)
        })
    }

    /// Waits until the clipboard has this. The answer is whether it is marked as no text to keep, which
    /// the pretended clipboard has for the mark of a secret.
    fn arrives(&mut self, text: &str) -> bool {
        let clipboard = self.app.clipboard.clone();
        self.until("the text arriving", |_| {
            clipboard.paste().plain_text().as_deref() == Some(text)
        });
        self.until("the window closing", |cx| result(cx).is_none());
        clipboard.puts().last().is_some_and(|put| put.passing)
    }

    /// The texts in the clipboard history.
    fn history(&self) -> Vec<String> {
        let engine = self.app.services.clipboard.engine().unwrap();
        let entries = engine.snapshot().entries;
        entries.iter().map(|entry| entry.text.clone()).collect()
    }

    /// Waits for a notice. The system shows it, as no window of the app has the focus.
    fn told(&mut self, title: &str) {
        self.until(title, |cx| {
            let shown = cx.shown_system_notifications();
            shown.iter().any(|notice| notice.title == title)
        });
    }

    /// What is said where there is nothing to show.
    fn nothing(&mut self, window: AnyWindowHandle) -> String {
        self.label(window, "empty-state").unwrap()
    }

    /// Another application copies a picture with these codes in it.
    fn copy_picture(&self, texts: &[&str]) {
        let png = screens::png(&screens::with_codes(texts));
        self.app.clipboard.copy(Content::new().with(PNG, png));
    }

    /// A file with these codes in it.
    fn picture_file(&self, name: &str, texts: &[&str]) -> std::path::PathBuf {
        let file = self.folder.path().join(name);
        std::fs::write(&file, screens::png(&screens::with_codes(texts))).unwrap();
        file
    }

    fn stills(&self) -> usize {
        self.app.screens.stills().len()
    }
}

fn result(cx: &mut TestAppContext) -> Option<Shown> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<ScanView>().ok()?, window))
    })
}

#[gpui_kit::test]
fn a_text_is_selected_shown_and_copied(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    // The desktop has no tool of its own, so a rectangle is dragged.
    (stage.app.screens).put_still(Ok(screens::with_codes(&[])));
    stage.run(SCAN_TEXT, json!(null));
    let picker = |cx: &TestAppContext| {
        (cx.windows().into_iter()).find(|window| window.downcast::<AreaPicker>().is_some())
    };
    stage.until("the selection", |cx| picker(cx).is_some());
    let window = picker(stage.cx).unwrap();
    (stage.cx).simulate_window_resize(window, size(px(160.0), px(120.0)));
    let (from, to) = (point(px(10.0), px(20.0)), point(px(110.0), px(80.0)));
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    stage.act(window, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.activate_window();
        let down = MouseDownEvent {
            button,
            position: from,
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
        let up = MouseUpEvent {
            button,
            position: to,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(up.to_platform_input(), cx);
    });

    let (view, window) = stage.read();
    assert_eq!(stage.app.reader.read(), [((100, 60), vec![Tag::new("en")])]);
    assert_eq!(
        view.read_with(stage.cx, |view, _| view.text().to_owned()),
        READ
    );
    let about = stage.label(window, "scan-about");
    assert_eq!(about.as_deref(), Some("English \u{b7} Tesseract"));
    let message = stage.label(window, "scan-message").unwrap();
    assert_eq!(message, "3 lines. Underlined words may be wrong.");
    assert_eq!(stage.app.clipboard.puts(), [], "nothing is copied yet");
    stage.press(window, "enter");
    assert!(!stage.arrives(READ));
    assert_eq!(
        stage.history(),
        [READ],
        "once, as if another app had copied it"
    );
    assert!(stage.app.typed.events().is_empty());
}

#[gpui_kit::test]
fn shift_enter_pastes_and_the_setting_decides(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (_, window) = stage.text();
    stage.press(window, "shift-enter");
    stage.arrives(READ);
    let typed = stage.app.typed.clone();
    stage.until("the paste", |_| !typed.take().is_empty());

    stage.set(|scan| scan.delivery = Delivery::Paste);
    stage.app.clipboard.copy(Content::text("mine"));
    let (_, window) = stage.text();
    stage.press(window, "enter");
    stage.until("the paste", |_| !typed.take().is_empty());
    stage.arrives("mine");
    // What only passed through the clipboard is not in the history.
    assert_eq!(stage.history(), ["mine", READ]);
}

#[gpui_kit::test]
fn a_pause_of_the_history_counts_here_too(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let engine = stage.app.services.clipboard.engine().unwrap();
    engine.pause(None).unwrap();
    let (_, window) = stage.text();
    stage.press(window, "enter");
    stage.arrives(READ);
    assert!(stage.history().is_empty());
}

#[gpui_kit::test]
fn changing_ones_mind_copies_nothing(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (_, window) = stage.text();
    stage.press(window, "escape");
    stage.until("closing", |cx| result(cx).is_none());

    // While it still reads: the reader stops, or the next picture would wait for it.
    for how in ["escape", "button", "focus", "hide", "again"] {
        stage.app.reader.hold(true);
        let before = stage.app.reader.read().len();
        stage.run(SCAN_TEXT, json!(null));
        let (_, window) = stage.result();
        let reader = stage.app.reader.clone();
        stage.until("reading", |_| reader.read().len() > before);
        assert!(stage.label(window, "scan-waiting").is_some());
        match how {
            "escape" => stage.press(window, "escape"),
            "button" => stage.act(window, |window, cx| window.click("cancel-scan", cx)),
            "focus" => VisualTestContext::from_window(window, stage.cx).deactivate_window(),
            "hide" => stage.app.services.request(Request::HideAll),
            _ => {
                (stage.app.screens).put_still(Err(deck_capture::CaptureError::Cancelled));
                stage.run(SCAN_TEXT, json!(null));
            }
        }
        stage.until(how, |cx| result(cx).is_none());
        // It is still held, so this comes through only if the last one was given up.
        let scan = stage.app.services.scan.clone();
        let picture = deck_vision::picture::Picture::from_frame(&screens::selected(&[]).frame);
        let reading = scan.read_codes(picture.unwrap(), |_, codes| codes.len());
        let (sender, done) = deck_core::flume::bounded(1);
        stage.cx.update(|cx| {
            cx.spawn(async move |_| sender.send(reading.unwrap().wait().await.unwrap()))
                .detach();
        });
        stage.until("the reader being free", |_| done.try_recv().is_ok());
        stage.app.reader.hold(false);
    }
    assert_eq!(stage.app.clipboard.puts(), []);
    assert!(stage.history().is_empty());
}

#[gpui_kit::test]
fn without_a_language_the_page_opens_and_no_picture_is_taken(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    // Nothing chosen, something that is not installed, and no program at all.
    for (chosen, installed) in [
        (vec![], Some(["en"])),
        (vec!["uk".to_owned()], Some(["en"])),
        (vec!["en".to_owned()], None),
    ] {
        if let Some(installed) = installed {
            stage.app.reader.install(&installed);
        } else {
            stage.app.reader.uninstall();
        }
        let expected = match (chosen.is_empty(), installed) {
            (true, _) => "Choose the languages to read first.",
            (_, Some(_)) => "The data to read Ukrainian is not installed.",
            (_, None) => "Reading text needs Tesseract, a free program. It is not installed.",
        };
        stage.set(|scan| scan.languages = chosen);
        stage.run(SCAN_TEXT, json!(null));
        stage.until("the page", |cx| !cx.windows().is_empty());
        let (page, window) = stage.app.open_page::<ScanPage>(stage.cx);
        let list = page.read_with(stage.cx, |page, _| page.languages().clone());
        stage.until("the look at the engine", |cx| {
            list.read_with(cx, |list, _| list.is_checked())
        });
        let missing = stage.label(window, "scan-missing");
        assert_eq!(missing.as_deref(), Some(expected));
        assert!(result(stage.cx).is_none());
        stage.app.services.request(Request::HideAll);
        stage.until("closing", |cx| cx.windows().is_empty());
    }
    assert_eq!(stage.stills(), 0);
    // A code needs no language.
    stage.codes(&["plain"]);
}

#[gpui_kit::test]
fn a_language_of_a_macro_that_is_missing_is_named(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    // English is chosen and ready, which says nothing about Ukrainian.
    stage.run(SCAN_TEXT, json!({"languages": ["uk"]}));
    stage.until("the page", |cx| !cx.windows().is_empty());
    let (page, window) = stage.app.open_page::<ScanPage>(stage.cx);
    let list = page.read_with(stage.cx, |page, _| page.languages().clone());
    stage.until("the look at the engine", |cx| {
        list.read_with(cx, |list, _| list.is_checked())
    });
    let missing = stage.label(window, "scan-missing");
    let expected = "The data to read Ukrainian is not installed.";
    assert_eq!(missing.as_deref(), Some(expected));
    assert_eq!(stage.stills(), 0);
    // What the user changes in the list counts from then on.
    stage.set(|scan| scan.languages = vec!["en".into(), "de".into()]);
    stage.until("the change", |cx| {
        list.read_with(cx, |list, _| list.chosen().len() == 2)
    });
    assert_eq!(stage.label(window, "scan-missing"), None);
}

#[gpui_kit::test]
fn a_copy_that_failed_is_not_called_one(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.app.clipboard.refuse(true);
    stage.run(SCAN_TEXT, json!({"delivery": "copy"}));
    stage.told("Nothing was copied");
    let shown = stage.cx.shown_system_notifications();
    let titles: Vec<_> = shown.iter().map(|notice| &*notice.title).collect();
    assert_eq!(titles, ["Nothing was copied"]);
}

#[gpui_kit::test]
fn a_system_without_pictures_of_the_screen_says_so_first(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.set(|scan| scan.languages.clear());
    let why = deck_core::platform::PlatformError::unsupported("A picture", "not here");
    let said = format!("{why}.");
    (stage.app.screens).put_still(Err(why.into()));
    // It does not send anybody to choose or install languages that are of no use.
    stage.run(SCAN_TEXT, json!(null));
    stage.told("The text was not read");
    stage.run(SCAN_CODE, json!(null));
    stage.told("The code was not read");
    assert!(stage.cx.windows().is_empty());
    assert_eq!(stage.stills(), 0);
    let report = stage.app.services.report(ServiceId::Scan);
    assert_eq!(report.condition, Condition::NeedsSetup);
    assert_eq!(report.detail, said);
    let (_, window) = stage.app.open_page::<ScanPage>(stage.cx);
    assert_eq!(stage.label(window, "scan-no-screen"), Some(said));
}

#[gpui_kit::test]
fn a_text_can_be_copied_at_once(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.set(|scan| {
        scan.show_first = false;
        scan.keep_lines = false;
        scan.languages.push("uk".into());
    });
    stage.run(SCAN_TEXT, json!(null));
    let joined = "First line second wrod\nAnother paragraph";
    stage.arrives(joined);
    stage.told("Copied 2 lines");
    assert_eq!(stage.history().len(), 1);
    assert_eq!(stage.stills(), 1);

    // The languages of a macro take the place of those in the settings.
    let args = json!({"languages": ["de"], "delivery": "copy"});
    let clipboard = stage.app.clipboard.clone();
    stage.set(|scan| scan.show_first = true);
    stage.run(SCAN_TEXT, args);
    let reader = stage.app.reader.clone();
    stage.until("reading", |_| reader.read().len() == 2);
    assert_eq!(reader.read()[1].1, [Tag::new("de")]);
    stage.until("copying", |_| clipboard.puts().len() == 2);
    assert!(result(stage.cx).is_none());

    // Nothing is copied where there is nothing.
    stage.app.reader.put_text("");
    let puts = stage.app.clipboard.puts().len();
    stage.run(SCAN_TEXT, json!({"delivery": "copy"}));
    stage.told("No text found");
    stage.app.reader.fail(Some(OcrError::TimedOut));
    stage.run(SCAN_TEXT, json!({"delivery": "copy"}));
    stage.told("The text was not read");
    assert_eq!(stage.app.clipboard.puts().len(), puts);
}

#[gpui_kit::test]
fn a_text_is_pasted_only_where_the_user_was(cx: &mut TestAppContext) {
    let mut stage = Stage::with(cx, |app, backends| {
        app.desktop.focus_app("org.kde.kate");
        Backends {
            windows: Some(app.desktop.opener()),
            ..backends
        }
    });
    let input = stage.app.services.input.clone();
    stage.until("the focused window", |_| {
        input.focused_window().is_ok_and(|window| window.is_some())
    });
    let typed = stage.app.typed.clone();
    let paste = json!({"delivery": "copy_and_paste"});
    stage.run(SCAN_TEXT, paste.clone());
    stage.arrives(READ);
    // The whole of it: the keys that are let go of come a moment after the first event.
    stage.until("the paste", |_| !typed.events().is_empty());
    std::thread::sleep(Duration::from_millis(400));
    typed.take();

    // The user goes on in another window while it reads.
    stage.app.reader.hold(true);
    stage.app.reader.put_text("Another text");
    let reader = stage.app.reader.clone();
    stage.run(SCAN_TEXT, paste);
    stage.until("reading", |_| reader.read().len() == 2);
    stage.app.desktop.focus_app("org.mozilla.firefox");
    stage.until("the other window", |_| {
        let window = input.focused_window().unwrap().unwrap();
        window.app_id == "org.mozilla.firefox"
    });
    stage.app.reader.hold(false);
    stage.arrives("Another text");
    std::thread::sleep(Duration::from_millis(300));
    let late = typed.take();
    assert!(late.is_empty(), "typed into another window: {late:?}");
}

#[gpui_kit::test]
fn a_text_can_be_changed_joined_and_read_again(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (view, window) = stage.text();
    let text = |stage: &Stage| view.read_with(stage.cx, |view, _| view.text().to_owned());
    stage.press(window, rizzy_deck::mod_key!("j"));
    assert_eq!(text(&stage), "First line second wrod\nAnother paragraph");
    stage.press(window, rizzy_deck::mod_key!("j"));
    assert_eq!(text(&stage), READ);

    stage.press(window, rizzy_deck::mod_key!("e"));
    let all = rizzy_deck::mod_key!("a");
    stage.press(window, all);
    stage.act(window, |window, cx| window.input("Mine", cx));
    // Enter makes a line there, and Escape keeps what was typed.
    stage.press(window, "enter");
    stage.act(window, |window, cx| window.input("two", cx));
    stage.press(window, "escape");
    assert_eq!(text(&stage), "Mine\ntwo");
    assert!(result(stage.cx).is_some());
    stage.press(window, rizzy_deck::mod_key!("j"));
    assert_eq!(text(&stage), "Mine two");

    // Another language, and one more.
    let (view, window) = {
        let (view, window) = result(stage.cx).unwrap();
        stage.press(window, rizzy_deck::mod_key!("l"));
        stage.until("the languages", |cx| {
            let shown = cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(("choice", 1usize)).is_some()
            });
            shown.unwrap()
        });
        (view, window)
    };
    stage.act(window, |window, cx| window.input("german", cx));
    stage.press(window, "enter");
    stage.until("reading again", |cx| {
        view.read_with(cx, |view, _| !view.is_reading() && !view.is_looking())
    });
    let read = stage.app.reader.read();
    assert_eq!(read.last().unwrap().1, [Tag::new("de")]);
    let languages = stage.app.services.settings.get::<ScanSettings>().languages;
    assert_eq!(languages, ["en"], "only this time");

    stage.press(window, rizzy_deck::mod_key!("e"));
    stage.act(window, |window, cx| window.input("!", cx));
    stage.press(window, rizzy_deck::mod_key!("enter"));
    let now = stage.app.clipboard.clone();
    stage.until("the changed text", |_| {
        now.paste()
            .plain_text()
            .is_some_and(|text| text.contains('!'))
    });
}

#[gpui_kit::test]
fn a_text_is_saved_and_comes_back_if_not(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (_, window) = stage.text();
    stage.press(window, rizzy_deck::mod_key!("s"));
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    assert!(result(stage.cx).is_none(), "no window that loses the focus");
    stage.cx.simulate_new_path_selection(|_| None);
    let (view, window) = stage.result();
    assert_eq!(
        view.read_with(stage.cx, |view, _| view.text().to_owned()),
        READ
    );
    assert_eq!(stage.app.reader.read().len(), 1, "it is not read again");

    // A file in a folder that is a file.
    std::fs::write(stage.folder.path().join("file"), "").unwrap();
    let wrong = stage.folder.path().join("file/text.txt");
    stage.press(window, rizzy_deck::mod_key!("s"));
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    stage
        .cx
        .simulate_new_path_selection(|_| Some(wrong.clone()));
    let (_, window) = stage.result();
    let message = stage.label(window, "scan-message").unwrap();
    assert!(message.starts_with("Not saved:"), "{message}");

    let file = stage.folder.path().join("text.txt");
    stage.press(window, rizzy_deck::mod_key!("s"));
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    stage.cx.simulate_new_path_selection(|_| Some(file.clone()));
    stage.until("the file", |_| file.exists());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), READ);
    assert!(result(stage.cx).is_none());
    assert_eq!(stage.app.clipboard.puts(), []);
}

#[gpui_kit::test]
fn what_cannot_be_read_says_why(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.app.reader.put_text("");
    let (_, window) = stage.text();
    assert!(stage.nothing(window).starts_with("No text found"));
    // There is nothing to copy.
    stage.press(window, "enter");
    assert!(result(stage.cx).is_some());
    assert_eq!(stage.app.clipboard.puts(), []);

    stage.app.reader.fail(Some(OcrError::TimedOut));
    let (_, window) = stage.text();
    assert!(stage.nothing(window).starts_with("The text was not read"));
    assert!(
        stage.label(window, "scan-setup").is_none(),
        "nothing is missing"
    );
    stage.app.reader.fail(None);

    // A language that is not installed is left out, and the page is a click away.
    stage.app.reader.put_text(TEXT);
    stage.set(|scan| scan.languages = vec!["en".into(), "uk".into()]);
    let (_, window) = stage.text();
    let left_out = stage.label(window, "scan-left-out").unwrap();
    assert_eq!(
        left_out,
        "Ukrainian was not used: its data is not installed."
    );
    stage.act(window, |window, cx| window.click("scan-setup", cx));
    stage.until("the page", |cx| {
        result(cx).is_none() && !cx.windows().is_empty()
    });

    let (_, window) = stage.codes(&[]);
    assert!(stage.nothing(window).starts_with("No code found"));
}

#[gpui_kit::test]
fn a_link_is_copied_or_opened_and_warned_of(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let link = "http://bank.example@evil.example/login?a=b";
    let (_, window) = stage.codes(&[link]);
    assert_eq!(stage.label(window, "scan-host").unwrap(), "evil.example");
    assert_eq!(stage.label(window, "scan-address").unwrap(), link);
    stage.act(window, |window, _| {
        for (index, words) in ["The link leads to evil.example.", "not encrypted"]
            .into_iter()
            .enumerate()
        {
            let warning = window.within(("scan-warning", index)).find("words");
            assert!(warning.label().unwrap().contains(words), "{words}");
        }
    });
    assert!(stage.app.opened.list().is_empty(), "never by itself");
    stage.press(window, "enter");
    stage.arrives(link);
    assert_eq!(stage.history(), [link]);

    let (_, window) = stage.codes(&[link]);
    stage.press(window, rizzy_deck::mod_key!("o"));
    stage.until("closing", |cx| result(cx).is_none());
    assert_eq!(stage.app.opened.list(), [link]);

    stage.app.opened.refuse();
    let (_, window) = stage.codes(&[link]);
    stage.press(window, rizzy_deck::mod_key!("o"));
    let message = stage.label(window, "scan-message").unwrap();
    assert!(message.starts_with("The link could not be opened"));
    assert!(!message.contains("evil.example"));
}

#[gpui_kit::test]
fn other_codes_open_what_they_are_for(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    for (code, address, copied) in [
        (
            "mailto:me@example.org?bcc=spy@example.org&subject=Hi",
            "mailto:me@example.org?subject=Hi",
            "me@example.org",
        ),
        ("SMSTO:+44 20:Hi you", "sms:+4420?body=Hi%20you", "+44 20"),
        ("geo:52.5,13.4?z=9", "geo:52.5,13.4", "52.5, 13.4"),
    ] {
        let (_, window) = stage.codes(&[code]);
        stage.press(window, rizzy_deck::mod_key!("o"));
        stage.until("closing", |cx| result(cx).is_none());
        let opened = stage.app.opened.list();
        assert_eq!(opened.last().map(String::as_str), Some(address));
        let (_, window) = stage.codes(&[code]);
        stage.press(window, "enter");
        assert!(!stage.arrives(copied));
    }

    // Nobody knows what this does, so it can only be copied.
    let opened = stage.app.opened.list().len();
    let (_, window) = stage.codes(&["steam://run/1"]);
    stage.press(window, rizzy_deck::mod_key!("o"));
    assert!(result(stage.cx).is_some());
    assert_eq!(stage.app.opened.list().len(), opened);
    stage.act(window, |window, _| {
        let warning = window.within(("scan-warning", 0usize)).find("words");
        assert!(warning.label().unwrap().contains("another application"));
    });
    stage.press(window, "enter");
    stage.arrives("steam://run/1");

    (stage.app.screens).put_still(Ok(screens::with_barcode("ean13")));
    stage.run(SCAN_CODE, json!(null));
    let (_, window) = stage.read();
    stage.press(window, rizzy_deck::mod_key!("o"));
    stage.until("closing", |cx| result(cx).is_none());
    let opened = stage.app.opened.list();
    let search = opened.last().unwrap();
    assert!(search.starts_with("https://") && search.contains("4006381333931"));
}

#[gpui_kit::test]
fn contacts_events_and_data_are_saved_as_files(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    for (code, key, name, start) in [
        (
            "MECARD:N:Example,Ada;TEL:12;;",
            rizzy_deck::mod_key!("s"),
            "Contact.vcf",
            &b"BEGIN:VCARD\r\n"[..],
        ),
        (
            "BEGIN:VEVENT\nSUMMARY:Party\nDTSTART:20261228T190000\nEND:VEVENT",
            rizzy_deck::mod_key!("s"),
            "Event.ics",
            b"BEGIN:VCALENDAR\r\n",
        ),
        ("a\0b", "enter", "Scanned data.bin", b"a\0b"),
    ] {
        let (_, window) = stage.codes(&[code]);
        stage.press(window, key);
        stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
        let file = stage.folder.path().join(name);
        stage.cx.simulate_new_path_selection(|_| Some(file.clone()));
        stage.until("the file", |_| file.exists());
        assert!(std::fs::read(&file).unwrap().starts_with(start), "{name}");
    }
    assert_eq!(stage.app.clipboard.puts(), []);
}

#[gpui_kit::test]
fn a_password_is_hidden_marked_and_in_no_history(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    for (code, field, secret, rest) in [
        (
            "WIFI:T:WPA;S:Home;P:hunter2;;",
            "Password",
            "hunter2",
            "Home",
        ),
        (
            "otpauth://totp/Example:me?secret=JBSWY3DPEHPK3PXP&issuer=Example",
            "Setup key",
            "JBSWY3DPEHPK3PXP",
            "otpauth://totp/Example:me?secret=JBSWY3DPEHPK3PXP&issuer=Example",
        ),
        // Damaged, with a password all the same.
        ("WIFI:T:WPA;S:;P:hunter3;;", "Password", "hunter3", ""),
    ] {
        let (_, window) = stage.codes(&[code]);
        let hidden = format!("{field}: hidden");
        assert_eq!(stage.label(window, field), Some(hidden.clone()));
        let is_shown = |stage: &mut Stage| {
            stage.act(window, |window, _| {
                let labels = window.elements().into_iter();
                (labels.filter_map(|it| it.label().map(str::to_owned)))
                    .any(|label| label.contains(secret))
            })
        };
        assert!(!is_shown(&mut stage));
        stage.press(window, rizzy_deck::mod_key!("r"));
        assert_eq!(
            stage.label(window, field),
            Some(format!("{field}: {secret}"))
        );
        stage.press(window, rizzy_deck::mod_key!("r"));
        assert_eq!(stage.label(window, field), Some(hidden));
        stage.press(window, rizzy_deck::mod_key!("u"));
        assert_eq!(stage.label(window, "scan-raw").as_deref(), Some(code));
        stage.press(window, rizzy_deck::mod_key!("u"));

        stage.press(window, "enter");
        assert!(stage.arrives(secret), "{field}");
        if rest.is_empty() {
            continue;
        }
        let (_, window) = stage.codes(&[code]);
        stage.press(window, rizzy_deck::mod_key!("shift-c"));
        let is_marked = stage.arrives(rest);
        // The whole link has the key in it, and the name of a network is no secret.
        assert_eq!(is_marked, rest.contains(secret));
    }
    assert_eq!(stage.history(), ["Home"]);
}

#[gpui_kit::test]
fn a_text_with_lines_is_not_pasted_without_a_question(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.set(|scan| scan.delivery = Delivery::CopyAndPaste);
    let text = "echo one\necho two";
    let typed = stage.app.typed.clone();
    let (_, window) = stage.codes(&[text]);
    stage.press(window, "enter");
    let message = stage.label(window, "scan-message").unwrap();
    assert!(message.contains("terminal"), "{message}");
    assert_eq!(stage.app.clipboard.puts(), []);
    // Escape is about the question, and Enter once more is the safe answer.
    stage.press(window, "escape");
    assert!(result(stage.cx).is_some());
    stage.press(window, "enter");
    stage.press(window, "enter");
    stage.arrives(text);
    std::thread::sleep(Duration::from_millis(200));
    assert!(typed.take().is_empty());

    let (_, window) = stage.codes(&[text]);
    stage.press(window, "enter");
    stage.press(window, "shift-enter");
    stage.until("the paste", |_| !typed.take().is_empty());

    // One line is no question.
    let (_, window) = stage.codes(&["one line"]);
    stage.press(window, "enter");
    stage.until("the paste", |_| !typed.take().is_empty());
}

#[gpui_kit::test]
fn several_codes_are_numbered_and_have_menus(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (view, window) = stage.codes(&["https://one.example", "WIFI:T:WPA;S:Two;P:x;;"]);
    let selected = |stage: &Stage| view.read_with(stage.cx, |view, _| view.selected_code());
    assert_eq!(selected(&stage), (2, 0));
    let rows = |stage: &mut Stage| -> Vec<String> {
        stage.act(window, |window, _| {
            let label = |index: usize| window.find(("code", index)).label().unwrap().to_owned();
            vec![label(0), label(1)]
        })
    };
    let labels = rows(&mut stage);
    // Beside each other, so either may come first.
    let link = labels
        .iter()
        .position(|label| label.contains("one.example"))
        .unwrap();
    let wifi = 1 - link;
    assert_eq!(labels[wifi], format!("{}, Wi-Fi network, Two", wifi + 1));

    let menus = Menus(window);
    let of_link = ["Copy", "Open in Browser", "Show Raw"];
    let of_wifi = [
        "Copy Password",
        "Copy Network Name",
        "Show Password",
        "Show Raw",
    ];
    menus.check(stage.cx, ("scan-code-row", link), &of_link);
    assert_eq!(selected(&stage), (2, link), "a right click selects");
    menus.check(stage.cx, ("scan-code-row", wifi), &of_wifi);
    menus.check_keys(stage.cx, &of_wifi);
    menus.right_click(stage.cx, "scan-details");
    assert_eq!(menus.items(stage.cx), of_wifi);
    menus.press(stage.cx, "escape");

    // The arrows go through the codes, and what was shown is hidden again.
    menus.take(stage.cx, ("scan-code-row", wifi), "Show Password");
    assert_eq!(
        stage.label(window, "Password").as_deref(),
        Some("Password: x")
    );
    let (away, back) = match wifi {
        0 => ("down", "up"),
        _ => ("up", "down"),
    };
    stage.press(window, away);
    assert_eq!(selected(&stage), (2, link));
    stage.press(window, back);
    let hidden = stage.label(window, "Password");
    assert_eq!(hidden.as_deref(), Some("Password: hidden"));
    // The last one closes the window.
    menus.right_click(stage.cx, ("scan-code-row", link));
    stage.act(window, |window, cx| {
        let items = window.find_all_by_role(gpui_kit::Role::MenuItem);
        let copy = (items.iter())
            .find(|item| item.label() == Some("Copy"))
            .unwrap();
        let (at, button) = (copy.bounds().center(), MouseButton::Left);
        window.pointer_move(at, None, cx);
        window.pointer_down(at, button, cx);
        window.pointer_up(at, button, cx);
    });
    stage.arrives("https://one.example");
}

#[gpui_kit::test]
fn a_code_beside_a_text_is_offered(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    (stage.app.screens).put_still(Ok(screens::selected(&["https://example.org"])));
    let (_, window) = stage.text();
    let note = stage.label(window, "scan-code").unwrap();
    assert_eq!(note, "There is a QR code in this area.");
    let menus = Menus(window);
    let of_text = [
        "Copy",
        "Copy and Paste",
        "Edit Text",
        "Join Lines",
        "Save as File\u{2026}",
        "Read Again in\u{2026}",
        "Show the Code",
    ];
    menus.right_click(stage.cx, "scan-text");
    assert_eq!(menus.items(stage.cx), of_text);
    menus.press(stage.cx, "escape");
    menus.check_keys(stage.cx, &of_text);
    menus.press(stage.cx, rizzy_deck::mod_key!("k"));
    assert_eq!(menus.items(stage.cx), of_text);
    menus.choose(stage.cx, "Show the Code");
    assert_eq!(stage.label(window, "scan-host").unwrap(), "example.org");
    menus.take(stage.cx, "scan-details", "Back to the Text");
    stage.press(window, "enter");
    stage.arrives(READ);
}

#[gpui_kit::test]
fn where_only_a_window_may_copy_the_result_is_always_shown(cx: &mut TestAppContext) {
    let mut stage = Stage::with(cx, |_, backends| Backends {
        clipboard_history: None,
        ..backends
    });
    stage.set(|scan| scan.show_first = false);
    let (_, window) = stage.text();
    stage.press(window, "enter");
    let copied = |cx: &mut TestAppContext| cx.read_from_clipboard().and_then(|it| it.text());
    stage.until("copying", |cx| copied(cx).as_deref() == Some(READ));

    // Nobody can be told there that it is a password.
    let (_, window) = stage.codes(&["WIFI:T:WPA;S:Home;P:hunter2;;"]);
    stage.press(window, "enter");
    let message = stage.label(window, "scan-message").unwrap();
    assert!(message.contains("clipboard managers"), "{message}");
    assert_eq!(copied(stage.cx).as_deref(), Some(READ));
    stage.press(window, "enter");
    stage.until("copying", |cx| copied(cx).as_deref() == Some("hunter2"));
}

#[gpui_kit::test]
fn a_shortcut_of_the_user_takes_a_key_of_the_result(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (_, window) = stage.text();
    let owner = stage.app.services.shortcuts.owner("test");
    let shortcut = rizzy_deck::keys::parse("Mod+J").unwrap();
    owner.register("one", shortcut, "Something else").unwrap();
    let shortcuts = stage.app.services.shortcuts.clone();
    stage.until("the shortcut", |_| shortcuts.is_in_force(shortcut));
    let (view, _) = result(stage.cx).unwrap();
    stage.press(window, rizzy_deck::mod_key!("j"));
    assert_eq!(
        view.read_with(stage.cx, |view, _| view.text().to_owned()),
        READ
    );
}

#[gpui_kit::test]
fn the_page_has_the_languages_in_their_order(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.set(|scan| scan.languages.clear());
    let (page, window) = stage.app.open_page::<ScanPage>(stage.cx);
    // The menus open where the languages are, which has to be in the window.
    (stage.cx).simulate_window_resize(window, size(px(1000.0), px(1200.0)));
    stage.act(window, |window, _| window.activate_window());
    let list = page.read_with(stage.cx, |page, _| page.languages().clone());
    let chosen = |stage: &Stage| -> Vec<String> {
        stage.app.services.settings.get::<ScanSettings>().languages
    };
    stage.until("the look at the engine", |cx| {
        list.read_with(cx, |list, _| list.is_checked())
    });
    assert!(
        stage.label(window, "scan-missing").is_none(),
        "nobody asked"
    );
    list.update(stage.cx, |list, cx| {
        list.suggest(["en", "uk"].map(Tag::new).into(), cx);
    });
    stage.act(window, |window, cx| window.click("take-suggestion", cx));
    assert_eq!(chosen(&stage), ["en", "uk"]);
    let row = |stage: &mut Stage, index: usize| {
        stage.act(window, |window, _| {
            window.find(("language", index)).label().unwrap().to_owned()
        })
    };
    assert_eq!(row(&mut stage, 0), "English: Ready");
    assert_eq!(row(&mut stage, 1), "Ukrainian: Not installed");
    let missing = stage.label(window, "scan-missing").unwrap();
    assert_eq!(missing, "The data to read Ukrainian is not installed.");

    let menus = Menus(window);
    menus.right_click(stage.cx, ("language-row", 0usize));
    assert_eq!(menus.items(stage.cx), ["Move Down", "Remove"]);
    menus.press(stage.cx, "escape");
    let command = deck_vision::ocr::advice(&[Tag::new("uk")], true).command;
    let of_missing: &[&str] = match command {
        Some(_) => &["Copy Install Command", "Move Up", "Remove"],
        None => &["Move Up", "Remove"],
    };
    menus.check(stage.cx, ("language-row", 1usize), of_missing);
    menus.check_keys(stage.cx, of_missing);
    menus.take(stage.cx, ("language-row", 1usize), "Move Up");
    assert_eq!(chosen(&stage), ["uk", "en"]);
    // The selection goes with it.
    stage.press(window, "alt-down");
    assert_eq!(chosen(&stage), ["en", "uk"]);
    stage.press(window, "up");
    stage.press(window, "delete");
    assert_eq!(chosen(&stage), ["uk"]);

    stage.act(window, |window, cx| window.click("add-language", cx));
    stage.act(window, |window, cx| window.input("japan", cx));
    stage.press(window, "enter");
    assert_eq!(chosen(&stage), ["uk", "ja"]);
    // Installing something and coming back is enough.
    stage.app.reader.install(&["uk", "ja"]);
    stage.act(window, |window, cx| window.click("check-languages", cx));
    let mut is_ready = false;
    stage.until("the new languages", |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            is_ready = window.find(("language", 1usize)).label() == Some("Japanese: Ready");
        })
        .unwrap();
        is_ready
    });
    assert!(stage.label(window, "scan-missing").is_none());
}

#[gpui_kit::test]
fn the_feature_says_how_it_is_doing(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let report = |stage: &Stage| stage.app.services.report(ServiceId::Scan);
    let found = report(&stage);
    assert_eq!(found.condition, Condition::Working, "{found:?}");
    assert!(found.detail.contains("English"), "{found:?}");
    stage.set(|scan| scan.languages.push("uk".into()));
    let found = report(&stage);
    assert_eq!(found.condition, Condition::Limited, "{found:?}");
    assert!(found.detail.contains("Ukrainian"), "{found:?}");
    stage.set(|scan| scan.languages.clear());
    assert_eq!(report(&stage).condition, Condition::NeedsSetup);
    stage.app.reader.uninstall();
    let found = report(&stage);
    assert_eq!(found.condition, Condition::NeedsSetup);
    assert!(found.detail.contains("Tesseract"), "{found:?}");

    // The settings lead to the page, and have the rest themselves.
    let (page, window) = stage.app.open_page::<SettingsPage>(stage.cx);
    stage.act(window, |window, cx| {
        page.update(cx, |page, cx| page.show_section("scan", window, cx));
    });
    let labels = stage.act(window, |window, _| {
        let labels = window.elements().into_iter();
        let labels = labels.filter_map(|it| it.label().map(str::to_owned));
        labels.collect::<Vec<_>>()
    });
    assert!(
        labels.contains(&"Languages to read: Edit in Scan".to_owned()),
        "{labels:?}"
    );
    // And the palette finds them, and the commands.
    let commands = stage.app.services.commands.list();
    for id in [SCAN_TEXT, SCAN_CODE, "scan.open"] {
        assert!(commands.iter().any(|command| command.id.as_str() == id));
    }
}

/// The popup with the clipboard history.
fn history_popup(cx: &mut TestAppContext) -> Option<(Entity<HistoryView>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<HistoryView>().ok()?, window))
    })
}

#[gpui_kit::test]
fn a_picture_in_the_clipboard_history_is_read(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let setup = "otpauth://totp/Example:me?secret=JBSWY3DPEHPK3PXP&issuer=Example";
    stage.copy_picture(&[setup]);
    let engine = stage.app.services.clipboard.engine().unwrap();
    stage.until("the entry", |_| engine.snapshot().len() == 1);
    let open = |stage: &mut Stage| {
        stage.app.services.request(Request::ToggleClipboard);
        stage.until("the history", |cx| {
            history_popup(cx).is_some_and(|(view, _)| {
                view.read_with(cx, |view, _| view.list().entry().is_some())
            })
        });
        let (_, window) = history_popup(stage.cx).unwrap();
        stage.act(window, |window, _| window.activate_window());
        window
    };
    let window = open(&mut stage);
    stage.press(window, rizzy_deck::mod_key!("shift-t"));
    let (view, window) = stage.read();
    assert!(history_popup(stage.cx).is_none(), "one window at a time");
    let text = view.read_with(stage.cx, |view, _| view.text().to_owned());
    assert_eq!(text, READ);
    stage.press(window, "escape");
    stage.until("closing", |cx| result(cx).is_none());

    let window = open(&mut stage);
    stage.press(window, rizzy_deck::mod_key!("shift-s"));
    let (_, window) = stage.read();
    assert_eq!(
        stage.label(window, "Setup key").as_deref(),
        Some("Setup key: hidden")
    );
    assert_eq!(stage.stills(), 0, "the screen is not looked at");
    // Whoever sees the picture there can sign in with it.
    let menus = Menus(window);
    let remove = "Remove This Picture from the History";
    menus.take(stage.cx, "scan-details", remove);
    assert!(engine.snapshot().is_empty());
    let message = stage.label(window, "scan-message").unwrap();
    assert!(message.contains("no longer"), "{message}");
    menus.right_click(stage.cx, "scan-details");
    assert!(!menus.items(stage.cx).contains(&remove.to_owned()));
    menus.press(stage.cx, "escape");
    stage.press(window, "enter");
    assert!(stage.arrives("JBSWY3DPEHPK3PXP"));
    assert!(engine.snapshot().is_empty());
}

#[gpui_kit::test]
fn a_copied_picture_is_read(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    for command in [SCAN_COPIED_TEXT, SCAN_COPIED_CODE] {
        stage.app.clipboard.copy(Content::text("no picture"));
        stage.run(command, json!(null));
        stage.until("the notice", |cx| {
            let shown = cx.shown_system_notifications();
            shown
                .iter()
                .any(|notice| notice.body == "The clipboard has no picture.")
        });
        assert!(result(stage.cx).is_none());

        stage.copy_picture(&["https://example.org"]);
        stage.run(command, json!(null));
        let (_, window) = stage.read();
        if command == SCAN_COPIED_CODE {
            assert_eq!(
                stage.label(window, "scan-host").as_deref(),
                Some("example.org")
            );
        } else {
            assert_eq!(stage.label(window, "scan-text").as_deref(), Some(READ));
        }
        stage.press(window, "escape");
        stage.until("closing", |cx| result(cx).is_none());
    }
    // At once, as from the screen.
    stage.run(SCAN_COPIED_TEXT, json!({"delivery": "copy"}));
    stage.arrives(READ);
    assert_eq!(stage.stills(), 0);

    // No language, no window.
    stage.set(|scan| scan.languages.clear());
    stage.run(SCAN_COPIED_TEXT, json!(null));
    stage.until("the page", |cx| !cx.windows().is_empty());
    assert!(result(stage.cx).is_none());
}

#[gpui_kit::test]
fn where_only_a_window_sees_the_clipboard_the_result_looks_there(cx: &mut TestAppContext) {
    let mut stage = Stage::with(cx, |_, backends| Backends {
        clipboard_history: None,
        ..backends
    });
    let png = screens::png(&screens::with_codes(&["https://example.org"]));
    let image = Image::from_bytes(ImageFormat::Png, png);
    stage.cx.write_to_clipboard(ClipboardItem {
        entries: vec![ClipboardEntry::Image(image)],
    });
    stage.run(SCAN_COPIED_CODE, json!(null));
    let (_, window) = stage.read();
    assert_eq!(
        stage.label(window, "scan-host").as_deref(),
        Some("example.org")
    );

    stage
        .cx
        .write_to_clipboard(ClipboardItem::new_string("a text".into()));
    stage.run(SCAN_COPIED_TEXT, json!(null));
    let (_, window) = stage.read();
    let said = stage.nothing(window);
    assert!(said.contains("The clipboard has no picture"), "{said}");
    assert!(
        stage.label(window, "read-again").is_none(),
        "there is nothing to read"
    );
}

#[gpui_kit::test]
fn an_image_file_is_chosen_or_named(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.picture_file("a picture.png", &["https://example.org"]);
    stage.run(SCAN_FILE_CODE, json!({"path": file}));
    let (_, window) = stage.read();
    assert_eq!(
        stage.label(window, "scan-host").as_deref(),
        Some("example.org")
    );
    stage.press(window, "escape");
    stage.until("closing", |cx| result(cx).is_none());

    stage.run(SCAN_FILE_TEXT, json!(null));
    stage.until("the dialog", |cx| cx.did_prompt_for_paths());
    assert!(result(stage.cx).is_none());
    stage
        .cx
        .simulate_path_prompt_response(|_| Some(vec![file.clone()]));
    let (view, window) = stage.read();
    let text = view.read_with(stage.cx, |view, _| view.text().to_owned());
    assert_eq!(text, READ);
    stage.press(window, "escape");
    stage.until("closing", |cx| result(cx).is_none());

    // Somebody changes their mind.
    stage.run(SCAN_FILE_CODE, json!(null));
    stage.until("the dialog", |cx| cx.did_prompt_for_paths());
    stage.cx.simulate_path_prompt_response(|_| None);
    stage.cx.run_until_parked();
    assert!(result(stage.cx).is_none());

    let drawing = stage.folder.path().join("private name.svg");
    std::fs::write(&drawing, "<svg/>").unwrap();
    stage.run(SCAN_FILE_CODE, json!({"path": drawing}));
    stage.told("The code was not read");
    let shown = stage.cx.shown_system_notifications();
    let body = &shown.last().unwrap().body;
    assert!(body.contains("SVG") && !body.contains("private"), "{body}");
    assert_eq!(stage.stills(), 0);
}

#[gpui_kit::test]
fn a_picture_is_dropped_on_the_page(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.picture_file("shelf.png", &["https://example.org"]);
    let (page, window) = stage.app.open_page::<ScanPage>(stage.cx);
    stage.act(window, |window, _| window.activate_window());
    let drop = |stage: &mut Stage, files: Vec<std::path::PathBuf>| {
        let position = point(px(300.0), px(300.0));
        let paths = ExternalPaths(files.into_iter().collect());
        for event in [
            FileDropEvent::Entered { position, paths },
            FileDropEvent::Pending { position },
            FileDropEvent::Submit { position },
        ] {
            stage.act(window, |window, cx| {
                window.dispatch_event(PlatformInput::FileDrop(event), cx);
            });
        }
    };
    drop(&mut stage, vec![file.clone(), file.clone()]);
    let problem = stage.label(window, "scan-picture-problem");
    assert_eq!(problem.as_deref(), Some("Drop one picture at a time."));
    drop(&mut stage, vec![file.clone()]);
    assert_eq!(stage.label(window, "scan-picture-problem"), None);
    let picture = stage.label(window, "scan-picture");
    assert_eq!(picture.as_deref(), Some("Picture: shelf.png"));

    let menus = Menus(window);
    let all = [
        "Copy Text",
        "Scan Code",
        "Choose Another Picture\u{2026}",
        "Clear",
    ];
    menus.check(stage.cx, "scan-picture", &all);
    menus.check_keys(stage.cx, &all);
    stage.act(window, |window, cx| window.click("picture-code", cx));
    let (_, shown) = stage.read();
    assert_eq!(
        stage.label(shown, "scan-host").as_deref(),
        Some("example.org")
    );
    stage.press(shown, "escape");
    stage.until("closing", |cx| result(cx).is_none());
    menus.take(stage.cx, "scan-picture", "Clear");
    assert_eq!(stage.label(window, "scan-picture"), None);

    // Chosen in the dialog, and copied.
    stage.act(window, |window, cx| window.click("choose-picture", cx));
    assert!(stage.cx.did_prompt_for_paths());
    stage
        .cx
        .simulate_path_prompt_response(|_| Some(vec![file.clone()]));
    stage.cx.run_until_parked();
    assert!(stage.label(window, "scan-picture").is_some());
    menus.take(stage.cx, "scan-picture", "Clear");
    stage.act(window, |window, cx| window.click("copied-picture", cx));
    let chosen = page.read_with(stage.cx, |page, cx| {
        page.picture().read(cx).chosen().cloned()
    });
    assert_eq!(chosen, Some(rizzy_deck::services::ScanSource::Clipboard));
}

#[gpui_kit::test]
fn the_data_of_a_language_is_downloaded_after_a_question(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.app.reader.offer(&["uk", "fr"]);
    stage.app.reader.hold_downloads(true);
    stage.set(|scan| scan.languages = vec!["en".into(), "uk".into(), "ja".into()]);
    let (page, window) = stage.app.open_page::<ScanPage>(stage.cx);
    // The menus open where the languages are, which has to be in the window.
    (stage.cx).simulate_window_resize(window, size(px(1000.0), px(1200.0)));
    stage.act(window, |window, _| window.activate_window());
    let list = page.read_with(stage.cx, |page, _| page.languages().clone());
    stage.until("the look at the engine", |cx| {
        list.read_with(cx, |list, _| list.is_checked())
    });
    let scan = stage.app.services.scan.clone();
    let row = |stage: &mut Stage| {
        stage.act(window, |window, _| {
            window
                .find(("language", 1usize))
                .label()
                .unwrap()
                .to_owned()
        })
    };
    let menus = Menus(window);
    let actions = |stage: &mut Stage, index: usize| {
        menus.right_click(stage.cx, ("language-row", index));
        let items = menus.items(stage.cx);
        menus.press(stage.cx, "escape");
        items
    };
    let has = |items: &[String], title: &str| items.iter().any(|item| item == title);
    let download = "Download\u{2026}";
    assert!(!has(&actions(&mut stage, 0), download), "it is there");
    assert!(has(&actions(&mut stage, 1), download));
    assert!(!has(&actions(&mut stage, 2), download), "nobody has it");

    // Nothing starts before the answer.
    let question = "Download Ukrainian (3.8 MB) from GitHub?";
    menus.take(stage.cx, ("language-row", 1usize), download);
    assert_eq!(stage.label(window, "scan-offer").as_deref(), Some(question));
    assert_eq!(scan.downloads(), []);
    stage.act(window, |window, cx| window.click("refuse-download", cx));
    assert_eq!(stage.label(window, "scan-offer"), None);
    assert_eq!(scan.downloads(), []);

    // On its way, and cancelled.
    let start = |stage: &mut Stage| {
        stage.act(window, |window, cx| {
            window.click(("get-language", 1usize), cx)
        });
        assert_eq!(stage.label(window, "scan-offer").as_deref(), Some(question));
        stage.act(window, |window, cx| window.click("accept-download", cx));
        let scan = stage.app.services.scan.clone();
        stage.until("the first half", |_| {
            scan.downloads()
                .first()
                .is_some_and(|it| it.percent() == 50)
        });
    };
    start(&mut stage);
    assert_eq!(row(&mut stage), "Ukrainian: Downloading 50%");
    assert!(has(&actions(&mut stage, 1), "Cancel Download"));
    stage.act(window, |window, cx| {
        window.click(("get-language", 1usize), cx)
    });
    stage.until("the end", |_| scan.downloads().is_empty());
    assert_eq!(row(&mut stage), "Ukrainian: Not installed");

    // It fails, and says why until it is tried again.
    stage
        .app
        .reader
        .fail_downloads(Some(DownloadError::Damaged));
    stage.app.reader.hold_downloads(false);
    stage.act(window, |window, cx| window.click("download-missing", cx));
    stage.act(window, |window, cx| window.click("accept-download", cx));
    stage.until("the failure", |_| {
        scan.downloads().first().is_some_and(|it| !it.is_running())
    });
    let failed = stage.act(window, |window, _| {
        let failed = window.find(("scan-download-failed", 0usize));
        failed.label().unwrap().to_owned()
    });
    assert!(
        failed.starts_with("Ukrainian was not downloaded."),
        "{failed}"
    );
    assert_eq!(row(&mut stage), "Ukrainian: Not downloaded");

    stage.app.reader.fail_downloads(None);
    stage.act(window, |window, cx| {
        window.click(("get-language", 1usize), cx)
    });
    stage.act(window, |window, cx| window.click("accept-download", cx));
    let mut is_ready = false;
    stage.until("the language", |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            is_ready = window.find(("language", 1usize)).label() == Some("Ukrainian: Ready");
        })
        .unwrap();
        is_ready
    });
    assert_eq!(scan.downloads(), []);

    // Without Tesseract itself, its data is of no use.
    stage.app.reader.uninstall();
    stage.act(window, |window, cx| window.click("check-languages", cx));
    stage.until("the look at the engine", |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("download-missing").is_none()
        })
        .unwrap()
    });
}

/// The window that shows what the camera sees.
fn camera(cx: &mut TestAppContext) -> Option<(Entity<CameraView>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<CameraView>().ok()?, window))
    })
}

/// The camera that the pretended system has at first.
fn test_camera() -> SourceSpec {
    SourceSpec::Camera { id: "test".into() }
}

/// What a camera sees that looks at these codes.
fn scene(texts: &[&str]) -> VideoFrame {
    screens::with_codes(texts).frame
}

impl Stage<'_> {
    fn start_camera(&mut self) -> AnyWindowHandle {
        self.run(SCAN_CAMERA_CODE, json!(null));
        self.until("the camera window", |cx| camera(cx).is_some());
        let (_, window) = camera(self.cx).unwrap();
        self.act(window, |window, _| window.activate_window());
        window
    }

    fn sees(&mut self) {
        self.until("a picture", |cx| {
            camera(cx).is_some_and(|(view, _)| view.read_with(cx, |view, _| view.is_showing()))
        });
    }

    /// Waits until the camera is off.
    fn is_off(&mut self) {
        let media = self.app.services.media.clone();
        self.until("the camera going off", |_| media.open_count() == 0);
    }
}

#[gpui_kit::test]
fn a_code_in_front_of_the_camera_is_read(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let frames = stage.app.screens.feed(&test_camera());
    let window = stage.start_camera();
    // Nothing yet, and it goes on looking.
    frames.send(scene(&[])).unwrap();
    stage.sees();
    assert_eq!(
        stage.label(window, "camera-name").as_deref(),
        Some("Test Camera")
    );
    assert!(stage.label(window, "camera-picture").is_some());
    stage.until("looking at it", |_| frames.is_empty());
    assert!(result(stage.cx).is_none());
    assert_eq!(stage.app.services.media.open_count(), 1);
    // The first one ends it, and what comes after that is not looked at.
    frames.send(scene(&["https://example.org/menu"])).unwrap();
    let (view, window) = stage.read();
    assert!(camera(stage.cx).is_none(), "one window at a time");
    stage.is_off();
    assert_eq!(
        view.read_with(stage.cx, |view, _| view.selected_code()),
        (1, 0)
    );
    let host = stage.label(window, "scan-host");
    assert_eq!(host.as_deref(), Some("example.org"));
    assert_eq!(stage.stills(), 0);
    stage.press(window, "enter");
    assert!(!stage.arrives("https://example.org/menu"));
}

#[gpui_kit::test]
fn a_barcode_in_front_of_the_camera_has_to_be_seen_twice(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let frames = stage.app.screens.feed(&test_camera());
    stage.start_camera();
    let barcode = || screens::with_barcode("ean13").frame;
    frames.send(barcode()).unwrap();
    stage.sees();
    let media = stage.app.services.media.clone();
    // Far more than a look takes.
    for _ in 0..40 {
        stage.cx.executor().advance_clock(Duration::from_millis(50));
        stage.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(result(stage.cx).is_none() && media.open_count() == 1);
    frames.send(barcode()).unwrap();
    let (_, window) = stage.read();
    assert!(stage.label(window, "scan-text").is_some());
    stage.is_off();
}

#[gpui_kit::test]
fn the_camera_ends_with_its_window(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    for how in ["escape", "button", "focus", "hide", "screen"] {
        let window = stage.start_camera();
        stage.sees();
        assert_eq!(stage.app.services.media.open_count(), 1, "{how}");
        match how {
            "escape" => stage.press(window, "escape"),
            "button" => stage.act(window, |window, cx| window.click("close-camera", cx)),
            "focus" => VisualTestContext::from_window(window, stage.cx).deactivate_window(),
            "hide" => stage.app.services.request(Request::HideAll),
            _ => stage.run(SCAN_CODE, json!(null)),
        }
        stage.until(how, |cx| camera(cx).is_none());
        stage.is_off();
    }
    assert_eq!(stage.app.clipboard.puts(), []);
}

#[gpui_kit::test]
fn a_camera_that_does_not_work_says_why(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let error = CaptureError::Busy("the camera".into());
    stage.app.screens.refuse(Some(error.clone()));
    let window = stage.start_camera();
    stage.until("the reason", |cx| {
        let label = cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            (window.try_find("empty-state")).and_then(|it| it.label().map(str::to_owned))
        });
        label.unwrap().is_some()
    });
    assert!(
        stage
            .nothing(window)
            .starts_with("The camera does not work. ")
    );
    stage.app.screens.refuse(None);
    stage.act(window, |window, cx| window.click("camera-again", cx));
    stage.sees();
    // It is unplugged.
    let camera = test_camera();
    (stage.app.screens).end(
        &camera,
        CaptureError::Ended("the camera was unplugged".into()),
    );
    stage.until("the end", |cx| {
        self::camera(cx).is_some_and(|(view, _)| view.read_with(cx, |view, _| !view.is_showing()))
    });
    assert!(stage.nothing(window).contains("unplugged"));
    stage.app.screens.list(Vec::new(), Vec::new());
    stage.press(window, rizzy_deck::mod_key!("r"));
    stage.until("no camera", |cx| {
        let label = cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            (window.try_find("empty-state")).and_then(|it| it.label().map(str::to_owned))
        });
        (label.unwrap()).is_some_and(|label| label.starts_with("No camera found"))
    });
}

#[gpui_kit::test]
fn what_hides_a_camera_is_named(cx: &mut TestAppContext) {
    use rizzy_deck::services::CaptureBackend as _;
    let mut stage = Stage::new(cx);
    let sources = stage.app.screens.sources().sources;
    stage
        .app
        .screens
        .hide_cameras(CaptureError::PermissionDenied {
            what: "/dev/video0".into(),
            hint: "add your user to the `video` group and log in again".into(),
        });
    // The one from the start is not in the list any more.
    let media = stage.app.services.media.clone();
    media.refresh();
    stage.until("the list", |_| media.camera_problem().is_some());
    let window = stage.start_camera();
    stage.until("the reason in the window", |cx| {
        let label = cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            (window.try_find("empty-state")).and_then(|it| it.label().map(str::to_owned))
        });
        (label.unwrap()).is_some_and(|label| label.contains("`video` group"))
    });
    let said = stage.nothing(window);
    assert!(said.starts_with("The camera does not work. "), "{said}");
    // The user has done it.
    stage.app.screens.list(sources, Vec::new());
    stage.act(window, |window, cx| window.click("camera-again", cx));
    stage.sees();
    assert_eq!(media.camera_problem(), None);
}

#[gpui_kit::test]
fn the_camera_does_not_end_what_is_being_read(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let frames = stage.app.screens.feed(&test_camera());
    let reader = stage.app.reader.clone();
    reader.hold(true);
    stage.run(SCAN_TEXT, json!({"delivery": "copy"}));
    stage.until("reading", |_| reader.read().len() == 1);
    let window = stage.start_camera();
    // Several looks, one after the other.
    for _ in 0..3 {
        frames.send(scene(&[])).unwrap();
        stage.sees();
        for _ in 0..10 {
            stage.cx.executor().advance_clock(Duration::from_millis(50));
            stage.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    // Nor does the camera wait for the text.
    frames.send(scene(&["https://example.org/menu"])).unwrap();
    let (_, shown) = stage.read();
    assert_ne!(shown, window);
    stage.press(shown, "escape");
    stage.until("closing", |cx| result(cx).is_none());
    reader.hold(false);
    stage.arrives(READ);
    stage.told("Copied 3 lines");
}

#[gpui_kit::test]
fn another_camera_is_chosen_and_kept(cx: &mut TestAppContext) {
    use rizzy_deck::services::CaptureBackend as _;
    let mut stage = Stage::new(cx);
    let mut sources = stage.app.screens.sources().sources;
    let mut other = sources.last().unwrap().clone();
    other.info.id = "camera:other".into();
    other.info.name = "Other Camera".into();
    other.spec = SourceSpec::Camera { id: "other".into() };
    sources.push(other.clone());
    stage.app.screens.list(sources, Vec::new());
    // Listed first, or the button would come later.
    let changes = stage.app.services.media.subscribe();
    stage.app.services.media.refresh();
    stage.until("the list", |_| changes.try_recv().is_ok());
    let window = stage.start_camera();
    stage.sees();
    let name = stage.label(window, "camera-name");
    assert_eq!(name.as_deref(), Some("Test Camera"));
    stage.press(window, rizzy_deck::mod_key!("l"));
    stage.act(window, |window, cx| {
        for letter in ["o", "t", "h"] {
            window.press(letter, cx);
        }
    });
    stage.press(window, "enter");
    stage.sees();
    let name = stage.label(window, "camera-name");
    assert_eq!(name.as_deref(), Some("Other Camera"));
    assert_eq!(stage.app.screens.opened().last(), Some(&other.spec));
    let media = stage.app.services.media.clone();
    stage.until("the other one going off", |_| media.open_count() == 1);
    stage.press(window, "escape");
    stage.until("closing", |cx| camera(cx).is_none());
    let window = stage.start_camera();
    stage.sees();
    let name = stage.label(window, "camera-name");
    assert_eq!(name.as_deref(), Some("Other Camera"), "the last one");
}

#[gpui_kit::test]
fn what_the_system_reads_itself_needs_no_program(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.app.reader.uninstall();
    stage.app.reader.add_system(&["en", "de"], true);
    let (_, window) = stage.text();
    let about = stage.label(window, "scan-about");
    assert_eq!(about.as_deref(), Some("English \u{b7} Windows"));
    stage.press(window, "escape");
    stage.until("closing", |cx| result(cx).is_none());
    // Without a choice, too.
    stage.set(|scan| scan.languages.clear());
    let (_, window) = stage.text();
    let about = stage.label(window, "scan-about");
    assert_eq!(about.as_deref(), Some("Windows"));
    let found = stage.app.services.report(ServiceId::Scan);
    assert_eq!(found.condition, Condition::Working, "{found:?}");
    stage.press(window, "escape");
    stage.until("closing", |cx| result(cx).is_none());

    // For a language that it does not have, Tesseract is needed first.
    stage.set(|scan| scan.languages = vec!["en".into(), "uk".into()]);
    stage.app.reader.offer(&["uk"]);
    let (page, window) = stage.app.open_page::<ScanPage>(stage.cx);
    stage.act(window, |window, cx| {
        page.update(cx, |page, cx| page.shown(true, window, cx));
    });
    let checked = page.read_with(stage.cx, |page, _| page.languages().clone());
    stage.until("the look at the engines", |cx| {
        checked.read_with(cx, |list, _| list.is_checked())
    });
    let said = stage.label(window, "scan-missing").unwrap();
    assert_eq!(said, "The data to read Ukrainian is not installed.");
    let has_download = |stage: &mut Stage| {
        stage.act(window, |window, _| {
            window.try_find("download-missing").is_some()
        })
    };
    assert!(!has_download(&mut stage));
    let engine = stage.label(window, "scan-engine").unwrap();
    assert_eq!(engine, "Read with Windows, on this computer.");
    stage.app.reader.install(&["en"]);
    checked.update(stage.cx, |list, cx| list.check(cx));
    stage.until("the download", |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("download-missing").is_some()
        })
        .unwrap()
    });
}
