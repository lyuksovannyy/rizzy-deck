//! The popup and the page of the clipboard history, over a pretended clipboard and a pretended
//! keyboard.

use deck_clipboard::backend::Selection;
use deck_clipboard::content::{Content, HTML, KDE_SECRET, PNG, URIS};
use deck_clipboard::{Engine, HISTORY, Kind};
use deck_hotkeys::{BackendAttempt, BackendKind, BackendStatus, BindingState};
use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Capslock, Entity, Modifiers, ModifiersChangedEvent,
    PlatformInput, TestAppContext, Window, px, size,
};
use rizzy_deck::clipboard::{HistoryView, Mode};
use rizzy_deck::pages::clipboard::{ClipboardPage, View};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{ClipboardSettings, Delivery, Request};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    let tab = &snapshot.tabs[0];
    let texts = |entries: &[Arc<deck_clipboard::Entry>]| {
        entries.iter().map(|entry| entry.text.clone()).collect()
    };
    (texts(&tab.pinned), texts(&tab.entries))
}

/// Waits until the clipboard has this text.
fn arrives(app: &Headless, text: &str) {
    let until = Instant::now() + Duration::from_secs(20);
    while app.clipboard.paste().plain_text().as_deref() != Some(text) {
        assert!(Instant::now() < until, "{text:?} did not arrive");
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
    press(cx, window, &["ctrl-9"]);
    assert!(popup(cx).is_some(), "there is no ninth");
    press(cx, window, &["ctrl-3"]);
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
    hold(cx, Modifiers::control());
    press(cx, window, &["ctrl-2"]);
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
    press(cx, window, &["ctrl-p"]);
    settle(cx, "pinning", |cx| shown(cx, &view).0[0] == "c");
    assert_eq!(history(&engine).0, ["c"]);
    // The next of the others, which is "b".
    press(cx, window, &["down", "ctrl-p"]);
    settle(cx, "pinning", |_| history(&engine).0.len() == 2);
    let before = history(&engine).0;
    settle(cx, "showing it", |cx| shown(cx, &view).0[..2] == before);
    let current = shown(cx, &view).1;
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
    press(cx, window, &["ctrl-z"]);
    assert_eq!(history(&engine).0, turned);
}

#[gpui_kit::test]
fn several_entries_are_merged_and_pasted_as_one(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["one", "two", "three"]);
    let (_, window) = open(&app, cx);
    press(cx, window, &["shift-down", "ctrl-m"]);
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
    press(cx, window, &["ctrl-k"]);
    act(cx, window, |window, _| {
        assert_eq!(window.find("clipboard-menu").focused(), Some(true));
    });
    press(cx, window, &["escape"]);
    act(cx, window, |window, _| {
        assert!(window.try_find("clipboard-menu").is_none());
    });
    // The first of the ways is plain text.
    press(cx, window, &["ctrl-l", "enter"]);
    arrives(&app, "Hello there");
    settle(cx, "delivering", |_| {
        app.clipboard.paste().get(HTML).is_none()
    });
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    let (_, window) = open(&app, cx);
    press(cx, window, &["ctrl-l", "down", "down", "enter"]);
    arrives(&app, "HELLO THERE");
}

#[gpui_kit::test]
fn a_text_and_its_note_can_be_edited(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["teh word"]);
    let (view, window) = open(&app, cx);
    press(cx, window, &["ctrl-e", "ctrl-a"]);
    typed(cx, window, "the word");
    press(cx, window, &["ctrl-enter"]);
    assert_eq!(history(&engine).1, ["the word"]);
    press(cx, window, &["ctrl-t"]);
    typed(cx, window, "spelling");
    press(cx, window, &["enter"]);
    assert_eq!(engine.snapshot().tabs[0].entries[0].note, "spelling");
    press(cx, window, &["ctrl-t"]);
    typed(cx, window, "not kept");
    press(cx, window, &["escape"]);
    assert_eq!(engine.snapshot().tabs[0].entries[0].note, "spelling");
    assert!(popup(cx).is_some(), "Escape closed the editor alone");
    typed(cx, window, "spell");
    assert_eq!(shown(cx, &view).0, ["the word"], "notes are searched");
}

#[gpui_kit::test]
fn tabs_are_made_from_the_popup_and_the_tab_key_changes_them(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["a", "b"]);
    let (view, window) = open(&app, cx);
    // With no other tab, a new one is the only choice.
    press(cx, window, &["ctrl-shift-m", "enter"]);
    typed(cx, window, "Work");
    press(cx, window, &["enter"]);
    assert_eq!(engine.snapshot().tabs.len(), 2);
    assert_eq!(history(&engine).1, ["a"]);
    press(cx, window, &["tab"]);
    assert_eq!(shown(cx, &view).0, ["b"]);
    press(cx, window, &["tab"]);
    assert_eq!(shown(cx, &view).0, ["a"]);
    press(cx, window, &["shift-tab"]);
    assert_eq!(shown(cx, &view).0, ["b"]);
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
        press(cx, window, &["ctrl-f"]);
        assert_eq!(kinds(cx), [kind]);
    }
    press(cx, window, &["ctrl-f"]);
    assert_eq!(kinds(cx).len(), 5);
    act(cx, window, |window, cx| {
        window.within("clipboard-kinds").click(3usize, cx);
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
    press(cx, window, &["ctrl-o"]);
    settle(cx, "closing the popup", |cx| popup(cx).is_none());
    assert!(app.opened.list()[0].contains("https://www.example.com"));
}

#[gpui_kit::test]
fn secrets_and_what_is_copied_during_a_pause_are_not_there(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["kept"]);
    let secret = Content::text("hunter2").with(KDE_SECRET, *b"secret");
    (app.clipboard).copy_as(secret, true, None, Selection::Clipboard);
    let (view, window) = open(&app, cx);
    // Until it is resumed.
    press(cx, window, &["ctrl-shift-p", "enter"]);
    assert!(engine.status().paused.is_some());
    copy(&app, &["private"]);
    assert_eq!(shown(cx, &view).0, ["kept"]);
    press(cx, window, &["ctrl-shift-p"]);
    copy(&app, &["public"]);
    settle(cx, "recording", |cx| {
        shown(cx, &view).0 == ["public", "kept"]
    });
}

#[gpui_kit::test]
fn clearing_asks_first_and_keeps_what_is_pinned(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["pinned", "a", "b"]);
    let id = engine.snapshot().tabs[0].entries[2].id;
    engine.set_pinned(&[id], true);
    let (_, window) = open(&app, cx);
    press(cx, window, &["ctrl-shift-delete", "escape", "escape"]);
    assert_eq!(history(&engine).1.len(), 2);
    press(cx, window, &["ctrl-shift-delete", "enter"]);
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
    press(cx, window, &["ctrl-f"]);
    typed(cx, window, "b");
    assert_eq!(shown(cx, &view).0, ["b"]);
    press(cx, window, &["escape"]);
    assert_eq!(shown(cx, &view).0.len(), 2);
}

#[gpui_kit::test]
fn the_page_adds_renames_and_deletes_tabs(cx: &mut TestAppContext) {
    let (_folder, app, engine) = start(cx);
    copy(&app, &["a"]);
    let (_, window) = app.open_page::<ClipboardPage>(cx);
    act(cx, window, |window, cx| window.click("new-tab", cx));
    press(cx, window, &["enter"]);
    act(cx, window, |window, _| {
        assert!(window.try_find("clipboard-editor-error").is_some());
    });
    typed(cx, window, "Snippets");
    press(cx, window, &["enter"]);
    let names = |engine: &Engine| {
        let tabs = engine.snapshot().tabs;
        tabs.into_iter().map(|tab| tab.name).collect::<Vec<_>>()
    };
    assert_eq!(names(&engine)[1..], ["Snippets"]);
    act(cx, window, |window, cx| window.click("rename-tab", cx));
    press(cx, window, &["ctrl-a"]);
    typed(cx, window, "Addresses");
    press(cx, window, &["enter"]);
    assert_eq!(names(&engine)[1..], ["Addresses"]);
    act(cx, window, |window, cx| window.click("delete-tab", cx));
    act(cx, window, |window, cx| {
        assert!(window.has_active_dialog(cx));
    });
    act(cx, window, |window, cx| window.click("ok", cx));
    settle(cx, "deleting", |_| names(&engine).len() == 1);
}

#[gpui_kit::test]
fn pinned_entries_survive_an_export_and_an_import(cx: &mut TestAppContext) {
    let (folder, app, engine) = start(cx);
    copy(&app, &["keep me", "not me"]);
    let id = engine.snapshot().tabs[0].entries[1].id;
    engine.set_pinned(&[id], true);
    let (_, window) = app.open_page::<ClipboardPage>(cx);
    let file = folder.path().join("pins.json");
    act(cx, window, |window, cx| window.click("export-pins", cx));
    cx.simulate_new_path_selection(|_| Some(file.clone()));
    settle(cx, "exporting", |_| file.exists());
    engine.clear(None, true);
    cx.run_until_parked();
    act(cx, window, |window, cx| window.click("import-pins", cx));
    cx.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
    settle(cx, "importing", |_| !history(&engine).0.is_empty());
    assert_eq!(history(&engine), (vec!["keep me".into()], vec![]));
    assert_eq!(engine.snapshot().tabs[0].id, HISTORY);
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
    println!(
        "10,000 entries: first frame after {first:?}, a search after {:?}",
        started.elapsed()
    );
    assert!(first < Duration::from_secs(5), "{first:?}");
}
