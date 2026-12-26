//! Applications whose copies are not kept.

use deck_core::platform::Platform;

/// An application that something was copied in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceApp {
    /// What people call it: "Firefox".
    pub name: String,
    /// Every name the system has for it: the Wayland application id, the window class, the bundle
    /// identifier, the program.
    pub ids: Vec<String>,
}

/// Where the user was when something was copied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Focus {
    /// The application, if that is known.
    pub app: Option<SourceApp>,
    /// The ones that had the focus shortly before. A password manager that minimizes itself when it
    /// has copied something is there and not in `app`.
    pub before: Vec<SourceApp>,
}

impl From<SourceApp> for Focus {
    fn from(app: SourceApp) -> Self {
        Self {
            app: Some(app),
            before: Vec::new(),
        }
    }
}

/// A password manager: what people call it, and the names it has on the three systems. Most mark
/// what they copy as a secret as well.
struct Manager {
    name: &'static str,
    ids: &'static [&'static str],
    /// The only system that has it.
    only: Option<Platform>,
}

const fn everywhere(name: &'static str, ids: &'static [&'static str]) -> Manager {
    let only = None;
    Manager { name, ids, only }
}

const fn only(system: Platform, name: &'static str, ids: &'static [&'static str]) -> Manager {
    let only = Some(system);
    Manager { name, ids, only }
}

const MANAGERS: [Manager; 15] = [
    everywhere("1Password", &["1password", "onepassword"]),
    everywhere("Bitwarden", &["bitwarden"]),
    everywhere("Dashlane", &["dashlane"]),
    everywhere("Enpass", &["enpass"]),
    everywhere("KeePass", &["keepass"]),
    everywhere("KeePassXC", &["keepassxc"]),
    everywhere(
        "Keeper",
        &["keeper", "keepersecurity", "keeperpasswordmanager"],
    ),
    everywhere("LastPass", &["lastpass"]),
    everywhere("NordPass", &["nordpass"]),
    everywhere("Proton Pass", &["protonpass", "me.proton.pass"]),
    only(Platform::Linux, "KWalletManager", &["kwalletmanager"]),
    only(Platform::Linux, "Passwords and Keys", &["seahorse"]),
    only(
        Platform::Linux,
        "Secrets",
        &["org.gnome.World.Secrets", "secrets"],
    ),
    only(
        Platform::MacOs,
        "Keychain Access",
        &["com.apple.keychainaccess"],
    ),
    only(Platform::MacOs, "Passwords", &["com.apple.Passwords"]),
];

/// The password managers of this system by their names, which [`is_ignored`] knows.
pub fn password_managers() -> Vec<String> {
    let here = Platform::current();
    let managers = MANAGERS.iter();
    let managers = managers.filter(|manager| manager.only.is_none_or(|system| system == here));
    managers.map(|manager| manager.name.to_owned()).collect()
}

/// Whether this entry of a list is one of the [`password_managers`] of any system.
pub fn is_password_manager(entry: &str) -> bool {
    manager(entry).is_some()
}

fn manager(entry: &str) -> Option<&'static Manager> {
    let entry = parts(entry);
    MANAGERS.iter().find(|manager| parts(manager.name) == entry)
}

/// The parts of a name between its dots, without case, spaces, hyphens and ".exe". Of a path only
/// the program counts.
fn parts(name: &str) -> Vec<String> {
    let name = name.trim().to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let program = name.rsplit(['/', '\\']).next().unwrap_or(name);
    program
        .split('.')
        .map(|part| part.replace([' ', '-', '_'], ""))
        .filter(|part| !part.is_empty())
        .collect()
}

/// Whether the entry is somewhere in the name, whole parts only, with a version at the end or not.
fn is_in(entry: &[String], name: &[String]) -> bool {
    let Some((last, first)) = entry.split_last() else {
        return false;
    };
    name.windows(entry.len()).any(|window| {
        let version = window[first.len()].strip_prefix(last.as_str());
        window[..first.len()] == *first
            && version.is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// Whether an entry of the list means this application.
///
/// An entry matches a whole name, the program at the end of a path, or a part of a name with dots:
/// "bitwarden" means `com.bitwarden.desktop`, `/usr/bin/bitwarden` and `Bitwarden.exe`. Case, spaces,
/// hyphens and a version at the end do not matter. One of the [`password_managers`] means that
/// program under all of its names.
pub fn is_ignored(list: &[String], app: &SourceApp) -> bool {
    let names: Vec<_> = (app.ids.iter().chain([&app.name]))
        .map(|name| parts(name))
        .collect();
    let is_app = |entry: &str| {
        let entry = parts(entry);
        names.iter().any(|name| is_in(&entry, name))
    };
    list.iter().any(|entry| match manager(entry) {
        Some(manager) => manager.ids.iter().any(|id| is_app(id)),
        None => is_app(entry),
    })
}

/// [`is_ignored`] for what an application marked as a secret. That a password manager is on the list
/// does not matter then: what becomes of passwords is a setting of its own, and the list is for what
/// is copied there without a mark.
pub fn is_ignored_for_secrets(list: &[String], app: &SourceApp) -> bool {
    let others = list.iter().filter(|entry| !is_password_manager(entry));
    is_ignored(&others.cloned().collect::<Vec<_>>(), app)
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The names of every system.
    fn all() -> Vec<String> {
        MANAGERS.map(|manager| manager.name.to_owned()).into()
    }

    fn app(name: &str, ids: &[&str]) -> SourceApp {
        SourceApp {
            name: name.into(),
            ids: ids.iter().map(|id| (*id).into()).collect(),
        }
    }

    /// The ids with dots are those of the packages on Flathub and in Homebrew.
    #[test]
    fn password_managers_are_known_by_any_of_their_names() {
        for id in [
            "org.keepassxc.KeePassXC",
            "/usr/bin/keepassxc",
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            "Bitwarden",
            "com.bitwarden.desktop",
            "org.kde.kwalletmanager",
            "org.kde.kwalletmanager5",
            "com.onepassword.OnePassword",
            "com.1password.1password",
            "com.agilebits.onepassword7",
            "io.enpass.Enpass",
            "com.nordpass.NordPass",
            "org.gnome.World.Secrets",
            "org.gnome.seahorse.Application",
            "me.proton.Pass",
            "me.proton.pass.electron",
            "Proton Pass",
            "/opt/proton-pass/Proton Pass",
            "ProtonPass.exe",
            "proton-pass",
            "KeeperPasswordManager.exe",
            "keeperpasswordmanager",
            "com.keepersecurity.passwordmanager",
            "Keeper Password Manager",
            "com.apple.keychainaccess",
            "com.apple.Passwords",
        ] {
            assert!(is_ignored(&all(), &app("", &[id])), "{id}");
        }
        assert!(is_ignored(&all(), &app("1Password", &[])));
    }

    #[test]
    fn others_are_not() {
        for id in [
            "org.kde.konsole",
            "firefox",
            "bookkeeper",
            "keepassxc-proxy",
            "me.proton.Mail",
            "",
            "...",
        ] {
            assert!(!is_ignored(&all(), &app("", &[id])), "{id}");
        }
        let blank = [String::new(), "  ".into(), ".".into()];
        assert!(!is_ignored(&blank, &app("Firefox", &["firefox"])));
        assert!(!is_ignored(&blank, &SourceApp::default()));
    }

    #[test]
    fn secrets_come_from_password_managers_unless_the_user_named_the_app() {
        let list = ["KeePassXC".to_owned(), "Signal".to_owned()];
        assert!(!is_ignored_for_secrets(
            &list,
            &app("KeePassXC", &["keepassxc"])
        ));
        assert!(is_ignored_for_secrets(&list, &app("Signal", &["signal"])));
    }

    #[test]
    fn an_entry_of_the_user_is_a_name_an_id_or_a_file() {
        let firefox = app(
            "Firefox",
            &["org.mozilla.firefox", "/usr/lib/firefox/firefox"],
        );
        for entry in ["Fire Fox", "org.mozilla.firefox", "/usr/bin/firefox"] {
            assert!(is_ignored(&[entry.into()], &firefox), "{entry}");
        }
        for entry in ["fire", "org.mozilla.thunderbird", "firefox.org"] {
            assert!(!is_ignored(&[entry.into()], &firefox), "{entry}");
        }
    }

    #[test]
    fn every_name_is_known_and_stands_for_one_program() {
        let here = password_managers();
        assert!(here.len() >= 10);
        assert!(here.iter().all(|name| is_password_manager(name)));
        assert!(!is_password_manager("Firefox"));
        let mut names = all();
        names.dedup();
        assert_eq!(names.len(), MANAGERS.len());
    }
}
