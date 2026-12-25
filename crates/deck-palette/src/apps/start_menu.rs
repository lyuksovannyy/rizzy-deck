//! Shortcuts in the Windows Start Menu. Not run on Windows yet; listing them is tested on every OS.
//!
//! A shortcut is not read: the shell opens it, which honors everything it says (arguments, working
//! directory, elevation, window state), and it also knows its icon.

use super::{App, Launch};
use crate::item::Icon;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const DEPTH: usize = 6;

/// Both Start Menu directories, the user's first.
pub fn system_dirs() -> Vec<PathBuf> {
    ["APPDATA", "ProgramData"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs"))
        .collect()
}

/// Finds the shortcuts in `dirs`. When both have the same one, the first counts.
pub fn scan(dirs: &[PathBuf]) -> Vec<App> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect(dir, DEPTH, &mut files);
        for file in files {
            let Ok(relative) = file.strip_prefix(dir) else {
                continue;
            };
            let id = relative.to_string_lossy().replace('\\', "/").to_lowercase();
            if let Some(app) = shortcut(&file, relative, &id)
                && seen.insert(id)
            {
                apps.push(app);
            }
        }
    }
    apps
}

fn collect(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            if depth > 0 {
                collect(&path, depth - 1, files);
            }
        } else {
            files.push(path);
        }
    }
}

fn shortcut(file: &Path, relative: &Path, id: &str) -> Option<App> {
    let extension = file.extension()?.to_str()?.to_ascii_lowercase();
    // Programs, ClickOnce programs, and addresses, which is what games of Steam have.
    if !matches!(extension.as_str(), "lnk" | "appref-ms" | "url") {
        return None;
    }
    let name = file.file_stem()?.to_str()?.trim().to_owned();
    let lower = name.to_lowercase();
    if name.is_empty() || lower.starts_with("uninstall ") || lower == "uninstall" {
        return None;
    }
    let folder = relative
        .parent()
        .and_then(Path::file_name)
        .map(|folder| folder.to_string_lossy().into_owned())
        .filter(|folder| *folder != name);
    Some(App {
        id: id.to_owned(),
        name,
        description: String::new(),
        keywords: folder.into_iter().collect(),
        icon: Some(Icon::FileIcon(file.to_owned())),
        path: Some(file.to_owned()),
        launch: Launch::Open(file.to_owned()),
        actions: Vec::new(),
    })
}

/// Adds packaged apps, given as (name, application user model id) of `shell:AppsFolder`. That
/// folder also lists the shortcuts, whose ids have no "!".
pub fn with_packaged(
    mut apps: Vec<App>,
    listed: impl IntoIterator<Item = (String, String)>,
) -> Vec<App> {
    let mut seen: HashSet<String> = apps.iter().map(|app| app.name.to_lowercase()).collect();
    for (name, aumid) in listed {
        if !aumid.contains('!') || !seen.insert(name.to_lowercase()) {
            continue;
        }
        let target = PathBuf::from(format!(r"shell:AppsFolder\{aumid}"));
        apps.push(App {
            id: aumid,
            name,
            description: String::new(),
            keywords: Vec::new(),
            icon: Some(Icon::FileIcon(target.clone())),
            path: None,
            launch: Launch::Open(target),
            actions: Vec::new(),
        });
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_of_both_menus_are_found_once() {
        let dir = tempfile::tempdir().unwrap();
        let (user, machine) = (dir.path().join("user"), dir.path().join("machine"));
        let touch = |path: PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        };
        touch(user.join("Firefox.lnk"));
        touch(user.join("Steam/Portal.url"));
        touch(machine.join("firefox.LNK"));
        touch(machine.join("Git/Git Bash.lnk"));
        touch(machine.join("Git/Uninstall Git.lnk"));
        touch(machine.join("Git/desktop.ini"));
        let apps = scan(&[user.clone(), machine]);
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Firefox", "Portal", "Git Bash"]);
        assert_eq!(apps[0].launch, Launch::Open(user.join("Firefox.lnk")));
        assert_eq!(apps[2].id, "git/git bash.lnk");
        assert_eq!(apps[2].keywords, ["Git"]);

        let apps = with_packaged(
            apps,
            [
                ("Firefox".into(), "308046B0AF4A39CB".into()),
                (
                    "Calculator".into(),
                    "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(),
                ),
            ],
        );
        assert_eq!(apps.len(), 4);
        assert_eq!(
            apps[3].launch,
            Launch::Open(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into())
        );
    }
}
