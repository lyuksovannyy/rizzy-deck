//! What a program was started by: a launcher and its games.
//!
//! A rule with [`RoutingRule::with_children`](crate::RoutingRule::with_children) is about an
//! application and everything that it starts. Whether it has started another program is told by any of
//! these, see [`Kinship`]:
//!
//! 1. Both are in the same sandbox: the games of a launcher from Flathub.
//! 2. The launcher is a parent of the program, or a parent of a parent.
//! 3. The launcher has left a mark in the environment of the program (Linux). It is still there when the
//!    launcher has ended.
//! 4. The program is in the folder where the launcher keeps its games. For a game in Wine or in Java, that
//!    is the file it runs and not Wine or Java itself.
//!
//! What is found is kept for as long as the process runs. A game that opens a second stream after its
//! launcher has ended is still a game of that launcher. The third and the fourth are known for the launchers
//! of [`LAUNCHERS`] only. A launcher that has ended before the first sound of what it started, and that is
//! not one of those, is not found.
//!
//! The arguments and variables of other programs may hold secrets. Only names and paths of files are kept
//! of them, and none of it is logged.
//!
//! | | Linux | Windows | macOS |
//! |---|---|---|---|
//! | Status | run and tested; no game of Proton has been tried | written in full, not run on this OS yet | written in full, not run on this OS yet |
//! | Sandbox | Flatpak | no | the bundle id |
//! | Parents | yes | yes; those that have ended are known for ten minutes, while there is such a rule | yes, but what is opened like from the Dock has none |
//! | Environment | yes | no | no |
//! | Folder | yes, also of games in Wine and Java | the program | the program |

mod launchers;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, test))]
mod remembered;
#[cfg(windows)]
mod windows;

pub use launchers::{LAUNCHERS, Launcher};

use crate::graph::{AppInfo, Graph, Node, NodeId};
use crate::rules::is_routable;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How many parents to look at.
const MAX_PARENTS: usize = 64;

/// A running program, or one that ran a moment ago.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    /// Its number, which the system gives to another one later.
    pub id: u32,
    /// The one that has started it.
    pub parent: u32,
    /// When it started, in a unit of the system. 0 if that is not known.
    pub started: u64,
    /// What it is called: by the system, by the file of its program, and by the script or the program for
    /// Windows that it runs.
    pub names: Vec<String>,
    /// The file of its program, and the files that Wine or Java runs in it.
    pub files: Vec<PathBuf>,
}

/// What a system tells about a process.
pub(crate) struct Told<'a> {
    pub id: u32,
    pub parent: u32,
    pub started: u64,
    pub name: &'a str,
    pub program: Option<&'a Path>,
    /// With the name of the program as the first one. Empty if the system does not tell.
    pub arguments: &'a [String],
}

impl Process {
    /// Takes from what is told what is needed. `drive` is the folder that a drive of Wine stands for.
    pub(crate) fn new(told: &Told, drive: impl Fn(char) -> Option<PathBuf>) -> Self {
        let file = told.program.map(|file| file.to_string_lossy());
        let file = file.as_deref().map(file_name).unwrap_or_default();
        let kind = program_name(file).to_lowercase();
        let mut names = vec![told.name.to_owned(), file.to_owned()];
        // "/Applications/Steam.app/Contents/MacOS/steam_osx"
        let mut parts = told.program.into_iter().flat_map(Path::iter);
        let app = parts.find_map(|part| part.to_str()?.strip_suffix(".app"));
        names.extend(app.map(str::to_owned));
        let mut files: Vec<PathBuf> = told.program.map(Path::to_owned).into_iter().collect();
        let arguments = told.arguments;
        if kind.starts_with("wine") {
            // Those of Wine itself are not about the game. One of them is called "steam.exe": it stands in
            // for Steam wherever Proton runs, also under other launchers.
            match arguments.iter().find(|a| is_windows_program(a)) {
                Some(first) if is_of_windows(first) => {
                    names.remove(0);
                }
                Some(first) => names.push(file_name(first).to_owned()),
                None => {}
            }
            let games = arguments.iter().filter(|a| !is_of_windows(a));
            files.extend(games.filter_map(|argument| from_windows(argument, &drive)));
        } else if matches!(kind.as_str(), "java" | "javaw") {
            // Its libraries: "-Djava.library.path=/a:/b", "-cp /a.jar:/b.jar".
            let values = arguments.iter().skip(1);
            let values = values.map(|a| a.split_once('=').map_or(a.as_str(), |(_, value)| value));
            let paths = values.flat_map(|value| value.split(':'));
            files.extend(paths.filter(|p| p.starts_with('/')).map(PathBuf::from));
            files.dedup();
        } else if runs_scripts(&kind) {
            // Nothing after "-c" or "-m" is a file.
            let options = arguments.iter().skip(1);
            let options = options.take_while(|a| !matches!(a.as_str(), "-c" | "-e" | "-m"));
            let mut rest = options.skip_while(|a| a.starts_with('-'));
            if let Some(script) = rest.next().map(|script| file_name(script)) {
                names.push(script.to_owned());
                let ends = [".sh", ".py", ".js"];
                let plain = ends.iter().find_map(|end| script.strip_suffix(end));
                names.extend(plain.map(str::to_owned));
            }
        }
        names.retain(|name| !name.is_empty());
        let mut known = HashSet::new();
        names.retain(|name| known.insert(name.clone()));
        Self {
            id: told.id,
            parent: told.parent,
            started: told.started,
            names,
            files,
        }
    }

    fn is_called(&self, is: impl Fn(&str) -> bool) -> bool {
        self.names
            .iter()
            .any(|name| is(name) || is(program_name(name)))
    }
}

/// The last part of a path of this system or of Windows.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A name without ".exe".
fn program_name(name: &str) -> &str {
    crate::rules::strip_exe(name).unwrap_or(name)
}

fn runs_scripts(program: &str) -> bool {
    let shells = ["sh", "bash", "dash", "zsh", "ksh", "node", "perl", "ruby"];
    shells.contains(&program) || program.starts_with("python")
}

/// The letter of the drive in "Z:\games\game.exe".
fn drive_of(argument: &str) -> Option<char> {
    let mut chars = argument.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    let is_path = chars.next() == Some(':') && matches!(chars.next(), Some('\\' | '/'));
    is_path.then(|| letter.to_ascii_lowercase())
}

/// Whether an argument of Wine is a program for Windows, by a path of either system.
fn is_windows_program(argument: &str) -> bool {
    drive_of(argument).is_some() || crate::rules::strip_exe(argument).is_some()
}

/// Whether it is one of those that Wine brings itself.
fn is_of_windows(argument: &str) -> bool {
    let path = argument.to_lowercase().replace('\\', "/");
    drive_of(argument).is_some() && path[2..].starts_with("/windows/")
}

/// The file here of a path in Wine.
fn from_windows(argument: &str, drive: impl Fn(char) -> Option<PathBuf>) -> Option<PathBuf> {
    let Some(letter) = drive_of(argument) else {
        let is_ours = argument.starts_with('/') && is_windows_program(argument);
        return is_ours.then(|| PathBuf::from(argument));
    };
    // The letter, the colon and the first separator are one byte each.
    let parts = argument[3..].split(['\\', '/']).filter(|p| !p.is_empty());
    let mut path = drive(letter)?;
    path.extend(parts);
    Some(path)
}

/// Whether a file is somewhere in a folder. Case does not count, as it does not on Windows, on macOS and in
/// Wine.
fn is_in(folder: &Path, file: &Path) -> bool {
    inside(folder, file).is_some()
}

/// What follows the folder in the path of the file, in small letters.
fn inside(folder: &Path, file: &Path) -> Option<PathBuf> {
    let small = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    let rest = small(file)
        .strip_prefix(small(folder))
        .map(Path::to_owned)
        .ok()?;
    (rest.iter().next().is_some()).then_some(rest)
}

/// The processes of a system.
///
/// Calls read a few small files or ask the system, so make them outside of UI and audio threads.
pub trait Processes: Send + Sync {
    /// A process that runs. `None` if there is none with this number, or if it is the one that starts
    /// everything in the session of the user, which is nobody's launcher.
    fn look(&self, id: u32) -> Option<Process>;

    /// [`Process::started`] of one that runs.
    fn started(&self, id: u32) -> Option<u64> {
        self.look(id).map(|process| process.started)
    }

    /// The one that has started another, which may have ended where the system lets us remember it.
    fn parent(&self, child: &Process) -> Option<Process> {
        self.look(child.parent)
    }

    /// These variables in the environment of a process, by name, as far as it has them. Nothing where the
    /// system does not tell.
    fn variables(&self, id: u32, names: &[&str]) -> Vec<(String, String)> {
        let _ = (id, names);
        Vec::new()
    }

    /// The folders where a launcher keeps its games on this computer.
    fn games(&self, launcher: &Launcher) -> Vec<PathBuf>;

    /// Whether there is a rule that asks for this, so that parents have to be remembered for the time after
    /// they have ended. Only for systems that have no other way.
    fn remember(&self, on: bool) {
        let _ = on;
    }
}

/// The processes of this computer.
pub fn system_processes() -> Arc<dyn Processes> {
    #[cfg(target_os = "linux")]
    return Arc::new(linux::Proc::new());
    #[cfg(windows)]
    return Arc::new(windows::Toolhelp::new());
    #[cfg(target_os = "macos")]
    return Arc::new(macos::Libproc::new());
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    return Arc::new(Unknown);
}

/// A system that does not tell. Rules for launchers are then about the launcher alone, and about its
/// sandbox.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
struct Unknown;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
impl Processes for Unknown {
    fn look(&self, _: u32) -> Option<Process> {
        None
    }
    fn games(&self, _: &Launcher) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// Where a process comes from, as it was when it was first asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    /// The process itself.
    pub process: Process,
    /// Those above it, the nearest first, without the one that starts everything in the session.
    pub parents: Vec<Process>,
    /// The launcher that has left its mark in the environment.
    pub mark: Option<&'static Launcher>,
    /// The launcher in whose folder it is.
    pub folder: Option<&'static Launcher>,
}

/// How it is known that an application belongs to a launcher, the surest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kinship {
    /// It is in the launcher's sandbox.
    Sandbox,
    /// The launcher is this many steps above it. 0 is the launcher itself.
    Parent(usize),
    /// The launcher has left a mark in its environment.
    Mark,
    /// It is in the folder of the launcher.
    Folder,
}

impl Family {
    /// Asks for a process and everything above it.
    fn of(process: Process, processes: &dyn Processes) -> Self {
        let mut parents: Vec<Process> = Vec::new();
        while parents.len() < MAX_PARENTS {
            let child = parents.last().unwrap_or(&process);
            let Some(parent) = processes.parent(child) else {
                break;
            };
            // One that is younger than its child has got the number of a parent that has ended.
            let is_older = parent.started != 0 && parent.started <= child.started;
            let is_known = parent.id == process.id || parents.iter().any(|p| p.id == parent.id);
            if !is_older || is_known {
                break;
            }
            parents.push(parent);
        }
        let mark = launchers::marked_by(&processes.variables(process.id, &launchers::marks()));
        let homes: Vec<_> = LAUNCHERS
            .iter()
            .flat_map(|launcher| {
                let folders = processes.games(launcher).into_iter();
                folders.map(move |folder| (launcher, folder))
            })
            .collect();
        // A helper of a game may be somewhere else, but the game above it is not.
        let folder = std::iter::once(&process).chain(&parents).find_map(|p| {
            let in_folder = homes.iter().find(|(_, folder)| {
                (p.files.iter()).any(|file| is_in(folder, file) && !is_steam_tool(folder, file))
            });
            in_folder.map(|(launcher, _)| *launcher)
        });
        Self {
            process,
            parents,
            mark,
            folder,
        }
    }
}

/// Whether a file among the games of Steam is of something that games run in. Other launchers use the
/// same.
fn is_steam_tool(folder: &Path, file: &Path) -> bool {
    let is_steam = folder
        .iter()
        .any(|part| part.eq_ignore_ascii_case("steamapps"));
    let rest = inside(folder, file).unwrap_or_default();
    let first = rest.iter().next().map(|part| part.to_string_lossy());
    let first = first.unwrap_or_default();
    let tools = ["proton", "steamworks shared"];
    let starts = ["proton ", "steamlinuxruntime"];
    is_steam && (tools.contains(&&*first) || starts.iter().any(|start| first.starts_with(start)))
}

/// How an application belongs to a launcher whose name fits, if it does. Without a family only the sandbox
/// can tell.
pub(crate) fn kinship(
    app: &AppInfo,
    family: Option<&Family>,
    is: impl Fn(&str) -> bool,
) -> Option<Kinship> {
    // "Heroic Games Launcher" is the program "heroic".
    let known = LAUNCHERS.iter().filter(|l| l.is_called(&is)).collect();
    find(app, family, &is, known)
}

/// The nearest of the known launchers that an application was started by. That may be the application
/// itself in a sandbox, where nobody can tell a launcher from its games.
pub fn launcher_of(app: &AppInfo, family: Option<&Family>) -> Option<&'static Launcher> {
    let found = LAUNCHERS.iter().filter_map(|launcher| {
        let kinship = find(app, family, |_| false, vec![launcher])?;
        (kinship != Kinship::Parent(0)).then_some((kinship, launcher))
    });
    found.min_by_key(|(kinship, _)| *kinship).map(|(_, l)| l)
}

fn find(
    app: &AppInfo,
    family: Option<&Family>,
    is: impl Fn(&str) -> bool,
    known: Vec<&'static Launcher>,
) -> Option<Kinship> {
    let is_app = |id: &str| {
        let last = id.rsplit('.').next().unwrap_or(id);
        is(id) || is(last) || known.iter().any(|launcher| launcher.is_app(id))
    };
    if app.app_id.as_deref().is_some_and(is_app) {
        return Some(Kinship::Sandbox);
    }
    let family = family?;
    let above = std::iter::once(&family.process)
        .chain(&family.parents)
        .position(|process| {
            process.is_called(|name| is(name) || known.iter().any(|l| l.is_program(name)))
        });
    let is_known = |launcher: Option<&Launcher>| launcher.is_some_and(|l| known.contains(&l));
    above.map(Kinship::Parent).or_else(|| {
        if is_known(family.mark) {
            Some(Kinship::Mark)
        } else {
            is_known(family.folder).then_some(Kinship::Folder)
        }
    })
}

/// The families of the streams in a graph.
pub type StreamFamilies = BTreeMap<NodeId, Arc<Family>>;

/// Keeps the family of each process for as long as it runs.
pub(crate) struct Families {
    processes: Arc<dyn Processes>,
    /// By the number of the process and its start.
    known: HashMap<(u32, u64), Arc<Family>>,
}

impl Families {
    pub fn new(processes: Arc<dyn Processes>) -> Self {
        Self {
            processes,
            known: HashMap::new(),
        }
    }

    /// See [`Processes::remember`].
    pub fn remember(&self, on: bool) {
        self.processes.remember(on);
    }

    /// The family of each stream whose process is known.
    pub fn of_streams(&mut self, graph: &Graph, own_process: u32) -> StreamFamilies {
        let mut found = StreamFamilies::new();
        let mut seen = HashSet::new();
        let streams = graph.nodes.values().filter(|n| is_routable(n, own_process));
        for stream in streams {
            if let Some((key, family)) = self.of(stream) {
                seen.insert(key);
                found.insert(stream.id, family);
            }
        }
        let processes = &self.processes;
        self.known
            .retain(|key, _| seen.contains(key) || processes.started(key.0) == Some(key.1));
        found
    }

    fn of(&mut self, stream: &Node) -> Option<((u32, u64), Arc<Family>)> {
        let id = stream.app.process_id?;
        let key = (id, self.processes.started(id)?);
        if let Some(known) = self.known.get(&key) {
            return Some((key, known.clone()));
        }
        let family = Arc::new(Family::of(self.processes.look(id)?, &*self.processes));
        self.known.insert(key, family.clone());
        Some((key, family))
    }
}

#[cfg(test)]
pub(crate) mod tests;
