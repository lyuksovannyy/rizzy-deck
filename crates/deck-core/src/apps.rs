//! Whether an application is on a list that the user wrote, such as the one of apps whose copies are
//! not kept.
//!
//! An entry is the name of an application as people write it, one of the names that the system has for
//! it, or a pattern with `*`. [`is_on`] takes all of them. [`fits`] is the stricter rule of macros,
//! which compares whole names only.

use crate::platform::Platform;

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

/// The password managers of this system by their names, which [`is_on`] knows.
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

/// Whether an entry of the list means the application with these names: its name for people, the
/// Wayland application id, the window class, the bundle identifier, the program or its path.
///
/// An entry matches a whole name, the program at the end of a path, or a part of a name with dots:
/// "bitwarden" means `com.bitwarden.desktop`, `/usr/bin/bitwarden` and `Bitwarden.exe`. Case, spaces,
/// hyphens and a version at the end do not matter. One of the [`password_managers`] means that
/// program under all of its names. An entry with `*` has to [fit](fits) a whole name, or the program at
/// the end of a path.
pub fn is_on<S: AsRef<str>>(list: &[S], names: &[&str]) -> bool {
    let split: Vec<_> = names.iter().map(|name| parts(name)).collect();
    let is_app = |entry: &str| {
        let entry = parts(entry);
        split.iter().any(|name| is_in(&entry, name))
    };
    list.iter().map(AsRef::as_ref).any(|entry| {
        if entry.contains('*') {
            let program = |name: &&str| {
                name.rsplit(['/', '\\'])
                    .next()
                    .is_some_and(|it| fits(entry, it))
            };
            return names.iter().any(|name| fits(entry, name) || program(name));
        }
        match manager(entry) {
            Some(manager) => manager.ids.iter().any(|id| is_app(id)),
            None => is_app(entry),
        }
    })
}

/// Whether `name` is what `pattern` says, ignoring case and a ".exe" or ".app" at the end. `*` stands
/// for any text: "steam_app_*". Nothing fits an empty pattern, and an empty name fits none.
pub fn fits(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (whole(pattern), whole(name));
    !pattern.is_empty() && !name.is_empty() && wildcard(&pattern, &name)
}

fn whole(name: &str) -> String {
    let name = name.trim().to_lowercase();
    let stem = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".app"))
        .filter(|stem| !stem.is_empty());
    stem.map(str::to_owned).unwrap_or(name)
}

/// Whether `text` matches `pattern`, where `*` is any run of characters.
fn wildcard(pattern: &str, text: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('*').collect();
    // `split` yields at least one part.
    let last = parts.pop().unwrap_or_default();
    // Taking the earliest place for every middle part leaves the most text for the last one.
    for part in parts {
        match text.find(part) {
            Some(at) => text = &text[at + part.len()..],
            None => return false,
        }
    }
    text.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of every system.
    fn all() -> Vec<&'static str> {
        MANAGERS.map(|manager| manager.name).into()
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
            assert!(is_on(&all(), &[id]), "{id}");
        }
        assert!(is_on(&all(), &["1Password"]));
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
            assert!(!is_on(&all(), &[id]), "{id}");
        }
        let blank = [String::new(), "  ".into(), ".".into()];
        assert!(!is_on(&blank, &["Firefox", "firefox"]));
        assert!(!is_on(&blank, &[""]));
    }

    #[test]
    fn wildcards_do_not_reuse_text() {
        assert!(wildcard("a*b*c", "a-b-b-c"));
        assert!(!wildcard("ab*bc", "abc"));
        assert!(wildcard("steam_app_*", "steam_app_1808500"));
        assert!(wildcard("*é*", "caféteria"));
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

    #[test]
    fn an_entry_with_a_star_fits_a_whole_name_or_a_program() {
        let list = ["steam_app_*", "pinentry*"];
        for name in ["steam_app_1808500", "/usr/bin/pinentry-qt", "pinentry"] {
            assert!(is_on(&list, &[name]), "{name}");
        }
        for name in ["steam", "my-pinentry", ""] {
            assert!(!is_on(&list, &[name]), "{name}");
        }
        assert!(!fits("", "x") && !fits("*", ""));
        assert!(fits(" Code ", "Code.exe") && !fits("code", "com.visualstudio.code"));
    }
}
