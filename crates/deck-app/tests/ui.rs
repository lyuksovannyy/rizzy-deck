//! Drives the palette and the settings the way a user does: with keys and clicks on a window that
//! is laid out but not shown.

use deck_core::command::Command;
use deck_core::flume::{Receiver, Sender, unbounded};
use deck_core::paths::Paths;
use deck_core::settings::{
    Appearance, General, Section as SettingsSection, SettingDescriptor, SettingKind, SettingsStore,
    Theme,
};
use deck_core::shortcut::Shortcut;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, Render, TestAppContext, Window, px,
    size,
};
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::palette::{
    Action, Outcome, PaletteEvent, PaletteModel, PaletteView, Results, Row, Section, Updates,
};
use rizzy_deck::services::{Request, Services};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, mod_key, pages, palette};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One setting of each kind that the built-in sections do not have.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Sample {
    name: String,
    key: String,
    level: i64,
    rate: i64,
    #[serde(with = "deck_core::shortcut::optional")]
    shortcut: Option<Shortcut>,
    folder: String,
    tags: Vec<String>,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            name: "one".into(),
            key: String::new(),
            level: 5,
            rate: 48_000,
            shortcut: None,
            folder: String::new(),
            tags: vec!["a".into()],
        }
    }
}

impl SettingsSection for Sample {
    const NAME: &'static str = "sample";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        vec![
            new("name", "Name", SettingKind::Text),
            new("key", "Key", SettingKind::Secret),
            new("level", "Level", SettingKind::number(0.0, 100_000.0, 1.0)),
            new(
                "rate",
                "Rate",
                SettingKind::choice([(44_100, "44.1 kHz"), (48_000, "48 kHz")]),
            ),
            new("shortcut", "Shortcut", SettingKind::Shortcut),
            new("folder", "Folder", SettingKind::Path { directory: true }),
            new("tags", "Tags", SettingKind::List),
        ]
    }
}

fn setup(cx: &mut TestAppContext) -> (Services, Receiver<Request>) {
    let (services, requests) =
        Services::new(Paths::with_root("/nowhere"), SettingsStore::in_memory());
    services.register_section::<Sample>();
    let (_, unused) = unbounded();
    cx.update(|cx| app::install(services.clone(), unused, cx));
    (services, requests)
}

fn open<V: Render>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
) -> (Entity<V>, AnyWindowHandle) {
    let mut view = None;
    let window = cx.open_window(size(px(1000.0), px(700.0)), |window, cx| {
        let entity = cx.new(|cx| build(window, cx));
        view = Some(entity.clone());
        Root::new(entity, window, cx)
    });
    cx.run_until_parked();
    (view.unwrap(), window.into())
}

fn open_palette(cx: &mut TestAppContext) -> (Entity<PaletteView>, AnyWindowHandle) {
    let (view, window) = open(cx, PaletteView::new);
    act(cx, window, |window, cx| {
        view.update(cx, |view, cx| view.focus(window, cx));
    });
    (view, window)
}

fn act(cx: &mut TestAppContext, window: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &[&'static str]) {
    for key in keys {
        act(cx, window, |window, cx| window.press(key, cx));
    }
}

fn type_text(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    act(cx, window, |window, cx| window.input(text, cx));
}

fn selected(cx: &TestAppContext, view: &Entity<PaletteView>) -> String {
    view.read_with(cx, |view, _| {
        view.selected_row()
            .map(|row| row.id.to_string())
            .unwrap_or_default()
    })
}

/// What the model was asked to do, and answers to give later.
#[derive(Default)]
struct Log {
    activated: Vec<(String, String)>,
    updates: Option<Updates>,
}

/// `count` rows named row-0, row-1, ...; those that contain the query.
struct Numbers {
    count: usize,
    log: Rc<RefCell<Log>>,
}

fn row(index: usize) -> Row {
    let mut row = Row::new(
        format!("row-{index}"),
        format!("Row {index}"),
        Action::new("open", "Open"),
    );
    row.actions
        .push(Action::new("copy", "Copy").with_shortcut("Mod+Shift+C"));
    row.actions
        .push(Action::new("delete", "Delete").destructive());
    row
}

impl PaletteModel for Numbers {
    fn search(&mut self, query: &str, updates: Updates, _: &mut App) -> Results {
        self.log.borrow_mut().updates = Some(updates);
        let rows: Vec<Row> = (0..self.count)
            .map(row)
            .filter(|row| row.title.contains(query))
            .collect();
        let (first, second) = rows.split_at(rows.len() / 2);
        let section = |title: &str, rows: &[Row]| Section {
            title: title.to_owned().into(),
            rows: rows.to_vec(),
        };
        Results {
            sections: vec![section("First", first), section("Second", second)],
            loading: query == "slow",
        }
    }

    fn activate(&mut self, row: &str, action: &str, _: &mut Window, _: &mut App) -> Outcome {
        self.log
            .borrow_mut()
            .activated
            .push((row.to_owned(), action.to_owned()));
        match action {
            "open" => Outcome::Hide,
            "copy" => Outcome::Done("Copied".into()),
            _ => Outcome::Failed("No".into()),
        }
    }
}

fn use_numbers(cx: &mut TestAppContext, count: usize) -> Rc<RefCell<Log>> {
    let log = Rc::new(RefCell::new(Log::default()));
    let model = Numbers {
        count,
        log: log.clone(),
    };
    cx.update(|cx| palette::set_model(model, cx));
    log
}

fn count_dismissals(cx: &mut TestAppContext, view: &Entity<PaletteView>) -> Rc<RefCell<usize>> {
    let count = Rc::new(RefCell::new(0));
    let counter = count.clone();
    cx.update(|cx| {
        cx.subscribe(view, move |_, event, _| match event {
            PaletteEvent::Dismiss => *counter.borrow_mut() += 1,
        })
        .detach();
    });
    count
}

#[gpui_kit::test]
fn keys_move_the_selection_and_go_around(cx: &mut TestAppContext) {
    setup(cx);
    use_numbers(cx, 6);
    let (view, window) = open_palette(cx);
    assert_eq!(selected(cx, &view), "row-0");
    for (key, expected) in [
        ("down", "row-1"),
        ("ctrl-n", "row-2"),
        ("tab", "row-3"),
        ("shift-tab", "row-2"),
        ("ctrl-p", "row-1"),
        ("up", "row-0"),
        ("up", "row-5"),
        ("down", "row-0"),
        ("pagedown", "row-5"),
        ("pageup", "row-0"),
    ] {
        press(cx, window, &[key]);
        assert_eq!(selected(cx, &view), expected, "after {key}");
    }
    // Typing starts over at the best row.
    press(cx, window, &["down"]);
    type_text(cx, window, "4");
    assert_eq!(selected(cx, &view), "row-4");
}

#[gpui_kit::test]
fn enter_runs_the_first_action_and_closes(cx: &mut TestAppContext) {
    setup(cx);
    let log = use_numbers(cx, 6);
    let (view, window) = open_palette(cx);
    let dismissed = count_dismissals(cx, &view);
    press(cx, window, &["down", "enter"]);
    assert_eq!(log.borrow().activated, [("row-1".into(), "open".into())]);
    assert_eq!(*dismissed.borrow(), 1);
}

#[gpui_kit::test]
fn the_actions_panel_works_from_the_keyboard(cx: &mut TestAppContext) {
    setup(cx);
    let log = use_numbers(cx, 6);
    let (view, window) = open_palette(cx);
    let dismissed = count_dismissals(cx, &view);
    press(cx, window, &[mod_key!("k")]);
    act(cx, window, |window, _| {
        assert!(window.try_find("palette-actions-panel").is_some());
    });
    press(cx, window, &["down", "down", "enter"]);
    assert_eq!(log.borrow().activated, [("row-0".into(), "delete".into())]);
    act(cx, window, |window, _| {
        assert!(window.try_find("palette-actions-panel").is_none());
    });

    // Escape closes the panel first and the palette second, and the field has the keys again.
    press(cx, window, &[mod_key!("k"), "escape"]);
    assert_eq!(*dismissed.borrow(), 0);
    type_text(cx, window, "3");
    assert_eq!(selected(cx, &view), "row-3");
    press(cx, window, &["escape"]);
    assert_eq!(*dismissed.borrow(), 1);
}

#[gpui_kit::test]
fn an_action_has_its_own_keys(cx: &mut TestAppContext) {
    setup(cx);
    let log = use_numbers(cx, 6);
    let (_view, window) = open_palette(cx);
    press(cx, window, &[mod_key!("shift-c")]);
    assert_eq!(log.borrow().activated, [("row-0".into(), "copy".into())]);
}

#[gpui_kit::test]
fn late_results_replace_the_first_and_keep_the_chosen_row(cx: &mut TestAppContext) {
    setup(cx);
    let log = use_numbers(cx, 4);
    let (view, window) = open_palette(cx);
    let results = |indices: &[usize]| Results {
        sections: vec![Section {
            title: "Late".into(),
            rows: indices.iter().copied().map(row).collect(),
        }],
        loading: false,
    };
    let first = log.borrow().updates.clone().unwrap();
    press(cx, window, &["down"]);
    first.send(results(&[9, 8, 1, 0]));
    cx.run_until_parked();
    assert_eq!(selected(cx, &view), "row-1");

    type_text(cx, window, "2");
    assert!(!first.is_wanted());
    first.send(results(&[7]));
    cx.run_until_parked();
    assert_eq!(selected(cx, &view), "row-2", "an old answer is ignored");
}

#[gpui_kit::test]
fn builtin_results_run_commands_and_change_settings(cx: &mut TestAppContext) {
    let (services, requests) = setup(cx);
    let (sent, runs): (Sender<()>, _) = unbounded();
    services.commands.register(
        Command::new("test.frobnicate", "Frobnicate"),
        Arc::new(move |_| {
            sent.send(()).unwrap();
            Ok(())
        }),
    );
    let (view, window) = open_palette(cx);
    let dismissed = count_dismissals(cx, &view);
    type_text(cx, window, "frobn");
    assert_eq!(selected(cx, &view), "command:test.frobnicate");
    press(cx, window, &["enter"]);
    assert_eq!(runs.len(), 1);
    assert_eq!(*dismissed.borrow(), 1);

    let (view, window) = open_palette(cx);
    type_text(cx, window, "close to tray");
    assert_eq!(selected(cx, &view), "setting:general.close_to_tray");
    let before = services.settings.get::<General>().close_to_tray;
    press(cx, window, &[mod_key!("enter")]);
    assert_eq!(services.settings.get::<General>().close_to_tray, !before);
    assert_eq!(selected(cx, &view), "setting:general.close_to_tray");

    // A sub-view opens and Escape leads back to the results.
    let dismissed = count_dismissals(cx, &view);
    press(cx, window, &[mod_key!("d")]);
    act(cx, window, |window, _| {
        assert!(window.try_find("palette-back").is_some());
    });
    press(cx, window, &["escape"]);
    act(cx, window, |window, _| {
        assert!(window.try_find("palette-back").is_none());
    });
    assert_eq!(*dismissed.borrow(), 0);

    press(cx, window, &["enter"]);
    assert!(matches!(
        requests.try_recv(),
        Ok(Request::OpenSetting(Some(id))) if id == "general.close_to_tray"
    ));
}

#[gpui_kit::test]
fn a_long_list_is_drawn_in_part(cx: &mut TestAppContext) {
    setup(cx);
    use_numbers(cx, 1000);
    let (view, window) = open_palette(cx);
    act(cx, window, |window, _| {
        assert!(window.try_find(("row", 0usize)).is_some());
        assert!(window.try_find(("row", 100usize)).is_none());
    });
    press(cx, window, &["up"]);
    assert_eq!(selected(cx, &view), "row-999");
    act(cx, window, |window, _| {
        assert!(window.try_find(("row", 0usize)).is_none());
        assert!(window.try_find(("row", 999usize)).is_some());
    });
}

/// Prints how long a key press takes until the next frame is laid out and painted.
///
/// `cargo test -p rizzy-deck --test ui -- --ignored --nocapture keystroke`
#[gpui_kit::test]
#[ignore = "a measurement; depends on the machine and its load"]
fn keystroke_time_with_a_thousand_rows(cx: &mut TestAppContext) {
    setup(cx);
    use_numbers(cx, 1000);
    let (_view, window) = open_palette(cx);
    let mut measure = |name: &str, f: &dyn Fn(&mut Window, &mut App)| {
        let mut times: Vec<Duration> = (0..50)
            .map(|_| {
                let start = Instant::now();
                act(cx, window, f);
                start.elapsed()
            })
            .collect();
        times.sort();
        println!("{name}: median {:?}, slowest {:?}", times[25], times[49]);
        times[25]
    };
    // Every row contains it, so all of them are searched and none goes away.
    let typing = measure("type a character and take it back", &|window, cx| {
        window.input("R", cx);
        window.press("backspace", cx);
    });
    let moving = measure("arrow down", &|window, cx| window.press("down", cx));
    let frame = Duration::from_micros(16_667);
    assert!(typing < 2 * frame && moving < frame);
}

fn open_settings(
    cx: &mut TestAppContext,
    section: &'static str,
) -> (Entity<SettingsPage>, AnyWindowHandle) {
    let (page, window) = open(cx, SettingsPage::new);
    act(cx, window, |window, cx| {
        page.update(cx, |page, cx| page.show_section(section, window, cx));
    });
    (page, window)
}

fn click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    act(cx, window, |window, cx| window.click(id, cx));
}

#[gpui_kit::test]
fn a_switch_changes_the_store_and_follows_it(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "general");
    let before = services.settings.get::<General>().start_minimized;
    click(cx, window, "general.start_minimized");
    assert_eq!(services.settings.get::<General>().start_minimized, !before);

    let toggled = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("general.start_minimized").checked()
        })
        .unwrap()
    };
    assert_eq!(toggled(cx), Some(!before));
    // The button that puts the default back is there while there is something to put back.
    click(cx, window, "reset-general.start_minimized");
    assert_eq!(services.settings.get::<General>().start_minimized, before);
    assert_eq!(toggled(cx), Some(before));
}

#[gpui_kit::test]
fn theme_and_accent_change_from_the_keyboard_and_by_click(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "appearance");
    let appearance = || services.settings.get::<Appearance>();
    click(cx, window, "dark");
    assert_eq!(appearance().theme, Theme::Dark);
    press(cx, window, &["right"]);
    assert_eq!(appearance().theme, Theme::Light);

    click(cx, window, "Purple");
    assert_eq!(appearance().accent.to_string(), "purple");
    press(cx, window, &["right"]);
    assert_eq!(appearance().accent.to_string(), "pink");
    // The Kit's theme follows at once.
    cx.update(|cx| {
        use gpui_kit::component::ActiveTheme as _;
        let accent = rizzy_deck::theme::to_rgb(cx.theme().primary);
        assert_eq!(accent, appearance().accent.color(false));
    });
}

#[gpui_kit::test]
fn text_is_stored_on_enter_or_after_a_pause(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "sample");
    let sample = || services.settings.get::<Sample>();
    click(cx, window, "sample.name");
    press(cx, window, &["end"]);
    type_text(cx, window, " two");
    assert_eq!(sample().name, "one");
    press(cx, window, &["enter"]);
    assert_eq!(sample().name, "one two");

    type_text(cx, window, "!");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(sample().name, "one two!");
}

#[gpui_kit::test]
fn text_is_stored_when_the_window_closes(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (page, window) = open_settings(cx, "sample");
    click(cx, window, "sample.name");
    press(cx, window, &["end"]);
    type_text(cx, window, "x");
    drop(page);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(services.settings.get::<Sample>().name, "onex");
}

#[gpui_kit::test]
fn a_choice_and_a_list_change_the_store(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "sample");
    let sample = || services.settings.get::<Sample>();
    act(cx, window, |window, cx| {
        window.within("sample.rate").click(0usize, cx);
    });
    assert_eq!(sample().rate, 44_100);

    click(cx, window, "sample.tags");
    type_text(cx, window, "b");
    press(cx, window, &["enter"]);
    assert_eq!(sample().tags, ["a", "b"]);
    click(cx, window, "reset-sample.tags");
    assert_eq!(sample().tags, ["a"]);
}

#[gpui_kit::test]
fn a_shortcut_is_recorded_before_any_key_binding(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "sample");
    let shortcut = || services.settings.get::<Sample>().shortcut;
    click(cx, window, "record");
    // Would open the search of the page.
    press(cx, window, &["ctrl-f"]);
    assert_eq!(shortcut(), Some("Ctrl+F".parse().unwrap()));

    click(cx, window, "record");
    press(cx, window, &["escape"]);
    assert_eq!(shortcut(), Some("Ctrl+F".parse().unwrap()));
    click(cx, window, "record");
    press(cx, window, &["backspace"]);
    assert_eq!(shortcut(), None);
}

#[gpui_kit::test]
fn search_finds_settings_of_every_section(cx: &mut TestAppContext) {
    setup(cx);
    let page = pages::find("settings").unwrap();
    let (_view, window) = open(cx, |window, cx| MainWindow::new(page, window, cx));
    press(cx, window, &[mod_key!("f")]);
    type_text(cx, window, "translucent");
    act(cx, window, |window, _| {
        assert!(window.try_find("appearance.glass").is_some());
        assert!(window.try_find("general.start_minimized").is_none());
    });
}
