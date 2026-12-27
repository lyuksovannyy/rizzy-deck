//! Processes from `/proc`.

use super::launchers::Bases;
use super::{Launcher, Process, Processes, Told, program_name};
use crate::linux::program_of;
use crate::ownership::process_start;
use std::path::PathBuf;

pub(super) struct Proc {
    bases: Bases,
}

impl Proc {
    pub fn new() -> Self {
        let home = std::env::home_dir();
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let data = data
            .filter(|path| path.is_absolute())
            .or_else(|| Some(home.as_ref()?.join(".local/share")));
        let in_home = |path: &str| home.as_ref().map(|home| home.join(path));
        let steam = [
            data.as_ref().map(|data| data.join("Steam")),
            // A link to wherever it is.
            in_home(".steam/steam"),
            in_home(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
            in_home("snap/steam/common/.local/share/Steam"),
        ];
        Self {
            bases: Bases {
                data: data.into_iter().collect(),
                sandboxes: in_home(".var/app"),
                steam: steam.into_iter().flatten().collect(),
                home,
                ..Bases::default()
            },
        }
    }
}

impl Processes for Proc {
    fn look(&self, id: u32) -> Option<Process> {
        if id <= 1 {
            return None;
        }
        // Nothing of another user but its name and its parent can be read, which is enough.
        let stat = std::fs::read(format!("/proc/{id}/stat")).ok()?;
        let stat = String::from_utf8_lossy(&stat);
        let (name, parent, started) = parse_stat(&stat)?;
        if name == "systemd" {
            return None;
        }
        let program = program_of(id);
        let arguments = std::fs::read(format!("/proc/{id}/cmdline")).unwrap_or_default();
        let arguments = arguments.split(|byte| *byte == 0);
        let arguments: Vec<_> = arguments
            .map(|argument| String::from_utf8_lossy(argument).into_owned())
            .collect();
        let told = Told {
            id,
            parent,
            started,
            name,
            program: program.as_deref(),
            arguments: &arguments,
        };
        // Only asked for if this is Wine, and the same for all of its drives.
        let prefix = std::cell::OnceCell::new();
        let mut process = Process::new(&told, |letter| {
            let prefix = prefix.get_or_init(|| {
                let told = self.variables(id, &["WINEPREFIX"]).pop();
                let told = told.map(|(_, path)| PathBuf::from(path));
                told.or_else(|| Some(self.bases.home.as_ref()?.join(".wine")))
            });
            drive(prefix.as_ref(), letter)
        });
        if process
            .names
            .iter()
            .any(|n| program_name(n).starts_with("wine"))
        {
            // The drives are links, and so may be what is on them.
            for file in &mut process.files {
                if let Ok(real) = std::fs::canonicalize(&*file) {
                    *file = real;
                }
            }
        }
        Some(process)
    }

    fn started(&self, id: u32) -> Option<u64> {
        process_start(id)
    }

    fn variables(&self, id: u32, names: &[&str]) -> Vec<(String, String)> {
        let environment = std::fs::read(format!("/proc/{id}/environ")).unwrap_or_default();
        parse_environment(&environment, names)
    }

    fn games(&self, launcher: &Launcher) -> Vec<PathBuf> {
        self.bases.games(launcher)
    }
}

/// What a drive of Wine stands for: "c:" is a link in the folder of the prefix.
fn drive(prefix: Option<&PathBuf>, letter: char) -> Option<PathBuf> {
    let link = prefix.map(|prefix| prefix.join(format!("dosdevices/{letter}:")));
    match link.filter(|link| link.exists()) {
        Some(link) => Some(link),
        None => (letter == 'z').then(|| PathBuf::from("/")),
    }
}

/// The name, the parent and the start in `/proc/<pid>/stat`, unless the process has ended.
fn parse_stat(stat: &str) -> Option<(&str, u32, u64)> {
    // The name may itself hold spaces and parentheses.
    let (head, rest) = stat.rsplit_once(')')?;
    let (_, name) = head.split_once('(')?;
    let mut fields = rest.split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    let parent = fields.next()?.parse().ok()?;
    // Field 22; the parent is field 4.
    let started = fields.nth(17)?.parse().ok()?;
    Some((name, parent, started))
}

fn parse_environment(environment: &[u8], names: &[&str]) -> Vec<(String, String)> {
    let entries = environment.split(|byte| *byte == 0);
    let entries = entries.filter_map(|entry| std::str::from_utf8(entry).ok()?.split_once('='));
    entries
        .filter(|(name, _)| names.contains(name))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::family::Family;
    use std::process::{Command, Stdio};

    #[test]
    fn stat_with_an_odd_name() {
        let stat = |state| {
            format!("7 (a) b (c) {state} 5 7 7 0 -1 4194560 1 0 0 0 1 2 3 4 20 0 1 0 98765 1 1")
        };
        assert_eq!(parse_stat(&stat("S")), Some(("a) b (c", 5, 98765)));
        assert_eq!(parse_stat(&stat("Z")), None);
        assert_eq!(parse_stat("garbage"), None);
        let own = std::fs::read_to_string("/proc/self/stat").unwrap();
        let (_, _, started) = parse_stat(&own).unwrap();
        assert_eq!(process_start(std::process::id()), Some(started));
    }

    #[test]
    fn only_the_variables_that_are_asked_for() {
        let environment = b"A=1\0SteamAppId=730\0B=x=y\0SECRET=no\0\0broken\0\xff=2";
        let found = parse_environment(environment, &["SteamAppId", "B", "C"]);
        let expected = [("SteamAppId", "730"), ("B", "x=y")];
        assert_eq!(found, expected.map(|(n, v)| (n.to_owned(), v.to_owned())));
    }

    #[test]
    fn drives_of_wine() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().to_owned();
        std::fs::create_dir_all(prefix.join("dosdevices")).unwrap();
        std::fs::create_dir_all(prefix.join("drive_c")).unwrap();
        std::os::unix::fs::symlink("../drive_c", prefix.join("dosdevices/c:")).unwrap();
        let c = drive(Some(&prefix), 'c').unwrap();
        let folder = std::fs::canonicalize(prefix.join("drive_c")).unwrap();
        assert_eq!(std::fs::canonicalize(c).unwrap(), folder);
        assert_eq!(drive(Some(&prefix), 'z'), Some("/".into()));
        assert_eq!(drive(Some(&prefix), 'd'), None);
        assert_eq!(drive(None, 'c'), None);
    }

    /// Real processes: a script called like a launcher, and what it starts.
    #[test]
    fn a_child_of_a_script_has_it_above() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("rizzy-launcher.sh");
        std::fs::write(&script, "sleep 60 & echo $!\nwait\n").unwrap();
        let mut launcher = Command::new("sh")
            .arg(&script)
            .env("SteamAppId", "730")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let output = launcher.stdout.as_mut().unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(output), &mut line).unwrap();
        let child: u32 = line.trim().parse().unwrap();

        let proc = Proc::new();
        // It may still be a copy of the shell.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let process = loop {
            let process = proc.look(child).unwrap();
            if process.names.iter().any(|name| name == "sleep") {
                break process;
            }
            assert!(std::time::Instant::now() < deadline, "{process:?}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let family = Family::of(process, &proc);
        // The script waits for its child, so the number is still that of the child.
        let _ = Command::new("kill").arg(child.to_string()).status();
        launcher.wait().unwrap();
        assert_eq!(family.process.id, child);
        assert_eq!(family.parents[0].id, launcher.id());
        let names = &family.parents[0].names;
        assert!(
            names.iter().any(|name| name == "rizzy-launcher"),
            "{names:?}"
        );
        assert_eq!(family.mark.map(|l| l.name), Some("Steam"));
        assert_eq!(proc.look(child), None);
        assert_eq!(proc.look(1), None);
    }
}
