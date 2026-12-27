//! How often Shazam is asked, whoever starts it: a shortcut, a macro or an extension.
//!
//! The times of the last requests are on the disk, so that a restart does not begin anew. There is
//! nothing about a song in that file.

use crate::session::RecognizeError;
use deck_core::fs::{Loaded, SetAside, load_json_or_set_aside, save_json};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most requests in an hour.
pub const MOST_PER_HOUR: usize = 30;
/// From the last request of a recognition to the first of the next one.
pub(crate) const GAP: Duration = Duration::from_secs(10);

const HOUR: u64 = 60 * 60 * 1000;
/// The pause after the first "too many requests" that names none. It doubles each time.
const SHORTEST_PAUSE: Duration = Duration::from_secs(60);
/// It does not double past this.
pub(crate) const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);
/// A pause that the service names is not believed beyond this.
const LONGEST_NAMED: Duration = Duration::from_secs(24 * 60 * 60);

/// The format of the file.
const VERSION: u64 = 1;
const FILE: &str = "limits.json";

/// All times are in milliseconds since 1970.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    version: u64,
    /// The requests of the last hour, the oldest first.
    requests: Vec<u64>,
    pause: Option<Pause>,
    /// How often in a row the service wanted no more requests.
    refusals: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Pause {
    since: u64,
    until: u64,
}

/// Counts the requests and knows when there may be another.
#[derive(Debug)]
pub struct Limits {
    /// `None` if there is none or it must not be touched.
    file: Option<PathBuf>,
    state: State,
}

impl Limits {
    /// Reads the counts from the folder `dir`, the one of the history. Tell the user about a file that
    /// was set aside.
    ///
    /// If the file cannot be used, the counts are in memory only.
    pub fn open(dir: impl AsRef<Path>) -> (Self, Option<SetAside>) {
        let path = dir.as_ref().join(FILE);
        let (state, set_aside) = match load_json_or_set_aside::<State>(&path) {
            Ok(loaded @ (Loaded::Missing | Loaded::SetAside(_))) => loaded.or_default(),
            Ok(Loaded::Read(state)) if state.version <= VERSION => (state, None),
            Ok(Loaded::Read(_)) => {
                log::warn!(
                    "{} is from a newer version, and is not used",
                    path.display()
                );
                return (Self::in_memory(), None);
            }
            Err(error) => {
                log::warn!("{error}");
                return (Self::in_memory(), None);
            }
        };
        let file = Some(path);
        (Self { file, state }, set_aside)
    }

    /// Limits that a restart forgets.
    pub fn in_memory() -> Self {
        Self {
            file: None,
            state: State::default(),
        }
    }

    /// Whether there may be a request now, apart from the short gap between two recognitions. If not,
    /// it is [`RecognizeError::RateLimited`] or [`RecognizeError::OwnLimit`].
    pub fn check(&mut self, now: SystemTime) -> Result<(), RecognizeError> {
        self.tidy(millis(now));
        if let Some(pause) = self.state.pause {
            let until = time(pause.until);
            return Err(RecognizeError::RateLimited { until });
        }
        let requests = &self.state.requests;
        match requests.len().checked_sub(MOST_PER_HOUR) {
            None => Ok(()),
            Some(index) => {
                let until = time(requests[index].saturating_add(HOUR));
                Err(RecognizeError::OwnLimit { until })
            }
        }
    }

    /// How long the next recognition has to wait before its first request.
    pub(crate) fn wait(&mut self, now: SystemTime) -> Duration {
        let now = millis(now);
        self.tidy(now);
        let last = self.state.requests.last();
        let since = last.map_or(GAP, |last| Duration::from_millis(now - last));
        GAP.saturating_sub(since)
    }

    /// Counts a request that is about to be sent, if there may be one.
    pub(crate) fn count(&mut self, now: SystemTime) -> Result<(), RecognizeError> {
        self.check(now)?;
        self.state.requests.push(millis(now));
        self.save();
        Ok(())
    }

    /// The service answered.
    pub(crate) fn answered(&mut self) {
        if self.state.refusals > 0 {
            self.state.refusals = 0;
            self.save();
        }
    }

    /// The service wants no more requests, for as long as it says. Returns when the pause is over.
    pub(crate) fn refused(&mut self, named: Option<Duration>, now: SystemTime) -> SystemTime {
        let doubled = SHORTEST_PAUSE.saturating_mul(1 << self.state.refusals.min(10));
        let pause = match named {
            Some(named) if !named.is_zero() => named.min(LONGEST_NAMED),
            _ => doubled.min(LONGEST_PAUSE),
        };
        let since = millis(now);
        let until = since.saturating_add(pause.as_millis() as u64);
        self.state.pause = Some(Pause { since, until });
        self.state.refusals = self.state.refusals.saturating_add(1);
        self.save();
        time(until)
    }

    /// Drops what is over. If the clock was set back, what seems to be still to come was just now.
    fn tidy(&mut self, now: u64) {
        let state = &mut self.state;
        for request in &mut state.requests {
            *request = (*request).min(now);
        }
        state.requests.retain(|request| now - request < HOUR);
        if let Some(pause) = &mut state.pause
            && pause.since > now
        {
            let length = pause.until.saturating_sub(pause.since);
            *pause = Pause {
                since: now,
                until: now.saturating_add(length),
            };
        }
        state.pause = state.pause.filter(|pause| pause.until > now);
    }

    fn save(&mut self) {
        self.state.version = VERSION;
        if let Some(path) = &self.file
            && let Err(error) = save_json(path, &self.state)
        {
            log::warn!("{error}");
        }
    }
}

fn millis(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

fn time(millis: u64) -> SystemTime {
    let time = UNIX_EPOCH.checked_add(Duration::from_millis(millis));
    time.unwrap_or(UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_000_000 + seconds)
    }

    fn paused(seconds: u64) -> Result<(), RecognizeError> {
        let until = at(seconds);
        Err(RecognizeError::RateLimited { until })
    }

    #[test]
    fn thirty_an_hour_also_after_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("songs");
        for i in 0..30 {
            let (mut limits, set_aside) = Limits::open(&dir);
            assert_eq!(set_aside, None);
            limits.count(at(i * 60)).unwrap();
        }
        let (mut limits, _) = Limits::open(&dir);
        let full = |until| Err(RecognizeError::OwnLimit { until });
        assert_eq!(limits.count(at(1800)), full(at(3600)));
        assert_eq!(limits.check(at(3599)), full(at(3600)));
        limits.count(at(3600)).unwrap();
        assert_eq!(limits.check(at(3601)), full(at(3660)));
    }

    #[test]
    fn there_is_a_gap_between_recognitions() {
        let mut limits = Limits::in_memory();
        assert_eq!(limits.wait(at(0)), Duration::ZERO);
        limits.count(at(0)).unwrap();
        assert_eq!(limits.wait(at(4)), Duration::from_secs(6));
        assert_eq!(limits.wait(at(10)), Duration::ZERO);
    }

    #[test]
    fn a_pause_is_as_long_as_the_service_says() {
        let root = tempfile::tempdir().unwrap();
        let (mut limits, _) = Limits::open(root.path());
        let named = Some(Duration::from_secs(7200));
        assert_eq!(limits.refused(named, at(0)), at(7200));
        let (mut limits, _) = Limits::open(root.path());
        assert_eq!(limits.count(at(7199)), paused(7200));
        assert_eq!(limits.check(at(7200)), Ok(()));
        let endless = Some(Duration::MAX);
        assert_eq!(limits.refused(endless, at(0)), at(86_400));
    }

    #[test]
    fn a_pause_without_a_length_doubles() {
        let mut limits = Limits::in_memory();
        let mut now = 0;
        for minutes in [1, 2, 4, 8, 16, 30, 30] {
            let until = limits.refused(None, at(now));
            now += minutes * 60;
            assert_eq!(until, at(now));
        }
        limits.answered();
        assert_eq!(limits.refused(Some(Duration::ZERO), at(0)), at(60));
        limits.state.refusals = u32::MAX;
        assert_eq!(limits.refused(None, at(0)), at(1800));
    }

    #[test]
    fn a_clock_that_is_set_back_does_not_block_for_long() {
        let mut limits = Limits::in_memory();
        limits.count(at(1_000_000)).unwrap();
        limits.refused(None, at(1_000_000));
        assert_eq!(limits.wait(at(5)), GAP);
        assert_eq!(limits.check(at(5)), paused(65));
        assert_eq!(limits.check(at(65)), Ok(()));
    }

    #[test]
    fn files_that_cannot_be_used() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(FILE);
        std::fs::write(&path, "[1").unwrap();
        let (mut limits, set_aside) = Limits::open(root.path());
        assert!(set_aside.is_some());
        limits.count(at(0)).unwrap();

        let newer = r#"{"version": 2, "requests": []}"#;
        std::fs::write(&path, newer).unwrap();
        let (mut limits, set_aside) = Limits::open(root.path());
        assert_eq!(set_aside, None);
        limits.count(at(0)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }
}
