//! The settings of "Keyboard layout fixing" that say more than a descriptor can: the shortcut, the
//! apps in a few words, and what this desktop does not tell.

use crate::services::{
    FIX, LayoutSettings, ServiceError, Services, sentence, unreadable_languages,
};
use deck_core::apps::is_password_manager;
use deck_core::settings::{Section as _, SettingDescriptor, SettingKind};
use gpui_kit::{App, SharedString};

/// The shortcut of the command, which is kept with the other shortcuts and not in this section.
pub(super) const SHORTCUT: &str = "keyboard_layout.shortcut";
pub(super) const APPS: &str = "keyboard_layout.ignored_apps";
const FULL_SCREEN: &str = "keyboard_layout.skip_fullscreen";
const LANGUAGES: &str = "keyboard_layout.languages";
const SKIPPED: &str = "keyboard_layout.skipped_layouts";

/// The settings with the shortcut on top of its section, so that the page shows and finds it, too.
pub(super) fn with_shortcut(mut settings: Vec<SettingDescriptor>) -> Vec<SettingDescriptor> {
    let is_ours = |setting: &SettingDescriptor| setting.section == LayoutSettings::NAME;
    if let Some(first) = settings.iter().position(is_ours) {
        let title = "Fix the selected text";
        let kind = SettingKind::Shortcut;
        let shortcut = SettingDescriptor::new(LayoutSettings::NAME, "shortcut", title, kind)
            .with_description(
                "Select a text that was typed in the wrong keyboard layout and press these keys. The \
                 text is replaced and the layout switched. Pause is a good key for this.",
            )
            .with_keywords(settings[first].keywords.clone().into_iter().chain([
                "shortcut".to_owned(),
                "keys".to_owned(),
                FIX.to_owned(),
            ]));
        settings.insert(first, shortcut);
    }
    settings
}

/// Whether the names of the layouts belong into the description of this setting.
pub(super) fn names_layouts(setting: &str) -> bool {
    matches!(setting, LANGUAGES | SKIPPED)
}

/// What an entry of the list looks like.
pub(super) fn placeholder(setting: &str) -> Option<&'static str> {
    match setting {
        LANGUAGES => Some("us: en, nl"),
        SKIPPED => Some("us"),
        _ => None,
    }
}

/// The layouts of the system, by the names that the settings know them by. Asks the system, so not on
/// the main thread.
pub(super) fn layouts(services: &Services) -> Option<SharedString> {
    let known = services.layouts.read().ok()?;
    let names = known.all.iter().map(|layout| match layout.id.as_str() {
        id if id == layout.name => id.to_owned(),
        id => format!("{id} ({})", layout.name),
    });
    let names: Vec<String> = names.collect();
    (!names.is_empty()).then(|| format!("Your layouts: {}.", names.join(", ")).into())
}

/// What to say about a setting instead of its description, if this desktop does not let it work.
pub(super) fn note(setting: &str, cx: &App) -> Option<SharedString> {
    let services = Services::global(cx);
    match setting {
        SHORTCUT => {
            let why = [
                services.input.watcher_status().err(),
                services.clipboard.backend().err(),
                services.input.status().err(),
            ];
            let mut why = why.into_iter().flatten();
            let why = why.find(|error| matches!(error, ServiceError::Unavailable { .. }))?;
            let why = sentence(&why.to_string());
            Some(
                format!(
                    "This does not work here. {why} Use \u{201c}Fix Keyboard Layout of a \
                     Text\u{2026}\u{201d} in the palette."
                )
                .into(),
            )
        }
        FULL_SCREEN => {
            let window = services.input.focused_window().ok()??;
            window.fullscreen.is_none().then(|| {
                "This desktop does not say whether a window is full screen. Add your games to the \
                 list instead."
                    .into()
            })
        }
        _ => None,
    }
}

/// What is wrong with the value of a setting that the store took.
pub(super) fn problem(setting: &str, cx: &App) -> Option<SharedString> {
    if setting != LANGUAGES {
        return None;
    }
    unreadable_languages(&Services::global(cx).settings.get()).map(Into::into)
}

/// A list of apps in a few words: "13 password managers and 18 others".
pub(super) fn summary(apps: &[String]) -> String {
    let count = |count: usize, one: &str| match count {
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    };
    let managers = apps.iter().filter(|app| is_password_manager(app)).count();
    match (managers, apps.len() - managers) {
        (0, 0) => "None".to_owned(),
        (0, others) => count(others, "app"),
        (managers, 0) => count(managers, "password manager"),
        (managers, others) => {
            let others = count(others, "other");
            format!("{} and {others}", count(managers, "password manager"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn apps_are_told_in_a_few_words() {
        let summary = |apps: &[&str]| {
            let apps: Vec<_> = apps.iter().map(|app| (*app).to_owned()).collect();
            summary(&apps)
        };
        assert_eq!(summary(&[]), "None");
        assert_eq!(summary(&["gamescope"]), "1 app");
        assert_eq!(summary(&["KeePassXC", "Bitwarden"]), "2 password managers");
        assert_eq!(
            summary(&["KeePassXC", "krdc", "steam_app_*"]),
            "1 password manager and 2 others"
        );
    }

    #[test]
    fn the_shortcut_is_the_first_of_its_section() {
        let other = SettingDescriptor::new("a", "b", "B", SettingKind::Toggle);
        let mut all = vec![other.clone()];
        all.extend(LayoutSettings::descriptors());
        let all = with_shortcut(all);
        assert_eq!(all[1].id, SHORTCUT);
        assert_eq!(all.len(), LayoutSettings::descriptors().len() + 2);
        assert_eq!(with_shortcut(vec![other.clone()]), [other]);
        for id in [APPS, FULL_SCREEN, LANGUAGES, SKIPPED] {
            assert!(all.iter().any(|setting| setting.id == id), "{id}");
        }
    }
}
