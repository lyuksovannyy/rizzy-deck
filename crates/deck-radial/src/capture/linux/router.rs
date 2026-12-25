//! Decides for each event of a mouse who gets it. Pure, so that the promise about stuck buttons can
//! be tested without a device.

use crate::capture::{PointerEvent, TimedEvent};
use crate::geometry::Point;
use deck_core::prelude::MouseButton;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const SYN_REPORT: u16 = 0;
pub const SYN_DROPPED: u16 = 3;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
pub const REL_WHEEL_HI_RES: u16 = 11;
pub const REL_HWHEEL_HI_RES: u16 = 12;
/// What a notch is in the fine units.
const NOTCH: f64 = 120.0;
/// Motion this close together counts as one.
const MERGE_WITHIN: Duration = Duration::from_millis(4);

/// An event as the kernel has it, without its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raw {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

impl Raw {
    pub const fn new(kind: u16, code: u16, value: i32) -> Self {
        Self { kind, code, value }
    }
}

/// Who an event is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Everybody else, through the mirror. No menu is open.
    Pass,
    /// The menu.
    Menu,
    /// Nobody here: the others read the mouse themselves. Only the buttons are followed.
    Desktop,
}

/// Follows the buttons of one mouse.
#[derive(Debug, Default)]
pub struct Router {
    /// Whether the wheel also reports in fine units, which then count instead of the notches.
    pub fine_wheel: bool,
    pub fine_tilt: bool,
    /// What is down on the mouse.
    down: BTreeSet<u16>,
    /// What is down on the mirror.
    seen: BTreeSet<u16>,
}

impl Router {
    /// Starts with these buttons down, and none on the mirror.
    pub fn assume(&mut self, down: BTreeSet<u16>) {
        self.down = down;
        self.seen.clear();
    }

    /// What is down on the mouse.
    pub fn down(&self) -> &BTreeSet<u16> {
        &self.down
    }

    /// What is down on the mirror.
    #[cfg(test)]
    pub fn seen(&self) -> &BTreeSet<u16> {
        &self.seen
    }

    /// Takes the events up to one `SYN_REPORT`. What the menu gets is added to `menu`, and what has
    /// to be passed on to the others, to `pass`.
    pub fn route(
        &mut self,
        frame: &[Raw],
        at: Instant,
        flow: Flow,
        menu: &mut Vec<TimedEvent>,
        pass: &mut Vec<Raw>,
    ) {
        let mut motion = Point::ZERO;
        let (mut dx, mut dy) = (0.0, 0.0);
        for event in frame {
            match (event.kind, event.code) {
                (EV_SYN, _) => {}
                (EV_KEY, _) => self.button(*event, at, flow, menu, pass),
                _ if flow == Flow::Pass => pass.push(*event),
                _ if flow == Flow::Desktop => {}
                (EV_REL, REL_X) => motion.x += f64::from(event.value),
                (EV_REL, REL_Y) => motion.y += f64::from(event.value),
                (EV_REL, REL_WHEEL_HI_RES) => dy -= f64::from(event.value) / NOTCH,
                (EV_REL, REL_HWHEEL_HI_RES) => dx += f64::from(event.value) / NOTCH,
                (EV_REL, REL_WHEEL) if !self.fine_wheel => dy -= f64::from(event.value),
                (EV_REL, REL_HWHEEL) if !self.fine_tilt => dx += f64::from(event.value),
                _ => {}
            }
        }
        if motion != Point::ZERO {
            add_motion(menu, motion, at);
        }
        if (dx, dy) != (0.0, 0.0) {
            menu.push(PointerEvent::Scrolled { dx, dy }.at(at));
        }
    }

    fn button(
        &mut self,
        event: Raw,
        at: Instant,
        flow: Flow,
        menu: &mut Vec<TimedEvent>,
        pass: &mut Vec<Raw>,
    ) {
        let code = event.code;
        let changed = match event.value {
            0 => self.down.remove(&code),
            1 => self.down.insert(code),
            // Repeats.
            _ => false,
        };
        let pressed = event.value != 0;
        if flow == Flow::Menu
            && changed
            && let Some(button) = MouseButton::from_evdev(code)
        {
            menu.push(PointerEvent::Button { button, pressed }.at(at));
        }
        match flow {
            Flow::Desktop => {}
            Flow::Pass if pressed => {
                // A repeat of a button that is hidden from the others stays hidden.
                if event.value == 1 {
                    self.seen.insert(code);
                }
                if self.seen.contains(&code) {
                    pass.push(event);
                }
            }
            // A press in a menu is the menu's. A release is passed on if the others have seen the
            // press, whether a menu is open or not.
            Flow::Menu if pressed => {}
            Flow::Pass | Flow::Menu => {
                if self.seen.remove(&code) {
                    pass.push(event);
                }
            }
        }
    }

    /// Makes up the changes that were lost, given what is down now.
    pub fn catch_up(
        &mut self,
        down: &BTreeSet<u16>,
        at: Instant,
        flow: Flow,
        menu: &mut Vec<TimedEvent>,
        pass: &mut Vec<Raw>,
    ) {
        let up = self.down.difference(down).map(|code| (*code, 0));
        let pressed = down.difference(&self.down).map(|code| (*code, 1));
        let frame: Vec<_> = (up.chain(pressed))
            .map(|(code, value)| Raw::new(EV_KEY, code, value))
            .collect();
        self.route(&frame, at, flow, menu, pass);
    }
}

/// Adds motion, merged with the last event if that was motion too: a fast mouse reports 8000 times
/// a second.
fn add_motion(menu: &mut Vec<TimedEvent>, by: Point, at: Instant) {
    if let Some(TimedEvent {
        event: PointerEvent::Moved(last),
        at: since,
    }) = menu.last_mut()
        && at.saturating_duration_since(*since) < MERGE_WITHIN
    {
        *last = *last + by;
    } else {
        menu.push(PointerEvent::Moved(by).at(at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: u16 = 0x110;
    const SIDE: u16 = 0x113;

    fn key(code: u16, value: i32) -> Raw {
        Raw::new(EV_KEY, code, value)
    }

    fn rel(code: u16, value: i32) -> Raw {
        Raw::new(EV_REL, code, value)
    }

    fn route(router: &mut Router, flow: Flow, frame: &[Raw]) -> (Vec<PointerEvent>, Vec<Raw>) {
        let (mut menu, mut pass) = (Vec::new(), Vec::new());
        router.route(frame, Instant::now(), flow, &mut menu, &mut pass);
        (menu.into_iter().map(|it| it.event).collect(), pass)
    }

    fn button(button: MouseButton, pressed: bool) -> PointerEvent {
        PointerEvent::Button { button, pressed }
    }

    #[test]
    fn without_a_menu_everything_passes_unchanged() {
        let mut router = Router::default();
        let frame = [
            Raw::new(4, 4, 0x90001),
            key(LEFT, 1),
            rel(REL_X, 3),
            rel(REL_WHEEL, 1),
            rel(REL_WHEEL_HI_RES, 120),
        ];
        assert_eq!(
            route(&mut router, Flow::Pass, &frame),
            (Vec::new(), frame.to_vec())
        );
        assert!(router.seen().contains(&LEFT));
        let (_, pass) = route(&mut router, Flow::Pass, &[key(LEFT, 0)]);
        assert_eq!(pass, [key(LEFT, 0)]);
    }

    #[test]
    fn a_menu_gets_everything_alone() {
        let mut router = Router {
            fine_wheel: true,
            ..Router::default()
        };
        let frame = [
            rel(REL_X, 3),
            rel(REL_Y, -4),
            key(LEFT, 1),
            rel(REL_WHEEL, -1),
            rel(REL_WHEEL_HI_RES, -60),
            rel(REL_HWHEEL, 1),
        ];
        let (menu, pass) = route(&mut router, Flow::Menu, &frame);
        assert_eq!(pass, []);
        assert_eq!(
            menu,
            [
                button(MouseButton::Left, true),
                PointerEvent::Moved(Point::new(3.0, -4.0)),
                PointerEvent::Scrolled { dx: 1.0, dy: 0.5 },
            ]
        );
    }

    #[test]
    fn a_plain_wheel_counts_notches() {
        let mut router = Router::default();
        let (menu, _) = route(&mut router, Flow::Menu, &[rel(REL_WHEEL, 2)]);
        assert_eq!(menu, [PointerEvent::Scrolled { dx: 0.0, dy: -2.0 }]);
    }

    #[test]
    fn a_button_held_before_the_menu_goes_up_for_everyone() {
        let mut router = Router::default();
        route(&mut router, Flow::Pass, &[key(SIDE, 1)]);
        let (menu, pass) = route(&mut router, Flow::Menu, &[key(SIDE, 0)]);
        assert_eq!(menu, [button(MouseButton::Back, false)]);
        assert_eq!(pass, [key(SIDE, 0)]);
        // Pressed again in the menu, it is the menu's.
        let (menu, pass) = route(&mut router, Flow::Menu, &[key(SIDE, 1)]);
        assert_eq!((menu.len(), pass.len()), (1, 0));
        // And its release after the menu concerns nobody.
        let (menu, pass) = route(&mut router, Flow::Pass, &[key(SIDE, 2), key(SIDE, 0)]);
        assert_eq!((menu.len(), pass.len()), (0, 0));
        let (_, pass) = route(&mut router, Flow::Pass, &[key(SIDE, 1)]);
        assert_eq!(pass, [key(SIDE, 1)]);
    }

    #[test]
    fn what_the_desktop_reads_itself_goes_nowhere() {
        let mut router = Router::default();
        router.assume(BTreeSet::from([LEFT]));
        let frame = [key(LEFT, 0), key(SIDE, 1), rel(REL_X, 1)];
        let (menu, pass) = route(&mut router, Flow::Desktop, &frame);
        assert_eq!((menu.len(), pass.len()), (0, 0));
        assert_eq!(*router.down(), BTreeSet::from([SIDE]));
        // Nor does its release have to be made up for a mirror.
        let (menu, pass) = route(&mut router, Flow::Menu, &[key(SIDE, 0)]);
        assert_eq!(menu, [button(MouseButton::Back, false)]);
        assert!(pass.is_empty() && router.seen().is_empty());
    }

    #[test]
    fn lost_events_are_made_up() {
        let mut router = Router::default();
        route(&mut router, Flow::Pass, &[key(LEFT, 1)]);
        let (mut menu, mut pass) = (Vec::new(), Vec::new());
        let down = BTreeSet::from([SIDE]);
        router.catch_up(&down, Instant::now(), Flow::Menu, &mut menu, &mut pass);
        let menu: Vec<_> = menu.into_iter().map(|it| it.event).collect();
        assert_eq!(
            menu,
            [
                button(MouseButton::Left, false),
                button(MouseButton::Back, true)
            ]
        );
        assert_eq!(pass, [key(LEFT, 0)]);
    }

    #[test]
    fn motion_is_merged_between_other_events() {
        let mut router = Router::default();
        let (mut menu, mut pass) = (Vec::new(), Vec::new());
        let start = Instant::now();
        for (ms, frame) in [
            (0, [rel(REL_X, 1)]),
            (1, [rel(REL_X, 2)]),
            (2, [key(LEFT, 1)]),
            (3, [rel(REL_Y, 5)]),
            // Not with what is long past: the shortcut may have been let go in between.
            (50, [rel(REL_Y, 6)]),
        ] {
            let at = start + Duration::from_millis(ms);
            router.route(&frame, at, Flow::Menu, &mut menu, &mut pass);
        }
        assert_eq!(menu.last().unwrap().at, start + Duration::from_millis(50));
        let menu: Vec<_> = menu.into_iter().map(|it| it.event).collect();
        assert_eq!(
            menu,
            [
                PointerEvent::Moved(Point::new(3.0, 0.0)),
                button(MouseButton::Left, true),
                PointerEvent::Moved(Point::new(0.0, 5.0)),
                PointerEvent::Moved(Point::new(0.0, 6.0)),
            ]
        );
    }

    /// Whatever happens, and whenever menus open and close, the others see presses and releases in
    /// turn, and nothing is down for them once nothing is down on the mouse.
    #[test]
    fn no_button_is_ever_stuck() {
        // A small generator is enough to mix things up, and gives the same every time.
        let mut seed = 0x9e37_79b9_u32;
        let mut random = move |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % below
        };
        for _ in 0..200 {
            let mut router = Router::default();
            let mut mouse = BTreeSet::new();
            let mut others = BTreeSet::new();
            let mut flow = Flow::Pass;
            for step in 0..200 {
                let code = LEFT + random(4) as u16;
                let is_ending = step >= 196;
                if random(5) == 0 {
                    let next = [Flow::Pass, Flow::Menu];
                    flow = next[random(2) as usize];
                }
                let value = if is_ending {
                    // Let go of everything in the end.
                    match mouse.pop_first() {
                        Some(code) => {
                            mouse.insert(code);
                            0
                        }
                        None => break,
                    }
                } else {
                    i32::from(!mouse.contains(&code))
                };
                let code = if is_ending {
                    mouse.first().copied().unwrap_or(code)
                } else {
                    code
                };
                if value == 1 {
                    mouse.insert(code);
                } else {
                    mouse.remove(&code);
                }
                let (_, pass) = route(&mut router, flow, &[key(code, value)]);
                for event in pass {
                    let is_new = if event.value == 1 {
                        others.insert(event.code)
                    } else {
                        others.remove(&event.code)
                    };
                    assert!(is_new, "a repeated {event:?}");
                }
                assert_eq!(&others, router.seen());
                assert!(others.is_subset(&mouse));
            }
            assert!(mouse.is_empty() && others.is_empty());
        }
    }
}
