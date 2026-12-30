//! The popup and the page of the clipboard history, over a pretended clipboard and a pretended
//! keyboard.

use deck_clipboard::backend::Selection;
use deck_clipboard::content::{Content, HTML, KDE_SECRET, PNG, URIS};
use deck_clipboard::{Engine, Kind, Passwords};
use deck_hotkeys::{BackendAttempt, BackendKind, BackendStatus, BindingState};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Capslock, Entity, Keystroke, Modifiers,
    ModifiersChangedEvent, PlatformInput, ScrollDelta, TestAppContext, Window, point, px, size,
};
use rizzy_deck::clipboard::{HistoryView, Mode};
use rizzy_deck::mod_key;
use rizzy_deck::pages::clipboard::{ClipboardPage, View};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{ClipboardSettings, Delivery, Request, ServiceError, ServiceId};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "support/menu.rs"]
mod menu;
use menu::Menus;

type Popup = (Entity<HistoryView>, AnyWindowHandle);

fn start(cx: &mut TestAppContext) -> (tempfile::TempDir, Headless, Arc<Engine>) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let engine = app.services.clipboard.engine().unwrap();
    (folder, app, engine)
}

fn copy(app: &Headless, texts: &[&str]) {
    for text in texts {
        app.clipboard.copy(Content::text(*text));
    }
}

/// As a password manager does.
fn copy_secret(app: &Headless, text: &str) {
    let secret = Content::text(text).with(KDE_SECRET, *b"secret");
    (app.clipboard).copy_as(secret, true, None, Selection::Clipboard);
}

fn picture() -> Content {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 4, image::Rgba([200, 30, 60, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    Content::new().with(PNG, png.into_inner())
}

/// The popup, if it is open.
fn popup(cx: &mut TestAppContext) -> Option<Popup> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<HistoryView>().ok()?, window))
    })
}

fn open(app: &Headless, cx: &mut TestAppContext) -> Popup {
    app.services.request(Request::ToggleClipboard);
    settle(cx, "opening the popup", |cx| popup(cx).is_some());
    popup(cx).unwrap()
}

fn act<R>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let result = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap();
    // It may have closed.
    let _ = cx.update_window(window, |_, window, cx| window.render_frame(cx));
    cx.run_until_parked();
    result
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &[&str]) {
    for key in keys {
        act(cx, window, |window, cx| window.press(key, cx));
    }
}

fn typed(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    act(cx, window, |window, cx| window.input(text, cx));
}

/// Presses the keys of these letters, which go to no field.
fn typed_keys(cx: &mut TestAppContext, window: AnyWindowHandle, letters: &[&'static str]) {
    for letter in letters {
        act(cx, window, |window, cx| {
            let mut keystroke = Keystroke::parse(letter).unwrap();
            keystroke.key_char = Some((*letter).to_owned());
            window.dispatch_keystroke(keystroke, cx);
        });
    }
}

/// The texts that are shown, and the current one.
fn shown(cx: &TestAppContext, view: &Entity<HistoryView>) -> (Vec<String>, String) {
    view.read_with(cx, |view, _| {
        let list = view.list();
        let texts = list.rows().iter().map(|entry| entry.text.clone());
        let current = list.entry().map(|entry| entry.text.clone());
        (texts.collect(), current.unwrap_or_default())
    })
}

fn history(engine: &Engine) -> (Vec<String>, Vec<String>) {
    let snapshot = engine.snapshot();
    let texts = |entries: &[Arc<deck_clipboard::Entry>]| {
        entries.iter().map(|entry| entry.text.clone()).collect()
    };
    (texts(&snapshot.pinned), texts(&snapshot.entries))
}

/// Waits until the clipboard has this text.
fn arrives(app: &Headless, text: &str) {
    let until = Instant::now() + Duration::from_secs(20);
    while app.clipboard.paste().plain_text().as_deref() != Some(text) {
        assert!(
            Instant::now() < until,
            "{text:?} did not arrive, but {:?}",
            app.clipboard.paste().plain_text()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn enter_pastes_the_selected_entry_and_closes_the_popup(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["first", "second", "third"]);
    let (view, window) = open(&app, cx);
    assert_eq!(
        shown(cx, &view),
        (
            ["third", "second", "first"].map(String::from).into(),
            "third".into()
        )
    );
    press(cx, window, &["down", "enter"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    arrives(&app, "second");
    settle(cx, "pasting", |_| !app.typed.events().is_empty());
    assert_eq!(history(&engine).1[0], "second", "it was used last");
}

#[gpui_kit::test]
fn shift_enter_only_copies(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["first", "second"]);
    let (_, window) = open(&app, cx);
    press(cx, window, &["down", "shift-enter"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    arrives(&app, "first");
    assert!(app.typed.events().is_empty());
}

#[gpui_kit::test]
fn the_delivery_setting_decides_what_enter_does(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["first", "second"]);
    (app.services.settings)
        .update::<ClipboardSettings>(|settings| settings.delivery = Delivery::Copy)
        .unwrap();
    let (_, window) = open(&app, cx);
    press(cx, window, &["down", "enter"]);
    arrives(&app, "first");
    assert!(app.typed.events().is_empty());
}

#[gpui_kit::test]
fn a_number_picks_an_entry(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["a", "b", "c"]);
    let (_, window) = open(&app, cx);
    press(cx, window, &[mod_key!("9")]);
    assert!(popup(cx).is_some(), "there is no ninth");
    press(cx, window, &[mod_key!("3")]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    arrives(&app, "a");
}

#[gpui_kit::test]
fn an_entry_waits_until_the_modifiers_are_up(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["first", "second"]);
    let (_, window) = open(&app, cx);
    let hold = |cx: &mut TestAppContext, modifiers| {
        act(cx, window, |window, cx| {
            let event = ModifiersChangedEvent {
                modifiers,
                capslock: Capslock::default(),
            };
            window.dispatch_event(PlatformInput::ModifiersChanged(event), cx);
        });
    };
    let main = cx.update(|cx| Modifiers::secondary_key(cx));
    hold(cx, main);
    press(cx, window, &[mod_key!("2")]);
    assert!(popup(cx).is_some(), "Ctrl is still down");
    hold(cx, Modifiers::default());
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    arrives(&app, "first");
}

#[gpui_kit::test]
fn typing_searches_and_the_next_popup_starts_empty(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["the recipe", "an invoice", "a letter"]);
    let (view, window) = open(&app, cx);
    typed(cx, window, "invo");
    assert_eq!(shown(cx, &view).0, ["an invoice"]);
    // The caret is at the end of the text, so there is nothing for the field to delete.
    press(cx, window, &["delete"]);
    assert!(shown(cx, &view).0.is_empty());
    press(cx, window, &["escape"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    let (view, _) = open(&app, cx);
    assert_eq!(shown(cx, &view).0, ["a letter", "the recipe"]);
}

#[gpui_kit::test]
fn entries_are_pinned_moved_and_removed_with_keys(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["a", "b", "c"]);
    let (view, window) = open(&app, cx);
    press(cx, window, &[mod_key!("p")]);
    settle(cx, "pinning", |cx| shown(cx, &view).0[0] == "c");
    assert_eq!(history(&engine).0, ["c"]);
    // The next of the others, which is "b".
    press(cx, window, &["down", mod_key!("p")]);
    settle(cx, "pinning", |_| history(&engine).0.len() == 2);
    let before = history(&engine).0;
    settle(cx, "showing it", |cx| shown(cx, &view).0[..2] == before);
    let current = shown(cx, &view).1;
    assert_eq!(current, "b", "it is followed to where it went");
    let by = if before[0] == current {
        "alt-down"
    } else {
        "alt-up"
    };
    press(cx, window, &[by]);
    let mut turned = before.clone();
    turned.reverse();
    assert_eq!(history(&engine).0, turned);
    press(cx, window, &["delete"]);
    assert_eq!(history(&engine).0.len(), 1);
    press(cx, window, &[mod_key!("z")]);
    assert_eq!(history(&engine).0, turned);
}

#[gpui_kit::test]
fn several_entries_are_merged_and_pasted_as_one(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["one", "two", "three"]);
    let (_, window) = open(&app, cx);
    press(cx, window, &["shift-down", mod_key!("m")]);
    assert_eq!(history(&engine).1[0], "three\ntwo");
    press(cx, window, &["escape"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    let (_, window) = open(&app, cx);
    press(cx, window, &["down", "shift-down", "shift-down", "enter"]);
    arrives(&app, "three\ntwo\none");
}

#[gpui_kit::test]
fn the_actions_have_ways_to_change_the_text(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    let formatted = Content::text("Hello there").with(HTML, *b"<b>Hello there</b>");
    app.clipboard.copy(formatted);
    let (_, window) = open(&app, cx);
    press(cx, window, &[mod_key!("k")]);
    act(cx, window, |window, _| {
        assert_eq!(window.find("clipboard-menu").focused(), Some(true));
    });
    press(cx, window, &["escape"]);
    act(cx, window, |window, _| {
        assert!(window.try_find("clipboard-menu").is_none());
    });
    // The first of the ways is plain text.
    press(cx, window, &[mod_key!("l"), "enter"]);
    arrives(&app, "Hello there");
    settle(cx, "delivering", |_| {
        app.clipboard.paste().get(HTML).is_none()
    });
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    let (_, window) = open(&app, cx);
    press(cx, window, &[mod_key!("l"), "down", "down", "enter"]);
    arrives(&app, "HELLO THERE");
}

#[gpui_kit::test]
fn a_text_and_its_note_can_be_edited(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["teh word"]);
    let (view, window) = open(&app, cx);
    press(cx, window, &[mod_key!("e"), mod_key!("a")]);
    typed(cx, window, "the word");
    press(cx, window, &[mod_key!("enter")]);
    assert_eq!(history(&engine).1, ["the word"]);
    press(cx, window, &[mod_key!("t")]);
    typed(cx, window, "spelling");
    press(cx, window, &["enter"]);
    assert_eq!(engine.snapshot().entries[0].note, "spelling");
    press(cx, window, &[mod_key!("t")]);
    typed(cx, window, "not kept");
    press(cx, window, &["escape"]);
    assert_eq!(engine.snapshot().entries[0].note, "spelling");
    assert!(popup(cx).is_some(), "Escape closed the editor alone");
    typed(cx, window, "spell");
    assert_eq!(shown(cx, &view).0, ["the word"], "notes are searched");
}

#[gpui_kit::test]
fn a_kind_can_be_shown_alone(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["plain", "https://example.com", "#ff8800"]);
    app.clipboard.copy(picture());
    let files = "file:///tmp/a%20b.txt\r\nfile:///tmp/c.txt\r\n";
    (app.clipboard).copy(Content::new().with(URIS, files.as_bytes().to_vec()));
    let (view, window) = open(&app, cx);
    let kinds = |cx: &TestAppContext| {
        view.read_with(cx, |view, _| {
            let rows = view.list().rows().iter();
            rows.map(|entry| entry.kind).collect::<Vec<_>>()
        })
    };
    for kind in Kind::ALL {
        press(cx, window, &[mod_key!("i")]);
        assert_eq!(kinds(cx), [kind]);
    }
    press(cx, window, &[mod_key!("shift-i")]);
    assert_eq!(kinds(cx), [Kind::Files]);
    press(cx, window, &[mod_key!("i"), mod_key!("i")]);
    assert_eq!(kinds(cx).len(), 5);
    // From the list of actions, by its first letter.
    press(cx, window, &[mod_key!("k"), mod_key!("shift-f")]);
    typed_keys(cx, window, &["l"]);
    press(cx, window, &["enter"]);
    assert_eq!(kinds(cx), [Kind::Link]);
    act(cx, window, |window, cx| window.click("clipboard-kinds", cx));
    act(cx, window, |window, cx| {
        window.click(("clipboard-action", 3usize), cx);
    });
    assert_eq!(kinds(cx), [Kind::Image]);
    settle(cx, "reading the picture", |cx| {
        act(cx, window, |window, _| {
            window.try_find("preview-image").is_some()
        })
    });
    // The keys still go to the search field.
    typed(cx, window, "zzz");
    assert!(kinds(cx).is_empty());
}

#[gpui_kit::test]
fn a_link_opens_in_the_browser(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["www.example.com"]);
    let (_, window) = open(&app, cx);
    press(cx, window, &[mod_key!("o")]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    assert!(app.opened.list()[0].contains("https://www.example.com"));
}

/// What the footer says about it is read and spoken, and the user did not ask to see the password.
#[gpui_kit::test]
fn a_link_that_does_not_open_is_not_shown(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    app.opened.refuse();
    copy(&app, &["https://me:hunter2@example.com"]);
    let (_, window) = open(&app, cx);
    press(cx, window, &[mod_key!("o")]);
    act(cx, window, |window, _| {
        let notice = window.find("clipboard-message");
        let said = notice.label().unwrap_or_default();
        assert_eq!(said, "The link could not be opened: nothing opens it.");
    });
    assert!(popup(cx).is_some());
}

#[gpui_kit::test]
fn unwanted_secrets_and_what_is_copied_during_a_pause_are_not_there(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    (app.services.settings)
        .update::<ClipboardSettings>(|settings| settings.passwords = Passwords::Never)
        .unwrap();
    settle(cx, "the setting", |_| {
        engine.config().passwords == Passwords::Never
    });
    copy(&app, &["kept"]);
    copy_secret(&app, "hunter2");
    let (view, window) = open(&app, cx);
    // Until it is resumed.
    press(cx, window, &[mod_key!("shift-p"), "enter"]);
    assert!(engine.status().paused.is_some());
    copy(&app, &["private"]);
    assert_eq!(shown(cx, &view).0, ["kept"]);
    press(cx, window, &[mod_key!("shift-p")]);
    copy(&app, &["public"]);
    settle(cx, "recording", |cx| {
        shown(cx, &view).0 == ["public", "kept"]
    });
}

#[gpui_kit::test]
fn clearing_asks_first_and_keeps_what_is_pinned(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["pinned", "a", "b"]);
    let id = engine.snapshot().entries[2].id;
    engine.set_pinned(&[id], true);
    let (_, window) = open(&app, cx);
    press(cx, window, &[mod_key!("shift-delete"), "escape", "escape"]);
    assert_eq!(history(&engine).1.len(), 2);
    press(cx, window, &[mod_key!("shift-delete"), "enter"]);
    assert_eq!(history(&engine), (vec!["pinned".into()], vec![]));
}

#[gpui_kit::test]
fn commands_and_the_shortcut_open_and_paste(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["older", "newer"]);
    let binding = "command:clipboard.history";
    assert!((app.keys).wait_for(|bound| bound.iter().any(|spec| spec.id == binding)));
    app.keys.press(binding);
    settle(cx, "opening the popup", |cx| popup(cx).is_some());
    app.keys.press(binding);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    let previous = deck_core::command::Invocation::new("clipboard.paste_previous");
    app.services.commands.invoke(&previous).unwrap();
    cx.run_until_parked();
    settle(cx, "pasting", |_| !app.typed.events().is_empty());
    arrives(&app, "older");
}

#[gpui_kit::test]
fn the_page_copies_without_closing_anything(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["a", "b"]);
    let (page, window) = app.open_page::<ClipboardPage>(cx);
    let view = page.read_with(cx, |page, _| page.history().clone());
    act(cx, window, |window, cx| window.click(("entry", 1usize), cx));
    assert_eq!(shown(cx, &view).1, "a");
    press(cx, window, &["enter"]);
    arrives(&app, "a");
    assert!(app.typed.events().is_empty());
    act(cx, window, |window, _| {
        assert!(window.try_find("clipboard-message").is_some());
    });
    // Escape takes the search back, and leaves the page alone.
    press(cx, window, &[mod_key!("f")]);
    typed(cx, window, "b");
    assert_eq!(shown(cx, &view).0, ["b"]);
    press(cx, window, &["escape"]);
    assert_eq!(shown(cx, &view).0.len(), 2);
}

#[gpui_kit::test]
fn pinned_entries_survive_an_export_and_an_import(cx: &mut TestAppContext) {
    let (folder, app, engine) = start(cx);
    copy(&app, &["keep me", "not me"]);
    let id = engine.snapshot().entries[1].id;
    engine.set_pinned(&[id], true);
    let (_, window) = app.open_page::<ClipboardPage>(cx);
    let file = folder.path().join("pins.json");
    act(cx, window, |window, cx| window.click("export-pins", cx));
    cx.simulate_new_path_selection(|_| Some(file.clone()));
    settle(cx, "exporting", |_| file.exists());
    engine.clear(true).unwrap();
    cx.run_until_parked();
    act(cx, window, |window, cx| window.click("import-pins", cx));
    cx.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
    settle(cx, "importing", |_| !history(&engine).0.is_empty());
    assert_eq!(history(&engine), (vec!["keep me".into()], vec![]));
}

#[gpui_kit::test]
fn the_page_says_when_the_desktop_has_the_keys(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    let (page, window) = app.open_page::<ClipboardPage>(cx);
    act(cx, window, |window, _| {
        assert!(window.try_find("shortcut-notice").is_none());
    });
    app.keys.report(|status| {
        status.backends = vec![BackendStatus {
            backend: BackendKind::Portal,
            available: true,
            message: String::new(),
        }];
        for binding in &mut status.bindings {
            if binding.id == "command:clipboard.history" {
                binding.state = BindingState::Failed;
                binding.attempts = vec![BackendAttempt {
                    backend: BackendKind::Portal,
                    state: BindingState::Failed,
                    message: "The desktop gave it no keys. Set them there.".into(),
                }];
            }
        }
    });
    settle(cx, "the notice", |cx| {
        act(cx, window, |window, _| {
            window.try_find("shortcut-notice").is_some()
        })
    });
    act(cx, window, |window, cx| window.click("other-keys", cx));
    act(cx, window, |window, _| {
        assert!(window.try_find("clipboard-shortcut").is_some());
    });
    page.update(cx, |page, cx| page.open(View::History, cx));
}

#[gpui_kit::test]
fn a_history_that_cannot_run_says_why(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    // A file where the folder should be.
    let data = app.services.paths.data_dir.clone();
    std::fs::write(data.join("clipboard"), "in the way").unwrap();
    let backends = app.backends();
    app.run(backends).unwrap();
    app.install(cx);
    assert!(app.services.clipboard.engine().is_err());
    let (_, window) = open(&app, cx);
    act(cx, window, |window, _| window.find("restart"));
    press(cx, window, &["escape"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
}

/// How long it takes from asking for the popup with a long history to its first frame, without what
/// the graphics card and the compositor do.
#[gpui_kit::test]
fn ten_thousand_entries_open_quickly(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    (app.services.settings)
        .update::<ClipboardSettings>(|settings| settings.max_entries = 20_000)
        .unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while engine.config().limits.entries != 20_000 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    for index in 0..10_000 {
        let text = format!("Entry number {index} with a few more words, as people copy them");
        engine.add(Content::text(text), None).unwrap();
    }
    let started = Instant::now();
    let mut view = None;
    let window = cx.open_window(size(px(860.0), px(540.0)), |window, cx| {
        let history = cx.new(|cx| HistoryView::new(Mode::Popup, window, cx));
        view = Some(history.clone());
        Root::new(history, window, cx)
    });
    let window: AnyWindowHandle = window.into();
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    let first = started.elapsed();
    let started = Instant::now();
    let view = view.unwrap();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.set_query("number 77", window, cx));
        window.render_frame(cx);
    })
    .unwrap();
    let typed = started.elapsed();
    settle(cx, "searching", |cx| shown(cx, &view).0.len() < 10_000);
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    println!(
        "10,000 entries: first frame after {first:?}; a letter keeps the window for {typed:?}, and \
         what it finds is there after {:?}",
        started.elapsed()
    );
    assert!(first < Duration::from_secs(5), "{first:?}");
}

#[gpui_kit::test]
fn the_keys_of_the_actions_work_while_they_are_shown(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["a", "b"]);
    let (_, window) = open(&app, cx);
    let menu_is_open = |cx: &mut TestAppContext| {
        act(cx, window, |window, _| {
            window.try_find("clipboard-menu").is_some()
        })
    };
    press(cx, window, &[mod_key!("k")]);
    assert!(menu_is_open(cx));
    press(cx, window, &[mod_key!("p")]);
    assert_eq!(history(&engine).0, ["b"]);
    assert!(!menu_is_open(cx));
    press(cx, window, &[mod_key!("k"), "delete"]);
    assert!(history(&engine).0.is_empty());
    press(cx, window, &[mod_key!("z")]);
    // In the ways to change the text these keys mean nothing.
    press(cx, window, &[mod_key!("k"), mod_key!("l"), mod_key!("p")]);
    assert_eq!(history(&engine).0, ["b"]);
    assert!(menu_is_open(cx));
    // The letters find an action: "UPPERCASE", and not "URL-Encoded".
    typed_keys(cx, window, &["u", "p"]);
    press(cx, window, &["enter"]);
    arrives(&app, "A");
}

#[gpui_kit::test]
fn a_long_text_is_scrolled_with_the_keys_and_to_what_was_found(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    let mut long: String = (0..400)
        .map(|line| format!("line {line} of many\n"))
        .collect();
    long.push_str("and the needle at the end");
    copy(&app, &[&long, "short"]);
    let (view, window) = open(&app, cx);
    let offset = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.preview_offset());
    press(cx, window, &["alt-pagedown"]);
    assert_eq!(offset(cx), px(0.0));
    press(cx, window, &["down"]);
    assert_eq!(offset(cx), px(0.0));
    press(cx, window, &["alt-pagedown"]);
    let first = offset(cx);
    assert!(first < px(-100.0), "{first:?}");
    press(cx, window, &[mod_key!("k"), "alt-pagedown"]);
    assert!(offset(cx) < first);
    press(cx, window, &["alt-pageup", "alt-pageup", "alt-pageup"]);
    assert_eq!(offset(cx), px(0.0));

    typed(cx, window, "needle");
    act(cx, window, |_, _| ());
    assert!(offset(cx) < px(-6000.0), "{:?}", offset(cx));
    press(cx, window, &[mod_key!("a")]);
    typed(cx, window, "many");
    act(cx, window, |_, _| ());
    assert_eq!(offset(cx), px(0.0));
}

#[gpui_kit::test]
fn enter_takes_what_a_running_search_will_find(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    let (config, mut more) = (engine.config(), engine.config());
    more.limits.entries = 10_000;
    engine.configure(more).unwrap();
    for index in 0..3500 {
        engine
            .add(Content::text(format!("entry {index}")), None)
            .unwrap();
    }
    assert!(config.limits.entries < 3500);
    let (_, window) = open(&app, cx);
    // Without waiting in between, so that the search in the background has no time.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.input("entry 1234", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| window.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    arrives(&app, "entry 1234");
}

/// The rows are still those of the search before, and the actions are for what was clicked.
#[gpui_kit::test]
fn a_right_click_during_a_search_is_about_the_entry_that_was_clicked(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    let mut more = engine.config();
    more.limits.entries = 10_000;
    engine.configure(more).unwrap();
    for index in 0..3500 {
        engine
            .add(Content::text(format!("entry {index}")), None)
            .unwrap();
    }
    // The search shows the newest first: "entry 3499", "entry 3498", "entry 3497" and so on.
    let click = |cx: &mut TestAppContext, query: &str| {
        let (view, window) = open(&app, cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.input(query, cx);
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            window.right_click(("entry", 2usize), cx);
        })
        .unwrap();
        // Before the search in the background can end by itself.
        let current = shown(cx, &view).1;
        let has_menu = has_menu(cx, window);
        press(cx, window, &["escape"]);
        if has_menu {
            press(cx, window, &["escape"]);
        }
        settle(cx, "closing the popup", |cx| popup(cx).is_none());
        (current, has_menu)
    };
    assert_eq!(click(cx, "entry 3497"), ("entry 3497".to_owned(), true));
    // It is not among what is found, so there is nothing to act on.
    assert!(!click(cx, "entry 1234").1);
}

#[gpui_kit::test]
fn an_undo_and_the_editor_have_their_keys_in_the_footer(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["a"]);
    let rich = Content::text("rich").with(HTML, *b"<b>rich</b>");
    app.clipboard.copy(rich);
    let (_, window) = open(&app, cx);
    press(cx, window, &["delete"]);
    act(cx, window, |window, cx| window.click("undo-removal", cx));
    assert_eq!(history(&engine).1, ["rich", "a"]);
    press(cx, window, &[mod_key!("e")]);
    act(cx, window, |window, _| {
        assert!(window.try_find("clipboard-actions").is_none());
        assert!(window.try_find("cancel-edit").is_some());
    });
    typed(cx, window, "er");
    act(cx, window, |window, cx| window.click("save-edit", cx));
    let entry = engine.snapshot().entries[0].clone();
    assert!(!entry.is_formatted());
}

#[gpui_kit::test]
fn on_the_page_the_palette_keeps_its_keys(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["a"]);
    let (page, window) = app.open_page::<ClipboardPage>(cx);
    let view = page.read_with(cx, |page, _| page.history().clone());
    act(cx, window, |window, cx| {
        view.update(cx, |view, cx| view.focus(window, cx));
    });
    let has_menu = |cx: &mut TestAppContext| {
        act(cx, window, |window, _| {
            window.try_find("clipboard-menu").is_some()
        })
    };
    press(cx, window, &[mod_key!("k")]);
    assert!(!has_menu(cx));
    press(cx, window, &[mod_key!(".")]);
    assert!(has_menu(cx));
    press(cx, window, &[mod_key!(".")]);
    assert!(!has_menu(cx));
    // From the search field, too, where the Kit has a use for them.
    press(cx, window, &[mod_key!("f"), mod_key!(".")]);
    assert!(has_menu(cx));
}

#[gpui_kit::test]
fn a_color_is_pasted_in_another_notation(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["rgba(17, 17, 19, 0.5)"]);
    let (_, window) = open(&app, cx);
    press(cx, window, &[mod_key!("l"), "enter"]);
    arrives(&app, "#11111380");
}

#[gpui_kit::test]
fn a_filter_that_hides_the_result_can_be_taken_away(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["https://example.com", "zebra"]);
    let (view, window) = open(&app, cx);
    press(cx, window, &[mod_key!("i"), mod_key!("i")]);
    typed(cx, window, "zebra");
    assert!(shown(cx, &view).0.is_empty());
    act(cx, window, |window, cx| window.click("all-kinds", cx));
    assert_eq!(shown(cx, &view).0, ["zebra"]);
}

#[gpui_kit::test]
fn ignored_apps_are_edited_on_the_page(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut backends = app.backends();
    backends.windows = Some(Arc::new(|| {
        Err(ServiceError::unavailable(
            ServiceId::Windows,
            "the desktop does not tell",
        ))
    }));
    app.run(backends).unwrap();
    app.install(cx);
    let engine = app.services.clipboard.engine().unwrap();
    engine
        .add(Content::text("a"), Some("Signal".into()))
        .unwrap();
    let (page, window) = app.open_page::<ClipboardPage>(cx);
    act(cx, window, |window, _| window.find("apps-notice"));
    act(cx, window, |window, cx| window.click("close-notice", cx));
    act(cx, window, |window, _| {
        assert!(window.try_find("apps-notice").is_none());
    });
    page.update(cx, |page, cx| page.open(View::Settings, cx));
    let to_end = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
    act(cx, window, |window, cx| {
        window.scroll("clipboard-settings", to_end, cx)
    });
    act(cx, window, |window, cx| window.click("edit-apps", cx));
    act(cx, window, |window, cx| {
        window.scroll("clipboard-settings", to_end, cx)
    });
    act(cx, window, |window, cx| {
        window.click(("suggested-app", 0usize), cx);
    });
    let ignored = app
        .services
        .settings
        .get::<ClipboardSettings>()
        .ignored_apps;
    assert_eq!(ignored.last().map(String::as_str), Some("Signal"));
    act(cx, window, |window, _| {
        assert!(window.try_find(("suggested-app", 0usize)).is_none());
    });
}

/// A right click anywhere in a row of the settings, not only on what is at its right.
#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_setting(cx: &mut TestAppContext) {
    let (_folder, app, _engine) = start(cx);
    let (page, window) = app.open_page::<ClipboardPage>(cx);
    page.update(cx, |page, cx| page.open(View::Settings, cx));
    cx.simulate_window_resize(window, size(px(1080.0), px(2400.0)));
    let menus = Menus(window);
    let settings = || app.services.settings.get::<ClipboardSettings>();
    let before = settings().keep_images;
    menus.check_none(cx, "clipboard-setting-keep_images");
    app.services
        .settings
        .update::<ClipboardSettings>(|clipboard| clipboard.keep_images = !before)
        .unwrap();
    let reset = ["Reset to default"];
    menus.check(cx, "clipboard-setting-keep_images", &reset);
    menus.take(cx, "clipboard-setting-keep_images", reset[0]);
    assert_eq!(settings().keep_images, before);

    let of_shortcut = ["Change shortcut", "Remove shortcut"];
    menus.check(cx, "clipboard-shortcut", &of_shortcut);
    menus.take(cx, "clipboard-shortcut", of_shortcut[1]);
    menus.check(cx, "clipboard-shortcut", &["Record shortcut"]);
}

/// What a screen reader is told about a row.
fn label(cx: &mut TestAppContext, window: AnyWindowHandle, row: usize) -> String {
    act(cx, window, |window, _| {
        let row = window.find(("entry", row));
        row.label().unwrap_or_default().to_owned()
    })
}

fn has_menu(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
    act(cx, window, |window, _| {
        window.try_find("clipboard-menu").is_some()
    })
}

fn right_click(cx: &mut TestAppContext, window: AnyWindowHandle, row: usize) {
    act(cx, window, |window, cx| {
        window.right_click(("entry", row), cx);
    });
}

#[gpui_kit::test]
fn a_right_click_opens_the_actions_of_an_entry_at_the_pointer(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["a", "b", "c"]);
    let (view, window) = open(&app, cx);
    let before = app.clipboard.puts().len();
    right_click(cx, window, 1);
    assert_eq!(shown(cx, &view).1, "b", "it is selected");
    assert!(has_menu(cx, window) && popup(cx).is_some());
    act(cx, window, |window, _| {
        let (row, menu) = (
            window.find(("entry", 1usize)),
            window.find("clipboard-menu"),
        );
        assert_eq!(menu.focused(), Some(true));
        let (at, place) = (row.bounds().center(), menu.bounds());
        assert_eq!(place.left(), at.x);
        let whole = window.viewport_size();
        assert!(
            place.top() > px(0.0) && place.bottom() < whole.height,
            "{place:?}"
        );
    });
    // Escape closes it, and not the popup.
    press(cx, window, &["escape"]);
    assert!(!has_menu(cx, window) && popup(cx).is_some());
    // So does a click elsewhere, and a right click on another entry opens its actions.
    right_click(cx, window, 1);
    right_click(cx, window, 0);
    assert_eq!(shown(cx, &view).1, "c");
    assert!(has_menu(cx, window));
    act(cx, window, |window, cx| {
        window.click_at("clipboard-search", point(px(5.0), px(5.0)), cx);
    });
    assert!(!has_menu(cx, window));
    assert_eq!(app.clipboard.puts().len(), before, "nothing was copied");
    assert!(app.typed.events().is_empty());

    // The keys work in it: the ones that are shown, and going to an action.
    right_click(cx, window, 2);
    press(cx, window, &[mod_key!("p")]);
    assert_eq!(history(&engine).0, ["a"]);
    assert!(!has_menu(cx, window));
    right_click(cx, window, 1);
    press(cx, window, &[mod_key!("l")]);
    assert!(has_menu(cx, window), "the ways to change the text");
    press(cx, window, &["escape"]);
    assert!(has_menu(cx, window), "back to the actions");
    press(cx, window, &["down", "enter"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    arrives(&app, "c");
}

#[gpui_kit::test]
fn a_right_click_works_on_the_page_and_keeps_what_is_marked(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["a", "b", "c"]);
    let (page, window) = app.open_page::<ClipboardPage>(cx);
    let view = page.read_with(cx, |page, _| page.history().clone());
    right_click(cx, window, 2);
    assert_eq!(shown(cx, &view).1, "a");
    assert!(has_menu(cx, window));
    press(cx, window, &["delete"]);
    assert_eq!(history(&engine).1, ["c", "b"]);
    assert!(!has_menu(cx, window));

    act(cx, window, |window, cx| window.click(("entry", 0usize), cx));
    press(cx, window, &["shift-down"]);
    right_click(cx, window, 0);
    press(cx, window, &[mod_key!("p")]);
    assert_eq!(history(&engine).0.len(), 2, "for both of them");
}

#[gpui_kit::test]
fn a_password_is_hidden_until_the_user_asks_for_it(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["plain"]);
    copy_secret(&app, "hunter2");
    let (view, window) = open(&app, cx);
    let is_shown = |cx: &mut TestAppContext| {
        let label = label(cx, window, 0);
        assert!(label.starts_with("Password"), "{label}");
        let is_shown = label.contains("hunter2");
        assert_eq!(!is_shown, label.contains("hidden"), "{label}");
        let texts = view.read_with(cx, |view, _| view.readable());
        assert_eq!(texts.iter().any(|text| text.contains("hunter2")), is_shown);
        is_shown
    };
    assert!(!is_shown(cx));
    // From the actions, and with the keys that they show.
    right_click(cx, window, 0);
    assert!(!is_shown(cx));
    press(cx, window, &[mod_key!("r")]);
    assert!(is_shown(cx));
    press(cx, window, &[mod_key!("r")]);
    assert!(!is_shown(cx));
    // Going on hides it.
    press(cx, window, &[mod_key!("r")]);
    assert!(is_shown(cx));
    press(cx, window, &["down"]);
    assert!(!is_shown(cx));
    press(cx, window, &["up"]);
    assert!(!is_shown(cx));
    // So does marking everything.
    press(cx, window, &[mod_key!("r")]);
    assert!(is_shown(cx));
    press(cx, window, &[mod_key!("a")]);
    assert!(!is_shown(cx));
    press(cx, window, &["down", "up"]);
    // So does the end of the window.
    press(cx, window, &[mod_key!("r"), "escape"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    let (view, window) = open(&app, cx);
    assert!(!label(cx, window, 0).contains("hunter2"));
    // No search finds it, and it cannot be edited.
    typed(cx, window, "hunter2");
    assert!(shown(cx, &view).0.is_empty());
    press(cx, window, &[mod_key!("a")]);
    typed(cx, window, "plain");
    assert_eq!(shown(cx, &view).0, ["plain"]);
    press(cx, window, &[mod_key!("a"), "backspace", mod_key!("e")]);
    act(cx, window, |window, _| {
        assert!(window.try_find("cancel-edit").is_none());
    });
    // It is pasted as it is, and marked for others.
    let before = app.clipboard.puts().len();
    press(cx, window, &["enter"]);
    settle(cx, "pasting", |_| app.clipboard.puts().len() > before);
    arrives(&app, "hunter2");
    assert!(app.clipboard.puts().last().unwrap().passing);
    engine.flush();
    let data = app.services.paths.data_dir.join("clipboard/index.json");
    let saved = std::fs::read_to_string(data).unwrap();
    assert!(saved.contains("plain") && !saved.contains("hunter2"));
}

#[gpui_kit::test]
fn a_changed_password_is_still_marked(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy_secret(&app, "hunter2");
    copy(&app, &["plain"]);
    let (_, window) = open(&app, cx);
    // UPPERCASE, and then together with another entry.
    press(
        cx,
        window,
        &["down", mod_key!("l"), "down", "down", "enter"],
    );
    arrives(&app, "HUNTER2");
    assert!(app.clipboard.puts().last().unwrap().passing);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    let (_, window) = open(&app, cx);
    press(cx, window, &["shift-down", "enter"]);
    settle(cx, "pasting both", |_| {
        let text = app.clipboard.paste().plain_text().unwrap_or_default();
        text.contains("hunter2") && text.contains("plain")
    });
    assert!(app.clipboard.puts().last().unwrap().passing);
}

#[gpui_kit::test]
fn sensitive_parts_of_a_text_are_hidden_and_pasted(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy(&app, &["write to maria@example.com soon"]);
    let (view, window) = open(&app, cx);
    let texts = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.readable());
    let is_clear = |texts: &[String]| texts.iter().all(|text| text.contains("maria@example.com"));
    let is_hidden = |texts: &[String]| {
        (texts.iter()).all(|text| text.contains("write to m•••••@•••••.com soon"))
    };
    let all = texts(cx);
    assert!(all.len() == 2 && is_hidden(&all), "{all:?}");
    assert!(label(cx, window, 0).contains("m•••••@•••••.com"));
    // The user knows the address and finds it, but it is not shown for that.
    typed(cx, window, "maria");
    assert_eq!(shown(cx, &view).0.len(), 1);
    assert!(is_hidden(&texts(cx)));
    assert!(!label(cx, window, 0).contains("maria"));
    press(cx, window, &[mod_key!("r")]);
    assert!(is_clear(&texts(cx)));
    press(cx, window, &[mod_key!("r")]);
    assert!(is_hidden(&texts(cx)));

    // The setting applies at once, and only to these.
    copy_secret(&app, "hunter2");
    (app.services.settings)
        .update::<ClipboardSettings>(|settings| settings.hide_sensitive = false)
        .unwrap();
    settle(cx, "showing it", |cx| {
        is_clear(&view.read_with(cx, |view, _| view.readable()))
    });
    press(cx, window, &[mod_key!("a"), "backspace"]);
    assert!(!texts(cx).iter().any(|text| text.contains("hunter2")));
    typed(cx, window, "maria");
    press(cx, window, &["enter"]);
    arrives(&app, "write to maria@example.com soon");
}

#[gpui_kit::test]
fn leaving_the_page_hides_a_password_again(cx: &mut TestAppContext) {
    let (_folder, app, _) = start(cx);
    copy_secret(&app, "hunter2");
    let (page, window) = app.open_page::<ClipboardPage>(cx);
    act(cx, window, |window, cx| window.click(("entry", 0usize), cx));
    press(cx, window, &[mod_key!("r")]);
    assert!(label(cx, window, 0).contains("hunter2"));
    page.update(cx, |page, cx| page.open(View::Settings, cx));
    page.update(cx, |page, cx| page.open(View::History, cx));
    assert!(!label(cx, window, 0).contains("hunter2"));
}

#[gpui_kit::test]
fn a_damaged_file_is_deleted_only_when_the_user_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let dir = app.services.paths.data_dir.join("clipboard");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.json"), "{\"version\":2,\"hunter2").unwrap();
    let backends = app.backends();
    app.run(backends).unwrap();
    app.install(cx);
    copy(&app, &["new"]);
    let engine = app.services.clipboard.engine().unwrap();
    let is_reported = || {
        let problems = app.services.diagnostics.of(ServiceId::Clipboard);
        problems.iter().any(|problem| problem.kept_file().is_some())
    };
    assert!(engine.has_damaged_index() && is_reported());

    let (page, window) = app.open_page::<ClipboardPage>(cx);
    page.update(cx, |page, cx| page.open(View::Settings, cx));
    let to_end = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
    let ask = |cx: &mut TestAppContext| {
        act(cx, window, |window, cx| {
            window.scroll("clipboard-settings", to_end, cx)
        });
        act(cx, window, |window, cx| window.click("delete-damaged", cx));
    };
    ask(cx);
    press(cx, window, &["escape"]);
    assert!(engine.has_damaged_index());
    ask(cx);
    act(cx, window, |window, cx| window.click("ok", cx));
    settle(cx, "deleting it", |_| {
        !engine.has_damaged_index() && !is_reported()
    });
    settle(cx, "taking the row away", |cx| {
        act(cx, window, |window, _| {
            window.try_find("delete-damaged").is_none()
        })
    });
    assert_eq!(history(&engine).1, ["new"]);
}

#[gpui_kit::test]
fn the_keyboard_opens_the_actions_of_the_selected_entry(cx: &mut TestAppContext) {
    let (_folder, app, _engine) = start(cx);
    copy(&app, &["a", "b"]);
    let (view, window) = open(&app, cx);
    press(cx, window, &["down"]);
    for key in ["shift-f10", "menu"] {
        press(cx, window, &[key]);
        assert!(has_menu(cx, window), "{key}");
        assert_eq!(shown(cx, &view).1, "a");
        press(cx, window, &["escape"]);
        assert!(!has_menu(cx, window) && popup(cx).is_some(), "{key}");
    }
}
