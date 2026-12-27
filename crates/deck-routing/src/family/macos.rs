//! Processes from `libproc`. Not run on this OS yet.
//!
//! What is opened from the Dock or through Launch Services has `launchd` as its parent, whoever has asked
//! for it, so most games are found by their folder. The environment and the arguments of others are not
//! asked for: macOS shows them only for some programs. A game that runs in a Java of another folder is
//! therefore not found.

use super::launchers::Bases;
use super::{Launcher, Process, Processes, Told};
use crate::macos::{process_info, process_name, process_path, process_start, start_of};
use std::path::{Path, PathBuf};

pub(super) struct Libproc {
    bases: Bases,
}

impl Libproc {
    pub fn new() -> Self {
        let home = std::env::home_dir();
        let data = home.as_ref().map(|h| h.join("Library/Application Support"));
        Self {
            bases: Bases {
                steam: data.iter().map(|data| data.join("Steam")).collect(),
                data: data.into_iter().collect(),
                shared: Some(PathBuf::from("/Users/Shared")),
                home,
                ..Bases::default()
            },
        }
    }
}

impl Processes for Libproc {
    fn look(&self, id: u32) -> Option<Process> {
        // The first one is launchd.
        if id <= 1 {
            return None;
        }
        let info = process_info(id)?;
        let name = process_name(id).unwrap_or_default();
        let program = process_path(id);
        let told = Told {
            id,
            parent: info.pbi_ppid,
            started: start_of(&info),
            name: &name,
            program: program.as_deref().map(Path::new),
            arguments: &[],
        };
        Some(Process::new(&told, |_| None))
    }

    fn started(&self, id: u32) -> Option<u64> {
        process_start(id)
    }

    fn games(&self, launcher: &Launcher) -> Vec<PathBuf> {
        self.bases.games(launcher)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_parent() {
        let processes = Libproc::new();
        let own = processes.look(std::process::id()).unwrap();
        assert!(own.started > 0 && !own.names.is_empty() && !own.files.is_empty());
        assert_eq!(processes.started(own.id), Some(own.started));
        assert_eq!(processes.look(1), None);
    }
}
