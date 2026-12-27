//! Processes from a snapshot of the system. Not run on this OS yet.
//!
//! When a parent ends, its child keeps the number of it, and nobody else knows whose that was. So while there
//! is a rule for a launcher, a thread looks every two seconds, and what has ended is remembered for ten
//! minutes. The arguments of another process are not asked for: Windows has no documented way to read them.

use super::launchers::Bases;
use super::remembered::Remembered;
use super::{Launcher, Process, Processes, Told};
use crate::windows::{process_path, process_start};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::w;

/// How often the thread looks.
const PAUSE: Duration = Duration::from_secs(2);

/// What starts everything in the session of the user.
const SESSION: [&str; 5] = [
    "explorer.exe",
    "services.exe",
    "svchost.exe",
    "userinit.exe",
    "winlogon.exe",
];

pub(super) struct Toolhelp {
    seen: Arc<Mutex<Remembered>>,
    /// While there is one, a thread looks at the processes. It ends when this is dropped.
    looking: Mutex<Option<flume::Sender<()>>>,
}

impl Toolhelp {
    pub fn new() -> Self {
        Self {
            seen: Arc::default(),
            looking: Mutex::default(),
        }
    }
}

impl Processes for Toolhelp {
    fn look(&self, id: u32) -> Option<Process> {
        let mut seen = self.seen.lock();
        update(&mut seen);
        seen.running(id).filter(|p| !is_session(p)).cloned()
    }

    fn started(&self, id: u32) -> Option<u64> {
        process_start(id)
    }

    fn parent(&self, child: &Process) -> Option<Process> {
        let seen = self.seen.lock();
        seen.parent(child).filter(|p| !is_session(p)).cloned()
    }

    fn games(&self, launcher: &Launcher) -> Vec<PathBuf> {
        // Asked for each time, as Steam may have been installed meanwhile.
        bases().games(launcher)
    }

    fn remember(&self, on: bool) {
        let mut looking = self.looking.lock();
        if !on {
            *looking = None;
            return;
        }
        if looking.is_some() {
            return;
        }
        let (stop, stopped) = flume::bounded::<()>(0);
        let seen = Arc::clone(&self.seen);
        let look = move || {
            while stopped.recv_timeout(PAUSE) == Err(flume::RecvTimeoutError::Timeout) {
                update(&mut seen.lock());
            }
        };
        let thread = std::thread::Builder::new().name("process-watch".to_owned());
        match thread.spawn(look) {
            Ok(_) => *looking = Some(stop),
            // Those that still run are found all the same.
            Err(error) => log::warn!("launchers that end are not remembered: {error}"),
        }
    }
}

fn is_session(process: &Process) -> bool {
    let is = |name: &String| SESSION.iter().any(|s| s.eq_ignore_ascii_case(name));
    process.names.iter().any(is)
}

fn update(seen: &mut Remembered) {
    let entries = snapshot();
    if entries.is_empty() {
        // It did not work, and not everything has ended.
        return;
    }
    let started = entries.iter().map(|e| (e.id, process_start(e.id)));
    let running: Vec<_> = started.map(|(id, at)| (id, at.unwrap_or(0))).collect();
    seen.update(Instant::now(), &running, |index| {
        let entry = &entries[index];
        let program = process_path(entry.id);
        let told = Told {
            id: entry.id,
            parent: entry.parent,
            started: running[index].1,
            name: &entry.name,
            program: program.as_deref().map(Path::new),
            arguments: &[],
        };
        Process::new(&told, |_| None)
    });
}

struct Entry {
    id: u32,
    parent: u32,
    name: String,
}

fn snapshot() -> Vec<Entry> {
    let mut entries = Vec::new();
    // SAFETY: the entry says how long it is, and the handle is checked, and closed after its use.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return entries;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = Process32FirstW(snapshot, &mut entry);
        while found.is_ok() {
            let name = &entry.szExeFile;
            let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            entries.push(Entry {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&name[..end]),
            });
            found = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
    }
    entries
}

fn bases() -> Bases {
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let programs = ["ProgramFiles", "ProgramFiles(x86)"].map(variable);
    let programs: Vec<_> = programs.into_iter().flatten().collect();
    let usual = programs.iter().map(|programs| programs.join("Steam"));
    Bases {
        home: std::env::home_dir(),
        data: variable("APPDATA").into_iter().collect(),
        steam: usual.chain(steam_folder()).collect(),
        programs,
        ..Bases::default()
    }
}

/// Where Steam says it is: "c:/program files (x86)/steam".
fn steam_folder() -> Option<PathBuf> {
    let mut path = [0u16; 1024];
    let mut size = size_of_val(&path) as u32;
    // SAFETY: the buffer has `size` bytes, and the strings are constants.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(path.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    // The size counts the zero at the end.
    let len = (size as usize / 2).saturating_sub(1).min(path.len());
    Some(PathBuf::from(String::from_utf16_lossy(&path[..len])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_start_and_a_file() {
        let processes = Toolhelp::new();
        let own = processes.look(std::process::id()).unwrap();
        assert!(own.started > 0 && !own.names.is_empty() && !own.files.is_empty());
        processes.remember(true);
        processes.remember(true);
        processes.remember(false);
        assert!(processes.looking.lock().is_none());
    }
}
