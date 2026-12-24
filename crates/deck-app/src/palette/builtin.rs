//! Commands and settings, straight from `deck-core`.

use super::details::Details;
use super::model::*;
use crate::services::{Request, Services};
use crate::theme::ActiveTokens as _;
use deck_core::command::{Command, Invocation};
use deck_core::fuzzy::FuzzyMatcher;
use deck_core::settings::{SettingDescriptor, SettingKind};
use deck_core::toml::Value;
use gpui_kit::{App, AppContext as _, ClipboardItem, Focusable as _, SharedString, Window};

const COMMAND: &str = "command:";
const SETTING: &str = "setting:";

/// The palette's engine until a fuller one replaces it: every command of the registry and every
/// setting, by title or keyword.
#[derive(Debug, Default)]
pub struct BuiltinModel;

impl PaletteModel for BuiltinModel {
    fn search(&mut self, query: &str, _: Updates, cx: &mut App) -> Results {
        let services = Services::global(cx).clone();
        let matcher = FuzzyMatcher::new(query.trim());

        let mut commands: Vec<(i32, Row)> = services
            .commands
            .list()
            .iter()
            // It would close the window it is run from.
            .filter(|command| command.id.as_str() != crate::commands::TOGGLE_PALETTE)
            .filter_map(|command| {
                let hidden = command.keywords.iter().chain([&command.category]);
                let (score, matches) = score(&matcher, &command.title, hidden)?;
                Some((score, command_row(command, matches)))
            })
            .collect();
        let mut settings: Vec<(i32, Row)> = services
            .settings
            .all_descriptors()
            .iter()
            .filter_map(|setting| {
                let hidden = setting.keywords.iter().chain([&setting.section]);
                let (score, matches) = score(&matcher, &setting.title, hidden)?;
                Some((score, setting_row(setting, matches, &services, cx)))
            })
            .collect();
        // The sort is stable, and without a query every score is the same: settings keep the order
        // of their page then, and commands are listed by kind and name, the pages first.
        commands.sort_by_cached_key(|(_, row)| {
            let kind = match &row.accessory {
                Accessory::Text(category) if category == crate::commands::PAGE_CATEGORY => None,
                Accessory::Text(category) => Some(category.clone()),
                _ => Some(SharedString::default()),
            };
            (kind, row.title.clone())
        });
        for rows in [&mut commands, &mut settings] {
            rows.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        }

        let best = |rows: &[(i32, Row)]| rows.first().map(|(score, _)| *score);
        let settings_first = !matcher.is_empty() && best(&settings) > best(&commands);
        let section = |title: &'static str, rows: Vec<(i32, Row)>| Section {
            title: title.into(),
            rows: rows.into_iter().map(|(_, row)| row).collect(),
        };
        let mut sections = vec![section("Commands", commands), section("Settings", settings)];
        if settings_first {
            sections.reverse();
        }
        sections.retain(|section| !section.rows.is_empty());
        Results {
            sections,
            loading: false,
        }
    }

    fn activate(&mut self, row: &str, action: &str, _: &mut Window, cx: &mut App) -> Outcome {
        let services = Services::global(cx).clone();
        if let Some(id) = row.strip_prefix(COMMAND) {
            match action {
                "copy" => copy(id, cx),
                "details" => match services.commands.get(id) {
                    Some(command) => details(command.title.clone(), command_details(&command), cx),
                    None => Outcome::Failed("This command is gone.".into()),
                },
                _ => match services.commands.invoke(&Invocation::new(id)) {
                    Ok(()) => Outcome::Hide,
                    Err(error) => Outcome::Failed(error.to_string().into()),
                },
            }
        } else if let Some(id) = row.strip_prefix(SETTING) {
            let result = match action {
                "copy" => return copy(id, cx),
                "details" => {
                    let setting = services
                        .settings
                        .all_descriptors()
                        .into_iter()
                        .find(|setting| setting.id == id);
                    return match setting {
                        Some(setting) => details(
                            setting.title.clone(),
                            setting_details(&setting, &services),
                            cx,
                        ),
                        None => Outcome::Failed("This setting is gone.".into()),
                    };
                }
                "toggle" => {
                    let on = services.settings.get_value(id).and_then(|v| v.as_bool());
                    services.settings.set_value(id, !on.unwrap_or(false))
                }
                "reset" => services.settings.reset_value(id),
                _ => {
                    services.request(Request::OpenSetting(Some(id.to_owned())));
                    return Outcome::Hide;
                }
            };
            match result {
                Ok(()) => Outcome::Stay,
                Err(error) => Outcome::Failed(error.to_string().into()),
            }
        } else {
            Outcome::Failed("This result is gone.".into())
        }
    }
}

/// How well an entry fits, and which parts of its title do. A match of a keyword counts, but less
/// than any good match of the title.
fn score<'a>(
    matcher: &FuzzyMatcher,
    title: &str,
    hidden: impl Iterator<Item = &'a String>,
) -> Option<(i32, Vec<std::ops::Range<usize>>)> {
    if let Some(matched) = matcher.matches(title) {
        return Some((matched.score, matched.ranges(title)));
    }
    hidden
        .filter_map(|word| matcher.matches(word))
        .map(|matched| matched.score / 2)
        .max()
        .map(|score| (score, Vec::new()))
}

fn command_row(command: &Command, matches: Vec<std::ops::Range<usize>>) -> Row {
    Row {
        icon: RowIcon::Named(command.icon.clone().unwrap_or("command".into()).into()),
        matches,
        subtitle: command.subtitle.clone().into(),
        accessory: match command.default_shortcut {
            Some(shortcut) => Accessory::Shortcut(shortcut),
            None => Accessory::Text(command.category.clone().into()),
        },
        actions: vec![
            Action::new("run", "Run Command"),
            Action::new("details", "Show Details").with_shortcut("Mod+D"),
            Action::new("copy", "Copy Command ID").with_shortcut("Mod+Shift+C"),
        ],
        ..Row::new(
            format!("{COMMAND}{}", command.id),
            command.title.clone(),
            Action::new("run", "Run Command"),
        )
    }
}

fn setting_row(
    setting: &SettingDescriptor,
    matches: Vec<std::ops::Range<usize>>,
    services: &Services,
    cx: &App,
) -> Row {
    let value = services.settings.get_value(&setting.id);
    let mut actions = vec![Action::new("open", "Open Setting")];
    if setting.kind == SettingKind::Toggle {
        let on = value.as_ref().and_then(Value::as_bool) == Some(true);
        actions.push(
            Action::new("toggle", if on { "Turn Off" } else { "Turn On" })
                .with_shortcut("Mod+Enter"),
        );
    }
    if services.is_default(&setting.id) == Some(false) {
        actions.push(Action::new("reset", "Reset to Default").with_shortcut("Mod+R"));
    }
    actions.push(Action::new("details", "Show Details").with_shortcut("Mod+D"));
    actions.push(Action::new("copy", "Copy Setting ID").with_shortcut("Mod+Shift+C"));

    let icon = if setting.id == "appearance.accent" {
        RowIcon::Tinted("palette".into(), cx.tokens().accent)
    } else {
        RowIcon::Named("sliders-horizontal".into())
    };
    Row {
        icon,
        matches,
        subtitle: section_title(&setting.section).into(),
        accessory: Accessory::Text(describe(&setting.kind, value.as_ref()).into()),
        actions,
        ..Row::new(
            format!("{SETTING}{}", setting.id),
            setting.title.clone(),
            Action::new("open", "Open Setting"),
        )
    }
}

/// The title of a settings section: "text_to_speech" is "Text to speech".
pub(crate) fn section_title(section: &str) -> String {
    let text = section.replace(['_', '-'], " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// A value in words. Never shows a secret.
fn describe(kind: &SettingKind, value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    match (kind, value) {
        (SettingKind::Toggle, Value::Boolean(on)) => (if *on { "On" } else { "Off" }).into(),
        (SettingKind::Secret, value) => match value.as_str() {
            Some("") => "Not set".into(),
            _ => "Set".into(),
        },
        (SettingKind::Choice { options }, value) => options
            .iter()
            .find(|(option, _)| option == value)
            .map(|(_, label)| label.clone())
            .unwrap_or_default(),
        (SettingKind::Number { unit, .. }, value) => {
            let number = value
                .as_float()
                .or_else(|| value.as_integer().map(|n| n as f64))
                .unwrap_or_default();
            format!("{} {unit}", crate::ui::number(number))
                .trim_end()
                .to_owned()
        }
        (SettingKind::Color, Value::String(name)) => name
            .parse::<deck_core::accent::Accent>()
            .map(|accent| match accent {
                deck_core::accent::Accent::Custom(color) => color.to_hex(),
                preset => preset.title().to_owned(),
            })
            .unwrap_or_else(|_| name.clone()),
        (SettingKind::List, Value::Array(items)) => match items.len() {
            0 => "Empty".into(),
            1 => "1 item".into(),
            count => format!("{count} items"),
        },
        (_, Value::String(text)) => text.clone(),
        (_, value) => value.to_string(),
    }
}

fn copy(id: &str, cx: &mut App) -> Outcome {
    cx.write_to_clipboard(ClipboardItem::new_string(id.to_owned()));
    Outcome::Done("Copied to clipboard".into())
}

fn details(title: String, rows: Vec<(SharedString, SharedString)>, cx: &mut App) -> Outcome {
    let view = cx.new(|cx| Details::new(rows, cx));
    Outcome::Push(SubView {
        title: title.into(),
        focus: Some(view.focus_handle(cx)),
        view: view.into(),
    })
}

fn command_details(command: &Command) -> Vec<(SharedString, SharedString)> {
    let shortcut = command
        .default_shortcut
        .map(|shortcut| shortcut.display_for(deck_core::platform::Platform::current()));
    [
        ("Title", command.title.clone()),
        ("Description", command.subtitle.clone()),
        ("Category", command.category.clone()),
        ("Default shortcut", shortcut.unwrap_or_default()),
        ("Keywords", command.keywords.join(", ")),
        ("ID", command.id.to_string()),
        ("Command line", format!("rizzy-deck invoke {}", command.id)),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(name, value)| (name.into(), value.into()))
    .collect()
}

fn setting_details(
    setting: &SettingDescriptor,
    services: &Services,
) -> Vec<(SharedString, SharedString)> {
    let value = services.settings.get_value(&setting.id);
    let file = services
        .settings
        .path()
        .map(|path| path.display().to_string());
    [
        ("Title", setting.title.clone()),
        ("Description", setting.description.clone()),
        ("Value", describe(&setting.kind, value.as_ref())),
        ("Section", section_title(&setting.section)),
        ("Keywords", setting.keywords.join(", ")),
        ("ID", setting.id.clone()),
        ("File", file.unwrap_or_default()),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(name, value)| (name.into(), value.into()))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_values_read_well() {
        assert_eq!(section_title("text_to_speech"), "Text to speech");
        assert_eq!(describe(&SettingKind::Toggle, Some(&true.into())), "On");
        assert_eq!(
            describe(
                &SettingKind::number_in(0.0, 9.0, 0.5, "dB"),
                Some(&2.5.into())
            ),
            "2.5 dB"
        );
        assert_eq!(
            describe(&SettingKind::Color, Some(&"green".into())),
            "Green"
        );
    }

    #[test]
    fn secrets_stay_secret() {
        let shown = describe(&SettingKind::Secret, Some(&"hunter2".into()));
        assert_eq!(shown, "Set");
    }

    #[test]
    fn a_title_beats_a_keyword() {
        let matcher = FuzzyMatcher::new("accent");
        let keywords = ["accent".to_owned()];
        let (title, ranges) = score(&matcher, "Accent", [].iter()).unwrap();
        let (keyword, none) = score(&matcher, "Color", keywords.iter()).unwrap();
        assert!(title > keyword);
        assert_eq!(ranges.first(), Some(&(0..6)));
        assert!(none.is_empty());
        assert!(score(&matcher, "Color", [].iter()).is_none());
    }
}
