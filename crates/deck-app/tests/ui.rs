//! Drives the palette and the settings the way a user does: with keys and clicks on a window that
//! is laid out but not shown.

#[path = "support/menu.rs"]
mod menu;

use deck_core::color::Rgb;
use deck_core::command::Command;
use deck_core::flume::{Receiver, Sender, unbounded};
use deck_core::paths::Paths;
use deck_core::settings::{
    Appearance, General, Section as SettingsSection, SettingDescriptor, SettingKind, SettingsStore,
    Theme,
};
use deck_core::shortcut::Shortcut;
use gpui_kit::base::{Root, TestSupportExt as _};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, TestAppContext, Window, div, point, px,
    size,
};
use menu::Menus;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::palette::{
    Accessory, Action, Outcome, PaletteEvent, PaletteModel, PaletteView, Results, Row, Section,
    Updates,
};
use rizzy_deck::services::{Request, Services};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::ui::SettingRow;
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
    tint: Rgb,
    codec: String,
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
            tint: Rgb::new(0x20, 0x40, 0x60),
            codec: "c0".into(),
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
            new("tint", "Tint", SettingKind::Color),
            new(
                "codec",
                "Codec",
                SettingKind::choice(["c0", "c1", "c2", "c3", "c4", "c5"].map(|c| (c, c))),
            ),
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
            nothing: None,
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

/// Lets the main thread work until something that ends on another thread is `done`.
fn settle(cx: &mut TestAppContext, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if done() {
            return;
        }
        assert!(Instant::now() < until, "it did not happen");
        std::thread::sleep(Duration::from_millis(2));
    }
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
fn the_actions_button_opens_and_closes_the_panel(cx: &mut TestAppContext) {
    setup(cx);
    use_numbers(cx, 6);
    let (_view, window) = open_palette(cx);
    for open in [true, false, true] {
        click(cx, window, "palette-actions");
        act(cx, window, |window, _| {
            assert_eq!(window.try_find("palette-actions-panel").is_some(), open);
        });
    }
    // A press anywhere else closes it, too, and the button opens it again.
    click(cx, window, "palette-search");
    act(cx, window, |window, _| {
        assert!(window.try_find("palette-actions-panel").is_none());
    });
    click(cx, window, "palette-actions");
    act(cx, window, |window, _| {
        assert!(window.try_find("palette-actions-panel").is_some());
    });
}

#[gpui_kit::test]
fn a_search_ends_with_the_palette(cx: &mut TestAppContext) {
    setup(cx);
    let log = use_numbers(cx, 6);
    let (view, window) = open_palette(cx);
    let updates = log.borrow().updates.clone().unwrap();
    assert!(updates.is_wanted());
    drop(view);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(!updates.is_wanted());
}

#[gpui_kit::test]
fn long_texts_stay_inside_their_row(cx: &mut TestAppContext) {
    setup(cx);
    let long = "A very long title that goes on and on ".repeat(5);
    let mut action = Action::new("copy", long.clone());
    action.shortcut = Some("Ctrl+Shift+C".parse().unwrap());
    let row = Row {
        subtitle: long.clone().into(),
        accessory: Accessory::Text(long.clone().into()),
        actions: vec![Action::new("open", "Open"), action],
        ..Row::new("long", long, Action::new("open", "Open"))
    };
    cx.update(|cx| palette::set_model(Fixed(row), cx));
    let (_view, window) = open_palette(cx);
    press(cx, window, &[mod_key!("k")]);
    act(cx, window, |window, _| {
        let list = window.find("palette-results").bounds();
        let panel = window.find("palette-actions-panel").bounds();
        for (id, around) in [
            (gpui_kit::ElementId::from(("row", 0usize)), list),
            (("palette-action", 1usize).into(), panel),
        ] {
            let row = window.find(id.clone()).bounds();
            assert!(row.right() <= around.right());
            let scope = window.within(id);
            let (text, trailing) = (scope.find("text").bounds(), scope.find("trailing").bounds());
            assert!(text.size.width > px(40.0));
            assert!(text.right() <= trailing.left());
            assert!(trailing.right() < row.right());
        }
        let title = window
            .within("palette-actions-panel")
            .find("title")
            .bounds();
        assert!(title.right() < panel.right());
    });
}

/// Always the same row.
struct Fixed(Row);

impl PaletteModel for Fixed {
    fn search(&mut self, _: &str, _: Updates, _: &mut App) -> Results {
        Results {
            sections: vec![Section {
                title: "Only".into(),
                rows: vec![self.0.clone()],
            }],
            loading: false,
            nothing: None,
        }
    }

    fn activate(&mut self, _: &str, _: &str, _: &mut Window, _: &mut App) -> Outcome {
        Outcome::Stay
    }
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
        nothing: None,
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
fn the_engine_runs_commands_and_changes_settings(cx: &mut TestAppContext) {
    // Chosen rows are carried out on other threads.
    cx.executor().allow_parking();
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
    settle(cx, || *dismissed.borrow() == 1);
    // The window around the palette runs it, once it has closed.
    assert_eq!(runs.len(), 0);
    let after = view.update(cx, |view, _| view.take_after());
    cx.update(|cx| after.unwrap().run(cx));
    let invoked = requests.try_iter().find_map(|request| match request {
        Request::Invoke(invocation) => Some(invocation),
        _ => None,
    });
    services.commands.invoke(&invoked.unwrap()).unwrap();
    assert_eq!(runs.len(), 1);

    let (view, window) = open_palette(cx);
    // It is in front of everything until the user wants it to be forgotten.
    assert_eq!(selected(cx, &view), "command:test.frobnicate");
    press(cx, window, &[mod_key!("k"), "down", "down", "enter"]);
    let found = services.finder.engine().query("");
    let recent = deck_palette::item::Section::Recent;
    assert!(found.items.iter().all(|item| item.section != recent));
    type_text(cx, window, "close to tray");
    assert_eq!(selected(cx, &view), "setting:general.close_to_tray");
    let before = services.settings.get::<General>().close_to_tray;
    press(cx, window, &["enter"]);
    settle(cx, || {
        services.settings.get::<General>().close_to_tray != before
    });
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

    press(cx, window, &[mod_key!("enter")]);
    settle(cx, || *dismissed.borrow() == 1);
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

/// Whether something with a name that contains this is on the screen.
fn has_text(window: &Window, part: &str) -> bool {
    gpui_kit::base::test_support::snapshots(window)
        .iter()
        .any(|element| element.label().is_some_and(|label| label.contains(part)))
}

/// What stands in the text field of a setting.
fn field_text(cx: &mut TestAppContext, window: AnyWindowHandle, setting: &str) -> String {
    // What was put into the store shows with the frame after the next.
    act(cx, window, |_, _| {});
    let row = gpui_kit::ElementId::from(gpui_kit::SharedString::from(format!("setting-{setting}")));
    let mut found = None;
    act(cx, window, |window, _| {
        found = gpui_kit::base::test_support::snapshots(window)
            .iter()
            .filter(|element| element.path().contains(&row))
            .find_map(|element| element.value().map(str::to_owned));
    });
    found.unwrap_or_else(|| panic!("{setting} has no field"))
}

/// Opens a setting in the application's own window.
fn open_setting(cx: &mut TestAppContext, id: &str) -> AnyWindowHandle {
    cx.update(|cx| pages::settings::focus(id, cx));
    cx.run_until_parked();
    let window = cx.windows()[0];
    act(cx, window, |_, _| {});
    window
}

fn setup_with_shell(cx: &mut TestAppContext) -> Services {
    // The main window has threads of the services look for media, which wake its tasks.
    cx.executor().allow_parking();
    let (services, requests) =
        Services::new(Paths::with_root("/nowhere"), SettingsStore::in_memory());
    services.register_section::<Sample>();
    cx.update(|cx| app::install(services.clone(), requests, cx));
    services
}

/// "Open Setting" of the palette, and `rizzy-deck settings <id>`, with the real windows.
#[gpui_kit::test]
fn a_setting_opened_by_its_id_has_the_keyboard(cx: &mut TestAppContext) {
    let services = setup_with_shell(cx);
    let value = |id: &str| services.settings.get_value(id);
    // One of each kind of control, with keys that change it.
    let cases: [(&str, &[&str]); 12] = [
        ("general.start_minimized", &["space"]),
        ("appearance.theme", &["right"]),
        ("appearance.accent", &["right"]),
        ("appearance.window_opacity", &["right"]),
        ("appearance.ui_scale", &["right"]),
        ("sample.name", &["end", "x", "enter"]),
        ("sample.key", &["x", "enter"]),
        ("sample.level", &["end", "1", "enter"]),
        ("sample.rate", &["left"]),
        ("sample.shortcut", &["enter", "ctrl-alt-k"]),
        ("sample.folder", &["x", "enter"]),
        ("sample.tags", &["x", "enter"]),
    ];
    for (id, keys) in cases {
        // Once with a new window, then with the one that is open.
        let window = open_setting(cx, id);
        act(cx, window, |window, _| {
            let contexts = format!("{:?}", window.context_stack());
            assert!(contexts.contains("Settings"), "{id}: {contexts}");
        });
        let before = value(id);
        press(cx, window, keys);
        assert_ne!(value(id), before, "{id}");
    }

    // The keys of a color and of a list of options open it.
    for (id, opened) in [("sample.tint", "HSLA"), ("sample.codec", "c5")] {
        let window = open_setting(cx, id);
        act(cx, window, |window, _| assert!(!has_text(window, opened)));
        press(cx, window, &["enter"]);
        act(cx, window, |_, _| {});
        act(cx, window, |window, _| {
            assert!(has_text(window, opened), "{id}");
        });
        press(cx, window, &["escape"]);
    }

    // So do the shortcuts of the window.
    let window = open_setting(cx, "general.start_minimized");
    press(cx, window, &["ctrl-tab"]);
    act(cx, window, |window, _| {
        assert!(window.try_find("general.start_minimized").is_none());
    });
}

#[gpui_kit::test]
fn a_disabled_setting_says_why_and_keeps_the_window_keys(cx: &mut TestAppContext) {
    let services = setup_with_shell(cx);
    services
        .settings
        .set_value("appearance.glass", false)
        .unwrap();
    let window = open_setting(cx, "appearance.window_opacity");
    act(cx, window, |window, _| {
        assert!(has_text(window, "Turn on Translucent window first."));
    });
    let settings = || services.settings.get::<Appearance>();
    let before = settings();
    press(cx, window, &["right"]);
    assert_eq!(settings(), before);
    press(cx, window, &["ctrl-tab"]);
    act(cx, window, |window, _| {
        assert!(!has_text(window, "Turn on Translucent window first."));
    });
}

#[gpui_kit::test]
fn a_folder_from_the_dialog_is_shown_in_the_field(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "sample");
    click(cx, window, "browse");
    cx.simulate_path_prompt_response(|_| Some(vec!["/tmp/chosen".into()]));
    cx.run_until_parked();
    assert_eq!(services.settings.get::<Sample>().folder, "/tmp/chosen");
    act(cx, window, |_, _| {});
    assert_eq!(field_text(cx, window, "sample.folder"), "/tmp/chosen");
    // Typing goes on from there.
    click(cx, window, "sample.folder");
    press(cx, window, &["end"]);
    type_text(cx, window, "/x");
    press(cx, window, &["enter"]);
    assert_eq!(services.settings.get::<Sample>().folder, "/tmp/chosen/x");
}

#[gpui_kit::test]
fn a_number_is_shown_as_it_is_stored(cx: &mut TestAppContext) {
    let services = setup_with_shell(cx);
    let level = || services.settings.get::<Sample>().level;
    let window = open_setting(cx, "sample.level");
    press(cx, window, &[mod_key!("a")]);
    type_text(cx, window, "7.4");
    // While the user may still be typing, the field is left alone.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(level(), 7);
    assert_eq!(field_text(cx, window, "sample.level"), "7.4");
    press(cx, window, &["enter"]);
    assert_eq!(field_text(cx, window, "sample.level"), "7");
    assert_eq!(level(), 7);
}

#[gpui_kit::test]
fn reset_takes_back_an_entry_that_was_refused(cx: &mut TestAppContext) {
    let services = setup_with_shell(cx);
    let window = open_setting(cx, "sample.level");
    press(cx, window, &[mod_key!("a")]);
    type_text(cx, window, "-");
    press(cx, window, &["enter"]);
    act(cx, window, |window, _| {
        assert!(has_text(window, "Enter a number."));
    });
    // The store has had the default all along.
    click(cx, window, "reset-sample.level");
    assert_eq!(field_text(cx, window, "sample.level"), "5");
    act(cx, window, |window, _| {
        assert!(!has_text(window, "Enter a number."));
    });
    assert_eq!(services.settings.get::<Sample>().level, 5);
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
    // The Kit's theme follows at once. Over glass the accent may have to be a little stronger.
    services
        .settings
        .set_value("appearance.glass", false)
        .unwrap();
    cx.run_until_parked();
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
    // A key that is needed for typing is refused, and the recording goes on.
    press(cx, window, &["a"]);
    assert_eq!(shortcut(), None);
    act(cx, window, |window, _| {
        assert!(has_text(window, "A is used for typing"));
    });
    // Would open the search of the page.
    press(cx, window, &["ctrl-f"]);
    assert_eq!(shortcut(), Some("Ctrl+F".parse().unwrap()));
    act(cx, window, |window, _| {
        assert!(!has_text(window, "A is used for typing"));
    });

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

#[gpui_kit::test]
fn search_finds_the_settings_of_sound(cx: &mut TestAppContext) {
    setup(cx);
    let page = pages::find("settings").unwrap();
    let (_view, window) = open(cx, |window, cx| MainWindow::new(page, window, cx));
    for (text, setting) in [
        ("sound in videos", "recorder.audio_codec"),
        ("sound files", "recorder.audio_files"),
        ("bitrate of sound", "recorder.audio_bitrate"),
        ("sample rate", "recorder.audio_rate"),
        ("bit depth in videos", "recorder.audio_bits"),
        ("bit depth of sound files", "recorder.audio_file_bits"),
        ("sounds and routes stay on", "routing.sounds_while_muted"),
    ] {
        press(cx, window, &[mod_key!("f"), mod_key!("a")]);
        type_text(cx, window, text);
        act(cx, window, |window, _| {
            let row = format!("setting-{setting}");
            assert!(window.try_find(row).is_some(), "{text}");
        });
    }
}

/// Whether the entry of a section is all within what can be seen of the list of sections.
fn section_is_in_view(cx: &mut TestAppContext, window: AnyWindowHandle, section: &str) -> bool {
    let mut is_in_view = false;
    act(cx, window, |window, _| {
        let list = window.find("settings-sections").bounds();
        let entry = window.find(format!("section-{section}")).bounds();
        is_in_view = entry.top() >= list.top()
            && entry.bottom() <= list.bottom()
            && entry.left() >= list.left()
            && entry.right() <= list.right();
    });
    is_in_view
}

/// In the smallest usual window the sections are longer than the page, and in a narrow one they are a row.
#[gpui_kit::test]
fn the_selected_section_is_brought_into_view(cx: &mut TestAppContext) {
    let (services, _) = setup(cx);
    let (page, window) = open(cx, SettingsPage::new);
    for (across, down) in [(880.0, 620.0), (420.0, 700.0)] {
        act(cx, window, |window, cx| {
            page.update(cx, |page, cx| page.show_section("general", window, cx));
        });
        cx.simulate_window_resize(window, size(px(across), px(down)));
        assert!(section_is_in_view(cx, window, "general"), "{across}");
        assert!(!section_is_in_view(cx, window, "ai"), "it all fits");
        for section in ["ai", "currency", "sample", "general"] {
            act(cx, window, |window, cx| {
                page.update(cx, |page, cx| page.show_section(section, window, cx));
            });
            assert!(section_is_in_view(cx, window, section), "{section}");
        }
        // It stays there in a window of another shape.
        act(cx, window, |window, cx| {
            page.update(cx, |page, cx| page.show_section("ai", window, cx));
        });
        cx.simulate_window_resize(window, size(px(across), px(down - 200.0)));
        assert!(section_is_in_view(cx, window, "ai"), "{across}");
    }
    cx.simulate_window_resize(window, size(px(880.0), px(620.0)));
    assert!(section_is_in_view(cx, window, "ai"), "beside the settings");
    drop(services);
}

/// The system reports a move the same way as a change of the size.
#[gpui_kit::test]
fn moving_the_window_leaves_the_list_of_sections_alone(cx: &mut TestAppContext) {
    setup(cx);
    let (page, window) = open(cx, SettingsPage::new);
    let small = size(px(880.0), px(420.0));
    cx.simulate_window_resize(window, small);
    act(cx, window, |window, cx| {
        page.update(cx, |page, cx| page.show_section("general", window, cx));
    });
    assert!(section_is_in_view(cx, window, "general"));
    act(cx, window, |window, cx| {
        let position = window.find("settings-sections").bounds().center();
        window.pointer_move(position, None, cx);
        let turn = gpui_kit::ScrollEvent {
            position,
            delta: gpui_kit::ScrollDelta::Lines(point(0.0, -100.0)),
            ..Default::default()
        };
        window.dispatch_event(gpui_kit::InputEvent::to_platform_input(turn), cx);
    });
    assert!(!section_is_in_view(cx, window, "general"));
    cx.simulate_window_resize(window, small);
    assert!(!section_is_in_view(cx, window, "general"), "moved");
    cx.simulate_window_resize(window, size(px(880.0), px(400.0)));
    assert!(section_is_in_view(cx, window, "general"), "resized");
}

#[gpui_kit::test]
fn a_link_to_a_setting_brings_its_section_into_view(cx: &mut TestAppContext) {
    let _services = setup_with_shell(cx);
    // Once with a new window, then with the one that is open.
    for (setting, section) in [
        ("sample.name", "sample"),
        ("general.start_minimized", "general"),
        ("sample.level", "sample"),
    ] {
        let window = open_setting(cx, setting);
        cx.simulate_window_resize(window, size(px(1080.0), px(720.0)));
        assert!(section_is_in_view(cx, window, section), "{setting}");
    }
}

#[gpui_kit::test]
fn the_row_of_sections_turns_with_the_wheel(cx: &mut TestAppContext) {
    setup(cx);
    let (page, window) = open(cx, SettingsPage::new);
    act(cx, window, |window, cx| {
        page.update(cx, |page, cx| page.show_section("currency", window, cx));
    });
    cx.simulate_window_resize(window, size(px(420.0), px(700.0)));
    assert!(section_is_in_view(cx, window, "currency"));
    // Down is to the right, as there is nothing below.
    for (by, section) in [(-1.0, "sample"), (1.0, "general")] {
        for _ in 0..60 {
            act(cx, window, |window, cx| {
                let position = window.find("settings-sections").bounds().center();
                window.pointer_move(position, None, cx);
                let turn = gpui_kit::ScrollEvent {
                    position,
                    delta: gpui_kit::ScrollDelta::Lines(point(0.0, 3.0 * by)),
                    ..Default::default()
                };
                window.dispatch_event(gpui_kit::InputEvent::to_platform_input(turn), cx);
            });
        }
        assert!(section_is_in_view(cx, window, section), "{section}");
    }
}

/// A long description is read in lines that are not much shorter than the row, with the control below them if
/// it is wide. No window of the application is so narrow that a short control has no place beside it.
#[gpui_kit::test]
fn no_control_squeezes_a_long_description(cx: &mut TestAppContext) {
    let (services, _) = setup(cx);
    let all = services.settings.all_descriptors();
    let mut sections: Vec<&str> = all.iter().map(|setting| &*setting.section).collect();
    sections.dedup();
    let (page, window) = open(cx, SettingsPage::new);
    let mut below = Vec::new();
    // The last is what a page gets at the largest interface scale.
    for across in [880.0, 600.0, 420.0, 350.0] {
        for section in &sections {
            act(cx, window, |window, cx| {
                page.update(cx, |page, cx| page.show_section(section, window, cx));
            });
            cx.simulate_window_resize(window, size(px(across), px(9000.0)));
            act(cx, window, |window, _| {
                for setting in all.iter().filter(|setting| setting.section == *section) {
                    let name = SharedString::from(format!("setting-{}", setting.id));
                    let row = window.find(name.clone()).bounds();
                    let scope = window.within(name);
                    let Some(text) = scope.try_find("description") else {
                        continue;
                    };
                    let control = scope.find("setting-control").bounds();
                    let is_long = text.label().is_some_and(|text| text.chars().count() > 100);
                    let share = text.bounds().size.width / row.size.width;
                    assert!(!is_long || share > 0.45, "{}: {share}", setting.id);
                    let width = text.bounds().size.width;
                    assert!(width >= px(200.0), "{} in {across}: {width:?}", setting.id);
                    if control.top() >= text.bounds().bottom() {
                        below.push((across as u32, setting.id.clone()));
                    } else {
                        let gap = control.left() - text.bounds().right();
                        assert!(gap >= px(12.0), "{}: {gap:?}", setting.id);
                    }
                }
            });
        }
    }
    let is_below = |across, id: &str| below.contains(&(across, id.to_owned()));
    assert!(is_below(880, "radial.capture"));
    assert!(!is_below(880, "radial.open_at") && !is_below(880, "radial.pointer_speed"));
    // A switch stays where it is.
    assert!(!is_below(420, "radial.show_cursor") && !is_below(420, "currency.download_rates"));
}

/// Rows of this width with a control that is neither short nor wide: with a long description and a short one.
struct MiddlingRows(f32);

impl Render for MiddlingRows {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let long = "What this setting does, in more words than fit into two lines. ".repeat(3);
        let row = |id: &'static str, about: String| {
            let control = div().id("middling").test_support().w(px(120.0)).h(px(20.0));
            SettingRow::new(id, "Title", about).render(control, cx)
        };
        div().w(px(self.0)).child(row("long", long)).child(row(
            "short",
            "What this setting does, briefly said here.".into(),
        ))
    }
}

/// Half of a narrow row is less than what every description gets.
#[gpui_kit::test]
fn a_long_description_never_gets_less_than_a_short_one(cx: &mut TestAppContext) {
    setup(cx);
    for (across, is_long_beside) in [(310.0, false), (360.0, false), (400.0, true)] {
        let (_, window) = open(cx, |_, _| MiddlingRows(across));
        act(cx, window, |window, _| {
            for name in ["long", "short"] {
                let row = window.find(name).bounds();
                let control = window.within(name).find("middling").bounds();
                let before = control.left() - row.left();
                let is_below =
                    control.top() - row.top() > row.bottom() - control.bottom() + px(8.0);
                assert!(
                    is_below || before >= px(224.0),
                    "{name} in {across}: {before:?}"
                );
                assert!(name == "short" || is_below != is_long_beside, "{across}");
            }
        });
    }
}

fn palette_settings(services: &Services) -> deck_palette::PaletteSettings {
    services.settings.get()
}

/// The settings of the palette, in a window high enough to need no scrolling.
fn open_palette_settings(cx: &mut TestAppContext) -> (Services, AnyWindowHandle) {
    let (services, _) = setup(cx);
    let window = cx.open_window(size(px(1000.0), px(3000.0)), |window, cx| {
        let page = cx.new(|cx| SettingsPage::new(window, cx));
        page.update(cx, |page, cx| page.show_section("palette", window, cx));
        Root::new(page, window, cx)
    });
    cx.run_until_parked();
    (services, window.into())
}

/// Opens the form for a new entry of this list.
fn add_to(cx: &mut TestAppContext, window: AnyWindowHandle, setting: &str) {
    let row = gpui_kit::SharedString::from(format!("setting-{setting}"));
    act(cx, window, |window, cx| {
        window.within(row).click("entry-add", cx)
    });
}

#[gpui_kit::test]
fn quick_links_are_added_changed_and_removed(cx: &mut TestAppContext) {
    let (services, window) = open_palette_settings(cx);
    let links = || palette_settings(&services).quick_links;
    add_to(cx, window, "palette.quick_links");
    // The form has the keyboard.
    type_text(cx, window, "Docs");
    click(cx, window, "entry-address");
    type_text(cx, window, "some words");
    press(cx, window, &["enter"]);
    act(cx, window, |window, _| {
        assert!(has_text(window, "neither an address nor the full path"));
    });
    assert_eq!(links(), []);
    press(cx, window, &[mod_key!("a")]);
    type_text(cx, window, "docs.rs/{query}");
    click(cx, window, "entry-keyword");
    type_text(cx, window, "d");
    click(cx, window, "entry-save");
    let link = links().pop().unwrap();
    assert_eq!((&*link.name, &*link.keyword), ("Docs", "d"));
    assert_eq!(link.target, "docs.rs/{query}");
    assert_eq!(link.browser, None);

    click(cx, window, "edit-Docs");
    type_text(cx, window, "Rust docs");
    click(cx, window, "entry-cancel");
    assert_eq!(links(), std::slice::from_ref(&link));
    click(cx, window, "edit-Docs");
    type_text(cx, window, "Rust docs");
    press(cx, window, &["enter"]);
    assert_eq!(links()[0].name, "Rust docs");

    click(cx, window, "remove-Rust docs");
    assert_eq!(links(), []);
    click(cx, window, "entry-undo");
    assert_eq!(links().len(), 1);
}

#[gpui_kit::test]
fn search_engines_are_switched_and_added(cx: &mut TestAppContext) {
    let (services, window) = open_palette_settings(cx);
    click(cx, window, "engine-bing");
    assert_eq!(palette_settings(&services).disabled_engines, ["bing"]);
    click(cx, window, "engine-bing");
    assert!(palette_settings(&services).disabled_engines.is_empty());

    // It does not come back on while something else has its keyword, and says so.
    click(cx, window, "engine-google");
    let taken = |settings: &mut deck_palette::PaletteSettings| {
        let link = deck_palette::settings::QuickLink {
            name: "Docs".into(),
            target: "https://docs.rs/{query}".into(),
            keyword: "g".into(),
            ..Default::default()
        };
        settings.quick_links = vec![link];
    };
    services.settings.update(taken).unwrap();
    click(cx, window, "engine-google");
    assert_eq!(palette_settings(&services).disabled_engines, ["google"]);
    act(cx, window, |window, _| {
        assert!(has_text(window, "Google stays off"));
    });
    let free = |settings: &mut deck_palette::PaletteSettings| settings.quick_links.clear();
    services.settings.update(free).unwrap();
    click(cx, window, "engine-google");
    assert!(palette_settings(&services).disabled_engines.is_empty());
    act(cx, window, |window, _| {
        assert!(window.try_find("entries-error").is_none());
    });

    add_to(cx, window, "palette.engines");
    type_text(cx, window, "Arch Wiki");
    click(cx, window, "entry-address");
    type_text(
        cx,
        window,
        "https://wiki.archlinux.org/index.php?search={query}",
    );
    press(cx, window, &["enter"]);
    let engine = palette_settings(&services).engines.pop().unwrap();
    assert_eq!((&*engine.id, &*engine.name), ("arch-wiki", "Arch Wiki"));
    assert!(engine.check().is_ok());
}

#[gpui_kit::test]
fn settings_that_other_pages_edit_lead_there(cx: &mut TestAppContext) {
    let (services, requests) = setup(cx);
    services.register_section::<deck_ai::AiSettings>();
    services.register_section::<deck_routing::RoutingConfig>();
    let (_page, window) = open_settings(cx, "routing");
    act(cx, window, |window, _| {
        assert!(
            window.try_find("add").is_none(),
            "nothing is typed into a table"
        );
        assert!(!has_text(window, "enabled = true"));
    });
    click(cx, window, "open-routing.channels");
    let asked: Vec<_> = requests.try_iter().collect();
    assert!(
        asked
            .iter()
            .any(|ask| matches!(ask, Request::OpenAt { page, part } if page == "app_router" && part == "apps")),
        "{asked:?}"
    );
    // A device that is not there now is shown by its name.
    let id = "routing.default_sink";
    (services.settings.set_value(id, "channel:music")).unwrap();
    cx.run_until_parked();
    act(cx, window, |window, _| {
        assert!(has_text(window, "Default output: Music (mixer channel)"));
        assert!(has_text(window, "Stream device: Automatic"));
    });

    let (_page, window) = open_settings(cx, "ai");
    for id in ["open-ai.providers", "open-ai.default_provider"] {
        click(cx, window, id);
        let asked: Vec<_> = requests.try_iter().collect();
        let leads = |ask: &Request| matches!(ask, Request::Invoke(invocation) if invocation.command.as_str() == "ai.providers");
        assert!(asked.iter().any(leads), "{asked:?}");
    }
}

#[gpui_kit::test]
fn sections_have_the_names_of_the_features(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    services.register_section::<deck_ai::AiSettings>();
    services.register_section::<deck_routing::RoutingConfig>();
    let (_page, window) = open_settings(cx, "general");
    act(cx, window, |window, _| {
        let label = |id: &'static str| window.find(id).label().unwrap().to_string();
        assert_eq!(label("section-ai"), "AI");
        assert_eq!(label("section-routing"), "Virtual audio devices");
        let top = |id: &'static str| window.find(id).bounds().top();
        assert!(top("section-general") < top("section-palette"));
        assert!(top("section-palette") < top("section-calculator"));
        assert!(top("section-routing") < top("section-ai"));
        assert!(
            top("section-ai") < top("section-sample"),
            "others come last"
        );
    });
}

#[gpui_kit::test]
fn the_palette_keeps_an_address_and_names_a_command(cx: &mut TestAppContext) {
    // The engine answers from a thread of its own.
    cx.executor().allow_parking();
    let (services, _requests) = setup(cx);
    let (view, window) = open_palette(cx);
    let choose = |cx: &mut TestAppContext, title: &str| {
        let index = view.read_with(cx, |view, _| {
            let actions = &view.selected_row().unwrap().actions;
            actions
                .iter()
                .position(|action| action.title.starts_with(title))
        });
        press(cx, window, &[mod_key!("k")]);
        for _ in 0..index.unwrap_or_else(|| panic!("no {title}")) {
            press(cx, window, &["down"]);
        }
        press(cx, window, &["enter"]);
    };
    type_text(cx, window, "https://docs.rs");
    assert_eq!(selected(cx, &view), "web:address");
    choose(cx, "Create Quick Link");
    type_text(cx, window, "Docs");
    press(cx, window, &["enter"]);
    let link = palette_settings(&services).quick_links.pop().unwrap();
    assert_eq!((&*link.name, &*link.target), ("Docs", "https://docs.rs/"));

    // The results are back, with the keyboard in the search field.
    press(cx, window, &[mod_key!("a")]);
    type_text(cx, window, "Docs");
    assert_eq!(selected(cx, &view), "link:Docs");
    choose(cx, "Set Alias");
    type_text(cx, window, "zq");
    press(cx, window, &["enter"]);
    press(cx, window, &[mod_key!("a")]);
    type_text(cx, window, "zq");
    assert_eq!(selected(cx, &view), "link:Docs");
    // Again, it is the same alias that changes. Escape leaves it.
    choose(cx, "Set Alias");
    type_text(cx, window, "x");
    press(cx, window, &["escape"]);
    assert_eq!(palette_settings(&services).aliases.len(), 1);
    assert_eq!(palette_settings(&services).aliases[0].alias, "zq");
}

#[gpui_kit::test]
fn a_right_click_resets_a_setting_and_removes_from_a_list(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "sample");
    let menus = Menus(window);
    let sample = || services.settings.get::<Sample>();
    menus.check_none(cx, "setting-sample.rate");
    services
        .settings
        .update::<Sample>(|sample| {
            sample.rate = 44_100;
            sample.tags = vec!["a".into(), "b".into()];
        })
        .unwrap();
    act(cx, window, |_, _| {});
    menus.check(cx, "setting-sample.rate", &["Reset to default"]);
    menus.take(cx, "setting-sample.rate", "Reset to default");
    assert_eq!(sample().rate, 48_000);
    menus.check_none(cx, "setting-sample.rate");

    // An entry has its own menu, and not that of the setting around it.
    menus.check(cx, ("item", 0_usize), &["Remove"]);
    menus.take(cx, ("item", 0_usize), "Remove");
    assert_eq!(sample().tags, ["b"]);

    menus.check(cx, "setting-sample.shortcut", &["Record shortcut"]);
    services
        .settings
        .update::<Sample>(|sample| sample.shortcut = Some("Ctrl+F5".parse().unwrap()))
        .unwrap();
    act(cx, window, |_, _| {});
    let of_shortcut = ["Change shortcut", "Remove shortcut", "Reset to default"];
    menus.check(cx, "setting-sample.shortcut", &of_shortcut);
    menus.take(cx, "setting-sample.shortcut", "Remove shortcut");
    assert_eq!(sample().shortcut, None);
}

/// A text field has a menu of its own, to paste with.
#[gpui_kit::test]
fn a_right_click_on_the_field_of_a_setting_is_for_the_field(cx: &mut TestAppContext) {
    let (services, _requests) = setup(cx);
    let (_page, window) = open_settings(cx, "sample");
    let menus = Menus(window);
    services
        .settings
        .update::<Sample>(|sample| {
            (sample.name, sample.key) = ("two".into(), "k".into());
            (sample.folder, sample.level) = ("/tmp".into(), 6);
            sample.tags = vec!["a".into(), "b".into()];
        })
        .unwrap();
    act(cx, window, |_, _| {});
    for field in ["sample.name", "sample.key", "sample.folder", "sample.tags"] {
        menus.check_field(cx, field);
        let row = SharedString::from(format!("setting-{field}"));
        let mut title = None;
        act(cx, window, |window, _| {
            let bounds = window.find(row).bounds();
            title = Some(bounds.origin + point(px(24.0), bounds.size.height / 2.0));
        });
        // Beside it, the menu is that of the setting.
        menus.right_click_at(cx, title.unwrap());
        assert_eq!(menus.items(cx), ["Reset to default"], "{field}");
        press(cx, window, &["escape"]);
    }
    let mut number = None;
    act(cx, window, |window, _| {
        let bounds = window.find("setting-sample.level").bounds();
        number = Some(point(bounds.right() - px(90.0), bounds.center().y));
    });
    menus.right_click_at(cx, number.unwrap());
    assert_eq!(menus.items(cx)[0], "Cut");
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_search_engine_and_a_link(cx: &mut TestAppContext) {
    use deck_palette::settings::{PaletteSettings, QuickLink};
    let (services, _requests) = setup(cx);
    let link = |name: &str| QuickLink {
        name: name.into(),
        target: format!("https://{name}.example"),
        keyword: String::new(),
        icon: None,
        browser: None,
    };
    let links = [link("first"), link("second")];
    services
        .settings
        .update::<PaletteSettings>(|palette| palette.quick_links = links.to_vec())
        .unwrap();
    let (_page, window) = open_settings(cx, "palette");
    // So high that nothing has to be scrolled.
    cx.simulate_window_resize(window, size(px(1000.0), px(4000.0)));
    let menus = Menus(window);
    let palette = || services.settings.get::<PaletteSettings>();

    let of_link = ["Edit", "Remove"];
    menus.check(cx, "entry-second", &of_link);
    menus.take(cx, "entry-second", "Edit");
    act(cx, window, |window, _| {
        assert!(window.try_find("entry-name").is_some());
    });
    press(cx, window, &["escape"]);
    menus.take(cx, "entry-first", "Remove");
    assert_eq!(palette().quick_links, links[1..]);

    // An engine that comes with the program can only be switched off.
    menus.check(cx, "entry-DuckDuckGo", &["Turn off"]);
    for _ in 0..2 {
        click(cx, window, "engine-duckduckgo");
    }
    menus.check_keys(cx, &["Turn off"]);
    menus.take(cx, "entry-DuckDuckGo", "Turn off");
    assert_eq!(palette().disabled_engines.len(), 1);
    menus.take(cx, "entry-DuckDuckGo", "Turn on");
    assert!(palette().disabled_engines.is_empty());
}

#[gpui_kit::test]
fn a_right_click_opens_the_actions_of_a_result_at_the_pointer(cx: &mut TestAppContext) {
    setup(cx);
    let log = use_numbers(cx, 6);
    let (view, window) = open_palette(cx);
    let dismissed = count_dismissals(cx, &view);
    let menus = Menus(window);
    let panel = |cx: &mut TestAppContext| {
        let mut found = None;
        act(cx, window, |window, _| {
            let panel = window.try_find("palette-actions-panel");
            found = panel.map(|panel| panel.bounds());
        });
        found
    };
    menus.right_click(cx, ("row", 2_usize));
    assert_eq!(selected(cx, &view), "row-2");
    let place = panel(cx).expect("the actions");
    act(cx, window, |window, _| {
        let (at, whole) = (
            window.find(("row", 2_usize)).bounds().center(),
            window.viewport_size(),
        );
        assert!((place.left() - at.x).abs() < px(2.0), "{place:?} {at:?}");
        let is_below = (place.top() - at.y).abs() < px(2.0);
        assert!(is_below || place.bottom() > whole.height - px(24.0));
        for (index, title) in ["Open", "Copy", "Delete"].iter().enumerate() {
            let action = window.find(("palette-action", index));
            assert_eq!(action.label(), Some(*title));
        }
    });
    // Escape closes them, and not the palette.
    press(cx, window, &["escape"]);
    assert!(panel(cx).is_none());
    assert_eq!(*dismissed.borrow(), 0);

    // Another one, and a click elsewhere.
    menus.right_click(cx, ("row", 3_usize));
    menus.right_click(cx, ("row", 0_usize));
    assert_eq!(selected(cx, &view), "row-0");
    assert!(panel(cx).is_some());
    click(cx, window, "palette-search");
    assert!(panel(cx).is_none());
    assert!(log.borrow().activated.is_empty());

    menus.right_click(cx, ("row", 1_usize));
    act(cx, window, |window, cx| {
        window.click(("palette-action", 1_usize), cx);
    });
    assert_eq!(log.borrow().activated, [("row-1".into(), "copy".into())]);
    assert!(panel(cx).is_none());

    // With the keyboard, where the button opens them.
    for key in ["shift-f10", "menu"] {
        press(cx, window, &[key]);
        assert!(panel(cx).is_some(), "{key}");
        press(cx, window, &["escape"]);
        assert!(panel(cx).is_none(), "{key}");
    }
    press(cx, window, &["shift-f10", "down", "down", "enter"]);
    assert_eq!(
        log.borrow().activated.last(),
        Some(&("row-1".into(), "delete".into()))
    );
}
