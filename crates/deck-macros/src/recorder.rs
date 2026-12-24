//! Turning recorded input into actions.
//!
//! The app feeds a [`MacroRecorder`] every key, button, pointer and wheel event it sees and gets a
//! tidy action list back: a press and its release become a tap, modifiers around one tap become
//! part of it, clicks in a row become a double click, and the time in between becomes delays.

use crate::model::{Action, MoveTarget};
use deck_core::keys::{Key, Modifiers, MouseButton};
use std::collections::VecDeque;
use std::time::Duration;

/// The longest pause within a double click.
const MULTI_CLICK: Duration = Duration::from_millis(400);
/// The longest pause within one turn of the wheel.
const SAME_SCROLL: Duration = Duration::from_millis(100);

/// One input event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RawInput {
    /// A key went down or up. Repeats of a key that is down are ignored.
    Key {
        /// Which key.
        key: Key,
        /// Whether it went down.
        down: bool,
    },
    /// A mouse button went down or up.
    Button {
        /// Which button.
        button: MouseButton,
        /// Whether it went down.
        down: bool,
    },
    /// The pointer is at a pixel of the display now.
    MoveTo {
        /// From the left edge.
        x: i32,
        /// From the top edge.
        y: i32,
    },
    /// The mouse moved by so much. For sources that do not know where the pointer is.
    MoveBy {
        /// To the right.
        dx: i32,
        /// Down.
        dy: i32,
    },
    /// The wheel turned by so many notches; positive is right and down.
    Scroll {
        /// To the right.
        dx: f64,
        /// Down.
        dy: f64,
    },
}

/// Which pointer movements a recording keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordMoves {
    /// None: clicks happen where the pointer is at the time.
    Off,
    /// Only where the pointer is at a click or scroll.
    Targets,
    /// The path, with one position per this much time.
    Path(Duration),
}

/// How a [`MacroRecorder`] turns events into actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderOptions {
    /// Pauses shorter than this are left out, and so are the hold times of taps. With
    /// [`Duration::MAX`] nothing waits.
    pub min_delay: Duration,
    /// A key or button held for longer than this stays a press, a delay and a release.
    pub max_tap: Duration,
    /// What to do with the pointer.
    pub moves: RecordMoves,
    /// How many pixels the pointer can move during a click without that becoming a drag.
    pub jitter: u32,
    /// Keys that are not recorded, such as the one that ends the recording.
    pub ignore: Vec<Key>,
}

impl Default for RecorderOptions {
    fn default() -> Self {
        Self {
            min_delay: Duration::from_millis(20),
            max_tap: Duration::from_millis(300),
            moves: RecordMoves::Targets,
            jitter: 3,
            ignore: Vec::new(),
        }
    }
}

/// Collects input events. See the [module documentation](self).
///
/// Keys that were down before the recording or are still down at its end are left out: they belong
/// to the shortcuts that started and ended it.
#[derive(Debug, Clone)]
pub struct MacroRecorder {
    options: RecorderOptions,
    events: Vec<(Duration, Event)>,
    held: Vec<Input>,
    last: Duration,
    pointer: Pointer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    Key(Key),
    Button(MouseButton),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    Down(Input),
    Up(Input),
    Move(MoveTarget),
    Scroll { dx: f64, dy: f64 },
}

/// Movement that is not in the events yet.
#[derive(Debug, Clone, Copy, Default)]
struct Pointer {
    /// The recorded position.
    recorded: Option<(i32, i32)>,
    /// The latest one.
    position: Option<(i32, i32)>,
    /// The sum of relative movements since the last recorded one.
    offset: (i32, i32),
    /// When it last moved.
    moved: Duration,
    /// When a movement was last recorded.
    sampled: Duration,
}

/// An action with the time it took.
struct Node {
    start: Duration,
    end: Duration,
    action: Action,
}

impl MacroRecorder {
    /// An empty recording.
    pub fn new(options: RecorderOptions) -> Self {
        Self {
            options,
            events: Vec::new(),
            held: Vec::new(),
            last: Duration::ZERO,
            pointer: Pointer::default(),
        }
    }

    /// Adds an event. `at` is on any clock, as long as it is the same for all events; a time before
    /// the last event counts as the time of that event.
    pub fn push(&mut self, at: Duration, input: RawInput) {
        let at = at.max(self.last);
        self.last = at;
        match input {
            RawInput::Key { key, .. } if self.options.ignore.contains(&key) => {}
            RawInput::Key { key, down } => self.push_input(at, Input::Key(key), down),
            RawInput::Button { button, down } => self.push_input(at, Input::Button(button), down),
            RawInput::Scroll { dx, dy } => {
                if self.options.moves != RecordMoves::Off {
                    self.record_move(self.options.jitter);
                }
                self.events.push((at, Event::Scroll { dx, dy }));
            }
            RawInput::MoveTo { x, y } => {
                self.pointer.position = Some((x, y));
                self.moved(at);
            }
            RawInput::MoveBy { dx, dy } => {
                let offset = &mut self.pointer.offset;
                *offset = (offset.0.saturating_add(dx), offset.1.saturating_add(dy));
                self.moved(at);
            }
        }
    }

    fn push_input(&mut self, at: Duration, input: Input, down: bool) {
        let held = self.held.contains(&input);
        if down == held {
            return;
        }
        if matches!(input, Input::Button(_)) && self.options.moves != RecordMoves::Off {
            self.record_move(self.options.jitter);
        }
        if down {
            self.held.push(input);
            self.events.push((at, Event::Down(input)));
        } else {
            self.held.retain(|other| *other != input);
            self.events.push((at, Event::Up(input)));
        }
    }

    fn moved(&mut self, at: Duration) {
        self.pointer.moved = at;
        if let RecordMoves::Path(interval) = self.options.moves
            && at.saturating_sub(self.pointer.sampled) >= interval
        {
            self.record_move(0);
        }
    }

    /// Records where the pointer is, unless that is within `tolerance` of what is recorded.
    fn record_move(&mut self, tolerance: u32) {
        let pointer = &mut self.pointer;
        let far = |dx: i32, dy: i32| dx.unsigned_abs().max(dy.unsigned_abs()) > tolerance;
        let target = match (pointer.position, pointer.offset) {
            (Some((x, y)), _) => {
                let moved = pointer
                    .recorded
                    .is_none_or(|(rx, ry)| far(x.saturating_sub(rx), y.saturating_sub(ry)));
                moved.then_some(MoveTarget::Absolute { x, y })
            }
            (None, (x, y)) => far(x, y).then_some(MoveTarget::Relative { x, y }),
        };
        if let Some(target) = target {
            pointer.recorded = pointer.position;
            pointer.offset = (0, 0);
            pointer.sampled = pointer.moved;
            self.events.push((pointer.moved, Event::Move(target)));
        }
    }

    /// Whether nothing worth recording happened yet.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Ends the recording.
    pub fn finish(mut self) -> Vec<Action> {
        for input in std::mem::take(&mut self.held) {
            let pressed = Event::Down(input);
            if let Some(at) = self.events.iter().rposition(|(_, event)| *event == pressed) {
                self.events.remove(at);
            }
        }
        let nodes = self.merge_taps();
        let nodes = merge_modifiers(nodes);
        let nodes = merge_repeats(nodes);
        self.insert_delays(nodes)
    }

    /// Joins a press with the release right after it.
    fn merge_taps(&self) -> Vec<Node> {
        let mut nodes = Vec::with_capacity(self.events.len());
        let mut events = self.events.iter().peekable();
        while let Some(&(start, event)) = events.next() {
            let mut end = start;
            let action = match event {
                Event::Down(input) => {
                    let release = events.next_if(|(at, next)| {
                        *next == Event::Up(input) && *at - start <= self.options.max_tap
                    });
                    match (release, input) {
                        (Some((up, _)), Input::Key(key)) => {
                            end = *up;
                            let held = end - start;
                            Action::KeyTap {
                                key,
                                modifiers: Modifiers::NONE,
                                hold_ms: (held >= self.options.min_delay)
                                    .then(|| millis(held))
                                    .filter(|ms| *ms > 0),
                            }
                        }
                        (Some((up, _)), Input::Button(button)) => {
                            end = *up;
                            Action::MouseClick { button, count: 1 }
                        }
                        (None, Input::Key(key)) => Action::KeyDown { key },
                        (None, Input::Button(button)) => Action::MouseDown { button },
                    }
                }
                Event::Up(Input::Key(key)) => Action::KeyUp { key },
                Event::Up(Input::Button(button)) => Action::MouseUp { button },
                Event::Move(target) => Action::MouseMove(target),
                Event::Scroll { dx, dy } => Action::Scroll { dx, dy },
            };
            nodes.push(Node { start, end, action });
        }
        nodes
    }

    fn insert_delays(&self, nodes: Vec<Node>) -> Vec<Action> {
        let mut actions = Vec::with_capacity(nodes.len() * 2);
        let mut previous_end = None;
        for node in nodes {
            if let Some(end) = previous_end {
                let gap = node.start.saturating_sub(end);
                if gap >= self.options.min_delay && millis(gap) > 0 {
                    actions.push(Action::Delay {
                        ms: millis(gap),
                        max_ms: None,
                    });
                }
            }
            previous_end = Some(node.end);
            actions.push(node.action);
        }
        actions
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Turns "Ctrl down, A tap, Ctrl up" into "Ctrl+A tap". Only for the left modifiers, which is what
/// the modifiers of a tap press.
fn merge_modifiers(nodes: Vec<Node>) -> Vec<Node> {
    let mut merged = Vec::with_capacity(nodes.len());
    let mut rest = VecDeque::from(nodes);
    while let Some(mut node) = rest.pop_front() {
        if let Some((count, modifiers, tap)) = chord(&node, &rest) {
            for absorbed in rest.drain(..count) {
                node.end = absorbed.end;
            }
            let Action::KeyTap { key, hold_ms, .. } = tap else {
                // `chord` only returns taps.
                continue;
            };
            node.action = Action::KeyTap {
                key,
                modifiers,
                hold_ms,
            };
        }
        merged.push(node);
    }
    merged
}

/// Whether `first` and what follows is a tap with nothing but its modifiers around it. Returns how
/// many of the following nodes belong to it.
fn chord(first: &Node, rest: &VecDeque<Node>) -> Option<(usize, Modifiers, Action)> {
    let modifier = |key: Key| {
        key.as_modifier()
            .filter(|modifier| modifier.keys().eq([key]))
    };
    let mut nodes = std::iter::once(first).chain(rest).enumerate();
    let mut modifiers = Modifiers::NONE;
    let tap = loop {
        match &nodes.next()?.1.action {
            Action::KeyDown { key } => modifiers |= modifier(*key)?,
            tap @ Action::KeyTap { key, .. }
                if !modifiers.is_empty() && key.as_modifier().is_none() =>
            {
                break tap.clone();
            }
            _ => return None,
        }
    };
    let mut down = modifiers;
    loop {
        let (index, node) = nodes.next()?;
        match &node.action {
            Action::KeyUp { key } => down.set(modifier(*key)?, false),
            _ => return None,
        }
        if down.is_empty() {
            return Some((index, modifiers, tap));
        }
    }
}

/// Joins clicks in a row and turns of the wheel in one direction.
fn merge_repeats(nodes: Vec<Node>) -> Vec<Node> {
    let mut merged: Vec<Node> = Vec::with_capacity(nodes.len());
    for node in nodes {
        if let Some(last) = merged.last_mut() {
            let gap = node.start.saturating_sub(last.end);
            let joined = match (&mut last.action, &node.action) {
                (
                    Action::MouseClick { button, count },
                    Action::MouseClick {
                        button: next,
                        count: more,
                    },
                ) if button == next && gap <= MULTI_CLICK => {
                    *count += more;
                    true
                }
                (Action::Scroll { dx, dy }, Action::Scroll { dx: mx, dy: my })
                    if gap <= SAME_SCROLL && *dx * mx >= 0.0 && *dy * my >= 0.0 =>
                {
                    *dx += mx;
                    *dy += my;
                    true
                }
                _ => false,
            };
            if joined {
                last.end = node.end;
                continue;
            }
        }
        merged.push(node);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: MouseButton = MouseButton::Left;

    fn record(options: RecorderOptions, events: &[(u64, RawInput)]) -> Vec<Action> {
        let mut recorder = MacroRecorder::new(options);
        for (at, event) in events {
            // The clock does not start at zero.
            recorder.push(Duration::from_millis(5000 + at), *event);
        }
        recorder.finish()
    }

    fn down(key: Key) -> RawInput {
        RawInput::Key { key, down: true }
    }

    fn up(key: Key) -> RawInput {
        RawInput::Key { key, down: false }
    }

    fn button(down: bool) -> RawInput {
        RawInput::Button { button: LEFT, down }
    }

    fn at(x: i32, y: i32) -> RawInput {
        RawInput::MoveTo { x, y }
    }

    fn tap(key: Key, modifiers: Modifiers, hold: u64) -> Action {
        Action::KeyTap {
            key,
            modifiers,
            hold_ms: (hold > 0).then_some(hold),
        }
    }

    fn wait(ms: u64) -> Action {
        Action::Delay { ms, max_ms: None }
    }

    #[test]
    fn taps_are_merged_with_delays_between() {
        let events = [
            (0, down(Key::A)),
            (50, up(Key::A)),
            (150, down(Key::B)),
            (160, up(Key::B)),
            (170, down(Key::C)),
            (180, up(Key::C)),
        ];
        assert_eq!(
            record(RecorderOptions::default(), &events),
            [
                tap(Key::A, Modifiers::NONE, 50),
                wait(100),
                tap(Key::B, Modifiers::NONE, 0),
                tap(Key::C, Modifiers::NONE, 0),
            ]
        );
        let no_delays = RecorderOptions {
            min_delay: Duration::MAX,
            ..RecorderOptions::default()
        };
        assert_eq!(
            record(no_delays, &events),
            [Key::A, Key::B, Key::C].map(|key| tap(key, Modifiers::NONE, 0))
        );
    }

    #[test]
    fn long_and_overlapping_presses_stay_apart() {
        assert_eq!(
            record(
                RecorderOptions::default(),
                &[
                    (0, down(Key::W)),
                    (30, down(Key::W)), // Auto-repeat.
                    (1000, up(Key::W)),
                ]
            ),
            [
                Action::KeyDown { key: Key::W },
                wait(1000),
                Action::KeyUp { key: Key::W }
            ]
        );
        assert_eq!(
            record(
                RecorderOptions::default(),
                &[
                    (0, down(Key::A)),
                    (1, down(Key::B)),
                    (2, up(Key::A)),
                    (3, up(Key::B)),
                ]
            ),
            [
                Action::KeyDown { key: Key::A },
                Action::KeyDown { key: Key::B },
                Action::KeyUp { key: Key::A },
                Action::KeyUp { key: Key::B },
            ]
        );
    }

    #[test]
    fn modifiers_around_one_tap_become_part_of_it() {
        let ctrl_shift_t = [
            (0, down(Key::ControlLeft)),
            (100, down(Key::ShiftLeft)),
            (200, down(Key::T)),
            (210, up(Key::T)),
            (220, up(Key::ControlLeft)),
            (230, up(Key::ShiftLeft)),
            (330, down(Key::MetaLeft)),
            (340, up(Key::MetaLeft)),
        ];
        assert_eq!(
            record(RecorderOptions::default(), &ctrl_shift_t),
            [
                tap(Key::T, Modifiers::CTRL | Modifiers::SHIFT, 0),
                wait(100),
                tap(Key::MetaLeft, Modifiers::NONE, 0),
            ]
        );
    }

    #[test]
    fn modifiers_around_several_taps_stay_held() {
        let options = RecorderOptions {
            min_delay: Duration::MAX,
            ..RecorderOptions::default()
        };
        let events: Vec<_> = [
            down(Key::ControlLeft),
            down(Key::ShiftLeft),
            down(Key::K),
            up(Key::K),
            up(Key::ShiftLeft),
            down(Key::C),
            up(Key::C),
            up(Key::ControlLeft),
            down(Key::AltRight),
            down(Key::E),
            up(Key::E),
            up(Key::AltRight),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, event)| (index as u64, event))
        .collect();
        assert_eq!(
            record(options, &events),
            [
                Action::KeyDown {
                    key: Key::ControlLeft
                },
                tap(Key::K, Modifiers::SHIFT, 0),
                tap(Key::C, Modifiers::NONE, 0),
                Action::KeyUp {
                    key: Key::ControlLeft
                },
                Action::KeyDown { key: Key::AltRight },
                tap(Key::E, Modifiers::NONE, 0),
                Action::KeyUp { key: Key::AltRight },
            ]
        );
    }

    #[test]
    fn the_shortcuts_of_the_recording_itself_are_left_out() {
        let options = RecorderOptions {
            ignore: vec![Key::F9],
            ..RecorderOptions::default()
        };
        let events = [
            (0, up(Key::ControlLeft)),
            (10, down(Key::A)),
            (20, up(Key::A)),
            (500, down(Key::ControlLeft)),
            (510, down(Key::F9)),
        ];
        assert_eq!(record(options, &events), [tap(Key::A, Modifiers::NONE, 0)]);
    }

    #[test]
    fn clicks_keep_their_place_and_count() {
        let events = [
            (0, at(10, 10)),
            (5, at(100, 200)),
            (100, button(true)),
            (110, at(101, 200)),
            (120, button(false)),
            (200, button(true)),
            (220, button(false)),
            (1000, at(500, 500)),
        ];
        assert_eq!(
            record(RecorderOptions::default(), &events),
            [
                Action::MouseMove(MoveTarget::Absolute { x: 100, y: 200 }),
                wait(95),
                Action::MouseClick {
                    button: LEFT,
                    count: 2
                },
            ]
        );
        let off = RecorderOptions {
            moves: RecordMoves::Off,
            ..RecorderOptions::default()
        };
        assert_eq!(
            record(off, &events),
            [Action::MouseClick {
                button: LEFT,
                count: 2
            }]
        );
    }

    #[test]
    fn a_drag_is_not_a_click() {
        let events = [
            (0, at(0, 0)),
            (0, button(true)),
            (10, at(80, 0)),
            (10, button(false)),
        ];
        assert_eq!(
            record(RecorderOptions::default(), &events),
            [
                Action::MouseMove(MoveTarget::Absolute { x: 0, y: 0 }),
                Action::MouseDown { button: LEFT },
                Action::MouseMove(MoveTarget::Absolute { x: 80, y: 0 }),
                Action::MouseUp { button: LEFT },
            ]
        );
    }

    #[test]
    fn a_path_is_sampled() {
        let options = RecorderOptions {
            moves: RecordMoves::Path(Duration::from_millis(50)),
            min_delay: Duration::from_millis(1),
            ..RecorderOptions::default()
        };
        let events: Vec<_> = (0..=10)
            .map(|i| (i * 10, RawInput::MoveBy { dx: 1, dy: 2 }))
            .collect();
        let by = |x, y| Action::MouseMove(MoveTarget::Relative { x, y });
        assert_eq!(
            record(options, &events),
            [by(1, 2), wait(50), by(5, 10), wait(50), by(5, 10)]
        );
    }

    #[test]
    fn one_turn_of_the_wheel_is_one_action() {
        let scroll = |dy| RawInput::Scroll { dx: 0.0, dy };
        let events = [
            (0, scroll(1.0)),
            (40, scroll(1.0)),
            (80, scroll(-1.0)),
            (500, scroll(-1.0)),
        ];
        let scrolled = |dy| Action::Scroll { dx: 0.0, dy };
        assert_eq!(
            record(RecorderOptions::default(), &events),
            [
                scrolled(2.0),
                wait(40),
                scrolled(-1.0),
                wait(420),
                scrolled(-1.0)
            ]
        );
    }

    #[test]
    fn time_never_runs_backwards() {
        let actions = record(
            RecorderOptions::default(),
            &[
                (100, down(Key::A)),
                (50, up(Key::A)),
                (120, down(Key::B)),
                (121, up(Key::B)),
            ],
        );
        assert_eq!(
            actions,
            [
                tap(Key::A, Modifiers::NONE, 0),
                wait(20),
                tap(Key::B, Modifiers::NONE, 0)
            ]
        );
    }
}
