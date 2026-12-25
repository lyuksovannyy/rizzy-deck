//! Installing the plugin that passes on Discord calls.
//!
//! The plugin's script is part of this program, and so is, in release builds, its native library,
//! which Sunbird loads into Discord (see `build.rs`). Other builds take a file next to the program,
//! where `cargo build -p deck-sunbird-native` puts it. Installing does what
//! `sunbird-plugin/scripts/install.sh` does with them: both go into Sunbird's folder, and the script
//! gets the hash of the library, without which Sunbird does not load it. It happens only when the
//! user asks for it, and never touches a running Discord.

use deck_core::fs::{FsError, write_atomic};
use sha2::{Digest as _, Sha256};
use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const SCRIPT: &str = include_str!("../../../../../sunbird-plugin/rizzy-deck-passthrough.js");
const SCRIPT_NAME: &str = "rizzy-deck-passthrough.js";
const HASH_MARK: &str = "__NATIVE_SHA256__";
const LIBRARY: &str = "deck_sunbird_native";

/// What can be done about the plugin here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginState {
    /// There is no Sunbird that could run it; it would be in this folder.
    NoSunbird(PathBuf),
    /// This copy of the program came without the native library, so it cannot install the plugin.
    NoLibrary,
    /// It can be installed.
    Missing,
    /// Another version is installed and can be replaced.
    Outdated,
    /// It is installed.
    Installed,
}

/// Why the plugin was not installed.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// Sunbird is not there.
    #[error("Sunbird is not installed: there is no {}", .0.display())]
    NoSunbird(PathBuf),
    /// The library is not part of this copy of the program.
    #[error("this copy of rizzy-deck came without the native library of the plugin")]
    NoLibrary,
    /// The library cannot be read.
    #[error("cannot read {}: {source}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: std::io::Error,
    },
    /// A file cannot be written.
    #[error(transparent)]
    Write(#[from] FsError),
}

/// The native library of the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginLibrary {
    /// It is part of this program.
    Bundled(&'static [u8]),
    /// It is this file.
    File(PathBuf),
}

impl PluginLibrary {
    fn read(&self) -> Result<Cow<'static, [u8]>, PluginError> {
        match self {
            Self::Bundled(library) => Ok(Cow::Borrowed(library)),
            Self::File(file) => read(file).map(Cow::Owned),
        }
    }
}

/// The one that `build.rs` made.
#[cfg(bundled_plugin)]
const BUNDLED: Option<PluginLibrary> = Some(PluginLibrary::Bundled(include_bytes!(env!(
    "RIZZY_DECK_PLUGIN_LIBRARY"
))));
#[cfg(not(bundled_plugin))]
const BUNDLED: Option<PluginLibrary> = None;

/// What it takes to install the plugin.
#[derive(Debug, Clone)]
pub struct PluginKit {
    /// Sunbird's folder, whether it is there or not.
    pub home: PathBuf,
    /// The native library that came with this program.
    pub library: Option<PluginLibrary>,
}

impl PluginKit {
    /// With the Sunbird of this user, and the library in the program, or else next to it, in
    /// `../lib/rizzy-deck` on Linux, or in the bundle on macOS. `None` if there is no home folder.
    pub fn for_system() -> Option<Self> {
        let home = sunbird_home(|name| std::env::var_os(name).filter(|value| !value.is_empty()))?;
        let beside = || {
            let program = std::env::current_exe().and_then(|program| program.canonicalize());
            library_of(&program.ok()?).map(PluginLibrary::File)
        };
        let library = BUNDLED.or_else(beside);
        Some(Self { home, library })
    }

    fn script_file(&self) -> PathBuf {
        self.home.join("plugins").join(SCRIPT_NAME)
    }

    /// Sunbird finds libraries by their hash.
    fn library_file(&self, hash: &str) -> PathBuf {
        let extension = std::env::consts::DLL_EXTENSION;
        self.home.join("native").join(format!("{hash}.{extension}"))
    }

    /// Looks at the files. Reads the whole library, so not on the main thread.
    pub fn state(&self) -> PluginState {
        if !self.home.is_dir() {
            return PluginState::NoSunbird(self.home.clone());
        }
        let installed = std::fs::read_to_string(self.script_file()).ok();
        let is_whole =
            |script: &String| hash_in(script).is_some_and(|hash| self.library_file(hash).is_file());
        let is_whole = installed.as_ref().is_some_and(is_whole);
        let shipped = self
            .library
            .as_ref()
            .and_then(|library| library.read().ok());
        match (shipped, installed) {
            (None, _) if is_whole => PluginState::Installed,
            (None, _) => PluginState::NoLibrary,
            (Some(_), None) => PluginState::Missing,
            (Some(library), Some(script)) => {
                if is_whole && script == script_with(&hash_of(&library)) {
                    PluginState::Installed
                } else {
                    PluginState::Outdated
                }
            }
        }
    }

    /// Copies both parts into Sunbird's folder. The library of the version before stays, because a
    /// running Discord may use it.
    pub fn install(&self) -> Result<(), PluginError> {
        if !self.home.is_dir() {
            return Err(PluginError::NoSunbird(self.home.clone()));
        }
        let library = (self.library.as_ref().ok_or(PluginError::NoLibrary)?).read()?;
        let hash = hash_of(&library);
        let file = self.library_file(&hash);
        // The same library may be in use, and Windows does not replace files that are.
        let is_there = read(&file).is_ok_and(|there| *there == *library);
        if !is_there {
            write_atomic(&file, &library)?;
        }
        // Last, so that it never names a library that is not there.
        write_atomic(self.script_file(), script_with(&hash))?;
        Ok(())
    }
}

fn read(file: &Path) -> Result<Vec<u8>, PluginError> {
    std::fs::read(file).map_err(|source| PluginError::Read {
        path: file.to_owned(),
        source,
    })
}

fn hash_of(library: &[u8]) -> String {
    let mut text = String::new();
    for byte in Sha256::digest(library) {
        // Writing into a string does not fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The library an installed script asks for.
fn hash_in(script: &str) -> Option<&str> {
    let (_, rest) = script.split_once("NATIVE_SHA256 = \"")?;
    let hash = rest.get(..64)?;
    let is_hash = hash.bytes().all(|byte| byte.is_ascii_hexdigit());
    (is_hash && rest[64..].starts_with('"')).then_some(hash)
}

/// The name Sunbird has for this system.
fn platform() -> String {
    let arch = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux" | "macos", "aarch64") => "arm64",
        (_, arch) => arch,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

fn script_with(hash: &str) -> String {
    let platform = format!("// @platform {}", platform());
    let lines = SCRIPT.split_inclusive('\n').map(|line| {
        if line.starts_with("// @platform ") {
            format!("{platform}\n")
        } else {
            line.replace(HASH_MARK, hash)
        }
    });
    lines.collect()
}

/// Where Discord Phoenix keeps Sunbird, as `install.sh` has it.
fn sunbird_home(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let path = |name| var(name).map(PathBuf::from);
    if let Some(home) = path("SUNBIRD_HOME") {
        return Some(home);
    }
    let data = if cfg!(windows) {
        path("LOCALAPPDATA")?.join("DiscordPhoenix")
    } else if let Some(data) = path("LIBDISCORD_DATA_DIR") {
        data
    } else if cfg!(target_os = "macos") {
        path("HOME")?.join("Library/Application Support/libdiscord")
    } else {
        path("XDG_DATA_HOME")
            .or_else(|| Some(path("HOME")?.join(".local/share")))?
            .join("discord-phoenix")
    };
    Some(data.join("sunbird"))
}

/// The library that belongs to the program at this path.
fn library_of(program: &Path) -> Option<PathBuf> {
    use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
    let name = format!("{DLL_PREFIX}{LIBRARY}{DLL_SUFFIX}");
    let folder = program.parent()?;
    let folders = [
        Some(folder.to_owned()),
        folder.parent().map(|above| {
            above.join(if cfg!(target_os = "macos") {
                "Frameworks"
            } else {
                "lib/rizzy-deck"
            })
        }),
    ];
    let mut files = folders.into_iter().flatten().map(|dir| dir.join(&name));
    files.find(|file| file.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kit(folder: &Path) -> PluginKit {
        let library = folder.join("library");
        std::fs::write(&library, "first").unwrap();
        PluginKit {
            home: folder.join("sunbird"),
            library: Some(PluginLibrary::File(library)),
        }
    }

    #[test]
    fn the_plugin_is_installed_with_the_hash_of_its_library() {
        let folder = tempfile::tempdir().unwrap();
        let kit = kit(folder.path());
        assert_eq!(kit.state(), PluginState::NoSunbird(kit.home.clone()));
        assert!(matches!(kit.install(), Err(PluginError::NoSunbird(_))));
        assert!(!kit.home.exists(), "nothing is made up");

        std::fs::create_dir(&kit.home).unwrap();
        assert_eq!(kit.state(), PluginState::Missing);
        kit.install().unwrap();
        assert_eq!(kit.state(), PluginState::Installed);
        let script = std::fs::read_to_string(kit.script_file()).unwrap();
        // `printf first | sha256sum`
        let hash = "a7937b64b8caa58f03721bb6bacf5c78cb235febe0e70b1b84cd99541461a08e";
        assert_eq!(hash_in(&script), Some(hash));
        assert!(!script.contains(HASH_MARK));
        assert!(script.contains(&format!("\n// @platform {}\n", platform())));
        assert_eq!(script.lines().count(), SCRIPT.lines().count());
        let library = kit.library_file(hash);
        assert_eq!(std::fs::read(&library).unwrap(), b"first");

        // A new version. The library before may be in use, so it stays.
        std::fs::write(folder.path().join("library"), "second").unwrap();
        assert_eq!(kit.state(), PluginState::Outdated);
        kit.install().unwrap();
        assert_eq!(kit.state(), PluginState::Installed);
        assert!(library.is_file());
        // One without its library does not work.
        let script = std::fs::read_to_string(kit.script_file()).unwrap();
        std::fs::remove_file(kit.library_file(hash_in(&script).unwrap())).unwrap();
        assert_eq!(kit.state(), PluginState::Outdated);
    }

    #[test]
    fn without_the_library_only_what_is_there_counts() {
        let folder = tempfile::tempdir().unwrap();
        let mut kit = kit(folder.path());
        std::fs::create_dir(&kit.home).unwrap();
        kit.install().unwrap();
        kit.library = None;
        assert_eq!(kit.state(), PluginState::Installed);
        std::fs::remove_file(kit.script_file()).unwrap();
        assert_eq!(kit.state(), PluginState::NoLibrary);
        assert!(matches!(kit.install(), Err(PluginError::NoLibrary)));
    }

    #[test]
    fn a_library_in_the_program_needs_no_file() {
        let folder = tempfile::tempdir().unwrap();
        let kit = PluginKit {
            home: folder.path().to_owned(),
            library: Some(PluginLibrary::Bundled(b"first")),
        };
        assert_eq!(kit.state(), PluginState::Missing);
        kit.install().unwrap();
        assert_eq!(kit.state(), PluginState::Installed);
        let library = kit.library_file(&hash_of(b"first"));
        assert_eq!(std::fs::read(library).unwrap(), b"first");
    }

    /// `RIZZY_DECK_BUNDLE_PLUGIN=1 cargo test -p rizzy-deck --lib bundled`, or any release build.
    #[test]
    #[cfg(bundled_plugin)]
    fn the_bundled_library_is_one() {
        let Some(PluginLibrary::Bundled(library)) = BUNDLED else {
            panic!("it is not in the program");
        };
        let start: &[u8] = match std::env::consts::OS {
            "windows" => b"MZ",
            "macos" => b"\xcf\xfa\xed\xfe",
            _ => b"\x7fELF",
        };
        assert!(library.starts_with(start));
        assert_eq!(PluginKit::for_system().unwrap().library, BUNDLED);
    }

    #[test]
    fn the_library_is_found_next_to_the_program() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("bin").join("rizzy-deck");
        assert_eq!(library_of(&program), None);
        let name = format!(
            "{}{LIBRARY}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let packaged = if cfg!(target_os = "macos") {
            "Frameworks"
        } else {
            "lib/rizzy-deck"
        };
        for dir in [packaged, "bin"] {
            let file = folder.path().join(dir).join(&name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            assert_eq!(library_of(&program), Some(file));
        }
    }

    #[test]
    fn sunbird_is_where_discord_phoenix_keeps_it() {
        let home = |vars: &[(&str, &str)]| {
            sunbird_home(|name| {
                let found = vars.iter().find(|(key, _)| *key == name);
                found.map(|(_, value)| OsString::from(value))
            })
        };
        let all = [
            ("SUNBIRD_HOME", "/s"),
            ("HOME", "/h"),
            ("LOCALAPPDATA", "/l"),
        ];
        assert_eq!(home(&all), Some("/s".into()));
        assert_eq!(home(&[]), None);
        let expected = if cfg!(windows) {
            "/l/DiscordPhoenix/sunbird"
        } else if cfg!(target_os = "macos") {
            "/h/Library/Application Support/libdiscord/sunbird"
        } else {
            "/h/.local/share/discord-phoenix/sunbird"
        };
        assert_eq!(home(&all[1..]), Some(expected.into()));
        if cfg!(unix) {
            let data = [("LIBDISCORD_DATA_DIR", "/d"), ("HOME", "/h")];
            assert_eq!(home(&data), Some("/d/sunbird".into()));
        }
    }
}
