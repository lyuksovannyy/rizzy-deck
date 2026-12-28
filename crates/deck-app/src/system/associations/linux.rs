//! `mimeapps.list` and the launcher entry.

use super::{AssociationError, Group, Share, Standing};
use deck_palette::apps::xdg::{self, Defaults, XdgEnv};
use std::io::ErrorKind;
use std::process::{Command, Stdio};

/// The launcher entry that `packaging/linux` installs. The one for the shortcuts portal has another name and no
/// types.
const ENTRY: &str = "rizzy-deck.desktop";

pub fn look() -> Standing {
    look_in(&XdgEnv::from_env())
}

pub fn make_default(groups: &[Group]) -> Result<(), AssociationError> {
    make_default_with(Command::new("xdg-mime"), groups)?;
    match look() {
        Standing::Here(shares) if !has_all(&shares, groups) => Err(AssociationError::Kept),
        _ => Ok(()),
    }
}

fn look_in(env: &XdgEnv) -> Standing {
    let mut entries = xdg::desktop_files(env).into_iter();
    let entry = entries.find(|entry| entry.id == ENTRY && entry.is_installed(env));
    let Some(entry) = entry else {
        return Standing::ByHand(
            "The application menu does not know Rizzy Deck, so files cannot be opened with it yet. For the download, \
             its install.sh changes that, and for an AppImage scripts/make-desktop-entry.sh of the project."
                .into(),
        );
    };
    if entry.list("MimeType").is_empty() {
        return Standing::ByHand(
            "The entry in the application menu is from an older version that could not open files. Install this \
             version again."
                .into(),
        );
    }
    let defaults = Defaults::load(env);
    Standing::Here(Group::ALL.map(|group| share(&defaults, group)))
}

fn share(defaults: &Defaults, group: Group) -> Share {
    let (mut ours, mut others) = (false, false);
    for mimes in group.mimes() {
        // A type has several names, and a desktop may only have written one of them. Nobody else must have another.
        let chosen = mimes.iter().filter_map(|mime| defaults.of(&[mime]));
        let mut chosen = chosen.map(|id| id == ENTRY).peekable();
        match chosen.peek().is_some() && chosen.all(|is_ours| is_ours) {
            true => ours = true,
            false => others = true,
        }
    }
    match (ours, others) {
        (true, false) => Share::All,
        (true, true) => Share::Some,
        (false, _) => Share::None,
    }
}

fn has_all(shares: &[Share; 3], groups: &[Group]) -> bool {
    let mut each = Group::ALL.iter().zip(shares);
    each.all(|(group, share)| *share == Share::All || !groups.contains(group))
}

fn make_default_with(mut program: Command, groups: &[Group]) -> Result<(), AssociationError> {
    let mimes = groups.iter().flat_map(|group| group.mimes()).flatten();
    let output = program
        .args(["default", ENTRY])
        .args(mimes)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => AssociationError::NoTool,
            _ => AssociationError::Start(error),
        })?;
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let last = text.lines().rfind(|line| !line.trim().is_empty());
    Err(AssociationError::Failed(match last {
        Some(last) => last.trim().to_owned(),
        None => output.status.to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const OURS: &str = include_str!("../../../../../packaging/linux/rizzy-deck.desktop");

    fn env(folder: &Path) -> XdgEnv {
        XdgEnv {
            data_dirs: vec![folder.join("share")],
            config_dirs: vec![folder.join("config")],
            desktops: vec!["KDE".into()],
            ..XdgEnv::default()
        }
    }

    fn write(file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn list(groups: &[Group], id: &str) -> String {
        let mimes = groups.iter().flat_map(|group| group.mimes()).flatten();
        let lines = mimes.map(|mime| format!("{mime}={id};\n"));
        format!("[Default Applications]\n{}", lines.collect::<String>())
    }

    #[test]
    fn the_shares_are_those_of_the_list() {
        use Share::{All, None, Some};
        let folder = tempfile::tempdir().unwrap();
        let env = env(folder.path());
        let apps = folder.path().join("share/applications");
        let chosen = folder.path().join("config/mimeapps.list");
        assert!(matches!(look_in(&env), Standing::ByHand(_)));
        // One of an older version.
        let old: Vec<_> = OURS.lines().filter(|it| !it.starts_with("Mime")).collect();
        write(&apps.join(ENTRY), &old.join("\n"));
        assert!(matches!(look_in(&env), Standing::ByHand(_)));

        write(&apps.join(ENTRY), OURS);
        write(&apps.join("other.desktop"), OURS);
        assert_eq!(look_in(&env), Standing::Here([None; 3]));
        write(&chosen, &list(&[Group::Pictures, Group::Sounds], ENTRY));
        assert_eq!(look_in(&env), Standing::Here([All, None, All]));
        // One type by one of its names, as the settings of KDE write it.
        let one =
            "[Default Applications]\nvideo/matroska=rizzy-deck.desktop\nimage/bmp=other.desktop\n";
        write(&chosen, one);
        assert_eq!(look_in(&env), Standing::Here([None, Some, None]));
        let mut all = list(&Group::ALL, ENTRY);
        all = all.replace("image/bmp=rizzy-deck", "image/bmp=other");
        write(&chosen, &all);
        assert_eq!(look_in(&env), Standing::Here([Some, All, All]));
        // The list of the desktop goes before the general one, unless its program is gone.
        let of_kde = folder.path().join("config/kde-mimeapps.list");
        write(&of_kde, &list(&[Group::Videos], "other.desktop"));
        assert_eq!(look_in(&env), Standing::Here([Some, None, All]));
        write(&of_kde, &list(&[Group::Videos], "gone.desktop"));
        assert_eq!(look_in(&env), Standing::Here([Some, All, All]));
        assert!(has_all(&[Some, All, All], &[Group::Videos, Group::Sounds]));
        assert!(!has_all(&[Some, All, All], &[Group::Pictures]));
    }

    #[test]
    fn the_tool_gets_the_types_that_were_asked_for() {
        let folder = tempfile::tempdir().unwrap();
        let said = folder.path().join("said");
        let shell = |script: &str| {
            let mut shell = Command::new("sh");
            shell.args(["-c", script, "xdg-mime"]).env("SAID", &said);
            shell
        };
        make_default_with(shell(r#"echo "$*" >"$SAID""#), &[Group::Videos]).unwrap();
        let said = std::fs::read_to_string(&said).unwrap();
        assert!(
            said.starts_with("default rizzy-deck.desktop video/mp4 "),
            "{said}"
        );
        assert!(
            !said.contains("image/") && !said.contains("audio/"),
            "{said}"
        );

        let failed = make_default_with(shell("echo no such file >&2; exit 4"), &Group::ALL);
        assert_eq!(
            failed.unwrap_err().to_string(),
            "xdg-mime failed: no such file"
        );
        let missing = make_default_with(Command::new("/nowhere/xdg-mime"), &Group::ALL);
        assert!(matches!(missing, Err(AssociationError::NoTool)));
    }
}
