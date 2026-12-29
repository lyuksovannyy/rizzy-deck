//! Whether a recording has the frame rate that was asked for, and if not, why.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

/// Whether the pictures are drawn by optimized code. A development build can be: the profile of the
/// workspace says it for each crate, and debug assertions tell nothing about it.
const IS_OPTIMIZED: bool = !matches!(env!("DECK_OPT_LEVEL").as_bytes(), b"0");

/// Why a recording has fewer new pictures per second than was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shortfall {
    /// The source sends fewer pictures. That is no fault if it shows something that moves less often:
    /// a screen sends a picture only when something on it changes. The recording repeats the last one,
    /// so nothing is missing in it.
    Source,
    /// Putting the scene together, or converting the pictures, takes longer than a frame lasts.
    /// Frames are missing in the recording.
    Composing,
    /// The encoder does not keep up. Frames are missing in the recording.
    Encoder,
}

impl Shortfall {
    /// Whether frames are missing in the recording, which is worth a warning.
    pub const fn loses_frames(self) -> bool {
        matches!(self, Self::Composing | Self::Encoder)
    }
}

impl fmt::Display for Shortfall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Source => "the source sends fewer pictures",
            Self::Composing if !IS_OPTIMIZED => {
                "drawing the pictures takes too long, as this is a development build"
            }
            Self::Composing => "drawing the pictures takes too long",
            Self::Encoder => "the encoder is too slow",
        })
    }
}

/// How the frames of a recording, or of one of its files, are doing. The rates are those of the last
/// seconds, the numbers count from the start.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameReport {
    /// The frames per second that were asked for.
    pub wanted: f64,
    /// The frames per second that get into the file. Absent for the first second.
    pub measured: Option<f64>,
    /// The new pictures per second among them; the others repeat the one before.
    pub fresh: Option<f64>,
    /// The pictures per second that come from the source: from the fastest one for a scene. Absent if
    /// it sends none, or did not for long enough.
    pub source: Option<f64>,
    /// Frames there should be by now.
    pub due: u64,
    /// Frames that were put together, or taken from the source.
    pub composed: u64,
    /// Frames the encoder took.
    pub encoded: u64,
    /// Frames that are missing in the file because composing was too slow.
    pub skipped: u64,
    /// Frames that are missing in the file because the encoder was too slow or failed.
    pub dropped: u64,
    /// Frames that repeat the picture before, as the source had no new one.
    pub repeated: u64,
    /// Frames that were left out of the file as they were the same as the one before
    /// ([`RecordingSetup::skip_unchanged`](crate::RecordingSetup::skip_unchanged)). They count as recorded:
    /// what they show is there.
    pub unchanged: u64,
    /// Why the rate is not met, if it is not.
    pub shortfall: Option<Shortfall>,
}

impl FrameReport {
    /// Frames missing in the file for any reason.
    pub const fn lost(&self) -> u64 {
        self.skipped + self.dropped
    }
}

/// What was counted so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Counts {
    pub composed: u64,
    pub skipped: u64,
    pub repeated: u64,
    /// Frames there was no room for in the queue of the encoder.
    pub dropped: u64,
    /// Frames the encoder took.
    pub encoded: u64,
    /// Frames it did not get, as they were the same as the one before.
    pub unchanged: u64,
}

/// Judges the counts of a track over the last seconds.
#[derive(Debug, Default)]
pub(crate) struct Judge {
    /// With the time in the session.
    history: VecDeque<(Duration, Counts)>,
}

impl Judge {
    const WINDOW: Duration = Duration::from_secs(4);
    /// The part of the frames that may be missing without a word: one that is lost now and then is
    /// counted, but the rate is met.
    const TOLERANCE: f64 = 0.02;
    /// Sources are never exactly as fast.
    const SOURCE_TOLERANCE: f64 = 0.1;

    /// Looks at the counts, some times a second. Pauses do not count, as the time stands still.
    pub fn look(&mut self, at: Duration, counts: Counts) {
        if self.history.back().is_some_and(|last| last.0 >= at) {
            return;
        }
        self.history.push_back((at, counts));
        let limit = at.saturating_sub(Self::WINDOW);
        while self.history.get(1).is_some_and(|next| next.0 <= limit) {
            self.history.pop_front();
        }
    }

    pub fn report(&self, wanted: f64, source: Option<f64>) -> FrameReport {
        let (Some(first), Some(last)) = (self.history.front(), self.history.back()) else {
            return FrameReport {
                wanted,
                source,
                ..FrameReport::default()
            };
        };
        let now = last.1;
        let mut report = FrameReport {
            wanted,
            source,
            due: now.composed + now.skipped,
            composed: now.composed,
            encoded: now.encoded,
            skipped: now.skipped,
            dropped: now.dropped,
            repeated: now.repeated,
            unchanged: now.unchanged,
            ..FrameReport::default()
        };
        let seconds = last.0.saturating_sub(first.0).as_secs_f64();
        if seconds < 1.0 {
            return report;
        }
        let per_second = |of: fn(&Counts) -> u64| {
            let more = of(&now).saturating_sub(of(&first.1));
            more as f64 / seconds
        };
        let (composed, dropped) = (per_second(|c| c.composed), per_second(|c| c.dropped));
        // Counted before the queue, in which the number of frames goes up and down.
        let kept = (composed - dropped).max(0.0);
        let repeated = per_second(|c| c.repeated);
        report.measured = Some(kept.min(wanted));
        report.fresh = Some((kept - repeated).clamp(0.0, wanted));
        let skipped = per_second(|c| c.skipped);
        report.shortfall = if skipped.max(dropped) > wanted * Self::TOLERANCE {
            Some(match skipped >= dropped {
                true => Shortfall::Composing,
                false => Shortfall::Encoder,
            })
        } else {
            let slow = source.is_some_and(|rate| rate < wanted * (1.0 - Self::SOURCE_TOLERANCE));
            slow.then_some(Shortfall::Source)
        };
        report
    }
}

/// Counts how many pictures per second come from a source.
#[derive(Debug, Default)]
pub(crate) struct Arrivals {
    times: VecDeque<Duration>,
    pub total: u64,
}

impl Arrivals {
    const WINDOW: Duration = Duration::from_secs(2);

    pub fn add(&mut self, at: Duration) {
        self.total += 1;
        self.times.push_back(at);
        self.forget(at);
    }

    fn forget(&mut self, now: Duration) {
        let limit = now.saturating_sub(Self::WINDOW);
        while self.times.front().is_some_and(|time| *time < limit) {
            self.times.pop_front();
        }
    }

    /// Starts anew, as the time in between is not one in which it was slow.
    pub fn clear(&mut self) {
        self.times.clear();
    }

    /// The pictures per second of the last two; `None` as long as that cannot be said.
    pub fn rate(&self, now: Duration) -> Option<f64> {
        let limit = now.saturating_sub(Self::WINDOW);
        let recent = self.times.iter().filter(|time| **time >= limit).count();
        let first = *self.times.front()?;
        if first > limit + Duration::from_millis(200) && self.total == self.times.len() as u64 {
            // It has only just begun.
            let since = now.saturating_sub(first).as_secs_f64();
            return (since >= 0.5).then_some(recent as f64 / since);
        }
        Some(recent as f64 / Self::WINDOW.as_secs_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// A minute at 60 fps, of which each second loses this much.
    fn after(seconds: u64, each: Counts) -> Judge {
        let mut judge = Judge::default();
        for n in 0..=seconds * 2 {
            let half = |count: u64| count * n / 2;
            judge.look(
                ms(n * 500),
                Counts {
                    composed: half(each.composed),
                    skipped: half(each.skipped),
                    repeated: half(each.repeated),
                    dropped: half(each.dropped),
                    encoded: half(each.encoded),
                    unchanged: half(each.unchanged),
                },
            );
        }
        judge
    }

    #[test]
    fn a_rate_that_is_met() {
        let good = Counts {
            composed: 60,
            encoded: 60,
            ..Counts::default()
        };
        let report = after(60, good).report(60.0, Some(59.9));
        assert_eq!((report.measured, report.fresh), (Some(60.0), Some(60.0)));
        assert_eq!((report.due, report.lost()), (3600, 0));
        assert_eq!(report.shortfall, None);
        // Nothing is said about the first moment.
        assert_eq!(after(0, good).report(60.0, None).measured, None);
    }

    #[test]
    fn who_is_to_blame() {
        let slow = |composed, skipped, dropped, repeated| {
            let each = Counts {
                composed,
                skipped,
                dropped,
                repeated,
                encoded: composed - dropped,
                ..Counts::default()
            };
            after(20, each).report(60.0, Some(30.0))
        };
        let drawing = slow(8, 52, 0, 0);
        assert_eq!(drawing.shortfall, Some(Shortfall::Composing));
        assert_eq!(drawing.measured, Some(8.0));
        let encoding = slow(60, 0, 20, 0);
        assert_eq!(encoding.shortfall, Some(Shortfall::Encoder));
        assert_eq!(encoding.measured, Some(40.0));
        let source = slow(60, 0, 0, 30);
        assert_eq!(source.shortfall, Some(Shortfall::Source));
        assert_eq!((source.measured, source.fresh), (Some(60.0), Some(30.0)));
        assert!(!Shortfall::Source.loses_frames());
    }

    #[test]
    fn only_slow_code_is_blamed_on_the_build() {
        let text = Shortfall::Composing.to_string();
        let is_slow = env!("DECK_OPT_LEVEL") == "0";
        assert_eq!(text.contains("development build"), is_slow, "{text}");
    }

    #[test]
    fn what_was_long_ago_counts_but_is_forgiven() {
        let mut judge = Judge::default();
        let mut counts = Counts::default();
        for n in 1..40 {
            counts.composed += 30;
            counts.dropped = 50;
            judge.look(ms(n * 500), counts);
        }
        let report = judge.report(60.0, None);
        assert_eq!((report.dropped, report.shortfall), (50, None));
        // A pause.
        judge.look(ms(39 * 500), Counts::default());
        assert_eq!(judge.report(60.0, None), report);
    }

    #[test]
    fn the_pace_of_a_source() {
        let mut arrivals = Arrivals::default();
        assert_eq!(arrivals.rate(ms(0)), None);
        for n in 0..=60 {
            arrivals.add(ms(5000 + n * 1000 / 60));
        }
        let rate = arrivals.rate(ms(6000)).unwrap();
        assert!((59.0..62.0).contains(&rate), "{rate}");
        for n in 61..=600 {
            arrivals.add(ms(5000 + n * 1000 / 60));
        }
        let rate = arrivals.rate(ms(15_000)).unwrap();
        assert!((59.0..62.0).contains(&rate), "{rate}");
        assert_eq!(arrivals.total, 601);
        // A screen on which nothing moves any more.
        assert_eq!(arrivals.rate(ms(20_000)), Some(0.0));
        arrivals.clear();
        assert_eq!(arrivals.rate(ms(20_000)), None);
    }
}
