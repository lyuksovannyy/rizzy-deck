//! Applications whose copies are not kept.

/// An application that something was copied in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceApp {
    /// What people call it: "Firefox".
    pub name: String,
    /// Every name the system has for it: the Wayland application id, the window class, the bundle
    /// identifier, the program.
    pub ids: Vec<String>,
}

/// Password managers, by the names that they have on the three systems. Most mark what they copy as
/// a secret as well.
pub const PASSWORD_MANAGERS: [&str; 16] = [
    "1password",
    "bitwarden",
    "com.agilebits.onepassword7",
    "com.apple.keychainaccess",
    "com.apple.Passwords",
    "dashlane",
    "enpass",
    "keepass",
    "keepassxc",
    "keeper",
    "kwalletmanager",
    "lastpass",
    "nordpass",
    "proton-pass",
    "seahorse",
    "secrets",
];

/// Whether an entry of the list means this application.
///
/// An entry matches a whole name, the program at the end of a path, or a part of a name with dots:
/// "bitwarden" means `com.bitwarden.desktop`, `/usr/bin/bitwarden` and `Bitwarden.exe`. Case does not
/// matter, nor a version at the end.
pub fn is_ignored(list: &[String], app: &SourceApp) -> bool {
    let names: Vec<String> = app
        .ids
        .iter()
        .chain([&app.name])
        .flat_map(|name| {
            let name = name.trim().to_lowercase();
            let name = name.strip_suffix(".exe").unwrap_or(&name).to_owned();
            let program = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_owned();
            let parts: Vec<String> = program.split('.').map(str::to_owned).collect();
            [name, program].into_iter().chain(parts)
        })
        .filter(|name| !name.is_empty())
        .collect();
    list.iter()
        .map(|entry| entry.trim().to_lowercase())
        .map(|entry| entry.strip_suffix(".exe").unwrap_or(&entry).to_owned())
        .filter(|entry| !entry.is_empty())
        .any(|entry| {
            names.iter().any(|name| {
                let version = name.strip_prefix(&entry);
                version.is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<String> {
        PASSWORD_MANAGERS.map(str::to_owned).into()
    }

    fn app(name: &str, ids: &[&str]) -> SourceApp {
        SourceApp {
            name: name.into(),
            ids: ids.iter().map(|id| (*id).into()).collect(),
        }
    }

    #[test]
    fn password_managers_are_known_by_any_of_their_names() {
        for id in [
            "org.keepassxc.KeePassXC",
            "/usr/bin/keepassxc",
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            "Bitwarden",
            "com.bitwarden.desktop",
            "org.kde.kwalletmanager5",
            "com.agilebits.onepassword7",
            "org.gnome.World.Secrets",
        ] {
            assert!(is_ignored(&defaults(), &app("", &[id])), "{id}");
        }
        assert!(is_ignored(&defaults(), &app("1Password", &[])));
    }

    #[test]
    fn others_are_not() {
        for id in [
            "org.kde.konsole",
            "firefox",
            "bookkeeper",
            "keepassxc-proxy",
            "",
        ] {
            assert!(!is_ignored(&defaults(), &app("", &[id])), "{id}");
        }
        let blank = [String::new(), "  ".into()];
        assert!(!is_ignored(&blank, &app("Firefox", &["firefox"])));
        assert!(!is_ignored(&blank, &SourceApp::default()));
    }
}
