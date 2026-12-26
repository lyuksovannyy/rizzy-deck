//! The emoji picker: its window over the other applications, and its page.

use deck_core::command::{CommandId, Invocation};
use deck_emoji::Catalog;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, Focusable as _, ScrollDelta, TestAppContext,
    VisualTestContext, Window, point, px, size,
};
use rizzy_deck::emoji::EmojiPicker;
use rizzy_deck::mod_key;
use rizzy_deck::pages::emoji::{EmojiPage, STYLE_TEXT, TOGGLE, open_settings};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, Delivery, EmojiSettings, StyleRows};
use std::path::Path;
use std::time::Duration;

#[path = "support/menu.rs"]
mod menu;
use menu::Menus;

/// The services with a delivery that touches nothing but GPUI's clipboard for tests.
fn start(folder: &Path, cx: &mut TestAppContext) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
    let backends = Backends {
        clipboard_history: None,
        ..app.backends()
    };
    app.run(backends).unwrap();
    app.services
        .settings
        .update::<EmojiSettings>(|emoji| emoji.delivery = Delivery::Copy)
        .unwrap();
    app.install(cx);
    app
}

fn popup(cx: &mut TestAppContext) -> Option<(Entity<EmojiPicker>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<EmojiPicker>().ok()?, window))
    })
}

fn invoke(app: &Headless, command: &str) {
    let command = CommandId::new(command);
    let invocation = Invocation::new(command);
    app.services.commands.invoke(&invocation).unwrap();
}

/// Opens the picker as its shortcut does.
fn open(app: &Headless, cx: &mut TestAppContext) -> (Entity<EmojiPicker>, AnyWindowHandle) {
    invoke(app, TOGGLE);
    settle(cx, "opening the picker", |cx| popup(cx).is_some());
    let (picker, window) = popup(cx).unwrap();
    act(window, cx, |_, _| {});
    (picker, window)
}

/// Does something in a window, and draws it before and after.
fn act<R>(
    window: AnyWindowHandle,
    cx: &mut TestAppContext,
    act: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let result = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    // The last key may have closed it.
    let _ = cx.update_window(window, |_, window, cx| window.render_frame(cx));
    cx.run_until_parked();
    result
}

fn press(window: AnyWindowHandle, cx: &mut TestAppContext, keys: &[&str]) {
    for key in keys {
        act(window, cx, |window, cx| window.press(key, cx));
    }
}

fn type_in(window: AnyWindowHandle, cx: &mut TestAppContext, text: &str) {
    act(window, cx, |window, cx| window.input(text, cx));
}

fn chosen(picker: &Entity<EmojiPicker>, cx: &mut TestAppContext) -> String {
    picker.read_with(cx, |picker, _| picker.chosen())
}

fn clipboard(cx: &mut TestAppContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

#[gpui_kit::test]
fn typing_finds_and_enter_delivers_and_closes(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    // The search field has the keyboard at once.
    type_in(window, cx, "tada");
    assert_eq!(chosen(&picker, cx), "🎉");
    press(window, cx, &["enter"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
    assert_eq!(clipboard(cx).as_deref(), Some("🎉"));
    assert_eq!(app.services.emoji.usage().recent(5), ["🎉"]);

    // Now it comes first, before the categories.
    let (picker, window) = open(&app, cx);
    let sections = picker.read_with(cx, |picker, _| picker.sections());
    assert_eq!(sections[0].0, "Recently used");
    assert_eq!(chosen(&picker, cx), "🎉");
    press(window, cx, &["escape"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
}

#[gpui_kit::test]
fn the_shortcut_closes_it_too(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    open(&app, cx);
    invoke(&app, TOGGLE);
    settle(cx, "closing", |cx| popup(cx).is_none());
    assert_eq!(clipboard(cx), None);
}

#[gpui_kit::test]
fn losing_the_focus_closes_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (_, window) = open(&app, cx);
    act(window, cx, |window, _| window.activate_window());
    assert!(popup(cx).is_some());
    VisualTestContext::from_window(window, cx).deactivate_window();
    settle(cx, "closing", |cx| popup(cx).is_none());
}

#[gpui_kit::test]
fn arrows_move_in_two_dimensions(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    let first = chosen(&picker, cx);
    assert_eq!(first, "😀");
    press(window, cx, &["right", "right"]);
    let third = chosen(&picker, cx);
    press(window, cx, &["down"]);
    let below = chosen(&picker, cx);
    assert!(![first.as_str(), third.as_str()].contains(&below.as_str()));
    press(window, cx, &["up"]);
    assert_eq!(chosen(&picker, cx), third);
    press(window, cx, &["left", "left"]);
    assert_eq!(chosen(&picker, cx), first);
}

#[gpui_kit::test]
fn an_arrow_behind_the_query_moves_the_selection(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    type_in(window, cx, "heart");
    let first = chosen(&picker, cx);
    // In the text it moves the cursor.
    press(window, cx, &["left", "right"]);
    assert_eq!(chosen(&picker, cx), first);
    press(window, cx, &["right"]);
    assert_ne!(chosen(&picker, cx), first);
    press(window, cx, &["left"]);
    assert_eq!(chosen(&picker, cx), first);
}

#[gpui_kit::test]
fn the_rail_jumps_and_follows(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    let current =
        |cx: &mut TestAppContext| picker.read_with(cx, |picker, _| picker.current_category());
    assert_eq!(current(cx), Some("smileys"));
    act(window, cx, |window, cx| {
        window.click("emoji-category-food", cx);
    });
    assert_eq!(current(cx), Some("food"));
    assert_eq!(chosen(&picker, cx), "🍇");

    // The categories have the keyboard now. F6 goes to the search field, the grid, and back.
    press(window, cx, &["down"]);
    assert_eq!(current(cx), Some("travel"));
    press(window, cx, &["f6", "f6", "f6", "down"]);
    assert_eq!(current(cx), Some("activities"));
    // Typing is for the search field all the same.
    type_in(window, cx, "g");
    press(window, cx, &["escape"]);
    settle(cx, "closing", |cx| popup(cx).is_none());

    // Scrolling takes the rail along.
    let (picker, window) = open(&app, cx);
    for _ in 0..400 {
        picker.update(cx, |picker, cx| picker.scroll_by(gpui_kit::px(44.0), cx));
        act(window, cx, |_, _| {});
        if picker.read_with(cx, |picker, _| picker.current_category()) == Some("nature") {
            return;
        }
    }
    panic!("the rail did not follow");
}

/// The category that the rail shows, after checking that its first entry is the selected one, and on
/// the screen.
fn category_at_its_start(
    picker: &Entity<EmojiPicker>,
    window: AnyWindowHandle,
    cx: &mut TestAppContext,
) -> &'static str {
    let (id, place, sections) = picker.read_with(cx, |picker, _| {
        let id = picker.current_category().unwrap();
        (id, picker.selected_place(), picker.sections())
    });
    let title = Catalog::get().category(id).unwrap().title;
    let before = sections.iter().take_while(|(name, _)| name != title);
    assert_eq!(place, before.map(|(_, count)| count).sum::<usize>(), "{id}");
    act(window, cx, |window, _| {
        let grid = window.find("emoji-grid").bounds();
        let cell = window.find(("emoji", place)).bounds();
        assert!(cell.top() >= grid.top(), "{id}");
        assert!(cell.bottom() <= grid.bottom(), "{id}");
    });
    id
}

#[gpui_kit::test]
fn tab_goes_through_the_categories(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    let categories = Catalog::get().categories();
    // All of them in their order, and around the end.
    for category in categories.iter().skip(1).chain(&categories[..2]) {
        press(window, cx, &["tab"]);
        assert_eq!(category_at_its_start(&picker, window, cx), category.id);
    }
    // And back, around the beginning. Elsewhere in a category makes no difference.
    press(window, cx, &["right", "down", "shift-tab"]);
    let now = category_at_its_start(&picker, window, cx);
    assert_eq!(now, categories[0].id);
    press(window, cx, &["shift-tab"]);
    let now = category_at_its_start(&picker, window, cx);
    assert_eq!(now, categories.last().unwrap().id);

    // The search field still has the keyboard, and no tab in it.
    press(window, cx, &["tab", "tab"]);
    let input = act(window, cx, |window, cx| {
        let input = picker.focus_handle(cx);
        assert!(input.is_focused(window));
        input
    });
    type_in(window, cx, "tada");
    assert_eq!(chosen(&picker, cx), "🎉");

    // A search stays as it is.
    press(window, cx, &["right"]);
    let found = chosen(&picker, cx);
    let sections = picker.read_with(cx, |picker, _| picker.sections());
    press(window, cx, &["tab", "shift-tab"]);
    assert_eq!(chosen(&picker, cx), found);
    assert_eq!(
        picker.read_with(cx, |picker, _| picker.sections()),
        sections
    );
    act(window, cx, |window, _| {
        assert!(input.is_focused(window));
        assert!(window.try_find("emoji-next-category").is_none());
    });
    press(window, cx, &["enter"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
    assert_eq!(clipboard(cx), Some(found));
}

#[gpui_kit::test]
fn tab_includes_the_recent_ones_and_enter_takes_the_first(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    app.services
        .emoji
        .clone()
        .update(|usage| usage.record("🎉"));
    let (picker, window) = open(&app, cx);
    let current =
        |cx: &mut TestAppContext| picker.read_with(cx, |picker, _| picker.current_category());
    assert_eq!(current(cx), Some("recent"));
    press(window, cx, &["shift-tab"]);
    assert_eq!(current(cx), Some("kaomoji"));
    press(window, cx, &["tab"]);
    assert_eq!(current(cx), Some("recent"));
    // Open variants are closed, and what has the keyboard then is the search field.
    press(window, cx, &["tab", "tab", "alt-enter"]);
    act(window, cx, |window, _| {
        assert!(window.try_find("emoji-form-panel").is_some());
    });
    press(window, cx, &["tab"]);
    assert_eq!(category_at_its_start(&picker, window, cx), "nature");
    act(window, cx, |window, cx| {
        assert!(window.try_find("emoji-form-panel").is_none());
        assert!(picker.focus_handle(cx).is_focused(window));
        window.click("emoji-next-category", cx);
    });
    assert_eq!(category_at_its_start(&picker, window, cx), "food");
    press(window, cx, &["enter"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
    assert_eq!(clipboard(cx).as_deref(), Some("🍇"));
}

#[gpui_kit::test]
fn tab_goes_through_the_categories_of_the_page_too(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (page, window) = app.open_page::<EmojiPage>(cx);
    let picker = page.read_with(cx, |page, _| page.picker().clone());
    act(window, cx, |window, cx| {
        picker.update(cx, |picker, cx| picker.focus(window, cx));
    });
    press(window, cx, &["tab", "tab"]);
    assert_eq!(category_at_its_start(&picker, window, cx), "nature");
    press(window, cx, &["shift-tab"]);
    assert_eq!(category_at_its_start(&picker, window, cx), "people");
    act(window, cx, |window, cx| {
        assert!(picker.focus_handle(cx).is_focused(window));
    });
}

#[gpui_kit::test]
fn commands_open_it_at_a_category(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    invoke(&app, "emoji.category.arrows");
    settle(cx, "opening the picker", |cx| popup(cx).is_some());
    let (picker, window) = popup(cx).unwrap();
    act(window, cx, |_, _| {});
    assert_eq!(chosen(&picker, cx), "←");
    // And lead the open one elsewhere.
    invoke(&app, "emoji.category.kaomoji");
    cx.run_until_parked();
    act(window, cx, |_, _| {});
    let current = picker.read_with(cx, |picker, _| picker.current_category());
    assert_eq!(current, Some("kaomoji"));
}

#[gpui_kit::test]
fn several_are_collected_and_delivered_together(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    type_in(window, cx, "tada");
    press(window, cx, &["shift-enter"]);
    // Enter now is for what was collected, and not for one more of the same.
    assert_eq!(chosen(&picker, cx), "🎉");
    act(window, cx, |window, cx| {
        assert!(window.try_find("emoji-collected").is_some());
        // The arrow keys go on from there, and typing begins the next query.
        window.press("right", cx);
    });
    assert_ne!(chosen(&picker, cx), "🎉");
    type_in(window, cx, "rocket");
    assert_eq!(chosen(&picker, cx), "🎉🚀");
    press(window, cx, &["shift-enter", "shift-enter"]);
    press(window, cx, &["backspace", "backspace"]);
    assert!(popup(cx).is_some());
    press(window, cx, &["enter"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
    // The second Backspace had nothing to delete in the field, and took one rocket away. The first of
    // all, which is selected now, was not asked for.
    assert_eq!(clipboard(cx).as_deref(), Some("🎉🚀"));
}

#[gpui_kit::test]
fn a_skin_tone_is_chosen_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (_, window) = open(&app, cx);
    type_in(window, cx, "thumbsup");
    press(window, cx, &["alt-enter"]);
    act(window, cx, |window, _| {
        assert!(window.try_find("emoji-form-panel").is_some());
    });
    // Without a tone, light, medium-light, medium.
    press(window, cx, &["right", "right", "right", "enter"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
    assert_eq!(clipboard(cx).as_deref(), Some("👍🏽"));

    let (picker, window) = open(&app, cx);
    type_in(window, cx, "thumbsup");
    assert_eq!(chosen(&picker, cx), "👍🏽");
    // Escape closes the chooser first.
    press(window, cx, &["alt-enter", "escape"]);
    assert!(popup(cx).is_some());
    press(window, cx, &["escape"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
}

#[gpui_kit::test]
fn the_default_skin_tone_applies_to_all(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    type_in(window, cx, "wave");
    assert_eq!(chosen(&picker, cx), "👋");
    app.services
        .settings
        .update::<EmojiSettings>(|emoji| emoji.skin_tone = deck_emoji::Tone::Dark)
        .unwrap();
    settle(cx, "following the setting", |cx| {
        chosen(&picker, cx) == "👋🏿"
    });
    let _ = window;
}

#[gpui_kit::test]
fn what_nothing_matches_is_offered_in_other_letters(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    type_in(window, cx, "hello world");
    let sections = picker.read_with(cx, |picker, _| picker.sections());
    assert_eq!(sections.len(), 1, "{sections:?}");
    assert_eq!(sections[0].0, "Style text");
    assert!(sections[0].1 > 20, "{sections:?}");
    // Regional indicators, kept apart so that no flags come out.
    let z = "\u{200b}";
    let letters = |text: &str| {
        let letters = text.chars().map(|c| {
            let c = 0x1f1e6 + (c as u32 - 'a' as u32);
            char::from_u32(c).unwrap().to_string()
        });
        letters.collect::<Vec<_>>().join(z)
    };
    let expected = format!("{} {}", letters("hello"), letters("world"));
    assert_eq!(chosen(&picker, cx), expected);
    press(window, cx, &[mod_key!("c")]);
    settle(cx, "closing", |cx| popup(cx).is_none());
    assert_eq!(clipboard(cx), Some(expected));
    // It is not an entry, so there is nothing to remember.
    assert!(app.services.emoji.usage().is_empty());
}

#[gpui_kit::test]
fn styles_can_be_kept_for_when_nothing_matches(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    type_in(window, cx, "cat");
    let has_styles = |cx: &mut TestAppContext| {
        let sections = picker.read_with(cx, |picker, _| picker.sections());
        sections.iter().any(|(title, _)| title == "Style text")
    };
    assert!(has_styles(cx));
    app.services
        .settings
        .update::<EmojiSettings>(|emoji| emoji.style_rows = StyleRows::NothingFound)
        .unwrap();
    settle(cx, "following the setting", |cx| !has_styles(cx));
}

#[gpui_kit::test]
fn copied_text_is_styled(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("123".into()));
    invoke(&app, STYLE_TEXT);
    settle(cx, "opening the picker", |cx| popup(cx).is_some());
    let (picker, window) = popup(cx).unwrap();
    act(window, cx, |window, _| window.activate_window());
    settle(cx, "taking the text", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        chosen(&picker, cx) == "1\u{fe0f}\u{20e3}2\u{fe0f}\u{20e3}3\u{fe0f}\u{20e3}"
    });
}

#[gpui_kit::test]
fn the_page_copies_and_has_the_settings(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    app.services
        .settings
        .update::<EmojiSettings>(|emoji| emoji.delivery = Delivery::Paste)
        .unwrap();
    let (page, window) = app.open_page::<EmojiPage>(cx);
    let picker = page.read_with(cx, |page, _| page.picker().clone());
    act(window, cx, |window, cx| {
        picker.update(cx, |picker, cx| {
            picker.focus(window, cx);
            picker.set_query("rocket", window, cx);
        });
    });
    press(window, cx, &["enter"]);
    assert_eq!(clipboard(cx).as_deref(), Some("🚀"));
    assert!(app.typed.events().is_empty(), "a page has nowhere to paste");
    assert!(!app.services.emoji.usage().is_empty());

    cx.update(open_settings);
    settle(cx, "showing the settings", |cx| {
        act(window, cx, |window, _| {
            window.try_find("row-emoji.delivery").is_some()
        })
    });
    act(window, cx, |window, _| {
        for row in ["row-toggle", "row-emoji.skin_tone", "row-emoji.show_arrows"] {
            assert!(window.try_find(row).is_some(), "{row}");
        }
    });
    let stops = |app: &Headless| app.services.settings.get::<EmojiSettings>().shown;
    assert!(stops(&app).has("arrows"));
}

/// A right click anywhere in a row of the settings, not only on what is at its right.
#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_setting(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (_page, window) = app.open_page::<EmojiPage>(cx);
    cx.update(open_settings);
    cx.simulate_window_resize(window, size(px(1080.0), px(2400.0)));
    settle(cx, "showing the settings", |cx| {
        act(window, cx, |window, _| {
            window.try_find("row-emoji.delivery").is_some()
        })
    });
    let menus = Menus(window);
    let delivery = || app.services.settings.get::<EmojiSettings>().delivery;
    let default = EmojiSettings::default().delivery;
    let other = match default {
        Delivery::Copy => Delivery::Paste,
        _ => Delivery::Copy,
    };
    app.services
        .settings
        .update::<EmojiSettings>(|emoji| emoji.delivery = other)
        .unwrap();
    menus.check(cx, "row-emoji.delivery", &["Reset to default"]);
    menus.take(cx, "row-emoji.delivery", "Reset to default");
    assert_eq!(delivery(), default);
    menus.check_none(cx, "row-emoji.delivery");

    for row in ["row-toggle", "row-style_text"] {
        menus.right_click(cx, row);
        let items = menus.items(cx);
        press(window, cx, &["escape"]);
        let items: Vec<_> = items.iter().map(String::as_str).collect();
        if items == ["Change shortcut", "Remove shortcut"] {
            menus.take(cx, row, "Remove shortcut");
        }
        menus.check(cx, row, &["Record shortcut"]);
    }
}

#[gpui_kit::test]
fn a_category_that_is_switched_off_is_gone(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    app.services
        .settings
        .update::<EmojiSettings>(|emoji| emoji.shown.show_braille = false)
        .unwrap();
    let (picker, window) = open(&app, cx);
    act(window, cx, |window, _| {
        assert!(window.try_find("emoji-category-braille").is_none());
        assert!(window.try_find("emoji-category-arrows").is_some());
    });
    let sections = picker.read_with(cx, |picker, _| picker.sections());
    assert!(!sections.iter().any(|(title, _)| title == "Braille"));
    type_in(window, cx, "braille pattern dots-1");
    let sections = picker.read_with(cx, |picker, _| picker.sections());
    assert!(!sections.iter().any(|(title, _)| title == "Characters"));
}

#[gpui_kit::test]
fn the_wheel_takes_the_selection_along(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    press(window, cx, &["right", "right"]);
    let before = chosen(&picker, cx);
    act(window, cx, |window, cx| {
        let down = ScrollDelta::Pixels(point(px(0.0), px(-600.0)));
        window.scroll("emoji-grid", down, cx);
    });
    let after = chosen(&picker, cx);
    assert_ne!(after, before);
    // What Enter delivers is on the screen.
    let entry = picker.read_with(cx, |picker, _| picker.selected_place());
    act(window, cx, |window, _| {
        let grid = window.find("emoji-grid").bounds();
        let cell = window.find(("emoji", entry)).bounds();
        assert!(cell.top() >= grid.top() && cell.bottom() <= grid.bottom());
    });
    press(window, cx, &["enter"]);
    settle(cx, "closing", |cx| popup(cx).is_none());
    assert_eq!(clipboard(cx), Some(after));
}

#[gpui_kit::test]
fn the_pointer_selects_when_it_moves(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    let first = chosen(&picker, cx);
    // It may have been there when the window opened.
    act(window, cx, |window, cx| window.hover(("emoji", 5usize), cx));
    assert_eq!(chosen(&picker, cx), first);
    act(window, cx, |window, cx| window.hover(("emoji", 6usize), cx));
    let pointed = chosen(&picker, cx);
    assert_ne!(pointed, first);
    // The keys go on from there, and the pointer that rests does not take it back.
    press(window, cx, &["right"]);
    let next = chosen(&picker, cx);
    assert_ne!(next, pointed);
    act(window, cx, |window, cx| window.hover(("emoji", 6usize), cx));
    assert_eq!(chosen(&picker, cx), next);
}

#[gpui_kit::test]
fn there_is_always_room_to_type(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (_, window) = open(&app, cx);
    type_in(window, cx, "hello world");
    for _ in 0..12 {
        press(window, cx, &["shift-enter", "down"]);
    }
    act(window, cx, |window, _| {
        let chip = window.find("emoji-collected").bounds();
        let input = window.find("emoji-input").bounds();
        assert!(input.size.width >= px(160.0), "{input:?}");
        assert!(chip.right() <= input.left(), "{chip:?} {input:?}");
        assert!(input.right() <= window.viewport_size().width);
    });
}

#[gpui_kit::test]
fn a_search_has_no_current_category(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    for query in ["~~~~??", "heart"] {
        act(window, cx, |window, cx| {
            picker.update(cx, |picker, cx| picker.set_query(query, window, cx));
        });
        let current = picker.read_with(cx, |picker, _| picker.current_category());
        assert_eq!(current, None, "{query}");
    }
}

#[gpui_kit::test]
fn a_kaomoji_and_a_wide_space_find_themselves(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    for text in ["¯\\_(ツ)_/¯", "\u{2003}"] {
        act(window, cx, |window, cx| {
            picker.update(cx, |picker, cx| picker.set_query(text, window, cx));
        });
        assert_eq!(chosen(&picker, cx), text);
    }
}

#[gpui_kit::test]
fn the_footer_says_how_to_collect_and_to_go_back(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    act(window, cx, |window, cx| window.click("emoji-add", cx));
    act(window, cx, |window, _| {
        assert!(window.try_find("emoji-collected").is_some());
    });
    type_in(window, cx, "thumbsup");
    act(window, cx, |window, cx| window.click("emoji-forms", cx));
    act(window, cx, |window, cx| {
        assert!(window.try_find("emoji-forms").is_none());
        window.click("emoji-back", cx);
    });
    act(window, cx, |window, _| {
        assert!(window.try_find("emoji-form-panel").is_none());
    });
    assert_eq!(chosen(&picker, cx), "😀👍");
}

#[gpui_kit::test]
fn a_right_click_and_the_keyboard_open_the_variants(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), cx);
    let (picker, window) = open(&app, cx);
    let has_forms = |cx: &mut TestAppContext| {
        act(window, cx, |window, _| {
            window.try_find("emoji-form-panel").is_some()
        })
    };
    type_in(window, cx, "thumbsup");
    let first = chosen(&picker, cx);
    for key in ["shift-f10", "menu"] {
        press(window, cx, &[key]);
        assert!(has_forms(cx), "{key}");
        press(window, cx, &["escape"]);
        assert!(!has_forms(cx) && popup(cx).is_some(), "{key}");
    }
    assert_eq!(chosen(&picker, cx), first);
}
