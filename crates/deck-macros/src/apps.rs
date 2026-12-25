//! Matching macros against the focused application.

use serde::{Deserialize, Serialize};

/// The application that has the keyboard focus, as the [host](crate::MacroHost) reports it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FocusedApp {
    /// The process or executable name: "firefox", "Code.exe", "GameThread".
    pub process: String,
    /// The window class, desktop file id or bundle identifier; empty when unknown.
    #[serde(default)]
    pub app_id: String,
    /// The window title, for display only: matching never looks at it.
    #[serde(default)]
    pub title: String,
}

impl FocusedApp {
    /// An app known only by its process name.
    pub fn from_process(process: impl Into<String>) -> Self {
        Self {
            process: process.into(),
            ..Self::default()
        }
    }

    /// Whether `pattern` names this app.
    ///
    /// A pattern is compared with the whole process name and the whole app id, ignoring case and a
    /// trailing ".exe" or ".app". `*` stands for any text: "steam_app_*". An empty pattern matches
    /// nothing.
    pub fn matches(&self, pattern: &str) -> bool {
        let pattern = normalize(pattern);
        !pattern.is_empty()
            && [&self.process, &self.app_id]
                .into_iter()
                .map(|name| normalize(name))
                .any(|name| !name.is_empty() && wildcard(&pattern, &name))
    }

    /// Whether any of `patterns` names this app.
    pub fn matches_any<S: AsRef<str>>(&self, patterns: &[S]) -> bool {
        patterns
            .iter()
            .any(|pattern| self.matches(pattern.as_ref()))
    }
}

fn normalize(name: &str) -> String {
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

/// Which apps a macro works in.
///
/// See [`FocusedApp::matches`] for the patterns.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppFilter {
    /// When not empty, the macro runs only in these apps, and not when the focused app is unknown.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// The macro never runs in these apps. Beats [`allow`](Self::allow).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}

impl AppFilter {
    /// Whether every app is fine, so that nobody needs to look up the focused one.
    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty()
    }

    /// Whether the macro may run while `focused` has the focus. `None` is an unknown app.
    pub fn permits(&self, focused: Option<&FocusedApp>) -> bool {
        match focused {
            Some(app) => {
                !app.matches_any(&self.deny)
                    && (self.allow.is_empty() || app.matches_any(&self.allow))
            }
            None => self.allow.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_compare_whole_names_ignoring_case_and_extension() {
        let app = FocusedApp {
            process: "Code.exe".into(),
            app_id: "com.microsoft.VSCode".into(),
            title: "secret".into(),
        };
        for pattern in [
            "code",
            "CODE.EXE",
            " Code ",
            "com.microsoft.vscode",
            "c*e",
            "*vsc*",
            "*",
        ] {
            assert!(app.matches(pattern), "{pattern}");
        }
        for pattern in ["", "cod", "ode", "secret", "c*x", "code*code"] {
            assert!(!app.matches(pattern), "{pattern}");
        }
        assert!(!FocusedApp::default().matches("*"));
    }

    #[test]
    fn wildcards_do_not_reuse_text() {
        assert!(wildcard("a*b*c", "a-b-b-c"));
        assert!(!wildcard("ab*bc", "abc"));
        assert!(wildcard("steam_app_*", "steam_app_1808500"));
        assert!(wildcard("*é*", "caféteria"));
    }

    #[test]
    fn deny_beats_allow_and_unknown_apps_fail_an_allow_list() {
        let app = |name: &str| FocusedApp::from_process(name);
        let filter = |allow: &[&str], deny: &[&str]| AppFilter {
            allow: allow.iter().map(|s| s.to_string()).collect(),
            deny: deny.iter().map(|s| s.to_string()).collect(),
        };
        assert!(filter(&[], &[]).permits(None));
        assert!(filter(&["game"], &[]).permits(Some(&app("Game"))));
        assert!(!filter(&["game"], &[]).permits(Some(&app("firefox"))));
        assert!(!filter(&["game"], &[]).permits(None));
        assert!(filter(&[], &["game"]).permits(None));
        assert!(!filter(&["*"], &["game"]).permits(Some(&app("game"))));
    }
}
