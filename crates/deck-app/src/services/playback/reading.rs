//! What has files of recordings open, so that all of it ends with the application.

use crate::services::state::lock;
use deck_core::flume::{self, Receiver, RecvTimeoutError, Sender};
use deck_recorder::takes::{Halt, Stopper};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Default)]
struct All {
    is_ended: bool,
    /// How to end each, and what is disconnected once its files are closed.
    open: Vec<(Stopper, Receiver<()>)>,
}

/// Clones share it.
#[derive(Clone, Default)]
pub(super) struct Reading(Arc<Mutex<All>>);

impl Reading {
    /// Adds something that is open. False if everything has ended: then this was told to end, too.
    pub fn add(&self, stopper: Stopper, ended: Receiver<()>) -> bool {
        let mut all = lock(&self.0);
        if all.is_ended {
            stopper.stop();
            return false;
        }
        all.open.retain(|(_, ended)| !ended.is_disconnected());
        all.open.push((stopper, ended));
        true
    }

    /// Before files are read for as long as `halt` lets them. Keep the result until they are closed. `None`
    /// if everything has ended.
    pub fn begin(&self, halt: &Halt) -> Option<Sender<()>> {
        let (reads, ended) = flume::bounded(1);
        let halt = halt.clone();
        self.add(Stopper::new(move || halt.set()), ended)
            .then_some(reads)
    }

    /// Tells everything to end, also what comes later. It does not wait.
    pub fn end(&self) {
        let mut all = lock(&self.0);
        all.is_ended = true;
        for (stopper, _) in &all.open {
            stopper.stop();
        }
    }

    /// Waits until everything that was told to end has closed its files. False if that takes too long.
    pub fn wait(&self, until: Instant) -> bool {
        let open = std::mem::take(&mut lock(&self.0).open);
        // Nobody sends anything.
        let is_over =
            |ended: Receiver<()>| ended.recv_deadline(until) != Err(RecvTimeoutError::Timeout);
        open.into_iter().all(|(_, ended)| is_over(ended))
    }
}
