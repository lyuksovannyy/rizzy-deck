//! The whole reader, with a keyboard, a clock, a lock screen and layouts that the test plays.

use super::*;
use crate::core::Phase;
use deck_core::keys::{Key, MouseButton};
use deck_core::shortcut::Shortcut;
use deck_input::{
    FakeLayouts, FocusedWindow, InputError, InputSimulator, Recorder, SimulatedEvent, Simulator,
    WindowKey,
};
use deck_layout::Layout;
use deck_layout::testing::{input_method, nl, ru, us};
use std::time::Duration;

/// Something that happens to a desk.
type Happens<'a> = &'a dyn Fn(&Desk);

struct Desk {
    keyboard: FakeSource,
    layouts: FakeLayouts,
    own: OwnInput,
    typing: Typing,
    recorder: Recorder,
    /// The shortcuts of the deck.
    shortcuts: Arc<Mutex<Vec<Shortcut>>>,
}

fn focused(id: &str) -> FocusedWindow {
    FocusedWindow {
        app_id: "org.example.editor".into(),
        id: Some(id.into()),
        ..FocusedWindow::default()
    }
}

fn window(id: &str) -> Window {
    let mut window = Window::new(&focused(id), "Editor").unwrap();
    window.listed = false;
    window
}

fn at(window: Window) -> Situation {
    Situation {
        window: Some(window),
        skip_fullscreen: true,
        recording: false,
        unwatched: false,
    }
}

fn millis(count: u64) -> Duration {
    Duration::from_millis(count)
}

fn shortcut(text: &str) -> Shortcut {
    text.parse().unwrap()
}

/// The keys of a text on a US keyboard.
fn keys_of(text: &str) -> Vec<(Key, bool)> {
    let us = us();
    let table = us.table().unwrap();
    let key = |c: char| {
        let mut all = table.iter();
        let found = all.find(|(_, level, out)| out.as_char() == Some(c) && !level.alt_gr());
        found.map(|(key, level, _)| (key, level.shift())).unwrap()
    };
    text.chars().map(key).collect()
}

/// The keys that take the next layout.
pub(crate) const NEXT_LAYOUT: [Key; 2] = match cfg!(target_os = "macos") {
    true => [Key::ControlLeft, Key::Space],
    false => [Key::MetaLeft, Key::Space],
};

/// What a fix with so many Backspaces and these keys sends.
fn events(erase: usize, text: &str) -> Vec<SimulatedEvent> {
    let tap = |key| {
        [
            SimulatedEvent::Key(key, true),
            SimulatedEvent::Key(key, false),
        ]
    };
    let mut events: Vec<_> = (0..erase).flat_map(|_| tap(Key::Backspace)).collect();
    for (key, shift) in keys_of(text) {
        let shifted = |down| shift.then_some(SimulatedEvent::Key(Key::ShiftLeft, down));
        events.extend(shifted(true));
        events.extend(tap(key));
        events.extend(shifted(false));
    }
    events
}

impl Desk {
    /// It is on, and reads the window "a".
    fn new() -> Self {
        Self::with(vec![us(), ru()])
    }

    fn with(layouts: Vec<Layout>) -> Self {
        let desk = Self::closed(layouts);
        desk.typing.set_enabled(true);
        desk.focus("a");
        assert_eq!(desk.typing.status(), Status::Reading);
        assert!(desk.keyboard.is_read());
        desk
    }

    fn closed(layouts: Vec<Layout>) -> Self {
        #[cfg(windows)]
        crate::vault::make_room_for_tests();
        let keyboard = FakeSource::new();
        let layouts = FakeLayouts::new(layouts);
        let own = OwnInput::default();
        let backend: Arc<dyn LayoutBackend> = Arc::new(layouts.clone());
        let shortcuts = Arc::new(Mutex::new(Vec::new()));
        let all = shortcuts.clone();
        let all: Shortcuts = Arc::new(move || all.lock().clone());
        Self {
            typing: Typing::with_fake(keyboard.clone(), Some(backend), own.clone(), all),
            shortcuts,
            keyboard,
            layouts,
            own,
            recorder: Recorder::new(),
        }
    }

    fn focus(&self, id: &str) {
        self.typing.set_situation(at(window(id)));
        self.typing.settle();
    }

    fn pass(&self, count: u64) {
        // What was pressed before has its own time.
        self.typing.settle();
        self.keyboard.advance(millis(count));
        self.typing.settle();
    }

    fn tap(&self, keys: &[Key]) {
        keys.iter().for_each(|key| self.keyboard.press(*key));
        keys.iter()
            .rev()
            .for_each(|key| self.keyboard.release(*key));
        self.pass(100);
    }

    fn type_text(&self, text: &str) {
        for (key, shift) in keys_of(text) {
            if shift {
                self.tap(&[Key::ShiftLeft, key]);
            } else {
                self.tap(&[key]);
            }
        }
    }

    fn select_layout(&self, index: usize) {
        self.layouts.select(index);
        self.typing.settle();
    }

    fn request(id: &str) -> Request {
        Request::new(window(id).key, Origin::OtherApp)
    }

    fn begin(&self) -> Result<Fix, NoFix> {
        self.typing.begin(Self::request("a"))
    }

    /// Presses Pause and asks for a fix with it.
    fn begin_with_pause(&self) -> Result<Fix, NoFix> {
        self.tap(&[Key::Pause]);
        let mut request = Self::request("a");
        request.triggers = vec![shortcut("Pause")];
        self.typing.begin(request)
    }

    fn run(&self, fix: Fix) -> Outcome {
        self.run_while(fix, &mut || true)
    }

    fn run_while(&self, fix: Fix, same_window: &mut dyn FnMut() -> bool) -> Outcome {
        let mut input = Simulator::new(self.recorder.clone(), Duration::ZERO);
        let outcome = fix.run(&mut input, same_window);
        assert!(input.held_keys().is_empty());
        self.typing.settle();
        outcome
    }

    fn fix(&self) -> Outcome {
        self.run(self.begin_with_pause().unwrap())
    }

    fn sent(&self) -> Vec<SimulatedEvent> {
        self.recorder.take()
    }

    fn is_blank(&self) -> bool {
        self.typing.shared().core.lock().is_blank()
    }

    fn has_nothing(&self) -> bool {
        matches!(self.begin(), Err(NoFix::Nothing)) && self.is_blank()
    }
}

fn is_fixed(outcome: &Outcome, id: &str) -> bool {
    matches!(outcome, Outcome::Fixed { layout } if layout.as_str() == id)
}

// What is fixed.

#[test]
fn two_words_are_typed_again_in_the_other_layout() {
    let desk = Desk::new();
    desk.type_text("ghbdtn vbh");
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(10, "ghbdtn vbh"));
    assert_eq!(desk.layouts.switches(), [1]);
}

#[test]
fn shift_goes_with_its_key() {
    let desk = Desk::new();
    desk.type_text("Ghbdtn");
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "Ghbdtn"));
}

#[test]
fn caps_lock_is_taken_into_account() {
    let desk = Desk::new();
    desk.tap(&[Key::CapsLock]);
    desk.type_text("ghbdtn");
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"), "it is still on");

    let desk = Desk::new();
    desk.tap(&[Key::CapsLock]);
    desk.type_text("ghbdtn");
    desk.tap(&[Key::CapsLock]);
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "GHBDTN"));
}

#[test]
fn backspace_takes_a_letter_back() {
    let desk = Desk::new();
    desk.type_text("ghbx");
    desk.tap(&[Key::Backspace]);
    desk.type_text("dtn");
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"));

    desk.focus("b");
    desk.focus("a");
    desk.type_text("ab");
    (0..5).for_each(|_| desk.tap(&[Key::Backspace]));
    assert!(desk.has_nothing());
}

#[test]
fn only_the_last_word_and_back_again() {
    let desk = Desk::new();
    desk.type_text("ghbdtn world");
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(5, "world"));
    assert!(is_fixed(&desk.fix(), "us"));
    assert_eq!(desk.sent(), events(5, "world"));
    assert!(is_fixed(&desk.fix(), "ru"), "and around again");
    assert_eq!(desk.layouts.switches(), [1, 0, 1]);
}

#[test]
fn a_switch_by_hand_is_taken_over() {
    let desk = Desk::new();
    desk.type_text("ghbdtn ");
    desk.tap(&NEXT_LAYOUT);
    desk.select_layout(1);
    desk.pass(100);
    desk.type_text("vbh");
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(10, "ghbdtn vbh"));
    assert!(desk.layouts.switches().is_empty());

    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.tap(&NEXT_LAYOUT);
    desk.select_layout(1);
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"));
    assert!(desk.layouts.switches().is_empty());
}

#[test]
fn each_press_tries_the_next_layout() {
    let desk = Desk::with(vec![ru(), us(), nl()]);
    let mut seen = Vec::new();
    desk.type_text("hf,jnf");
    for _ in 0..5 {
        let Outcome::Fixed { layout } = desk.fix() else {
            panic!("not fixed")
        };
        seen.push(layout.as_str().to_owned());
        desk.sent();
    }
    // It was typed in the Russian layout, and comes back to it.
    let first = seen.iter().position(|id| id == "ru").unwrap();
    assert!(first > 0);
    assert_eq!(seen[first + 1], seen[0]);
}

// What forgets.

#[test]
fn time_alone_wipes_every_byte() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    assert!(!desk.is_blank());
    desk.pass(10_000);
    assert!(desk.is_blank());

    desk.type_text("g");
    let begin = desk.typing.shared().clock.now();
    while desk.typing.shared().clock.now() < begin + 58_000 {
        desk.pass(1_000);
        desk.tap(&[Key::H]);
        desk.tap(&[Key::Backspace]);
    }
    assert!(!desk.is_blank());
    desk.pass(2_000);
    assert!(desk.is_blank(), "the first letter is a minute old");
}

#[test]
fn whatever_may_change_the_text_clears() {
    let clears: [(&str, Happens<'_>); 9] = [
        ("click", &|desk| desk.keyboard.click(MouseButton::Left)),
        ("enter", &|desk| desk.tap(&[Key::Enter])),
        ("arrow", &|desk| desk.tap(&[Key::Left])),
        ("tab", &|desk| desk.tap(&[Key::Tab])),
        ("alt", &|desk| desk.tap(&[Key::AltLeft])),
        ("foreign", &|desk| desk.keyboard.tap_foreign(Key::B)),
        ("lost", &|desk| desk.keyboard.lose()),
        ("held", &|desk| {
            desk.keyboard.press(Key::B);
            desk.pass(300);
            desk.keyboard.release(Key::B);
        }),
        ("held backspace", &|desk| {
            desk.keyboard.press(Key::Backspace);
            desk.keyboard.repeat(Key::Backspace);
            desk.keyboard.release(Key::Backspace);
        }),
    ];
    for (name, clear) in clears {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        assert!(!desk.is_blank());
        clear(&desk);
        desk.typing.settle();
        assert!(desk.is_blank(), "{name}");
        assert!(desk.has_nothing(), "{name}");
        // And it goes on after that.
        desk.type_text("ghbdtn");
        assert!(is_fixed(&desk.fix(), "ru"), "{name}");
    }
}

#[test]
fn a_dead_key_clears() {
    let desk = Desk::with(vec![nl(), ru()]);
    desk.type_text("ghbdtn");
    desk.tap(&[Key::Quote]);
    assert!(desk.has_nothing());
}

#[test]
fn only_one_shortcut_a_moment_ago() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.tap(&[Key::F9]);
    desk.tap(&[Key::Pause]);
    assert!(desk.has_nothing());

    desk.type_text("ghbdtn");
    desk.tap(&[Key::Pause]);
    desk.pass(2_000);
    assert!(desk.has_nothing());

    for edit in [Key::V, Key::A, Key::Z] {
        desk.type_text("ghbdtn");
        desk.tap(&[Key::ControlLeft, edit]);
        assert!(matches!(desk.begin(), Err(NoFix::Nothing)));
        assert!(desk.is_blank());
    }
    // The command came before its key.
    desk.type_text("ghbdtn");
    assert!(is_fixed(&desk.run(desk.begin().unwrap()), "ru"));
}

#[test]
fn another_window_begins_anew_and_another_title_does_not() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.typing.set_situation(at(window("b")));
    assert!(desk.is_blank(), "in the call itself");
    desk.typing.settle();
    desk.type_text("vbh");
    let mut request = Desk::request("b");
    request.triggers = vec![shortcut("Pause")];
    assert!(matches!(desk.begin(), Err(NoFix::Nothing)), "another one");
    desk.typing.set_situation(at(window("b")));
    assert!(is_fixed(
        &desk.run(desk.typing.begin(request).unwrap()),
        "ru"
    ));
    assert_eq!(desk.sent(), events(3, "vbh"));
}

#[test]
fn a_modifier_that_is_held_over_a_pause_counts() {
    let desk = Desk::new();
    desk.keyboard.press(Key::ShiftLeft);
    desk.focus("b");
    desk.focus("a");
    desk.keyboard.tap(Key::G);
    desk.keyboard.release(Key::ShiftLeft);
    desk.type_text("hbdtn");
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "Ghbdtn"));
}

// When nothing is read.

#[test]
fn it_is_off_at_first() {
    let desk = Desk::closed(vec![us(), ru()]);
    assert_eq!(desk.typing.status(), Status::Off);
    assert!(matches!(desk.begin(), Err(NoFix::Off)));
    desk.focus("a");
    assert_eq!(desk.keyboard.starts(), 0);
    assert!(desk.typing.shared().core.lock().worker.is_none());
}

#[test]
fn nothing_known_is_paused() {
    let desk = Desk::closed(vec![us(), ru()]);
    desk.typing.set_enabled(true);
    desk.typing.settle();
    assert_eq!(desk.typing.status(), Status::Paused(Pause::Recording));
    assert!(!desk.keyboard.is_read());
    assert_eq!(desk.keyboard.starts(), 1);
}

#[test]
fn a_closed_gate_pauses_the_system() {
    let change = |change: fn(&mut Situation)| {
        let mut situation = at(window("a"));
        change(&mut situation);
        situation
    };
    let own = |it: &mut Situation| it.window.as_mut().unwrap().own = true;
    let listed = |it: &mut Situation| it.window.as_mut().unwrap().listed = true;
    let game = |it: &mut Situation| it.window.as_mut().unwrap().fullscreen = Some(true);
    for (situation, reason) in [
        (change(own), Pause::OwnWindow),
        (change(listed), Pause::Listed("Editor".into())),
        (change(game), Pause::Fullscreen("Editor".into())),
        (change(|it| it.window = None), Pause::UnknownApp),
        (change(|it| it.recording = true), Pause::Recording),
        // The watcher has ended.
        (Situation::default(), Pause::Recording),
    ] {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let pauses = desk.keyboard.pauses();
        desk.typing.set_situation(situation);
        assert!(desk.is_blank() || reason == Pause::OwnWindow, "at once");
        desk.typing.settle();
        assert_eq!(desk.typing.status(), Status::Paused(reason.clone()));
        assert!(desk.keyboard.pauses() > pauses && !desk.keyboard.is_read());
        desk.type_text("ghbdtn");
        assert!(matches!(desk.begin(), Err(NoFix::Nothing)));
        desk.focus("a");
        assert!(desk.keyboard.is_read());
        assert!(desk.has_nothing(), "{reason:?}");
    }
    let mut unknown = at(window("a"));
    unknown.window.as_mut().unwrap().fullscreen = None;
    let desk = Desk::new();
    desk.typing.set_situation(unknown);
    assert_eq!(desk.typing.status(), Status::Reading);
}

#[test]
fn the_lock_screen_closes_it_and_opens_it_late() {
    let desk = Desk::new();
    for locked in [Some(true), None] {
        desk.type_text("ghbdtn");
        desk.keyboard.lock(locked);
        assert!(desk.is_blank(), "in the call itself");
        desk.typing.settle();
        assert_eq!(desk.typing.status(), Status::Paused(Pause::Locked));
        assert!(!desk.keyboard.is_read());
        desk.keyboard.lock(Some(false));
        desk.pass(400);
        assert!(!desk.keyboard.is_read(), "the desktop may still be behind");
        desk.pass(100);
        assert!(desk.keyboard.is_read());
    }
}

#[test]
fn password_fields_are_not_read_until_they_were_checked() {
    let desk = Desk::closed(vec![us(), ru()]);
    desk.keyboard.set_field(Some(true));
    desk.typing.set_enabled(true);
    desk.focus("a");
    assert_eq!(desk.typing.status(), Status::Paused(Pause::Protected));
    assert!(!desk.keyboard.is_read());
    // It is asked again after a while.
    desk.keyboard.set_field(Some(false));
    desk.pass(1_000);
    assert!(desk.keyboard.is_read());
    desk.type_text("ghbdtn");
    // The app does not answer.
    desk.keyboard.set_field(None);
    desk.tap(&[Key::Tab]);
    assert_eq!(desk.typing.status(), Status::Paused(Pause::Protected));
    assert!(desk.is_blank() && !desk.keyboard.is_read());
}

#[test]
fn layouts_decide_whether_there_is_anything_to_read() {
    let desk = Desk::with(vec![us(), ru(), input_method()]);
    desk.select_layout(2);
    assert_eq!(desk.typing.status(), Status::Paused(Pause::InputMethod));
    assert!(!desk.keyboard.is_read());
    desk.select_layout(0);
    assert!(desk.keyboard.is_read());

    desk.type_text("ghbdtn");
    desk.layouts.set_up(vec![us()]);
    desk.typing.settle();
    assert_eq!(desk.typing.status(), Status::Paused(Pause::OneLayout));
    assert!(desk.is_blank() && !desk.keyboard.is_read());
}

#[test]
fn it_gives_up_when_the_system_keeps_stopping_it() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.keyboard.give_up(true);
    desk.typing.settle();
    assert_eq!(desk.typing.status(), Status::Paused(Pause::Stopped));
    assert!(desk.is_blank() && !desk.keyboard.is_read());
    desk.typing.check_again();
    desk.typing.settle();
    assert_eq!(desk.typing.status(), Status::Reading);
}

#[test]
fn a_missing_step_keeps_the_keyboard_closed() {
    let group = || "input".to_owned();
    type Set = Box<dyn Fn(&Desk, Option<Setup>)>;
    // What the user cannot change comes first, and alone: nobody should open their keyboard to every
    // program for nothing.
    for hides in [
        &(|desk: &Desk| desk.keyboard.tell_lock(false)) as Happens<'_>,
        &|desk| desk.layouts.refuse_list(true),
        &|desk| {
            desk.typing.set_situation(Situation {
                unwatched: true,
                ..Situation::default()
            });
        },
    ] {
        let desk = Desk::closed(vec![us(), ru()]);
        desk.keyboard
            .refuse(Some(Setup::NotInGroup { group: group() }));
        desk.keyboard
            .refuse_to_press(Some(Setup::CannotPress("no uinput".into())));
        hides(&desk);
        desk.typing.set_enabled(true);
        desk.typing.settle();
        let Status::NeedsSetup(missing) = desk.typing.status() else {
            panic!("{:?}", desk.typing.status());
        };
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].command(), None);
    }
    let steps: Vec<(Setup, Set)> = vec![
        (
            Setup::NotInGroup { group: group() },
            Box::new(|desk, it| desk.keyboard.refuse(it)),
        ),
        (
            Setup::Forbidden,
            Box::new(|desk, it| desk.keyboard.refuse(it)),
        ),
        (
            Setup::CannotPress("no uinput".into()),
            Box::new(|desk, it| desk.keyboard.refuse_to_press(it)),
        ),
        (
            Setup::LockUnknown,
            Box::new(|desk, it| desk.keyboard.tell_lock(it.is_none())),
        ),
        (
            Setup::LayoutUnknown,
            Box::new(|desk, it| desk.layouts.refuse_list(it.is_some())),
        ),
        (
            Setup::AppUnknown,
            Box::new(|desk, it| {
                let mut situation = at(window("a"));
                situation.unwatched = it.is_some();
                desk.typing.set_situation(situation);
            }),
        ),
    ];
    for (setup, set) in steps {
        let desk = Desk::closed(vec![us(), ru()]);
        set(&desk, Some(setup.clone()));
        desk.typing.set_enabled(true);
        desk.typing.settle();
        let expected = Status::NeedsSetup(vec![setup.clone()]);
        assert_eq!(desk.typing.status(), expected);
        assert!(matches!(desk.begin(), Err(NoFix::NeedsSetup)));
        desk.pass(10_000);
        assert_eq!(desk.keyboard.starts(), 0, "{setup:?}");
        // It is noticed by itself.
        set(&desk, None);
        desk.pass(2_000);
        assert_eq!(desk.keyboard.starts(), 1, "{setup:?}");
    }
    let none: Shortcuts = Arc::new(Vec::new);
    let no_layouts = Typing::with_fake(FakeSource::new(), None, OwnInput::default(), none);
    no_layouts.set_enabled(true);
    no_layouts.settle();
    let missing = Status::NeedsSetup(vec![Setup::LayoutUnknown]);
    assert_eq!(no_layouts.status(), missing);
}

#[test]
#[cfg(target_os = "linux")]
fn a_desktop_that_hides_the_active_layout_is_not_read() {
    let desk = Desk::closed(vec![us(), ru()]);
    desk.layouts.hide_active(true);
    desk.typing.set_enabled(true);
    desk.typing.settle();
    let missing = Status::NeedsSetup(vec![Setup::LayoutUnknown]);
    assert_eq!(desk.typing.status(), missing);
    assert_eq!(desk.keyboard.starts(), 0);
}

#[test]
fn a_permission_that_is_taken_away_ends_it() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.keyboard.refuse(Some(Setup::InputMonitoring));
    desk.pass(5_000);
    let missing = Status::NeedsSetup(vec![Setup::InputMonitoring]);
    assert_eq!(desk.typing.status(), missing);
    assert!(desk.is_blank());
    assert_eq!(desk.keyboard.stops(), 1);
}

#[test]
fn switching_off_is_immediate() {
    let desk = Desk::new();
    desk.type_text("ghb");
    desk.typing.set_enabled(false);
    assert_eq!(desk.typing.status(), Status::Off);
    assert!(desk.is_blank());
    // The thread closes everything by itself.
    drop(desk.typing.shared().running.lock());
    assert_eq!(desk.keyboard.stops(), 1);
    assert!(!desk.keyboard.is_read());

    // Several times at once, the last word counts.
    for _ in 0..3 {
        desk.typing.set_enabled(true);
        desk.typing.set_enabled(false);
    }
    desk.typing.set_enabled(true);
    desk.focus("a");
    assert!(desk.keyboard.is_read());
    desk.type_text("ghbdtn");
    assert!(is_fixed(&desk.fix(), "ru"));
}

#[test]
fn the_last_handle_ends_the_thread() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let shared = desk.typing.shared().clone();
    let Desk {
        typing, keyboard, ..
    } = desk;
    drop(typing);
    drop(shared.running.lock());
    assert!(matches!(shared.core.lock().phase, Phase::Off));
    assert_eq!(keyboard.stops(), 1);
}

#[test]
fn no_real_keyboard_in_a_test() {
    let layouts = Arc::new(FakeLayouts::new(vec![us(), ru()]));
    let typing = Typing::new(Some(layouts), OwnInput::default(), Arc::new(Vec::new));
    typing.set_enabled(true);
    let start = std::time::Instant::now();
    while typing.status() == Status::Paused(Pause::Starting) {
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(millis(5));
    }
    assert!(matches!(typing.status(), Status::NeedsSetup(_)));
}

#[test]
fn it_sleeps_while_there_is_nothing_to_do() {
    let keyboard = FakeSource::new();
    let layouts = Arc::new(FakeLayouts::new(vec![us(), ru()]));
    let (source, guard) = (Box::new(keyboard.clone()), Box::new(keyboard.clone()));
    // With the time of the computer.
    let clock = Clock::real();
    let own = OwnInput::default();
    let typing = Typing::with(source, guard, Some(layouts), own, Arc::new(Vec::new), clock);
    typing.set_enabled(true);
    typing.set_situation(at(window("a")));
    typing.settle();
    keyboard.tap(Key::G);
    typing.settle();
    let rounds = || typing.shared().core.lock().rounds;
    let before = rounds();
    std::thread::sleep(millis(500));
    assert!(rounds() - before < 10, "{}", rounds() - before);
}

// The deck itself.

#[test]
fn what_the_deck_types_is_not_recorded() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let guard = desk.typing.deck_types();
    assert!(desk.is_blank());
    // Also through a program that gives our keys another name.
    desk.type_text("abc");
    drop(guard);
    desk.pass(50);
    assert!(!desk.keyboard.is_read());
    desk.pass(50);
    assert!(desk.keyboard.is_read() && desk.has_nothing());

    // Without the guard the shared object tells it.
    desk.type_text("ghbdtn");
    let sending = desk.own.sending();
    assert!(desk.has_nothing());
    desk.type_text("abc");
    assert!(desk.has_nothing());
    drop(sending);
}

#[test]
fn a_command_in_the_palette_fixes_the_window_below() {
    for opened_by in [
        &[Key::MetaLeft, Key::K][..],
        &[Key::ControlLeft, Key::Space],
        &[],
    ] {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        if !opened_by.is_empty() {
            desk.tap(opened_by);
        }
        let palette = desk.typing.own_window();
        palette.has_keyboard();
        desk.typing.settle();
        assert_eq!(desk.typing.status(), Status::Paused(Pause::OwnWindow));
        // What is typed there is not read.
        assert!(!desk.keyboard.is_read());
        desk.type_text("fix");
        desk.tap(&[Key::Enter]);
        let request = Request::new(window("a").key, Origin::OwnWindow);
        let fix = desk.typing.begin(request).unwrap();
        // The window of the deck closes while the fix already waits.
        palette.gives_back();
        assert!(
            desk.keyboard.is_read(),
            "whether something comes is watched"
        );
        let mut palette = Some(palette);
        let mut looks = 0;
        let outcome = desk.run_while(fix, &mut || {
            looks += 1;
            palette.take();
            true
        });
        assert!(is_fixed(&outcome, "ru"), "{outcome:?}");
        assert_eq!(desk.sent(), events(6, "ghbdtn"));
        assert!(looks > 1);
    }
}

/// What is typed or clicked in the app below while a window of the deck opens or closes: the text is
/// another one then, and the count of its characters would be wrong.
#[test]
fn what_comes_while_a_window_of_the_deck_opens_or_closes_is_noticed() {
    let comes: [(&str, Happens<'_>); 4] = [
        ("letter", &|desk| desk.keyboard.tap(Key::X)),
        ("click", &|desk| desk.keyboard.click(MouseButton::Left)),
        ("shortcut", &|desk| {
            desk.keyboard.press(Key::ControlLeft);
            desk.keyboard.tap(Key::V);
            desk.keyboard.release(Key::ControlLeft);
        }),
        ("lost", &|desk| desk.keyboard.lose()),
    ];
    let request = || Request::new(window("a").key, Origin::OwnWindow);
    for (name, comes) in comes {
        // Before it has the keyboard.
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let palette = desk.typing.own_window();
        assert!(!desk.is_blank());
        comes(&desk);
        palette.has_keyboard();
        assert!(desk.is_blank(), "{name}");
        assert!(matches!(desk.typing.begin(request()), Err(NoFix::Nothing)));

        // While it closes, before and after the command was carried out, and once it is gone.
        for moment in 0..3 {
            let desk = Desk::new();
            desk.type_text("ghbdtn");
            let palette = desk.typing.own_window();
            palette.has_keyboard();
            desk.type_text("fix");
            palette.gives_back();
            if moment == 0 {
                comes(&desk);
                desk.typing.settle();
                assert!(desk.is_blank(), "{name}");
                assert!(matches!(desk.typing.begin(request()), Err(NoFix::Nothing)));
                continue;
            }
            let fix = desk.typing.begin(request()).unwrap();
            if moment == 1 {
                comes(&desk);
            }
            drop(palette);
            if moment == 2 {
                comes(&desk);
            }
            let outcome = desk.run(fix);
            let is_unchanged = matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile));
            assert!(is_unchanged, "{name} {moment}: {outcome:?}");
            assert_eq!(desk.sent(), [], "{name} {moment}");
            assert!(matches!(desk.layouts.active(), Ok(Some(0))));
            desk.typing.settle();
            assert!(
                desk.keyboard.is_read() && desk.has_nothing(),
                "{name} {moment}"
            );
        }
    }
}

#[test]
fn a_window_of_the_deck_that_does_not_say_what_it_does_is_not_trusted() {
    let request = || Request::new(window("a").key, Origin::OwnWindow);
    // It never got the keyboard.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let palette = desk.typing.own_window();
    assert!(desk.keyboard.is_read());
    desk.pass(2_000);
    assert!(desk.is_blank() && !desk.keyboard.is_read());
    drop(palette);
    // The user went to another window, with a click perhaps.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let palette = desk.typing.own_window();
    palette.has_keyboard();
    palette.lost_keyboard();
    assert!(desk.is_blank());
    assert!(matches!(desk.typing.begin(request()), Err(NoFix::Nothing)));
    // It went without a word.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let palette = desk.typing.own_window();
    palette.has_keyboard();
    let fix = desk.typing.begin(request()).unwrap();
    drop(palette);
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    assert_eq!(desk.sent(), []);
}

/// Some systems go on repeating the Enter that ran the command in the app below.
#[test]
fn a_key_that_is_held_while_the_palette_closes_counts() {
    let request = || Request::new(window("a").key, Origin::OwnWindow);
    for is_begun in [false, true] {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        desk.keyboard.press(Key::MetaLeft);
        desk.keyboard.press(Key::K);
        let palette = desk.typing.own_window();
        desk.keyboard.repeat(Key::K);
        desk.typing.settle();
        assert!(!desk.is_blank(), "the shortcut that opens it");
        palette.has_keyboard();
        desk.keyboard.press(Key::Enter);
        palette.gives_back();
        let fix = is_begun.then(|| desk.typing.begin(request()).unwrap());
        desk.keyboard.repeat(Key::Enter);
        desk.typing.settle();
        for key in [Key::Enter, Key::K, Key::MetaLeft] {
            desk.keyboard.release(key);
        }
        assert!(desk.is_blank() || is_begun);
        drop(palette);
        if let Some(fix) = fix {
            let outcome = desk.run(fix);
            assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
            assert_eq!(desk.sent(), []);
        } else {
            assert!(desk.is_blank());
        }
    }
}

#[test]
fn watching_stops_where_nothing_may_be_read() {
    let listed = || {
        let mut situation = at(window("b"));
        situation.window.as_mut().unwrap().listed = true;
        situation
    };
    let recording = || Situation {
        recording: true,
        ..at(window("a"))
    };
    let stops: [(&str, Happens<'_>); 4] = [
        ("lock", &|desk| desk.keyboard.lock(Some(true))),
        ("listed", &|desk| desk.typing.set_situation(listed())),
        ("recording", &|desk| desk.typing.set_situation(recording())),
        ("deck", &|desk| drop(desk.typing.deck_types())),
    ];
    for (name, stop) in stops {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let _palette = desk.typing.own_window();
        desk.typing.settle();
        assert!(desk.keyboard.is_read(), "{name}");
        stop(&desk);
        assert!(desk.is_blank(), "{name}: in the call itself");
        desk.typing.settle();
        assert!(!desk.keyboard.is_read(), "{name}");
    }
    // Without anything to keep there is nothing to watch for.
    let desk = Desk::new();
    let _palette = desk.typing.own_window();
    desk.typing.settle();
    assert!(!desk.keyboard.is_read());
}

#[test]
fn a_radial_menu_takes_clicks_and_leaves_the_keys_to_the_app() {
    let request = || Request::new(window("a").key, Origin::OwnWindow);
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let menu = desk.typing.window_above();
    desk.keyboard.click(MouseButton::Left);
    desk.pass(3_000);
    assert!(!desk.is_blank(), "it was a click on the menu");
    let fix = desk.typing.begin(request()).unwrap();
    menu.gives_back();
    drop(menu);
    assert!(is_fixed(&desk.run(fix), "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"));

    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let _menu = desk.typing.window_above();
    desk.keyboard.tap(Key::X);
    desk.typing.settle();
    assert!(desk.is_blank(), "the app has got it");
}

/// Something that is not known in time counts as something that has happened.
#[test]
fn a_worker_that_is_busy_makes_it_forget() {
    let keyboard = FakeSource::new();
    let layouts = Arc::new(FakeLayouts::new(vec![us(), ru()]));
    let (source, guard) = (Box::new(keyboard.clone()), Box::new(keyboard.clone()));
    let own = OwnInput::default();
    let none: Shortcuts = Arc::new(Vec::new);
    let typing = Typing::with(source, guard, Some(layouts), own, none, Clock::real());
    typing.set_enabled(true);
    typing.set_situation(at(window("a")));
    typing.settle();
    keyboard.tap(Key::G);
    typing.settle();
    let is_blank = || typing.shared().core.lock().is_blank();
    assert!(!is_blank());
    // The desktop does not answer, and the worker waits for it.
    let desktop = typing.shared().guard.lock();
    let source = typing.shared().source.lock();
    keyboard.tap(Key::H);
    let palette = typing.own_window();
    assert!(is_blank(), "the last letter may be missing");
    drop((source, desktop, palette));
}

#[test]
fn a_palette_that_is_closed_erases_what_was_kept() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let palette = desk.typing.own_window();
    let menu = desk.typing.own_window();
    let request = || Request::new(window("b").key, Origin::OwnWindow);
    assert!(!desk.is_blank());
    drop(palette);
    assert!(!desk.is_blank());
    drop(menu);
    assert!(desk.is_blank());

    desk.typing.settle();
    desk.type_text("ghbdtn");
    let _palette = desk.typing.own_window();
    let other = desk.typing.begin(request());
    assert!(matches!(other, Err(NoFix::Nothing)), "of another window");

    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let _palette = desk.typing.own_window();
    desk.pass(10_000);
    assert!(desk.is_blank(), "the time goes on");
}

// A fix that does not go well.

#[test]
fn what_a_fix_waits_with_is_forgotten_as_everything_else() {
    let forgets: [(&str, Happens<'_>); 5] = [
        ("lock", &|desk| desk.keyboard.lock(Some(true))),
        ("not known", &|desk| desk.keyboard.lock(None)),
        ("off", &|desk| desk.typing.set_enabled(false)),
        ("time", &|desk| desk.pass(10_000)),
        ("new layouts", &|desk| {
            desk.layouts.set_up(vec![us(), ru()]);
            desk.typing.settle();
        }),
    ];
    for (name, forgets) in forgets {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let fix = desk.begin_with_pause().unwrap();
        assert!(!desk.is_blank());
        forgets(&desk);
        assert!(desk.is_blank(), "{name}");
        let outcome = desk.run(fix);
        let is_unchanged = matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile));
        assert!(is_unchanged, "{name}: {outcome:?}");
        assert_eq!(desk.sent(), [], "{name}");
        assert!(desk.is_blank(), "{name}");
    }
    // Each key is a minute old at most, also here.
    let desk = Desk::new();
    desk.type_text("g");
    for _ in 0..11 {
        desk.pass(5_000);
        desk.type_text("h");
    }
    let fix = desk.begin_with_pause().unwrap();
    assert!(!desk.is_blank());
    desk.pass(5_000);
    assert!(desk.is_blank());
    drop(fix);

    // While it waits for the user to let go, and while it presses keys.
    for stroke in [0, 3] {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let fix = desk.begin_with_pause().unwrap();
        if stroke == 0 {
            desk.keyboard.press(Key::ControlLeft);
        }
        let reporter = guard::Reporter::new(Arc::downgrade(desk.typing.shared()), 1);
        let outcome = desk.run_while(
            fix,
            &mut at_stroke(&desk, stroke, || {
                desk.keyboard.lock(Some(true));
                desk.keyboard.release(Key::ControlLeft);
                let is_forgetting = desk.typing.shared().core.lock().is_forgetting();
                assert_eq!(is_forgetting, stroke > 0);
                true
            }),
        );
        assert!(!matches!(outcome, Outcome::Fixed { .. }));
        assert_eq!(desk.sent(), events(stroke, ""));
        // Nothing is left for the disk when the computer may sleep.
        reporter.wait_until_forgotten();
        assert!(desk.is_blank());
    }
}

#[test]
fn an_input_method_keeps_it_closed() {
    let desk = Desk::closed(vec![us(), ru()]);
    desk.keyboard.compose(Some(false));
    desk.typing.set_enabled(true);
    desk.focus("a");
    assert_eq!(desk.typing.status(), Status::Reading);
    desk.type_text("nihao");
    // It is noticed by itself, and right before a fix at the latest.
    let fix = desk.begin_with_pause().unwrap();
    desk.keyboard.compose(Some(true));
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    assert_eq!(desk.sent(), []);
    let paused = Status::Paused(Pause::InputMethod);
    assert_eq!(desk.typing.status(), paused);
    assert!(!desk.keyboard.is_read());
    desk.keyboard.compose(Some(false));
    desk.pass(1_000);
    assert_eq!(desk.typing.status(), Status::Reading);
    desk.type_text("nihao");
    // One that does not say is as bad.
    desk.keyboard.compose(None);
    desk.pass(5_000);
    assert_eq!(desk.typing.status(), paused);
    assert!(desk.is_blank() && !desk.keyboard.is_read());
}

/// The focus moves while the worker asks the desktop for the layout: the keys that the source has already
/// delivered are from the window before.
#[test]
fn a_window_that_was_there_only_while_the_source_opened_leaves_no_keys() {
    /// Calls back when it is asked which layout is active.
    struct Slow(FakeLayouts, Mutex<Option<Box<dyn FnOnce() + Send>>>);

    impl LayoutBackend for Slow {
        fn name(&self) -> &'static str {
            "slow"
        }
        fn list(&self) -> deck_input::Result<Vec<Layout>> {
            self.0.list()
        }
        fn active(&self) -> deck_input::Result<Option<usize>> {
            let act = self.1.lock().take();
            if let Some(act) = act {
                act();
            }
            self.0.active()
        }
        fn activate(&self, index: usize) -> deck_input::Result<()> {
            self.0.activate(index)
        }
        fn watch(&self) -> deck_input::Result<deck_input::LayoutEvents> {
            self.0.watch()
        }
    }

    let keyboard = FakeSource::new();
    let layouts = Arc::new(Slow(FakeLayouts::new(vec![us(), ru()]), Mutex::new(None)));
    let typing = Typing::with_fake(
        keyboard.clone(),
        Some(layouts.clone()),
        OwnInput::default(),
        Arc::new(Vec::new),
    );
    typing.set_enabled(true);
    typing.set_situation(at(window("b")));
    typing.settle();
    let (of_test, of_keyboard) = (Arc::downgrade(typing.shared()), keyboard.clone());
    *layouts.1.lock() = Some(Box::new(move || {
        // "a" has the keyboard, then "b".
        of_keyboard.tap(Key::G);
        let shared = of_test.upgrade().unwrap();
        let now = shared.clock.now();
        shared.core.lock().set_situation(at(window("b")), now);
        of_keyboard.tap(Key::H);
    }));
    typing.set_situation(at(window("a")));
    typing.settle();
    assert!(layouts.1.lock().is_none() && keyboard.is_read());
    assert!(typing.shared().core.lock().is_blank());
    keyboard.tap(Key::J);
    typing.settle();
    assert!(!typing.shared().core.lock().is_blank(), "it goes on");
}

#[test]
fn nothing_is_deleted_if_something_happened_since() {
    let happens: [(&str, Happens<'_>); 6] = [
        ("key", &|desk| desk.keyboard.tap(Key::X)),
        ("click", &|desk| desk.keyboard.click(MouseButton::Left)),
        ("focus", &|desk| desk.focus("b")),
        ("lock", &|desk| desk.keyboard.lock(Some(true))),
        ("paste", &|desk| drop(desk.typing.deck_types())),
        ("macro", &|desk| {
            drop(desk.own.sending());
            drop(desk.own.sending());
        }),
    ];
    for (name, happens) in happens {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let fix = desk.begin_with_pause().unwrap();
        happens(&desk);
        let outcome = desk.run(fix);
        let is_unchanged = matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile));
        assert!(is_unchanged, "{name}");
        assert_eq!(desk.sent(), [], "{name}");
        // The layout is as it was.
        assert!(matches!(desk.layouts.active(), Ok(Some(0))), "{name}");
    }
    // The key of the shortcut itself does not count, however late it comes.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let mut request = Desk::request("a");
    request.triggers = vec![shortcut("Pause")];
    let fix = desk.typing.begin(request).unwrap();
    desk.tap(&[Key::Pause]);
    assert!(is_fixed(&desk.run(fix), "ru"));
}

/// The shortcut of a mouse button also runs with more modifiers held. With a key, that is another shortcut.
#[test]
fn a_late_press_of_the_shortcut_may_have_more_modifiers_only_on_the_mouse() {
    let begin = |trigger: &str| {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let mut request = Desk::request("a");
        request.triggers = vec![shortcut(trigger)];
        let fix = desk.typing.begin(request).unwrap();
        (desk, fix)
    };
    let with_ctrl = |desk: &Desk, button| {
        desk.keyboard.press(Key::ControlLeft);
        desk.keyboard.click(button);
        desk.keyboard.release(Key::ControlLeft);
    };
    let (desk, fix) = begin("Mouse4");
    with_ctrl(&desk, MouseButton::Back);
    assert!(is_fixed(&desk.run(fix), "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"));

    // Another button, or fewer modifiers than the shortcut has.
    let (desk, fix) = begin("Mouse4");
    with_ctrl(&desk, MouseButton::Forward);
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    assert_eq!(desk.sent(), []);
    let (desk, fix) = begin("Ctrl+Mouse4");
    desk.keyboard.click(MouseButton::Back);
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    assert_eq!(desk.sent(), []);

    let (desk, fix) = begin("Ctrl+K");
    desk.tap(&[Key::ControlLeft, Key::ShiftLeft, Key::K]);
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    assert_eq!(desk.sent(), []);
}

#[test]
fn a_layout_that_does_not_switch_deletes_nothing() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.layouts.refuse_switch(true);
    let outcome = desk.fix();
    assert!(matches!(
        outcome,
        Outcome::Unchanged(Unchanged::NotSwitched(InputError::Service { .. }))
    ));
    assert_eq!(desk.sent(), []);
    // The user switches it, and presses the shortcut again.
    desk.select_layout(1);
    desk.pass(100);
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"));
}

#[test]
fn it_waits_for_the_user_to_let_go() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.keyboard.press(Key::Pause);
    let mut request = Desk::request("a");
    request.triggers = vec![shortcut("Pause")];
    let fix = desk.typing.begin(request.clone()).unwrap();
    let mut looks = 0;
    let outcome = desk.run_while(fix, &mut || {
        looks += 1;
        if looks == 100 {
            assert_eq!(desk.recorder.events(), []);
            desk.keyboard.release(Key::Pause);
        }
        true
    });
    assert!(is_fixed(&outcome, "ru"));

    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.keyboard.press(Key::Pause);
    let fix = desk.typing.begin(request).unwrap();
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::KeysHeld)));
    assert_eq!(desk.sent(), []);
    // The message says to let go and press again, so that has to work.
    desk.keyboard.release(Key::Pause);
    desk.typing.settle();
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"));
    // Also in the middle of pressing again.
    desk.keyboard.press(Key::ControlLeft);
    let outcome = desk.run(desk.begin().unwrap());
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::KeysHeld)));
    desk.keyboard.release(Key::ControlLeft);
    assert!(is_fixed(&desk.fix(), "us"));

    // Not if something was typed meanwhile.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    desk.keyboard.press(Key::ControlLeft);
    desk.keyboard.press(Key::A);
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::KeysHeld)));
    desk.keyboard.release(Key::A);
    desk.keyboard.release(Key::ControlLeft);
    desk.typing.settle();
    assert!(desk.has_nothing());
}

/// Does something before the stroke with this number, and at each look after it.
fn at_stroke<'a>(
    desk: &'a Desk,
    stroke: usize,
    mut happens: impl FnMut() -> bool + 'a,
) -> impl FnMut() -> bool + 'a {
    move || desk.recorder.events().len() < stroke * 2 || happens()
}

#[test]
fn a_held_modifier_stops_the_keys_for_a_moment() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    let mut looks = 0;
    let outcome = desk.run_while(
        fix,
        &mut at_stroke(&desk, 3, || {
            looks += 1;
            match looks {
                1 => desk.keyboard.press(Key::ControlLeft),
                50 => desk.keyboard.release(Key::ControlLeft),
                2..50 => assert_eq!(desk.recorder.events().len(), 6),
                _ => {}
            }
            true
        }),
    );
    assert!(is_fixed(&outcome, "ru"));
    assert_eq!(desk.sent(), events(6, "ghbdtn"));

    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    let outcome = desk.run_while(
        fix,
        &mut at_stroke(&desk, 3, || {
            desk.keyboard.press(Key::ControlLeft);
            true
        }),
    );
    assert!(matches!(outcome, Outcome::Partly(Partly::KeyHeld)));
    assert_eq!(desk.sent(), events(3, ""));
}

#[test]
fn what_is_missing_is_typed_the_next_time() {
    // Stopped after three of six Backspaces, and after two of the letters.
    for (stop, sent, rest) in [(3, events(3, ""), "dtn"), (8, events(6, "gh"), "bdtn")] {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let fix = desk.begin_with_pause().unwrap();
        let outcome = desk.run_while(fix, &mut at_stroke(&desk, stop, || false));
        assert!(matches!(outcome, Outcome::Partly(Partly::OtherWindow)));
        assert_eq!(desk.sent(), sent);

        // The user looks at the other window, comes back and clicks.
        desk.focus("b");
        assert!(matches!(
            desk.typing.begin(Desk::request("b")),
            Err(NoFix::Nothing)
        ));
        desk.focus("a");
        desk.select_layout(0);
        desk.keyboard.click(MouseButton::Left);
        assert!(is_fixed(&desk.fix(), "ru"));
        assert_eq!(desk.sent(), events(0, rest), "never a Backspace");
        assert!(matches!(desk.layouts.active(), Ok(Some(1))));
        assert!(desk.has_nothing(), "only once");
    }
}

#[test]
fn what_is_missing_is_forgotten_in_time() {
    let forgets: [Happens<'_>; 3] = [
        &|desk| desk.pass(60_000),
        &|desk| desk.keyboard.lock(Some(true)),
        &|desk| desk.typing.set_enabled(false),
    ];
    for forget in forgets {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let fix = desk.begin_with_pause().unwrap();
        let outcome = desk.run_while(fix, &mut at_stroke(&desk, 8, || false));
        assert!(matches!(outcome, Outcome::Partly(_)));
        desk.pass(30_000);
        assert!(!desk.is_blank());
        forget(&desk);
        assert!(desk.is_blank());
    }
}

#[test]
fn a_click_or_an_arrow_in_the_middle_stops_it() {
    let moves: [Happens<'_>; 2] = [&|desk| desk.keyboard.click(MouseButton::Left), &|desk| {
        desk.keyboard.tap(Key::Left)
    }];
    for moves in moves {
        let desk = Desk::new();
        desk.type_text("ghbdtn");
        let fix = desk.begin_with_pause().unwrap();
        let mut looks = 0;
        let outcome = desk.run_while(
            fix,
            &mut at_stroke(&desk, 3, || {
                looks += 1;
                if looks == 1 {
                    moves(&desk);
                    desk.typing.settle();
                }
                true
            }),
        );
        assert!(matches!(outcome, Outcome::Partly(Partly::Moved)));
        assert!(desk.sent().len() <= 8);
    }
}

/// Runs a fix of "ghbdtn", in which something happens once before the stroke with this number.
fn fix_while(desk: &Desk, stroke: usize, happens: Happens<'_>) -> Outcome {
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    let mut looks = 0;
    desk.run_while(
        fix,
        &mut at_stroke(desk, stroke, || {
            looks += 1;
            if looks == 1 {
                happens(desk);
                desk.typing.settle();
            }
            true
        }),
    )
}

#[test]
fn an_editing_shortcut_in_the_middle_stops_it() {
    for key in [Key::A, Key::Z, Key::V, Key::X] {
        for modifier in [Key::ControlLeft, Key::MetaLeft, Key::AltLeft] {
            let desk = Desk::new();
            let outcome = fix_while(&desk, 3, &|desk| {
                desk.keyboard.press(modifier);
                desk.keyboard.tap(key);
                desk.keyboard.release(modifier);
            });
            // The next Backspace would delete everything that is selected now.
            assert!(matches!(outcome, Outcome::Partly(Partly::Moved)));
            assert!(desk.sent().len() <= 8);
        }
    }
}

#[test]
fn a_lone_alt_stops_it_as_it_opens_menus() {
    let alt: Happens<'_> = &|desk| desk.keyboard.tap(Key::AltLeft);
    let desk = Desk::new();
    let outcome = fix_while(&desk, 3, alt);
    assert!(matches!(outcome, Outcome::Partly(Partly::Moved)));
    assert!(desk.sent().len() <= 8);
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    alt(&desk);
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    assert_eq!(desk.sent(), []);
    // It was already down when the command came.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.keyboard.press(Key::AltLeft);
    let fix = desk.begin().unwrap();
    desk.keyboard.release(Key::AltLeft);
    let outcome = desk.run(fix);
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    // With another key it is a shortcut, which here is the one of the fix.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.keyboard.press(Key::AltLeft);
    desk.keyboard.press(Key::K);
    let mut request = Desk::request("a");
    request.triggers = vec![shortcut("Alt+K")];
    let fix = desk.typing.begin(request).unwrap();
    desk.keyboard.release(Key::K);
    desk.keyboard.release(Key::AltLeft);
    assert!(is_fixed(&desk.run(fix), "ru"));
}

#[test]
fn a_switch_of_the_layout_by_hand_stops_it() {
    let switch: Happens<'_> = &|desk| {
        desk.keyboard.press(Key::AltLeft);
        desk.keyboard.tap(Key::ShiftLeft);
        desk.keyboard.release(Key::AltLeft);
        desk.layouts.select(0);
    };
    let desk = Desk::new();
    let outcome = fix_while(&desk, 8, switch);
    assert!(
        matches!(outcome, Outcome::Partly(Partly::LayoutSwitched)),
        "{outcome:?}"
    );
    assert!(desk.sent().len() <= 18);
    // The rest is typed in the right one.
    assert!(is_fixed(&desk.fix(), "ru"));
    assert!(matches!(desk.layouts.active(), Ok(Some(1))));

    // With the keys that the fix waits for, when the layout had been switched by hand already.
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    desk.tap(&NEXT_LAYOUT);
    desk.select_layout(1);
    desk.pass(100);
    let mut request = Desk::request("a");
    request.triggers = vec![shortcut("Pause")];
    desk.tap(&[Key::Pause]);
    let fix = desk.typing.begin(request).unwrap();
    desk.keyboard.press(Key::ShiftLeft);
    let mut looks = 0;
    let outcome = desk.run_while(fix, &mut || {
        looks += 1;
        if looks == 10 {
            desk.keyboard.release(Key::ShiftLeft);
            desk.select_layout(0);
        }
        true
    });
    assert!(matches!(outcome, Outcome::Unchanged(Unchanged::Meanwhile)));
    assert_eq!(desk.sent(), []);
    assert!(
        matches!(desk.layouts.active(), Ok(Some(0))),
        "as the user left it"
    );
}

/// A program such as keyd takes our keys and presses them again under its own name.
#[test]
fn a_program_that_repeats_our_keys_does_not_stop_it() {
    let desk = Desk::new();
    desk.type_text("Ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    let mut repeated = 0;
    let outcome = desk.run_while(fix, &mut || {
        let events = desk.recorder.events();
        for event in &events[repeated..] {
            match event {
                SimulatedEvent::Key(key, true) => desk.keyboard.press(*key),
                SimulatedEvent::Key(key, false) => desk.keyboard.release(*key),
                _ => {}
            }
        }
        repeated = events.len();
        desk.typing.settle();
        true
    });
    assert!(repeated > 20);
    assert!(is_fixed(&outcome, "ru"), "{outcome:?}");
    assert_eq!(desk.sent(), events(6, "Ghbdtn"));
    assert!(
        desk.has_nothing(),
        "but nobody knows whether it was only that"
    );
    // One that the fix has not pressed is the user's.
    let desk = Desk::new();
    let outcome = fix_while(&desk, 8, &|desk| {
        desk.pass(101);
        desk.keyboard.tap(Key::Backspace);
    });
    assert!(matches!(outcome, Outcome::Partly(Partly::Moved)));
}

#[test]
fn a_letter_in_the_middle_ends_the_pressing_again() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    let mut looks = 0;
    let outcome = desk.run_while(
        fix,
        &mut at_stroke(&desk, 3, || {
            looks += 1;
            if looks == 1 {
                desk.keyboard.tap(Key::A);
                desk.typing.settle();
            }
            true
        }),
    );
    assert!(is_fixed(&outcome, "ru"));
    assert!(desk.has_nothing());
}

#[test]
fn keys_that_cannot_be_pressed_are_named_by_the_reason_only() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let event = SimulatedEvent::Key(Key::T, true);
    desk.recorder.fail_on(Some(event));
    let outcome = desk.fix();
    assert!(matches!(outcome, Outcome::Partly(Partly::KeysRefused(_))));
    desk.recorder.fail_on(None);
    assert_eq!(desk.sent(), events(6, "ghbd"));
    assert!(is_fixed(&desk.fix(), "ru"));
    assert_eq!(desk.sent(), events(0, "tn"));
}

#[test]
fn a_shortcut_of_the_deck_is_never_pressed() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    *desk.shortcuts.lock() = vec![shortcut("Ctrl+G"), shortcut("B")];
    let outcome = desk.run(desk.begin().unwrap());
    assert!(matches!(
        outcome,
        Outcome::Unchanged(Unchanged::RunsShortcut)
    ));
    assert_eq!(desk.sent(), []);
    assert!(desk.layouts.switches().is_empty());
}

#[test]
fn there_is_one_fix_at_a_time() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    assert!(matches!(desk.begin(), Err(NoFix::Busy)));
    drop(fix);
    assert!(desk.has_nothing(), "a fix that never ran is gone");

    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    let mut others = 0;
    let outcome = desk.run_while(fix, &mut || {
        others += usize::from(matches!(desk.begin(), Err(NoFix::Busy)));
        true
    });
    assert!(is_fixed(&outcome, "ru") && others > 0);
}

#[test]
fn switching_off_in_the_middle_stops_it() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin_with_pause().unwrap();
    let outcome = desk.run_while(
        fix,
        &mut at_stroke(&desk, 3, || {
            desk.typing.set_enabled(false);
            true
        }),
    );
    assert!(matches!(outcome, Outcome::Partly(_)));
    assert!(desk.sent().len() <= 8);
    assert!(desk.is_blank());
    assert!(matches!(desk.begin(), Err(NoFix::Off)));
}

#[test]
fn text_that_is_the_same_everywhere_is_left() {
    let desk = Desk::new();
    desk.type_text("123");
    let outcome = desk.fix();
    assert!(matches!(
        outcome,
        Outcome::Unchanged(Unchanged::SameInAllLayouts)
    ));
    assert_eq!(desk.sent(), []);
}

// The rules of the crate.

#[test]
fn it_can_be_shared_between_threads() {
    fn is_shared<T: Send + Sync + 'static>() {}
    fn is_sent<T: Send + 'static>() {}
    is_shared::<Typing>();
    is_sent::<OwnWindow>();
    is_sent::<DeckTypes>();
    is_sent::<Fix>();
    is_sent::<Situation>();
    is_sent::<Outcome>();
}

#[test]
fn only_the_app_uses_it_and_the_shortcuts_read_no_keyboard() {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let mut seen = 0;
    for entry in std::fs::read_dir(crates).unwrap() {
        let path = entry.unwrap().path();
        let Ok(manifest) = std::fs::read_to_string(path.join("Cargo.toml")) else {
            continue;
        };
        seen += 1;
        let name = path.file_name().unwrap().to_str().unwrap();
        let uses_it = manifest.lines().any(|line| line.starts_with("deck-typing"));
        assert!(!uses_it || name == "deck-app", "{name}");
    }
    assert!(seen > 20);

    fn check(folder: &std::path::Path) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check(&path);
            } else {
                let code = std::fs::read_to_string(&path).unwrap();
                let code = code.lines().filter(|line| !line.trim().starts_with("//"));
                for line in code {
                    assert!(!line.contains("/dev/input"), "{}", path.display());
                }
            }
        }
    }
    check(&crates.join("deck-hotkeys/src"));
}

#[test]
fn a_fix_says_nothing_about_itself() {
    let desk = Desk::new();
    desk.type_text("ghbdtn");
    let fix = desk.begin().unwrap();
    assert_eq!(format!("{fix:?}"), "Fix");
    let request = Request::new(window("a").key, Origin::OtherApp);
    assert!(!format!("{request:?}").contains("editor"));
    let _: WindowKey = request.window;
}

/// Collects everything that is logged in this process.
struct Listener(Mutex<Vec<String>>);

impl log::Log for Listener {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        self.0.lock().push(format!("{}", record.args()));
    }

    fn flush(&self) {}
}

#[test]
fn a_word_leaves_no_trace_in_the_log() {
    static LISTENER: Listener = Listener(Mutex::new(Vec::new()));
    log::set_logger(&LISTENER).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let mut said = Vec::new();

    // Each of its keys has a name that nothing else has.
    let word = "[;'`]zq";
    let desk = Desk::new();
    desk.type_text(word);
    said.push(format!("{:?}", desk.typing.status()));
    said.push(format!("{:?}", desk.fix()));
    desk.type_text(word);
    let event = SimulatedEvent::Key(Key::Semicolon, true);
    desk.recorder.fail_on(Some(event));
    let outcome = desk.fix();
    if let Outcome::Partly(Partly::KeysRefused(error)) = &outcome {
        said.push(format!("{error}"));
    }
    said.push(format!("{outcome:?}"));
    desk.recorder.fail_on(None);
    said.push(format!("{:?}", desk.begin_with_pause()));

    // Whoever panics in the middle of a fix takes the text along.
    desk.focus("b");
    desk.focus("a");
    desk.pass(60_000);
    desk.type_text(word);
    let fix = desk.begin_with_pause().unwrap();
    let mut asked = 0;
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        desk.run_while(fix, &mut || {
            asked += 1;
            assert!(asked < 5, "made up");
            true
        })
    }));
    said.push(format!("{:?}", caught.unwrap_err().downcast_ref::<&str>()));
    assert!(desk.is_blank());
    desk.select_layout(0);
    desk.type_text("ghbdtn");
    assert!(is_fixed(&desk.fix(), "ru"), "it goes on");

    said.extend(LISTENER.0.lock().iter().cloned());
    assert!(
        said.iter()
            .any(|line| line.contains("fixing what is typed"))
    );
    let names = keys_of(word).into_iter().map(|(key, _)| format!("{key:?}"));
    let names = names.filter(|name| name.len() > 1);
    let traces: Vec<String> = names.chain([word.to_owned(), "хжэёъяй".into()]).collect();
    for line in &said {
        for trace in &traces {
            assert!(!line.contains(trace.as_str()), "{line}");
        }
    }
}
