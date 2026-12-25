//! Windows: a `WH_MOUSE_LL` hook that swallows. Not run on this OS yet; it only passed the
//! compiler.
//!
//! While a menu is open, a thread with a message loop has a low-level mouse hook. Returning 1 from
//! it stops an event before it moves the cursor or reaches any window, whatever is focused, and
//! without any permission. The event names the place the cursor would have moved to, so its distance
//! from where the cursor still is is the motion.
//!
//! The other way would have been raw input with `ClipCursor`. That holds the cursor still, but only
//! copies the input: clicks and the wheel would still reach the application underneath, and a game
//! that reads raw input itself would go on turning its camera.
//!
//! What the hook cannot promise: Microsoft does not say whether a swallowed event still arrives as
//! raw input (`WM_INPUT`) in a game that asked for it, and reports differ. If it does, that game
//! turns its camera while the menu is open. Only a driver could prevent that. Nor does the hook see
//! input while a window of an administrator's program is in front, unless this app runs as one too.
//!
//! Safety: the hook belongs to the thread and goes with it. The thread looks at the clock twenty
//! times a second and leaves when the time is up. If it hangs, Windows skips a hook that does not
//! answer within a second at most, so the mouse works again even then.
//!
//! After [`end`](PointerCapture::end), the hook stays for the releases of buttons that went down in
//! the menu, but for no more than two seconds. Everything else passes.

use super::{
    CaptureError, CaptureOptions, CaptureReport, INJECTED_MARKER, LostReason, PointerCapture,
    PointerEvent, TimedEvent, check_allowed, releases,
};
use crate::geometry::Point;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::prelude::MouseButton;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io;
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, HC_ACTION, HHOOK, KillTimer, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_MOUSE_LL, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_USER, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

/// Tells the thread to look at its orders.
const WM_ORDERS: u32 = WM_APP + 1;
/// How often the thread looks at the clock, in milliseconds.
const LOOK_EVERY: u32 = 50;
/// How long to wait for the releases of the menu's own clicks.
const LET_GO: Duration = Duration::from_secs(2);
/// How long the thread may take to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
/// What a notch of the wheel is.
const NOTCH: f64 = 120.0;

/// Where the cursor is.
pub(crate) fn cursor() -> Option<Point> {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: writes to a POINT of ours.
    let is_known = unsafe { GetCursorPos(&raw mut point) } != 0;
    is_known.then(|| Point::new(point.x.into(), point.y.into()))
}

enum Order {
    Extend(Instant),
    Release(Sender<()>),
}

struct Running {
    orders: Sender<Order>,
    thread: u32,
}

impl Running {
    /// False if the thread is gone.
    fn order(&self, order: Order) -> bool {
        // SAFETY: plain numbers. The thread made its message queue before it gave its id.
        self.orders.send(order).is_ok()
            && unsafe { PostThreadMessageW(self.thread, WM_ORDERS, 0, 0) } != 0
    }
}

/// Swallows the mouse with a hook.
pub struct HookCapture {
    options: CaptureOptions,
    sender: Sender<TimedEvent>,
    events: Receiver<TimedEvent>,
    running: Option<Running>,
}

impl HookCapture {
    /// The hook is only there during a capture.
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

impl PointerCapture for HookCapture {
    fn begin(&mut self) -> Result<CaptureReport, CaptureError> {
        check_allowed()?;
        let until = Instant::now() + self.options.hold();
        self.events.drain();
        if let Some(running) = &self.running
            && running.order(Order::Extend(until))
        {
            return Ok(CaptureReport::exclusive());
        }
        self.running = None;
        let (orders, inbox) = flume::unbounded();
        let (ready, started) = flume::bounded(1);
        let state = State {
            events: self.sender.clone(),
            orders: inbox,
            until: Some(until),
            pressed: BTreeSet::new(),
            let_go: None,
            releases: releases(),
        };
        std::thread::Builder::new()
            .name("radial-pointer".to_owned())
            .spawn(move || run(state, &ready))
            .map_err(|error| CaptureError::System(error.to_string()))?;
        let thread = (started.recv_timeout(ANSWER_WITHIN))
            .map_err(|_| CaptureError::System("the hook's thread does not answer".to_owned()))?
            .map_err(CaptureError::System)?;
        self.running = Some(Running { orders, thread });
        Ok(CaptureReport::exclusive())
    }

    fn events(&self) -> Receiver<TimedEvent> {
        self.events.clone()
    }

    fn end(&mut self) {
        // The thread ends by itself. Another capture may start before it has.
        if let Some(running) = self.running.take() {
            let (reply, answer) = flume::bounded(1);
            if running.order(Order::Release(reply)) {
                let _ = answer.recv_timeout(ANSWER_WITHIN);
            }
        }
    }
}

impl Drop for HookCapture {
    fn drop(&mut self) {
        self.end();
    }
}

/// Removed when dropped.
struct Hook(HHOOK);

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the hook is ours and is removed once.
        unsafe { UnhookWindowsHookEx(self.0) };
    }
}

struct State {
    events: Sender<TimedEvent>,
    orders: Receiver<Order>,
    /// When the capture has to end. `None` once it has.
    until: Option<Instant>,
    /// Buttons that went down in the menu. Nobody else may see them go up.
    pressed: BTreeSet<MouseButton>,
    /// When to stop waiting for those.
    let_go: Option<Instant>,
    releases: u64,
}

thread_local! {
    /// Where the hook procedure finds it: Windows calls it on this thread, without any context.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(run: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

fn run(state: State, ready: &Sender<Result<u32, String>>) {
    STATE.set(Some(state));
    // SAFETY: an all-zero MSG is valid, and it outlives the calls that write to it.
    let mut message: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: as above. This call makes the message queue.
    unsafe { PeekMessageW(&raw mut message, null_mut(), WM_USER, WM_USER, PM_NOREMOVE) };
    // SAFETY: the procedure has the right signature, lives as long as the program, and is called on
    // this thread, which has a message loop.
    let hook = unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0)
    };
    if hook.is_null() {
        let error = io::Error::last_os_error();
        let _ = ready.send(Err(format!("Windows refused the hook: {error}")));
        STATE.set(None);
        return;
    }
    let hook = Hook(hook);
    // SAFETY: plain numbers; without a window the messages go to this thread.
    let timer = unsafe { SetTimer(null_mut(), 0, LOOK_EVERY, None) };
    // Without the timer nothing would end the capture in time.
    let answer = if timer == 0 {
        Err("Windows gave no timer".to_owned())
    } else {
        // SAFETY: always succeeds.
        Ok(unsafe { GetCurrentThreadId() })
    };
    let has_started = answer.is_ok();
    if ready.send(answer).is_ok() && has_started {
        // The hook procedure runs inside GetMessageW.
        // SAFETY: as above.
        while unsafe { GetMessageW(&raw mut message, null_mut(), 0, 0) } > 0 {
            if with_state(State::is_over) != Some(false) {
                break;
            }
        }
    }
    drop(hook);
    if timer != 0 {
        // SAFETY: the timer is ours.
        unsafe { KillTimer(null_mut(), timer) };
    }
    STATE.set(None);
}

unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: with this code, Windows passes an MSLLHOOKSTRUCT that lives during the call.
        let event = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        if with_state(|state| state.take(message as u32, event)) == Some(true) {
            return 1;
        }
    }
    // SAFETY: passes on what we got. The first argument is ignored.
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

/// The button of a hook event, and whether it went down.
fn button_of(message: u32, data: u32) -> Option<(MouseButton, bool)> {
    let extra = match data >> 16 {
        1 => Some(MouseButton::Back),
        2 => Some(MouseButton::Forward),
        _ => None,
    };
    Some(match message {
        WM_LBUTTONDOWN => (MouseButton::Left, true),
        WM_LBUTTONUP => (MouseButton::Left, false),
        WM_RBUTTONDOWN => (MouseButton::Right, true),
        WM_RBUTTONUP => (MouseButton::Right, false),
        WM_MBUTTONDOWN => (MouseButton::Middle, true),
        WM_MBUTTONUP => (MouseButton::Middle, false),
        WM_XBUTTONDOWN => (extra?, true),
        WM_XBUTTONUP => (extra?, false),
        _ => return None,
    })
}

impl State {
    /// Looks at the orders and the clock. True to end the thread.
    fn is_over(&mut self) -> bool {
        let now = Instant::now();
        let mut is_abandoned = self.orders.is_disconnected();
        while let Ok(order) = self.orders.try_recv() {
            match order {
                Order::Extend(until) => self.until = Some(until),
                Order::Release(reply) => {
                    self.release(now);
                    let _ = reply.send(());
                    is_abandoned = false;
                }
            }
        }
        if self.until.is_some() {
            let reason = if self.until.is_some_and(|until| until <= now) {
                Some(LostReason::Watchdog)
            } else if self.releases != releases() {
                Some(LostReason::Released)
            } else {
                None
            };
            if let Some(reason) = reason {
                self.release(now);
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
        }
    }

    /// Whether to swallow an event.
    fn take(&mut self, message: u32, event: &MSLLHOOKSTRUCT) -> bool {
        // Macros go on.
        if event.dwExtraInfo == INJECTED_MARKER {
            return false;
        }
        let is_menu = self.until.is_some();
        if let Some((button, pressed)) = button_of(message, event.mouseData) {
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
        // The turn is in the high word, with a sign.
        let turn = f64::from((event.mouseData >> 16) as u16 as i16) / NOTCH;
        let event = match message {
            WM_MOUSEMOVE => {
                let to = Point::new(event.pt.x.into(), event.pt.y.into());
                let by = cursor().map_or(Point::ZERO, |from| to - from);
                (by != Point::ZERO).then_some(PointerEvent::Moved(by))
            }
            // Away from the user is positive for Windows, and to the right.
            WM_MOUSEWHEEL => Some(PointerEvent::Scrolled { dx: 0.0, dy: -turn }),
            WM_MOUSEHWHEEL => Some(PointerEvent::Scrolled { dx: turn, dy: 0.0 }),
            _ => return false,
        };
        if let Some(event) = event {
            let _ = self.events.send(event.now());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> (State, Receiver<TimedEvent>) {
        let (events, receiver) = flume::unbounded();
        let state = State {
            events,
            orders: flume::unbounded().1,
            until: Some(Instant::now() + Duration::from_secs(9)),
            pressed: BTreeSet::new(),
            let_go: None,
            releases: releases(),
        };
        (state, receiver)
    }

    fn event(data: u32) -> MSLLHOOKSTRUCT {
        MSLLHOOKSTRUCT {
            pt: POINT { x: 0, y: 0 },
            mouseData: data,
            flags: 0,
            time: 0,
            dwExtraInfo: 0,
        }
    }

    #[test]
    fn a_menu_swallows_and_its_clicks_leave_no_trace() {
        let (mut state, events) = state();
        assert!(state.take(WM_MOUSEWHEEL, &event((-60i32 as u32) << 16)));
        assert_eq!(
            events.try_recv().map(|it| it.event),
            Ok(PointerEvent::Scrolled { dx: 0.0, dy: 0.5 })
        );
        assert!(state.take(WM_LBUTTONDOWN, &event(0)));
        // It was down before the menu.
        assert!(!state.take(WM_RBUTTONUP, &event(0)));
        state.release(Instant::now());
        assert!(!state.take(WM_MOUSEWHEEL, &event(120 << 16)));
        assert!(!state.take(WM_RBUTTONDOWN, &event(0)));
        assert!(state.take(WM_LBUTTONUP, &event(0)));
        assert!(!state.take(WM_LBUTTONUP, &event(0)));
        assert_eq!(events.drain().count(), 2);
    }

    #[test]
    fn simulated_input_passes() {
        let (mut state, _events) = state();
        let mut click = event(0);
        click.dwExtraInfo = INJECTED_MARKER;
        assert!(!state.take(WM_LBUTTONDOWN, &click));
    }
}
