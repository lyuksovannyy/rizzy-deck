//! The time, which a test can play.

#[cfg(any(test, feature = "testing"))]
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Milliseconds since it was made. Clones are the same clock.
#[derive(Clone)]
pub(crate) enum Clock {
    Real(Instant),
    #[cfg(any(test, feature = "testing"))]
    Played(Arc<Played>),
}

/// Time that stands still until somebody lets it pass.
#[cfg(any(test, feature = "testing"))]
#[derive(Default)]
pub(crate) struct Played {
    now: std::sync::atomic::AtomicU64,
    /// Who has to look at the clock when time passes.
    worker: parking_lot::Mutex<Option<std::thread::Thread>>,
}

impl Clock {
    pub(crate) fn real() -> Self {
        Self::Real(Instant::now())
    }

    pub(crate) fn now(&self) -> u64 {
        match self {
            Self::Real(start) => start.elapsed().as_millis() as u64,
            #[cfg(any(test, feature = "testing"))]
            Self::Played(played) => played.now.load(std::sync::atomic::Ordering::SeqCst),
        }
    }

    /// Lets so many milliseconds pass.
    pub(crate) fn sleep(&self, millis: u64) {
        match self {
            Self::Real(_) => std::thread::sleep(Duration::from_millis(millis)),
            #[cfg(any(test, feature = "testing"))]
            Self::Played(played) => played.advance(millis),
        }
    }

    /// Says that this thread is the worker, which has to look at the clock when a test plays it.
    pub(crate) fn wake_me(&self) {
        match self {
            Self::Real(_) => {}
            #[cfg(any(test, feature = "testing"))]
            Self::Played(played) => *played.worker.lock() = Some(std::thread::current()),
        }
    }

    /// Waits until the worker is woken, or for so many milliseconds. Returns early now and then.
    pub(crate) fn park(&self, millis: Option<u64>) {
        match (self, millis) {
            (_, Some(0)) => {}
            (Self::Real(_), Some(millis)) => {
                std::thread::park_timeout(Duration::from_millis(millis));
            }
            (Self::Real(_), None) => std::thread::park(),
            #[cfg(any(test, feature = "testing"))]
            (Self::Played(_), _) => std::thread::park(),
        }
    }

    /// How long the worker may take to answer.
    pub(crate) fn patience(&self, millis: u64) -> Duration {
        match self {
            Self::Real(_) => Duration::from_millis(millis),
            // The computer that runs the tests may be busy.
            #[cfg(any(test, feature = "testing"))]
            Self::Played(_) => Duration::from_secs(60),
        }
    }
}

#[cfg(any(test, feature = "testing"))]
impl Played {
    pub(crate) fn advance(&self, millis: u64) {
        let order = std::sync::atomic::Ordering::SeqCst;
        self.now.fetch_add(millis, order);
        if let Some(worker) = &*self.worker.lock() {
            worker.unpark();
        }
    }
}
