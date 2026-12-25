//! Finding installed programs and their versions.
//!
//! Programs are searched in `PATH` and in the places where installers put command line tools. The
//! second part matters most on macOS, where an application started from the Finder gets a `PATH`
//! without Homebrew or the user's own directories. Relative entries of `PATH` are ignored, so that
//! nothing in the current directory is ever run.

use super::HarnessKind;
use super::process::{self, Program};
use crate::chat::CancelToken;
use crate::settings::Timeouts;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// An installed program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// The program.
    pub path: PathBuf,
    /// Its version, if it reports one.
    pub version: Option<String>,
}

/// Finds programs. Clones share the cache.
#[derive(Clone)]
pub struct Detector(Arc<Inner>);

struct Inner {
    dirs: Vec<PathBuf>,
    versions: Mutex<HashMap<PathBuf, (Stamp, Option<String>)>>,
}

/// Changes when a program is updated.
type Stamp = (Option<SystemTime>, u64);

impl Default for Detector {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Detector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Detector")
            .field("dirs", &self.0.dirs)
            .finish()
    }
}

impl Detector {
    /// Search `PATH` and the usual places.
    pub fn new() -> Self {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        dirs.extend(usual_dirs());
        Self::with_dirs(dirs)
    }

    /// Search these directories only.
    pub fn with_dirs(dirs: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut unique: Vec<PathBuf> = Vec::new();
        for dir in dirs {
            if dir.is_absolute() && !unique.contains(&dir) {
                unique.push(dir);
            }
        }
        Self(Arc::new(Inner {
            dirs: unique,
            versions: Mutex::default(),
        }))
    }

    /// Find a program by name, or check that a path leads to one. Fast enough for a UI thread.
    pub fn find(&self, program: &str) -> Option<PathBuf> {
        let program = expand_home(program.trim());
        if program.as_os_str().is_empty() {
            return None;
        }
        if program.components().count() > 1 {
            // A relative path would depend on the current directory.
            return program
                .is_absolute()
                .then(|| executable(&program))
                .flatten();
        }
        self.0
            .dirs
            .iter()
            .find_map(|dir| executable(&dir.join(&program)))
    }

    /// Find a harness and ask it for its version.
    ///
    /// The first call for a program runs it, which can take a second or two, so call this from a
    /// worker thread. After that the answer comes from the cache until the program changes.
    pub fn detect(&self, harness: HarnessKind) -> Option<Install> {
        self.detect_program(harness.program())
    }

    /// Like [`detect`](Self::detect), for any program that knows `--version`.
    pub fn detect_program(&self, program: &str) -> Option<Install> {
        let path = self.find(program)?;
        let meta = std::fs::metadata(&path).ok();
        let stamp = meta.map_or((None, 0), |meta| (meta.modified().ok(), meta.len()));
        let cached = self.0.versions.lock().get(&path).cloned();
        let version = match cached {
            Some((known, version)) if known == stamp => version,
            _ => {
                // Not under the lock: other programs need not wait for this one.
                let version = self.probe(&path);
                let mut versions = self.0.versions.lock();
                versions.insert(path.clone(), (stamp, version.clone()));
                version
            }
        };
        Some(Install { path, version })
    }

    /// All harnesses that are installed, asked for their versions at the same time.
    pub fn detect_all(&self) -> Vec<(HarnessKind, Install)> {
        std::thread::scope(|scope| {
            let probes =
                HarnessKind::ALL.map(|kind| (kind, scope.spawn(move || self.detect(kind))));
            probes
                .into_iter()
                .filter_map(|(kind, probe)| Some((kind, probe.join().ok()??)))
                .collect()
        })
    }

    /// Forget the versions.
    pub fn refresh(&self) {
        self.0.versions.lock().clear();
    }

    /// The `PATH` for child processes. Many tools are scripts that need to find `node`.
    pub(crate) fn path_var(&self) -> Option<OsString> {
        std::env::join_paths(&self.0.dirs).ok()
    }

    fn probe(&self, path: &Path) -> Option<String> {
        let timeouts = Timeouts {
            connect: Duration::ZERO,
            idle: None,
            total: Some(Duration::from_secs(10)),
        };
        let program = Program {
            path: path.to_owned(),
            args: vec!["--version".into()],
            path_var: self.path_var(),
            env: Vec::new(),
            dir: None,
            stdin: None,
        };
        let mut output = Vec::new();
        let result = process::run(program, &CancelToken::default(), timeouts, |chunk| {
            output.extend_from_slice(chunk);
            false
        });
        match result {
            // Some tools print the version to the error output.
            Ok(exit) if exit.success => parse_version(&String::from_utf8_lossy(&output))
                .or_else(|| parse_version(&exit.stderr)),
            Ok(_) => None,
            Err(error) => {
                log::debug!("{} --version: {error}", path.display());
                None
            }
        }
    }
}

/// The first thing that looks like a version: digits with dots, and what is attached to it.
fn parse_version(text: &str) -> Option<String> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    text.split(|c: char| !is_part(c)).find_map(|word| {
        let word = word.trim_start_matches(|c: char| !c.is_ascii_digit());
        let word = word.trim_end_matches(['.', '-', '+']);
        let (major, rest) = word.split_once('.')?;
        let number = major.bytes().all(|b| b.is_ascii_digit());
        (number && rest.starts_with(|c: char| c.is_ascii_digit())).then(|| word.to_owned())
    })
}

/// Replace a leading `~`.
pub(super) fn expand_home(path: &str) -> PathBuf {
    let rest = path
        .strip_prefix('~')
        .filter(|r| r.is_empty() || r.starts_with(['/', '\\']));
    match (rest, std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(path),
    }
}

/// Where installers put command line tools.
fn usual_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::home_dir() {
        for dir in [
            ".local/bin",
            ".bun/bin",
            ".cargo/bin",
            ".deno/bin",
            ".npm-global/bin",
            ".volta/bin",
            ".opencode/bin",
            ".local/share/mise/shims",
            ".local/share/pnpm",
            ".asdf/shims",
        ] {
            dirs.push(home.join(dir));
        }
        dirs.extend(newest_nvm_node(&home));
        if cfg!(target_os = "macos") {
            dirs.push(home.join("Library/pnpm"));
        }
    }
    if cfg!(windows) {
        let under = |var: &str, dir: &str| Some(PathBuf::from(std::env::var_os(var)?).join(dir));
        dirs.extend(under("APPDATA", "npm"));
        dirs.extend(under("LOCALAPPDATA", "Programs\\Ollama"));
        dirs.extend(under("LOCALAPPDATA", "Microsoft\\WinGet\\Links"));
        dirs.extend(under("ProgramFiles", "nodejs"));
    } else {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    }
    dirs
}

/// nvm changes `PATH` in the shell only, so an application does not see its Node.
fn newest_nvm_node(home: &Path) -> Option<PathBuf> {
    let versions = std::fs::read_dir(home.join(".nvm/versions/node")).ok()?;
    let key = |path: &PathBuf| -> Vec<u32> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let parts = name.trim_start_matches('v').split('.');
        parts.map(|part| part.parse().unwrap_or(0)).collect()
    };
    let newest = versions
        .flatten()
        .map(|entry| entry.path())
        .max_by_key(key)?;
    Some(newest.join("bin"))
}

#[cfg(unix)]
fn executable(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then(|| path.to_owned())
}

/// npm installs `tool` (a script for Unix shells) next to `tool.cmd`, so the extension decides.
#[cfg(not(unix))]
fn executable(path: &Path) -> Option<PathBuf> {
    let known = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
    let known: Vec<String> = known
        .split(';')
        .map(|ext| ext.trim().trim_start_matches('.').to_lowercase())
        // The others need an interpreter.
        .filter(|ext| matches!(ext.as_str(), "com" | "exe" | "bat" | "cmd"))
        .collect();
    let has_known = path
        .extension()
        .is_some_and(|ext| known.contains(&ext.to_string_lossy().to_lowercase()));
    if has_known && path.is_file() {
        return Some(path.to_owned());
    }
    known.iter().find_map(|ext| {
        let mut name = path.as_os_str().to_owned();
        name.push(".");
        name.push(ext);
        let path = PathBuf::from(name);
        path.is_file().then_some(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_of_real_tools() {
        for (text, version) in [
            ("2.1.354 (Claude Code)", "2.1.354"),
            ("codex-cli 0.179.0", "0.179.0"),
            ("omp/19.8.14", "19.8.14"),
            ("opencode v2.6.7", "2.6.7"),
            ("ollama version is 0.40.25", "0.40.25"),
            ("tool 1.2.0-beta.1, built 2026", "1.2.0-beta.1"),
        ] {
            assert_eq!(parse_version(text).as_deref(), Some(version), "{text}");
        }
        assert_eq!(parse_version("no version. 7 dwarfs"), None);
    }

    #[cfg(unix)]
    #[test]
    fn finds_programs_and_caches_versions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("tool");
        let calls = dir.path().join("calls");
        let install = |version: &str| {
            let script = format!(
                "#!/bin/sh\necho x >> '{}'\necho tool {version}\n",
                calls.display()
            );
            std::fs::write(&tool, script).unwrap();
        };
        install("1.2.3");
        let detector = Detector::with_dirs([PathBuf::from("."), dir.path().to_owned()]);
        assert_eq!(detector.find("tool"), None, "not executable yet");
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(detector.find("tool").as_ref(), Some(&tool));
        assert_eq!(detector.find(tool.to_str().unwrap()).as_ref(), Some(&tool));
        assert_eq!(detector.find("./tool"), None);
        assert_eq!(detector.find("other"), None);

        let version = || detector.detect_program("tool").unwrap().version;
        let calls = || std::fs::read_to_string(&calls).unwrap().lines().count();
        assert_eq!(version().as_deref(), Some("1.2.3"));
        assert_eq!(version().as_deref(), Some("1.2.3"));
        assert_eq!(calls(), 1);
        install("1.10.0");
        assert_eq!(version().as_deref(), Some("1.10.0"));
        detector.refresh();
        version();
        assert_eq!(calls(), 3);
    }
}
