//! The keyboard and the mouse of macOS, through an event tap that only listens. Not run on this OS yet; it
//! only passed the compiler. What the events mean is tested, see `macos_events.rs`.
//!
//! The tap is made with `kCGEventTapOptionListenOnly`: it gets a copy and cannot change, delay or keep an
//! event. It needs the permission "Accessibility", which the deck needs to press keys anyway, and on
//! some systems "Input Monitoring".
//!
//! macOS stops a tap that is slow, and tells it. It is started again at most three times in a minute,
//! and never if the reader is paused. After that the reader says so and waits for "Check Again".
//!
//! What has to be tried on a Mac: which of the two permissions is asked for, whether secure input keeps
//! the keys of password fields away as documented, and the bits that tell left from right modifiers.

use super::down::Down;
use super::macos_events::{CAPS_LOCK, KINDS, RawEvent, Restarts, modifiers, read};
use super::{Held, Input, KeySource};
use crate::Setup;
use crate::clock::Clock;
use crate::levels::{AltGr, Levels, TableLevels};
use crate::macos::*;
use crate::vault::{Protected, RingWriter};
use deck_core::keys::Key;
use deck_layout::Layout;
use deck_macos::{Access, Permission};
use flume::{Receiver, Sender};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(2);
/// How long the run loop waits without an event, in seconds.
const LOOK: f64 = 60.0;

enum Order {
    Pause(Sender<()>),
    Resume(Sender<()>),
    CatchUp(Sender<()>),
    /// The thread ends once the other end is dropped, when nobody wakes it any more.
    Stop(Receiver<()>),
}

/// The source. Its thread lives from [`KeySource::start`] to [`KeySource::stop`].
#[derive(Default)]
pub(super) struct EventTap {
    thread: Option<Handle>,
    is_reading: bool,
}

struct Handle {
    orders: Sender<Order>,
    alarm: Alarm,
    down: Arc<AtomicUsize>,
    has_given_up: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Handle {
    fn wake(&self) {
        // SAFETY: the run loop exists until the end of `stop` below, which waits for this.
        unsafe { self.alarm.ring() };
    }

    fn ask(&self, order: impl FnOnce(Sender<()>) -> Order) -> bool {
        let (reply, answer) = flume::bounded(1);
        if self.orders.send(order(reply)).is_err() {
            return false;
        }
        self.wake();
        answer.recv_timeout(PATIENCE).is_ok()
    }
}

fn flags() -> u64 {
    // SAFETY: takes a number and only answers.
    unsafe { CGEventSourceFlagsState(kCGEventSourceStateHIDSystemState) }
}

fn is_down(key: Key) -> bool {
    // SAFETY: as above.
    (key.to_macos()).is_some_and(|code| unsafe {
        CGEventSourceKeyState(kCGEventSourceStateHIDSystemState, code)
    })
}

impl KeySource for EventTap {
    fn access(&self) -> Result<(), Setup> {
        match Permission::Accessibility.access() {
            Access::Granted => Ok(()),
            _ => Err(Setup::Accessibility),
        }
    }

    fn request_access(&self) {
        let _ = Permission::Accessibility.request();
    }

    fn start(&mut self, ring: RingWriter) -> Result<(), Setup> {
        self.stop();
        self.access()?;
        let down = Protected::new().map_err(|_| Setup::NoProtectedMemory)?;
        let (count, has_given_up) = (Arc::default(), Arc::default());
        let state = State {
            ring,
            down,
            count: Arc::clone(&count),
            has_given_up: Arc::clone(&has_given_up),
            port: 0,
            is_reading: false,
            restarts: Restarts::default(),
            clock: Clock::real(),
        };
        let (orders, inbox) = flume::unbounded();
        let (ready, started) = flume::bounded(1);
        let thread = std::thread::Builder::new()
            .name("typing-macos".into())
            .spawn(move || run(state, &inbox, &ready))
            .map_err(|error| Setup::from_error(&error))?;
        // If there is no tap, the thread has ended.
        let alarm = started.recv().map_err(|_| Setup::InputMonitoring)?;
        self.thread = Some(Handle {
            orders,
            alarm,
            down: count,
            has_given_up,
            thread,
        });
        Ok(())
    }

    fn pause(&mut self) {
        self.is_reading = false;
        if let Some(thread) = &self.thread
            && !thread.ask(Order::Pause)
        {
            // It does not answer, so nobody knows what it still does.
            self.stop();
        }
    }

    fn resume(&mut self) -> Result<Held, Setup> {
        let is_done = (self.thread.as_ref()).is_some_and(|thread| thread.ask(Order::Resume));
        if !is_done {
            return Err(Setup::InputMonitoring);
        }
        self.is_reading = true;
        let flags = flags();
        Ok(Held {
            modifiers: modifiers(flags),
            caps_lock: Some(flags & CAPS_LOCK != 0),
        })
    }

    fn catch_up(&mut self) {
        if let Some(thread) = &self.thread {
            thread.ask(Order::CatchUp);
        }
    }

    fn stop(&mut self) {
        self.is_reading = false;
        if let Some(thread) = self.thread.take() {
            let (is_awake, waits) = flume::bounded(0);
            if thread.orders.send(Order::Stop(waits)).is_ok() {
                thread.wake();
            }
            drop(is_awake);
            let _ = thread.thread.join();
        }
    }

    fn any_key_down(&self) -> Result<bool, Setup> {
        Ok(match &self.thread {
            // The deck's own keys are not counted there.
            Some(thread) if self.is_reading => thread.down.load(Ordering::SeqCst) > 0,
            _ => Key::all().any(|key| key != Key::CapsLock && is_down(key)),
        })
    }

    fn caps_lock(&self) -> Option<bool> {
        Some(flags() & CAPS_LOCK != 0)
    }

    fn check(&self) -> Result<(), Setup> {
        self.access()
    }

    fn has_given_up(&self) -> bool {
        let thread = self.thread.as_ref();
        thread.is_some_and(|thread| thread.has_given_up.load(Ordering::SeqCst))
    }

    fn levels(&self, layouts: &Arc<[Layout]>) -> Result<Box<dyn Levels>, Setup> {
        Ok(Box::new(TableLevels::new(layouts.clone(), AltGr::Both)))
    }
}

struct State {
    ring: RingWriter,
    down: Protected<Down>,
    count: Arc<AtomicUsize>,
    has_given_up: Arc<AtomicBool>,
    /// The tap's port, as a number, since the thread that has it is still to be started.
    port: usize,
    is_reading: bool,
    restarts: Restarts,
    clock: Clock,
}

thread_local! {
    /// Where the callback finds it. It runs inside the run loop, when nothing else uses it.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state(run: impl FnOnce(&mut State)) {
    STATE.with(|state| {
        if let Ok(mut state) = state.try_borrow_mut()
            && let Some(state) = state.as_mut()
        {
            run(state);
        }
    });
}

/// An open tap on this thread's run loop.
struct Tap {
    port: CFMachPortRef,
    source: CFRunLoopSourceRef,
}

impl Tap {
    /// Paused.
    fn open(run_loop: &RunLoop) -> Option<Self> {
        let events = KINDS.iter().fold(0, |mask, kind| mask | (1 << kind));
        // SAFETY: the callback has the right signature and uses no context. Both objects are checked and
        // released when this is dropped.
        unsafe {
            let port = CGEventTapCreate(
                kCGSessionEventTap,
                kCGTailAppendEventTap,
                kCGEventTapOptionListenOnly,
                events,
                on_event,
                null_mut(),
            );
            if port.is_null() {
                return None;
            }
            // A new tap delivers at once.
            CGEventTapEnable(port, false);
            let source = CFMachPortCreateRunLoopSource(null(), port, 0);
            if source.is_null() {
                CFMachPortInvalidate(port);
                CFRelease(port);
                return None;
            }
            run_loop.add(source);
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

fn run(mut state: State, orders: &Receiver<Order>, ready: &Sender<Alarm>) {
    let Some(run_loop) = RunLoop::new() else {
        return;
    };
    let Some(tap) = Tap::open(&run_loop) else {
        return;
    };
    state.port = tap.port as usize;
    STATE.set(Some(state));
    let _ = ready.send(run_loop.alarm());
    'running: loop {
        run_loop.wait(LOOK);
        for order in orders.try_iter() {
            match order {
                Order::Pause(reply) => {
                    // What still waits in the run loop is thrown away by the callback.
                    with_state(State::pause);
                    let _ = reply.send(());
                }
                Order::Resume(reply) => {
                    with_state(State::resume);
                    let _ = reply.send(());
                }
                Order::CatchUp(reply) => {
                    // Each round works on one event that is there already.
                    for _ in 0..100 {
                        run_loop.wait(0.0);
                    }
                    let _ = reply.send(());
                }
                Order::Stop(waits) => {
                    let _ = waits.recv();
                    break 'running;
                }
            }
        }
        if orders.is_disconnected() {
            break;
        }
    }
    with_state(State::pause);
    drop(tap);
    STATE.set(None);
}

/// It always returns the event as it is. macOS would ignore anything else from a tap that only listens.
unsafe extern "C" fn on_event(
    _proxy: *mut c_void,
    kind: u32,
    event: CGEventRef,
    _context: *mut c_void,
) -> CGEventRef {
    with_state(|state| {
        if kind == kCGEventTapDisabledByTimeout || kind == kCGEventTapDisabledByUserInput {
            state.was_stopped();
        } else if state.is_reading {
            let field = |field| {
                // SAFETY: macOS passes a valid event, which lives during the call.
                unsafe { CGEventGetIntegerValueField(event, field) }
            };
            state.event(RawEvent {
                kind,
                key: field(kCGKeyboardEventKeycode) as u16,
                // SAFETY: as above.
                flags: unsafe { CGEventGetFlags(event) },
                is_repeat: field(kCGKeyboardEventAutorepeat) != 0,
                button: field(kCGMouseEventButtonNumber) as u8,
                mark: field(kCGEventSourceUserData),
                pid: field(kCGEventSourceUnixProcessID),
            });
        }
    });
    event
}

impl State {
    fn enable(&self, on: bool) {
        // SAFETY: the port is valid for as long as this state is used.
        unsafe { CGEventTapEnable(self.port as CFMachPortRef, on) };
    }

    fn pause(&mut self) {
        self.is_reading = false;
        self.enable(false);
        self.down.wipe();
        self.count.store(0, Ordering::SeqCst);
    }

    fn resume(&mut self) {
        self.pause();
        self.is_reading = true;
        for key in Key::all().filter(|key| *key != Key::CapsLock && is_down(*key)) {
            self.down.set(key, true);
        }
        self.count.store(self.down.count(), Ordering::SeqCst);
        self.enable(true);
    }

    /// macOS has stopped the tap, or the reader has paused it, which is told in the same way.
    fn was_stopped(&mut self) {
        if !self.is_reading {
            return;
        }
        if self.restarts.allow(self.clock.now()) {
            self.enable(true);
        } else {
            self.has_given_up.store(true, Ordering::SeqCst);
            self.pause();
        }
        self.ring.push(Input::Lost);
    }

    fn event(&mut self, event: RawEvent) {
        let Some(input) = read(event, std::process::id().into()) else {
            return;
        };
        if let Input::Key {
            code,
            down,
            foreign: false,
            ..
        } = input
            && let Some(key) = code.key()
        {
            self.down.set(key, down);
            self.count.store(self.down.count(), Ordering::SeqCst);
        }
        self.ring.push(input);
    }
}
