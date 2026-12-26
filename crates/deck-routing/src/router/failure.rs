//! What did not work, and when to try it again.

use crate::error::RoutingError;
use std::time::{Duration, Instant};

/// How long to wait after the first failure. The time doubles with each further one.
const FIRST_DELAY: Duration = Duration::from_secs(1);
const LONGEST_DELAY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub(super) struct Failure {
    /// What was attempted, as it was reported.
    pub action: String,
    pub error: RoutingError,
    pub tries: u32,
    /// `None` waits for another configuration.
    retry: Option<Instant>,
}

impl Failure {
    /// A failure that follows `earlier` ones of the same thing, given up after `limit` of them.
    pub fn new(action: &str, error: RoutingError, earlier: Option<&Self>, limit: u32) -> Self {
        let tries = earlier.map_or(0, |f| f.tries) + 1;
        let again = is_temporary(&error) && tries < limit;
        Self {
            action: action.to_owned(),
            error,
            tries,
            retry: again.then(|| Instant::now() + delay(tries)),
        }
    }

    /// Whether to leave it alone for now.
    pub fn blocks(&self) -> bool {
        self.retry.is_none_or(|at| at > Instant::now())
    }

    /// When to try again.
    pub fn retry_at(&self) -> Option<Instant> {
        self.retry
    }

    /// Waits again if there was no occasion to try: what it is about is not there now.
    pub fn postpone(&mut self) {
        if !self.blocks() {
            self.retry = Some(Instant::now() + delay(self.tries));
        }
    }

    /// Tries again later, whatever the reason was.
    pub fn keep_trying(&mut self) {
        self.retry = Some(Instant::now() + delay(self.tries));
    }

    /// Tries again at once, whatever the reason was. The same failure is not reported again.
    pub fn retry_now(&mut self) {
        self.retry = Some(Instant::now());
    }

    /// Starts over: the circumstances have changed.
    pub fn reset(&mut self) {
        self.tries = 0;
        self.retry = Some(Instant::now());
    }
}

fn delay(tries: u32) -> Duration {
    let doubled = tries.saturating_sub(1).min(10);
    FIRST_DELAY.saturating_mul(1 << doubled).min(LONGEST_DELAY)
}

/// Whether the same request may work later: the session manager was not ready or the machine busy.
pub(super) fn is_temporary(error: &RoutingError) -> bool {
    is_timeout(error) || matches!(error, RoutingError::Command { .. })
}

/// Whether the audio system does not keep up, so that asking for more only takes longer.
pub(super) fn is_timeout(error: &RoutingError) -> bool {
    matches!(
        error,
        RoutingError::NotApplied(_) | RoutingError::Unavailable(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_and_end() {
        let error = RoutingError::NotApplied("x".into());
        let mut failure = Failure::new("x", error.clone(), None, u32::MAX);
        let delay = |f: &Failure| f.retry_at().unwrap() - Instant::now();
        assert!(failure.blocks() && delay(&failure) <= FIRST_DELAY);
        for _ in 0..40 {
            failure = Failure::new("x", error.clone(), Some(&failure), u32::MAX);
        }
        assert!(delay(&failure) > LONGEST_DELAY / 2 && delay(&failure) <= LONGEST_DELAY);
        failure.reset();
        assert!(!failure.blocks());
        failure.postpone();
        assert!(failure.blocks());
        let first = Failure::new("x", error.clone(), None, 2);
        let last = Failure::new("x", error, Some(&first), 2);
        assert!(last.blocks() && last.retry_at().is_none());
        let lasting = Failure::new("x", RoutingError::Invalid("x".into()), None, u32::MAX);
        assert_eq!(lasting.retry_at(), None);
    }
}
