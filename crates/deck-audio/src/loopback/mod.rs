//! Inputs that record what the computer plays.
//!
//! PulseAudio has such inputs itself, the monitors of its outputs. Windows has none in its device
//! list, so there three kinds are added to it:
//!
//! - **An output** ([`Source::Endpoint`]): everything played into it. The id is that of the output.
//! - **An application** ([`Source::Process`]): what it and its child processes play, into whatever
//!   output. The id has the name of the program, so it is found again after a restart.
//! - **The desktop** ([`DESKTOP_SOUND`], [`Source::Desktop`]): everything except this program, so
//!   that the monitor mix and the soundboard are not recorded a second time.
//!
//! The last two need Windows 10 2004. Before that, the desktop is what the default output plays, the
//! deck's own sound included, and there are no applications.
//!
//! None of them says anything while nothing is played, but a mixer needs an input that goes on, so
//! [`Gap`] tells how much silence is missing.

#[cfg(any(target_os = "windows", test))]
use std::time::Duration;

#[cfg(target_os = "windows")]
pub(crate) mod windows;

/// The [`DeviceId`](crate::DeviceId) of everything the computer plays, except the sound of this
/// program. An input on Windows and macOS only; elsewhere there is no such device.
pub const DESKTOP_SOUND: &str = if cfg!(target_os = "macos") {
    crate::cpal_backend::SYSTEM_SOUND
} else {
    "wasapi-loopback:desktop"
};

/// Whether [`DESKTOP_SOUND`] is really without the sound of this program. Before Windows 10 2004 it
/// is what the default output plays, whoever plays it.
pub fn desktop_is_without_us() -> bool {
    #[cfg(target_os = "windows")]
    return windows::has_process_loopback();
    #[cfg(not(target_os = "windows"))]
    true
}

#[cfg(any(target_os = "windows", test))]
const PROCESS: &str = "wasapi-process:";
/// What cpal calls the system's own devices.
#[cfg(any(target_os = "windows", test))]
const ENDPOINT: &str = "wasapi:";
/// What the ids of outputs begin with; those of inputs do with `{0.0.1.`.
#[cfg(any(target_os = "windows", test))]
const RENDER: &str = "{0.0.0.";

/// What a loopback input records.
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Source {
    /// Everything but this program.
    Desktop,
    /// The program with this file name, in lower case.
    Process(String),
    /// The output with this endpoint id.
    Endpoint(String),
}

#[cfg(any(target_os = "windows", test))]
impl Source {
    /// The source of an input device, or `None` for a device that records by itself.
    pub fn of(id: &str) -> Option<Self> {
        if id == DESKTOP_SOUND {
            return Some(Self::Desktop);
        }
        if let Some(program) = id.strip_prefix(PROCESS) {
            return Some(Self::Process(program.to_owned()));
        }
        let endpoint = id.strip_prefix(ENDPOINT)?;
        endpoint
            .starts_with(RENDER)
            .then(|| Self::Endpoint(endpoint.to_owned()))
    }
}

/// The id of a program's sound.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn process_id_of(program: &str) -> String {
    format!("{PROCESS}{}", program.to_lowercase())
}

/// What a program is called without knowing more than its file: "Spotify" for `Spotify.exe`.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn title_of(program: &str) -> &str {
    let stem = program.len().saturating_sub(4);
    match (program.get(..stem), program.get(stem..)) {
        (Some(stem), Some(end)) if end.eq_ignore_ascii_case(".exe") && !stem.is_empty() => stem,
        _ => program,
    }
}

/// A process, for [`root_of`].
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Process {
    pub id: u32,
    pub parent: u32,
    /// The file name.
    pub program: String,
}

/// The process whose tree has all of a program: the topmost ancestor of `id` that runs the same
/// file. Browsers and Electron applications play from one child process, but not always the same.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn root_of(id: u32, processes: &[Process]) -> u32 {
    let find = |id: u32| processes.iter().find(|process| process.id == id);
    let mut root = id;
    // Windows gives ids of ended processes away again, so there can be a circle.
    for _ in 0..32 {
        let Some(process) = find(root) else { break };
        match find(process.parent) {
            Some(parent)
                if parent.id != root && parent.program.eq_ignore_ascii_case(&process.program) =>
            {
                root = parent.id;
            }
            _ => break,
        }
    }
    root
}

/// Notices when an input that only speaks while something plays has gone quiet.
#[cfg(any(target_os = "windows", test))]
#[derive(Debug)]
pub(crate) struct Gap {
    /// Up to when audio was delivered.
    until: Duration,
}

#[cfg(any(target_os = "windows", test))]
impl Gap {
    /// Longer than the pause between two packets of a device that plays.
    const PATIENCE: Duration = Duration::from_millis(40);
    /// What is filled at most, for example after the computer slept.
    const LIMIT: Duration = Duration::from_millis(200);

    pub fn new(now: Duration) -> Self {
        Self { until: now }
    }

    /// Audio arrived.
    pub fn delivered(&mut self, now: Duration) {
        self.until = now;
    }

    /// How much silence to deliver now, if any.
    pub fn missing(&mut self, now: Duration) -> Option<Duration> {
        let quiet = now.saturating_sub(self.until);
        if quiet < Self::PATIENCE {
            return None;
        }
        self.until = now;
        Some(quiet.min(Self::LIMIT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_tell_what_is_recorded() {
        let id = "wasapi:{0.0.0.00000000}.{12345678-1234-1234-1234-1234567890ab}";
        let endpoint = id.trim_start_matches("wasapi:").to_owned();
        assert_eq!(Source::of(id), Some(Source::Endpoint(endpoint)));
        assert_eq!(Source::of("wasapi:{0.0.1.00000000}.{12345678}"), None);
        assert_eq!(Source::of("pulseaudio:{0.0.0.0}"), None);
        assert_eq!(Source::of(DESKTOP_SOUND), Some(Source::Desktop));
        assert_eq!(
            Source::of(&process_id_of("Spotify.exe")),
            Some(Source::Process("spotify.exe".into()))
        );
    }

    #[test]
    fn programs_have_readable_names() {
        assert_eq!(title_of("Spotify.exe"), "Spotify");
        assert_eq!(title_of("game.EXE"), "game");
        for odd in ["", ".exe", "System", "ünï"] {
            assert_eq!(title_of(odd), odd);
        }
    }

    #[test]
    fn a_program_is_recorded_from_its_first_process() {
        let process = |id, parent, program: &str| Process {
            id,
            parent,
            program: program.into(),
        };
        let processes = [
            process(4, 0, "System"),
            process(10, 4, "explorer.exe"),
            process(20, 10, "Discord.exe"),
            process(21, 20, "discord.exe"),
            process(22, 21, "Discord.exe"),
            process(30, 31, "loop.exe"),
            process(31, 30, "loop.exe"),
        ];
        assert_eq!(root_of(22, &processes), 20);
        assert_eq!(root_of(20, &processes), 20, "the shell is not Discord");
        assert_eq!(root_of(99, &processes), 99, "ended meanwhile");
        assert!([30, 31].contains(&root_of(30, &processes)));
    }

    #[test]
    fn silence_fills_the_time_nothing_plays() {
        let ms = Duration::from_millis;
        let mut gap = Gap::new(ms(1_000));
        assert_eq!(gap.missing(ms(1_020)), None, "the next packet may come");
        gap.delivered(ms(1_030));
        assert_eq!(gap.missing(ms(1_060)), None);
        assert_eq!(gap.missing(ms(1_080)), Some(ms(50)));
        // As much as time passed, however long it goes on.
        let total: Duration = (1..=300)
            .filter_map(|n| gap.missing(ms(1_080 + n * 20)))
            .sum();
        assert_eq!(total, ms(6_000));
        assert_eq!(gap.missing(ms(3_600_000)), Some(ms(200)), "after a sleep");
        assert_eq!(gap.missing(ms(3_600_010)), None);
    }
}
