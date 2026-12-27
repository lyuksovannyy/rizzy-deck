//! The launchers whose marks and folders are known.
//!
//! Seen on a computer: Steam with its folders, and Freesm Launcher with its folder. The rest is from
//! memory, and a wrong entry only means that a game is not found that way: the parents of a process are
//! looked at for every launcher, also for those that are not here.

use std::path::{Path, PathBuf};

/// A program that starts others.
#[derive(Debug, PartialEq, Eq)]
pub struct Launcher {
    /// What it is called.
    pub name: &'static str,
    /// Its executables, without ".exe".
    programs: &'static [&'static str],
    /// What the system calls it: ids of Flatpaks and bundles.
    app_ids: &'static [&'static str],
    /// Variables that it gives to what it starts.
    marks: &'static [&'static str],
    /// Where its games are.
    games: &'static [Place],
}

/// A folder, wherever it is on a system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// In the folder of the user.
    Home(&'static str),
    /// Where programs keep what belongs to the user, also in the sandbox of the launcher.
    Data(&'static str),
    /// Where programs are installed on Windows.
    Programs(&'static str),
    /// In the folder that all users of a Mac share.
    Shared(&'static str),
    /// The libraries of Steam, which can be on any drive.
    SteamLibraries,
}

use Place::{Data, Home, Programs, Shared, SteamLibraries};

/// The mark of umu, which other launchers run Proton with. It sets those of Steam as well.
const UMU: &str = "UMU_ID";

const STEAM: Launcher = Launcher {
    name: "Steam",
    programs: &["steam", "steam_osx"],
    app_ids: &["com.valvesoftware.Steam"],
    marks: &["SteamAppId", "SteamGameId"],
    games: &[SteamLibraries],
};

/// A launcher for Minecraft: they all keep Java and the game in a folder with their name.
const fn minecraft(
    name: &'static str,
    programs: &'static [&'static str],
    app_ids: &'static [&'static str],
    games: &'static [Place],
) -> Launcher {
    Launcher {
        name,
        programs,
        app_ids,
        marks: &[],
        games,
    }
}

/// The launchers that are known by more than their name.
pub static LAUNCHERS: &[Launcher] = &[
    STEAM,
    Launcher {
        name: "Heroic Games Launcher",
        programs: &["heroic"],
        app_ids: &["com.heroicgameslauncher.hgl"],
        marks: &["HEROIC_APP_NAME"],
        games: &[Home("Games/Heroic")],
    },
    Launcher {
        name: "Lutris",
        programs: &["lutris"],
        app_ids: &["net.lutris.Lutris"],
        marks: &["LUTRIS_GAME_UUID"],
        games: &[],
    },
    Launcher {
        name: "Bottles",
        programs: &["bottles"],
        app_ids: &["com.usebottles.bottles"],
        marks: &[],
        games: &[Data("bottles/bottles")],
    },
    Launcher {
        name: "Epic Games Launcher",
        programs: &["EpicGamesLauncher"],
        app_ids: &["com.epicgames.EpicGamesLauncher"],
        marks: &[],
        games: &[Programs("Epic Games"), Shared("Epic Games")],
    },
    Launcher {
        name: "GOG Galaxy",
        programs: &["GalaxyClient"],
        app_ids: &["com.gog.galaxy"],
        marks: &[],
        games: &[Programs("GOG Galaxy/Games")],
    },
    minecraft(
        "Prism Launcher",
        &["prismlauncher"],
        &["org.prismlauncher.PrismLauncher"],
        &[Data("PrismLauncher")],
    ),
    minecraft(
        "Freesm Launcher",
        &["freesmlauncher"],
        &["org.freesmlauncher.FreesmLauncher"],
        &[Data("FreesmLauncher")],
    ),
];

impl Launcher {
    /// Whether any of its names fits, for finding the one that a rule means.
    pub(super) fn is_called(&self, is: impl Fn(&str) -> bool) -> bool {
        is(self.name)
            || self
                .programs
                .iter()
                .chain(self.app_ids)
                .any(|name| is(name))
    }

    /// Whether this is the name of its executable, without ".exe".
    pub(super) fn is_program(&self, name: &str) -> bool {
        (self.programs.iter()).any(|program| program.eq_ignore_ascii_case(name))
    }

    /// Whether the system calls it that, or one of its helpers: "com.valvesoftware.steam.helper".
    pub(super) fn is_app(&self, id: &str) -> bool {
        let id = id.to_lowercase();
        self.app_ids.iter().any(|own| {
            let rest = id.strip_prefix(&own.to_lowercase());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    }
}

/// The variables that tell a launcher.
pub(super) fn marks() -> Vec<&'static str> {
    let marks = LAUNCHERS.iter().flat_map(|l| l.marks).copied();
    marks.chain([UMU]).collect()
}

/// The launcher that has left these variables.
pub(super) fn marked_by(variables: &[(String, String)]) -> Option<&'static Launcher> {
    let is_set = |name: &str| {
        let mut values = variables.iter().filter(|(known, _)| known == name);
        values.any(|(_, value)| !matches!(value.as_str(), "" | "0"))
    };
    // Proton wants the marks of Steam, whoever runs it.
    let others = LAUNCHERS.iter().filter(|l| **l != STEAM);
    let mut others = others.filter(|l| l.marks.iter().any(|mark| is_set(mark)));
    others.next().or_else(|| {
        let is_steam = !is_set(UMU) && STEAM.marks.iter().any(|mark| is_set(mark));
        LAUNCHERS.iter().find(|l| is_steam && **l == STEAM)
    })
}

/// Where the folders of [`Place`] are on this computer.
#[derive(Debug, Clone, Default)]
pub(super) struct Bases {
    pub home: Option<PathBuf>,
    pub data: Vec<PathBuf>,
    /// With a folder for each sandbox, by the id of its application.
    pub sandboxes: Option<PathBuf>,
    pub programs: Vec<PathBuf>,
    pub shared: Option<PathBuf>,
    /// Where Steam may be.
    pub steam: Vec<PathBuf>,
}

impl Bases {
    /// The folders with the games of a launcher.
    pub fn games(&self, launcher: &Launcher) -> Vec<PathBuf> {
        let mut folders = Vec::new();
        for place in launcher.games {
            match place {
                Home(path) => folders.extend(self.home.iter().map(|base| base.join(path))),
                Data(path) => {
                    folders.extend(self.data.iter().map(|base| base.join(path)));
                    let ids = launcher.app_ids.iter();
                    let boxes = ids.filter_map(|id| Some(self.sandboxes.as_ref()?.join(id)));
                    folders.extend(boxes.map(|sandbox| sandbox.join("data").join(path)));
                }
                Programs(path) => {
                    folders.extend(self.programs.iter().map(|base| base.join(path)));
                }
                Shared(path) => folders.extend(self.shared.iter().map(|base| base.join(path))),
                SteamLibraries => {
                    let libraries = self.steam.iter().flat_map(|steam| steam_libraries(steam));
                    folders.extend(libraries.map(|library| library.join("steamapps/common")));
                }
            }
        }
        // The system tells the files of programs without the links on the way.
        let real = folders.iter().filter_map(|f| std::fs::canonicalize(f).ok());
        let real: Vec<_> = real.map(without_prefix).collect();
        folders.extend(real);
        folders.sort();
        folders.dedup();
        folders
    }
}

/// Windows writes a path that has been looked up as "\\?\C:\...".
fn without_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_str().and_then(|text| text.strip_prefix(r"\\?\"));
    text.filter(|text| !text.starts_with("UNC"))
        .map(PathBuf::from)
        .unwrap_or(path)
}

/// The folder of Steam and the others that it keeps games in.
fn steam_libraries(steam: &Path) -> Vec<PathBuf> {
    let list = steam.join("steamapps/libraryfolders.vdf");
    let mut libraries = vec![steam.to_owned()];
    if let Ok(text) = std::fs::read_to_string(list) {
        libraries.extend(library_paths(&text));
    }
    libraries
}

/// The values of "path" in a `libraryfolders.vdf`, which is made of names, texts and blocks:
/// `"1" { "path" "/srv/games" "label" "" }`.
fn library_paths(text: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    // The name that the next text is the value of.
    let mut key: Option<String> = None;
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        match char {
            '"' => {
                let mut token = String::new();
                while let Some(char) = chars.next().filter(|c| *c != '"') {
                    // "C:\\Program Files (x86)\\Steam"
                    let char = match char {
                        '\\' => chars.next(),
                        char => Some(char),
                    };
                    token.extend(char);
                }
                match key.take() {
                    Some(name) if name.eq_ignore_ascii_case("path") && !token.is_empty() => {
                        paths.push(PathBuf::from(token));
                    }
                    Some(_) => {}
                    None => key = Some(token),
                }
            }
            '{' | '}' => key = None,
            _ => {}
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variables(list: &[(&str, &str)]) -> Vec<(String, String)> {
        let owned = |(name, value): &(&str, &str)| ((*name).to_owned(), (*value).to_owned());
        list.iter().map(owned).collect()
    }

    #[test]
    fn marks_tell_the_launcher() {
        let of = |list: &[(&str, &str)]| marked_by(&variables(list)).map(|l| l.name);
        assert_eq!(of(&[("SteamAppId", "730")]), Some("Steam"));
        // Something that the user has added to Steam.
        let added = [("SteamAppId", "0"), ("SteamGameId", "1234567890")];
        assert_eq!(of(&added), Some("Steam"));
        assert_eq!(of(&[("SteamAppId", "0"), ("SteamGameId", "")]), None);
        assert_eq!(of(&[]), None);
        // Proton under another launcher.
        assert_eq!(of(&[("SteamAppId", "730"), ("UMU_ID", "umu-730")]), None);
        let heroic = [("SteamAppId", "730"), ("HEROIC_APP_NAME", "Celeste")];
        assert_eq!(of(&heroic), Some("Heroic Games Launcher"));
        assert!(marks().contains(&"SteamAppId") && marks().contains(&UMU));
    }

    #[test]
    fn each_launcher_is_found_by_its_names() {
        for launcher in LAUNCHERS {
            assert!(launcher.is_called(|name| name == launcher.name));
            let twins = LAUNCHERS.iter().filter(|l| l.name == launcher.name);
            assert_eq!(twins.count(), 1, "{}", launcher.name);
            assert!((launcher.programs.iter()).all(|p| launcher.is_program(&p.to_uppercase())));
        }
        assert!(STEAM.is_app("com.valvesoftware.steam.helper"));
        assert!(!STEAM.is_app("com.valvesoftware.SteamLink"));
    }

    #[test]
    fn libraries_are_read_from_the_list_of_steam() {
        let text = r#"
            "libraryfolders"
            {
                "0" { "path"   "/home/you/.local/share/Steam"  "label" "" "apps" { "440" "0" } }
                "1" { "path"   "D:\\Games \"new\"\\Steam" "label" "path" "contentid" "1" }
                "2" { "label" "" "path" "" }
            }
        "#;
        let paths = [r"/home/you/.local/share/Steam", r#"D:\Games "new"\Steam"#];
        assert_eq!(library_paths(text), paths.map(PathBuf::from));
        assert!(library_paths("\"path\"").is_empty());
        assert!(library_paths("\"path\" { \"a\" \"b\" }").is_empty());
    }

    #[test]
    fn folders_are_where_the_launcher_has_them() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let steam = home.join("Steam");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        let more = home.join("more");
        let list = format!(r#""0" {{ "path" "{}" }}"#, more.display()).replace('\\', "\\\\");
        std::fs::write(steam.join("steamapps/libraryfolders.vdf"), list).unwrap();
        let bases = Bases {
            home: Some(home.clone()),
            data: vec![home.join("data")],
            sandboxes: Some(home.join("boxes")),
            steam: vec![steam.clone(), home.join("nowhere")],
            ..Bases::default()
        };
        let games = |name: &str| {
            let launcher = LAUNCHERS.iter().find(|l| l.name == name).unwrap();
            bases.games(launcher)
        };
        let found = games("Steam");
        for library in [&steam, &more] {
            assert!(found.contains(&library.join("steamapps/common")));
        }
        assert_eq!(games("Heroic Games Launcher"), [home.join("Games/Heroic")]);
        let sandbox = "boxes/org.freesmlauncher.FreesmLauncher/data/FreesmLauncher";
        let freesm = [home.join(sandbox), home.join("data/FreesmLauncher")];
        assert_eq!(games("Freesm Launcher"), freesm);
        assert!(games("Lutris").is_empty());
        assert!(games("Epic Games Launcher").is_empty(), "not on this one");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_behind_a_link_counts_by_both_names() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(home.join("disk/Heroic")).unwrap();
        std::os::unix::fs::symlink(home.join("disk"), home.join("Games")).unwrap();
        let bases = Bases {
            home: Some(home.clone()),
            ..Bases::default()
        };
        let folders = [home.join("Games/Heroic"), home.join("disk/Heroic")];
        assert_eq!(bases.games(&LAUNCHERS[1]), folders);
    }
}
