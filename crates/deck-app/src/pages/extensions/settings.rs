//! The settings of an extension, with the controls of the Settings page.

use crate::pages::settings::{SettingControl, SettingValues};
use crate::services::{Extensions, Services};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::{EntryMenu as _, ROW_INSET};
use deck_core::serde_json;
use deck_core::settings::SettingDescriptor;
use deck_core::toml;
use deck_ext::settings::{SettingError, SettingSpec};
use deck_ext::{ExtError, Manifest};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;
use std::sync::Arc;

/// The values of one extension's settings, which its host keeps.
struct HostValues {
    extensions: Extensions,
    manifest: Arc<Manifest>,
}

impl HostValues {
    /// The declaration of the setting with this id, "ext.color-tools.uppercase".
    fn spec(&self, id: &str) -> Option<&SettingSpec> {
        let key = id.rsplit('.').next()?;
        self.manifest.settings.iter().find(|spec| spec.key == key)
    }

    fn change(&self, id: &str, value: Option<serde_json::Value>) -> Result<(), String> {
        let spec = self.spec(id).ok_or("This setting is gone.")?;
        let host = self.extensions.host().map_err(|error| error.to_string())?;
        host.set_setting(&self.manifest.id, &spec.key, value)
            .map_err(|error| match error {
                // The row already says which setting it is.
                ExtError::Setting(SettingError::Invalid { reason, .. }) => reason,
                other => other.to_string(),
            })
    }

    fn current(&self, id: &str) -> Option<serde_json::Value> {
        let host = self.extensions.host().ok()?;
        let mut values = host.settings(&self.manifest.id).ok()?;
        values.remove(&self.spec(id)?.key)
    }
}

impl SettingValues for HostValues {
    fn get(&self, id: &str) -> Option<toml::Value> {
        to_toml(self.current(id)?)
    }

    fn set(&self, id: &str, value: toml::Value) -> Result<(), String> {
        self.change(id, Some(to_json(value)))
    }

    fn reset(&self, id: &str) -> Result<(), String> {
        self.change(id, None)
    }

    fn is_default(&self, id: &str) -> Option<bool> {
        let default = self.spec(id)?.default_value();
        let current = self.current(id)?;
        // 5 and 5.0 are one number in two forms.
        Some(current == default || current.is_number() && current.as_f64() == default.as_f64())
    }
}

/// A value of an extension as the settings of the application have it. None for null and for
/// tables, which no setting has.
fn to_toml(value: serde_json::Value) -> Option<toml::Value> {
    use serde_json::Value;
    Some(match value {
        Value::Bool(on) => on.into(),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => whole.into(),
            None => number.as_f64()?.into(),
        },
        Value::String(text) => text.into(),
        Value::Array(items) => {
            toml::Value::Array(items.into_iter().map(to_toml).collect::<Option<_>>()?)
        }
        Value::Null | Value::Object(_) => return None,
    })
}

fn to_json(value: toml::Value) -> serde_json::Value {
    match value {
        toml::Value::Boolean(on) => on.into(),
        toml::Value::Integer(number) => number.into(),
        toml::Value::Float(number) => number.into(),
        toml::Value::String(text) => text.into(),
        toml::Value::Array(items) => items.into_iter().map(to_json).collect(),
        other => other.to_string().into(),
    }
}

/// The controls for the settings of one extension.
pub(super) struct SettingsView {
    manifest: Arc<Manifest>,
    controls: Vec<(SettingDescriptor, Entity<SettingControl>)>,
}

impl SettingsView {
    pub(super) fn new(manifest: Arc<Manifest>, window: &mut Window, cx: &mut App) -> Self {
        let values = Rc::new(HostValues {
            extensions: Services::global(cx).extensions.clone(),
            manifest: manifest.clone(),
        });
        let controls = manifest.settings.iter().map(|spec| {
            let setting = spec.descriptor(&manifest.id);
            let control = cx
                .new(|cx| SettingControl::with_values(setting.clone(), values.clone(), window, cx));
            (setting, control)
        });
        let controls = controls.collect();
        Self { manifest, controls }
    }

    /// Whether these are the settings that this manifest declares.
    pub(super) fn is_of(&self, manifest: &Manifest) -> bool {
        self.manifest.id == manifest.id && self.manifest.settings == manifest.settings
    }

    /// Makes the controls read their values again.
    pub(super) fn redraw(&self, cx: &mut App) {
        for (_, control) in &self.controls {
            control.update(cx, |_, cx| cx.notify());
        }
    }

    pub(super) fn render(&self, cx: &App) -> Vec<AnyElement> {
        let tokens = cx.tokens();
        let rows = self.controls.iter().enumerate();
        rows.map(|(index, (setting, control))| {
            let error = control.read(cx).error();
            let row = div()
                .id(SharedString::from(format!("setting-{}", setting.id)))
                .test_support()
                .flex()
                // The control goes below the text where there is no room for it beside it.
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap_x(u(24.0))
                .gap_y(u(8.0))
                .px(u(ROW_INSET))
                .py(u(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(u(180.0))
                        .flex()
                        .flex_col()
                        .child(setting.title.clone())
                        .when(!setting.description.is_empty(), |this| {
                            this.child(
                                div()
                                    .text_color(tokens.text_secondary)
                                    .child(setting.description.clone()),
                            )
                        })
                        .when_some(error, |this, error| {
                            this.child(
                                div()
                                    .id("error")
                                    .role(Role::Alert)
                                    .aria_label(error.clone())
                                    .test_support()
                                    .text_color(tokens.danger)
                                    .child(error),
                            )
                        }),
                )
                .child(control.clone())
                .entry_menu_of(
                    control.downgrade(),
                    None,
                    |_, _, _| {},
                    |control, menu, _, cx| SettingControl::menu(control, menu, cx),
                );
            div()
                .when(index > 0, |this| {
                    this.child(div().h(px(1.0)).mx(u(ROW_INSET)).bg(tokens.separator))
                })
                .child(row)
                .into_any_element()
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use serde_json::json;

    #[test]
    fn values_survive_the_way_there_and_back() {
        for value in [
            json!(true),
            json!(3),
            json!(0.5),
            json!("#22c55e"),
            json!(["a", "b"]),
        ] {
            assert_eq!(to_json(to_toml(value.clone()).unwrap()), value);
        }
        assert_eq!(to_toml(json!(null)), None);
        assert_eq!(to_toml(json!([1, null])), None);
    }
}
