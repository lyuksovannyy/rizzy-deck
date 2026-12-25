//! Turning recorded input into actions.
//!
//! The app feeds a [`MacroRecorder`] every key, button, pointer and wheel event it sees and gets a
//! tidy action list back: a press and its release become a tap, modifiers around one tap become
//! part of it, two or three clicks in a row become a double or triple click, notches of the wheel in
//! one go become one turn, and the time in between becomes delays.

use crate::model::{Action, MoveTarget};
use deck_core::keys::{Key, Modifiers, MouseButton};
use std::collections::VecDeque;
use std::time::Duration;

/// The longest pause within a double click.
const MULTI_CLICK: Duration = Duration::from_millis(400);
/// The most clicks programs give a meaning of their own; more are clicking at some speed.
const MULTI_CLICK_COUNT: usize = 3;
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
    /// The path, with one position per this much time, and where the pointer is at a key, click or
    /// scroll and at the end.
    Path(Duration),
}

/// How a [`MacroRecorder`] turns events into actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderOptions {
    /// Pauses shorter than this are left out, and so are the hold times of taps. With
    /// [`Duration::MAX`] nothing waits.
    pub min_delay: Duration,
    /// A key or button held for longer than this stays a press, a delay and a release. So does a
    /// modifier that went down longer than this before the one key it was held for, or came up
    /// longer than this after it.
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
        let needs_position = match self.options.moves {
            RecordMoves::Off => false,
            RecordMoves::Targets => matches!(input, Input::Button(_)),
            RecordMoves::Path(_) => true,
        };
        if needs_position {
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
            // Keys may have been recorded since the pointer came to rest, and the events have to
            // stay in order of time.
            let last = self.events.last().map_or(Duration::ZERO, |(at, _)| *at);
            self.events
                .push((pointer.moved.max(last), Event::Move(target)));
        }
    }

    /// Whether nothing worth recording happened yet.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Ends the recording.
    pub fn finish(mut self) -> Vec<Action> {
        if let RecordMoves::Path(_) = self.options.moves {
            self.record_move(0);
        }
        for input in std::mem::take(&mut self.held) {
            let pressed = Event::Down(input);
            if let Some(at) = self.events.iter().rposition(|(_, event)| *event == pressed) {
                self.events.remove(at);
            }
        }
        let nodes = self.merge_taps();
        let nodes = merge_modifiers(nodes, self.options.max_tap);
        let nodes = merge_clicks(nodes, self.options.min_delay);
        let nodes = merge_scrolls(nodes);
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

/// Turns "Ctrl down, A tap, Ctrl up" into "Ctrl+A tap", unless Ctrl was down for longer than
/// `max_tap` before or after the A. Only for the left modifiers, which is what the modifiers of a
/// tap press.
fn merge_modifiers(nodes: Vec<Node>, max_tap: Duration) -> Vec<Node> {
    let mut merged = Vec::with_capacity(nodes.len());
    let mut rest = VecDeque::from(nodes);
    while let Some(mut node) = rest.pop_front() {
        if let Some((count, modifiers, tap)) = chord(&node, &rest, max_tap) {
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
fn chord(
    first: &Node,
    rest: &VecDeque<Node>,
    max_tap: Duration,
) -> Option<(usize, Modifiers, Action)> {
    let modifier = |key: Key| {
        key.as_modifier()
            .filter(|modifier| modifier.keys().eq([key]))
    };
    let mut nodes = std::iter::once(first).chain(rest).enumerate();
    let mut modifiers = Modifiers::NONE;
    let (tap, tap_end) = loop {
        let node = nodes.next()?.1;
        match &node.action {
            Action::KeyDown { key } => modifiers |= modifier(*key)?,
            tap @ Action::KeyTap { key, .. }
                if !modifiers.is_empty()
                    && key.as_modifier().is_none()
                    && node.start.saturating_sub(first.start) <= max_tap =>
            {
                break (tap.clone(), node.end);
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
            let in_time = node.end.saturating_sub(tap_end) <= max_tap;
            return in_time.then_some((index, modifiers, tap));
        }
    }
}

/// Joins two or three clicks in a row. More stay single clicks with their delays, unless the delays
/// are left out anyway: a button can be clicked quickly without that being a multiple click.
fn merge_clicks(nodes: Vec<Node>, min_delay: Duration) -> Vec<Node> {
    let gap = |a: &Node, b: &Node| b.start.saturating_sub(a.end);
    let mut merged: Vec<Node> = Vec::with_capacity(nodes.len());
    let mut rest = nodes.into_iter().peekable();
    while let Some(node) = rest.next() {
        let Action::MouseClick { button, .. } = node.action else {
            merged.push(node);
            continue;
        };
        let mut series = vec![node];
        while let Some(next) = rest.next_if(|next| {
            matches!(next.action, Action::MouseClick { button: other, .. } if other == button)
                && gap(&series[series.len() - 1], next) <= MULTI_CLICK
        }) {
            series.push(next);
        }
        let without_delays = series
            .windows(2)
            .all(|pair| gap(&pair[0], &pair[1]) < min_delay);
        if series.len() <= MULTI_CLICK_COUNT || without_delays {
            merged.push(Node {
                start: series[0].start,
                end: series[series.len() - 1].end,
                action: Action::MouseClick {
                    button,
                    count: u32::try_from(series.len()).unwrap_or(u32::MAX),
                },
            });
        } else {
            merged.append(&mut series);
        }
    }
    merged
}

/// Joins turns of the wheel in one direction.
fn merge_scrolls(nodes: Vec<Node>) -> Vec<Node> {
    let mut merged: Vec<Node> = Vec::with_capacity(nodes.len());
    for node in nodes {
        if let Some(last) = merged.last_mut()
            && node.start.saturating_sub(last.end) <= SAME_SCROLL
            && let (Action::Scroll { dx, dy }, Action::Scroll { dx: mx, dy: my }) =
                (&mut last.action, &node.action)
            && *dx * mx >= 0.0
            && *dy * my >= 0.0
        {
            *dx += mx;
            *dy += my;
            last.end = node.end;
            continue;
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

    #[test]
    fn a_move_before_a_key_does_not_repeat_time() {
        let events = [
            (50, down(Key::B)),
            (60, up(Key::B)),
            (100, at(500, 500)),
            (10_000, down(Key::A)),
            (10_010, up(Key::A)),
            (10_500, button(true)),
            (10_510, button(false)),
        ];
        assert_eq!(
            record(RecorderOptions::default(), &events),
            [
                tap(Key::B, Modifiers::NONE, 0),
                wait(9940),
                tap(Key::A, Modifiers::NONE, 0),
                Action::MouseMove(MoveTarget::Absolute { x: 500, y: 500 }),
                wait(490),
                Action::MouseClick {
                    button: LEFT,
                    count: 1
                },
            ]
        );
    }

    #[test]
    fn a_modifier_held_for_long_keeps_its_timing() {
        let shift = Key::ShiftLeft;
        let space = |hold| tap(Key::Space, Modifiers::NONE, hold);
        // Down for long before the tap, after it, and both.
        for (pressed, released) in [(0, 2100), (1900, 5000), (0, 5000)] {
            let events = [
                (pressed, down(shift)),
                (2000, down(Key::Space)),
                (2050, up(Key::Space)),
                (released, up(shift)),
            ];
            assert_eq!(
                record(RecorderOptions::default(), &events),
                [
                    Action::KeyDown { key: shift },
                    wait(2000 - pressed),
                    space(50),
                    wait(released - 2050),
                    Action::KeyUp { key: shift },
                ]
            );
        }
    }

    #[test]
    fn quick_clicking_is_not_a_multiple_click() {
        let clicks = |count: u64, period: u64| -> Vec<_> {
            (0..count)
                .flat_map(|i| [(i * period, button(true)), (i * period + 10, button(false))])
                .collect()
        };
        let click = |count| Action::MouseClick {
            button: LEFT,
            count,
        };
        assert_eq!(
            record(RecorderOptions::default(), &clicks(3, 150)),
            [click(3)]
        );
        let six = record(RecorderOptions::default(), &clicks(6, 350));
        assert_eq!(six.len(), 11);
        for (index, action) in six.iter().enumerate() {
            let expected = if index % 2 == 0 { click(1) } else { wait(340) };
            assert_eq!(*action, expected);
        }
        let no_delays = RecorderOptions {
            min_delay: Duration::MAX,
            ..RecorderOptions::default()
        };
        assert_eq!(record(no_delays, &clicks(6, 350)), [click(6)]);
    }

    #[test]
    fn a_path_ends_where_the_pointer_came_to_rest() {
        let options = RecorderOptions {
            moves: RecordMoves::Path(Duration::from_millis(100)),
            ..RecorderOptions::default()
        };
        let to = |x, y| Action::MouseMove(MoveTarget::Absolute { x, y });
        let events = [
            (1000, at(0, 0)),
            (1090, at(900, 900)),
            (3000, down(Key::E)),
            (3010, up(Key::E)),
            (4000, at(10, 10)),
            (4050, at(20, 20)),
        ];
        assert_eq!(
            record(options, &events),
            [
                to(0, 0),
                wait(90),
                to(900, 900),
                wait(1910),
                tap(Key::E, Modifiers::NONE, 0),
                wait(990),
                to(10, 10),
                wait(50),
                to(20, 20),
            ]
        );
    }
}
