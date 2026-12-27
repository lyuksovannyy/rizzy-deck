//! What the palette says about a command or a setting: "Show Details".

use super::details::Details;
use super::model::SubView;
use crate::services::{ServiceId, Services};
use deck_core::command::Command;
use deck_core::platform::Platform;
use deck_core::settings::{SettingDescriptor, SettingKind};
use deck_core::shortcut::Shortcut;
use deck_core::toml::Value;
use gpui_kit::{App, AppContext as _, Focusable as _, SharedString};

/// The title of a settings section, by its name in the settings file. A section of a service has the
/// name of the service, as everywhere else; "text_to_speech" of an extension is "Text to speech".
pub(crate) fn section_title(section: &str) -> String {
    let service = match section {
        "audio" => Some(ServiceId::Audio),
        "routing" => Some(ServiceId::Routing),
        "capture" => Some(ServiceId::Capture),
        "sunbird" => Some(ServiceId::Discord),
        "virtual_camera" => Some(ServiceId::VirtualCamera),
        "input" => Some(ServiceId::Input),
        "ai" => Some(ServiceId::Ai),
        _ => None,
    };
    if section == "keyboard_layout" {
        return "Keyboard layout fixing".to_owned();
    }
    if section == "emoji" {
        // Like its page.
        return "Emojis".to_owned();
    }
    if section == "currency" {
        return "Currency conversion".to_owned();
    }
    if let Some(service) = service {
        return service.title().to_owned();
    }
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
        (SettingKind::Number { min, max, unit, .. }, value) => {
            let number = value
                .as_float()
                .or_else(|| value.as_integer().map(|n| n as f64))
                .unwrap_or_default();
            if crate::ui::is_share(*min, *max, unit) {
                return crate::ui::percent(number);
            }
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
        (SettingKind::Entries, Value::Array(entries)) => match entries.len() {
            0 => "None".into(),
            1 => "1 entry".into(),
            count => format!("{count} entries"),
        },
        (_, Value::String(text)) => text.clone(),
        (_, value) => value.to_string(),
    }
}

/// Everything about a command, as a view of the palette.
pub(super) fn command(command: &Command, cx: &mut App) -> SubView {
    view(command.title.clone(), command_details(command, cx), cx)
}

/// Everything about a setting, as a view of the palette.
pub(super) fn setting(setting: &SettingDescriptor, cx: &mut App) -> SubView {
    let rows = setting_details(setting, Services::global(cx));
    view(setting.title.clone(), rows, cx)
}

fn view(title: String, rows: Vec<(SharedString, SharedString)>, cx: &mut App) -> SubView {
    let view = cx.new(|cx| Details::new(rows, cx));
    SubView {
        title: title.into(),
        focus: Some(view.focus_handle(cx)),
        view: view.into(),
    }
}

fn command_details(command: &Command, cx: &App) -> Vec<(SharedString, SharedString)> {
    let display = |shortcut: Option<Shortcut>| {
        let shortcut = shortcut.map(|keys| keys.display_for(Platform::current()));
        shortcut.unwrap_or_default()
    };
    let bound = Services::global(cx).shortcuts.of(&command.id);
    [
        ("Title", command.title.clone()),
        ("Description", command.subtitle.clone()),
        ("Category", command.category.clone()),
        ("Shortcut", display(bound)),
        ("Default shortcut", display(command.default_shortcut)),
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
        assert_eq!(section_title("ai"), "AI");
        assert_eq!(section_title("emoji"), "Emojis");
        let share = SettingKind::number_in(0.6, 2.0, 0.05, "");
        assert_eq!(describe(&share, Some(&1.0.into())), "100 %");
        assert_eq!(section_title("sunbird"), "Discord sources");
        let entries = Value::Array(vec![deck_core::toml::Table::new().into()]);
        assert_eq!(describe(&SettingKind::Entries, Some(&entries)), "1 entry");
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
}
