use super::*;
use crate::apps::{AppFilter, FocusedApp};
use crate::host::Interrupt;
use crate::mic::{MicMute, MicRules};
use crate::model::{MoveTarget, PathSegment, RepeatCount, Trigger};
use crate::process::{Exit, RunningProgram};
use deck_core::command::{CommandError, Invocation};
use deck_core::keys::Modifiers;
use deck_core::platform::Platform;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// How long a test waits for a thread before it fails.
const PATIENCE: Duration = Duration::from_secs(10);

/// Virtual time. It either jumps ahead whenever a macro sleeps, or moves only by hand.
#[derive(Default)]
struct TestClock {
    by_hand: AtomicBool,
    now: Mutex<Duration>,
    sleepers: Mutex<Vec<Duration>>,
}

impl TestClock {
    fn advance(&self, ms: u64) {
        *self.now.lock() += Duration::from_millis(ms);
    }
}

impl Clock for TestClock {
    fn now(&self) -> Duration {
        *self.now.lock()
    }

    fn sleep(&self, duration: Duration, interrupt: &Interrupt<'_>) {
        if !self.by_hand.load(Ordering::Relaxed) {
            if !interrupt.is_set() {
                *self.now.lock() += duration;
            }
            return;
        }
        let deadline = self.now() + duration;
        self.sleepers.lock().push(deadline);
        while self.now() < deadline && !interrupt.wait(Duration::from_millis(1)) {}
        let mut sleepers = self.sleepers.lock();
        let at = sleepers.iter().position(|other| *other == deadline);
        sleepers.remove(at.unwrap());
    }
}

/// Input and host in one: writes down what happens, with the time in milliseconds.
#[derive(Default)]
struct Fake {
    clock: Arc<TestClock>,
    log: Mutex<Vec<(u64, String)>>,
    focused: Mutex<Option<FocusedApp>>,
    /// Entries that fail after they are written down.
    broken: Mutex<Vec<String>>,
    /// Entries that fail the first time.
    flaky: Mutex<Vec<String>>,
    /// Releases panic after they are written down.
    crashing: AtomicBool,
    /// How often a program says it is still running, and its exit code.
    program: Mutex<(u32, i32)>,
    /// For commands that use the engine.
    engine: OnceLock<std::sync::Weak<MacroEngine>>,
    /// Makes the "hang" command return.
    unhang: AtomicBool,
}

impl Fake {
    fn note(&self, entry: impl Into<String>) -> Result<(), ActionError> {
        let entry = entry.into();
        let mut flaky = self.flaky.lock();
        let fails_once = flaky.iter().position(|other| *other == entry);
        if let Some(at) = fails_once {
            flaky.remove(at);
        }
        drop(flaky);
        let result = if fails_once.is_some() || self.broken.lock().contains(&entry) {
            Err(ActionError::Failed(format!("{entry} is broken")))
        } else {
            Ok(())
        };
        let now = self.clock.now().as_millis() as u64;
        self.log.lock().push((now, entry));
        result
    }
}

impl InputSink for Fake {
    fn key(&self, key: Key, down: bool) -> Result<(), ActionError> {
        let result = self.note(format!("{} {key}", if down { "down" } else { "up" }));
        if !down && self.crashing.load(Ordering::Relaxed) {
            panic!("the sink crashed (expected in this test)");
        }
        result
    }
    fn button(&self, button: MouseButton, down: bool) -> Result<(), ActionError> {
        self.note(format!("{} {button}", if down { "down" } else { "up" }))
    }
    fn move_to(&self, x: i32, y: i32) -> Result<(), ActionError> {
        self.note(format!("move to {x},{y}"))
    }
    fn move_by(&self, dx: i32, dy: i32) -> Result<(), ActionError> {
        self.note(format!("move by {dx},{dy}"))
    }
    fn scroll(&self, dx: f64, dy: f64) -> Result<(), ActionError> {
        self.note(format!("scroll {dx},{dy}"))
    }
    fn text(&self, text: &str) -> Result<(), ActionError> {
        self.note(format!("type {text}"))
    }
    fn display_size(&self) -> Result<(u32, u32), ActionError> {
        Ok((1920, 1080))
    }
}

struct FakeProgram {
    polls: u32,
    code: i32,
}

impl RunningProgram for FakeProgram {
    fn try_wait(&mut self) -> Result<Option<Exit>, ActionError> {
        if self.polls == 0 {
            return Ok(Some(Exit {
                code: Some(self.code),
            }));
        }
        self.polls -= 1;
        Ok(None)
    }
}

impl MacroHost for Fake {
    fn invoke(&self, invocation: &Invocation) -> Result<(), CommandError> {
        let _ = self.note(format!("invoke {} {}", invocation.command, invocation.args));
        let engine = || {
            self.engine
                .get()
                .and_then(|engine| engine.upgrade())
                .unwrap()
        };
        match invocation.command.as_str() {
            "crash" => panic!("the host crashed (expected in this test)"),
            "hang" => {
                while !self.unhang.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            }
            "macro.activate" => engine()
                .activate(invocation.args.as_str().unwrap())
                .map(|_| ())
                .map_err(CommandError::failed),
            "macro.stop" => {
                engine().stop(invocation.args.as_str().unwrap());
                Ok(())
            }
            "missing" => Err(CommandError::NotFound("missing".into())),
            _ => Ok(()),
        }
    }
    fn focused_app(&self) -> Result<Option<FocusedApp>, ActionError> {
        if self.broken.lock().iter().any(|entry| entry == "focus") {
            return Err(ActionError::Failed("focus is broken".into()));
        }
        Ok(self.focused.lock().clone())
    }
    fn mic_mute(&self, state: MicMute) -> Result<(), ActionError> {
        self.note(format!("mute {state:?}"))
    }
    fn mic_rules(&self, rules: &MicRules) -> Result<(), ActionError> {
        self.note(format!(
            "rules {:?} {}",
            rules
                .rules
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            rules.volume
        ))
    }
    fn set_clipboard(&self, text: &str) -> Result<(), ActionError> {
        self.note(format!("copy {text}"))
    }
    fn open_url(&self, url: &str) -> Result<(), ActionError> {
        self.note(format!("open {url}"))
    }
    fn run_program(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<Box<dyn RunningProgram>, ActionError> {
        self.note(format!("start {program} {}", args.join(" ")))?;
        let (polls, code) = *self.program.lock();
        Ok(Box::new(FakeProgram { polls, code }))
    }
}

struct Rig {
    engine: Arc<MacroEngine>,
    fake: Arc<Fake>,
    events: Receiver<MacroEvent>,
}

impl Rig {
    /// Time jumps ahead by itself.
    fn new(macros: impl IntoIterator<Item = Macro>) -> Self {
        let fake = Arc::new(Fake::default());
        let engine = Arc::new(MacroEngine::with_clock(
            fake.clone(),
            fake.clone(),
            fake.clock.clone(),
        ));
        engine.set_macros(macros);
        fake.engine.set(Arc::downgrade(&engine)).unwrap();
        let events = engine.subscribe();
        Self {
            engine,
            fake,
            events,
        }
    }

    /// Time stands still until [`Self::advance`].
    fn by_hand(macros: impl IntoIterator<Item = Macro>) -> Self {
        let rig = Self::new(macros);
        rig.fake.clock.by_hand.store(true, Ordering::Relaxed);
        rig
    }

    fn press(&self) -> Activation {
        self.engine.activate("m").unwrap()
    }

    fn release(&self) {
        self.engine.deactivate("m");
    }

    fn idle(&self) {
        assert!(self.engine.wait_idle(PATIENCE), "{:?}", self.log());
    }

    fn until(&self, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < PATIENCE, "no {what}: {:?}", self.log());
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Waits for a macro to sleep until `ms`.
    fn asleep_until(&self, ms: u64) {
        let deadline = Duration::from_millis(ms);
        self.until("sleeper", || {
            self.fake.clock.sleepers.lock().contains(&deadline)
        });
    }

    fn wait_for(&self, entry: &str) {
        self.until(entry, || self.log().iter().any(|other| other == entry));
    }

    fn advance(&self, ms: u64) {
        self.fake.clock.advance(ms);
    }

    fn focus(&self, process: &str) {
        *self.fake.focused.lock() = Some(FocusedApp::from_process(process));
    }

    fn break_down(&self, entry: &str) {
        self.fake.broken.lock().push(entry.into());
    }

    fn log(&self) -> Vec<String> {
        let log = self.fake.log.lock();
        log.iter().map(|(_, entry)| entry.clone()).collect()
    }

    fn timed_log(&self) -> Vec<(u64, String)> {
        self.fake.log.lock().clone()
    }

    /// Everything that went down is up again, and ended up.
    fn assert_nothing_held(&self) {
        let mut down = std::collections::BTreeSet::new();
        for entry in self.log() {
            if let Some(input) = entry.strip_prefix("down ") {
                down.insert(input.to_owned());
            } else if let Some(input) = entry.strip_prefix("up ") {
                down.remove(input);
            }
        }
        assert!(down.is_empty(), "held: {down:?}, {:?}", self.log());
        assert!(self.engine.inner.held.lock().is_empty());
    }

    fn outcomes(&self) -> Vec<Outcome> {
        self.events
            .try_iter()
            .filter_map(|event| match event {
                MacroEvent::Finished { outcome, .. } => Some(outcome),
                _ => None,
            })
            .collect()
    }

    fn errors(&self) -> Vec<String> {
        self.events
            .try_iter()
            .filter_map(|event| match event {
                MacroEvent::Error { error, .. } => Some(error.to_string()),
                _ => None,
            })
            .collect()
    }
}

fn makro(mode: TriggerMode, press: Vec<Action>, release: Vec<Action>) -> Macro {
    Macro {
        id: "m".into(),
        trigger: Trigger {
            mode,
            ..Trigger::default()
        },
        press,
        release,
        ..Macro::new("m")
    }
}

const HOLD: TriggerMode = TriggerMode::Hold { repeat: false };
const HOLD_LOOP: TriggerMode = TriggerMode::Hold { repeat: true };

fn once(while_running: WhileRunning) -> TriggerMode {
    TriggerMode::Once { while_running }
}

fn text(text: &str) -> Action {
    Action::TypeText {
        text: text.into(),
        interval_ms: 0,
    }
}

fn wait(ms: u64) -> Action {
    Action::Delay { ms, max_ms: None }
}

fn down(key: Key) -> Action {
    Action::KeyDown { key }
}

fn up(key: Key) -> Action {
    Action::KeyUp { key }
}

fn invoke(command: &str, args: &str) -> Action {
    Action::InvokeCommand(Invocation::with_args(command, args))
}

fn forever(actions: Vec<Action>) -> Action {
    Action::Repeat {
        count: RepeatCount::Forever,
        actions,
    }
}

/// Runs actions once and returns what they did.
fn run_once(actions: Vec<Action>) -> Vec<(u64, String)> {
    let rig = Rig::new([makro(TriggerMode::default(), actions, vec![])]);
    assert_eq!(rig.press(), Activation::Started);
    rig.idle();
    rig.assert_nothing_held();
    assert_eq!(rig.errors(), [""; 0]);
    rig.timed_log()
}

fn log(entries: &[(u64, &str)]) -> Vec<(u64, String)> {
    entries
        .iter()
        .map(|(at, entry)| (*at, (*entry).to_owned()))
        .collect()
}

// What each action does.

#[test]
fn keys_go_down_and_up() {
    assert_eq!(
        run_once(vec![down(Key::A), wait(5), up(Key::A), up(Key::B)]),
        log(&[(0, "down A"), (5, "up A"), (5, "up B")])
    );
}

#[test]
fn a_tap_holds_its_modifiers_around_the_key() {
    let tap = |modifiers, hold_ms| Action::KeyTap {
        key: Key::T,
        modifiers,
        hold_ms,
    };
    assert_eq!(
        run_once(vec![tap(Modifiers::CTRL | Modifiers::SHIFT, Some(30))]),
        log(&[
            (0, "down ControlLeft"),
            (0, "down ShiftLeft"),
            (0, "down T"),
            (30, "up T"),
            (30, "up ShiftLeft"),
            (30, "up ControlLeft"),
        ])
    );
    assert_eq!(
        run_once(vec![tap(Modifiers::NONE, None)]),
        log(&[(0, "down T"), (DEFAULT_TAP_MS, "up T")])
    );
    // A modifier an earlier action holds stays down.
    assert_eq!(
        run_once(vec![
            down(Key::ShiftLeft),
            tap(Modifiers::SHIFT, Some(0)),
            text("x"),
            up(Key::ShiftLeft)
        ]),
        log(&[
            (0, "down ShiftLeft"),
            (0, "down T"),
            (0, "up T"),
            (0, "type x"),
            (0, "up ShiftLeft"),
        ])
    );
}

#[test]
fn text_is_typed_at_once_or_slowly() {
    let slowly = Action::TypeText {
        text: "añ😀".into(),
        interval_ms: 10,
    };
    assert_eq!(
        run_once(vec![text("hello"), slowly]),
        log(&[
            (0, "type hello"),
            (0, "type a"),
            (10, "type ñ"),
            (20, "type 😀")
        ])
    );
}

#[test]
fn the_mouse_clicks_moves_and_scrolls() {
    let button = MouseButton::Left;
    assert_eq!(
        run_once(vec![
            Action::MouseMove(MoveTarget::Absolute { x: 5, y: 6 }),
            Action::MouseMove(MoveTarget::Relative { x: -5, y: 6 }),
            Action::MouseMove(MoveTarget::Fraction {
                x: 0.5,
                y: 0.25,
                offset_x: -10,
                offset_y: 0
            }),
            Action::MouseMove(MoveTarget::Fraction {
                x: 1.0,
                y: 0.0,
                offset_x: 0,
                offset_y: -4
            }),
            Action::Scroll { dx: 0.0, dy: -2.0 },
            Action::MouseDown { button },
            Action::MouseUp { button },
            Action::MouseClick { button, count: 2 },
        ]),
        log(&[
            (0, "move to 5,6"),
            (0, "move by -5,6"),
            (0, "move to 950,270"),
            (0, "move to 1919,0"),
            (0, "scroll 0,-2"),
            (0, "down MouseLeft"),
            (0, "up MouseLeft"),
            (0, "down MouseLeft"),
            (12, "up MouseLeft"),
            (42, "down MouseLeft"),
            (54, "up MouseLeft"),
        ])
    );
}

#[test]
fn random_delays_stay_in_their_range() {
    for (ms, max_ms) in [(10, 20), (20, 10), (15, 15)] {
        let entries = run_once(vec![
            Action::Delay {
                ms,
                max_ms: Some(max_ms),
            },
            text("x"),
        ]);
        assert!((10..=20).contains(&entries[0].0), "{entries:?}");
    }
}

#[test]
fn repeats_nest() {
    let repeat = |times, actions| Action::Repeat {
        count: RepeatCount::Times(times),
        actions,
    };
    let entries = run_once(vec![
        repeat(2, vec![text("a"), repeat(2, vec![text("b")])]),
        repeat(0, vec![text("never")]),
        repeat(u32::MAX, vec![]),
    ]);
    let entries: Vec<_> = entries.into_iter().map(|(_, entry)| entry).collect();
    assert_eq!(
        entries,
        ["type a", "type b", "type b", "type a", "type b", "type b"]
    );
}

#[test]
fn conditions_look_at_the_focused_app_when_they_run() {
    let branch = Action::IfFocused {
        apps: vec!["game".into()],
        then: vec![text("in")],
        otherwise: vec![text("out")],
    };
    let rig = Rig::by_hand([makro(
        TriggerMode::default(),
        vec![branch.clone(), wait(10), branch.clone(), wait(10), branch],
        vec![],
    )]);
    rig.press();
    rig.asleep_until(10);
    rig.focus("Game.exe");
    rig.advance(10);
    rig.asleep_until(20);
    rig.break_down("focus");
    rig.advance(10);
    rig.idle();
    assert_eq!(rig.log(), ["type out", "type in", "type out"]);
    assert_eq!(rig.errors(), ["focus is broken"]);
}

#[test]
fn the_host_does_the_rest() {
    let modifier = if Platform::current() == Platform::MacOs {
        "MetaLeft"
    } else {
        "ControlLeft"
    };
    let entries = run_once(vec![
        Action::InvokeCommand(Invocation::with_args(
            "soundboard.play",
            serde_json::json!({ "id": 1 }),
        )),
        Action::RunProgram {
            program: "editor".into(),
            args: vec!["a b".into(), "c".into()],
            wait: false,
        },
        Action::OpenUrl {
            url: "https://example.com".into(),
        },
        Action::SetClipboard { text: "x".into() },
        Action::Paste,
        Action::MicMute {
            state: MicMute::Off,
        },
        Action::MicRules(MicRules::parse(["discord", "!all"], 0.5).unwrap()),
        Action::Comment {
            text: "nothing".into(),
        },
    ]);
    let entries: Vec<_> = entries.into_iter().map(|(_, entry)| entry).collect();
    assert_eq!(
        entries,
        [
            "invoke soundboard.play {\"id\":1}",
            "start editor a b c",
            "open https://example.com",
            "copy x",
            &format!("down {modifier}"),
            "down V",
            "up V",
            &format!("up {modifier}"),
            "mute Off",
            "rules [\"discord\", \"!all\"] 0.5",
        ]
    );
}

#[test]
fn programs_can_be_waited_for() {
    let run = Action::RunProgram {
        program: "p".into(),
        args: vec![],
        wait: true,
    };
    let rig = Rig::new([makro(
        TriggerMode::default(),
        vec![run, text("after")],
        vec![],
    )]);
    *rig.fake.program.lock() = (3, 2);
    rig.press();
    rig.idle();
    assert_eq!(rig.timed_log(), log(&[(0, "start p "), (75, "type after")]));
    assert_eq!(rig.errors(), ["\"p\" ended with code 2"]);
}

#[cfg(unix)]
#[test]
fn a_real_program_runs_on_the_real_clock() {
    /// Uses the default `run_program`.
    struct Plain;
    impl MacroHost for Plain {
        fn invoke(&self, _: &Invocation) -> Result<(), CommandError> {
            Ok(())
        }
        fn focused_app(&self) -> Result<Option<FocusedApp>, ActionError> {
            Ok(None)
        }
        fn mic_mute(&self, _: MicMute) -> Result<(), ActionError> {
            Ok(())
        }
        fn mic_rules(&self, _: &MicRules) -> Result<(), ActionError> {
            Ok(())
        }
        fn set_clipboard(&self, _: &str) -> Result<(), ActionError> {
            Ok(())
        }
        fn open_url(&self, _: &str) -> Result<(), ActionError> {
            Ok(())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("out");
    let engine = MacroEngine::new(Arc::new(Fake::default()), Arc::new(Plain));
    let script = format!("sleep 0.05; echo done > '{}'", file.display());
    engine.insert(makro(
        TriggerMode::default(),
        vec![
            Action::RunProgram {
                program: "sh".into(),
                args: vec!["-c".into(), script],
                wait: true,
            },
            wait(20),
        ],
        vec![],
    ));
    let start = Instant::now();
    engine.activate("m").unwrap();
    assert!(engine.wait_idle(PATIENCE));
    assert!(start.elapsed() >= Duration::from_millis(70));
    assert_eq!(std::fs::read_to_string(file).unwrap(), "done\n");
}

#[test]
fn stop_ends_the_phase_from_any_depth() {
    let branch = Action::IfFocused {
        apps: vec!["x".into()],
        then: vec![],
        otherwise: vec![text("b"), Action::Stop, text("never")],
    };
    let actions = vec![text("a"), forever(vec![branch]), text("never")];
    let rig = Rig::new([makro(TriggerMode::Toggle, actions, vec![text("c")])]);
    rig.press();
    rig.idle();
    assert_eq!(rig.log(), ["type a", "type b", "type c"]);
    assert_eq!(rig.outcomes(), [Outcome::Completed]);
}

// Trigger modes.

#[test]
fn every_press_of_a_one_shot_macro_fires() {
    let tap = Action::KeyTap {
        key: Key::K,
        modifiers: Modifiers::NONE,
        hold_ms: None,
    };
    let rig = Rig::by_hand([makro(
        once(WhileRunning::Restart),
        vec![tap, wait(1000), text("late")],
        vec![text("never")],
    )]);
    assert_eq!(rig.press(), Activation::Started);
    rig.release();
    assert_eq!(rig.press(), Activation::Queued);
    rig.release();
    assert_eq!(rig.press(), Activation::Queued);
    // The taps are not cut short, but the long wait behind them is.
    rig.asleep_until(12);
    rig.advance(12);
    rig.asleep_until(24);
    rig.advance(12);
    rig.asleep_until(36);
    rig.advance(12);
    rig.asleep_until(1036);
    rig.advance(1000);
    rig.idle();
    let expected = [
        "down K",
        "up K",
        "down K",
        "up K",
        "down K",
        "up K",
        "type late",
    ];
    assert_eq!(rig.log(), expected);
    assert_eq!(
        rig.outcomes(),
        [Outcome::Stopped, Outcome::Stopped, Outcome::Completed]
    );
}

#[test]
fn a_running_one_shot_macro_ignores_or_stops() {
    let actions = vec![text("a"), wait(100), text("b")];
    let rig = Rig::by_hand([makro(once(WhileRunning::Ignore), actions.clone(), vec![])]);
    rig.press();
    rig.asleep_until(100);
    assert_eq!(rig.press(), Activation::Ignored);
    rig.advance(100);
    rig.idle();
    assert_eq!(rig.log(), ["type a", "type b"]);

    let rig = Rig::by_hand([makro(once(WhileRunning::Stop), actions, vec![])]);
    rig.press();
    rig.asleep_until(100);
    assert_eq!(rig.press(), Activation::Stopping);
    rig.idle();
    assert_eq!(rig.log(), ["type a"]);
    assert_eq!(rig.outcomes(), [Outcome::Stopped]);
}

#[test]
fn a_held_macro_keeps_its_keys_until_the_release() {
    // The user's "Ctrl + A" macro.
    let (ctrl, a) = (Key::ControlLeft, Key::A);
    let rig = Rig::new([makro(
        HOLD,
        vec![down(ctrl), down(a)],
        vec![text("released"), up(ctrl), up(a)],
    )]);
    rig.press();
    rig.wait_for("down A");
    // Auto-repeat of the shortcut.
    assert_eq!(rig.press(), Activation::Ignored);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(rig.log(), ["down ControlLeft", "down A"]);
    assert_eq!(rig.engine.active()[0].phase, Phase::Press);
    rig.release();
    rig.idle();
    assert_eq!(
        rig.log()[2..],
        [
            "up A",
            "up ControlLeft",
            "type released",
            "up ControlLeft",
            "up A"
        ]
    );
    rig.assert_nothing_held();
    assert_eq!(rig.outcomes(), [Outcome::Completed]);
}

#[test]
fn a_held_macro_can_repeat() {
    let rig = Rig::by_hand([makro(
        HOLD_LOOP,
        vec![text("x"), wait(10)],
        vec![text("end")],
    )]);
    rig.press();
    rig.asleep_until(10);
    rig.advance(10);
    rig.asleep_until(20);
    rig.release();
    rig.idle();
    assert_eq!(rig.log(), ["type x", "type x", "type end"]);
}

#[test]
fn a_toggle_loops_until_the_next_press() {
    let rig = Rig::by_hand([makro(
        TriggerMode::Toggle,
        vec![down(Key::W), wait(10)],
        vec![text("end")],
    )]);
    assert_eq!(rig.press(), Activation::Started);
    rig.release();
    rig.asleep_until(10);
    rig.advance(10);
    rig.asleep_until(20);
    assert_eq!(rig.press(), Activation::Stopping);
    rig.release();
    rig.idle();
    assert_eq!(rig.log(), ["down W", "down W", "up W", "type end"]);
    // And again.
    assert_eq!(rig.press(), Activation::Started);
    rig.asleep_until(20);
    rig.press();
    rig.idle();
    assert_eq!(rig.outcomes(), [Outcome::Completed; 2]);
}

#[test]
fn a_quick_tap_still_does_everything_before_the_first_wait() {
    for _ in 0..50 {
        let rig = Rig::by_hand([makro(
            HOLD,
            vec![text("on"), text("too"), wait(5), text("never")],
            vec![text("off")],
        )]);
        rig.press();
        rig.release();
        rig.idle();
        assert_eq!(rig.log(), ["type on", "type too", "type off"]);
    }
}

#[test]
fn an_endless_loop_without_a_delay_is_slowed_down_and_stops() {
    let rig = Rig::new([makro(
        HOLD,
        vec![forever(vec![Action::Comment {
            text: String::new(),
        }])],
        vec![text("off")],
    )]);
    rig.press();
    rig.until("loop", || rig.fake.clock.now() > Duration::from_millis(50));
    rig.release();
    rig.idle();
    assert_eq!(rig.log(), ["type off"]);
}

// Push to talk, which is what the release phase is for.

fn push_to_talk() -> Macro {
    let mute = |state| Action::MicMute { state };
    makro(
        HOLD,
        vec![mute(MicMute::Off)],
        vec![wait(200), mute(MicMute::On)],
    )
}

fn in_game(mut makro: Macro) -> Macro {
    makro.target_apps = AppFilter {
        allow: vec!["arc raiders".into()],
        deny: vec![],
    };
    makro
}

#[test]
fn pressing_again_during_the_release_delay_keeps_the_microphone_open() {
    let rig = Rig::by_hand([push_to_talk()]);
    rig.press();
    rig.wait_for("mute Off");
    rig.release();
    rig.asleep_until(200);
    rig.advance(100);
    assert_eq!(rig.press(), Activation::Queued);
    rig.until("second press", || rig.log().len() == 2);
    rig.release();
    rig.asleep_until(300);
    rig.advance(200);
    rig.idle();
    assert_eq!(
        rig.timed_log(),
        log(&[(0, "mute Off"), (100, "mute Off"), (300, "mute On")])
    );
}

#[test]
fn a_release_counts_even_when_the_focused_app_is_unknown() {
    let rig = Rig::new([in_game(push_to_talk())]);
    rig.focus("Arc Raiders");
    rig.press();
    rig.wait_for("mute Off");
    *rig.fake.focused.lock() = None;
    rig.release();
    rig.idle();
    assert_eq!(rig.log(), ["mute Off", "mute On"]);
    rig.focus("Arc Raiders");
    assert_eq!(rig.press(), Activation::Started);
    rig.release();
    rig.idle();
    assert_eq!(rig.log().len(), 4);
}

#[test]
fn presses_in_other_apps_and_stray_releases_do_nothing() {
    let rig = Rig::new([in_game(push_to_talk())]);
    rig.release();
    rig.focus("firefox");
    rig.press();
    rig.idle();
    rig.release();
    rig.idle();
    assert_eq!(rig.log(), [""; 0]);
    let events: Vec<_> = rig.events.try_iter().collect();
    assert_eq!(
        events,
        [MacroEvent::Skipped {
            id: "m".into(),
            app: Some("firefox".into())
        }]
    );
}

#[test]
fn a_press_that_is_ruled_out_does_not_cost_the_release_actions() {
    let rig = Rig::by_hand([in_game(push_to_talk())]);
    rig.focus("Arc Raiders");
    rig.press();
    rig.wait_for("mute Off");
    rig.release();
    rig.asleep_until(200);
    rig.focus("firefox");
    rig.advance(50);
    rig.press();
    rig.release();
    rig.asleep_until(250);
    rig.advance(200);
    rig.idle();
    assert_eq!(rig.log(), ["mute Off", "mute On"]);
}

#[test]
fn a_press_that_is_taken_back_does_not_cost_the_release_actions() {
    for _ in 0..50 {
        let rig = Rig::by_hand([push_to_talk()]);
        rig.press();
        rig.wait_for("mute Off");
        rig.release();
        rig.asleep_until(200);
        rig.press();
        rig.engine.stop_all();
        // Whichever side of the race won, the last word is "mute".
        rig.fake.clock.by_hand.store(false, Ordering::Relaxed);
        rig.advance(1000);
        rig.idle();
        assert_eq!(rig.log().last().unwrap(), "mute On", "{:?}", rig.log());
    }
}

#[test]
fn a_press_after_a_run_that_was_taken_back_is_not_by_hand() {
    let rig = Rig::new([makro(
        HOLD,
        vec![text("on")],
        vec![invoke("hang", ""), text("off")],
    )]);
    rig.press();
    rig.wait_for("type on");
    rig.release();
    rig.wait_for("invoke hang \"\"");
    assert_eq!(rig.engine.run("m").unwrap(), Activation::Queued);
    assert!(rig.engine.stop("m"));
    assert_eq!(rig.press(), Activation::Queued);
    rig.fake.unhang.store(true, Ordering::Relaxed);
    let first = ["type on", "invoke hang \"\"", "type off"];
    rig.until("second run", || rig.log().len() == 4);
    // The user still holds the key.
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(rig.log(), [&first[..], &["type on"]].concat());
    assert_eq!(rig.engine.active()[0].phase, Phase::Press);
    rig.release();
    rig.idle();
    assert_eq!(rig.log(), [first, first].concat());
}

#[test]
fn a_double_click_is_not_cut_in_half() {
    let click = |count| Action::MouseClick {
        button: MouseButton::Left,
        count,
    };
    // In the press phase by a release.
    let rig = Rig::by_hand([makro(HOLD, vec![click(2), wait(10), text("never")], vec![])]);
    rig.press();
    rig.asleep_until(12);
    rig.release();
    for (until, step) in [(12, 12), (42, 30), (54, 12)] {
        rig.asleep_until(until);
        rig.advance(step);
    }
    rig.idle();
    let clicked = ["down MouseLeft", "up MouseLeft"];
    assert_eq!(rig.log(), clicked.repeat(2));

    // In the release phase by another press.
    let rig = Rig::by_hand([makro(HOLD, vec![text("on")], vec![click(2)])]);
    rig.press();
    rig.wait_for("type on");
    rig.release();
    rig.asleep_until(12);
    rig.press();
    for (until, step) in [(12, 12), (42, 30), (54, 12)] {
        rig.asleep_until(until);
        rig.advance(step);
    }
    rig.until("second press", || rig.log().len() == 6);
    rig.engine.cancel_all();

    // A long series does end.
    let rig = Rig::by_hand([makro(HOLD, vec![click(1000)], vec![])]);
    rig.press();
    rig.asleep_until(12);
    rig.release();
    rig.advance(12);
    rig.idle();
    assert_eq!(rig.log(), clicked);
}

// Stopping, cancelling and cleaning up.

#[test]
fn stop_interrupts_a_wait_and_runs_the_release_actions() {
    for mode in [HOLD, HOLD_LOOP, TriggerMode::Toggle] {
        let rig = Rig::by_hand([makro(
            mode,
            vec![down(Key::W), wait(60_000), text("never")],
            vec![text("end")],
        )]);
        rig.press();
        rig.asleep_until(60_000);
        assert!(rig.engine.stop("m"));
        rig.assert_nothing_held();
        rig.idle();
        assert_eq!(rig.log(), ["down W", "up W", "type end"]);
        assert_eq!(rig.outcomes(), [Outcome::Stopped]);
        assert!(!rig.engine.stop("m"));
        // The physical release that comes later means nothing.
        rig.release();
        rig.idle();
        assert_eq!(rig.log().len(), 3);
    }
}

#[test]
fn cancel_skips_the_release_actions() {
    let rig = Rig::by_hand([makro(
        HOLD,
        vec![down(Key::W), wait(60_000)],
        vec![text("never")],
    )]);
    rig.press();
    rig.asleep_until(60_000);
    assert!(rig.engine.cancel("m"));
    rig.assert_nothing_held();
    let finished = rig
        .events
        .recv_timeout(PATIENCE)
        .into_iter()
        .chain(rig.events.iter());
    let outcome = finished
        .filter_map(|event| match event {
            MacroEvent::Finished { outcome, .. } => Some(outcome),
            _ => None,
        })
        .next();
    assert_eq!(outcome, Some(Outcome::Cancelled));
    assert_eq!(rig.log(), ["down W", "up W"]);
}

#[test]
fn stop_all_stops_every_macro() {
    let macros = ["a", "b", "c"].map(|id| Macro {
        id: id.into(),
        ..makro(
            TriggerMode::Toggle,
            vec![forever(vec![wait(10)])],
            vec![text(id)],
        )
    });
    let rig = Rig::by_hand(macros);
    for id in ["a", "b", "c"] {
        rig.engine.activate(id).unwrap();
    }
    assert_eq!(rig.engine.active().len(), 3);
    rig.engine.stop_all();
    rig.idle();
    assert!(rig.engine.active().is_empty());
    // A macro that had not begun yet has nothing to undo, so it may say nothing.
    let mut log = rig.log();
    log.sort();
    log.dedup();
    assert_eq!(log.len(), rig.log().len());
}

#[test]
fn dropping_the_engine_releases_everything() {
    let rig = Rig::by_hand([makro(
        TriggerMode::Toggle,
        vec![
            down(Key::W),
            Action::MouseDown {
                button: MouseButton::Right,
            },
            wait(60_000),
        ],
        vec![text("end")],
    )]);
    rig.press();
    rig.asleep_until(60_000);
    let Rig { engine, fake, .. } = rig;
    drop(engine);
    let entries: Vec<_> = fake.log.lock().iter().map(|(_, e)| e.clone()).collect();
    assert_eq!(
        entries,
        [
            "down W",
            "down MouseRight",
            "up MouseRight",
            "up W",
            "type end"
        ]
    );
}

#[test]
fn a_macro_stuck_in_the_host_loses_its_keys_at_once() {
    let rig = Rig::new([makro(
        HOLD,
        vec![down(Key::W), invoke("hang", ""), down(Key::A)],
        vec![text("never")],
    )]);
    rig.press();
    rig.wait_for("invoke hang \"\"");
    rig.engine.cancel("m");
    assert_eq!(rig.log().last().unwrap(), "up W");
    // It can be used again while the old thread still hangs.
    assert_eq!(rig.press(), Activation::Started);
    rig.until("second run", || {
        rig.log().iter().filter(|e| *e == "down W").count() == 2
    });
    rig.engine.cancel("m");
    rig.fake.unhang.store(true, Ordering::Relaxed);
    rig.until("threads", || Arc::strong_count(&rig.engine.inner) == 1);
    rig.assert_nothing_held();
    assert!(!rig.log().contains(&"down A".to_owned()));
}

#[test]
fn a_panic_in_the_host_is_cleaned_up() {
    let rig = Rig::new([makro(
        TriggerMode::Toggle,
        vec![down(Key::W), invoke("crash", "")],
        vec![],
    )]);
    rig.press();
    rig.idle();
    rig.assert_nothing_held();
    let events: Vec<_> = rig.events.try_iter().collect();
    assert!(matches!(
        &events[events.len() - 2..],
        [
            MacroEvent::Error { path: None, .. },
            MacroEvent::Finished {
                outcome: Outcome::Cancelled,
                ..
            }
        ]
    ));
    assert_eq!(rig.press(), Activation::Started);
    rig.idle();
}

#[test]
fn a_sink_that_panics_at_releases_does_not_keep_the_macro_active() {
    let rig = Rig::by_hand([makro(
        TriggerMode::default(),
        vec![down(Key::W), down(Key::A), down(Key::S), wait(50)],
        vec![],
    )]);
    rig.press();
    rig.asleep_until(50);
    rig.fake.crashing.store(true, Ordering::Relaxed);
    rig.advance(50);
    rig.idle();
    // Every key had its chance, also those after the first panic.
    assert_eq!(rig.log()[3..], ["up S", "up A", "up W"]);
    assert_eq!(rig.outcomes(), [Outcome::Completed]);
    assert!(rig.engine.active().is_empty());
    // And gets another one when the sink works again.
    rig.fake.crashing.store(false, Ordering::Relaxed);
    rig.engine.stop_all();
    assert_eq!(rig.log().len(), 9);
    rig.assert_nothing_held();
    assert_eq!(rig.press(), Activation::Started);
    rig.asleep_until(100);
    // Nor does a panic reach whoever cancels.
    rig.fake.crashing.store(true, Ordering::Relaxed);
    assert!(rig.engine.cancel("m"));
}

#[test]
fn a_panic_at_an_explicit_release_is_cleaned_up() {
    let rig = Rig::new([makro(
        TriggerMode::default(),
        vec![down(Key::W), down(Key::A), up(Key::W), text("never")],
        vec![],
    )]);
    rig.fake.crashing.store(true, Ordering::Relaxed);
    rig.press();
    rig.idle();
    assert_eq!(rig.log(), ["down W", "down A", "up W", "up A", "up W"]);
    assert_eq!(rig.outcomes(), [Outcome::Cancelled]);
    assert_eq!(rig.press(), Activation::Started);
    rig.idle();
}

#[test]
fn a_release_that_fails_is_tried_again() {
    let rig = Rig::new([makro(
        TriggerMode::default(),
        vec![down(Key::W), up(Key::W), wait(20)],
        vec![],
    )]);
    rig.fake.flaky.lock().push("up W".into());
    rig.press();
    rig.idle();
    assert_eq!(
        rig.timed_log(),
        log(&[(0, "down W"), (0, "up W"), (20, "up W")])
    );
    rig.assert_nothing_held();
    assert_eq!(rig.errors(), ["up W is broken"]);

    // Also when it keeps failing for longer than the macro runs.
    rig.break_down("up W");
    rig.press();
    rig.idle();
    let tries = rig.log().len();
    rig.fake.broken.lock().clear();
    rig.engine.cancel_all();
    assert_eq!(rig.log().len(), tries + 1);
    rig.assert_nothing_held();
    // It is not repeated once it worked.
    rig.engine.cancel_all();
    assert_eq!(rig.log().len(), tries + 1);
}

#[test]
fn a_stuck_modifier_is_pressed_again_by_the_next_tap() {
    let tap = |key| Action::KeyTap {
        key,
        modifiers: Modifiers::SHIFT,
        hold_ms: Some(0),
    };
    let rig = Rig::new([makro(
        TriggerMode::default(),
        vec![tap(Key::A), tap(Key::B)],
        vec![],
    )]);
    rig.fake.flaky.lock().push("up ShiftLeft".into());
    rig.press();
    rig.idle();
    assert_eq!(
        rig.log(),
        [
            "down ShiftLeft",
            "down A",
            "up A",
            "up ShiftLeft",
            "down ShiftLeft",
            "down B",
            "up B",
            "up ShiftLeft",
        ]
    );
    rig.assert_nothing_held();
}

#[test]
fn a_stop_during_the_release_phase_makes_it_hurry() {
    let program = Action::RunProgram {
        program: "p".into(),
        args: vec![],
        wait: true,
    };
    let button = MouseButton::Left;
    let rig = Rig::by_hand([makro(
        HOLD,
        vec![text("on")],
        vec![
            down(Key::W),
            wait(3000),
            forever(vec![text("round"), wait(3000)]),
            Action::Repeat {
                count: RepeatCount::Times(1000),
                actions: vec![text("more")],
            },
            program,
            Action::MouseClick {
                button,
                count: 1000,
            },
            text("off"),
        ],
    )]);
    *rig.fake.program.lock() = (u32::MAX, 0);
    rig.press();
    rig.wait_for("type on");
    rig.release();
    rig.asleep_until(3000);
    rig.engine.stop_all();
    // The first click is a tap, which is not cut short.
    rig.asleep_until(12);
    rig.advance(12);
    rig.idle();
    assert_eq!(
        rig.log(),
        [
            "type on",
            "down W",
            "type round",
            "type more",
            "start p ",
            "down MouseLeft",
            "up MouseLeft",
            "type off",
            "up W",
        ]
    );
    rig.assert_nothing_held();
    assert_eq!(rig.outcomes(), [Outcome::Completed]);
}

#[test]
fn a_second_stop_ends_what_the_first_one_started() {
    let rig = Rig::by_hand([makro(
        HOLD,
        vec![text("on")],
        vec![wait(200), text("off"), wait(60_000)],
    )]);
    rig.press();
    rig.wait_for("type on");
    rig.engine.stop_all();
    // The release actions of a stopped macro keep their timing.
    rig.asleep_until(200);
    rig.advance(200);
    rig.asleep_until(60_200);
    rig.engine.stop_all();
    rig.idle();
    assert_eq!(rig.timed_log(), log(&[(0, "type on"), (200, "type off")]));
    // The next run is in no hurry.
    rig.press();
    rig.release();
    rig.asleep_until(400);
    rig.engine.cancel_all();
}

#[test]
fn a_key_two_macros_hold_goes_up_with_the_last() {
    let macros = ["a", "b"].map(|id| Macro {
        id: id.into(),
        ..makro(HOLD, vec![down(Key::ShiftLeft), text(id)], vec![])
    });
    let rig = Rig::new(macros);
    for id in ["a", "b"] {
        rig.engine.activate(id).unwrap();
        rig.wait_for(&format!("type {id}"));
    }
    rig.engine.deactivate("a");
    rig.until("end of a", || !rig.engine.is_active("a"));
    assert!(!rig.log().contains(&"up ShiftLeft".to_owned()));
    rig.engine.deactivate("b");
    rig.idle();
    rig.assert_nothing_held();
}

#[test]
fn random_presses_never_leave_a_key_down() {
    let actions = || {
        vec![
            down(Key::W),
            Action::KeyTap {
                key: Key::A,
                modifiers: Modifiers::SHIFT,
                hold_ms: Some(1),
            },
            wait(1),
            down(Key::S),
            wait(1),
            up(Key::W),
        ]
    };
    let modes = [
        HOLD,
        HOLD_LOOP,
        TriggerMode::Toggle,
        once(WhileRunning::Restart),
        once(WhileRunning::Stop),
    ];
    let ids = ["0", "1", "2", "3", "4"];
    let rig = Rig::new(modes.iter().zip(ids).map(|(mode, id)| Macro {
        id: id.into(),
        ..makro(*mode, actions(), actions())
    }));
    std::thread::scope(|scope| {
        for seed in 0..4 {
            let engine = &rig.engine;
            scope.spawn(move || {
                let mut random = fastrand::Rng::with_seed(seed);
                for _ in 0..500 {
                    let id = ids[random.usize(..ids.len())];
                    match random.u32(..20) {
                        0 => drop(engine.stop(id)),
                        1 => drop(engine.cancel(id)),
                        2 => engine.stop_all(),
                        3..=11 => drop(engine.activate(id)),
                        _ => engine.deactivate(id),
                    }
                    if random.bool() {
                        std::thread::yield_now();
                    }
                }
            });
        }
    });
    rig.engine.stop_all();
    rig.idle();
    rig.until("threads", || Arc::strong_count(&rig.engine.inner) == 1);
    rig.assert_nothing_held();
}

// Errors, events and managing macros.

#[test]
fn a_failing_action_is_reported_once_and_skipped() {
    let bad = Action::Repeat {
        count: RepeatCount::Times(3),
        actions: vec![invoke("missing", ""), text("next")],
    };
    let rig = Rig::new([makro(TriggerMode::default(), vec![text("a"), bad], vec![])]);
    rig.break_down("type a");
    rig.press();
    rig.idle();
    assert_eq!(rig.log().iter().filter(|e| *e == "type next").count(), 3);
    let errors: Vec<_> = rig
        .events
        .try_iter()
        .filter_map(|event| match event {
            MacroEvent::Error { path, error, .. } => Some((path.unwrap(), error.to_string())),
            _ => None,
        })
        .collect();
    let mut nested = ActionPath::top(Phase::Press, 1);
    nested.segments.push(PathSegment::Index(0));
    assert_eq!(
        errors,
        [
            (ActionPath::top(Phase::Press, 0), "type a is broken".into()),
            (nested, "there is no command missing".into()),
        ]
    );
}

#[test]
fn a_press_that_fails_is_released_anyway() {
    let rig = Rig::new([makro(
        TriggerMode::default(),
        vec![
            down(Key::A),
            Action::KeyTap {
                key: Key::B,
                modifiers: Modifiers::CTRL,
                hold_ms: None,
            },
        ],
        vec![],
    )]);
    rig.break_down("down A");
    rig.break_down("down B");
    rig.press();
    rig.idle();
    assert_eq!(
        rig.log(),
        [
            "down A",
            "down ControlLeft",
            "down B",
            "up B",
            "up ControlLeft",
            "up A"
        ]
    );
    assert_eq!(rig.errors(), ["down A is broken", "down B is broken"]);
}

#[test]
fn events_tell_the_story_of_a_run() {
    let rig = Rig::new([makro(
        TriggerMode::Toggle,
        vec![Action::Stop],
        vec![Action::IfFocused {
            apps: vec![],
            then: vec![],
            otherwise: vec![text("x")],
        }],
    )]);
    rig.press();
    rig.idle();
    let id = || MacroId::new("m");
    let step = |path| MacroEvent::Step {
        id: id(),
        run: 1,
        path,
    };
    let branch = ActionPath::top(Phase::Release, 0);
    let mut inner = branch.clone();
    inner
        .segments
        .extend([PathSegment::Otherwise, PathSegment::Index(0)]);
    let events: Vec<_> = rig.events.try_iter().collect();
    assert_eq!(
        events,
        [
            MacroEvent::Started { id: id(), run: 1 },
            step(ActionPath::top(Phase::Press, 0)),
            step(branch),
            step(inner),
            MacroEvent::Finished {
                id: id(),
                run: 1,
                outcome: Outcome::Completed
            },
        ]
    );
    assert!(events.iter().all(|event| *event.id() == id()));
}

#[test]
fn a_fast_loop_does_not_flood_the_subscribers() {
    let rig = Rig::new([makro(
        TriggerMode::default(),
        vec![Action::Repeat {
            count: RepeatCount::Times(10_000),
            actions: vec![wait(1)],
        }],
        vec![],
    )]);
    rig.press();
    rig.idle();
    let events: Vec<_> = rig.events.try_iter().collect();
    assert!((500..2000).contains(&events.len()), "{}", events.len());
    assert!(matches!(events.last(), Some(MacroEvent::Finished { .. })));
}

#[test]
fn unknown_and_disabled_macros_do_not_start() {
    let mut disabled = makro(TriggerMode::default(), vec![text("x")], vec![]);
    disabled.enabled = false;
    let rig = Rig::new([disabled]);
    assert!(matches!(
        rig.engine.activate("x"),
        Err(EngineError::Unknown(_))
    ));
    assert!(matches!(
        rig.engine.activate("m"),
        Err(EngineError::Disabled(_))
    ));
    rig.engine.deactivate("x");
    assert_eq!(rig.engine.run("m").unwrap(), Activation::Started);
    rig.idle();
    assert_eq!(rig.log(), ["type x"]);
}

#[test]
fn running_by_hand_needs_no_release_and_no_app() {
    for mode in [HOLD, HOLD_LOOP] {
        let rig = Rig::new([in_game(makro(
            mode,
            vec![down(Key::A), wait(10)],
            vec![text("end")],
        ))]);
        rig.engine.run("m").unwrap();
        rig.idle();
        assert_eq!(
            rig.timed_log(),
            log(&[(0, "down A"), (10, "up A"), (10, "type end")])
        );
    }
    let rig = Rig::by_hand([makro(
        TriggerMode::Toggle,
        vec![wait(10)],
        vec![text("end")],
    )]);
    rig.engine.run("m").unwrap();
    rig.asleep_until(10);
    assert_eq!(rig.engine.run("m").unwrap(), Activation::Stopping);
    rig.idle();
    assert_eq!(rig.log(), ["type end"]);
}

#[test]
fn changing_or_removing_a_running_macro_stops_it() {
    let original = makro(HOLD, vec![down(Key::A)], vec![text("old")]);
    let changed = makro(HOLD, vec![down(Key::B)], vec![text("new")]);
    let start = || {
        let rig = Rig::new([original.clone()]);
        rig.press();
        rig.wait_for("down A");
        rig
    };
    let old = ["down A", "up A", "type old"];

    let rig = start();
    rig.engine.insert(original.clone());
    rig.engine.set_macros([original.clone()]);
    assert!(rig.engine.is_active("m"));
    rig.engine.insert(changed.clone());
    rig.idle();
    assert_eq!(rig.log(), old);
    rig.press();
    rig.wait_for("down B");

    let rig = start();
    rig.engine.set_macros([]);
    rig.idle();
    assert_eq!(rig.log(), old);

    let rig = start();
    assert!(rig.engine.remove("m"));
    rig.idle();
    assert_eq!(rig.log(), old);
    assert!(!rig.engine.remove("m"));
    assert!(rig.engine.macros().is_empty());
}

#[test]
fn macros_can_control_each_other_and_themselves() {
    let other = Macro {
        id: "other".into(),
        ..makro(HOLD, vec![text("other on")], vec![text("other off")])
    };
    let rig = Rig::new([
        makro(
            TriggerMode::Toggle,
            vec![
                invoke("macro.activate", "other"),
                wait(5),
                invoke("macro.stop", "m"),
                text("never"),
            ],
            vec![text("off")],
        ),
        other,
    ]);
    rig.press();
    rig.wait_for("type off");
    rig.wait_for("type other on");
    rig.engine.deactivate("other");
    rig.idle();
    assert!(!rig.log().contains(&"type never".to_owned()));
}

#[test]
fn a_macro_can_drop_the_engine() {
    struct Owner(Mutex<Option<Arc<MacroEngine>>>, Arc<Fake>);
    impl MacroHost for Owner {
        fn invoke(&self, _: &Invocation) -> Result<(), CommandError> {
            drop(self.0.lock().take());
            Ok(())
        }
        fn focused_app(&self) -> Result<Option<FocusedApp>, ActionError> {
            Ok(None)
        }
        fn mic_mute(&self, state: MicMute) -> Result<(), ActionError> {
            MacroHost::mic_mute(&*self.1, state)
        }
        fn mic_rules(&self, rules: &MicRules) -> Result<(), ActionError> {
            self.1.mic_rules(rules)
        }
        fn set_clipboard(&self, text: &str) -> Result<(), ActionError> {
            self.1.set_clipboard(text)
        }
        fn open_url(&self, url: &str) -> Result<(), ActionError> {
            self.1.open_url(url)
        }
    }
    let fake = Arc::new(Fake::default());
    let owner = Arc::new(Owner(Mutex::default(), fake.clone()));
    let engine = Arc::new(MacroEngine::new(fake.clone(), owner.clone()));
    engine.insert(makro(
        HOLD,
        vec![down(Key::A), invoke("drop", ""), down(Key::B)],
        vec![],
    ));
    let events = engine.subscribe();
    let start = Instant::now();
    let mut guard = owner.0.lock();
    engine.activate("m").unwrap();
    *guard = Some(engine);
    drop(guard);
    // The channel closes when the last worker is gone.
    while events.recv_timeout(PATIENCE).is_ok() {}
    assert!(start.elapsed() < DROP_TIMEOUT);
    let entries: Vec<_> = fake.log.lock().iter().map(|(_, e)| e.clone()).collect();
    assert_eq!(entries, ["down A", "up A"]);
}

#[test]
fn the_real_push_to_talk_macro_runs_like_in_pushie() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pushie/macro_f74cda87.yaml");
    let imported = crate::pushie::import_file(path).unwrap().makro;
    let id = imported.id.clone();
    let rig = Rig::new([imported]);
    rig.engine.activate(id.as_str()).unwrap();
    rig.wait_for("mute Off");
    rig.engine.deactivate(id.as_str());
    rig.idle();
    assert_eq!(
        rig.timed_log(),
        log(&[
            (0, "rules [\"discord\", \"obs\", \"!all\"] 1"),
            (0, "mute Off"),
            (200, "mute On"),
            (200, "rules [\"all\"] 1"),
        ])
    );
}
