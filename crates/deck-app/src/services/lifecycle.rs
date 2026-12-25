//! Ending the services in the reverse of the order they started in.

use super::state::{ServiceId, lock};
use deck_core::flume;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a service gets to end, unless it says otherwise.
pub(crate) const STOP_LIMIT: Duration = Duration::from_secs(5);

struct Step {
    service: ServiceId,
    limit: Duration,
    stop: Box<dyn FnOnce() + Send>,
}

#[derive(Default)]
enum Steps {
    #[default]
    Closed,
    Open(Vec<Step>),
}

/// How a service ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped {
    /// Which one.
    pub service: ServiceId,
    /// Whether it ended within its time. If not, it was left behind, for the system to clean up.
    pub in_time: bool,
}

/// What has to be undone when the application quits. Clones share it.
#[derive(Clone)]
pub(crate) struct Lifecycle(Arc<Mutex<Steps>>);

impl Default for Lifecycle {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Steps::Open(Vec::new()))))
    }
}

impl Lifecycle {
    /// Runs `stop` at the end, before everything that was added earlier. When the end has already
    /// come (the service took long to start), it runs at once.
    pub fn on_stop(
        &self,
        service: ServiceId,
        limit: Duration,
        stop: impl FnOnce() + Send + 'static,
    ) {
        let step = Step {
            service,
            limit,
            stop: Box::new(stop),
        };
        {
            let mut steps = lock(&self.0);
            if let Steps::Open(steps) = &mut *steps {
                steps.push(step);
                return;
            }
        }
        run(step);
    }

    pub fn is_stopping(&self) -> bool {
        matches!(*lock(&self.0), Steps::Closed)
    }

    /// Ends everything and says how it went. Blocks; the second call finds nothing to do.
    pub fn stop(&self) -> Vec<Stopped> {
        let steps = std::mem::take(&mut *lock(&self.0));
        match steps {
            Steps::Open(steps) => steps.into_iter().rev().map(run).collect(),
            Steps::Closed => Vec::new(),
        }
    }
}

/// Runs the step on a thread of its own, so that one that hangs cannot keep the process alive.
fn run(step: Step) -> Stopped {
    let Step {
        service,
        limit,
        stop,
    } = step;
    let started = Instant::now();
    let (done, ended) = flume::bounded::<()>(1);
    let spawned = std::thread::Builder::new()
        .name(format!("stop {service:?}").to_lowercase())
        .spawn(move || {
            // Dropped, and so reported, even when the step panics.
            let _done = done;
            stop();
        });
    let in_time = match spawned {
        Ok(_) => !matches!(
            ended.recv_timeout(limit),
            Err(flume::RecvTimeoutError::Timeout)
        ),
        Err(error) => {
            log::error!("{service} could not be stopped: {error}");
            false
        }
    };
    let took = started.elapsed().as_millis();
    if in_time {
        log::info!("{service} stopped in {took} ms");
    } else {
        log::error!("{service} did not stop within {took} ms");
    }
    Stopped { service, in_time }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_in_reverse_and_only_once() {
        let lifecycle = Lifecycle::default();
        let order = Arc::new(Mutex::new(Vec::new()));
        for service in [ServiceId::Routing, ServiceId::Audio, ServiceId::Shortcuts] {
            let order = order.clone();
            lifecycle.on_stop(service, STOP_LIMIT, move || lock(&order).push(service));
        }
        assert!(!lifecycle.is_stopping());
        let stopped = lifecycle.stop();
        assert!(stopped.iter().all(|stopped| stopped.in_time));
        let expected = [ServiceId::Shortcuts, ServiceId::Audio, ServiceId::Routing];
        assert_eq!(*lock(&order), expected);
        assert!(lifecycle.stop().is_empty());

        let late = order.clone();
        lifecycle.on_stop(ServiceId::Ai, STOP_LIMIT, move || {
            lock(&late).push(ServiceId::Ai);
        });
        assert_eq!(lock(&order).last(), Some(&ServiceId::Ai));
    }

    #[test]
    fn neither_a_hang_nor_a_panic_stops_the_rest() {
        let lifecycle = Lifecycle::default();
        let (ran, runs) = flume::unbounded();
        lifecycle.on_stop(ServiceId::Audio, STOP_LIMIT, move || {
            let _ = ran.send(());
        });
        lifecycle.on_stop(ServiceId::Recorder, STOP_LIMIT, || panic!("on purpose"));
        lifecycle.on_stop(ServiceId::Macros, Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_secs(2));
        });
        let stopped = lifecycle.stop();
        assert_eq!(
            stopped.iter().map(|s| s.in_time).collect::<Vec<_>>(),
            [false, true, true]
        );
        assert_eq!(runs.len(), 1);
    }
}
