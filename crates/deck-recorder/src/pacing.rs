//! Frame rates and frame pacing.
//!
//! [`Pacer`] derives every due time from the frame number, never from the previous frame, so
//! rounding and late wake-ups cannot add up to drift. After a stall it skips to the present instead
//! of catching up with a burst of frames nobody would see.

use deck_core::media::MediaClock;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// Frames per second as a fraction, so that 29.97 is exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawRate", into = "RawRate")]
pub struct FrameRate {
    num: u32,
    den: u32,
}

/// A plain number, or numerator and denominator.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RawRate {
    Whole(u32),
    Fraction { num: u32, den: u32 },
}

impl TryFrom<RawRate> for FrameRate {
    type Error = String;

    fn try_from(raw: RawRate) -> Result<Self, String> {
        let (num, den) = match raw {
            RawRate::Whole(num) => (num, 1),
            RawRate::Fraction { num, den } => (num, den),
        };
        Self::new(num, den).ok_or_else(|| format!("{num}/{den} is not a possible frame rate"))
    }
}

impl From<FrameRate> for RawRate {
    fn from(rate: FrameRate) -> Self {
        match rate {
            FrameRate { num, den: 1 } => Self::Whole(num),
            FrameRate { num, den } => Self::Fraction { num, den },
        }
    }
}

impl FrameRate {
    /// 30 frames per second.
    pub const FPS_30: Self = Self { num: 30, den: 1 };
    /// 60 frames per second.
    pub const FPS_60: Self = Self { num: 60, den: 1 };

    /// `num / den` frames per second; `None` below 1 or above 1000.
    pub const fn new(num: u32, den: u32) -> Option<Self> {
        if den == 0 || num < den || num as u64 > den as u64 * 1000 {
            return None;
        }
        Some(Self { num, den })
    }

    /// A whole number of frames per second, moved into 1..=1000.
    pub const fn whole(fps: u32) -> Self {
        let num = if fps == 0 {
            1
        } else if fps > 1000 {
            1000
        } else {
            fps
        };
        Self { num, den: 1 }
    }

    /// The numerator.
    pub const fn num(self) -> u32 {
        self.num
    }

    /// The denominator.
    pub const fn den(self) -> u32 {
        self.den
    }

    /// Frames per second.
    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// How long one frame lasts, rounded down to a nanosecond.
    pub fn interval(self) -> Duration {
        self.time_of(1)
    }

    /// When frame `index` begins, counted from frame 0.
    pub fn time_of(self, index: u64) -> Duration {
        let nanos = u128::from(index) * u128::from(self.den) * 1_000_000_000 / u128::from(self.num);
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    /// The frame shown at `time`.
    pub fn index_at(self, time: Duration) -> u64 {
        // `time_of` rounds down, so its results lie just before the true start of a frame.
        let nanos = time.as_nanos() + 1;
        let index = nanos * u128::from(self.num) / (u128::from(self.den) * 1_000_000_000);
        u64::try_from(index).unwrap_or(u64::MAX)
    }

    /// The frames that are late before those of this time are given up.
    pub(crate) fn patience(self, patience: Duration) -> u64 {
        (self.index_at(patience) + 1).max(PATIENCE)
    }

    /// The frame whose start is closest to `time`.
    pub fn nearest(self, time: Duration) -> u64 {
        self.index_at(time + self.interval() / 2)
    }
}

impl fmt::Display for FrameRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.den {
            1 => write!(f, "{}", self.num),
            den => write!(f, "{}/{den}", self.num),
        }
    }
}

/// Where the time comes from; replaced in tests.
pub trait Clock {
    /// The current [`MediaClock`] time.
    fn now(&self) -> Duration;
    /// Waits until then; returns at once if it has passed.
    fn sleep_until(&self, time: Duration);
}

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        MediaClock::now()
    }

    fn sleep_until(&self, time: Duration) {
        let wait = time.saturating_sub(MediaClock::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
}

/// A frame to make now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tick {
    /// Its number, counted from the origin.
    pub index: u64,
    /// The time it stands for.
    pub due: Duration,
    /// How many frames before it were left out because the loop was too slow.
    pub skipped: u64,
}

/// Says when to make which frame.
#[derive(Debug, Clone)]
pub struct Pacer {
    rate: FrameRate,
    origin: Duration,
    next: u64,
    patience: u64,
}

/// Frames that may be late before they are given up, at least. One late frame is still made, or a
/// wake-up a little over a frame too late would cost one every time.
const PATIENCE: u64 = 2;

impl Pacer {
    /// Frame 0 is due at `origin`.
    pub const fn new(rate: FrameRate, origin: Duration) -> Self {
        Self {
            rate,
            origin,
            next: 0,
            patience: PATIENCE,
        }
    }

    /// Gives up on frames only when they are this late, instead of after two. For whoever can still
    /// make them then: a computer that is busy for a moment costs no frame.
    #[must_use]
    pub fn with_patience(mut self, patience: Duration) -> Self {
        self.patience = self.rate.patience(patience);
        self
    }

    /// The frame rate.
    pub const fn rate(&self) -> FrameRate {
        self.rate
    }

    /// When the next frame is due.
    pub fn next_due(&self) -> Duration {
        self.origin + self.rate.time_of(self.next)
    }

    /// The frame to make at `now`, if one is due.
    pub fn poll(&mut self, now: Duration) -> Option<Tick> {
        if now < self.next_due() {
            return None;
        }
        let current = self.rate.index_at(now - self.origin);
        let skipped = match current.saturating_sub(self.next) {
            late if late >= self.patience => late,
            _ => 0,
        };
        let index = self.next + skipped;
        self.next = index + 1;
        Some(Tick {
            index,
            due: self.origin + self.rate.time_of(index),
            skipped,
        })
    }

    /// Sleeps until the next frame is due, plus `delay`, and returns it.
    pub fn wait(&mut self, clock: &impl Clock, delay: Duration) -> Tick {
        loop {
            clock.sleep_until(self.next_due() + delay);
            if let Some(tick) = self.poll(clock.now().saturating_sub(delay)) {
                return tick;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Oversleeps by a fixed amount.
    struct FakeClock {
        now: Cell<Duration>,
        oversleep: Duration,
    }

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            self.now.get()
        }

        fn sleep_until(&self, time: Duration) {
            if time > self.now.get() {
                self.now.set(time + self.oversleep);
            }
        }
    }

    impl FakeClock {
        fn work(&self, time: Duration) {
            self.now.set(self.now.get() + time);
        }
    }

    #[test]
    fn does_not_drift() {
        let rate = FrameRate::new(60_000, 1001).unwrap();
        let clock = FakeClock {
            now: Cell::new(Duration::from_secs(5)),
            oversleep: Duration::from_micros(700),
        };
        let mut pacer = Pacer::new(rate, clock.now());
        for n in 0..60_000 {
            let tick = pacer.wait(&clock, Duration::ZERO);
            assert_eq!((tick.index, tick.skipped), (n, 0));
            clock.work(Duration::from_millis(9));
        }
        // 60000 frames of 59.94 fps take 1001 seconds to the nanosecond.
        assert_eq!(pacer.next_due(), Duration::from_secs(5 + 1001));
        let last = clock.now() - Duration::from_millis(9);
        let ideal = Duration::from_secs(5) + rate.time_of(59_999);
        assert!(last - ideal <= Duration::from_micros(701), "{last:?}");
    }

    #[test]
    fn a_stall_skips_instead_of_bursting() {
        let clock = FakeClock {
            now: Cell::new(Duration::ZERO),
            oversleep: Duration::ZERO,
        };
        let mut pacer = Pacer::new(FrameRate::FPS_30, Duration::ZERO);
        assert_eq!(pacer.wait(&clock, Duration::ZERO).index, 0);
        clock.work(Duration::from_millis(500));
        let tick = pacer.wait(&clock, Duration::ZERO);
        assert_eq!((tick.index, tick.skipped), (15, 14));
        // The next one is on the grid again and has to be waited for.
        let before = clock.now();
        let tick = pacer.wait(&clock, Duration::ZERO);
        assert_eq!((tick.index, tick.skipped), (16, 0));
        assert!(clock.now() > before);
    }

    #[test]
    fn one_late_frame_is_still_made() {
        let mut pacer = Pacer::new(FrameRate::FPS_30, Duration::ZERO);
        assert!(pacer.poll(Duration::ZERO).is_some());
        assert_eq!(pacer.poll(Duration::from_millis(30)), None);
        let late = pacer.poll(Duration::from_millis(70)).unwrap();
        assert_eq!((late.index, late.skipped), (1, 0));
    }

    #[test]
    fn with_patience_a_short_stall_costs_no_frame() {
        let patience = Duration::from_millis(100);
        let mut pacer = Pacer::new(FrameRate::FPS_60, Duration::ZERO).with_patience(patience);
        assert!(pacer.poll(Duration::ZERO).is_some());
        // Everything that is late is made one after the other.
        for index in 1..=5 {
            let tick = pacer.poll(Duration::from_millis(90)).unwrap();
            assert_eq!((tick.index, tick.skipped), (index, 0));
        }
        assert_eq!(pacer.poll(Duration::from_millis(90)), None);
        // Later than that it is given up.
        let tick = pacer.poll(Duration::from_millis(600)).unwrap();
        assert_eq!((tick.index, tick.skipped), (36, 30));
    }

    #[test]
    fn index_and_time_agree() {
        for rate in [(30, 1), (60, 1), (30_000, 1001), (24_000, 1001), (144, 1)] {
            let rate = FrameRate::new(rate.0, rate.1).unwrap();
            for n in (0..500_000).step_by(997) {
                assert_eq!(rate.index_at(rate.time_of(n)), n, "{rate}");
                assert_eq!(rate.nearest(rate.time_of(n)), n, "{rate}");
            }
        }
    }

    #[test]
    fn rates_as_json() {
        let ntsc = FrameRate::new(30_000, 1001).unwrap();
        assert_eq!(serde_json::to_string(&FrameRate::FPS_60).unwrap(), "60");
        let text = serde_json::to_string(&ntsc).unwrap();
        assert_eq!(serde_json::from_str::<FrameRate>(&text).unwrap(), ntsc);
        assert!(serde_json::from_str::<FrameRate>("0").is_err());
    }
}
