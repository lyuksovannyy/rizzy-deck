//! Recording time: media time minus the pauses.

use std::time::Duration;

/// Samples per second of everything the recorder handles inside.
pub(crate) const SAMPLE_RATE: u32 = 48_000;

/// The sample at a time.
pub(crate) fn sample_at(time: Duration) -> u64 {
    let nanos = time.as_nanos() * u128::from(SAMPLE_RATE);
    u64::try_from((nanos + 500_000_000) / 1_000_000_000).unwrap_or(u64::MAX)
}

/// The time of a sample.
pub(crate) fn time_of_sample(sample: u64) -> Duration {
    let rate = u64::from(SAMPLE_RATE);
    Duration::new(sample / rate, (sample % rate * 1_000_000_000 / rate) as u32)
}

/// A stretch without a pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    media: Duration,
    out: Duration,
    /// Media time where a pause began or the recording stopped.
    end: Option<Duration>,
}

/// Maps between the shared clock ("media time") and the time in the recorded files ("out time"),
/// which starts at zero and stands still during a pause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timeline {
    runs: Vec<Run>,
    stopped: bool,
}

/// Samples that lie together in both times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SampleRun {
    pub media: u64,
    pub out: u64,
    pub len: u64,
}

impl Timeline {
    /// A timeline that starts at this media time.
    pub fn new(start: Duration) -> Self {
        Self {
            runs: vec![Run {
                media: start,
                out: Duration::ZERO,
                end: None,
            }],
            stopped: false,
        }
    }

    /// The media time at which it started.
    pub fn start(&self) -> Duration {
        self.runs[0].media
    }

    fn last(&self) -> &Run {
        // There is one from the start and none is ever removed.
        &self.runs[self.runs.len() - 1]
    }

    /// Whether it stands still now.
    pub fn is_paused(&self) -> bool {
        !self.stopped && self.last().end.is_some()
    }

    /// Whether [`Self::stop`] was called.
    pub const fn is_stopped(&self) -> bool {
        self.stopped
    }

    fn end_run(&mut self, at: Duration) {
        if let Some(run) = self.runs.last_mut()
            && run.end.is_none()
        {
            run.end = Some(at.max(run.media));
        }
    }

    /// Stops the time at `at`. Does nothing while paused.
    pub fn pause(&mut self, at: Duration) {
        if !self.stopped {
            self.end_run(at);
        }
    }

    /// Continues at `at`. Does nothing unless paused.
    pub fn resume(&mut self, at: Duration) {
        if self.is_paused() {
            let last = *self.last();
            let end = last.end.unwrap_or(last.media);
            self.runs.push(Run {
                media: at.max(end),
                out: last.out + (end - last.media),
                end: None,
            });
        }
    }

    /// Ends it at `at`, or where it was paused.
    pub fn stop(&mut self, at: Duration) {
        self.end_run(at);
        self.stopped = true;
    }

    /// The total length once stopped.
    pub fn end(&self) -> Option<Duration> {
        self.stopped.then(|| self.elapsed(Duration::MAX))
    }

    /// How much has been recorded at media time `now`.
    pub fn elapsed(&self, now: Duration) -> Duration {
        let last = self.last();
        let until = last.end.map_or(now, |end| end.min(now));
        last.out + until.saturating_sub(last.media)
    }

    /// The out time of a media time; `None` before the start, in a pause and after the end.
    pub fn out_at(&self, media: Duration) -> Option<Duration> {
        let run = self.runs.iter().rfind(|run| run.media <= media)?;
        run.end
            .is_none_or(|end| media < end)
            .then(|| run.out + (media - run.media))
    }

    /// The out time of a media time, which in a pause is where the pause began.
    pub fn out_at_or_before(&self, media: Duration) -> Duration {
        self.runs
            .iter()
            .rfind(|run| run.media <= media)
            .map_or(Duration::ZERO, |run| {
                let until = run.end.map_or(media, |end| end.min(media));
                run.out + (until - run.media)
            })
    }

    /// The media time of an out time; `None` if that is never reached, as things stand.
    pub fn media_at(&self, out: Duration) -> Option<Duration> {
        let run = self.runs.iter().rfind(|run| run.out <= out)?;
        let media = run.media + (out - run.out);
        run.end.is_none_or(|end| media < end).then_some(media)
    }

    /// Splits a range of out samples at the pauses. What is not reached is left out.
    pub(crate) fn sample_runs(&self, from: u64, to: u64) -> Vec<SampleRun> {
        let mut found = Vec::new();
        for run in &self.runs {
            let (out, media) = (sample_at(run.out), sample_at(run.media));
            let end = run
                .end
                .map_or(u64::MAX, |end| out + (sample_at(end) - media));
            let (from, to) = (from.max(out), to.min(end));
            if from < to {
                found.push(SampleRun {
                    media: media + (from - out),
                    out: from,
                    len: to - from,
                });
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn pauses_are_cut_out() {
        let mut line = Timeline::new(ms(1000));
        assert_eq!(line.out_at(ms(999)), None);
        assert_eq!(line.out_at(ms(1500)), Some(ms(500)));
        line.pause(ms(2000));
        line.pause(ms(2500));
        assert!(line.is_paused());
        assert_eq!(line.out_at(ms(2100)), None);
        assert_eq!(line.out_at_or_before(ms(2100)), ms(1000));
        assert_eq!(line.elapsed(ms(9000)), ms(1000));
        assert_eq!(line.media_at(ms(1000)), None);
        line.resume(ms(3000));
        line.resume(ms(3500));
        assert_eq!(line.out_at(ms(3000)), Some(ms(1000)));
        assert_eq!(line.media_at(ms(1000)), Some(ms(3000)));
        assert_eq!(line.media_at(ms(999)), Some(ms(1999)));
        assert_eq!(line.end(), None);
        line.stop(ms(3250));
        assert_eq!(line.end(), Some(ms(1250)));
        assert_eq!(line.media_at(ms(1250)), None);
        assert_eq!(line.out_at(ms(5000)), None);
    }

    #[test]
    fn stopping_in_a_pause_keeps_its_start() {
        let mut line = Timeline::new(ms(0));
        line.pause(ms(700));
        line.stop(ms(5000));
        assert_eq!(line.end(), Some(ms(700)));
        assert!(!line.is_paused());
        line.resume(ms(6000));
        assert_eq!(line.end(), Some(ms(700)));
    }

    #[test]
    fn samples_split_at_pauses() {
        let mut line = Timeline::new(ms(1000));
        line.pause(ms(1010));
        line.resume(ms(1020));
        let runs = line.sample_runs(0, 960);
        assert_eq!(
            runs,
            [
                SampleRun {
                    media: 48_000,
                    out: 0,
                    len: 480
                },
                SampleRun {
                    media: 48_960,
                    out: 480,
                    len: 480
                },
            ]
        );
        assert_eq!(time_of_sample(sample_at(ms(1234))), ms(1234));
    }
}
