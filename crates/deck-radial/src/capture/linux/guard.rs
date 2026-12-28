//! The thread that ends a grab when nobody else does, and the signals that end a process.

use super::desk::Desk;
use super::hardware::{GrabHandle, Removal};
use crate::capture::release_all;
use parking_lot::{Condvar, Mutex};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How often it looks.
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// The reading thread comes around at least five times a second.
const STUCK_AFTER: Duration = Duration::from_secs(1);
/// The reading thread keeps the time itself. This is for when it does not.
const OVERTIME: Duration = Duration::from_millis(500);
/// How long the reading thread may keep the desktop's side of a mouse from the guard. It only ever
/// needs it for a few milliseconds.
const DESK_WITHIN: Duration = Duration::from_millis(200);

/// Everything that has to be undone.
pub struct Guard {
    state: Mutex<State>,
    changed: Condvar,
    start: Instant,
    /// Milliseconds after `start` when the reading thread was last seen.
    beat: AtomicU64,
    /// It was used. Nothing may be grabbed any more. Set before the first mouse is let go, so what
    /// was read before a look at this was read from a grabbed mouse.
    is_tripped: AtomicBool,
}

struct Grabbed {
    id: u32,
    handle: Box<dyn GrabHandle>,
    desk: Arc<Mutex<Desk>>,
}

#[derive(Default)]
struct State {
    grabbed: Vec<Grabbed>,
    mirrors: Vec<(u32, Box<dyn Removal>)>,
    /// When the capture has to be over.
    deadline: Option<Instant>,
    is_over: bool,
}

impl Guard {
    /// Starts the thread. It ends with [`finish`](Self::finish), or when it had to act.
    pub fn start() -> io::Result<Arc<Self>> {
        let guard = Arc::new(Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            start: Instant::now(),
            beat: AtomicU64::new(0),
            is_tripped: AtomicBool::new(false),
        });
        let its = Arc::clone(&guard);
        std::thread::Builder::new()
            .name("radial-guard".to_owned())
            .spawn(move || its.watch())?;
        Ok(guard)
    }

    fn watch(&self) {
        let mut state = self.state.lock();
        while !state.is_over && !self.is_tripped() {
            self.changed.wait_for(&mut state, LOOK_EVERY);
            let beat = Duration::from_millis(self.beat.load(Ordering::Relaxed));
            let has_grabs = !state.grabbed.is_empty();
            if has_grabs && self.start.elapsed().saturating_sub(beat) > STUCK_AFTER {
                self.let_go_of_all(&mut state, "the thread that reads the mice is stuck");
            } else if (state.deadline).is_some_and(|it| it + OVERTIME < Instant::now()) {
                self.let_go_of_all(&mut state, "a menu had the mouse for too long");
            }
        }
    }

    /// Says that the reading thread is alive.
    pub fn beat(&self) {
        let now = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.beat.store(now, Ordering::Relaxed);
    }

    pub fn set_deadline(&self, deadline: Option<Instant>) {
        self.state.lock().deadline = deadline;
    }

    /// Grabs a device, unless the guard had to act.
    pub fn grab(
        &self,
        id: u32,
        handle: Box<dyn GrabHandle>,
        desk: Arc<Mutex<Desk>>,
    ) -> io::Result<()> {
        let mut state = self.state.lock();
        if self.is_tripped() {
            return Err(io::Error::other("the guard has let go of the mice"));
        }
        handle.grab(true)?;
        state.grabbed.push(Grabbed { id, handle, desk });
        Ok(())
    }

    /// Gives a device back, if it is grabbed.
    pub fn ungrab(&self, id: u32) {
        let mut state = self.state.lock();
        let grabbed: Vec<_> = (state.grabbed).extract_if(.., |it| it.id == id).collect();
        // The kernel takes its time, and the other mice do not have to wait for this one.
        drop(state);
        for grabbed in grabbed {
            let_go(&*grabbed.handle);
        }
    }

    /// Remembers a virtual mouse, whose buttons go up when it is removed.
    pub fn add_mirror(&self, id: u32, removal: Box<dyn Removal>) {
        self.state.lock().mirrors.push((id, removal));
    }

    pub fn remove_mirror(&self, id: u32) {
        let mut state = self.state.lock();
        for (_, removal) in state.mirrors.extract_if(.., |(its, _)| *its == id) {
            removal.remove();
        }
    }

    /// Ends every grab now.
    pub fn trip(&self, why: &str) {
        self.let_go_of_all(&mut self.state.lock(), why);
        self.changed.notify_all();
    }

    pub fn is_tripped(&self) -> bool {
        self.is_tripped.load(Ordering::SeqCst)
    }

    /// Ends the thread.
    pub fn finish(&self) {
        self.state.lock().is_over = true;
        self.changed.notify_all();
    }

    fn let_go_of_all(&self, state: &mut State, why: &str) {
        if self.is_tripped.swap(true, Ordering::SeqCst) {
            return;
        }
        for grabbed in &state.grabbed {
            let_go(&*grabbed.handle);
        }
        for (_, removal) in state.mirrors.drain(..) {
            removal.remove();
        }
        // Now that every mouse is free, there is time for buttons that went up without the desktop.
        for grabbed in state.grabbed.drain(..) {
            let settled = match grabbed.desk.try_lock_for(DESK_WITHIN) {
                Some(mut desk) => desk.settle(|| grabbed.handle.buttons()),
                None => Err(io::ErrorKind::TimedOut.into()),
            };
            if let Err(error) = settled {
                log::warn!("a button may be stuck until it is pressed again: {error}");
            }
        }
        log::error!("gave the mice back to the desktop: {why}");
    }
}

fn let_go(handle: &dyn GrabHandle) {
    if let Err(error) = handle.grab(false)
        // An unplugged mouse needs nothing.
        && error.raw_os_error() != Some(libc::ENODEV)
    {
        log::error!("cannot let go of a mouse: {error}");
    }
}

/// Makes signals that end the process call [`release_all`], if the app handles them.
///
/// Without a handler the process ends at once, and the grabs with it, so there is nothing to do;
/// a handler of ours would even keep it from ending. With one, the app may take its time to save
/// things. Then this one is added to it. Called for every capture, as the app may set its handlers
/// late.
pub fn watch_signals() {
    static WATCHED: Mutex<Vec<libc::c_int>> = Mutex::new(Vec::new());
    let mut watched = WATCHED.lock();
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
        if watched.contains(&signal) || !is_handled(signal) {
            continue;
        }
        // SAFETY: the action only adds to an atomic number, which a signal handler may do. The
        // handler that is there keeps being called.
        let result = unsafe { signal_hook_registry::register(signal, release_all) };
        match result {
            Ok(_) => watched.push(signal),
            Err(error) => log::debug!("cannot watch signal {signal}: {error}"),
        }
    }
}

/// Whether the process has a handler of its own for a signal.
fn is_handled(signal: libc::c_int) -> bool {
    // SAFETY: an all-zero sigaction is valid, and the call only writes the current one into it.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &raw mut current) == 0
            && current.sa_sigaction != libc::SIG_DFL
            && current.sa_sigaction != libc::SIG_IGN
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::linux::hardware::Hardware as _;

    #[test]
    fn signals_are_left_alone_unless_the_app_handles_them() {
        // Nobody else in the tests uses this one.
        let signal = libc::SIGUSR2;
        assert!(!is_handled(signal));
        // SAFETY: the action does nothing.
        unsafe { signal_hook_registry::register(signal, || {}) }.unwrap();
        assert!(is_handled(signal));
    }

    /// Counts what is done to it.
    #[derive(Clone, Default)]
    struct Handle(Arc<Mutex<Vec<bool>>>);

    /// The desktop's side of a mouse without buttons.
    fn desk() -> Arc<Mutex<Desk>> {
        let kernel = super::super::tests::Kernel::new();
        kernel.plug("Mouse");
        let path = std::path::Path::new("/fake/event0");
        let witness = kernel.open(path).unwrap();
        let desk = Desk::new(witness, path, &mut kernel.hidden().lock());
        Arc::new(Mutex::new(desk.unwrap()))
    }

    impl GrabHandle for Handle {
        fn grab(&self, on: bool) -> io::Result<()> {
            self.0.lock().push(on);
            Ok(())
        }

        fn buttons(&self) -> io::Result<std::collections::BTreeSet<u16>> {
            Ok(Default::default())
        }
    }

    impl Removal for Handle {
        fn remove(&self) {
            self.0.lock().push(false);
        }
    }

    #[test]
    fn a_silent_reader_trips_the_guard() {
        let guard = Guard::start().unwrap();
        let (mouse, mirror) = (Handle::default(), Handle::default());
        guard.beat();
        guard.grab(1, Box::new(mouse.clone()), desk()).unwrap();
        guard.add_mirror(1, Box::new(mirror.clone()));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!guard.is_tripped());
        std::thread::sleep(Duration::from_millis(1400));
        assert!(guard.is_tripped());
        assert_eq!(*mouse.0.lock(), [true, false]);
        assert_eq!(*mirror.0.lock(), [false]);
        // It does not get another one.
        let next = Handle::default();
        assert!(guard.grab(2, Box::new(next.clone()), desk()).is_err());
        assert!(next.0.lock().is_empty());
        // Nothing is let go of twice.
        guard.ungrab(1);
        guard.remove_mirror(1);
        guard.trip("again");
        assert_eq!((mouse.0.lock().len(), mirror.0.lock().len()), (2, 1));
    }

    #[test]
    fn a_passed_deadline_trips_the_guard() {
        let guard = Guard::start().unwrap();
        let mouse = Handle::default();
        guard.grab(1, Box::new(mouse.clone()), desk()).unwrap();
        guard.set_deadline(Some(Instant::now()));
        std::thread::sleep(Duration::from_millis(1100));
        assert!(guard.is_tripped());
        assert_eq!(*mouse.0.lock(), [true, false]);
        let guard = Guard::start().unwrap();
        guard.set_deadline(Some(Instant::now()));
        guard.set_deadline(None);
        guard.finish();
        std::thread::sleep(Duration::from_millis(900));
        assert!(!guard.is_tripped());
    }
}
