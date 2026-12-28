//! Ties a session to the pointer: the part between the shortcuts, the capture and the overlay.

use crate::capture::{CaptureLevel, CaptureReport, PointerCapture, PointerEvent, TimedEvent};
use crate::geometry::Point;
use crate::model::{MenuId, RadialMenu};
use crate::session::{Effect, RadialSession, SessionEvent, SessionOptions};
use deck_core::flume::Receiver;
use std::time::Instant;

/// Runs one menu at a time and owns the pointer capture.
///
/// Giving the pointer back can take the system most of a second, and whoever has picked something must
/// not wait for that. So the effects of a menu that ends are returned first, and
/// [`let_go`](Self::let_go) frees the pointer behind them. What the deck simulates passes a capture on
/// every system, so an action can move the mouse all the same. Opening the next menu and dropping the
/// controller free it too, and no capture outlasts its
/// [`max_hold`](crate::capture::CaptureOptions::max_hold).
///
/// It has no thread. The app
///
/// 1. calls [`press`](Self::press) and [`release`](Self::release) for the shortcut of a menu,
/// 2. forwards [`pointer_events`](Self::pointer_events) to [`pointer`](Self::pointer),
/// 3. forwards what its overlay window sees to [`handle`](Self::handle): Escape, focus, and the
///    pointer. The window sees touchpads, tablets and, with
///    [`OverlayOnly`](CaptureLevel::OverlayOnly), everything;
/// 4. calls [`tick`](Self::tick) at [`deadline`](Self::deadline),
/// 5. draws the effects and invokes the commands,
/// 6. calls [`let_go`](Self::let_go) after each of these.
///
/// ```
/// use deck_core::prelude::Invocation;
/// use deck_radial::capture::{PointerEvent, fake::FakeCapture};
/// use deck_radial::{Effect, Point, RadialController, RadialItem, RadialLibrary, RadialMenu};
/// use std::time::{Duration, Instant};
///
/// let mut library = RadialLibrary::default();
/// let id = library.add_menu(RadialMenu::new("Main"))?;
/// let page = library.menus[0].initial_page.clone();
/// library.add_item(&page, None, RadialItem::new("Save", Invocation::new("replay.save")))?;
///
/// let (capture, hand) = FakeCapture::new();
/// let mut radial = RadialController::new(Box::new(capture), Default::default());
/// let start = Instant::now();
/// radial.press(&library.menus[0], None, start);
/// hand.send(PointerEvent::Moved(Point::new(0.0, -80.0)));
/// for event in radial.pointer_events().try_iter() {
///     radial.pointer(event.event, event.at);
/// }
/// let effects = radial.release(&id, start + Duration::from_millis(200));
/// assert_eq!(effects[0], Effect::Invoke(Invocation::new("replay.save")));
/// radial.let_go();
/// assert!(!hand.is_captured());
/// # Ok::<(), deck_radial::EditError>(())
/// ```
pub struct RadialController {
    capture: Box<dyn PointerCapture>,
    options: SessionOptions,
    session: Option<RadialSession>,
    report: Option<CaptureReport>,
    /// Whether a capture has begun that was not ended yet.
    is_captured: bool,
}

impl RadialController {
    /// A controller without an open menu. See [`capture::open`](crate::capture::open) for the
    /// capture.
    pub fn new(capture: Box<dyn PointerCapture>, options: SessionOptions) -> Self {
        Self {
            capture,
            options,
            session: None,
            report: None,
            is_captured: false,
        }
    }

    /// Changes the options of the next menus.
    pub fn set_options(&mut self, options: SessionOptions) {
        self.options = options;
    }

    /// Replaces the capture, after a change of the settings. Closes an open menu.
    pub fn set_capture(&mut self, capture: Box<dyn PointerCapture>) -> Vec<Effect> {
        let effects = self.close();
        self.let_go();
        self.capture = capture;
        effects
    }

    /// Where the captured pointer reports, for the life of the capture.
    pub fn pointer_events(&self) -> Receiver<TimedEvent> {
        self.capture.events()
    }

    /// The open menu.
    pub fn session(&self) -> Option<&RadialSession> {
        self.session.as_ref()
    }

    /// How well the pointer of the open menu is captured.
    pub fn report(&self) -> Option<&CaptureReport> {
        self.report.as_ref()
    }

    /// Whether the overlay window has to report the pointer itself: nothing is captured, or there
    /// is a touchpad that is not.
    pub fn needs_overlay_pointer(&self) -> bool {
        self.report.as_ref().is_some_and(|report| {
            report.level == CaptureLevel::OverlayOnly
                || report.skipped.iter().any(|device| device.is_touch)
        })
    }

    /// The shortcut of a menu went down: opens the menu, or tells it so if it is open. Another
    /// open menu is closed first, and its effects come first.
    ///
    /// `origin` is where the centre is drawn, in the coordinates of
    /// [`SessionEvent::PointerAt`]. If it is not known yet, the first position becomes it.
    pub fn press(&mut self, menu: &RadialMenu, origin: Option<Point>, at: Instant) -> Vec<Effect> {
        if self.is_open(&menu.id) {
            return self.handle(SessionEvent::ShortcutPressed, at);
        }
        let mut effects = self.close();
        self.let_go();
        let page = menu.start_index();
        let mut session = RadialSession::new(menu.clone(), page, self.options);
        let opened = session.handle(SessionEvent::Opened { origin }, at);
        self.session = Some(session);
        // Before it begins, so that whatever happens ends it.
        self.is_captured = true;
        self.report = match self.capture.begin() {
            Ok(report) => Some(report),
            Err(error) => {
                log::warn!("{error}");
                Some(CaptureReport {
                    level: CaptureLevel::OverlayOnly,
                    devices: Vec::new(),
                    skipped: Vec::new(),
                    note: Some(error.to_string()),
                })
            }
        };
        effects.extend(self.finish(opened));
        effects
    }

    /// The shortcut of a menu was let go. Ignored if that menu is not open.
    pub fn release(&mut self, menu: &MenuId, at: Instant) -> Vec<Effect> {
        if self.is_open(menu) {
            self.handle(SessionEvent::ShortcutReleased, at)
        } else {
            Vec::new()
        }
    }

    /// Something from the captured pointer.
    pub fn pointer(&mut self, event: PointerEvent, at: Instant) -> Vec<Effect> {
        self.handle(
            match event {
                PointerEvent::Moved(by) => SessionEvent::PointerBy(by),
                PointerEvent::Scrolled { dx, dy } => {
                    // Tilting the wheel turns pages as well.
                    SessionEvent::Scrolled(if dy.abs() >= dx.abs() { dy } else { dx })
                }
                PointerEvent::Button { button, pressed } => {
                    if pressed {
                        SessionEvent::ButtonPressed(button)
                    } else {
                        SessionEvent::ButtonReleased(button)
                    }
                }
                PointerEvent::Lost(reason) => {
                    log::warn!("the pointer of the radial menu was released: {reason:?}");
                    SessionEvent::CaptureLost
                }
            },
            at,
        )
    }

    /// Anything else that happens to the open menu.
    pub fn handle(&mut self, event: SessionEvent, at: Instant) -> Vec<Effect> {
        let Some(session) = &mut self.session else {
            return Vec::new();
        };
        let effects = session.handle(event, at);
        self.finish(effects)
    }

    /// When to call [`tick`](Self::tick), if a menu is open.
    pub fn deadline(&self) -> Option<Instant> {
        self.session.as_ref()?.deadline()
    }

    /// Closes a menu that was open for too long.
    pub fn tick(&mut self, at: Instant) -> Vec<Effect> {
        self.handle(SessionEvent::Timeout, at)
    }

    /// Cancels the open menu, if there is one.
    pub fn close(&mut self) -> Vec<Effect> {
        let effects = self.session.as_mut().map(RadialSession::cancel);
        self.finish(effects.unwrap_or_default())
    }

    fn is_open(&self, menu: &MenuId) -> bool {
        (self.session.as_ref()).is_some_and(|session| session.menu_id() == menu)
    }

    /// Gives the pointer back if no menu is open any more, and waits until that is done. Whether there
    /// was something to give back.
    pub fn let_go(&mut self) -> bool {
        if self.session.is_some() || !std::mem::take(&mut self.is_captured) {
            return false;
        }
        self.capture.end();
        true
    }

    /// Forgets the session if it is over.
    fn finish(&mut self, effects: Vec<Effect>) -> Vec<Effect> {
        if (self.session)
            .take_if(|session| session.is_over())
            .is_some()
        {
            self.report = None;
        }
        effects
    }
}

impl Drop for RadialController {
    fn drop(&mut self) {
        // Every capture does this itself when dropped. A borrowed or foreign one may not.
        self.capture.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::fake::{FakeCapture, FakePointer};
    use crate::capture::{CaptureError, LostReason};
    use crate::model::{Activation, RadialItem, RadialPage};
    use crate::session::CloseReason;
    use deck_core::prelude::{Invocation, MouseButton};
    use std::time::Duration;

    fn menu(activation: Activation) -> RadialMenu {
        let mut menu = RadialMenu::new("Test");
        menu.activation = activation;
        menu.pages.push(RadialPage::new("2"));
        for page in &mut menu.pages {
            page.slots.as_mut()[0] = Some(RadialItem::new("x", Invocation::new("test.x")));
        }
        menu
    }

    fn controller() -> (RadialController, FakePointer) {
        let (capture, hand) = FakeCapture::new();
        let options = SessionOptions::default();
        (RadialController::new(Box::new(capture), options), hand)
    }

    fn after(ms: u64) -> Instant {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *START.get_or_init(Instant::now) + Duration::from_millis(ms)
    }

    fn closed(effects: &[Effect]) -> Option<CloseReason> {
        match effects.last() {
            Some(Effect::Close(reason)) => Some(*reason),
            _ => None,
        }
    }

    /// What the app does with the events of the capture.
    fn deliver(radial: &mut RadialController, at: Instant) -> Vec<Effect> {
        let events: Vec<_> = radial.pointer_events().try_iter().collect();
        let events = events.into_iter();
        events
            .flat_map(|event| radial.pointer(event.event, at))
            .collect()
    }

    #[test]
    fn a_menu_is_worked_with_the_captured_pointer() {
        let (mut radial, hand) = controller();
        let menu = menu(Activation::Hold);
        assert!(!hand.is_captured());
        assert_eq!(radial.press(&menu, None, after(0)).len(), 2);
        assert!(hand.is_captured());
        assert!(!radial.needs_overlay_pointer());
        hand.send(PointerEvent::Moved(Point::new(0.0, -50.0)));
        hand.send(PointerEvent::Scrolled { dx: 0.0, dy: 1.0 });
        let effects = deliver(&mut radial, after(50));
        assert_eq!(effects[0], Effect::Highlight(Some(0)));
        assert!(matches!(effects[1], Effect::PageChanged { index: 1, .. }));
        let effects = radial.release(&menu.id, after(200));
        assert_eq!(effects[0], Effect::Invoke(Invocation::new("test.x")));
        assert_eq!(closed(&effects), Some(CloseReason::Picked));
        // The action comes first.
        assert!(hand.is_captured());
        assert!(radial.let_go());
        assert!(!hand.is_captured());
        assert!(!radial.let_go());
        assert!(radial.session().is_none() && radial.report().is_none());
        assert_eq!(radial.deadline(), None);
        assert_eq!(radial.release(&menu.id, after(300)), []);
    }

    /// Whatever ends a menu, the pointer is free behind its effects.
    #[test]
    fn every_end_frees_the_pointer() {
        type End = fn(&mut RadialController, &RadialMenu) -> Vec<Effect>;
        let ends: [End; 10] = [
            |radial, _| radial.handle(SessionEvent::Escape, after(200)),
            |radial, _| radial.handle(SessionEvent::FocusLost, after(200)),
            |radial, _| radial.tick(after(60_000)),
            |radial, _| radial.close(),
            |radial, menu| radial.press(menu, None, after(200)),
            |radial, _| radial.set_capture(Box::new(crate::capture::Unsupported)),
            |radial, _| radial.pointer(PointerEvent::Lost(LostReason::Watchdog), after(1)),
            |radial, _| {
                let button = MouseButton::Right;
                let pressed = true;
                radial.pointer(PointerEvent::Button { button, pressed }, after(200))
            },
            |radial, _| {
                let button = MouseButton::Left;
                let pressed = true;
                radial.pointer(PointerEvent::Button { button, pressed }, after(200))
            },
            |radial, _| {
                let mut hold = menu(Activation::Hold);
                hold.pages.clear();
                // The other menu closes, and this one has nothing to show.
                radial.press(&hold, None, after(200))
            },
        ];
        for (index, end) in ends.into_iter().enumerate() {
            let (mut radial, hand) = controller();
            let menu = menu(Activation::Tap);
            radial.press(&menu, None, after(0));
            assert!(hand.is_captured());
            let effects = end(&mut radial, &menu);
            assert!(closed(&effects).is_some(), "end {index}");
            radial.let_go();
            assert!(!hand.is_captured(), "end {index}");
            let (begun, ended) = hand.counts();
            assert_eq!(begun, ended, "end {index}");
        }
        let (mut radial, hand) = controller();
        radial.press(&menu(Activation::Tap), None, after(0));
        drop(radial);
        assert!(!hand.is_captured());
    }

    #[test]
    fn another_menu_replaces_the_open_one() {
        let (mut radial, hand) = controller();
        let (first, second) = (menu(Activation::Hold), menu(Activation::Hold));
        radial.press(&first, None, after(0));
        let effects = radial.press(&second, None, after(200));
        assert_eq!(effects[0], Effect::Close(CloseReason::Cancelled));
        assert_eq!(effects.len(), 3);
        // Letting go of the first shortcut is of no interest any more.
        assert_eq!(radial.release(&first.id, after(300)), []);
        assert!(hand.is_captured());
        assert!(!radial.let_go(), "a menu is open");
        assert!(closed(&radial.release(&second.id, after(400))).is_some());
        assert!(radial.let_go());
        assert!(!hand.is_captured());
        assert_eq!(hand.counts(), (2, 2));
    }

    #[test]
    fn a_menu_always_opens_with_its_initial_page() {
        let (mut radial, _hand) = controller();
        let mut menu = menu(Activation::Hold);
        let open = |radial: &mut RadialController, menu: &RadialMenu| {
            radial.press(menu, None, after(0));
            let page = radial.session().unwrap().page_index();
            radial.handle(SessionEvent::Scrolled(1.0), after(10));
            radial.close();
            page
        };
        assert_eq!(open(&mut radial, &menu), 0);
        assert_eq!(open(&mut radial, &menu), 0);
        menu.initial_page = menu.pages[1].id.clone();
        assert_eq!(open(&mut radial, &menu), 1);
        assert_eq!(open(&mut radial, &menu), 1);
    }

    #[test]
    fn a_failed_capture_leaves_the_overlay() {
        let (mut radial, hand) = controller();
        hand.fail_with(Some(CaptureError::System("no".into())));
        let menu = menu(Activation::Hold);
        assert_eq!(radial.press(&menu, None, after(0)).len(), 2);
        assert!(radial.needs_overlay_pointer());
        assert!(radial.report().unwrap().note.is_some());
        let position = |x, y| SessionEvent::PointerAt(Point::new(x, y));
        radial.handle(position(100.0, 100.0), after(10));
        assert_eq!(
            radial.handle(position(100.0, 50.0), after(20)),
            [Effect::Highlight(Some(0))]
        );
        assert_eq!(
            closed(&radial.release(&menu.id, after(200))),
            Some(CloseReason::Picked)
        );
    }

    #[test]
    fn nothing_from_the_last_menu_reaches_the_next() {
        let (mut radial, hand) = controller();
        let menu = menu(Activation::Tap);
        radial.press(&menu, None, after(0));
        hand.send(PointerEvent::Button {
            button: MouseButton::Right,
            pressed: true,
        });
        radial.close();
        radial.press(&menu, None, after(100));
        assert_eq!(deliver(&mut radial, after(300)), []);
        assert!(radial.session().is_some());
    }

    #[test]
    fn tilting_the_wheel_turns_pages() {
        let (mut radial, _hand) = controller();
        radial.press(&menu(Activation::Hold), None, after(0));
        let effects = radial.pointer(PointerEvent::Scrolled { dx: 1.0, dy: 0.1 }, after(5));
        assert!(matches!(effects[0], Effect::PageChanged { index: 1, .. }));
    }
}
