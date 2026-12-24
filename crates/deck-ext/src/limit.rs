//! How often something may happen.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::extension::lock;

/// Allows `max` events in any `window`.
pub(crate) struct RateLimit {
    max: usize,
    window: Duration,
    taken: Mutex<VecDeque<Instant>>,
}

impl RateLimit {
    pub(crate) const fn new(max: usize, window: Duration) -> Self {
        Self {
            max,
            window,
            taken: Mutex::new(VecDeque::new()),
        }
    }

    /// Whether one more may happen at `now`; it counts if so.
    #[must_use]
    pub(crate) fn take(&self, now: Instant) -> bool {
        let mut taken = lock(&self.taken);
        while taken
            .front()
            .is_some_and(|at| now.duration_since(*at) >= self.window)
        {
            taken.pop_front();
        }
        let allowed = taken.len() < self.max;
        if allowed {
            taken.push_back(now);
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_allows_so_many_in_any_window() {
        let limit = RateLimit::new(2, Duration::from_secs(10));
        let start = Instant::now();
        let at = |seconds| limit.take(start + Duration::from_secs(seconds));
        assert_eq!(
            [0, 6, 9, 10, 11, 16].map(at),
            [true, true, false, true, false, true]
        );
    }
}
