//! XDG autostart.

use super::{remove, write_if_changed};
use std::io;
use std::path::{Path, PathBuf};

pub fn enable(executable: &Path) -> io::Result<()> {
    write_if_changed(&file()?, &desktop_entry(executable)?)
}

pub fn disable() -> io::Result<()> {
    remove(&file()?)
}

fn file() -> io::Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "there is no home directory"))?;
    Ok(config.join("autostart/rizzy-deck.desktop"))
}

fn desktop_entry(executable: &Path) -> io::Result<String> {
    let path = executable.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path of the program is not valid UTF-8",
        )
    })?;
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Rizzy Deck\n\
         Comment=Command palette, macros, soundboard, mixer and recorder\n\
         Exec={}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        quote(path)
    ))
}

/// Quotes an argument for `Exec`: the desktop entry specification escapes quotes, backticks,
/// dollars and backslashes with a backslash, which the string type then escapes once more, and
/// doubles percent signs.
fn quote(argument: &str) -> String {
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_quoted() {
        let entry = desktop_entry(Path::new(r#"/opt/100% "deck"/rizzy-deck"#)).unwrap();
        assert!(
            entry.contains("\nExec=\"/opt/100%% \\\\\"deck\\\\\"/rizzy-deck\"\n"),
            "{entry}"
        );
    }

    #[test]
    fn writes_and_removes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("autostart/x.desktop");
        write_if_changed(&path, "one").unwrap();
        write_if_changed(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        remove(&path).unwrap();
        remove(&path).unwrap();
        assert!(!path.exists());
    }
}
