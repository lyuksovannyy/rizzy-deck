//! macOS: a `CGEventTap` that swallows. Not run on this OS yet; it only passed the compiler.
//!
//! While a menu is open, a thread with a run loop has an active tap at the head of the session's
//! events. What its callback keeps, no application gets. Such a tap needs the Accessibility
//! permission, which the user grants in the system settings.
//!
//! The window server moves the cursor before the tap sees the event, so swallowing alone would not
//! hold it still. For that, the mouse is also disconnected from the cursor
//! (`CGAssociateMouseAndMouseCursorPosition`); the events still say how far the mouse moved. Apple
//! documents that call for the app in front only. If it has no effect for an app in the background,
//! the cursor moves under the menu, but the application underneath still gets no events.
//!
//! Safety: the thread looks at the clock twenty times a second and leaves when the time is up. If it
//! hangs, macOS disables a tap that does not answer, but that does not connect the mouse to the
//! cursor again. So a second thread does both half a second after the time is up, and
//! [`end`](PointerCapture::end) does when it gets no answer. The tap ends with the process, and so
//! does what it asked of the window server.
//!
//! After [`end`](PointerCapture::end), the tap stays for the releases of buttons that went down in
//! the menu, but for no more than two seconds. Everything else passes.

#![allow(non_upper_case_globals, non_snake_case)]

use super::{
    CaptureError, CaptureOptions, CaptureReport, INJECTED_MARKER, LostReason, PointerCapture,
    PointerEvent, TimedEvent, check_allowed, releases,
};
use crate::geometry::Point;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::prelude::MouseButton;
use parking_lot::{Condvar, Mutex};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{c_long, c_void};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the thread looks at its orders and the clock, in seconds.
const LOOK_EVERY: f64 = 0.05;
/// How long to wait for the releases of the menu's own clicks.
const LET_GO: Duration = Duration::from_secs(2);
/// How long the thread may take to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
/// The tap's thread keeps the time itself. This is for when it does not.
const OVERTIME: Duration = Duration::from_millis(500);
/// How far a touchpad scrolls for what a wheel does in a notch, in points.
const POINTS_PER_NOTCH: f64 = 40.0;

type CFTypeRef = *const c_void;
type CFRunLoopRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CFMachPortRef = *mut c_void;
type CGEventRef = *mut c_void;
type CGEventTapCallBack =
    unsafe extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

const kCGSessionEventTap: u32 = 1;
const kCGHeadInsertEventTap: u32 = 0;
/// May swallow events.
const kCGEventTapOptionDefault: u32 = 0;

const kCGEventLeftMouseDown: u32 = 1;
const kCGEventLeftMouseUp: u32 = 2;
const kCGEventRightMouseDown: u32 = 3;
const kCGEventRightMouseUp: u32 = 4;
const kCGEventMouseMoved: u32 = 5;
const kCGEventLeftMouseDragged: u32 = 6;
const kCGEventRightMouseDragged: u32 = 7;
const kCGEventScrollWheel: u32 = 22;
const kCGEventOtherMouseDown: u32 = 25;
const kCGEventOtherMouseUp: u32 = 26;
const kCGEventOtherMouseDragged: u32 = 27;
const kCGEventTapDisabledByTimeout: u32 = 0xffff_fffe;
const kCGEventTapDisabledByUserInput: u32 = 0xffff_ffff;

const kCGMouseEventButtonNumber: u32 = 3;
const kCGMouseEventDeltaX: u32 = 4;
const kCGMouseEventDeltaY: u32 = 5;
const kCGEventSourceUserData: u32 = 42;
const kCGScrollWheelEventIsContinuous: u32 = 88;
const kCGScrollWheelEventFixedPtDeltaAxis1: u32 = 93;
const kCGScrollWheelEventFixedPtDeltaAxis2: u32 = 94;
const kCGScrollWheelEventPointDeltaAxis1: u32 = 96;
const kCGScrollWheelEventPointDeltaAxis2: u32 = 97;

#[repr(C)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
    fn CGEventCreate(source: *mut c_void) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetDoubleValueField(event: CGEventRef, field: u32) -> f64;
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events: u64,
        callback: CGEventTapCallBack,
        context: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: CFTypeRef;
    static kCFRunLoopCommonModes: CFTypeRef;
    fn CFRelease(object: CFTypeRef);
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, after_one: u8) -> i32;
    fn CFRunLoopAddSource(run_loop: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFTypeRef);
    fn CFRunLoopSourceInvalidate(source: CFRunLoopSourceRef);
    fn CFMachPortCreateRunLoopSource(
        allocator: CFTypeRef,
        port: CFMachPortRef,
        order: c_long,
    ) -> CFRunLoopSourceRef;
    fn CFMachPortInvalidate(port: CFMachPortRef);
}

/// Where the cursor is.
pub(crate) fn cursor() -> Option<Point> {
    // SAFETY: an event without a source has the current location. It is ours, and released once.
    let location = unsafe {
        let event = CGEventCreate(null_mut());
        if event.is_null() {
            return None;
        }
        let location = CGEventGetLocation(event);
        CFRelease(event);
        location
    };
    Some(Point::new(location.x, location.y))
}

enum Order {
    Extend(Instant),
    Release(Sender<()>),
}

/// Swallows the mouse with an event tap.
pub struct TapCapture {
    options: CaptureOptions,
    sender: Sender<TimedEvent>,
    events: Receiver<TimedEvent>,
    running: Option<Running>,
}

struct Running {
    orders: Sender<Order>,
    watch: Arc<Watch>,
}

/// Ends a capture when the tap's thread does not.
#[derive(Default)]
struct Watch {
    state: Mutex<Watched>,
    changed: Condvar,
}

#[derive(Default)]
struct Watched {
    /// When the capture has to be over. `None` once it is.
    until: Option<Instant>,
    /// The tap, as long as it is there.
    tap: Option<TapPort>,
    is_over: bool,
}

struct TapPort(CFMachPortRef);

// SAFETY: mach ports may be used on any thread. The tap's thread takes this one out of `Watched`,
// under its lock, before it releases it.
unsafe impl Send for TapPort {}

impl Watch {
    fn set_until(&self, until: Option<Instant>) {
        self.state.lock().until = until;
        self.changed.notify_all();
    }

    /// Runs on a thread of its own until the tap is gone.
    fn run(&self) {
        let mut state = self.state.lock();
        while !state.is_over {
            match state.until.map(|until| until + OVERTIME) {
                Some(due) if due <= Instant::now() => state.force(),
                Some(due) => {
                    self.changed.wait_until(&mut state, due);
                }
                None => self.changed.wait(&mut state),
            }
        }
    }
}

impl Watched {
    /// Gives the mouse back without the tap's thread.
    fn force(&mut self) {
        self.until = None;
        connect_cursor(true);
        if let Some(TapPort(port)) = self.tap {
            // SAFETY: the port is there as long as it is in here.
            unsafe { CGEventTapEnable(port, false) };
        }
        log::error!("gave the mouse back, as the thread that has it is stuck");
    }
}

/// Tells the watch that the tap goes, whatever ends its thread.
struct Watching(Arc<Watch>);

impl Drop for Watching {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.tap = None;
        state.is_over = true;
        self.0.changed.notify_all();
    }
}

impl TapCapture {
    /// The tap is only there during a capture.
    pub fn new(options: CaptureOptions) -> Self {
        // Not bounded: a lost button would be worse than some memory, and no capture lasts longer
        // than a minute.
        let (sender, events) = flume::unbounded();
        Self {
            options,
            sender,
            events,
            running: None,
        }
    }
}

impl PointerCapture for TapCapture {
    fn begin(&mut self) -> Result<CaptureReport, CaptureError> {
        check_allowed()?;
        // SAFETY: takes nothing and only answers.
        if unsafe { AXIsProcessTrusted() } == 0 {
            return Err(CaptureError::Permission {
                problem: "The mouse cannot be kept from other applications".to_owned(),
                fix: "Open System Settings, Privacy & Security, Accessibility, and turn on this \
                      app. If it is on already, restart the app."
                    .to_owned(),
            });
        }
        let until = Instant::now() + self.options.hold();
        self.events.drain();
        if let Some(running) = &self.running
            && running.orders.send(Order::Extend(until)).is_ok()
        {
            return Ok(CaptureReport::exclusive());
        }
        let (orders, inbox) = flume::unbounded();
        let (ready, started) = flume::bounded(1);
        let watch = Arc::new(Watch::default());
        watch.set_until(Some(until));
        let its = Arc::clone(&watch);
        // Before the tap is there: without the watch there is no capture.
        std::thread::Builder::new()
            .name("radial-guard".to_owned())
            .spawn(move || its.run())
            .map_err(|error| CaptureError::System(error.to_string()))?;
        let watching = Watching(Arc::clone(&watch));
        let state = State {
            watch: Arc::clone(&watch),
            events: self.sender.clone(),
            orders: inbox,
            until: Some(until),
            pressed: BTreeSet::new(),
            let_go: None,
            releases: releases(),
            port: null_mut(),
        };
        // The state has a pointer, so it is only finished on its thread.
        let state = Unstarted(state);
        std::thread::Builder::new()
            .name("radial-pointer".to_owned())
            .spawn(move || run(state, watching, &ready))
            .map_err(|error| CaptureError::System(error.to_string()))?;
        started
            .recv_timeout(ANSWER_WITHIN)
            .map_err(|_| CaptureError::System("the tap's thread does not answer".to_owned()))?
            .map_err(CaptureError::System)?;
        self.running = Some(Running { orders, watch });
        Ok(CaptureReport::exclusive())
    }

    fn events(&self) -> Receiver<TimedEvent> {
        self.events.clone()
    }

    fn end(&mut self) {
        // The thread ends by itself. Another capture may start before it has.
        if let Some(Running { orders, watch }) = self.running.take() {
            let (reply, answer) = flume::bounded(1);
            if orders.send(Order::Release(reply)).is_ok()
                && answer.recv_timeout(ANSWER_WITHIN) == Err(flume::RecvTimeoutError::Timeout)
            {
                watch.state.lock().force();
            }
        }
    }
}

impl Drop for TapCapture {
    fn drop(&mut self) {
        self.end();
    }
}

struct State {
    watch: Arc<Watch>,
    events: Sender<TimedEvent>,
    orders: Receiver<Order>,
    /// When the capture has to end. `None` once it has.
    until: Option<Instant>,
    /// Buttons that went down in the menu. Nobody else may see them go up.
    pressed: BTreeSet<MouseButton>,
    /// When to stop waiting for those.
    let_go: Option<Instant>,
    releases: u64,
    port: CFMachPortRef,
}

/// A state on its way to its thread.
struct Unstarted(State);

// SAFETY: its only pointer is still null.
unsafe impl Send for Unstarted {}

thread_local! {
    /// Where the callback finds it. It runs inside the run loop, when nothing else uses it.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(run: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

/// An open tap on this thread's run loop, with the cursor held still.
struct Tap {
    port: CFMachPortRef,
    source: CFRunLoopSourceRef,
}

impl Tap {
    fn open() -> Option<Self> {
        let events = [
            kCGEventLeftMouseDown,
            kCGEventLeftMouseUp,
            kCGEventRightMouseDown,
            kCGEventRightMouseUp,
            kCGEventMouseMoved,
            kCGEventLeftMouseDragged,
            kCGEventRightMouseDragged,
            kCGEventScrollWheel,
            kCGEventOtherMouseDown,
            kCGEventOtherMouseUp,
            kCGEventOtherMouseDragged,
        ];
        let events = events.iter().fold(0, |mask, kind| mask | (1u64 << kind));
        // SAFETY: the callback has the right signature and uses no context. Both objects are
        // checked and released when this is dropped.
        unsafe {
            let port = CGEventTapCreate(
                kCGSessionEventTap,
                kCGHeadInsertEventTap,
                kCGEventTapOptionDefault,
                events,
                on_event,
                null_mut(),
            );
            if port.is_null() {
                return None;
            }
            let source = CFMachPortCreateRunLoopSource(null(), port, 0);
            if source.is_null() {
                CFMachPortInvalidate(port);
                CFRelease(port);
                return None;
            }
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
            CGEventTapEnable(port, true);
            Some(Self { port, source })
        }
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: both are ours and released once.
        unsafe {
            CGEventTapEnable(self.port, false);
            CFRunLoopSourceInvalidate(self.source);
            CFMachPortInvalidate(self.port);
            CFRelease(self.source);
            CFRelease(self.port);
        }
    }
}

/// Connects the mouse to the cursor, or not.
fn connect_cursor(connected: bool) {
    // SAFETY: a plain number.
    let error = unsafe { CGAssociateMouseAndMouseCursorPosition(connected.into()) };
    if error != 0 {
        log::warn!("macOS did not change the connection of the mouse and the cursor: {error}");
    }
}

/// Connects the mouse to the cursor when dropped, whatever happened before.
struct HeldCursor;

impl Drop for HeldCursor {
    fn drop(&mut self) {
        connect_cursor(true);
    }
}

fn run(Unstarted(mut state): Unstarted, watching: Watching, ready: &Sender<Result<(), String>>) {
    let Some(tap) = Tap::open() else {
        let _ = ready.send(Err("macOS refused the event tap".to_owned()));
        return;
    };
    state.port = tap.port;
    watching.0.state.lock().tap = Some(TapPort(tap.port));
    STATE.set(Some(state));
    connect_cursor(false);
    let cursor = HeldCursor;
    if ready.send(Ok(())).is_ok() {
        loop {
            // SAFETY: runs the run loop of this thread, and the tap's callback in it.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, LOOK_EVERY, 1) };
            if with_state(State::is_over) != Some(false) {
                break;
            }
        }
    }
    // The watch must not use the tap when it is gone.
    drop(watching);
    drop(tap);
    drop(cursor);
    STATE.set(None);
}

unsafe extern "C" fn on_event(
    _proxy: *mut c_void,
    kind: u32,
    event: CGEventRef,
    _context: *mut c_void,
) -> CGEventRef {
    // SAFETY: macOS passes a valid event, which lives during the call.
    let swallow = with_state(|state| unsafe { state.take(kind, event) });
    if swallow == Some(true) {
        null_mut()
    } else {
        event
    }
}

impl State {
    /// Looks at the orders and the clock. True to end the thread.
    fn is_over(&mut self) -> bool {
        let now = Instant::now();
        let is_abandoned = self.orders.is_disconnected() && self.orders.is_empty();
        while let Ok(order) = self.orders.try_recv() {
            match order {
                Order::Extend(until) => {
                    self.until = Some(until);
                    self.watch.set_until(self.until);
                }
                Order::Release(reply) => {
                    self.release(now);
                    let _ = reply.send(());
                }
            }
        }
        if let Some(until) = self.until {
            if until <= now || self.releases != releases() {
                self.release(now);
                let reason = if until <= now {
                    LostReason::Watchdog
                } else {
                    LostReason::Released
                };
                let _ = self.events.send(PointerEvent::Lost(reason).now());
            } else if is_abandoned {
                self.release(now);
            }
        }
        self.until.is_none()
            && (self.pressed.is_empty() || self.let_go.is_none_or(|let_go| let_go <= now))
    }

    fn release(&mut self, now: Instant) {
        if self.until.take().is_some() {
            self.let_go = Some(now + LET_GO);
            connect_cursor(true);
            self.watch.set_until(None);
        }
    }

    /// Whether to swallow an event.
    ///
    /// # Safety
    ///
    /// The event must be valid, unless the kind says that the tap was disabled.
    unsafe fn take(&mut self, kind: u32, event: CGEventRef) -> bool {
        if matches!(
            kind,
            kCGEventTapDisabledByTimeout | kCGEventTapDisabledByUserInput
        ) {
            if self.until.is_some() {
                // SAFETY: the tap is open as long as its callback is called.
                unsafe { CGEventTapEnable(self.port, true) };
            }
            return false;
        }
        // SAFETY: the caller has a valid event. Unknown fields read as 0.
        let integer = |field| unsafe { CGEventGetIntegerValueField(event, field) };
        // SAFETY: as above.
        let number = |field| unsafe { CGEventGetDoubleValueField(event, field) };
        // Macros go on.
        if integer(kCGEventSourceUserData) == INJECTED_MARKER as i64 {
            return false;
        }
        let is_menu = self.until.is_some();
        let pressed = match kind {
            kCGEventLeftMouseDown | kCGEventRightMouseDown | kCGEventOtherMouseDown => Some(true),
            kCGEventLeftMouseUp | kCGEventRightMouseUp | kCGEventOtherMouseUp => Some(false),
            _ => None,
        };
        if let Some(pressed) = pressed {
            let button = u8::try_from(integer(kCGMouseEventButtonNumber)).ok();
            let Some(button) = button.and_then(MouseButton::from_macos) else {
                return is_menu;
            };
            let is_swallowed = if pressed {
                if is_menu {
                    self.pressed.insert(button);
                }
                is_menu
            } else {
                // One that was down before the menu goes up for everyone.
                self.pressed.remove(&button)
            };
            if is_menu {
                let _ = self
                    .events
                    .send(PointerEvent::Button { button, pressed }.now());
            }
            return is_swallowed;
        }
        if !is_menu {
            return false;
        }
        let event = if kind == kCGEventScrollWheel {
            // Up and to the left are positive for macOS.
            let (dx, dy) = if integer(kCGScrollWheelEventIsContinuous) != 0 {
                (
                    -number(kCGScrollWheelEventPointDeltaAxis2) / POINTS_PER_NOTCH,
                    -number(kCGScrollWheelEventPointDeltaAxis1) / POINTS_PER_NOTCH,
                )
            } else {
                (
                    -number(kCGScrollWheelEventFixedPtDeltaAxis2),
                    -number(kCGScrollWheelEventFixedPtDeltaAxis1),
                )
            };
            PointerEvent::Scrolled { dx, dy }
        } else {
            PointerEvent::Moved(Point::new(
                number(kCGMouseEventDeltaX),
                number(kCGMouseEventDeltaY),
            ))
        };
        let _ = self.events.send(event.now());
        true
    }
}
