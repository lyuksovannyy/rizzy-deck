//! The thread of a backend and the orders it gets, for the two backends that wait with `poll`.

use super::sys::{self, Waker};
use crate::BackendKind;
use crate::hub::{Hub, Observe};
use crate::router::{BackendState, Binding};
use parking_lot::Mutex;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread::JoinHandle;

#[derive(Default)]
struct Orders {
    stop: bool,
    /// The thread gave up and reads no more orders.
    ended: bool,
    /// Taken by the thread when they are new.
    bindings: Option<Vec<Binding>>,
    observe: Observe,
}

struct Running {
    waker: Waker,
    orders: Arc<Mutex<Orders>>,
    thread: JoinHandle<()>,
}

/// The backend's side. The thread starts with the first binding or observation, and again if it
/// had to give up.
pub struct Worker {
    hub: Arc<Hub>,
    kind: BackendKind,
    name: &'static str,
    run: Arc<dyn Fn(Mailbox) + Send + Sync>,
    running: Option<Running>,
    /// For a new thread.
    bindings: Vec<Binding>,
}

impl Worker {
    pub fn new(
        hub: &Arc<Hub>,
        kind: BackendKind,
        name: &'static str,
        run: impl Fn(Mailbox) + Send + Sync + 'static,
    ) -> Self {
        Self {
            hub: Arc::clone(hub),
            kind,
            name,
            run: Arc::new(run),
            running: None,
            bindings: Vec::new(),
        }
    }

    pub fn apply(&mut self, bindings: Vec<Binding>) -> Result<(), String> {
        self.bindings.clone_from(&bindings);
        if self.running.is_none() && bindings.is_empty() {
            return Ok(());
        }
        self.order(|orders| orders.bindings = Some(bindings))
    }

    pub fn observe(&mut self, observe: Observe) -> Result<(), String> {
        if self.running.is_none() && !observe.all {
            return Ok(());
        }
        self.order(|orders| orders.observe = observe)
    }

    fn order(&mut self, change: impl FnOnce(&mut Orders)) -> Result<(), String> {
        if let Some(running) = &self.running {
            let mut orders = running.orders.lock();
            if !orders.ended && !running.thread.is_finished() {
                change(&mut orders);
                drop(orders);
                running.waker.wake();
                return Ok(());
            }
        }
        self.running = None;
        let running = self
            .start(change)
            .map_err(|error| format!("Its thread cannot be started: {error}."))?;
        self.running = Some(running);
        Ok(())
    }

    fn start(&self, change: impl FnOnce(&mut Orders)) -> std::io::Result<Running> {
        let (waker, wake) = Waker::new()?;
        let mut orders = Orders {
            bindings: Some(self.bindings.clone()),
            ..Orders::default()
        };
        change(&mut orders);
        let orders = Arc::new(Mutex::new(orders));
        let mailbox = Mailbox {
            hub: Arc::clone(&self.hub),
            kind: self.kind,
            wake,
            orders: Arc::clone(&orders),
        };
        let run = Arc::clone(&self.run);
        let thread = std::thread::Builder::new()
            .name(self.name.to_owned())
            .spawn(move || run(mailbox))?;
        waker.wake();
        Ok(Running {
            waker,
            orders,
            thread,
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.orders.lock().stop = true;
            running.waker.wake();
            let _ = running.thread.join();
        }
    }
}

/// What the thread is to do from now on.
pub struct News {
    /// If they changed.
    pub bindings: Option<Vec<Binding>>,
    pub observe: Observe,
}

/// The thread's side.
pub struct Mailbox {
    hub: Arc<Hub>,
    kind: BackendKind,
    wake: UnixStream,
    orders: Arc<Mutex<Orders>>,
}

impl Mailbox {
    /// Can be read when there are new orders.
    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.wake.as_fd()
    }

    /// The orders. `None` to stop.
    pub fn read(&self) -> Option<News> {
        sys::drain(&self.wake);
        let mut orders = self.orders.lock();
        (!orders.stop).then(|| News {
            bindings: orders.bindings.take(),
            observe: orders.observe,
        })
    }

    /// Says that nothing works any more, so that other backends take over. The thread must end
    /// after this. `why` is a sentence for the user.
    pub fn give_up(&self, mut bindings: Vec<Binding>, why: &str) {
        log::error!("{}: {why}", self.kind);
        let mut observed = true;
        loop {
            if observed {
                self.hub.cannot_observe(self.kind, why);
            }
            for binding in &bindings {
                let state = BackendState::Failed(why.to_owned());
                self.hub.report(self.kind, binding.token, state);
            }
            // Orders that came in meanwhile get the same answer. Later ones start a new thread.
            let mut orders = self.orders.lock();
            let more = orders.bindings.take();
            observed = std::mem::take(&mut orders.observe).all;
            if orders.stop || (more.is_none() && !observed) {
                orders.ended = true;
                return;
            }
            bindings = more.unwrap_or_default();
        }
    }
}

#[cfg(test)]
impl Mailbox {
    /// With these orders waiting in it.
    pub fn with(hub: &Arc<Hub>, kind: BackendKind, news: News) -> Self {
        let (waker, wake) = Waker::new().unwrap();
        waker.wake();
        let orders = Orders {
            bindings: news.bindings,
            observe: news.observe,
            ..Orders::default()
        };
        Self {
            hub: Arc::clone(hub),
            kind,
            wake,
            orders: Arc::new(Mutex::new(orders)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Backend;
    use crate::types::BackendStatus;
    use crate::{BindingState, CaptureOptions, HotkeyError, HotkeySpec};
    use deck_core::shortcut::Shortcut;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const KIND: BackendKind = BackendKind::Evdev;

    struct Dying(Worker);

    impl Backend for Dying {
        fn kind(&self) -> BackendKind {
            KIND
        }
        fn supports(&self, _: Shortcut) -> bool {
            true
        }
        fn apply(&mut self, bindings: Vec<Binding>, _: bool) -> Result<(), String> {
            self.0.apply(bindings)
        }
        fn status(&self) -> BackendStatus {
            unreachable!()
        }
        fn can_observe(&self) -> Result<(), HotkeyError> {
            Ok(())
        }
        fn observe(&mut self, observe: Observe) -> Result<(), String> {
            self.0.observe(observe)
        }
    }

    #[test]
    fn a_thread_that_gave_up_says_so_and_is_replaced() {
        let hub = Arc::new(Hub::new());
        let is_broken = Arc::new(AtomicBool::new(true));
        let broken = Arc::clone(&is_broken);
        let its_hub = Arc::clone(&hub);
        let worker = Worker::new(&hub, KIND, "test", move |mailbox| {
            if broken.load(Ordering::Relaxed) {
                return mailbox.give_up(Vec::new(), "Broken.");
            }
            loop {
                sys::poll(&[mailbox.as_fd()], None).unwrap();
                let Some(news) = mailbox.read() else { return };
                for binding in news.bindings.unwrap_or_default() {
                    its_hub.report(KIND, binding.token, BackendState::Active(None));
                }
            }
        });
        hub.set_backends(vec![Box::new(Dying(worker))]);
        let bind = |id: &str, keys: &str| {
            let spec = HotkeySpec::new(id, keys.parse().unwrap(), "");
            hub.update(false, |router, _| router.insert(spec, vec![KIND]))
                .unwrap();
            assert!(hub.wait_settled(Duration::from_secs(5)));
        };
        for round in 0..50 {
            bind("a", if round % 2 == 0 { "F9" } else { "F10" });
            let status = &hub.status_of_bindings()[0];
            assert_eq!(status.state, BindingState::Failed);
            assert_eq!(status.reason, "Broken.");
        }
        let options = CaptureOptions::new(Duration::MAX);
        let error = HotkeyError::System("Broken".to_owned());
        assert_eq!(hub.capture(options, |_| ()), Err(error));

        // The new thread gets the old bindings as well.
        is_broken.store(false, Ordering::Relaxed);
        bind("b", "F11");
        let changes = hub.changes();
        while hub.status_of_bindings()[0].state != BindingState::Active {
            changes.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        hub.close();
    }
}
