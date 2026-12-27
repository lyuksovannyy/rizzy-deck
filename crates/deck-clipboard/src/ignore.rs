//! Applications whose copies are not kept.

use deck_core::apps::is_on;
pub use deck_core::apps::{is_password_manager, password_managers};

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

/// Whether an entry of the list means this application; see [`deck_core::apps::is_on`].
pub fn is_ignored(list: &[String], app: &SourceApp) -> bool {
    let names: Vec<&str> = (app.ids.iter().chain([&app.name]))
        .map(String::as_str)
        .collect();
    is_on(list, &names)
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

    fn app(name: &str, ids: &[&str]) -> SourceApp {
        SourceApp {
            name: name.into(),
            ids: ids.iter().map(|id| (*id).into()).collect(),
        }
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
}
