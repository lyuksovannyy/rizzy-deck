//! Finding programs that others have installed, and what Windows needs to start them. Also where this
//! program is, and how a desktop entry names it.
//!
//! On Windows a name is looked for like in a terminal: many tools there are scripts, such as
//! `npm.cmd`, and `PATHEXT` lists the endings to try. [`std::process::Command`] knows only `.exe`.
//! That part does not depend on the system it runs on, so it is tested on each.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// The endings that Windows starts as they are. The other ones of `PATHEXT` are scripts and
/// documents, which the shell opens with their interpreter.
const STARTED: &str = ".COM;.EXE;.BAT;.CMD";

/// The file that starts this program again: for an AppImage the image itself, because its contents
/// are mounted at a path that is different every time.
pub fn own() -> io::Result<PathBuf> {
    let program = std::env::current_exe()?;
    if !cfg!(target_os = "linux") {
        return Ok(program);
    }
    let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let image = var("APPIMAGE").map(PathBuf::from);
    Ok(own_with(
        program,
        image,
        var("APPDIR").map(PathBuf::from).as_deref(),
    ))
}

/// `image` and `contents` are what an AppImage tells the programs in it, and those tell it to all
/// that they start. So they do not count for a `program` that is somewhere else.
fn own_with(program: PathBuf, image: Option<PathBuf>, contents: Option<&Path>) -> PathBuf {
    let is_inside = contents.is_none_or(|contents| {
        let contents = contents.canonicalize();
        contents.is_ok_and(|contents| program.starts_with(contents))
    });
    image.filter(|_| is_inside).unwrap_or(program)
}

/// The value of `Exec` in a desktop entry that starts the program at this path.
///
/// GLib, which the shortcut portal also uses, looks for the first word as it is written, with percent
/// signs still doubled, and refuses the entry because there is no such file. So for such a path the
/// first word is another program that starts this one. `env` would take a path with `=` for a variable.
pub fn command_for_desktop_entry(program: &str) -> String {
    let starter = if program.contains('%') {
        "nice -n 0 "
    } else {
        ""
    };
    format!("{starter}{}", quote_for_desktop_entry(program))
}

/// Quotes an argument for `Exec` in a desktop entry: the specification escapes quotes, backticks,
/// dollars and backslashes with a backslash, which the string type then escapes once more, and
/// doubles percent signs.
fn quote_for_desktop_entry(argument: &str) -> String {
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            '\n' => quoted.push_str(r"\n"),
            '\r' => quoted.push_str(r"\r"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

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

/// The program `name`, on Windows also without its ending, from [`directories`].
pub fn find(name: &str) -> Option<PathBuf> {
    find_in(name, &directories())
}

/// The program `name`, on Windows also without its ending, from the first of these directories that
/// has it. A name that is a path is taken as it is.
pub fn find_in(name: &str, directories: &[PathBuf]) -> Option<PathBuf> {
    all_in(name, directories).next()
}

/// Every program `name` in these directories, for whoever has to look for one that is new enough.
pub fn all_in(name: &str, directories: &[PathBuf]) -> impl Iterator<Item = PathBuf> {
    let candidates = match is_path(name) {
        true => vec![PathBuf::from(name)],
        false => directories.iter().map(|dir| dir.join(name)).collect(),
    };
    candidates.into_iter().filter_map(|file| program_at(&file))
}

/// The program at `path`, on Windows also without its ending. npm installs `tool`, a script for
/// Unix, next to `tool.cmd`, so there the ending decides.
pub fn program_at(path: &Path) -> Option<PathBuf> {
    let file = match cfg!(windows) {
        true => at(path, STARTED)?,
        false => path.to_owned(),
    };
    is_program(&file).then_some(file)
}

/// What a terminal on Windows would start or open for `name`: a program, or a script or document,
/// which [`is_program`] tells apart. Endings come from `PATHEXT`.
pub fn find_for_shell(name: &str) -> Option<PathBuf> {
    let extensions = std::env::var("PATHEXT");
    let extensions = extensions.as_deref().unwrap_or(STARTED);
    find_with(name, &directories(), extensions)
}

/// The file that `name` means: a path, or a name to look for in `dirs`. Where it has no ending of a
/// program, those in `extensions` are tried first.
fn find_with(name: &str, dirs: &[PathBuf], extensions: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if is_path(name) {
        return at(Path::new(name), extensions);
    }
    // A relative entry would depend on the current directory, where anybody may have put something.
    let mut dirs = dirs.iter().filter(|dir| dir.is_absolute());
    dirs.find_map(|dir| at(&dir.join(name), extensions))
}

fn is_path(name: &str) -> bool {
    let path = Path::new(name);
    path.components().count() > 1 || path.is_absolute()
}

/// The file at `path`, with or without an ending.
fn at(path: &Path, extensions: &str) -> Option<PathBuf> {
    if is_started(path) && path.is_file() {
        return Some(path.to_owned());
    }
    let with_extension = endings(extensions).find_map(|extension| {
        let mut name = OsString::from(path);
        name.push(".");
        name.push(extension.to_ascii_lowercase());
        let path = PathBuf::from(name);
        path.is_file().then_some(path)
    });
    with_extension.or_else(|| path.is_file().then(|| path.to_owned()))
}

fn endings(extensions: &str) -> impl Iterator<Item = &str> {
    let endings = extensions
        .split(';')
        .map(|extension| extension.trim().trim_start_matches('.'));
    endings.filter(|extension| !extension.is_empty())
}

/// Whether Windows starts a file with this name, and does not open it with the program for it.
fn is_started(path: &Path) -> bool {
    path.extension()
        .is_some_and(|own| endings(STARTED).any(|known| own.eq_ignore_ascii_case(known)))
}

/// Whether this is a file that can be run: by its permissions, and on Windows by its ending.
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
    {
        meta.is_file() && is_started(file)
    }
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
    fn an_app_image_is_started_and_not_what_is_mounted() {
        let dir = tempfile::tempdir().unwrap();
        let mounted = dir.path().canonicalize().unwrap();
        let inside = mounted.join("usr/bin/rizzy-deck");
        let image = PathBuf::from("/home/me/My Apps/deck.AppImage");
        let own = |program: &Path, image: Option<&PathBuf>, contents| {
            own_with(program.to_owned(), image.cloned(), contents)
        };
        assert_eq!(own(&inside, Some(&image), Some(&mounted)), image);
        assert_eq!(own(&inside, Some(&image), None), image);
        assert_eq!(own(&inside, None, None), inside);
        // Started from a terminal that is an AppImage.
        let installed = Path::new("/usr/bin/rizzy-deck");
        assert_eq!(own(installed, Some(&image), Some(&mounted)), installed);
        assert_eq!(
            own(installed, Some(&image), Some(Path::new("/gone"))),
            installed
        );
    }

    #[test]
    fn a_desktop_entry_gets_the_whole_path() {
        for (path, quoted) in [
            ("/opt/my deck/x", r#""/opt/my deck/x""#),
            (r#"/100% "$a"\b"#, r#""/100%% \\"\\$a\\"\\\\b""#),
            ("/a\nExec=evil", r#""/a\nExec=evil""#),
        ] {
            assert_eq!(quote_for_desktop_entry(path), quoted);
        }
    }

    #[test]
    fn a_percent_sign_is_not_in_the_first_word_of_a_desktop_entry() {
        for (path, command) in [
            ("/opt/my deck/x", r#""/opt/my deck/x""#),
            ("/a=100%/x", r#"nice -n 0 "/a=100%%/x""#),
        ] {
            assert_eq!(command_for_desktop_entry(path), command);
        }
    }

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
            find_with(name, &dirs, ".COM;.EXE;.BAT;.CMD;.VBS")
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
        assert!(!is_started(&notes));
        assert!(is_started(Path::new("a/B.EXE")) && !is_started(Path::new("a/exe")));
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
