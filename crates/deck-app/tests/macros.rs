//! The Macros page, used as a user does, over stand-ins for the devices.

#[path = "support/menu.rs"]
mod menu;

use deck_core::command::{Command, Invocation};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::{Shortcut, Trigger};
use deck_hotkeys::{BackendKind, BackendStatus, MoreModifiers};
use deck_input::{
    Backend, FocusedWindow, Point, Recorder, Rect, SimulatedEvent, Simulator, WindowEvents,
    WindowWatcher,
};
use deck_macros::{
    Action, ActionPath, Macro, MacroId, MicRules, PathSegment, Phase, RepeatCount, TriggerMode,
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, Focusable as _, TestAppContext, Window, px, size,
};
use menu::Menus;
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

    /// Whether the list of actions has the keyboard.
    fn is_in_actions(&self, cx: &mut TestAppContext) -> bool {
        let editor = self.editor(cx);
        let mut is_focused = false;
        self.act(cx, |window, cx| {
            is_focused = editor.focus_handle(cx).is_focused(window);
        });
        is_focused
    }

    /// Lets the countdown of a test run pass.
    fn count_down(&self, cx: &mut TestAppContext) {
        for _ in 0..3 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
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
    for down in [true, false] {
        stage.app.keys.raw(Trigger::Key(Key::F20), down);
    }
    settle(cx, "the key", |cx| {
        matches!(
            stage.draft(cx).press.as_slice(),
            [Action::KeyTap { key: Key::F20, .. }]
        )
    });

    // The keyboard is the page's again a moment after the key is up.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();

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
fn a_press_is_added_with_its_release_which_follows_its_key(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", Vec::new())]);
    stage.open(cx, "one");
    stage.click(cx, "press-add");
    stage.input(cx, "press key");
    stage.press(cx, "enter");
    let draft = stage.draft(cx);
    let [Action::KeyDown { key: down }, Action::KeyUp { key: up }] = draft.press.as_slice() else {
        panic!("{:?}", draft.press);
    };
    assert_eq!(down, up);

    // The press is the one that is open.
    stage.click(cx, "capture-key");
    for down in [true, false] {
        stage.app.keys.raw(Trigger::Key(Key::F20), down);
    }
    settle(cx, "the key of both", |cx| {
        let draft = stage.draft(cx);
        let both = [
            Action::KeyDown { key: Key::F20 },
            Action::KeyUp { key: Key::F20 },
        ];
        draft.press == both
    });

    // A release that is added alone stays alone.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    stage.select(cx, 1);
    stage.press(cx, "a");
    stage.input(cx, "release key");
    stage.press(cx, "enter");
    assert_eq!(stage.draft(cx).press.len(), 3);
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
    stage.click(cx, "undo-removal");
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

/// As on a Wayland desktop.
#[gpui_kit::test]
fn without_the_keyboard_of_the_system_nothing_pretends_to_record(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1)])]);
    stage.app.keys.hide_keyboard();
    stage.open(cx, "one");
    stage.click(cx, "record-actions");
    assert!(!stage.shows(cx, "recording"));
    stage.act(cx, |window, _| {
        assert!(window.try_find("no-actions").is_none(), "it has one");
        let problem = window.find("record-problem");
        let text = problem.label().unwrap_or_default();
        assert!(
            text.contains("the test hides it. Add the actions"),
            "{text}"
        );
        assert!(window.try_find("record-again").is_none(), "it cannot help");
    });
}

#[gpui_kit::test]
fn a_new_macro_on_wayland_promises_nothing_the_desktop_does_not_do(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, Vec::new());
    let label = |cx: &mut TestAppContext, id: &'static str| {
        let mut label = String::new();
        stage.act(cx, |window, _| {
            label = window.find(id).label().unwrap_or_default().to_string();
        });
        label
    };
    stage.click(cx, "new-macro");
    assert!(label(cx, "no-actions").contains("or record"));
    assert_eq!(
        label(cx, "Pass the keys on-note"),
        "The focused app gets them, too."
    );

    stage.app.keys.hide_keyboard();
    stage.app.keys.report(|status| {
        status.backends = vec![BackendStatus {
            backend: BackendKind::Portal,
            available: true,
            message: String::new(),
        }];
    });
    settle(cx, "the news", |_| {
        !stage.app.services.shortcuts.can_capture()
    });
    // Neither with the switch off nor on, and without a shortcut.
    for _ in 0..2 {
        stage.click(cx, "pass-through");
        assert_eq!(
            label(cx, "Pass the keys on-note"),
            "The desktop keeps these keys, so the app does not get them."
        );
    }
    assert_eq!(
        label(cx, "no-actions"),
        "No actions yet. Add them one by one."
    );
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
    // The description comes back by itself.
    assert!(!stage.shows(cx, "macro-description"));
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    assert!(!stage.shows(cx, "test-status") && stage.shows(cx, "macro-description"));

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
        ..FocusedWindow::default()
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

    stage.click(cx, "trigger-summary");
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
fn the_service_imports_the_macros_of_pushie(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, Vec::new());
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck-macros/tests/fixtures/pushie");
    let macros = stage.app.services.macros.clone();
    let count = macros.import_pushie(&from).unwrap().imported.len();
    assert!(count > 0);
    assert_eq!(macros.list().len(), count);
    // The page follows the service.
    settle(cx, "the list", |cx| stage.names(cx).len() == count);

    // A folder that is not there changes nothing.
    let empty = stage.folder.path().join("nothing");
    assert!(macros.import_pushie(&empty).is_err());
    assert_eq!(macros.list().len(), count);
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

#[gpui_kit::test]
fn tab_reaches_the_list_and_the_actions(cx: &mut TestAppContext) {
    let macros = vec![
        makro("one", "F13", vec![wait(1), wait(2)]),
        makro("two", "F14", Vec::new()),
    ];
    let stage = Stage::new(cx, macros);
    stage.open(cx, "one");
    stage.click(cx, "macro-name");
    let mut steps = 0;
    while !stage.is_in_actions(cx) {
        stage.press(cx, "tab");
        steps += 1;
        assert!(steps < 20, "Tab never came to the actions");
    }
    // The arrow keys go on from the first action.
    let selected = |stage: &Stage, cx: &mut TestAppContext| {
        stage.editor(cx).read_with(cx, |e, _| e.selected().cloned())
    };
    assert_eq!(selected(&stage, cx), Some(top(0)));
    stage.press(cx, "down");
    assert_eq!(selected(&stage, cx), Some(top(1)));

    // On to the list, where the arrow keys choose a macro.
    let mut steps = 0;
    while stage.draft(cx).id.as_str() == "one" {
        stage.press(cx, "tab");
        if !stage.is_in_actions(cx) {
            stage.press(cx, "down");
        }
        steps += 1;
        // The pages in the sidebar come first.
        let most = 20 + rizzy_deck::pages::all().len();
        assert!(steps < most, "Tab never came to the list");
    }

    // A macro without actions has nothing to choose there, so Tab goes to the button.
    stage.click(cx, "macro-name");
    for _ in 0..30 {
        stage.press(cx, "tab");
        assert!(!stage.is_in_actions(cx));
    }
}

#[gpui_kit::test]
fn a_macro_is_dropped_where_the_line_shows(cx: &mut TestAppContext) {
    let macros = ["alpha", "beta", "gamma"]
        .iter()
        .zip(["F13", "F14", "F15"])
        .map(|(id, keys)| makro(id, keys, vec![wait(1)]))
        .collect();
    let stage = Stage::new(cx, macros);
    stage.act(cx, |window, cx| {
        window.drag_to("macro-alpha", "macro-gamma", cx);
    });
    assert_eq!(stage.names(cx), ["beta", "alpha", "gamma"]);
    stage.act(cx, |window, cx| {
        window.drag_to("macro-beta", "macros-end", cx);
    });
    assert_eq!(stage.names(cx), ["alpha", "gamma", "beta"]);
}

#[gpui_kit::test]
fn the_keyboard_is_the_pages_again_after_a_recording(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1)])]);
    stage.open(cx, "one");
    stage.click(cx, "record-actions");
    // What is recorded in this window does nothing in it.
    stage.press(cx, "secondary-n");
    stage.press(cx, "delete");
    assert_eq!(stage.names(cx), ["one"]);
    for key in [Key::H, Key::Escape] {
        for down in [true, false] {
            stage.app.keys.raw(Trigger::Key(key), down);
        }
    }
    settle(cx, "the end of the recording", |cx| {
        stage.shows(cx, "use-recording")
    });
    stage.click(cx, "use-recording");
    assert_eq!(stage.draft(cx).press.len(), 2);
    assert!(stage.is_in_actions(cx));
    stage.press(cx, "secondary-z");
    assert_eq!(stage.draft(cx).press, [wait(1)]);

    // Another page takes its place: nobody listens any more.
    stage.click(cx, "record-actions");
    assert!(stage.shows(cx, "recording"));
    let page = stage.page.clone();
    stage.act(cx, |window, cx| {
        page.update(cx, |page, cx| {
            rizzy_deck::pages::Page::shown(page, false, window, cx);
        });
    });
    assert!(!stage.shows(cx, "recording"));
}

#[gpui_kit::test]
fn a_captured_key_does_nothing_else(cx: &mut TestAppContext) {
    let actions = vec![wait(1), tap(Key::A)];
    let stage = Stage::new(cx, vec![makro("one", "F13", actions)]);
    stage.open(cx, "one");
    // Something to undo.
    stage.select(cx, 0);
    stage.press(cx, "secondary-d");
    let editor = stage.editor(cx);
    stage.act(cx, |window, cx| {
        editor.update(cx, |editor, cx| {
            editor.select(Some(top(2)), true, window, cx);
        });
    });
    for (keys, key) in [
        ("enter", Key::Enter),
        ("space", Key::Space),
        ("secondary-z", Key::Z),
    ] {
        stage.click(cx, "capture-key");
        let is_combined = key == Key::Z;
        // The raw events come first, and the window's press after the key is up already.
        let mut raw = vec![(key, true), (key, false)];
        if is_combined {
            raw.insert(0, (Key::ControlLeft, true));
            raw.push((Key::ControlLeft, false));
        }
        for (key, down) in raw {
            stage.app.keys.raw(Trigger::Key(key), down);
        }
        settle(
            cx,
            "the key",
            |cx| matches!(stage.draft(cx).press.as_slice(), [_, _, Action::KeyTap { key: now, .. }] if *now == key),
        );
        stage.press(cx, keys);
        let is_capturing = stage.editor(cx).read_with(cx, |editor, cx| {
            editor
                .form()
                .is_some_and(|form| form.read(cx).is_capturing())
        });
        assert!(!is_capturing, "{keys} pressed the button again");
        assert_eq!(stage.draft(cx).press.len(), 3, "{keys} undid something");
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    // Once it is over, the keys work.
    stage.press(cx, "secondary-z");
    let Action::KeyTap { key, .. } = stage.draft(cx).press[2].clone() else {
        panic!("another action");
    };
    assert_eq!(key, Key::Space);
}

/// A keyboard that takes long to let go of a key.
struct Slow(Recorder);

const SLOWNESS: Duration = Duration::from_millis(1500);

impl Backend for Slow {
    fn name(&self) -> &'static str {
        "slow"
    }

    fn key(&mut self, key: Key, down: bool) -> deck_input::Result<()> {
        if !down {
            std::thread::sleep(SLOWNESS);
        }
        self.0.key(key, down)
    }

    fn button(&mut self, button: MouseButton, down: bool) -> deck_input::Result<()> {
        self.0.button(button, down)
    }

    fn move_to(&mut self, point: Point, desktop: Rect) -> deck_input::Result<()> {
        self.0.move_to(point, desktop)
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> deck_input::Result<()> {
        self.0.move_by(dx, dy)
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> deck_input::Result<()> {
        self.0.scroll(dx, dy)
    }

    fn type_text(&mut self, text: &str) -> deck_input::Result<()> {
        self.0.type_text(text)
    }
}

#[gpui_kit::test]
fn stopping_does_not_hold_up_the_window(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let typed = app.typed.clone();
    let backends = Backends {
        input: Some(Arc::new(move || {
            let slow = Slow(typed.clone());
            Ok(Box::new(Simulator::new(slow, Duration::ZERO)) as _)
        })),
        ..app.backends()
    };
    app.run(backends).unwrap();
    let hold = Action::KeyDown {
        key: Key::ShiftLeft,
    };
    let one = makro("one", "F13", vec![hold, wait(600_000)]);
    let stage = Stage::with(cx, folder, app, vec![one]);
    stage.open(cx, "one");
    // Drawn before, so that only the click is measured.
    let click = |cx: &mut TestAppContext, id: &'static str| {
        let mut took = Duration::MAX;
        cx.update_window(stage.window, |_, window, cx| {
            window.render_frame(cx);
            let start = std::time::Instant::now();
            window.click(id, cx);
            took = start.elapsed();
        })
        .unwrap();
        cx.run_until_parked();
        took
    };
    for id in ["test-run", "stop-all"] {
        stage.click(cx, "test-run");
        stage.count_down(cx);
        settle(cx, "the key", |_| {
            let events = stage.app.typed.events();
            events.last() == Some(&SimulatedEvent::Key(Key::ShiftLeft, true))
        });
        settle(cx, "the button", |cx| stage.shows(cx, id));
        let took = click(cx, id);
        assert!(took < SLOWNESS, "{id} took {took:?}");
        settle(cx, "the stop", |_| active(&stage).is_empty());
        settle(cx, "the result", |cx| {
            !stage.editor(cx).read_with(cx, |e, _| e.is_testing())
        });
    }
}

#[gpui_kit::test]
fn a_test_run_ends_with_its_editor(cx: &mut TestAppContext) {
    let macros = vec![
        makro("one", "F13", vec![wait(600_000)]),
        makro("two", "F14", vec![wait(1)]),
    ];
    let stage = Stage::new(cx, macros);
    stage.open(cx, "one");
    stage.click(cx, "test-run");
    stage.count_down(cx);
    settle(cx, "the run", |_| !active(&stage).is_empty());
    stage.open(cx, "two");
    settle(cx, "the stop", |_| active(&stage).is_empty());

    // With the window it ends as well.
    stage.open(cx, "one");
    stage.click(cx, "test-run");
    stage.count_down(cx);
    settle(cx, "another run", |_| !active(&stage).is_empty());
    let Stage {
        app,
        page,
        window,
        folder: _folder,
    } = stage;
    drop(page);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    settle(cx, "the end", |_| {
        app.services.macros.engine().unwrap().active().is_empty()
    });
}

#[gpui_kit::test]
fn the_editor_has_the_keyboard_where_it_is_alone(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1), wait(2)])]);
    cx.simulate_window_resize(stage.window, size(px(560.0), px(520.0)));
    stage.click(cx, "macro-one");
    assert!(stage.is_in_actions(cx));
    // It acts on what is seen, not on the list behind it.
    stage.press(cx, "delete");
    assert_eq!(stage.names(cx), ["one"]);
    assert_eq!(stage.draft(cx).press, [wait(2)]);
    stage.press(cx, "secondary-n");
    stage.input(cx, "Two");
    assert_eq!(stage.names(cx), ["one", "Two"]);
}

#[gpui_kit::test]
fn a_new_macro_is_scrolled_to_whatever_is_searched_for(cx: &mut TestAppContext) {
    let macros = (0..60)
        .map(|index| {
            let mut makro = Macro::new(format!("Macro {index:02}"));
            makro.id = MacroId::new(format!("m{index:02}"));
            makro
        })
        .collect();
    let stage = Stage::new(cx, macros);
    let is_seen = |stage: &Stage, cx: &mut TestAppContext, id: &str| {
        let id = gpui_kit::SharedString::from(format!("macro-{id}"));
        let mut is_seen = false;
        stage.act(cx, |window, _| {
            let list = window.find("macros-list").bounds();
            is_seen = window.try_find(id).is_some_and(|row| {
                row.bounds().top() >= list.top() && row.bounds().bottom() <= list.bottom()
            });
        });
        is_seen
    };
    assert!(!is_seen(&stage, cx, "m59"));
    stage.open(cx, "m59");
    assert!(is_seen(&stage, cx, "m59"));

    // Among those that are found, it is the place there that counts.
    stage.click(cx, "macros-search");
    stage.input(cx, "macro 5");
    stage.open(cx, "m50");
    assert!(is_seen(&stage, cx, "m50"));
    stage.press(cx, "secondary-n");
    let id = stage.draft(cx).id.to_string();
    assert!(is_seen(&stage, cx, &id));
}

#[gpui_kit::test]
fn what_was_typed_and_undone_survives_another_macro(cx: &mut TestAppContext) {
    let program = Action::RunProgram {
        program: "gimp".into(),
        args: Vec::new(),
        wait: false,
    };
    let macros = vec![
        makro("one", "F13", vec![program.clone()]),
        makro("two", "F14", vec![wait(1)]),
    ];
    let stage = Stage::new(cx, macros);
    stage.open(cx, "one");
    let editor = stage.editor(cx);
    stage.act(cx, |window, cx| {
        editor.update(cx, |editor, cx| {
            editor.select(Some(top(0)), true, window, cx);
        });
    });
    stage.act(cx, |window, cx| {
        window.within("action-form").click("add", cx);
    });
    stage.input(cx, "--new");
    // Without Enter.
    drop(editor);
    stage.click(cx, "macro-two");
    stage.saved(
        cx,
        "the argument",
        |macros| matches!(&macros[0].press[0], Action::RunProgram { args, .. } if args == &["--new"]),
    );

    // Its history is still there, and that of the other one is its own.
    stage.press(cx, "secondary-z");
    assert_eq!(stage.draft(cx).press, [wait(1)]);
    stage.click(cx, "macro-one");
    stage.press(cx, "secondary-z");
    assert_eq!(stage.draft(cx).press, [program]);
    // So is what was done from the list meanwhile.
    stage.act(cx, |window, cx| {
        window.hover("macro-two", cx);
        window.click("enable-two", cx);
    });
    stage.click(cx, "macro-two");
    assert!(!stage.draft(cx).enabled);
    stage.press(cx, "secondary-z");
    assert!(stage.draft(cx).enabled);
}

#[gpui_kit::test]
fn every_macro_that_is_not_saved_is_named(cx: &mut TestAppContext) {
    let macros = vec![
        makro("one", "F13", vec![wait(1)]),
        makro("two", "F14", vec![wait(1)]),
    ];
    let stage = Stage::new(cx, macros);
    let files = stage.app.services.paths.data_subdir("macros").unwrap();
    let place = stage.folder.path().join("moved");
    std::fs::rename(&files, &place).unwrap();
    std::fs::write(&files, "in the way").unwrap();
    let notice = |stage: &Stage, cx: &mut TestAppContext| {
        let mut label = None;
        stage.act(cx, |window, _| {
            let found = window.try_find("notice-unsaved");
            label = found.and_then(|found| found.label().map(str::to_owned));
        });
        label.unwrap_or_default()
    };
    stage.click(cx, "macro-one");
    stage.press(cx, "space");
    settle(cx, "the first", |cx| {
        notice(&stage, cx) == "\u{201c}one\u{201d} is not saved."
    });
    stage.click(cx, "macro-two");
    stage.press(cx, "space");
    settle(cx, "the second", |cx| {
        notice(&stage, cx) == "2 macros are not saved."
    });
    std::fs::remove_file(&files).unwrap();
    std::fs::rename(&place, &files).unwrap();
    stage.click(cx, "save-again");
    settle(cx, "both", |cx| notice(&stage, cx).is_empty());
}

/// A desktop that does not tell which windows are open.
struct Silent;

impl WindowWatcher for Silent {
    fn backend(&self) -> &'static str {
        "a test"
    }

    fn current(&self) -> deck_input::Result<Option<FocusedWindow>> {
        Ok(None)
    }

    fn watch(&self) -> deck_input::Result<WindowEvents> {
        let (_, receiver) = deck_core::flume::unbounded();
        Ok(WindowEvents::from_receiver(receiver))
    }

    fn windows(&self) -> deck_input::Result<Vec<FocusedWindow>> {
        Err(deck_core::platform::PlatformError::unsupported(
            "listing windows",
            "this desktop does not tell",
        )
        .into())
    }
}

#[gpui_kit::test]
fn the_picker_says_why_no_window_is_listed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = Backends {
        windows: Some(Arc::new(|| Ok(Box::new(Silent) as _))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    let stage = Stage::with(cx, folder, app, vec![makro("one", "F13", vec![wait(1)])]);
    stage.click(cx, "trigger-summary");
    stage.act(cx, |window, cx| window.within("Works in").click("add", cx));
    settle(cx, "the reason", |cx| {
        let mut said = false;
        stage.act(cx, |window, _| {
            let note = window.try_find("note");
            said = note.is_some_and(|note| {
                (note.label()).is_some_and(|text| text.contains("this desktop does not tell"))
            });
        });
        said
    });
}

#[gpui_kit::test]
fn a_test_run_is_followed_through_a_long_macro(cx: &mut TestAppContext) {
    let mut actions = vec![wait(0); 40];
    actions.push(wait(600_000));
    let stage = Stage::new(cx, vec![makro("one", "F13", actions)]);
    stage.open(cx, "one");
    stage.select(cx, 0);
    // The arrow keys bring an action into view as well.
    let is_seen = |stage: &Stage, cx: &mut TestAppContext, id: &'static str| {
        let mut is_seen = false;
        stage.act(cx, |window, _| {
            let view = window.find("macro-content").bounds();
            let row = window.find(id).bounds();
            is_seen = row.top() >= view.top() && row.bottom() <= view.bottom();
        });
        is_seen
    };
    assert!(!is_seen(&stage, cx, "press.40"));
    stage.press(cx, "end");
    assert!(is_seen(&stage, cx, "press.40"));
    stage.press(cx, "home");
    assert!(is_seen(&stage, cx, "press.0"));

    // The steps before the last one are over in an instant.
    stage.click(cx, "test-run");
    stage.count_down(cx);
    settle(cx, "the last step", |cx| {
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        is_seen(&stage, cx, "press.40")
    });
}

/// The actions of the menu that is open.
fn menu(stage: &Stage, cx: &mut TestAppContext) -> Vec<String> {
    let mut labels = Vec::new();
    stage.act(cx, |window, _| {
        let items = window.find_all_by_role(gpui_kit::Role::MenuItem);
        labels.extend(
            items
                .iter()
                .map(|item| item.label().unwrap_or_default().to_owned()),
        );
    });
    labels
}

fn right_click(stage: &Stage, cx: &mut TestAppContext, id: &'static str) {
    stage.act(cx, |window, cx| window.right_click(id, cx));
}

fn choose(stage: &Stage, cx: &mut TestAppContext, label: &str) {
    stage.act(cx, |window, cx| {
        // A button of the editor may have the same words.
        let items = window.find_all_by_role(gpui_kit::Role::MenuItem);
        let item = items.iter().find(|item| item.label() == Some(label));
        let at = item.expect("the action").bounds().center();
        let menu = window.find("popup-menu").bounds().origin;
        window.click_at("popup-menu", at - menu, cx);
    });
}

fn three(cx: &mut TestAppContext) -> Stage {
    let macros = ["alpha", "beta", "gamma"]
        .iter()
        .zip(["F13", "F14", "F15"])
        .map(|(id, keys)| makro(id, keys, vec![wait(1)]))
        .collect();
    Stage::new(cx, macros)
}

const ACTIONS: [&str; 6] = [
    "Test run",
    "Turn off",
    "Duplicate macro",
    "Move up",
    "Move down",
    "Delete macro",
];

#[gpui_kit::test]
fn a_right_click_opens_the_actions_of_a_macro_at_the_pointer(cx: &mut TestAppContext) {
    let stage = three(cx);
    stage.click(cx, "macro-alpha");
    let before = library(&stage.app);
    right_click(&stage, cx, "macro-beta");
    assert_eq!(stage.draft(cx).name, "beta", "it is selected");
    assert_eq!(menu(&stage, cx), ACTIONS);
    stage.act(cx, |window, _| {
        let at = window.find("macro-beta").bounds().center();
        let place = window.find("popup-menu").bounds();
        assert!((place.left() - at.x).abs() < px(2.0), "{place:?} {at:?}");
        assert!((place.top() - at.y).abs() < px(2.0), "{place:?} {at:?}");
    });
    // Escape closes it and changes nothing.
    stage.press(cx, "escape");
    assert_eq!(menu(&stage, cx), [""; 0]);
    assert_eq!(stage.names(cx), ["alpha", "beta", "gamma"]);
    // The list has the keyboard again.
    stage.press(cx, "down");
    assert_eq!(stage.draft(cx).name, "gamma");

    // A right click on one that the menu does not cover opens its actions, and a click outside closes them.
    right_click(&stage, cx, "macro-beta");
    right_click(&stage, cx, "macro-alpha");
    assert_eq!(stage.draft(cx).name, "alpha");
    assert_eq!(menu(&stage, cx), ACTIONS);
    stage.click(cx, "macros-search");
    assert_eq!(menu(&stage, cx), [""; 0]);
    assert_eq!(library(&stage.app), before);

    // The button of the editor has the same.
    stage.click(cx, "macro-menu");
    assert_eq!(menu(&stage, cx), ACTIONS);
}

#[gpui_kit::test]
fn the_actions_of_a_right_click_run_once(cx: &mut TestAppContext) {
    let stage = three(cx);
    right_click(&stage, cx, "macro-beta");
    choose(&stage, cx, "Duplicate macro");
    assert_eq!(stage.names(cx), ["alpha", "beta", "beta copy", "gamma"]);
    assert_eq!(menu(&stage, cx), [""; 0]);

    right_click(&stage, cx, "macro-gamma");
    choose(&stage, cx, "Move up");
    assert_eq!(stage.names(cx), ["alpha", "beta", "gamma", "beta copy"]);
    right_click(&stage, cx, "macro-alpha");
    choose(&stage, cx, "Move up");
    assert_eq!(stage.names(cx)[0], "alpha", "it is the first");
    stage.press(cx, "escape");

    // With the keyboard, once it is open.
    right_click(&stage, cx, "macro-alpha");
    for key in ["down", "down", "enter"] {
        stage.press(cx, key);
    }
    assert_eq!(menu(&stage, cx), [""; 0]);
    assert!(!stage.draft(cx).enabled);
    stage.saved(cx, "the switch", |macros| {
        macros.iter().filter(|makro| !makro.enabled).count() == 1
    });
    right_click(&stage, cx, "macro-alpha");
    assert_eq!(menu(&stage, cx)[1], "Turn on");
    stage.press(cx, "escape");

    right_click(&stage, cx, "macro-gamma");
    choose(&stage, cx, "Delete macro");
    assert_eq!(stage.names(cx), ["alpha", "beta", "beta copy"]);
    assert_eq!(menu(&stage, cx), [""; 0]);
    stage.click(cx, "undo-removal");
    assert_eq!(stage.names(cx).len(), 4);

    right_click(&stage, cx, "macro-beta");
    choose(&stage, cx, "Test run");
    let editor = stage.editor(cx);
    assert!(editor.read_with(cx, |editor, _| editor.is_testing()));
    right_click(&stage, cx, "macro-beta");
    assert_eq!(menu(&stage, cx)[0], "Cancel");
    choose(&stage, cx, "Cancel");
    assert!(!editor.read_with(cx, |editor, _| editor.is_testing()));
}

#[gpui_kit::test]
fn the_keyboard_opens_the_actions_of_the_selected_macro(cx: &mut TestAppContext) {
    let stage = three(cx);
    stage.click(cx, "macro-beta");
    for key in ["shift-f10", "menu"] {
        stage.press(cx, key);
        assert_eq!(menu(&stage, cx), ACTIONS, "{key}");
        stage.act(cx, |window, _| {
            let row = window.find("macro-beta").bounds();
            let place = window.find("popup-menu").bounds();
            assert!((place.top() - row.bottom()).abs() < px(3.0), "{place:?}");
        });
        stage.press(cx, "escape");
        assert_eq!(menu(&stage, cx), [""; 0], "{key}");
    }
    // The search hides it, so there is nothing to open. Tab goes from the field to the list.
    stage.click(cx, "macros-search");
    stage.input(cx, "gamma");
    let list = stage.page.clone();
    stage.act(cx, |window, cx| {
        let list = rizzy_deck::pages::Page::initial_focus(list.read(cx)).unwrap();
        list.focus(window, cx);
    });
    stage.press(cx, "shift-f10");
    assert_eq!(menu(&stage, cx), [""; 0]);
}

#[gpui_kit::test]
fn a_right_click_beside_the_macros_does_nothing(cx: &mut TestAppContext) {
    let stage = three(cx);
    stage.click(cx, "macro-alpha");
    right_click(&stage, cx, "macros-end");
    assert_eq!(menu(&stage, cx), [""; 0]);
    assert_eq!(stage.draft(cx).name, "alpha");
    assert_eq!(stage.names(cx), ["alpha", "beta", "gamma"]);
}

#[gpui_kit::test]
fn a_right_click_on_a_macro_that_is_partly_seen_opens_its_actions(cx: &mut TestAppContext) {
    let macros = (0..60)
        .map(|index| makro(&format!("m{index:02}"), "F13", vec![wait(1)]))
        .map(|mut makro| {
            makro.trigger.shortcut = None;
            makro
        })
        .collect();
    let stage = Stage::new(cx, macros);
    // The row that the lower edge of the list cuts, clicked just above the edge.
    let mut cut = None;
    stage.act(cx, |window, cx| {
        let edge = window.find("macros-list").bounds().bottom();
        for index in 0..60 {
            let id = gpui_kit::SharedString::from(format!("macro-m{index:02}"));
            let Some(row) = window.try_find(id) else {
                continue;
            };
            let row = row.bounds();
            if row.top() < edge - px(2.0) && row.bottom() > edge + px(1.0) {
                cut = Some((index, row));
                let at = gpui_kit::point(row.center().x, edge - px(2.0));
                let list = window.find("macros-list").bounds().origin;
                let options = gpui_kit::test::ClickOptions::new()
                    .with_offset(at - list)
                    .with_button(gpui_kit::MouseButton::Right);
                window.click_with_options("macros-list", options, cx);
            }
        }
    });
    let (index, row) = cut.expect("a row at the edge");
    assert_eq!(menu(&stage, cx), ACTIONS);
    assert_eq!(stage.draft(cx).name, format!("m{index:02}"));
    stage.act(cx, |window, _| {
        let id = gpui_kit::SharedString::from(format!("macro-m{index:02}"));
        assert_eq!(window.find(id).bounds(), row, "it did not move");
        let menu = window.find("popup-menu").bounds();
        assert!(menu.bottom() <= window.viewport_size().height, "{menu:?}");
    });
}

#[gpui_kit::test]
fn a_right_click_while_a_name_is_typed_keeps_it(cx: &mut TestAppContext) {
    let stage = three(cx);
    stage.click(cx, "macro-alpha");
    stage.click(cx, "macro-name");
    stage.press(cx, "secondary-a");
    stage.input(cx, "First");
    right_click(&stage, cx, "macro-alpha");
    assert_eq!(menu(&stage, cx), ACTIONS);
    stage.press(cx, "escape");
    stage.click(cx, "macro-name");
    stage.input(cx, "!");
    right_click(&stage, cx, "macro-beta");
    assert_eq!(menu(&stage, cx), ACTIONS);
    stage.press(cx, "escape");
    let names = stage.names(cx);
    assert!(
        names[0].contains("First") && names[0].contains('!'),
        "{names:?}"
    );
    assert_eq!(names[1..], ["beta", "gamma"]);
    stage.saved(cx, "the name", |macros| {
        macros.iter().any(|makro| makro.name == names[0])
    });
}

#[gpui_kit::test]
fn a_right_click_does_not_end_a_recording(cx: &mut TestAppContext) {
    let stage = three(cx);
    stage.click(cx, "macro-alpha");
    stage.click(cx, "record-actions");
    for id in ["macro-beta", "macro-alpha"] {
        right_click(&stage, cx, id);
        assert_eq!(menu(&stage, cx), [""; 0], "{id}");
        assert_eq!(stage.draft(cx).name, "alpha");
        assert!(stage.shows(cx, "recording"));
    }
    for down in [true, false] {
        stage.app.keys.raw(Trigger::Key(Key::H), down);
    }
    stage.app.keys.raw(Trigger::Key(Key::Escape), true);
    settle(cx, "the end of the recording", |cx| {
        stage.shows(cx, "use-recording")
    });
    // What was recorded is not in the macro yet.
    right_click(&stage, cx, "macro-beta");
    assert_eq!(menu(&stage, cx), [""; 0]);
    stage.click(cx, "use-recording");
    let press = stage.draft(cx).press;
    assert!(
        (press.iter()).any(|action| matches!(action, Action::KeyTap { key: Key::H, .. })),
        "{press:?}"
    );
    right_click(&stage, cx, "macro-beta");
    assert_eq!(menu(&stage, cx), ACTIONS);
}

#[gpui_kit::test]
fn a_right_click_in_a_narrow_window_stays_in_the_list(cx: &mut TestAppContext) {
    let stage = three(cx);
    cx.simulate_window_resize(stage.window, size(px(560.0), px(520.0)));
    right_click(&stage, cx, "macro-beta");
    assert_eq!(menu(&stage, cx), ACTIONS);
    assert!(stage.shows(cx, "macro-beta") && !stage.shows(cx, "macro-name"));
    // The countdown is in the editor.
    choose(&stage, cx, "Test run");
    assert!(stage.shows(cx, "macro-name"));
    let editor = stage.editor(cx);
    assert!(editor.read_with(cx, |editor, _| editor.is_testing()));
}

/// How many further combinations the desktop was asked for, with the macro of the page.
fn further(stage: &Stage) -> Option<usize> {
    let bound = stage.app.keys.bound();
    let mut own = bound.iter().filter(|spec| spec.id.starts_with("macros:"));
    own.next().map(|spec| spec.also.len())
}

#[gpui_kit::test]
fn a_recorded_f13_works_with_more_modifiers_from_the_start(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "Ctrl+Alt+G", Vec::new())]);
    stage.open(cx, "one");
    stage.click(cx, "trigger-summary");
    assert!(!stage.shows(cx, "more-modifiers"), "not for a letter");
    let record = |cx: &mut TestAppContext, keys: &str| {
        stage.click(cx, "record");
        let keys: Shortcut = keys.parse().unwrap();
        settle(cx, "the recording", |_| {
            stage.app.keys.finish_capture(Ok(keys))
        });
        settle(cx, "the draft", |cx| {
            stage.draft(cx).trigger.shortcut == Some(keys)
        });
    };
    record(cx, "F13");
    assert!(stage.shows(cx, "more-modifiers"));
    assert!(stage.draft(cx).trigger.more_modifiers);
    settle(cx, "all combinations", |_| further(&stage) == Some(15));
    // The user decides otherwise, and the same keys leave it at that.
    stage.click(cx, "more-modifiers");
    assert!(!stage.draft(cx).trigger.more_modifiers);
    settle(cx, "the keys alone", |_| further(&stage) == Some(0));
    stage.click(cx, "record");
    settle(cx, "the recording", |_| {
        stage.app.keys.finish_capture(Ok("F13".parse().unwrap()))
    });
    assert!(!stage.draft(cx).trigger.more_modifiers);
    // Many programs need these, so they start without.
    record(cx, "Ctrl+F5");
    assert!(stage.shows(cx, "more-modifiers"));
    assert!(!stage.draft(cx).trigger.more_modifiers);
}

#[gpui_kit::test]
fn an_old_macro_stays_as_it_was(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", Vec::new())]);
    settle(cx, "the shortcut", |_| further(&stage) == Some(0));
    let draft = library(&stage.app);
    assert!(!draft[0].trigger.more_modifiers);
}

#[gpui_kit::test]
fn a_desktop_that_asks_about_each_combination_is_not_asked_unasked(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "Ctrl+Alt+G", Vec::new())]);
    stage.app.keys.set_more_modifiers(MoreModifiers::Listed);
    stage.open(cx, "one");
    stage.click(cx, "trigger-summary");
    stage.click(cx, "record");
    settle(cx, "the recording", |_| {
        stage.app.keys.finish_capture(Ok("F13".parse().unwrap()))
    });
    settle(cx, "the draft", |cx| {
        stage.draft(cx).trigger.shortcut == "F13".parse().ok()
    });
    assert!(!stage.draft(cx).trigger.more_modifiers);
    let about = |cx: &mut TestAppContext| {
        let mut text = String::new();
        stage.act(cx, |window, _| {
            let found = window.try_find("more-modifiers-about");
            text = found.map_or(String::new(), |it| it.label().unwrap_or_default().into());
        });
        text
    };
    assert!(about(cx).contains("GNOME lists and asks"), "{}", about(cx));
    // Where only the user can do it, there is a line to copy.
    stage.app.keys.set_more_modifiers(MoreModifiers::ByHand);
    assert!(!stage.shows(cx, "more-modifiers"));
    assert!(stage.shows(cx, "more-modifiers-by-hand"));
    stage.app.keys.set_more_modifiers(MoreModifiers::No);
    assert!(!stage.shows(cx, "more-modifiers"));
    assert!(!stage.shows(cx, "more-modifiers-by-hand"));
}

const OF_ACTION: [&str; 5] = ["Duplicate", "Turn off", "Move up", "Move down", "Delete"];

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_an_action(cx: &mut TestAppContext) {
    let actions = vec![wait(1), wait(2), wait(3)];
    let stage = Stage::new(cx, vec![makro("one", "F13", actions)]);
    let menus = Menus(stage.window);
    stage.open(cx, "one");
    stage.select(cx, 0);
    let selected = |cx: &mut TestAppContext| {
        let editor = stage.editor(cx);
        editor.read_with(cx, |editor, _| editor.selected().cloned())
    };
    menus.check(cx, "press.1", &OF_ACTION);
    assert_eq!(selected(cx), Some(top(1)), "it is selected");
    assert!(stage.is_in_actions(cx));
    menus.check_keys(cx, &OF_ACTION);
    assert_eq!(stage.draft(cx).press, [wait(1), wait(2), wait(3)]);
    // The button has the same.
    stage.act(cx, |window, cx| {
        window.click("press.1-menu", cx);
    });
    assert_eq!(menus.items(cx), OF_ACTION);
    stage.press(cx, "escape");

    menus.take(cx, "press.2", "Move up");
    assert_eq!(stage.draft(cx).press, [wait(1), wait(3), wait(2)]);
    menus.take(cx, "press.0", "Move down");
    assert_eq!(stage.draft(cx).press, [wait(3), wait(1), wait(2)]);
    menus.take(cx, "press.2", "Delete");
    assert_eq!(stage.draft(cx).press, [wait(3), wait(1)]);
    menus.take(cx, "press.1", "Duplicate");
    assert_eq!(stage.draft(cx).press, [wait(3), wait(1), wait(1)]);
    menus.take(cx, "press.0", "Turn off");
    menus.right_click(cx, "press.0");
    assert_eq!(menus.items(cx)[1], "Turn on");
    menus.choose(cx, "Turn on");
    assert_eq!(stage.draft(cx).press, [wait(3), wait(1), wait(1)]);
}

/// The form of an action is below its row, so closing it would move the rows after it.
#[gpui_kit::test]
fn a_right_click_leaves_the_form_of_another_action_open(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1), wait(2)])]);
    let menus = Menus(stage.window);
    stage.open(cx, "one");
    stage.select(cx, 0);
    stage.press(cx, "enter");
    menus.check(cx, "press.1", &OF_ACTION);
    menus.take(cx, "press.1", "Delete");
    assert_eq!(stage.draft(cx).press, [wait(1)]);
}

#[gpui_kit::test]
fn the_apps_of_a_macro_are_removed_with_a_right_click(cx: &mut TestAppContext) {
    let mut makro = makro("one", "F13", vec![wait(1)]);
    makro.target_apps.allow = vec!["Celeste".into(), "Firefox".into()];
    // What is said about a shortcut comes later, above the apps.
    makro.trigger.shortcut = None;
    let stage = Stage::new(cx, vec![makro]);
    let menus = Menus(stage.window);
    stage.open(cx, "one");
    if !stage.shows(cx, "Only in") {
        stage.click(cx, "trigger-summary");
    }
    menus.check(cx, ("entry", 1_usize), &["Remove"]);
    menus.take(cx, ("entry", 0_usize), "Remove");
    assert_eq!(stage.draft(cx).target_apps.allow, ["Firefox"]);
}

#[gpui_kit::test]
fn what_was_recorded_is_trimmed_with_a_right_click(cx: &mut TestAppContext) {
    let stage = Stage::new(cx, vec![makro("one", "F13", vec![wait(1)])]);
    let menus = Menus(stage.window);
    stage.open(cx, "one");
    stage.click(cx, "record-actions");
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
    // The keys, with a wait between them.
    let of_recorded = ["Keep", "Start here", "End here"];
    menus.check(cx, ("recorded", 2_usize), &of_recorded);
    menus.take(cx, ("recorded", 2_usize), "Start here");
    menus.take(cx, ("recorded", 4_usize), "Keep");
    stage.click(cx, "use-recording");
    let press = stage.draft(cx).press;
    let keys: Vec<_> = (press.iter())
        .filter_map(|action| match action {
            Action::KeyTap { key, .. } => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [Key::I], "{press:?}");
}

#[gpui_kit::test]
fn a_microphone_rule_is_changed_with_a_right_click(cx: &mut TestAppContext) {
    let rules = |rules: &[&str]| Action::MicRules(MicRules::parse(rules, 1.0).unwrap());
    let actions = vec![rules(&["discord", "zoom"])];
    let stage = Stage::new(cx, vec![makro("one", "F13", actions)]);
    let menus = Menus(stage.window);
    stage.open(cx, "one");
    stage.select(cx, 0);
    stage.press(cx, "enter");
    let hears = ["Silence this app", "Remove"];
    menus.check(cx, ("entry", 0_usize), &hears);
    menus.take(cx, ("entry", 0_usize), hears[0]);
    assert_eq!(stage.draft(cx).press, [rules(&["!discord", "zoom"])]);
    menus.check(cx, ("entry", 0_usize), &["Let this app hear you", "Remove"]);
    menus.take(cx, ("entry", 0_usize), "Remove");
    assert_eq!(stage.draft(cx).press, [rules(&["zoom"])]);
}
