//! The keys that macros press are the deck's own: they reach the app in front, run no shortcut and are
//! not recorded. Over a desktop that treats keys as the real ones do.

use deck_core::flume;
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_hotkeys::testing::{FakeDesktop, Profile};
use deck_input::{Backend, Point, Rect, Simulator};
use deck_macros::{Action, Macro, MacroId, RepeatCount, TriggerMode, WhileRunning};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{Backends, BindingId, GlobalKeys};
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
        let ids: Vec<_> = macros.iter().map(|makro| makro.id.to_string()).collect();
        for makro in macros {
            app.services.macros.save(makro).unwrap();
        }
        let stage = Self {
            app,
            desktop,
            _folder: folder,
        };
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
                makro(&format!("m{index}"), &key.to_string(), trace, press(*key))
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
/// and not for ever.
#[test]
fn a_very_late_echo_runs_once_more_and_no_more() {
    let one = makro("one", "F13", Key::A, vec![tap(Key::F13)]);
    let stage = Stage::new(Profile::KdeWithoutLift, vec![one]);
    stage.desktop.lag(Duration::from_millis(1200));
    stage.desktop.tap(Key::F13);
    stage.wait_for("the runs", || stage.count(Key::A) == 2);
    std::thread::sleep(Duration::from_secs(3));
    stage.rest();
    assert_eq!(stage.count(Key::A), 2);
    // By time it is no question.
    let one = makro("one", "F13", Key::A, vec![tap(Key::F13)]);
    let stage = Stage::new(Profile::Gnome, vec![one]);
    stage.desktop.lag(Duration::from_millis(1200));
    stage.desktop.tap(Key::F13);
    stage.wait_for("the run", || stage.count(Key::A) == 1);
    std::thread::sleep(Duration::from_millis(1600));
    assert_eq!(stage.count(Key::A), 1);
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
