//! One opened menu, from the press of its shortcut to its end.
//!
//! A [`RadialSession`] has no thread, no clock and no device: events go in with the time they
//! happened, and what to do comes out. Every session ends with exactly one [`Effect::Close`], which
//! is always the last effect. [`RadialController`](crate::RadialController) ties one to the
//! pointer.
//!
//! | | Hold | Tap |
//! |---|---|---|
//! | Letting go of the shortcut | picks what is highlighted | nothing |
//! | Left click | picks | picks |
//! | Right click, Escape | cancels | cancels |
//! | The shortcut again | cannot happen | cancels |
//! | Picking in the dead zone | runs the action of the centre, or cancels | the same |
//! | Picking an empty or disabled slot | cancels | nothing, the menu stays open |
//!
//! # Where the pointer is
//!
//! A captured pointer reports motion, which counts from the centre of the ring, wherever the cursor
//! is. A window reports positions. If the ring opened at the pointer, those are the same thing: a
//! position that is on an item already when the window sees it first is a flick that was faster than
//! the window, and counts.
//!
//! If the ring is elsewhere (the centre of the screen, the last position, moved in from an edge),
//! the pointer is over some direction before anybody has chosen one. While a shortcut is held,
//! nothing is highlighted until the pointer has moved as far as the dead zone is wide. Then what
//! counts is how it moved, as with a captured pointer, and once it is on the ring, what it is on. A
//! tapped menu waits for a click, so it highlights what a click would pick from the start.
//!
//! Letting go before [`SessionOptions::min_hold`] cancels whatever is highlighted, so that brushing
//! the key does nothing. Clicks before it are ignored.

use crate::geometry::Point;
use crate::model::{Activation, MenuId, PageId, Paging, RadialItem, RadialMenu};
use deck_core::prelude::{Invocation, MouseButton};
use std::time::{Duration, Instant};

/// A wheel that rested this long starts to count from zero, so that small touches do not add up.
const SCROLL_REST: Duration = Duration::from_millis(500);

/// The feel of every menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionOptions {
    /// Letting go or clicking earlier than this after opening picks nothing.
    pub min_hold: Duration,
    /// The menu closes by itself after this long.
    pub max_open: Duration,
    /// Multiplies relative motion.
    pub pointer_speed: f64,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            min_hold: Duration::from_millis(100),
            max_open: Duration::from_secs(15),
            pointer_speed: 1.0,
        }
    }
}

/// What happens to an open menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SessionEvent {
    /// The menu is on the screen, with its centre at `origin` in the coordinates of
    /// [`PointerAt`](Self::PointerAt). Without an origin, the first position becomes it. Nothing
    /// else counts before this event.
    Opened {
        /// The centre.
        origin: Option<Point>,
    },
    /// The window with the menu is there. `at_pointer` says whether its centre is where the pointer
    /// was when the menu opened. Until this is known, it is not.
    Placed {
        /// Whether it is.
        at_pointer: bool,
    },
    /// The pointer moved by this much.
    PointerBy(Point),
    /// The pointer is here.
    PointerAt(Point),
    /// The wheel turned by this many notches, downwards if positive. Parts of a notch add up.
    Scrolled(f64),
    /// A mouse button went down.
    ButtonPressed(MouseButton),
    /// A mouse button went up.
    ButtonReleased(MouseButton),
    /// The shortcut of this menu went down again.
    ShortcutPressed,
    /// The shortcut was let go.
    ShortcutReleased,
    /// Escape was pressed.
    Escape,
    /// The overlay lost the focus, if it had it.
    FocusLost,
    /// The pointer is no longer captured, although the menu is open.
    CaptureLost,
    /// Time passed. Closes the menu if it is due; see [`RadialSession::deadline`].
    Timeout,
}

/// Why a menu closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// Something was picked. The [`Effect::Invoke`] came before.
    Picked,
    /// The pointer was in the centre, which has no action.
    Center,
    /// The slot is empty or its item disabled.
    NothingThere,
    /// The shortcut was let go too soon to be meant.
    TooShort,
    /// Escape, a right click, the shortcut again, or the app.
    Cancelled,
    /// See [`SessionEvent::FocusLost`].
    FocusLost,
    /// It was open for [`SessionOptions::max_open`].
    TimedOut,
    /// See [`SessionEvent::CaptureLost`].
    CaptureLost,
}

/// What to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Highlight this slot, or nothing. Only slots that can be picked are highlighted.
    Highlight(Option<usize>),
    /// Show another page. Also the first effect of a session. A [`Highlight`](Self::Highlight) for
    /// the new page follows, also if the slot stays the same.
    PageChanged {
        /// Its place in [`RadialMenu::pages`].
        index: usize,
        /// Its id.
        page: PageId,
        /// 1 for the next page, -1 for the previous one, 0 at the start. For the animation.
        direction: i8,
    },
    /// Run this command. A [`Close`](Self::Close) follows.
    Invoke(Invocation),
    /// The menu is over. The last effect.
    Close(CloseReason),
}

/// One opened menu. It has a copy of the menu, so an edit in the meantime does not matter.
#[derive(Debug, Clone)]
pub struct RadialSession {
    menu: RadialMenu,
    options: SessionOptions,
    page: usize,
    opened: Option<Instant>,
    is_over: bool,
    origin: Option<Point>,
    /// From the centre to the pointer.
    offset: Point,
    /// The first absolute position.
    start: Option<Point>,
    /// Whether the pointer has left the start on purpose.
    has_left: bool,
    /// Whether the centre is where the pointer was.
    is_at_pointer: bool,
    highlighted: Option<usize>,
    scroll: f64,
    scrolled_at: Option<Instant>,
}

impl RadialSession {
    /// A session that waits for [`SessionEvent::Opened`]. It starts with the page `page`, or the
    /// last one if there are fewer.
    pub fn new(menu: RadialMenu, page: usize, options: SessionOptions) -> Self {
        Self {
            page: page.min(menu.pages.len().saturating_sub(1)),
            menu,
            options,
            opened: None,
            is_over: false,
            origin: None,
            offset: Point::ZERO,
            start: None,
            has_left: false,
            is_at_pointer: false,
            highlighted: None,
            scroll: 0.0,
            scrolled_at: None,
        }
    }

    /// The menu.
    pub fn menu(&self) -> &RadialMenu {
        &self.menu
    }

    /// The menu's id.
    pub fn menu_id(&self) -> &MenuId {
        &self.menu.id
    }

    /// The place of the current page.
    pub fn page_index(&self) -> usize {
        self.page
    }

    /// The id of the current page.
    pub fn page_id(&self) -> Option<&PageId> {
        self.menu.pages.get(self.page).map(|page| &page.id)
    }

    /// The slot that would be picked now.
    pub fn highlighted(&self) -> Option<usize> {
        self.highlighted
    }

    /// From the centre to the pointer, for drawing one. Relative motion stays within the ring.
    pub fn pointer(&self) -> Point {
        self.offset
    }

    /// Whether the pointer is on a slot that cannot be picked, because it is empty or its item
    /// disabled.
    pub fn is_blocked(&self) -> bool {
        self.pointed()
            .is_some_and(|slot| self.usable(slot).is_none())
    }

    /// Whether [`Effect::Close`] was returned.
    pub fn is_over(&self) -> bool {
        self.is_over
    }

    /// When to send [`SessionEvent::Timeout`].
    pub fn deadline(&self) -> Option<Instant> {
        let opened = self.opened.filter(|_| !self.is_over)?;
        opened.checked_add(self.options.max_open)
    }

    /// Takes an event that happened at `at`, and says what to do.
    pub fn handle(&mut self, event: SessionEvent, at: Instant) -> Vec<Effect> {
        if self.is_over {
            return Vec::new();
        }
        if self.deadline().is_some_and(|deadline| deadline <= at) {
            return self.close(CloseReason::TimedOut);
        }
        match event {
            SessionEvent::Opened { origin } => return self.open(origin, at),
            // These end a menu that never got to open, too.
            SessionEvent::Escape => return self.close(CloseReason::Cancelled),
            SessionEvent::FocusLost => return self.close(CloseReason::FocusLost),
            SessionEvent::CaptureLost => return self.close(CloseReason::CaptureLost),
            _ => {}
        }
        let Some(opened) = self.opened else {
            return match event {
                SessionEvent::ShortcutReleased if self.menu.activation == Activation::Hold => {
                    self.close(CloseReason::TooShort)
                }
                _ => Vec::new(),
            };
        };
        let is_early = at.saturating_duration_since(opened) < self.options.min_hold;
        match event {
            SessionEvent::Placed { at_pointer } => {
                self.is_at_pointer = at_pointer;
                Vec::new()
            }
            SessionEvent::PointerBy(by) => self.move_by(by),
            SessionEvent::PointerAt(position) => self.move_to(position),
            SessionEvent::Scrolled(notches) => self.scroll(notches, at),
            SessionEvent::ButtonPressed(button) => self.press(button, is_early),
            SessionEvent::ButtonReleased(button) if self.is_shortcut(button) => {
                self.let_go(is_early)
            }
            SessionEvent::ShortcutReleased => self.let_go(is_early),
            SessionEvent::ShortcutPressed => match self.menu.activation {
                Activation::Tap => self.close(CloseReason::Cancelled),
                Activation::Hold => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Ends the session from outside. Nothing if it is over.
    pub fn cancel(&mut self) -> Vec<Effect> {
        if self.is_over {
            return Vec::new();
        }
        self.close(CloseReason::Cancelled)
    }

    fn open(&mut self, origin: Option<Point>, at: Instant) -> Vec<Effect> {
        if self.opened.is_some() {
            return Vec::new();
        }
        let Some(page) = self.page_id().cloned() else {
            // A menu without pages has nothing to show.
            return self.close(CloseReason::NothingThere);
        };
        self.opened = Some(at);
        self.origin = origin.filter(|origin| origin.is_finite());
        vec![
            Effect::PageChanged {
                index: self.page,
                page,
                direction: 0,
            },
            Effect::Highlight(None),
        ]
    }

    fn close(&mut self, reason: CloseReason) -> Vec<Effect> {
        self.is_over = true;
        self.highlighted = None;
        vec![Effect::Close(reason)]
    }

    /// Whether a button is the trigger of the shortcut. The hotkeys may not see it while the
    /// pointer is captured, so its release is taken from here.
    fn is_shortcut(&self, button: MouseButton) -> bool {
        self.menu.shortcut.and_then(|shortcut| shortcut.mouse()) == Some(button)
    }

    fn move_by(&mut self, by: Point) -> Vec<Effect> {
        if !by.is_finite() {
            return Vec::new();
        }
        // Limited to the ring, so that turning back works at once after a wide swing.
        self.offset = (self.offset + by * self.options.pointer_speed)
            .clamp_length(self.menu.appearance.radius);
        self.update_highlight()
    }

    fn move_to(&mut self, position: Point) -> Vec<Effect> {
        if !position.is_finite() {
            return Vec::new();
        }
        let start = *self.start.get_or_insert(position);
        let origin = *self.origin.get_or_insert(position);
        let from_center = position - origin;
        let is_gesture = self.menu.activation == Activation::Hold && !self.is_at_pointer;
        self.offset = if !is_gesture || start == origin {
            from_center
        } else {
            let moved = position - start;
            let appearance = &self.menu.appearance;
            self.has_left |= moved.length() >= appearance.dead_zone.max(1.0);
            if !self.has_left {
                return Vec::new();
            }
            if from_center.length() <= appearance.radius + appearance.item_size / 2.0 {
                from_center
            } else {
                moved
            }
        };
        self.update_highlight()
    }

    /// The slot in the direction of the pointer, also an empty one.
    fn pointed(&self) -> Option<usize> {
        let page = self.menu.pages.get(self.page)?;
        let ring = self.menu.appearance.ring(page.slots.len());
        ring.slot_at(self.offset)
    }

    /// The item in a slot, if it can be picked.
    fn usable(&self, slot: usize) -> Option<&RadialItem> {
        let item = self.menu.pages.get(self.page)?.slots.get(slot)?;
        item.enabled.then_some(item)
    }

    fn update_highlight(&mut self) -> Vec<Effect> {
        let highlighted = self.pointed().filter(|slot| self.usable(*slot).is_some());
        if highlighted == self.highlighted {
            return Vec::new();
        }
        self.highlighted = highlighted;
        vec![Effect::Highlight(highlighted)]
    }

    fn scroll(&mut self, notches: f64, at: Instant) -> Vec<Effect> {
        if !notches.is_finite() || notches == 0.0 {
            return Vec::new();
        }
        let rested = self
            .scrolled_at
            .is_none_or(|last| at.saturating_duration_since(last) > SCROLL_REST);
        // Turning back counts from zero, or the first notch back would be lost.
        if rested || self.scroll * notches < 0.0 {
            self.scroll = 0.0;
        }
        self.scrolled_at = Some(at);
        self.scroll += notches;
        // Thirds of a notch do not add up to exactly one.
        if self.scroll.abs() < 1.0 - 1e-6 {
            return Vec::new();
        }
        // One page at a time, however far the event says: a touchpad can send several notches at
        // once, and nobody can aim at a page that was skipped.
        let direction = self.scroll.signum();
        self.scroll = 0.0;
        self.turn(direction > 0.0)
    }

    fn turn(&mut self, forward: bool) -> Vec<Effect> {
        let count = self.menu.pages.len();
        let next = match (self.menu.paging, forward) {
            (Paging::Wrap, true) => (self.page + 1) % count,
            (Paging::Wrap, false) => (self.page + count - 1) % count,
            (Paging::Clamp, true) => (self.page + 1).min(count - 1),
            (Paging::Clamp, false) => self.page.saturating_sub(1),
        };
        if next == self.page {
            return Vec::new();
        }
        self.page = next;
        let mut effects = vec![Effect::PageChanged {
            index: next,
            page: self.menu.pages[next].id.clone(),
            direction: if forward { 1 } else { -1 },
        }];
        // The pointer stays, but something else is under it now. Always said, as whoever draws the
        // new page starts it without a highlight.
        self.update_highlight();
        effects.push(Effect::Highlight(self.highlighted));
        effects
    }

    fn press(&mut self, button: MouseButton, is_early: bool) -> Vec<Effect> {
        if self.is_shortcut(button) {
            return match self.menu.activation {
                Activation::Tap if !is_early => self.close(CloseReason::Cancelled),
                _ => Vec::new(),
            };
        }
        match button {
            MouseButton::Right => self.close(CloseReason::Cancelled),
            MouseButton::Left if !is_early => {
                if self.is_blocked() && self.menu.activation == Activation::Tap {
                    return Vec::new();
                }
                self.pick()
            }
            _ => Vec::new(),
        }
    }

    fn let_go(&mut self, is_early: bool) -> Vec<Effect> {
        match self.menu.activation {
            Activation::Tap => Vec::new(),
            Activation::Hold if is_early => self.close(CloseReason::TooShort),
            Activation::Hold => self.pick(),
        }
    }

    fn pick(&mut self) -> Vec<Effect> {
        let (action, otherwise) = match self.pointed() {
            Some(slot) => (
                self.usable(slot).map(|item| item.action.clone()),
                CloseReason::NothingThere,
            ),
            None => (self.menu.center.clone(), CloseReason::Center),
        };
        match action {
            Some(action) => {
                let mut effects = vec![Effect::Invoke(action)];
                effects.extend(self.close(CloseReason::Picked));
                effects
            }
            None => self.close(otherwise),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RadialPage, Slots};
    use SessionEvent::*;

    fn action(name: &str) -> Invocation {
        Invocation::new(format!("test.{name}"))
    }

    fn page(name: &str, slots: &[Option<&str>]) -> RadialPage {
        let slots: Vec<_> = (slots.iter())
            .map(|slot| slot.map(|name| RadialItem::new(name, action(name))))
            .collect();
        RadialPage {
            slots: Slots::try_from(slots).unwrap(),
            ..RadialPage::new(name)
        }
    }

    /// Pages: up/right/hole/left, then a and b (top and bottom), then a hole.
    fn menu(activation: Activation) -> RadialMenu {
        let mut menu = RadialMenu::new("Test");
        menu.activation = activation;
        menu.pages = vec![
            page("1", &[Some("up"), Some("right"), None, Some("left")]),
            page("2", &[Some("a"), Some("b")]),
            page("3", &[None]),
        ];
        menu.initial_page = menu.pages[0].id.clone();
        menu
    }

    struct Run {
        session: RadialSession,
        start: Instant,
    }

    impl Run {
        fn new(menu: RadialMenu) -> Self {
            Self::at(menu, None)
        }

        fn at(menu: RadialMenu, origin: Option<Point>) -> Self {
            let start = Instant::now();
            let mut session = RadialSession::new(menu, 0, SessionOptions::default());
            let effects = session.handle(Opened { origin }, start);
            assert!(matches!(
                effects[..],
                [
                    Effect::PageChanged { direction: 0, .. },
                    Effect::Highlight(None)
                ]
            ));
            Self { session, start }
        }

        fn send(&mut self, ms: u64, event: SessionEvent) -> Vec<Effect> {
            (self.session).handle(event, self.start + Duration::from_millis(ms))
        }

        fn page(&mut self, ms: u64, notches: f64) -> Option<usize> {
            let effects = self.send(ms, Scrolled(notches));
            effects.iter().find_map(|effect| match effect {
                Effect::PageChanged { index, .. } => Some(*index),
                _ => None,
            })
        }
    }

    const UP: SessionEvent = PointerBy(Point::new(0.0, -80.0));
    const RIGHT: SessionEvent = PointerBy(Point::new(80.0, 0.0));
    const DOWN: SessionEvent = PointerBy(Point::new(0.0, 80.0));

    fn picked(name: &str) -> Vec<Effect> {
        vec![
            Effect::Invoke(action(name)),
            Effect::Close(CloseReason::Picked),
        ]
    }

    fn closed(reason: CloseReason) -> Vec<Effect> {
        vec![Effect::Close(reason)]
    }

    #[test]
    fn holding_and_letting_go_picks() {
        let mut run = Run::new(menu(Activation::Hold));
        assert_eq!(run.send(20, RIGHT), [Effect::Highlight(Some(1))]);
        assert_eq!(run.send(30, RIGHT), []);
        assert_eq!(run.send(200, ShortcutReleased), picked("right"));
        assert!(run.session.is_over());
        // It is over, whatever comes.
        for event in [ShortcutReleased, UP, Escape, Timeout, Scrolled(1.0)] {
            assert_eq!(run.send(300, event), []);
        }
        assert_eq!(run.session.cancel(), []);
        assert_eq!(run.session.deadline(), None);
    }

    #[test]
    fn letting_go_in_the_centre_cancels_or_runs_its_action() {
        let mut run = Run::new(menu(Activation::Hold));
        run.send(20, PointerBy(Point::new(10.0, 10.0)));
        assert_eq!(run.send(200, ShortcutReleased), closed(CloseReason::Center));
        let mut with_center = menu(Activation::Hold);
        with_center.center = Some(action("center"));
        let mut run = Run::new(with_center.clone());
        assert_eq!(run.send(200, ShortcutReleased), picked("center"));
        with_center.activation = Activation::Tap;
        let mut run = Run::new(with_center);
        assert_eq!(
            run.send(200, ButtonPressed(MouseButton::Left)),
            picked("center")
        );
    }

    #[test]
    fn a_brush_of_the_key_does_nothing() {
        let mut with_center = menu(Activation::Hold);
        with_center.center = Some(action("center"));
        let mut run = Run::new(with_center);
        run.send(10, UP);
        assert_eq!(
            run.send(99, ShortcutReleased),
            closed(CloseReason::TooShort)
        );
        // Just long enough.
        let mut run = Run::new(menu(Activation::Hold));
        run.send(10, UP);
        assert_eq!(run.send(100, ShortcutReleased), picked("up"));
    }

    #[test]
    fn holes_and_disabled_items_are_not_picked() {
        let mut run = Run::new(menu(Activation::Hold));
        assert!(!run.session.is_blocked());
        assert_eq!(run.send(10, DOWN), []);
        assert!(run.session.is_blocked());
        assert_eq!(
            run.send(200, ShortcutReleased),
            closed(CloseReason::NothingThere)
        );
        let mut disabled = menu(Activation::Tap);
        disabled.pages[0].slots.as_mut()[0]
            .as_mut()
            .unwrap()
            .enabled = false;
        let mut run = Run::new(disabled);
        assert_eq!(run.send(10, UP), []);
        // In a menu that stays open, a miss is no reason to close it.
        assert_eq!(run.send(200, ButtonPressed(MouseButton::Left)), []);
        assert_eq!(
            run.send(300, PointerBy(Point::new(-300.0, 80.0))),
            [Effect::Highlight(Some(3))]
        );
        assert_eq!(
            run.send(400, ButtonPressed(MouseButton::Left)),
            picked("left")
        );
    }

    #[test]
    fn a_tapped_menu_stays_until_a_click() {
        let mut run = Run::new(menu(Activation::Tap));
        assert_eq!(run.send(150, ShortcutReleased), []);
        run.send(160, UP);
        // Not the click that may have come with the shortcut.
        assert_eq!(run.send(50, ButtonPressed(MouseButton::Left)), []);
        assert_eq!(run.send(900, ButtonPressed(MouseButton::Middle)), []);
        assert_eq!(
            run.send(1000, ButtonPressed(MouseButton::Left)),
            picked("up")
        );
        for cancel in [ShortcutPressed, Escape, ButtonPressed(MouseButton::Right)] {
            let mut run = Run::new(menu(Activation::Tap));
            run.send(150, UP);
            assert_eq!(run.send(400, cancel), closed(CloseReason::Cancelled));
        }
    }

    #[test]
    fn a_held_menu_can_be_clicked_and_cancelled() {
        let mut run = Run::new(menu(Activation::Hold));
        run.send(20, UP);
        assert_eq!(run.send(30, ShortcutPressed), []);
        assert_eq!(
            run.send(200, ButtonPressed(MouseButton::Left)),
            picked("up")
        );
        assert_eq!(run.send(300, ShortcutReleased), []);
        for (event, reason) in [
            (Escape, CloseReason::Cancelled),
            (ButtonPressed(MouseButton::Right), CloseReason::Cancelled),
            (FocusLost, CloseReason::FocusLost),
            (CaptureLost, CloseReason::CaptureLost),
        ] {
            // Also right at the start.
            let mut run = Run::new(menu(Activation::Hold));
            assert_eq!(run.send(1, event), closed(reason));
        }
    }

    #[test]
    fn a_mouse_button_can_be_the_shortcut() {
        let mut with_mouse = menu(Activation::Hold);
        with_mouse.shortcut = "Mouse4".parse().ok();
        let button = with_mouse.shortcut.unwrap().mouse().unwrap();
        let mut run = Run::new(with_mouse.clone());
        run.send(20, UP);
        assert_eq!(run.send(150, ButtonPressed(button)), []);
        assert_eq!(run.send(150, ButtonReleased(MouseButton::Left)), []);
        assert_eq!(run.send(200, ButtonReleased(button)), picked("up"));
        with_mouse.activation = Activation::Tap;
        let mut run = Run::new(with_mouse);
        assert_eq!(run.send(150, ButtonReleased(button)), []);
        assert_eq!(
            run.send(400, ButtonPressed(button)),
            closed(CloseReason::Cancelled)
        );
    }

    #[test]
    fn a_menu_closes_by_itself() {
        let mut run = Run::new(menu(Activation::Tap));
        assert_eq!(run.send(14_999, Timeout), []);
        assert_eq!(
            run.session.deadline(),
            Some(run.start + Duration::from_secs(15))
        );
        // Any event will do.
        assert_eq!(run.send(15_000, UP), closed(CloseReason::TimedOut));
    }

    #[test]
    fn notches_turn_pages() {
        let mut run = Run::new(menu(Activation::Hold));
        assert_eq!(run.page(10, 1.0), Some(1));
        assert_eq!(run.page(20, 1.0), Some(2));
        assert_eq!(run.page(30, 1.0), Some(0));
        assert_eq!(run.page(40, -1.0), Some(2));
        let mut clamped = menu(Activation::Hold);
        clamped.paging = Paging::Clamp;
        let mut run = Run::new(clamped);
        assert_eq!(run.page(10, -1.0), None);
        assert_eq!(run.page(20, 1.0), Some(1));
        assert_eq!(run.page(30, 1.0), Some(2));
        assert_eq!(run.page(40, 1.0), None);
        // No notches were saved up at the end.
        assert_eq!(run.page(50, -1.0), Some(1));
    }

    #[test]
    fn a_fine_wheel_skips_no_page() {
        for parts in [8, 15, 120, 3] {
            let mut run = Run::new(menu(Activation::Hold));
            let mut pages = Vec::new();
            for step in 0..parts * 2 {
                pages.extend(run.page(step, 1.0 / parts as f64));
            }
            assert_eq!(pages, [1, 2], "{parts} parts");
        }
        let mut run = Run::new(menu(Activation::Hold));
        // A flick of a touchpad.
        assert_eq!(run.page(0, 7.5), Some(1));
        // Turning back starts anew.
        assert_eq!(run.page(10, 0.9), None);
        assert_eq!(run.page(20, -0.5), None);
        assert_eq!(run.page(30, -0.5), Some(0));
        // So does a pause.
        assert_eq!(run.page(1000, 0.9), None);
        assert_eq!(run.page(2000, 0.9), None);
        assert_eq!(run.page(2010, f64::NAN), None);
        assert_eq!(run.page(2020, 0.1), Some(1));
    }

    #[test]
    fn turning_the_page_highlights_what_is_there() {
        let mut run = Run::new(menu(Activation::Hold));
        run.send(10, UP);
        // Slot 0 on both pages: it has to be said again, or letting go would pick what nobody sees.
        let effects = run.send(20, Scrolled(1.0));
        assert!(matches!(
            effects[..],
            [
                Effect::PageChanged { index: 1, .. },
                Effect::Highlight(Some(0))
            ]
        ));
        let effects = run.send(30, Scrolled(1.0));
        assert!(matches!(
            effects[..],
            [
                Effect::PageChanged {
                    index: 2,
                    direction: 1,
                    ..
                },
                Effect::Highlight(None)
            ]
        ));
        assert_eq!(run.session.highlighted(), None);
        let effects = run.send(40, Scrolled(-1.0));
        assert!(matches!(
            effects[..],
            [
                Effect::PageChanged { direction: -1, .. },
                Effect::Highlight(Some(0))
            ]
        ));
        assert_eq!(run.send(200, ShortcutReleased), picked("a"));
    }

    #[test]
    fn a_wide_swing_is_easily_taken_back() {
        let mut run = Run::new(menu(Activation::Hold));
        run.send(10, PointerBy(Point::new(9000.0, 0.0)));
        assert_eq!(run.session.highlighted(), Some(1));
        assert_eq!(run.session.pointer(), Point::new(132.0, 0.0));
        assert_eq!(
            run.send(20, PointerBy(Point::new(-264.0, 0.0))),
            [Effect::Highlight(Some(3))]
        );
        run.send(30, PointerBy(Point::new(f64::NAN, 0.0)));
        assert_eq!(run.session.highlighted(), Some(3));
    }

    #[test]
    fn small_motions_add_up() {
        let mut run = Run::new(menu(Activation::Hold));
        for step in 0..35 {
            assert_eq!(run.send(step, PointerBy(Point::new(1.0, 0.0))), []);
        }
        assert_eq!(
            run.send(40, PointerBy(Point::new(1.0, 0.0))),
            [Effect::Highlight(Some(1))]
        );
    }

    #[test]
    fn a_flick_faster_than_the_window_counts() {
        let mut run = Run::at(menu(Activation::Hold), Some(Point::ZERO));
        run.send(5, Placed { at_pointer: true });
        // The first that the window sees of it.
        assert_eq!(
            run.send(10, PointerAt(Point::new(0.0, -90.0))),
            [Effect::Highlight(Some(0))]
        );
        assert_eq!(run.send(120, ShortcutReleased), picked("up"));
        // The hand trembles.
        let mut run = Run::at(menu(Activation::Hold), Some(Point::ZERO));
        run.send(5, Placed { at_pointer: true });
        assert_eq!(run.send(10, PointerAt(Point::new(4.0, -3.0))), []);
        assert_eq!(run.send(120, ShortcutReleased), closed(CloseReason::Center));
    }

    /// The ring is in the middle of the screen, and the pointer was somewhere above it.
    #[test]
    fn a_ring_elsewhere_needs_a_motion_on_purpose() {
        for placed in [true, false] {
            let mut run = Run::at(menu(Activation::Hold), Some(Point::ZERO));
            if placed {
                run.send(1, Placed { at_pointer: false });
            }
            for (ms, x) in [(10, 20.0), (20, 24.0), (30, 50.0)] {
                assert_eq!(run.send(ms, PointerAt(Point::new(x, -500.0))), []);
            }
            assert_eq!(run.send(130, ShortcutReleased), closed(CloseReason::Center));
        }
        // A flick to the right means the right, although the pointer stays above the ring.
        let mut run = Run::at(menu(Activation::Hold), Some(Point::ZERO));
        run.send(10, PointerAt(Point::new(20.0, -500.0)));
        assert_eq!(
            run.send(20, PointerAt(Point::new(100.0, -500.0))),
            [Effect::Highlight(Some(1))]
        );
        // And back where it started, nothing.
        assert_eq!(
            run.send(30, PointerAt(Point::new(21.0, -500.0))),
            [Effect::Highlight(None)]
        );
        // On the ring it is what it is on.
        assert_eq!(
            run.send(40, PointerAt(Point::new(-130.0, 5.0))),
            [Effect::Highlight(Some(3))]
        );
        assert_eq!(run.session.pointer(), Point::new(-130.0, 5.0));
    }

    /// The ring was moved in from the corner that the pointer is in.
    #[test]
    fn a_ring_moved_from_an_edge_takes_flicks() {
        let mut run = Run::at(menu(Activation::Hold), Some(Point::ZERO));
        run.send(1, Placed { at_pointer: false });
        assert_eq!(run.send(10, PointerAt(Point::new(170.0, 170.0))), []);
        assert_eq!(
            run.send(20, PointerAt(Point::new(170.0, 100.0))),
            [Effect::Highlight(Some(0))]
        );
        assert_eq!(run.send(200, ShortcutReleased), picked("up"));
    }

    #[test]
    fn a_tapped_menu_shows_what_a_click_would_pick() {
        let mut run = Run::at(menu(Activation::Tap), Some(Point::new(500.0, 500.0)));
        assert_eq!(
            run.send(10, PointerAt(Point::new(900.0, 500.0))),
            [Effect::Highlight(Some(1))]
        );
        // Not limited: it is where the user sees the pointer.
        assert_eq!(run.session.pointer(), Point::new(400.0, 0.0));
        assert_eq!(
            run.send(40, PointerAt(Point::new(500.0, 501.0))),
            [Effect::Highlight(None)]
        );
    }

    #[test]
    fn without_a_centre_the_first_position_is_it() {
        let mut run = Run::new(menu(Activation::Hold));
        assert_eq!(run.send(10, PointerAt(Point::new(70.0, 70.0))), []);
        assert_eq!(
            run.send(20, PointerAt(Point::new(70.0, 20.0))),
            [Effect::Highlight(Some(0))]
        );
    }

    #[test]
    fn nothing_counts_before_it_is_open() {
        let now = Instant::now();
        let new = |activation| RadialSession::new(menu(activation), 9, SessionOptions::default());
        let mut session = new(Activation::Hold);
        assert_eq!(session.page_index(), 2);
        assert_eq!(session.handle(UP, now), []);
        assert_eq!(session.handle(ButtonPressed(MouseButton::Left), now), []);
        assert_eq!(session.deadline(), None);
        // But it can end: the key was let go while the window was being made.
        assert_eq!(
            session.handle(ShortcutReleased, now),
            closed(CloseReason::TooShort)
        );
        assert_eq!(session.handle(Opened { origin: None }, now), []);
        let mut session = new(Activation::Tap);
        assert_eq!(session.handle(ShortcutReleased, now), []);
        assert_eq!(session.handle(Escape, now), closed(CloseReason::Cancelled));
        let mut empty = menu(Activation::Tap);
        empty.pages.clear();
        let mut session = RadialSession::new(empty, 0, SessionOptions::default());
        assert_eq!(
            session.handle(Opened { origin: None }, now),
            closed(CloseReason::NothingThere)
        );
    }

    /// Every sequence of four events ends with the timeout at the latest, with one Close as the
    /// last effect, and at most one Invoke right before it.
    #[test]
    fn every_session_ends_once() {
        let events = [
            Opened { origin: None },
            UP,
            DOWN,
            PointerAt(Point::new(5.0, 5.0)),
            Scrolled(1.0),
            Scrolled(-0.5),
            ButtonPressed(MouseButton::Left),
            ButtonPressed(MouseButton::Right),
            ButtonPressed(MouseButton::Back),
            ButtonReleased(MouseButton::Back),
            ShortcutPressed,
            ShortcutReleased,
            Escape,
            FocusLost,
            CaptureLost,
            Timeout,
        ];
        let count = events.len();
        for activation in [Activation::Hold, Activation::Tap] {
            let mut menu = menu(activation);
            menu.shortcut = "Mouse4".parse().ok();
            for number in 0..count.pow(4) {
                let mut run = Run::new(menu.clone());
                let mut effects = Vec::new();
                for place in 0..4 {
                    let event = events[number / count.pow(place) % count];
                    effects.extend(run.send(u64::from(place) * 60, event));
                }
                effects.extend(run.send(20_000, Timeout));
                let closes = |effect: &Effect| matches!(effect, Effect::Close(_));
                assert_eq!(effects.iter().filter(|it| closes(it)).count(), 1);
                assert!(closes(effects.last().unwrap()));
                let invokes: Vec<_> = (effects.iter().enumerate())
                    .filter(|(_, effect)| matches!(effect, Effect::Invoke(_)))
                    .map(|(index, _)| index)
                    .collect();
                assert!(invokes.is_empty() || invokes == [effects.len() - 2]);
            }
        }
    }
}
