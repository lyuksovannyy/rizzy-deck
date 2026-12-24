//! macOS application bundles. Not run on macOS yet; reading them is tested on every OS.

use super::{App, Launch};
use crate::item::Icon;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// How deep to look for bundles below an `Applications` directory: some vendors use a folder.
const DEPTH: usize = 2;

/// Where macOS keeps programs, the user's first.
pub fn system_dirs() -> Vec<PathBuf> {
    let home = std::env::home_dir().map(|home| home.join("Applications"));
    let shared = [
        "/Applications",
        "/System/Applications",
        // Safari lives here since macOS 13.
        "/System/Cryptexes/App/System/Applications",
        "/System/Library/CoreServices/Finder.app",
        "/System/Library/CoreServices/Applications",
    ];
    home.into_iter()
        .chain(shared.into_iter().map(PathBuf::from))
        .collect()
}

/// Finds the bundles in `dirs`; an entry may also be a bundle itself. Of two with the same bundle
/// id, the first one counts.
pub fn scan(dirs: &[PathBuf]) -> Vec<App> {
    let mut found = Vec::new();
    for dir in dirs {
        collect(dir, DEPTH, &mut found);
    }
    let mut seen = HashSet::new();
    found.retain(|app: &App| seen.insert(app.id.clone()));
    found
}

fn collect(path: &Path, depth: usize, found: &mut Vec<App>) {
    if path.extension().is_some_and(|ext| ext == "app") {
        found.extend(read(path));
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect(&path, depth - 1, found);
        }
    }
}

/// Reads one bundle. One without a readable `Info.plist`, such as an iOS app, goes by its file
/// name.
pub fn read(path: &Path) -> Option<App> {
    let stem = path.file_stem()?.to_str()?.to_owned();
    let info = plist::Value::from_file(path.join("Contents/Info.plist")).ok();
    let info = info.as_ref().and_then(plist::Value::as_dictionary);
    let text = |key: &str| {
        let text = info?.get(key)?.as_string()?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let name = text("CFBundleDisplayName")
        .or_else(|| text("CFBundleName"))
        .unwrap_or_else(|| stem.clone());
    // Finder shows the file name, so that finds it as well.
    let mut keywords: Vec<String> = Vec::new();
    for word in [Some(stem), text("CFBundleName")].into_iter().flatten() {
        if word != name && !keywords.contains(&word) {
            keywords.push(word);
        }
    }
    Some(App {
        id: text("CFBundleIdentifier").unwrap_or_else(|| path.to_string_lossy().into_owned()),
        name,
        description: String::new(),
        keywords,
        icon: Some(Icon::FileIcon(path.to_owned())),
        path: Some(path.to_owned()),
        launch: Launch::Open(path.to_owned()),
        actions: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(path: &Path, entries: &[(&str, &str)]) {
        std::fs::create_dir_all(path.join("Contents")).unwrap();
        let mut info = plist::Dictionary::new();
        for (key, value) in entries {
            info.insert((*key).into(), (*value).into());
        }
        plist::Value::Dictionary(info)
            .to_file_binary(path.join("Contents/Info.plist"))
            .unwrap();
    }

    #[test]
    fn bundles_are_found_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let (user, system) = (dir.path().join("user"), dir.path().join("system"));
        bundle(
            &system.join("Visual Studio Code.app"),
            &[
                ("CFBundleName", "Code"),
                ("CFBundleIdentifier", "com.microsoft.VSCode"),
            ],
        );
        bundle(
            &system.join("Utilities/Terminal.app"),
            &[("CFBundleIdentifier", "com.apple.Terminal")],
        );
        // Not descended into.
        bundle(
            &system.join("Visual Studio Code.app/Contents/Helper.app"),
            &[],
        );
        bundle(
            &user.join("Terminal.app"),
            &[
                ("CFBundleDisplayName", "My Terminal"),
                ("CFBundleIdentifier", "com.apple.Terminal"),
            ],
        );
        std::fs::create_dir_all(user.join("Broken.app")).unwrap();
        let apps = scan(&[user.clone(), system, dir.path().join("missing")]);
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Broken", "My Terminal", "Code"]);
        assert_eq!(apps[1].path, Some(user.join("Terminal.app")));
        assert_eq!(apps[1].keywords, ["Terminal"]);
        assert_eq!(apps[2].id, "com.microsoft.VSCode");
        assert_eq!(apps[2].keywords, ["Visual Studio Code"]);
        assert!(apps[0].id.ends_with("Broken.app"));
    }
}
