//! The sources of rates without a network, and a clock, for tests and examples. The fixtures have the shape
//! that the sources answered with on 27 December 2026, with made-up numbers.

use super::{Clock, Fetch, FetchError, Source};
use crate::services::state::lock;
use deck_math::DateTime;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

pub(super) const FRANKFURTER: &str = include_str!("fixtures/frankfurter.json");
pub(super) const EXCHANGE_RATE_API: &str = include_str!("fixtures/exchangerate-api.json");
pub(super) const COIN_LORE: &str = include_str!("fixtures/coinlore.json");
pub(super) const ECB: &str = include_str!("fixtures/ecb.xml");

/// 27 December 2026, 16:00 UTC.
pub(super) const NOW: i64 = 1_798_387_200;

/// The source that is asked first.
#[cfg(test)]
pub(in crate::services) const FIRST: Source = Source::Frankfurter;

/// A clock that tests move, in a zone an hour ahead of UTC.
pub struct TestClock(AtomicI64);

impl TestClock {
    /// It stands still at [`NOW`].
    pub fn new() -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(NOW)))
    }

    /// Lets time pass.
    pub fn wait(&self, seconds: u64) {
        self.0.fetch_add(seconds as i64, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(super) fn set_back(&self, seconds: i64) {
        self.0.fetch_sub(seconds, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn unix_time(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    fn local(&self, unix_time: i64) -> Option<DateTime> {
        DateTime::from_seconds(unix_time + 3600)
    }
}

/// Answers like the sources do, except those that are down, and counts.
#[derive(Default)]
pub struct World {
    down: Mutex<HashMap<Source, FetchError>>,
    asked: Mutex<Vec<Source>>,
    others: AtomicUsize,
    /// Whether answers wait, and what wakes them.
    held: Mutex<bool>,
    let_go: Condvar,
}

impl World {
    #[cfg(test)]
    pub(in crate::services) fn offline() -> Self {
        let world = Self::default();
        world.go_offline();
        world
    }

    /// No source can be reached from now on.
    pub fn go_offline(&self) {
        for source in Source::ALL {
            self.fail(source);
        }
    }

    /// The source that is asked first for money cannot be reached from now on, so that the next one is, whose
    /// name has to stand beside its rates.
    pub fn lose_the_first(&self) {
        self.fail(Source::Frankfurter);
    }

    /// Everything can be reached again.
    pub fn mend(&self) {
        lock(&self.down).clear();
    }

    /// Lets answers wait until this is called with `false`.
    pub fn hold(&self, is_held: bool) {
        *lock(&self.held) = is_held;
        self.let_go.notify_all();
    }

    /// Whether a request has come that was not counted yet.
    #[cfg(test)]
    pub(in crate::services) fn is_waiting(&self) -> bool {
        !lock(&self.asked).is_empty()
    }

    /// How many requests there were since the last call.
    pub fn count(&self) -> usize {
        self.asked().len()
    }

    pub(in crate::services) fn fail(&self, source: Source) {
        self.fail_with(source, FetchError::Request("no route to host".into()));
    }

    pub(super) fn fail_with(&self, source: Source, error: FetchError) {
        lock(&self.down).insert(source, error);
    }

    /// The sources that were asked since the last call, in an order that does not depend on threads.
    pub(in crate::services) fn asked(&self) -> Vec<Source> {
        assert_eq!(self.others.load(Ordering::SeqCst), 0, "another address");
        let mut asked = std::mem::take(&mut *lock(&self.asked));
        asked.sort();
        asked
    }
}

impl Fetch for World {
    fn get(&self, url: &str) -> Result<String, FetchError> {
        let Some(source) = Source::ALL.into_iter().find(|s| s.address() == url) else {
            self.others.fetch_add(1, Ordering::SeqCst);
            return Err(FetchError::Request("no such address".into()));
        };
        lock(&self.asked).push(source);
        let mut held = lock(&self.held);
        while *held {
            held = (self.let_go.wait(held)).unwrap_or_else(PoisonError::into_inner);
        }
        drop(held);
        if let Some(error) = lock(&self.down).get(&source) {
            return Err(error.clone());
        }
        Ok(match source {
            Source::Frankfurter => FRANKFURTER,
            Source::ExchangeRateApi => EXCHANGE_RATE_API,
            Source::Ecb => ECB,
            Source::CoinLore => COIN_LORE,
        }
        .into())
    }
}
