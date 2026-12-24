//! When to send the next frame.

use std::time::{Duration, Instant};

/// Deadlines at a steady rate.
///
/// Each one is computed from the start, not from the last one, so neither rounding (a sixtieth of a
/// second is not a whole number of nanoseconds) nor late wakeups add up. After a stall the missed
/// deadlines are skipped instead of being made up for in a burst.
#[derive(Debug, Clone)]
pub struct Pacer {
    start: Instant,
    fps: u32,
    tick: u64,
}

impl Pacer {
    /// The first deadline is `start` itself. A rate of zero counts as one.
    pub fn new(fps: u32, start: Instant) -> Self {
        Self {
            start,
            fps: fps.max(1),
            tick: 0,
        }
    }

    /// The time between two frames, rounded down.
    pub fn interval(&self) -> Duration {
        Duration::from_secs(1) / self.fps
    }

    /// When the next frame is due.
    pub fn deadline(&self) -> Instant {
        let fps = u64::from(self.fps);
        let nanos = self.tick % fps * 1_000_000_000 / fps;
        self.start + Duration::from_secs(self.tick / fps) + Duration::from_nanos(nanos)
    }

    /// Moves on to the first deadline after `now` and returns how many were skipped.
    pub fn advance(&mut self, now: Instant) -> u64 {
        let before = self.tick;
        self.tick += 1;
        if self.deadline() <= now {
            let late = now - self.start;
            let fps = u128::from(self.fps);
            self.tick = (late.as_nanos() * fps / 1_000_000_000) as u64 + 1;
            // Rounding of the deadline can leave it exactly at `now`.
            if self.deadline() <= now {
                self.tick += 1;
            }
        }
        self.tick - before - 1
    }

    /// Moves all deadlines from now on by this much.
    pub fn delay(&mut self, by: Duration) {
        self.start += by;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_drift() {
        let start = Instant::now();
        for fps in [24, 30, 60, 144] {
            let mut pacer = Pacer::new(fps, start);
            for _ in 0..u64::from(fps) * 3600 {
                let now = pacer.deadline();
                assert_eq!(pacer.advance(now), 0);
            }
            assert_eq!(pacer.deadline() - start, Duration::from_secs(3600), "{fps}");
        }
    }

    #[test]
    fn late_wakeups_keep_the_grid() {
        let start = Instant::now();
        let mut pacer = Pacer::new(50, start);
        for tick in 1..100u32 {
            // Up to 19 ms late.
            let now = pacer.deadline() + Duration::from_millis(u64::from(tick % 20));
            assert_eq!(pacer.advance(now), 0);
            assert_eq!(pacer.deadline(), start + Duration::from_millis(20) * tick);
        }
    }

    #[test]
    fn a_delay_moves_the_grid() {
        let start = Instant::now();
        let mut pacer = Pacer::new(10, start);
        pacer.advance(start);
        pacer.delay(Duration::from_millis(7));
        assert_eq!(pacer.deadline(), start + Duration::from_millis(107));
    }

    #[test]
    fn a_stall_skips_what_was_missed() {
        let start = Instant::now();
        let mut pacer = Pacer::new(10, start);
        assert_eq!(pacer.advance(start + Duration::from_millis(1050)), 10);
        assert_eq!(pacer.deadline(), start + Duration::from_millis(1100));
        // Exactly on a deadline: that one is due now, so the next one follows.
        assert_eq!(pacer.advance(start + Duration::from_millis(1300)), 2);
        assert_eq!(pacer.deadline(), start + Duration::from_millis(1400));
    }
}
