use crate::item::{Accessory, Action, Icon, Item, ItemAction, Section, View};
use crate::matching::Field;
use crate::provider::{Provider, Sink};
use crate::query::Query;
use deck_core::settings::{SettingDescriptor, SettingKind, SettingsStore};
use deck_core::toml::Value;

/// A choice with more options than this is only made on the settings page.
const MAX_OPTIONS: usize = 12;

/// Every setting that has a descriptor. A switch is flipped in place, a choice can be made from the
/// action panel, and the rest opens the settings page. The ids of its rows are "setting:" and the
/// descriptor's id.
pub struct SettingsProvider {
    store: SettingsStore,
    more: Vec<SettingDescriptor>,
}

impl SettingsProvider {
    /// A provider that shows the settings of `store`.
    pub fn new(store: SettingsStore) -> Self {
        let more = Vec::new();
        Self { store, more }
    }

    /// Shows these as well: settings of the settings page that are not in the store, such as the
    /// shortcut of a command. They open there.
    #[must_use]
    pub fn with_more(mut self, more: Vec<SettingDescriptor>) -> Self {
        self.more = more;
        self
    }

    fn row(&self, setting: &SettingDescriptor) -> Item {
        let id = format!("setting:{}", setting.id);
        let value = self.store.get_value(&setting.id);
        let set = |title: String, value: Value| {
            let id = setting.id.clone();
            ItemAction::new(title, Action::SetSetting { id, value })
        };
        let open = ItemAction::new(
            "Open in Settings",
            Action::PushView(View::Settings {
                focus: Some(setting.id.clone()),
            }),
        );
        let row = |primary| {
            Item::new(&id, &setting.title, Section::Settings, primary)
                .with_subtitle(&setting.description)
                .with_icon(Icon::symbol("settings"))
        };
        let mut item = match (&setting.kind, &value) {
            (SettingKind::Toggle, Some(Value::Boolean(on))) => {
                let title = if *on { "Turn Off" } else { "Turn On" };
                row(set(title.into(), Value::Boolean(!on))).with_action(open)
            }
            (SettingKind::Choice { options }, _) if options.len() <= MAX_OPTIONS => {
                let others = options.iter().filter(|(v, _)| Some(v) != value.as_ref());
                row(open).with_actions(
                    others.map(|(value, label)| set(format!("Set to {label}"), value.clone())),
                )
            }
            _ => row(open),
        };
        if let Some(text) = value.and_then(|value| shown(&setting.kind, &value)) {
            item = item.with_accessory(Accessory::Text(text));
        }
        item
    }
}

impl Provider for SettingsProvider {
    fn id(&self) -> &str {
        super::SETTINGS
    }

    fn title(&self) -> &str {
        "Settings"
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        // There are many, and nobody browses them here. Used ones still show up as recent, which
        // needs them all; the palette drops the others.
        let more = self.more.iter().cloned();
        for setting in self.store.all_descriptors().into_iter().chain(more) {
            let id = format!("setting:{}", setting.id);
            let mut fields = vec![
                Field::new(&setting.description, 0.6),
                Field::new(&setting.section, 0.6),
                Field::new("settings", 0.5),
            ];
            fields.extend(setting.keywords.iter().map(|word| Field::new(word, 0.75)));
            let Some(mut matched) = query.match_item(&id, &setting.title, &fields) else {
                continue;
            };
            // Between equals, a command or program is more likely meant.
            if matched.score < crate::query::ALIAS_SCORE {
                matched.score *= 0.92;
            }
            let mut item = self.row(&setting).with_match(matched);
            item.accessories.splice(0..0, query.alias_tags(&id));
            sink.push(item);
        }
    }
}

/// The value as text. Never that of a secret.
fn shown(kind: &SettingKind, value: &Value) -> Option<String> {
    let text = match (kind, value) {
        (SettingKind::Secret | SettingKind::List, _) => return None,
        (SettingKind::Toggle, Value::Boolean(on)) => if *on { "On" } else { "Off" }.to_owned(),
        (SettingKind::Choice { options }, _) => options.iter().find(|(v, _)| v == value)?.1.clone(),
        (SettingKind::Shortcut, Value::String(text)) => {
            let shortcut = text.parse::<deck_core::shortcut::Shortcut>().ok()?;
            shortcut.display_for(deck_core::platform::Platform::current())
        }
        (SettingKind::Number { unit, .. }, Value::Integer(_) | Value::Float(_)) => {
            let number = match value {
                // Without the noise of a value that went through f32.
                Value::Float(n) => format!("{}", (n * 1000.0).round() / 1000.0),
                other => other.to_string(),
            };
            match unit.as_str() {
                "" => number,
                "%" => format!("{number}%"),
                unit => format!("{number} {unit}"),
            }
        }
        (SettingKind::Entries, Value::Array(entries)) => match entries.len() {
            0 => String::new(),
            1 => "1 entry".into(),
            count => format!("{count} entries"),
        },
        (_, Value::String(text)) => text.clone(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}
