//! The lock screen and the password fields of macOS. Not run on this OS yet; it only passed the compiler.
//!
//! - The session's dictionary says whether the screen is locked and whether the session is in front. The
//!   key for the lock is not documented, but has been there for many versions. Secure input is on there
//!   as well.
//! - Password fields turn on secure input, with which macOS keeps their keys from everybody. Another app
//!   can leave it on by mistake: then nothing is read, and the status says that an app protects the
//!   keyboard.
//! - As a second look, the focused element is asked whether it is a field for passwords.

use super::{Guard, Reporter};
use crate::Setup;
use crate::macos::*;
use flume::{Receiver, Sender};
use parking_lot::Mutex;
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// How often the lock screen is looked at, in seconds. No signal of it comes to a thread like this.
const LOOK: f64 = 1.0;
/// How long an app may take to answer about its field, in seconds.
const PATIENCE: f32 = 1.0;
/// How long macOS may take to set up the news about sleep.
const START: Duration = Duration::from_secs(5);

const CAN_SLEEP: u32 = 0xe000_0270;
const WILL_SLEEP: u32 = 0xe000_0280;
const HAS_POWERED_ON: u32 = 0xe000_0300;

/// Answers of an app that has nothing to say about its field.
const NO_SUCH_THING: [i32; 3] = [-25205, -25208, -25212];

#[derive(Default)]
pub(super) struct SessionLock(Option<Running>);

struct Running {
    locks: Arc<Locks>,
    alarm: Alarm,
    /// The thread ends when it gets something here and the other end of that is dropped.
    stop: Sender<Receiver<()>>,
    listener: JoinHandle<()>,
    questions: Sender<u64>,
}

struct Locks {
    state: Mutex<State>,
    reporter: Reporter,
}

#[derive(Default)]
struct State {
    locked: Option<bool>,
    sleeps: bool,
}

impl Locks {
    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock();
        change(&mut state);
        // Within the lock, so that the reports have the right order.
        self.reporter.locked(match state.sleeps {
            true => Some(true),
            false => state.locked,
        });
    }

    fn look(&self) {
        let locked = is_locked();
        self.change(|state| state.locked = locked);
    }
}

impl Guard for SessionLock {
    fn access(&self) -> Result<(), Setup> {
        Ok(())
    }

    fn tells_fields(&self) -> bool {
        true
    }

    fn start(&mut self, reporter: Reporter) -> Result<(), Setup> {
        let refused = |error: std::io::Error| Setup::from_error(&error);
        self.stop();
        let locks = Arc::new(Locks {
            state: Mutex::default(),
            reporter: reporter.clone(),
        });
        let (stop, stopped) = flume::bounded(1);
        let (ready, started) = flume::bounded(1);
        let of_thread = locks.clone();
        let listener = std::thread::Builder::new()
            .name("typing-lock".into())
            .spawn(move || listen(&of_thread, &stopped, &ready))
            .map_err(refused)?;
        // Without the news about sleep, what was typed could get into the image of a hibernation.
        let alarm = started
            .recv_timeout(START)
            .map_err(|_| Setup::LockUnknown)?;
        let (questions, asked) = flume::unbounded();
        self.0 = Some(Running {
            locks,
            alarm,
            stop,
            listener,
            questions,
        });
        std::thread::Builder::new()
            .name("typing-field".into())
            .spawn(move || answer(&asked, &reporter))
            .map_err(refused)?;
        self.refresh();
        Ok(())
    }

    fn refresh(&mut self) {
        if let Some(running) = &self.0 {
            running.locks.look();
        }
    }

    fn ask_field(&mut self, ticket: u64) {
        if let Some(running) = &self.0 {
            // This one is quick, and needs no app to answer.
            if is_secure() {
                running.locks.reporter.field(ticket, Some(true));
            } else {
                let _ = running.questions.send(ticket);
            }
        }
    }

    fn stop(&mut self) {
        if let Some(running) = self.0.take() {
            let (is_awake, waits) = flume::bounded(0);
            if running.stop.send(waits).is_ok() {
                // SAFETY: the thread keeps its run loop until `is_awake` is dropped.
                unsafe { running.alarm.ring() };
            }
            drop(is_awake);
            let _ = running.listener.join();
        }
    }
}

fn is_secure() -> bool {
    // SAFETY: takes nothing and only answers.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// Whether the screen is locked or another session is in front. `None` if macOS does not say.
fn is_locked() -> Option<bool> {
    // SAFETY: the result is ours, and a dictionary with text as keys.
    unsafe {
        let session = Owned::new(CGSessionCopyCurrentDictionary())?;
        // It is only there while the screen is locked.
        let is_locked = session.flag(c"CGSSessionScreenIsLocked").unwrap_or(false);
        let is_in_front = session.flag(c"kCGSSessionOnConsoleKey")?;
        Some(is_locked || !is_in_front)
    }
}

/// What the news about sleep need.
struct Power {
    locks: Arc<Locks>,
    root: u32,
}

thread_local! {
    static POWER: RefCell<Option<Power>> = const { RefCell::new(None) };
}

/// The thread that looks at the session and hears of sleep.
fn listen(locks: &Arc<Locks>, stopped: &Receiver<Receiver<()>>, ready: &Sender<Alarm>) {
    let Some(run_loop) = RunLoop::new() else {
        return;
    };
    let mut port = null_mut();
    let mut notifier = 0;
    // SAFETY: both places are valid for writes. The callback uses no context.
    let root =
        unsafe { IORegisterForSystemPower(null_mut(), &raw mut port, on_power, &raw mut notifier) };
    if root == 0 {
        return;
    }
    POWER.set(Some(Power {
        locks: locks.clone(),
        root,
    }));
    // SAFETY: the source belongs to the port, which is destroyed below, after the last wait.
    unsafe { run_loop.add(IONotificationPortGetRunLoopSource(port)) };
    let _ = ready.send(run_loop.alarm());
    loop {
        run_loop.wait(LOOK);
        match stopped.try_recv() {
            Ok(waits) => {
                let _ = waits.recv();
                break;
            }
            Err(flume::TryRecvError::Disconnected) => break,
            Err(flume::TryRecvError::Empty) => locks.look(),
        }
    }
    POWER.set(None);
    // SAFETY: all of them are from the call above, and given back once.
    unsafe {
        IODeregisterForSystemPower(&raw mut notifier);
        IOServiceClose(root);
        IONotificationPortDestroy(port);
    }
}

unsafe extern "C" fn on_power(
    _context: *mut c_void,
    _service: u32,
    message: u32,
    argument: *mut c_void,
) {
    POWER.with_borrow(|power| {
        let Some(power) = power else { return };
        match message {
            WILL_SLEEP => {
                power.locks.change(|state| state.sleeps = true);
                power.locks.reporter.wait_until_forgotten();
            }
            HAS_POWERED_ON => power.locks.change(|state| state.sleeps = false),
            _ => {}
        }
        if message == WILL_SLEEP || message == CAN_SLEEP {
            // macOS waits for this. What was typed has been wiped above.
            // SAFETY: the port that the message came from, and its own number.
            unsafe { IOAllowPowerChange(power.root, argument as isize) };
        }
    });
}

/// The thread that asks apps about their fields. It may have to wait for one that hangs.
fn answer(questions: &Receiver<u64>, reporter: &Reporter) {
    while let Ok(ticket) = questions.recv() {
        // Only the last question matters.
        let ticket = questions.try_iter().last().unwrap_or(ticket);
        reporter.field(ticket, is_password());
    }
}

/// Whether the focused element is a field for passwords. `None` if the app does not answer.
fn is_password() -> Option<bool> {
    let copy = |element: &Owned, name| -> Result<Owned, Option<bool>> {
        let name = Owned::text(name).ok_or(None)?;
        let mut value = std::ptr::null();
        // SAFETY: valid objects, and a place for the result, which is ours.
        let (error, value) = unsafe {
            let error = AXUIElementCopyAttributeValue(element.get(), name.get(), &raw mut value);
            (error, Owned::new(value))
        };
        match (error, value) {
            (0, Some(value)) => Ok(value),
            (error, _) if NO_SUCH_THING.contains(&error) => Err(Some(false)),
            _ => Err(None),
        }
    };
    let ask = || -> Result<bool, Option<bool>> {
        // SAFETY: the result is ours.
        let system = unsafe { Owned::new(AXUIElementCreateSystemWide()) }.ok_or(None)?;
        // SAFETY: a valid element. For this one it sets the time for all apps.
        unsafe { AXUIElementSetMessagingTimeout(system.get(), PATIENCE) };
        let element = copy(&system, c"AXFocusedUIElement")?;
        let kind = copy(&element, c"AXSubrole")?;
        let secure = Owned::text(c"AXSecureTextField").ok_or(None)?;
        Ok(kind.is(&secure))
    };
    match ask() {
        Ok(is_password) => Some(is_password || is_secure()),
        Err(answer) => answer.map(|is_password| is_password || is_secure()),
    }
}
