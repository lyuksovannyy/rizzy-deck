//! The keys that macros press are the deck's own: they reach the app in front, run no shortcut and are
//! not recorded. Over a desktop that treats keys as the real ones do.

use deck_core::flume;
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_hotkeys::BindingState;
use deck_hotkeys::testing::{FakeDesktop, Profile};
use deck_input::{Backend, Point, Rect, Simulator};
use deck_macros::{
    Action, ActionPath, Macro, MacroId, Phase, RepeatCount, TriggerMode, WhileRunning,
};
use gpui_kit::AppContext as _;
use rizzy_deck::pages::macros::{MacroEditor, MacrosPage};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, BindingHealth, BindingId, GlobalKeys};
use rizzy_deck::ui::ShortcutField;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const ALL: [Profile; 5] = [
    Profile::Kde,
    Profile::KdeWithoutLift,
    Profile::Gnome,
    Profile::Hyprland,
    Profile::X11,
];

/// The keyboard of the deck on the desktop of the test.
struct DeckKeys(FakeDesktop);

impl Backend for DeckKeys {
    fn name(&self) -> &'static str {
        "desktop of the test"
    }
    fn key(&mut self, key: Key, down: bool) -> deck_input::Result<()> {
        self.0.deck(key, down);
        Ok(())
    }
    fn button(&mut self, _: MouseButton, _: bool) -> deck_input::Result<()> {
        Ok(())
    }
    fn move_to(&mut self, _: Point, _: Rect) -> deck_input::Result<()> {
        Ok(())
    }
    fn move_by(&mut self, _: i32, _: i32) -> deck_input::Result<()> {
        Ok(())
    }
    fn scroll(&mut self, _: f64, _: f64) -> deck_input::Result<()> {
        Ok(())
    }
    fn type_text(&mut self, _: &str) -> deck_input::Result<()> {
        Ok(())
    }
}

struct Stage {
    app: Headless,
    desktop: FakeDesktop,
    _folder: TempDir,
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

/// A macro that leaves a trace of every run, besides what it does. The trace goes to nobody's shortcut:
/// each macro has a key of its own for it.
fn makro(id: &str, keys: &str, trace: Key, press: Vec<Action>) -> Macro {
    let mut makro = Macro::new(id);
    makro.id = MacroId::new(id);
    makro.trigger.shortcut = Some(keys.parse().unwrap());
    makro.press = [tap(trace)].into_iter().chain(press).collect();
    makro
}

impl Stage {
    fn new(profile: Profile, macros: Vec<Macro>) -> Self {
        Self::with(profile, macros, |_| ())
    }

    fn with(profile: Profile, macros: Vec<Macro>, change: impl FnOnce(&FakeDesktop)) -> Self {
        let ids: Vec<_> = macros.iter().map(|makro| makro.id.to_string()).collect();
        let stage = Self::prepared(profile, macros, change);
        stage.wait_for("the shortcuts", || {
            let list = stage.app.services.shortcuts.list();
            ids.iter().all(|id| {
                let id = BindingId::Owned {
                    owner: "macros".into(),
                    id: id.clone(),
                };
                list.iter().any(|it| it.id == id && it.health.is_active())
            })
        });
        stage
    }

    /// Without waiting for the shortcuts.
    fn prepared(profile: Profile, macros: Vec<Macro>, change: impl FnOnce(&FakeDesktop)) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let desktop = FakeDesktop::new(profile, &app.services.own_input);
        change(&desktop);
        let (keyboard, shortcuts) = (desktop.clone(), desktop.clone());
        let backends = Backends {
            input: Some(Arc::new(move || {
                let keys = DeckKeys(keyboard.clone());
                Ok(Box::new(Simulator::new(keys, Duration::from_millis(1))) as _)
            })),
            shortcuts: Some(Arc::new(move || {
                let keys: Arc<dyn GlobalKeys> = Arc::new(shortcuts.manager());
                Ok(keys)
            })),
            ..app.backends()
        };
        app.run(backends).unwrap();
        for makro in macros {
            app.services.macros.save(makro).unwrap();
        }
        Self {
            app,
            desktop,
            _folder: folder,
        }
    }

    fn wait_for(&self, what: &str, is: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !is() {
            let got = self.desktop.received();
            assert!(Instant::now() < until, "{what} did not happen: {got:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn is_idle(&self) -> bool {
        let engine = self.app.services.macros.engine().unwrap();
        engine.active().is_empty()
    }

    /// Waits until nothing runs and nothing starts any more.
    fn rest(&self) {
        let mut quiet = Instant::now();
        let mut before = self.desktop.received().len();
        self.wait_for("the rest", || true);
        let until = Instant::now() + Duration::from_secs(20);
        while quiet.elapsed() < Duration::from_millis(150) {
            let now = self.desktop.received().len();
            if now != before || !self.is_idle() {
                (before, quiet) = (now, Instant::now());
            }
            assert!(Instant::now() < until, "it goes on for ever");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// How often the app in front saw this key go down.
    fn count(&self, key: Key) -> usize {
        let received = self.desktop.received();
        received.iter().filter(|it| **it == (key, true)).count()
    }

    /// Checks that every key is up, for the app as well, and every shortcut is there.
    fn is_tidy(&self, about: &str) {
        assert!(self.desktop.down().is_empty(), "{about}");
        assert_eq!(self.desktop.away(), 0, "{about}");
        let mut held = Vec::new();
        for (key, down) in self.desktop.received() {
            if down {
                assert!(!held.contains(&key), "{about}: {key} went down twice");
                held.push(key);
            } else {
                assert!(held.contains(&key), "{about}: {key} went up twice");
                held.retain(|other| *other != key);
            }
        }
        assert_eq!(held, [], "{about}");
    }
}

/// Whether the app in front gets a key that is one of our shortcuts.
fn gets_through(profile: Profile) -> bool {
    matches!(profile, Profile::Kde | Profile::X11)
}

/// The macro of the user: on F13, it presses F13. Whatever happens if it is started while it runs.
#[test]
fn a_macro_that_presses_its_own_key_runs_once() {
    for profile in ALL {
        for while_running in [
            WhileRunning::Ignore,
            WhileRunning::Restart,
            WhileRunning::Stop,
        ] {
            for foreign in [false, true] {
                let about = format!("{profile:?} {while_running:?} {foreign}");
                let mut one = makro("one", "F13", Key::A, vec![wait(5), tap(Key::F13), wait(5)]);
                one.trigger.mode = TriggerMode::Once { while_running };
                let stage = Stage::with(profile, vec![one], |desktop| {
                    if foreign {
                        // F13 is "Tools" to KDE, and that in the user's language.
                        desktop.speak_foreign();
                    }
                });
                for run in 1..=2 {
                    stage.desktop.tap(Key::F13);
                    stage.wait_for("the run", || stage.count(Key::A) == run);
                    stage.rest();
                    assert_eq!(stage.count(Key::A), run, "{about}");
                    let through = if gets_through(profile) { run } else { 0 };
                    assert_eq!(stage.count(Key::F13), through, "{about}");
                    // Its shortcut may be any key, so presses in the next moment could be its own.
                    std::thread::sleep(Duration::from_millis(250));
                }
                stage.is_tidy(&about);
            }
        }
    }
}

/// The user keeps the key down for longer than the macro takes, as people do.
#[test]
fn a_macro_runs_once_while_its_key_is_held() {
    for profile in ALL {
        let one = makro(
            "one",
            "F13",
            Key::A,
            vec![tap(Key::F13), wait(5), tap(Key::F13)],
        );
        let stage = Stage::new(profile, vec![one]);
        stage.desktop.user(Key::F13, true);
        stage.wait_for("the run", || stage.count(Key::A) == 1);
        stage.rest();
        stage.desktop.user(Key::F13, false);
        stage.rest();
        assert_eq!(stage.count(Key::A), 1, "{profile:?}");
        // Then it is the user's turn again, at once.
        if profile != Profile::Hyprland {
            stage.desktop.tap(Key::F13);
            stage.wait_for("the next run", || stage.count(Key::A) == 2);
            stage.rest();
            assert_eq!(stage.count(Key::A), 2, "{profile:?}");
        }
        stage.is_tidy(&format!("{profile:?}"));
    }
}

#[test]
fn a_toggle_goes_on_until_the_user_presses_again() {
    for profile in ALL {
        let mut one = makro("one", "F13", Key::A, vec![tap(Key::F13), wait(40)]);
        one.trigger.mode = TriggerMode::Toggle;
        let stage = Stage::new(profile, vec![one]);
        stage.desktop.tap(Key::F13);
        stage.wait_for("many rounds", || stage.count(Key::A) >= 8);
        assert!(!stage.is_idle(), "{profile:?}");
        // One that falls into the moment of the deck's press goes to the app, so it may take two. Where
        // the keys are not known, none can be told from the echo that may still come.
        if profile == Profile::Hyprland {
            stage.app.services.macros.engine().unwrap().stop("one");
        }
        let mut presses = 0;
        while !stage.is_idle() {
            stage.desktop.tap(Key::F13);
            presses += 1;
            std::thread::sleep(Duration::from_millis(30));
            assert!(presses < 5, "{profile:?}: it cannot be stopped");
        }
        stage.rest();
        stage.is_tidy(&format!("{profile:?}"));
    }
}

#[test]
fn while_held_the_release_actions_run_once() {
    for profile in ALL {
        for repeat in [false, true] {
            let about = format!("{profile:?} {repeat}");
            let mut one = makro(
                "one",
                "F13",
                Key::A,
                vec![wait(20), tap(Key::F13), wait(20)],
            );
            one.trigger.mode = TriggerMode::Hold { repeat };
            one.release = vec![tap(Key::B)];
            let stage = Stage::new(profile, vec![one]);
            stage.desktop.user(Key::F13, true);
            stage.wait_for("the run", || stage.count(Key::A) >= 1);
            std::thread::sleep(Duration::from_millis(200));
            // For KDE a key is pressed once, whoever does it, and the second press ends the first.
            // Where nothing lifts the shortcut and nothing merges the keyboards, it is the same.
            let ends_early = !matches!(profile, Profile::Gnome | Profile::X11);
            if ends_early {
                stage.wait_for("the early end", || stage.count(Key::B) == 1);
            }
            assert_eq!(stage.count(Key::B), usize::from(ends_early), "{about}");
            stage.desktop.user(Key::F13, false);
            stage.wait_for("the end", || stage.count(Key::B) == 1);
            stage.rest();
            assert_eq!(stage.count(Key::B), 1, "{about}");
            stage.is_tidy(&about);
        }
    }
}

/// Push-to-talk, and anything else of the deck that is held, on the key that a macro presses.
#[test]
fn a_shortcut_that_is_held_gets_one_press_and_one_release() {
    for profile in ALL {
        let two = makro("two", "F14", Key::B, vec![tap(Key::F13)]);
        let stage = Stage::with(profile, vec![two], |_| ());
        let talk = stage.app.services.shortcuts.owner("talk");
        talk.register("talk", "F13".parse().unwrap(), "Push to talk")
            .unwrap();
        stage.wait_for("the shortcut", || {
            let list = stage.app.services.shortcuts.list();
            let mut talk = list.iter().filter(|it| it.title == "Push to talk");
            talk.any(|it| it.health.is_active())
        });
        let hears = |events: &flume::Receiver<rizzy_deck::services::ShortcutEvent>| -> String {
            let sign = |it: rizzy_deck::services::ShortcutEvent| if it.pressed { '+' } else { '-' };
            events.drain().map(sign).collect()
        };
        stage.desktop.user(Key::F13, true);
        std::thread::sleep(Duration::from_millis(100));
        stage.desktop.tap(Key::F14);
        stage.wait_for("the macro", || stage.count(Key::B) == 1);
        stage.rest();
        stage.desktop.user(Key::F13, false);
        std::thread::sleep(Duration::from_millis(100));
        // Never "on" for good, never "on" by the macro.
        assert_eq!(hears(talk.events()), "+-", "{profile:?}");
        std::thread::sleep(Duration::from_millis(300));
        stage.desktop.user(Key::F13, true);
        stage.desktop.user(Key::F13, false);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(hears(talk.events()), "+-", "{profile:?}: the next time");
        stage.is_tidy(&format!("{profile:?}"));
    }
}

#[test]
fn macros_do_not_start_each_other() {
    for profile in ALL {
        let one = makro("one", "F13", Key::A, vec![tap(Key::F14), wait(5)]);
        let two = makro("two", "F14", Key::B, vec![tap(Key::F13), wait(5)]);
        let stage = Stage::new(profile, vec![one, two]);
        stage.desktop.tap(Key::F13);
        stage.wait_for("the run", || stage.count(Key::A) == 1);
        stage.rest();
        let runs = (stage.count(Key::A), stage.count(Key::B));
        assert_eq!(runs, (1, 0), "{profile:?}");
        if gets_through(profile) {
            assert_eq!(stage.count(Key::F14), 1, "{profile:?}");
        }
        // The user's F14 does start it.
        std::thread::sleep(Duration::from_millis(300));
        stage.desktop.tap(Key::F14);
        stage.wait_for("the other run", || stage.count(Key::B) == 1);
        stage.rest();
        let runs = (stage.count(Key::A), stage.count(Key::B));
        assert_eq!(runs, (1, 1), "{profile:?}");
        stage.is_tidy(&format!("{profile:?}"));
    }
}

#[test]
fn several_macros_at_once_give_everything_back() {
    for profile in ALL {
        let keys = [Key::F13, Key::F14, Key::F15];
        let traces = [Key::A, Key::B, Key::C];
        let press = |own: Key| {
            let mut actions = Vec::new();
            for _ in 0..5 {
                actions.extend(keys.map(tap));
                actions.push(wait(3));
                actions.push(tap(own));
            }
            actions
        };
        let macros = (keys.iter().zip(traces).enumerate())
            .map(|(index, (key, trace))| {
                let id = format!("m{index}");
                let mut makro = makro(&id, &key.to_string(), trace, press(*key));
                // Until the user has tapped all three: a tap at the very moment at which the deck presses
                // a key that may be the same can be lost, and that is not what this is about.
                makro.press.insert(0, wait(300));
                makro
            })
            .collect();
        let stage = Stage::new(profile, macros);
        for key in keys {
            stage.desktop.tap(key);
        }
        stage.wait_for("the runs", || {
            traces.iter().all(|key| stage.count(*key) == 1)
        });
        stage.rest();
        let runs = traces.map(|key| stage.count(key));
        assert_eq!(runs, [1, 1, 1], "{profile:?}");
        stage.is_tidy(&format!("{profile:?}"));
    }
}

/// A modifier that the user holds makes another shortcut of the deck's key.
#[test]
fn a_held_modifier_does_not_turn_the_decks_key_into_a_shortcut() {
    for profile in ALL {
        let one = makro("one", "F14", Key::A, vec![tap(Key::F13)]);
        let two = makro("two", "Ctrl+F13", Key::B, Vec::new());
        let stage = Stage::new(profile, vec![one, two]);
        stage.desktop.tap(Key::F14);
        stage.desktop.user(Key::ControlLeft, true);
        stage.wait_for("the run", || stage.count(Key::A) == 1);
        stage.rest();
        stage.desktop.user(Key::ControlLeft, false);
        assert_eq!(stage.count(Key::B), 0, "{profile:?}");
        stage.is_tidy(&format!("{profile:?}"));
    }
}

/// A desktop that is so slow that nobody can tell the echo from the user runs the macro once too often,
/// and not for ever. Also when it does not tell which keys the shortcut has.
#[test]
fn a_very_late_echo_runs_once_more_and_no_more() {
    for profile in [Profile::KdeWithoutLift, Profile::Hyprland] {
        let one = makro("one", "F13", Key::A, vec![tap(Key::F13)]);
        let stage = Stage::new(profile, vec![one]);
        stage.desktop.lag(Duration::from_millis(1200));
        stage.desktop.tap(Key::F13);
        stage.wait_for("the runs", || stage.count(Key::A) == 2);
        std::thread::sleep(Duration::from_secs(4));
        stage.rest();
        assert_eq!(stage.count(Key::A), 2, "{profile:?}");
    }
    // By time it is no question.
    let one = makro("one", "F13", Key::A, vec![tap(Key::F13)]);
    let stage = Stage::new(Profile::Gnome, vec![one]);
    stage.desktop.lag(Duration::from_millis(1200));
    stage.desktop.tap(Key::F13);
    stage.wait_for("the run", || stage.count(Key::A) == 1);
    std::thread::sleep(Duration::from_millis(1600));
    assert_eq!(stage.count(Key::A), 1);
}

/// F20 and the microphone key are one for most desktops.
#[test]
fn a_macro_that_presses_the_twin_of_its_key_runs_once() {
    for profile in ALL {
        let one = makro("one", "F20", Key::A, vec![tap(Key::MicMute)]);
        let stage = Stage::with(profile, vec![one], |desktop| {
            let both = ["F20", "MicMute"].map(|keys| keys.parse().unwrap());
            desktop.assign(both[0], &both);
        });
        for run in 1..=2 {
            stage.desktop.tap(Key::F20);
            stage.wait_for("the run", || stage.count(Key::A) == run);
            stage.rest();
            assert_eq!(stage.count(Key::A), run, "{profile:?}");
        }
        let through = if gets_through(profile) { 2 } else { 0 };
        assert_eq!(stage.count(Key::MicMute), through, "{profile:?}");
        stage.is_tidy(&format!("{profile:?}"));
    }
}

/// The configuration of Hyprland can give two shortcuts the same key, and then it runs both.
#[test]
fn two_macros_on_one_key_run_once_each() {
    for told in [true, false] {
        let one = makro("one", "F13", Key::A, vec![tap(Key::F13)]);
        let two = makro("two", "F14", Key::B, vec![tap(Key::F13)]);
        let stage = Stage::with(Profile::Hyprland, vec![one, two], |desktop| {
            let [f13, f14] = ["F13", "F14"].map(|keys| keys.parse().unwrap());
            desktop.assign(f13, &[f13]);
            desktop.assign(f14, &[f13]);
            if !told {
                desktop.speak_foreign();
            }
        });
        stage.desktop.tap(Key::F13);
        stage.wait_for("the runs", || {
            stage.count(Key::A) >= 1 && stage.count(Key::B) >= 1
        });
        stage.rest();
        let runs = (stage.count(Key::A), stage.count(Key::B));
        assert_eq!(runs, (1, 1), "{told}");
        stage.is_tidy("both");
    }
}

/// The user lets go of a modifier before the macro presses the rest of its keys: nothing comes back
/// then, and the user's next presses count.
#[test]
fn a_key_without_its_modifier_hides_no_press_of_the_user() {
    let one = makro("one", "Meta+F13", Key::A, vec![wait(30), tap(Key::F13)]);
    let stage = Stage::new(Profile::KdeWithoutLift, vec![one]);
    for run in 1..=4 {
        stage.desktop.user(Key::MetaLeft, true);
        stage.desktop.tap(Key::F13);
        stage.desktop.user(Key::MetaLeft, false);
        stage.wait_for("the run", || stage.count(Key::A) == run);
        std::thread::sleep(Duration::from_millis(1300));
    }
    stage.is_tidy("modifier");
}

/// A macro that is held and presses its own key, that of another macro, and one that is nobody's, in
/// the editor.
fn edited(
    cx: &mut gpui_kit::TestAppContext,
    profile: Profile,
    change: impl FnOnce(&FakeDesktop),
) -> (Stage, gpui_kit::Entity<MacroEditor>) {
    let press = vec![tap(Key::F13), tap(Key::F14), tap(Key::F15)];
    let mut one = makro("one", "F13", Key::A, press);
    one.trigger.mode = TriggerMode::Hold { repeat: false };
    one.release = vec![tap(Key::F13)];
    let two = makro("two", "F14", Key::B, Vec::new());
    let stage = Stage::prepared(profile, vec![one, two], change);
    stage.wait_for("the answers of the desktop", || {
        let list = stage.app.services.shortcuts.list();
        list.iter()
            .filter(|it| it.title.starts_with("Macro"))
            .all(|it| match &it.health {
                BindingHealth::System(status) => status.state != BindingState::Starting,
                _ => false,
            })
    });
    stage.app.install(cx);
    let (page, window) = stage.app.open_page::<MacrosPage>(cx);
    settle(cx, "the list", |cx| {
        page.read_with(cx, |page, _| page.macros().len() == 2)
    });
    let editor = cx.update_window(window, |_, window, cx| {
        page.update(cx, |page, cx| {
            page.open(&MacroId::new("one"), window, cx);
            page.editor().cloned().unwrap()
        })
    });
    (stage, editor.unwrap())
}

/// What it says about the three actions, once that is so.
fn says(
    cx: &mut gpui_kit::TestAppContext,
    editor: &gpui_kit::Entity<MacroEditor>,
    expected: [&[&str]; 3],
) {
    let problems = |cx: &gpui_kit::TestAppContext| {
        editor.read_with(cx, |editor, _| {
            // The first action is the trace.
            [1, 2, 3].map(|index| editor.problems(&ActionPath::top(Phase::Press, index)))
        })
    };
    let until = Instant::now() + Duration::from_secs(5);
    while problems(cx) != expected && Instant::now() < until {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(problems(cx), expected);
}

const PASSES: &str = "F14 is your shortcut for “Macro: two”. The app in front gets the key, but \
                      “Macro: two” does not run. To run it, add Run command.";
const KEPT: &str = "F14 is your shortcut for “Macro: two”, so the desktop keeps it: the app in front \
                    does not get it, and “Macro: two” does not run. Choose other keys for one of \
                    them.";

const ENDS: &str = "On KDE, holding F13 ends when this macro presses F13. Use another key for the \
                    shortcut to hold it longer.";
const KEPT_AND_ENDS: &str = "F13 also starts this macro, so the desktop keeps it: the app in front \
                             does not get it, and holding F13 ends. Use another key for the \
                             shortcut.";
const OWN_PASSES: &str = "F13 also starts this macro. The app in front gets the key, and the macro does \
                          not start again.";
const OWN_KEPT: &str = "F13 also starts this macro, so the desktop keeps it: the app in front does \
                        not get it. Choose another shortcut, such as Super+F13.";

#[gpui_kit::test]
fn on_kde_the_editor_says_that_holding_ends(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::Kde, |_| ());
    says(cx, &editor, [&[ENDS], &[PASSES], &[]]);
    // The release actions run after the hold, so nothing ends there.
    let release = ActionPath::top(Phase::Release, 0);
    let said = editor.read_with(cx, |editor, _| editor.problems(&release));
    assert_eq!(said, [OWN_PASSES]);
}

#[gpui_kit::test]
fn on_x11_the_editor_says_that_the_own_key_passes_and_starts_nothing(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_stage, editor) = edited(cx, Profile::X11, |_| ());
    says(cx, &editor, [&[OWN_PASSES], &[PASSES], &[]]);
}

#[gpui_kit::test]
fn on_gnome_the_editor_says_that_the_desktop_keeps_the_key(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::Gnome, |_| ());
    let keys = "Super+F13".parse::<Shortcut>().unwrap();
    let own_kept = OWN_KEPT.replace("Super+F13", &keys.display_for(Platform::current()));
    says(cx, &editor, [&[&own_kept], &[KEPT], &[]]);
}

#[gpui_kit::test]
fn where_kde_lifts_nothing_the_editor_says_it(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::KdeWithoutLift, |_| ());
    says(cx, &editor, [&[KEPT_AND_ENDS], &[KEPT], &[]]);
}

#[gpui_kit::test]
fn on_hyprland_the_editor_says_that_the_key_is_kept(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::Hyprland, |desktop| {
        for keys in ["F13", "F14"].map(|keys| keys.parse().unwrap()) {
            desktop.assign(keys, &[keys]);
        }
    });
    says(cx, &editor, [&[KEPT_AND_ENDS], &[KEPT], &[]]);
}

#[gpui_kit::test]
fn of_keys_that_are_not_known_the_editor_says_nothing(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::Hyprland, |_| ());
    says(cx, &editor, [&[], &[], &[]]);
}

fn refuse_all(desktop: &FakeDesktop) {
    for keys in ["F13", "F14"] {
        desktop.refuse(keys.parse().unwrap());
    }
}

#[gpui_kit::test]
fn on_kde_the_editor_says_nothing_about_refused_shortcuts(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::Kde, refuse_all);
    says(cx, &editor, [&[], &[], &[]]);
}

/// Also what Sway does, where no shortcut of ours works.
#[gpui_kit::test]
fn on_gnome_the_editor_says_nothing_about_refused_shortcuts(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::Gnome, refuse_all);
    says(cx, &editor, [&[], &[], &[]]);
}

#[gpui_kit::test]
fn the_editor_goes_by_the_keys_that_the_desktop_really_has(cx: &mut gpui_kit::TestAppContext) {
    let (_stage, editor) = edited(cx, Profile::X11, |desktop| {
        let [f14, f15, f16] = ["F14", "F15", "F16"].map(|keys| keys.parse().unwrap());
        desktop.assign(f14, &[f15, f16]);
    });
    let other = PASSES.replace("F14", "F15");
    says(cx, &editor, [&[OWN_PASSES], &[], &[&other]]);
}

#[gpui_kit::test]
fn once_kwin_took_no_key_the_editor_says_that_it_is_kept(cx: &mut gpui_kit::TestAppContext) {
    let (stage, editor) = edited(cx, Profile::Kde, FakeDesktop::lose_exact_way);
    // Nobody knows before the first one.
    says(cx, &editor, [&[ENDS], &[PASSES], &[]]);
    stage.desktop.deck(Key::F14, true);
    stage.desktop.deck(Key::F14, false);
    editor.update(cx, MacroEditor::check);
    says(cx, &editor, [&[KEPT_AND_ENDS], &[KEPT], &[]]);
}

#[gpui_kit::test]
fn the_editor_follows_the_shortcuts_while_it_is_open(cx: &mut gpui_kit::TestAppContext) {
    let (stage, editor) = edited(cx, Profile::X11, |_| ());
    says(cx, &editor, [&[OWN_PASSES], &[PASSES], &[]]);
    let talk = stage.app.services.shortcuts.owner("talk");
    talk.register("talk", "F15".parse().unwrap(), "Push to talk")
        .unwrap();
    let text = "F15 is your shortcut for “Push to talk”. The app in front gets the key, but “Push to \
                talk” does not run. To run it, add Run command.";
    says(cx, &editor, [&[OWN_PASSES], &[PASSES], &[text]]);
    talk.unregister("talk");
    says(cx, &editor, [&[OWN_PASSES], &[PASSES], &[]]);
}

/// Recording a shortcut in a window, which cannot tell the keyboards apart.
#[gpui_kit::test]
fn a_field_takes_no_keys_of_a_macro(cx: &mut gpui_kit::TestAppContext) {
    let stage = Stage::new(Profile::Kde, vec![makro("one", "F13", Key::A, Vec::new())]);
    stage.app.install(cx);
    let (_page, _window) = stage.app.open_page::<MacrosPage>(cx);
    let window = cx.add_window(|window, cx| ShortcutField::new("this", None, window, cx));
    let field = window.root(cx).unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.activate_window();
        field.update(cx, |field, cx| field.start_recording(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let own = stage.app.services.own_input.clone();
    let sending = own.sending();
    cx.simulate_keystrokes(window.into(), "ctrl-alt-k");
    field.read_with(cx, |field, _| {
        assert!(field.is_recording() && field.value().is_none());
        let why = field.error().unwrap();
        assert_eq!(
            why,
            "A macro is pressing keys. Stop it to record a shortcut."
        );
    });
    drop(sending);
    // What it sent a moment ago may still be on its way.
    cx.simulate_keystrokes(window.into(), "escape");
    assert!(field.read_with(cx, |field, _| field.is_recording()));
    std::thread::sleep(Duration::from_millis(300));
    cx.simulate_keystrokes(window.into(), "ctrl-alt-k");
    field.read_with(cx, |field, _| {
        assert_eq!(field.value(), "Ctrl+Alt+K".parse().ok());
        assert!(!field.is_recording() && field.error().is_none());
    });
}

/// Under Wayland a field only hears of keys through its window, by the names that the key map has.
#[gpui_kit::test]
fn a_field_records_the_extra_function_keys_in_its_window(cx: &mut gpui_kit::TestAppContext) {
    let stage = Stage::new(Profile::Kde, Vec::new());
    stage.app.install(cx);
    let (_page, _window) = stage.app.open_page::<MacrosPage>(cx);
    let window = cx.add_window(|window, cx| ShortcutField::new("this", None, window, cx));
    let field = window.root(cx).unwrap();
    for (pressed, expected) in [
        ("xf86tools", "F13"),
        ("xf86launch5", "F14"),
        ("xf86launch6", "F15"),
        ("ctrl-xf86launch7", "Ctrl+F16"),
        ("xf86launch8", "F17"),
        ("xf86launch9", "F18"),
        ("f19", "F19"),
        ("xf86audiomicmute", "F20"),
        ("xf86touchpadtoggle", "F21"),
        ("xf86touchpadon", "F22"),
        ("xf86touchpadoff", "F23"),
        ("f24", "F24"),
    ] {
        cx.update_window(window.into(), |_, window, cx| {
            window.activate_window();
            field.update(cx, |field, cx| field.start_recording(window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        // A key that no shortcut can have is not met with silence.
        cx.simulate_keystrokes(window.into(), "xf86launch0");
        field.read_with(cx, |field, _| {
            assert!(field.is_recording() && field.error().is_some());
        });
        cx.simulate_keystrokes(window.into(), pressed);
        field.read_with(cx, |field, _| {
            assert_eq!(field.value(), expected.parse().ok(), "{pressed}");
            assert!(!field.is_recording() && field.error().is_none());
        });
    }
}

/// KDE opens System Settings with F13, and the window never hears of the key.
#[gpui_kit::test]
fn a_field_says_why_no_key_came_when_the_desktop_took_it(cx: &mut gpui_kit::TestAppContext) {
    let stage = Stage::new(Profile::Kde, Vec::new());
    stage.app.install(cx);
    let (_page, _window) = stage.app.open_page::<MacrosPage>(cx);
    let window = cx.add_window(|window, cx| ShortcutField::new("this", None, window, cx));
    let field = window.root(cx).unwrap();
    let record = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.activate_window();
            field.update(cx, |field, cx| field.start_recording(window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        field.read_with(cx, |field, _| {
            assert!(field.error().is_none());
            // F20 to F23 do something without a window.
            let hint = field.hint().unwrap();
            assert!(hint.contains("something else has the keys"), "{hint}");
        });
    };
    record(cx);
    gpui_kit::VisualTestContext::from_window(window.into(), cx).deactivate_window();
    field.read_with(cx, |field, _| {
        assert!(!field.is_recording() && field.value().is_none());
        let why = field.error().unwrap();
        assert!(why.contains("another window came up"), "{why}");
    });
    // Leaving the field for something else in the window is no riddle.
    record(cx);
    cx.update_window(window.into(), |_, window, cx| window.blur(cx))
        .unwrap();
    cx.run_until_parked();
    field.read_with(cx, |field, _| {
        assert!(!field.is_recording() && field.error().is_none());
    });
}

/// Whoever watches keys knows that they are the deck's, also between the press and the release.
#[test]
fn watchers_know_while_a_macro_holds_a_key() {
    let hold = Action::Repeat {
        count: RepeatCount::Times(1),
        actions: vec![
            Action::KeyDown {
                key: Key::ShiftLeft,
            },
            wait(600),
        ],
    };
    let one = makro("one", "F13", Key::A, vec![hold]);
    let stage = Stage::new(Profile::Kde, vec![one]);
    let own = stage.app.services.own_input.clone();
    assert!(!own.is_busy(Duration::ZERO));
    stage.desktop.tap(Key::F13);
    stage.wait_for("the key", || stage.count(Key::ShiftLeft) == 1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(own.is_busy(Duration::ZERO));
    stage.rest();
    assert!(!own.is_busy(Duration::ZERO));
    stage.is_tidy("held");
}

/// The user holds Ctrl in a game and presses F13, whose macro presses F13 or Ctrl+F13 itself.
#[test]
fn a_macro_with_more_modifiers_does_not_run_itself() {
    let every = [
        Modifiers::NONE,
        Modifiers::CTRL,
        Modifiers::SHIFT | Modifiers::ALT,
        Modifiers::META,
    ];
    for profile in ALL.into_iter().filter(|it| *it != Profile::Hyprland) {
        for modifiers in every {
            let about = format!("{profile:?} {modifiers}");
            let own = Action::KeyTap {
                key: Key::F13,
                modifiers,
                hold_ms: None,
            };
            let mut one = makro("one", "F13", Key::A, vec![wait(5), own, wait(5)]);
            one.trigger.more_modifiers = true;
            let stage = Stage::new(profile, vec![one]);
            stage.desktop.user(Key::ControlLeft, true);
            for run in 1..=2 {
                stage.desktop.tap(Key::F13);
                stage.wait_for("the run", || stage.count(Key::A) == run);
                stage.rest();
                assert_eq!(stage.count(Key::A), run, "{about}");
                let through = if gets_through(profile) { run } else { 0 };
                assert_eq!(stage.count(Key::F13), through, "{about}");
            }
            stage.desktop.user(Key::ControlLeft, false);
            // Without Ctrl it is the same shortcut.
            stage.desktop.tap(Key::F13);
            stage.wait_for("the last run", || stage.count(Key::A) == 3);
            stage.rest();
            assert_eq!(stage.count(Key::A), 3, "{about}");
            assert_eq!(stage.desktop.away(), 0, "{about}");
            assert!(stage.desktop.down().is_empty(), "{about}");
        }
    }
}

#[test]
fn without_the_option_a_macro_does_not_start_while_ctrl_is_held() {
    let one = makro("one", "F13", Key::A, Vec::new());
    let stage = Stage::new(Profile::Kde, vec![one]);
    stage.desktop.user(Key::ControlLeft, true);
    stage.desktop.tap(Key::F13);
    stage.rest();
    assert_eq!((stage.count(Key::A), stage.count(Key::F13)), (0, 1));
}
