//! The Macros page, used as a user does, over stand-ins for the devices.

use deck_core::command::{Command, Invocation};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::{Shortcut, Trigger};
use deck_input::{FocusedWindow, WindowEvents, WindowWatcher};
use deck_macros::{
    Action, ActionPath, Macro, MacroId, PathSegment, Phase, RepeatCount, TriggerMode,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window, px, size};
use rizzy_deck::pages::macros::{MacroEditor, MacrosPage};
use rizzy_deck::services::Backends;
use rizzy_deck::services::headless::{Headless, settle};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

fn act(cx: &mut TestAppContext, window: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn tap(key: Key) -> Action {
    Action::KeyTap {
        key,
        modifiers: Modifiers::NONE,
        hold_ms: None,
    }
}

fn wait(ms: u64) -> Action {
    Action::Delay { ms, max_ms: None }
}

/// A macro with a shortcut.
fn makro(id: &str, keys: &str, press: Vec<Action>) -> Macro {
    let mut makro = Macro::new(id);
    makro.id = MacroId::new(id);
    makro.trigger.shortcut = Some(keys.parse().unwrap());
    makro.press = press;
    makro
}

fn top(index: usize) -> ActionPath {
    ActionPath::top(Phase::Press, index)
}

fn library(app: &Headless) -> Vec<Macro> {
    let macros = app.services.macros.list();
    macros.iter().map(|makro| makro.as_ref().clone()).collect()
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let place = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &place);
        } else {
            std::fs::copy(entry.path(), place).unwrap();
        }
    }
}

/// The macros that run now.
fn active(stage: &Stage) -> Vec<MacroId> {
    let engine = stage.app.services.macros.engine().unwrap();
    engine
        .active()
        .into_iter()
        .map(|active| active.id)
        .collect()
}

/// The page over stand-ins, with some macros.
struct Stage {
    app: Headless,
    page: Entity<MacrosPage>,
    window: AnyWindowHandle,
    folder: TempDir,
}

impl Stage {
    fn new(cx: &mut TestAppContext, macros: Vec<Macro>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        Self::with(cx, folder, app, macros)
    }

    fn with(cx: &mut TestAppContext, folder: TempDir, app: Headless, macros: Vec<Macro>) -> Self {
        let count = macros.len();
        for makro in macros {
            app.services.macros.save(makro).unwrap();
        }
        app.install(cx);
        let (page, window) = app.open_page::<MacrosPage>(cx);
        settle(cx, "the list", |cx| {
            page.read_with(cx, |page, _| page.macros().len() == count)
        });
        Self {
            app,
            page,
            window,
            folder,
        }
    }

    fn act(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App)) {
        act(cx, self.window, f);
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        self.act(cx, |window, cx| window.press(keys, cx));
    }

    fn input(&self, cx: &mut TestAppContext, text: &str) {
        self.act(cx, |window, cx| window.input(text, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = gpui_kit::SharedString::from(id.to_owned());
        let mut found = false;
        self.act(cx, |window, _| found = window.try_find(id).is_some());
        found
    }

    fn open(&self, cx: &mut TestAppContext, id: &str) {
        let id = MacroId::new(id);
        let page = self.page.clone();
        self.act(cx, |window, cx| {
            page.update(cx, |page, cx| page.open(&id, window, cx));
        });
    }

    fn editor(&self, cx: &mut TestAppContext) -> Entity<MacroEditor> {
        self.page
            .read_with(cx, |page, _| page.editor().cloned())
            .expect("a macro is open")
    }

    /// Gives the list of actions the keyboard, with an action selected.
    fn select(&self, cx: &mut TestAppContext, index: usize) {
        let editor = self.editor(cx);
        self.act(cx, |window, cx| {
            editor.update(cx, |editor, cx| {
                editor.select(Some(top(index)), false, window, cx);
                editor.focus_actions(window, cx);
            });
        });
    }

    fn draft(&self, cx: &mut TestAppContext) -> Macro {
        self.editor(cx)
            .read_with(cx, |editor, _| editor.draft().clone())
    }

    fn names(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.page.read_with(cx, |page, _| {
            page.macros()
                .iter()
                .map(|makro| makro.name.clone())
                .collect()
        })
    }

    /// Waits until the engine and the disk have the macros like this.
    fn saved(&self, cx: &mut TestAppContext, what: &str, is: impl Fn(&[Macro]) -> bool) {
        settle(cx, what, |_| is(&library(&self.app)));
    }
}

#[gpui_kit::test]
fn a_new_macro_is_named_saved_and_gets_its_shortcut_at_once(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, Vec::new());
    stage.click(cx, "new-macro");
    // The name is selected, so typing replaces it.
    stage.input(cx, "Greeting");
    stage.saved(cx, "the name", |macros| {
        macros.len() == 1 && macros[0].name == "Greeting"
    });

    // Recording the shortcut, and what the desktop registers then.
    stage.click(cx, "record");
    settle(cx, "the recording", |_| {
        stage
            .app
            .keys
            .finish_capture(Ok("Ctrl+Alt+G".parse().unwrap()))
    });
    let id = stage.draft(cx).id;
    let wanted: Shortcut = "Ctrl+Alt+G".parse().unwrap();
    settle(cx, "the shortcut", |_| {
        let bound = stage.app.keys.bound();
        let mut own = bound
            .iter()
            .filter(|spec| spec.id == format!("macros:{id}"));
        own.any(|spec| spec.shortcut == wanted && !spec.pass_through)
    });

    // The rest of the trigger.
    stage.act(cx, |window, cx| window.within("mode").click(1_usize, cx));
    assert!(matches!(
        stage.draft(cx).trigger.mode,
        TriggerMode::Hold { .. }
    ));
    stage.click(cx, "pass-through");
    settle(cx, "passing the keys on", |_| {
        stage.app.keys.bound().iter().any(|spec| spec.pass_through)
    });

    // Another start reads the same macro.
    let draft = stage.draft(cx);
    stage.saved(cx, "the macro", |macros| macros == [draft.clone()]);
    drop(stage.app);
    let again = Headless::start(stage.folder.path()).unwrap();
    settle(cx, "the next start", |_| library(&again) == [draft.clone()]);
}

#[gpui_kit::test]
fn actions_are_added_and_filled_in_from_the_catalog(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", Vec::new())]);
    stage.open(cx, "one");
    stage.click(cx, "press-add");
    stage.input(cx, "tap key");
    stage.press(cx, "enter");
    assert!(matches!(
        stage.draft(cx).press.as_slice(),
        [Action::KeyTap { .. }]
    ));

    // The new action is open: its key comes from the raw events, so any key does.
    stage.click(cx, "capture-key");
    stage.app.keys.raw(Trigger::Key(Key::F20), true);
    settle(cx, "the key", |cx| {
        matches!(
            stage.draft(cx).press.as_slice(),
            [Action::KeyTap { key: Key::F20, .. }]
        )
    });

    // From the keyboard alone, behind the selected action.
    stage.select(cx, 0);
    stage.press(cx, "a");
    stage.input(cx, "type text");
    stage.press(cx, "enter");
    let draft = stage.draft(cx);
    assert!(matches!(
        draft.press.as_slice(),
        [Action::KeyTap { .. }, Action::TypeText { .. }]
    ));
    stage.act(cx, |window, cx| {
        window.within("action-form").click("text", cx);
    });
    stage.input(cx, "Hello");
    stage.saved(
        cx,
        "the text",
        |macros| matches!(&macros[0].press[1], Action::TypeText { text, .. } if text == "Hello"),
    );
}

#[gpui_kit::test]
fn a_command_and_its_arguments_are_chosen_from_the_registry(cx: &mut TestAppContext) {
    let action = Action::InvokeCommand(Invocation::new("gone.away"));
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![action])]);
    let command = Command::new("lamp.switch", "Switch the Lamp");
    stage
        .app
        .services
        .commands
        .register(command, Arc::new(|_| Ok(())));
    stage.open(cx, "one");
    // The engine says what is wrong next to the action.
    assert!(stage.shows(cx, "press.0-problem"));

    let editor = stage.editor(cx);
    stage.act(cx, |window, cx| {
        editor.update(cx, |editor, cx| {
            editor.select(Some(top(0)), true, window, cx);
        });
    });
    stage.click(cx, "choose-command");
    stage.input(cx, "lamp");
    stage.press(cx, "enter");
    stage.saved(cx, "the command", |macros| {
        macros[0].press == [Action::InvokeCommand(Invocation::new("lamp.switch"))]
    });
    settle(cx, "the all-clear", |cx| {
        !stage.shows(cx, "press.0-problem")
    });
}

#[gpui_kit::test]
fn actions_move_by_keyboard_and_by_dragging(cx: &mut TestAppContext) {
    let block = Action::Repeat {
        count: RepeatCount::Times(2),
        actions: vec![wait(5)],
    };
    let actions = vec![tap(Key::A), tap(Key::B), block.clone()];
    let stage = Stage::new(cx, vec![makro("one", "F13", actions)]);
    stage.open(cx, "one");
    stage.select(cx, 0);
    stage.press(cx, "alt-down");
    assert_eq!(
        stage.draft(cx).press,
        [tap(Key::B), tap(Key::A), block.clone()]
    );
    // Past the block, and from there to the end of it.
    stage.press(cx, "alt-down");
    stage.press(cx, "alt-right");
    let inside = stage.draft(cx).press;
    assert_eq!(inside.len(), 2, "{inside:?}");
    assert!(matches!(&inside[1], Action::Repeat { actions, .. } if actions.len() == 2));
    let selected = stage.editor(cx).read_with(cx, |editor, _| {
        editor.selected().map(|path| path.segments.len())
    });
    assert_eq!(selected, Some(2));

    stage.act(cx, |window, cx| {
        window.drag_to("press.1", "press.0", cx);
    });
    assert!(matches!(
        stage.draft(cx).press.as_slice(),
        [Action::Repeat { .. }, Action::KeyTap { key: Key::B, .. }]
    ));
}

#[gpui_kit::test]
fn every_change_can_be_undone_and_redone(cx: &mut TestAppContext) {
    let start = vec![tap(Key::A), wait(20)];
    let stage = Stage::new(cx, vec![makro("one", "F13", start.clone())]);
    stage.open(cx, "one");
    stage.select(cx, 1);
    stage.press(cx, "secondary-d");
    stage.press(cx, "space");
    let off = stage.draft(cx).press;
    // An action that is off is still in the file, and the engine does not run it.
    assert_eq!(
        off[2],
        Action::Repeat {
            count: RepeatCount::Times(0),
            actions: vec![wait(20)]
        }
    );
    stage.press(cx, "delete");
    assert_eq!(stage.draft(cx).press, start);

    stage.press(cx, "secondary-z");
    assert_eq!(stage.draft(cx).press, off);
    stage.click(cx, "undo");
    stage.click(cx, "undo");
    assert_eq!(stage.draft(cx).press, start);
    stage.press(cx, "secondary-shift-z");
    stage.click(cx, "redo");
    assert_eq!(stage.draft(cx).press, off);
    stage.saved(cx, "what was redone", |macros| macros[0].press == off);
}

#[gpui_kit::test]
fn the_list_is_searched_ordered_and_keeps_its_order(cx: &mut TestAppContext) {
    let macros = ["alpha", "beta", "gamma"]
        .iter()
        .zip(["F13", "F14", "F15"])
        .map(|(id, keys)| makro(id, keys, vec![wait(1)]))
        .collect();
    let stage = Stage::new(cx, macros);
    assert_eq!(stage.names(cx), ["alpha", "beta", "gamma"]);
    stage.click(cx, "macro-alpha");
    stage.press(cx, "alt-down");
    assert_eq!(stage.names(cx), ["beta", "alpha", "gamma"]);
    stage.act(cx, |window, cx| {
        window.drag_to("macro-gamma", "macro-beta", cx);
    });
    assert_eq!(stage.names(cx), ["gamma", "beta", "alpha"]);

    // A copy comes behind its original, without the keys that would clash.
    stage.click(cx, "macro-beta");
    stage.press(cx, "secondary-d");
    assert_eq!(stage.names(cx), ["gamma", "beta", "beta copy", "alpha"]);
    assert_eq!(stage.draft(cx).trigger.shortcut, None);

    // Deleting can be taken back.
    stage.click(cx, "macro-gamma");
    stage.press(cx, "delete");
    stage.saved(cx, "the deletion", |macros| macros.len() == 3);
    stage.click(cx, "restore");
    assert_eq!(stage.names(cx), ["gamma", "beta", "beta copy", "alpha"]);
    stage.saved(cx, "the return", |macros| macros.len() == 4);

    stage.click(cx, "macros-search");
    stage.input(cx, "alp");
    assert!(stage.shows(cx, "macro-alpha"));
    assert!(!stage.shows(cx, "macro-beta"));

    // The next start has them in the same order.
    stage.app.services.settings.save().unwrap();
    let again = tempfile::tempdir().unwrap();
    for name in ["data", "config"] {
        copy(&stage.folder.path().join(name), &again.path().join(name));
    }
    let app = Headless::start(again.path()).unwrap();
    let mut cx = cx.new_app();
    let cx = &mut cx;
    app.install(cx);
    let (page, _) = app.open_page::<MacrosPage>(cx);
    settle(cx, "the list", |cx| {
        page.read_with(cx, |page, _| page.macros().len() == 4)
    });
    let names: Vec<_> = page.read_with(cx, |page, _| {
        let macros = page.macros().iter();
        macros.map(|makro| makro.name.clone()).collect()
    });
    assert_eq!(names, ["gamma", "beta", "beta copy", "alpha"]);
}

#[gpui_kit::test]
fn a_macro_that_is_off_has_no_shortcut(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1)])]);
    let is_bound = |stage: &Stage| {
        let bound = stage.app.keys.bound();
        bound.iter().any(|spec| spec.id == "macros:one")
    };
    settle(cx, "the shortcut", |_| is_bound(&stage));
    stage.click(cx, "enable-one");
    settle(cx, "its end", |_| !is_bound(&stage));
    assert!(!stage.draft(cx).enabled);
    stage.click(cx, "macro-enabled");
    settle(cx, "its return", |_| is_bound(&stage));
}

#[gpui_kit::test]
fn recorded_keys_are_trimmed_and_added(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1)])]);
    stage.open(cx, "one");
    stage.click(cx, "record-actions");
    assert!(stage.shows(cx, "recording"));
    for key in [Key::H, Key::I, Key::J] {
        for down in [true, false] {
            stage.app.keys.raw(Trigger::Key(key), down);
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    stage.app.keys.raw(Trigger::Key(Key::Escape), true);
    settle(cx, "the end of the recording", |cx| {
        stage.shows(cx, "use-recording")
    });
    stage.click(cx, "keep-waits");
    // Not the first key: the lines are the key, a wait, the next key and so on.
    stage.act(cx, |window, cx| {
        window.within("recorded-list").click(("from", 2_usize), cx);
    });
    stage.click(cx, "use-recording");
    // How long the keys were down is a matter of milliseconds, so only the keys count here.
    assert!(matches!(
        stage.draft(cx).press.as_slice(),
        [
            Action::Delay { ms: 1, .. },
            Action::KeyTap { key: Key::I, .. },
            Action::KeyTap { key: Key::J, .. }
        ]
    ));
    assert!(!stage.shows(cx, "use-recording"));
    // One step back, as it was one change.
    stage.click(cx, "undo");
    assert_eq!(stage.draft(cx).press, [wait(1)]);
}

#[gpui_kit::test]
fn a_test_run_counts_down_runs_once_and_can_be_stopped(cx: &mut TestAppContext) {
    let click = Action::MouseClick {
        button: MouseButton::Left,
        count: 1,
    };
    let mut one = makro("one", "F13", vec![click]);
    // Being off does not matter to a test.
    one.enabled = false;
    let stage = Stage::new(cx, vec![one, makro("slow", "F14", vec![wait(600_000)])]);
    stage.open(cx, "one");
    stage.click(cx, "test-run");
    let is_testing = |stage: &Stage, cx: &mut TestAppContext| {
        stage.editor(cx).read_with(cx, |e, _| e.is_testing())
    };
    assert!(is_testing(&stage, cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(stage.app.typed.events().is_empty());
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    settle(cx, "the click", |_| stage.app.typed.events().len() == 2);
    settle(cx, "the end", |cx| !is_testing(&stage, cx));
    assert!(stage.shows(cx, "test-status"));

    // Stopped during the countdown, nothing runs.
    stage.click(cx, "test-run");
    stage.click(cx, "test-run");
    assert!(!is_testing(&stage, cx));
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert!(active(&stage).is_empty());

    // Stopped while it runs.
    stage.open(cx, "slow");
    stage.click(cx, "test-run");
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    settle(cx, "the run", |_| !active(&stage).is_empty());
    stage.click(cx, "test-run");
    settle(cx, "the stop", |cx| !is_testing(&stage, cx));
    settle(cx, "the engine", |_| active(&stage).is_empty());
}

#[gpui_kit::test]
fn the_list_shows_what_runs_and_stops_all_of_it(cx: &mut TestAppContext) {
    let mut held = makro("held", "F13", vec![wait(1)]);
    held.trigger.mode = TriggerMode::Hold { repeat: false };
    let mut looping = makro("loop", "F14", vec![wait(50)]);
    looping.trigger.mode = TriggerMode::Toggle;
    let stage = Stage::new(cx, vec![held, looping]);
    settle(cx, "the shortcuts", |_| stage.app.keys.bound().len() >= 2);
    assert!(!stage.shows(cx, "stop-all"));
    stage.app.keys.press("macros:held");
    stage.app.keys.press("macros:loop");
    settle(cx, "both", |_| active(&stage).len() == 2);
    settle(cx, "the button", |cx| stage.shows(cx, "stop-all"));
    stage.click(cx, "stop-all");
    settle(cx, "the stop", |_| active(&stage).is_empty());
    settle(cx, "the end of the button", |cx| {
        !stage.shows(cx, "stop-all")
    });
}

/// A desktop whose focused window a test changes.
#[derive(Clone, Default)]
struct Desktop(Arc<Mutex<Vec<deck_core::flume::Sender<Option<FocusedWindow>>>>>);

fn focused(process: &str) -> FocusedWindow {
    FocusedWindow {
        app_id: process.to_owned(),
        title: String::new(),
        pid: Some(1),
        process: Some(process.to_owned()),
        executable: None,
    }
}

impl WindowWatcher for Desktop {
    fn backend(&self) -> &'static str {
        "a test"
    }

    fn current(&self) -> deck_input::Result<Option<FocusedWindow>> {
        Ok(Some(focused("rizzy-deck")))
    }

    fn watch(&self) -> deck_input::Result<WindowEvents> {
        let (sender, receiver) = deck_core::flume::unbounded();
        sender.send(Some(focused("rizzy-deck"))).unwrap();
        self.0.lock().unwrap().push(sender);
        Ok(WindowEvents::from_receiver(receiver))
    }

    fn windows(&self) -> deck_input::Result<Vec<FocusedWindow>> {
        Ok(vec![focused("gedit"), focused("krita")])
    }
}

#[gpui_kit::test]
fn apps_come_from_the_next_window_and_from_those_that_are_open(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let desktop = Desktop::default();
    let shared = desktop.clone();
    let backends = Backends {
        windows: Some(Arc::new(move || Ok(Box::new(shared.clone()) as _))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    let stage = Stage::with(cx, folder, app, vec![makro("one", "F13", vec![wait(1)])]);
    stage.open(cx, "one");
    settle(cx, "the watcher", |_| !desktop.0.lock().unwrap().is_empty());

    stage.act(cx, |window, cx| window.within("Works in").click("add", cx));
    // The first entry is the next window.
    stage.press(cx, "enter");
    assert!(stage.draft(cx).target_apps.is_empty());
    for sender in desktop.0.lock().unwrap().iter() {
        sender.send(Some(focused("factorio"))).unwrap();
    }
    settle(cx, "the app", |cx| {
        stage.draft(cx).target_apps.allow == ["factorio"]
    });

    stage.act(cx, |window, cx| window.within("Never in").click("add", cx));
    stage.input(cx, "krit");
    stage.press(cx, "enter");
    assert_eq!(stage.draft(cx).target_apps.deny, ["krita"]);
    stage.saved(cx, "the apps", |macros| {
        macros[0].target_apps.deny == ["krita"]
    });
}

#[gpui_kit::test]
fn the_macros_of_pushie_are_imported(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, Vec::new());
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck-macros/tests/fixtures/pushie");
    let page = stage.page.clone();
    stage.act(cx, |window, cx| {
        page.update(cx, |page, cx| page.import_from(from, window, cx));
    });
    settle(cx, "the import", |cx| stage.shows(cx, "notice-import"));
    let names = stage.names(cx);
    assert!(!names.is_empty());
    stage.saved(cx, "the files", |macros| macros.len() == names.len());
    stage.click(cx, "dismiss-import");
    assert!(!stage.shows(cx, "notice-import"));

    // A folder without any says so and changes nothing.
    let empty = stage.folder.path().join("nothing");
    let page = stage.page.clone();
    stage.act(cx, |window, cx| {
        page.update(cx, |page, cx| page.import_from(empty, window, cx));
    });
    settle(cx, "the answer", |cx| stage.shows(cx, "notice-import"));
    assert_eq!(stage.names(cx), names);
}

#[gpui_kit::test]
fn a_narrow_window_shows_the_list_or_the_editor(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1)])]);
    cx.simulate_window_resize(stage.window, size(px(560.0), px(520.0)));
    assert!(stage.shows(cx, "macro-one"));
    assert!(!stage.shows(cx, "macro-name"));
    stage.click(cx, "macro-one");
    assert!(stage.shows(cx, "macro-name"));
    assert!(!stage.shows(cx, "macro-one"));
    stage.click(cx, "back");
    assert!(stage.shows(cx, "macro-one"));
    // The list has the keyboard again.
    stage.press(cx, "enter");
    assert!(stage.shows(cx, "macro-name"));
}

#[gpui_kit::test]
fn a_folder_that_cannot_be_used_is_explained(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("macros"), "in the way").unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let (page, window) = app.open_page::<MacrosPage>(cx);
    settle(cx, "the reason", |_| app.services.macros.engine().is_err());
    act(cx, window, |window, _| {
        assert!(window.try_find("new-macro").is_none());
        assert!(window.try_find("macros-list").is_none());
    });
    // The shortcut for a new macro does nothing then.
    act(cx, window, |window, cx| {
        page.update(cx, |page, cx| page.create(window, cx));
    });
    assert!(page.read_with(cx, |page, _| page.macros().is_empty()));
}

#[gpui_kit::test]
fn nested_actions_are_chosen_with_the_keyboard(cx: &mut TestAppContext) {
    let block = Action::IfFocused {
        apps: vec!["gedit".into()],
        then: vec![tap(Key::A)],
        otherwise: vec![tap(Key::B)],
    };
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![block, wait(1)])]);
    stage.open(cx, "one");
    stage.select(cx, 0);
    stage.press(cx, "down");
    stage.press(cx, "down");
    let selected = stage
        .editor(cx)
        .read_with(cx, |editor, _| editor.selected().cloned());
    assert_eq!(
        selected.map(|path| path.segments),
        Some(vec![
            PathSegment::Index(0),
            PathSegment::Otherwise,
            PathSegment::Index(0)
        ])
    );
    stage.press(cx, "end");
    stage.press(cx, "delete");
    assert_eq!(stage.draft(cx).press.len(), 1);
}
