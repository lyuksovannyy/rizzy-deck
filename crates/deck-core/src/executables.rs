//! Finding programs that others have installed.

use std::path::{Path, PathBuf};

/// Where programs are looked for: the directories of `PATH`, in order, and on macOS those of the
/// package managers, which are not in the `PATH` of what is started from the Finder.
pub fn directories() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let usual: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
    } else {
        &[]
    };
    let mut directories: Vec<PathBuf> = Vec::new();
    for directory in std::env::split_paths(&path).chain(usual.iter().map(PathBuf::from)) {
        // An empty entry would mean the current directory.
        if !directory.as_os_str().is_empty() && !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    directories
}

/// The program `name`, without ".exe", from [`directories`].
pub fn find(name: &str) -> Option<PathBuf> {
    find_in(name, &directories())
}

/// The program `name`, without ".exe", from the first of these directories that has it. A name that
/// is a path is taken as it is.
pub fn find_in(name: &str, directories: &[PathBuf]) -> Option<PathBuf> {
    all_in(name, directories).next()
}

/// Every program `name` in these directories, for whoever has to look for one that is new enough.
pub fn all_in(name: &str, directories: &[PathBuf]) -> impl Iterator<Item = PathBuf> {
    let has_path = Path::new(name).components().count() > 1;
    let direct = has_path.then(|| PathBuf::from(name));
    let suffix = std::env::consts::EXE_SUFFIX;
    let file = if name.ends_with(suffix) {
        name.to_owned()
    } else {
        format!("{name}{suffix}")
    };
    let searched = directories.iter().filter(move |_| !has_path);
    let searched = searched.map(move |directory| directory.join(&file));
    let candidates: Vec<PathBuf> = direct.into_iter().chain(searched).collect();
    candidates.into_iter().filter(|file| is_program(file))
}

/// Whether this is a file that can be run.
pub fn is_program(file: &Path) -> bool {
    let Ok(meta) = file.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    meta.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_files_that_can_be_run() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = ["a", "b", "c"].map(|name| dir.path().join(name));
        let suffix = std::env::consts::EXE_SUFFIX;
        let tool = |dir: &Path| dir.join(format!("tool{suffix}"));
        for dir in &dirs {
            std::fs::create_dir(dir).unwrap();
        }
        // Not a program: a directory, and on Unix a file without the permission.
        std::fs::create_dir(tool(&dirs[0])).unwrap();
        for dir in &dirs[1..] {
            std::fs::write(tool(dir), "").unwrap();
        }
        assert_eq!(
            find_in("tool", &dirs),
            if cfg!(unix) {
                None
            } else {
                Some(tool(&dirs[1]))
            }
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in &dirs[1..] {
                let runs = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(tool(dir), runs).unwrap();
            }
        }
        assert_eq!(find_in("tool", &dirs), Some(tool(&dirs[1])));
        let all: Vec<_> = all_in("tool", &dirs).collect();
        assert_eq!(all, [tool(&dirs[1]), tool(&dirs[2])]);
        let path = tool(&dirs[2]);
        assert_eq!(find_in(path.to_str().unwrap(), &[]), Some(path));
        assert_eq!(find_in("other", &dirs), None);
    }
}
