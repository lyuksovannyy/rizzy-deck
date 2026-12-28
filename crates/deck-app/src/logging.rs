//! Logging to stderr and to the log file.

use crate::services::SCAN_THREAD;
use crate::services::songs::PRIVATE_THREADS;
use deck_core::paths::Paths;
use log::{Level, LevelFilter, Log, Metadata, Record};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// The variable that sets the level.
pub const LEVEL_ENV: &str = "RIZZY_DECK_LOG";

/// A file larger than this is moved to `<name>.old` when the application starts.
const MAX_SIZE: u64 = 2 * 1024 * 1024;

struct Logger {
    level: LevelFilter,
    file: Option<Mutex<File>>,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= self.level_for(metadata.target())
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "{} {:<5} {}: {}\n",
            timestamp(SystemTime::now()),
            record.level(),
            record.target(),
            record.args()
        );
        // Nothing useful can be done when the log itself cannot be written.
        let _ = io::stderr().lock().write_all(line.as_bytes());
        if let Some(file) = &self.file
            && let Ok(mut file) = file.lock()
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

impl Logger {
    /// The chosen level for this project's crates, and only warnings of everything else unless the
    /// user asked for more than usual.
    fn level_for(&self, target: &str) -> LevelFilter {
        // Calls the end of every connection an error, also when we end it.
        let noisy = target == "pulseaudio::client::reactor";
        if noisy && self.level <= LevelFilter::Debug {
            return LevelFilter::Off;
        }
        // Writes whole answers and addresses at the trace level: the songs that were recognized, and
        // what an AI said. Below it, it leaves them out itself.
        let tells_all =
            ["ureq", "ureq_proto"].contains(&target.split("::").next().unwrap_or(target));
        if tells_all && self.level > LevelFilter::Debug {
            return LevelFilter::Debug;
        }
        // Quote the drawings that they read, which the user has opened: the names in them, and all that is wrong.
        if ["usvg", "resvg"].contains(&target.split("::").next().unwrap_or(target)) {
            return LevelFilter::Off;
        }
        let ours = target.starts_with("rizzy_deck") || target.starts_with("deck_");
        if ours || self.level > LevelFilter::Debug {
            self.level
        } else {
            self.level.min(LevelFilter::Warn)
        }
    }
}

/// Installs the logger, and a panic hook that logs. Only the first call has an effect.
pub fn init(paths: &Paths) {
    let level = std::env::var(LEVEL_ENV)
        .ok()
        .and_then(|level| level.parse().ok())
        .unwrap_or(LevelFilter::Info);
    let (file, problem) = match open(&paths.log_file()) {
        Ok(file) => (Some(Mutex::new(file)), None),
        Err(error) => (None, Some(error)),
    };
    if log::set_boxed_logger(Box::new(Logger { level, file })).is_err() {
        return;
    }
    log::set_max_level(level);
    if let Some(error) = problem {
        log::warn!(
            "logging to stderr only: {}: {error}",
            paths.log_file().display()
        );
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if is_private(std::thread::current().name()) {
            let place = info.location().map(ToString::to_string);
            let place = place.unwrap_or_else(|| "an unknown place".to_owned());
            log::log!(target: "rizzy_deck", Level::Error, "{}", private_panic(&place));
            return;
        }
        log::log!(target: "rizzy_deck", Level::Error, "{info}");
        previous(info);
    }));
}

/// Whether the message of a panic on this thread stays out of the log, because it may quote what was
/// read in a picture of the user, or a song they listen to.
fn is_private(thread: Option<&str>) -> bool {
    const PRIVATE: [&str; 4] = [
        deck_vision::codes::THREAD,
        SCAN_THREAD,
        deck_songs::THREAD,
        deck_songs::ASK_THREAD,
    ];
    thread.is_some_and(|name| PRIVATE.contains(&name) || PRIVATE_THREADS.contains(&name))
}

fn private_panic(place: &str) -> String {
    format!("something that reads private content failed at {place}; what it said is left out")
}

/// Whether [`init`] was called, so that errors reach the error output through the log.
pub fn is_installed() -> bool {
    log::max_level() != LevelFilter::Off
}

/// Opens the log for its owner alone: it says what the user does, and an error may quote what they
/// wrote.
fn open(path: &Path) -> io::Result<File> {
    let old = path.with_extension("log.old");
    // Those that an earlier version left open to everyone.
    make_private(&old);
    make_private(path);
    if fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_SIZE) {
        fs::rename(path, old)?;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(PRIVATE);
    }
    options.open(path)
}

/// Readable and writable by the owner only.
#[cfg(unix)]
const PRIVATE: u32 = 0o600;

/// Takes a file away from everyone but its owner, if there is one. The logger does not run yet, and
/// a log that could not be made private is still worth having.
#[cfg(unix)]
fn make_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    if fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0)
        && let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE))
    {
        eprintln!("rizzy-deck: others can read {}: {error}", path.display());
    }
}

/// Files in the user's profile are private on Windows already.
#[cfg(not(unix))]
fn make_private(_: &Path) {}

/// `time` in UTC, as "2026-01-31 23:59:59.123".
fn timestamp(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, seconds) = (since.as_secs() / 86_400, since.as_secs() % 86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        since.subsec_millis()
    )
}

/// The Gregorian date `days` after 1970-01-01 (Howard Hinnant's algorithm, for dates after 1970).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(20_819), (2027, 1, 1));
        let time = UNIX_EPOCH + Duration::from_millis(951_782_399_123);
        assert_eq!(timestamp(time), "2000-02-28 23:59:59.123");
    }

    #[test]
    fn what_was_read_in_a_picture_is_in_no_message() {
        assert!(is_private(Some(deck_vision::codes::THREAD)) && is_private(Some(SCAN_THREAD)));
        assert!(!is_private(Some("main")) && !is_private(None));
    }

    #[test]
    fn a_song_that_is_recognized_is_in_no_message() {
        // By their names in the design, so that a renamed thread is noticed.
        for thread in ["songs", "songs-ask", "songs-news", "songs-covers"] {
            assert!(is_private(Some(thread)), "{thread}");
        }
    }

    #[test]
    fn dependencies_are_quieter_than_the_application() {
        let logger = |level| Logger { level, file: None };
        let info = logger(LevelFilter::Info);
        assert_eq!(info.level_for("rizzy_deck::app"), LevelFilter::Info);
        assert_eq!(info.level_for("gpui::window"), LevelFilter::Warn);
        assert_eq!(
            logger(LevelFilter::Trace).level_for("gpui::window"),
            LevelFilter::Trace
        );
        assert_eq!(
            logger(LevelFilter::Error).level_for("gpui"),
            LevelFilter::Error
        );
    }

    #[test]
    fn what_is_sent_and_answered_over_http_is_in_no_message() {
        let logger = |level| Logger { level, file: None };
        for target in ["ureq", "ureq::util", "ureq_proto::util"] {
            let trace = logger(LevelFilter::Trace);
            assert_eq!(trace.level_for(target), LevelFilter::Debug, "{target}");
            let content = Metadata::builder()
                .level(Level::Trace)
                .target(target)
                .build();
            assert!(!trace.enabled(&content));
            let info = logger(LevelFilter::Info);
            assert_eq!(info.level_for(target), LevelFilter::Warn);
        }
    }

    #[test]
    fn what_a_drawing_says_is_in_no_message() {
        for level in [LevelFilter::Info, LevelFilter::Trace] {
            let logger = Logger { level, file: None };
            for target in ["usvg::parser::image", "usvg", "resvg::image"] {
                assert_eq!(logger.level_for(target), LevelFilter::Off, "{target}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rizzy-deck.log");
        let old = dir.path().join("rizzy-deck.log.old");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        open(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        // Files of a version that did not care.
        for file in [&path, &old] {
            fs::write(file, "x").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
        }
        open(&path).unwrap();
        assert_eq!((mode(&path), mode(&old)), (0o600, 0o600));
    }

    #[test]
    fn a_large_file_is_rotated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rizzy-deck.log");
        fs::write(&path, vec![b'x'; MAX_SIZE as usize + 1]).unwrap();
        open(&path).unwrap().write_all(b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(dir.path().join("rizzy-deck.log.old").exists());
    }
}
