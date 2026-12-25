//! Finding programs the way Windows does, for [`std::process::Command`], which knows only `.exe`.
//!
//! Many tools there are scripts, such as `npm.cmd`. In a terminal their name is enough, because
//! `PATHEXT` lists the endings to try. Nothing here depends on the system, so it is tested on each.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// What `PATHEXT` is taken for when it is not set.
pub const DEFAULT_EXTENSIONS: &str = ".COM;.EXE;.BAT;.CMD";

/// The endings that Windows starts as they are. The other ones of `PATHEXT` are scripts, which the
/// shell opens with their interpreter.
const STARTED: [&str; 4] = ["com", "exe", "bat", "cmd"];

/// Whether this can be started, and does not have to be opened with the program for it.
pub fn is_program(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        STARTED
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// The file that `name` means: a path, or a name to look for in `dirs`, which are those of `PATH`.
/// Where it has no ending of a program, those in `extensions`, the value of `PATHEXT`, are tried
/// first: npm installs `tool`, a script for Unix, next to `tool.cmd`.
pub fn find(
    name: &str,
    dirs: impl IntoIterator<Item = PathBuf>,
    extensions: &str,
) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let path = Path::new(name);
    if path.components().count() > 1 || path.is_absolute() {
        return at(path, extensions);
    }
    dirs.into_iter()
        // An empty entry would mean the current directory, where anybody may have put something.
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| at(&dir.join(name), extensions))
}

/// The file at `path`, with or without an ending.
fn at(path: &Path, extensions: &str) -> Option<PathBuf> {
    if is_program(path) && path.is_file() {
        return Some(path.to_owned());
    }
    let with_extension = extensions
        .split(';')
        .map(|extension| extension.trim().trim_start_matches('.'))
        .filter(|extension| !extension.is_empty())
        .find_map(|extension| {
            let mut name = OsString::from(path);
            name.push(".");
            name.push(extension.to_ascii_lowercase());
            let path = PathBuf::from(name);
            path.is_file().then_some(path)
        });
    with_extension.or_else(|| path.is_file().then(|| path.to_owned()))
}

/// Arguments as one text that nearly all Windows programs take apart into the same ones again, by
/// the rules of `CommandLineToArgvW`.
pub fn join_arguments<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> String {
    let mut line = String::new();
    for arg in args {
        let arg = arg.as_ref();
        if !line.is_empty() {
            line.push(' ');
        }
        if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
            line.push_str(arg);
            continue;
        }
        line.push('"');
        let mut backslashes = 0;
        for character in arg.chars() {
            match character {
                '\\' => backslashes += 1,
                // Backslashes count as such, except before a quote.
                '"' => {
                    line.extend(std::iter::repeat_n('\\', backslashes + 1));
                    backslashes = 0;
                }
                _ => backslashes = 0,
            }
            line.push(character);
        }
        line.extend(std::iter::repeat_n('\\', backslashes));
        line.push('"');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_finds_what_a_terminal_would_start() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        for path in [
            first.join("npm"),
            first.join("npm.cmd"),
            first.join("notes.txt"),
            second.join("npm.exe"),
            second.join("tool.exe"),
            second.join("python3.13.exe"),
            second.join("script.vbs"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let find = |name: &str| {
            let dirs = [PathBuf::new(), first.clone(), second.clone()];
            find(name, dirs, ".COM;.EXE;.BAT;.CMD;.VBS")
        };
        assert_eq!(find("npm"), Some(first.join("npm.cmd")));
        assert_eq!(find("npm.exe"), Some(second.join("npm.exe")));
        assert_eq!(find("tool"), Some(second.join("tool.exe")));
        assert_eq!(find("python3.13"), Some(second.join("python3.13.exe")));
        assert_eq!(find("script"), Some(second.join("script.vbs")));
        assert_eq!(find("missing"), None);
        assert_eq!(find(""), None);
        // A path, complete or without its ending, and a document.
        let path = |path: PathBuf| path.to_str().unwrap().to_owned();
        assert_eq!(
            find(&path(second.join("tool"))),
            Some(second.join("tool.exe"))
        );
        let notes = find(&path(first.join("notes.txt"))).unwrap();
        assert!(!is_program(&notes));
        assert!(is_program(Path::new("a/B.EXE")) && !is_program(Path::new("a/exe")));
    }

    #[test]
    fn arguments_survive_as_one_text() {
        for (args, line) in [
            (&["-a", "b"][..], "-a b"),
            (&["a b", ""], r#""a b" """#),
            (&[r#"say "hi""#], r#""say \"hi\"""#),
            (&[r"C:\dir\"], r"C:\dir\"),
            (&[r"C:\a dir\"], r#""C:\a dir\\""#),
            (&[r#"a\"b"#], r#""a\\\"b""#),
        ] {
            assert_eq!(join_arguments(args), line);
        }
    }
}
