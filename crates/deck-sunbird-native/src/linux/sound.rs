//! Time stamps for sound, and who speaks.

use std::time::{Duration, Instant};

const SECOND: u64 = 1_000_000_000;
/// Further off than this is a gap and not jitter.
const GAP: u64 = 80_000_000;
/// About -46 dBFS. Discord fills pauses with silence, so anything above the noise of a gated
/// microphone counts.
const LOUD: u16 = 164;
/// Pauses between words that do not end speaking.
const HANGOVER: Duration = Duration::from_millis(250);

/// Gives samples that arrive in uneven pieces even time stamps: counted by the samples, and
/// slowly pulled towards the clock.
#[derive(Debug, Default)]
pub struct SampleClock {
    next: Option<u64>,
    last: u64,
}

impl SampleClock {
    /// Time stamp of the first of `frames` samples, the last of which arrived at `now_ns`.
    pub fn stamp(&mut self, now_ns: u64, frames: usize, rate: u32) -> u64 {
        let length = frames as u64 * SECOND / u64::from(rate.max(1));
        let measured = now_ns.saturating_sub(length);
        let start = match self.next {
            Some(next) if next.abs_diff(measured) <= GAP => {
                next.saturating_add_signed((measured as i64 - next as i64) / 64)
            }
            // Even after more sound than fits into the time that passed, never backwards.
            _ => measured.max(self.last + 1),
        };
        self.next = Some(start + length);
        self.last = start;
        start
    }

    /// Something was left out.
    pub fn reset(&mut self) {
        self.next = None;
    }
}

/// The loudest sample.
pub fn peak(samples: &[u8]) -> u16 {
    let (samples, _) = samples.as_chunks::<2>();
    let samples = samples
        .iter()
        .map(|s| i16::from_le_bytes(*s).unsigned_abs());
    samples.max().unwrap_or(0)
}

/// Turns loudness into beginnings and ends of speaking.
#[derive(Debug, Default)]
pub struct Speech {
    loud: Option<Instant>,
}

impl Speech {
    /// Whether somebody speaks whose sound had this peak just now, or `None` for no news.
    pub fn hear(&mut self, peak: u16, now: Instant) -> bool {
        if peak >= LOUD {
            self.loud = Some(now);
        }
        self.speaks(now)
    }

    pub fn speaks(&self, now: Instant) -> bool {
        self.loud
            .is_some_and(|loud| now.saturating_duration_since(loud) < HANGOVER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_even_and_follow_the_clock() {
        let mut clock = SampleClock::default();
        const MS: u64 = 1_000_000;
        let first = clock.stamp(1_000 * MS, 480, 48_000);
        assert_eq!(first, 990 * MS);
        // 10 ms pieces arriving with jitter, on a clock that is 0.1 % faster.
        let mut last = first;
        for i in 1..10_000u64 {
            let jitter = i * 7 % 5 * MS;
            let now = 1_000 * MS + i * 10_010_000 + jitter;
            let stamp = clock.stamp(now, 480, 48_000);
            assert!((stamp - last).abs_diff(10 * MS) < MS / 5, "even");
            assert!(stamp.abs_diff(now - 10 * MS) < 6 * MS, "in time");
            last = stamp;
        }
        let late = last + 500 * MS;
        assert_eq!(clock.stamp(late, 480, 48_000), late - 10 * MS, "a gap");
        let mut last = clock.stamp(late, 480, 48_000);
        for _ in 0..100 {
            let stamp = clock.stamp(late, 480, 48_000);
            assert!(stamp > last && stamp < late + 100 * MS);
            last = stamp;
        }
    }

    #[test]
    fn short_pauses_do_not_end_speaking() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut speech = Speech::default();
        assert!(!speech.hear(peak(&[10, 0, 0xF0, 0xFF]), at(0)));
        assert!(speech.hear(peak(&[0, 0x80]), at(10)));
        assert!(speech.hear(0, at(200)));
        assert!(speech.hear(5_000, at(250)));
        assert!(speech.speaks(at(499)));
        assert!(!speech.speaks(at(501)));
    }
}
