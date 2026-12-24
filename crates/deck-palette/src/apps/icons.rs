//! Finding the file of a theme icon, after the freedesktop.org Icon Theme Specification, for all
//! wanted names at once: each directory is read a single time.

use super::xdg::{KeyFile, XdgEnv, theme_icon};
use crate::item::Icon;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The size icons are wanted in: rows show 20 to 32 px, on displays of up to double density.
const SIZE: i32 = 64;

/// The files of a set of icons.
#[derive(Debug, Default)]
pub struct IconFinder {
    files: HashMap<String, PathBuf>,
}

impl IconFinder {
    /// Looks up `names` in the user's theme, those it inherits from, "hicolor" and `pixmaps`.
    pub fn new(env: &XdgEnv, names: HashSet<String>) -> Self {
        let names: HashSet<String> = names
            .iter()
            .filter(|name| !name.contains('/'))
            .map(|name| bare(name).to_owned())
            .collect();
        let mut bases: Vec<PathBuf> = env.home.iter().map(|home| home.join(".icons")).collect();
        bases.extend(env.data_dirs.iter().map(|dir| dir.join("icons")));
        let mut finder = Self::default();
        let mut queue = theme_names(env);
        let mut done = HashSet::new();
        // "hicolor" is everybody's last resort.
        while let Some(theme) = (!queue.is_empty()).then(|| queue.remove(0)) {
            if theme == "hicolor" || !done.insert(theme.clone()) {
                continue;
            }
            let parents = finder.add_theme(&bases, &theme, &names);
            // Depth first: a parent of this theme comes before the next theme.
            queue.splice(0..0, parents);
        }
        finder.add_theme(&bases, "hicolor", &names);
        let mut loose = HashMap::new();
        for dir in &env.data_dirs {
            collect(&dir.join("pixmaps"), 0, &names, &mut loose);
        }
        finder.add(loose);
        finder
    }

    /// The icon for an `Icon` key: a path, or a name.
    pub fn find(&self, name: &str) -> Option<Icon> {
        if name.is_empty() {
            return None;
        }
        if name.starts_with('/') {
            let path = Path::new(name);
            return (is_image(path) && path.is_file()).then(|| Icon::Image(path.to_owned()));
        }
        let name = bare(name);
        Some(match self.files.get(name) {
            Some(file) => Icon::Image(file.clone()),
            None => theme_icon(name),
        })
    }

    /// Adds what the theme has and no earlier theme had; returns the themes it inherits from.
    fn add_theme(
        &mut self,
        bases: &[PathBuf],
        theme: &str,
        names: &HashSet<String>,
    ) -> Vec<String> {
        let dirs: Vec<_> = bases.iter().map(|base| base.join(theme)).collect();
        let index = dirs
            .iter()
            .find_map(|dir| KeyFile::load(&dir.join("index.theme")));
        let Some(index) = index else {
            return Vec::new();
        };
        let list = |key| -> Vec<String> {
            let list = index.raw("Icon Theme", key).unwrap_or_default().split(',');
            let list = list.map(str::trim).filter(|item| !item.is_empty());
            list.map(str::to_owned).collect()
        };
        let mut best = HashMap::new();
        for sub in list("Directories")
            .into_iter()
            .chain(list("ScaledDirectories"))
        {
            // Guards against "../..".
            if Path::new(&sub).components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            }) {
                continue;
            }
            let distance = distance(&index, &sub);
            for dir in &dirs {
                collect(&dir.join(&sub), distance, names, &mut best);
            }
        }
        self.add(best);
        list("Inherits")
    }

    fn add(&mut self, found: HashMap<String, (i32, PathBuf)>) {
        for (name, (_, path)) in found {
            self.files.entry(name).or_insert(path);
        }
    }
}

/// Some entries wrongly give a file name.
fn bare(name: &str) -> &str {
    [".png", ".svg", ".xpm"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(name)
}

fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext, "png" | "svg"))
}

fn collect(
    dir: &Path,
    distance: i32,
    names: &HashSet<String>,
    best: &mut HashMap<String, (i32, PathBuf)>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !names.contains(name) || !is_image(&path) {
            continue;
        }
        if best.get(name).is_none_or(|(known, _)| distance < *known) {
            best.insert(name.to_owned(), (distance, path));
        }
    }
}

/// How far the icons of a directory are from the wanted size. Shrinking an icon looks better than
/// blowing one up.
fn distance(index: &KeyFile, dir: &str) -> i32 {
    let number = |key| -> Option<i32> { index.raw(dir, key)?.trim().parse().ok() };
    let scale = number("Scale").unwrap_or(1).max(1);
    let size = number("Size").unwrap_or(0);
    let (min, max) = match index.raw(dir, "Type").unwrap_or("Threshold") {
        "Scalable" => (
            number("MinSize").unwrap_or(size),
            number("MaxSize").unwrap_or(size),
        ),
        "Fixed" => (size, size),
        _ => {
            let threshold = number("Threshold").unwrap_or(2);
            (size - threshold, size + threshold)
        }
    };
    let (min, max) = (min.saturating_mul(scale), max.saturating_mul(scale));
    if SIZE < min {
        min - SIZE
    } else if SIZE > max {
        (SIZE - max).saturating_mul(4)
    } else {
        0
    }
}

/// The user's icon theme and what the desktop uses without a choice.
fn theme_names(env: &XdgEnv) -> Vec<String> {
    let setting = |file: &str, group: &str, key: &str| {
        env.config_dirs
            .iter()
            .find_map(|dir| KeyFile::load(&dir.join(file))?.string(group, key))
            .map(|name| name.trim_matches('"').to_owned())
            .filter(|name| !name.is_empty() && !name.contains('/'))
    };
    let kde = || setting("kdeglobals", "Icons", "Theme").or(Some("breeze".into()));
    let gtk = || {
        setting("gtk-4.0/settings.ini", "Settings", "gtk-icon-theme-name")
            .or_else(|| setting("gtk-3.0/settings.ini", "Settings", "gtk-icon-theme-name"))
            .or(Some("Adwaita".into()))
    };
    let themes = if env.desktops.iter().any(|desktop| desktop == "KDE") {
        [kde(), gtk()]
    } else {
        [gtk(), kde()]
    };
    themes.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::super::xdg::tests::write;
    use super::*;

    #[test]
    fn icons_come_from_the_theme_its_parents_and_hicolor() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let env = XdgEnv {
            data_dirs: vec![root.join("share")],
            config_dirs: vec![root.join("config")],
            desktops: vec!["KDE".into()],
            ..XdgEnv::default()
        };
        write(root.join("config/kdeglobals"), "[Icons]\nTheme=mine\n");
        let icons = root.join("share/icons");
        write(
            icons.join("mine/index.theme"),
            "[Icon Theme]\nInherits=parent,hicolor\nDirectories=apps/16,apps/s\n\
             [apps/16]\nSize=16\nType=Fixed\n[apps/s]\nSize=48\nMinSize=16\nMaxSize=256\nType=Scalable\n",
        );
        write(
            icons.join("parent/index.theme"),
            "[Icon Theme]\nInherits=mine\nDirectories=32,128\n[32]\nSize=32\n[128]\nSize=128\n",
        );
        write(
            icons.join("hicolor/index.theme"),
            "[Icon Theme]\nDirectories=48x48/apps,../../x\n[48x48/apps]\nSize=48\n",
        );
        for file in [
            "mine/apps/16/a.png",
            "mine/apps/s/a.svg",
            "parent/32/b.png",
            "parent/128/b.png",
            "parent/32/a.png",
            "hicolor/48x48/apps/c.png",
            "hicolor/48x48/apps/b.png",
        ] {
            write(icons.join(file), "");
        }
        write(root.join("share/pixmaps/d.png"), "");
        let names = ["a", "b", "c.png", "d", "e"].map(str::to_owned);
        let finder = IconFinder::new(&env, names.into_iter().collect());
        let find = |name: &str| match finder.find(name) {
            Some(Icon::Image(path)) => path
                .strip_prefix(root.join("share"))
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            other => format!("{other:?}"),
        };
        assert_eq!(find("a"), "icons/mine/apps/s/a.svg");
        assert_eq!(find("b"), "icons/parent/128/b.png");
        assert_eq!(find("c.png"), "icons/hicolor/48x48/apps/c.png");
        assert_eq!(find("d"), "pixmaps/d.png");
        assert_eq!(finder.find("e"), Some(Icon::Theme("e".into())));
        assert_eq!(finder.find("/no/such.png"), None);
    }
}
