//! The settings an extension declares, and where their values are kept.
//!
//! Values are JSON, one file per extension. Only declared keys exist, and a value that does not
//! fit its declaration is refused, from the extension as from the settings screen.

use std::collections::BTreeMap;
use std::path::PathBuf;

use deck_core::color::Rgb;
use deck_core::fs::{SetAside, load_json_or_set_aside};
use deck_core::settings::{SettingDescriptor, SettingKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ManifestError;

const MAX_STRING: usize = 16 * 1024;
const MAX_LIST: usize = 256;

/// A setting as the manifest declares it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingSpec {
    /// Its key: `a-z`, `0-9` and "_".
    pub key: String,
    /// What the settings screen calls it.
    pub title: String,
    /// A line of explanation.
    #[serde(default)]
    pub description: String,
    /// The kind of value and its default.
    #[serde(flatten)]
    pub kind: SettingValue,
}

/// The kind of a setting's value, with the default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingValue {
    /// On or off.
    Toggle {
        /// The default.
        #[serde(default)]
        default: bool,
    },
    /// A line of text.
    Text {
        /// The default.
        #[serde(default)]
        default: String,
    },
    /// A number within bounds.
    Number {
        /// The least value.
        min: f64,
        /// The greatest value.
        max: f64,
        /// The step of the control.
        #[serde(default = "one")]
        step: f64,
        /// The default.
        default: f64,
    },
    /// One of a few values.
    Choice {
        /// The values and what they are called.
        options: Vec<ChoiceOption>,
        /// The default's value.
        default: String,
    },
    /// A color, "#rrggbb".
    Color {
        /// The default.
        default: Rgb,
    },
    /// A list of texts.
    List {
        /// The default.
        #[serde(default)]
        default: Vec<String>,
    },
}

/// One value of a [`SettingValue::Choice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChoiceOption {
    /// What is stored.
    pub value: String,
    /// What people see.
    pub label: String,
}

fn one() -> f64 {
    1.0
}

impl SettingSpec {
    /// The value it has until one is set.
    pub fn default_value(&self) -> Value {
        match &self.kind {
            SettingValue::Toggle { default } => (*default).into(),
            SettingValue::Text { default } | SettingValue::Choice { default, .. } => {
                default.clone().into()
            }
            SettingValue::Number { default, .. } => (*default).into(),
            SettingValue::Color { default } => default.to_hex().into(),
            SettingValue::List { default } => default.clone().into(),
        }
    }

    /// Checks a value; the error says what is expected.
    pub fn check(&self, value: &Value) -> Result<(), String> {
        let short = |text: &str| {
            if text.len() > MAX_STRING {
                Err(format!("is longer than {MAX_STRING} bytes"))
            } else {
                Ok(())
            }
        };
        match (&self.kind, value) {
            (SettingValue::Toggle { .. }, Value::Bool(_)) => Ok(()),
            (SettingValue::Toggle { .. }, _) => Err("expected true or false".to_owned()),
            (SettingValue::Text { .. }, Value::String(text)) => short(text),
            (SettingValue::Text { .. }, _) => Err("expected a string".to_owned()),
            (SettingValue::Number { min, max, .. }, value) => match value.as_f64() {
                Some(n) if (*min..=*max).contains(&n) => Ok(()),
                _ => Err(format!("expected a number from {min} to {max}")),
            },
            (SettingValue::Choice { options, .. }, value) => {
                if options
                    .iter()
                    .any(|o| Some(o.value.as_str()) == value.as_str())
                {
                    Ok(())
                } else {
                    let values: Vec<_> = options.iter().map(|o| o.value.as_str()).collect();
                    Err(format!("expected one of {}", values.join(", ")))
                }
            }
            (SettingValue::Color { .. }, value) => value
                .as_str()
                .and_then(|text| text.parse::<Rgb>().ok())
                .map(|_| ())
                .ok_or_else(|| "expected a color such as \"#22c55e\"".to_owned()),
            (SettingValue::List { .. }, Value::Array(items)) if items.len() <= MAX_LIST => items
                .iter()
                .try_for_each(|item| short(item.as_str().ok_or("expected a list of strings")?)),
            (SettingValue::List { .. }, _) => {
                Err(format!("expected a list of at most {MAX_LIST} strings"))
            }
        }
    }

    /// The setting as the app's settings screen and search describe one. Its id is
    /// `ext.<extension>.<key>`; read and write it through
    /// [`ExtensionHost`](crate::ExtensionHost), not the app's settings store.
    pub fn descriptor(&self, extension: &str) -> SettingDescriptor {
        let kind = match &self.kind {
            SettingValue::Toggle { .. } => SettingKind::Toggle,
            SettingValue::Text { .. } => SettingKind::Text,
            SettingValue::Number { min, max, step, .. } => SettingKind::number(*min, *max, *step),
            SettingValue::Choice { options, .. } => {
                SettingKind::choice(options.iter().map(|o| (o.value.as_str(), o.label.as_str())))
            }
            SettingValue::Color { .. } => SettingKind::Color,
            SettingValue::List { .. } => SettingKind::List,
        };
        SettingDescriptor::new(&format!("ext.{extension}"), &self.key, &self.title, kind)
            .with_description(&self.description)
    }

    pub(crate) fn validate(&self, field: &str) -> Result<(), ManifestError> {
        let key_ok = (1..=64).contains(&self.key.len())
            && self
                .key
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        if !key_ok {
            return Err(ManifestError::field(
                format!("{field}.key"),
                format!("\"{}\" is not 1 to 64 of a-z, 0-9 and \"_\"", self.key),
            ));
        }
        if self.title.trim().is_empty() {
            return Err(ManifestError::field(format!("{field}.title"), "is empty"));
        }
        if let SettingValue::Number { min, max, step, .. } = &self.kind
            && !(min.is_finite() && max.is_finite() && min < max && *step > 0.0)
        {
            return Err(ManifestError::field(
                field,
                "min must be below max and step above 0",
            ));
        }
        self.check(&self.default_value())
            .map_err(|e| ManifestError::field(format!("{field}.default"), e))
    }
}

/// Why a setting was not read or written.
#[derive(Debug, thiserror::Error)]
pub enum SettingError {
    /// The manifest declares no such key.
    #[error("the manifest declares no setting \"{0}\"")]
    Unknown(String),
    /// The value does not fit the declaration.
    #[error("{key}: {reason}")]
    Invalid {
        /// The setting.
        key: String,
        /// What was expected.
        reason: String,
    },
    /// The file with the values could not be read, and changing one would replace it.
    #[error("the settings cannot be changed: {0}")]
    Locked(String),
}

/// The values of one extension's settings.
#[derive(Debug)]
pub(crate) struct Values {
    path: Option<PathBuf>,
    values: BTreeMap<String, Value>,
    /// Whether the file does not have `values` yet.
    unsaved: bool,
    /// Why nothing can be changed.
    locked: Option<String>,
}

impl Values {
    /// Reads the file. One that is damaged is kept under another name and counts as empty. One that
    /// cannot be read at all counts as empty too, but then no value can be changed, because that
    /// would replace it.
    pub(crate) fn open(path: PathBuf) -> (Self, Option<SetAside>) {
        let (loaded, locked) = match load_json_or_set_aside(&path) {
            Ok(loaded) => (loaded.or_default(), None),
            Err(error) => {
                log::warn!("extension settings: {error}; using the defaults");
                (Default::default(), Some(error.to_string()))
            }
        };
        let (values, set_aside) = loaded;
        let values = Self {
            path: Some(path),
            values,
            unsaved: false,
            locked,
        };
        (values, set_aside)
    }

    /// From now on changes stay in memory.
    pub(crate) fn detach(&mut self) {
        self.path = None;
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self {
            path: None,
            values: BTreeMap::new(),
            unsaved: false,
            locked: None,
        }
    }

    /// The value of `key`: the stored one if it still fits the declaration, else the default.
    pub(crate) fn get(&self, specs: &[SettingSpec], key: &str) -> Result<Value, SettingError> {
        let spec = find(specs, key)?;
        Ok(self.value_of(spec))
    }

    fn value_of(&self, spec: &SettingSpec) -> Value {
        self.values
            .get(&spec.key)
            .filter(|value| spec.check(value).is_ok())
            .cloned()
            .unwrap_or_else(|| spec.default_value())
    }

    /// Every declared setting.
    pub(crate) fn all(&self, specs: &[SettingSpec]) -> serde_json::Map<String, Value> {
        specs
            .iter()
            .map(|spec| (spec.key.clone(), self.value_of(spec)))
            .collect()
    }

    /// What has to be written, and where, if anything has to be. It counts as written from now on;
    /// call [`Self::not_saved`] if that fails.
    pub(crate) fn take_unsaved(&mut self) -> Option<(PathBuf, BTreeMap<String, Value>)> {
        if !std::mem::take(&mut self.unsaved) {
            return None;
        }
        Some((self.path.clone()?, self.values.clone()))
    }

    /// The file does not have the values after all.
    pub(crate) fn not_saved(&mut self) {
        self.unsaved = true;
    }

    /// Whether something waits to be written.
    pub(crate) fn is_unsaved(&self) -> bool {
        self.unsaved && self.path.is_some()
    }

    /// Sets `key`, or resets it with `None`, in memory. Returns whether that changed anything.
    pub(crate) fn set(
        &mut self,
        specs: &[SettingSpec],
        key: &str,
        value: Option<Value>,
    ) -> Result<bool, SettingError> {
        let spec = find(specs, key)?;
        if let Some(reason) = &self.locked {
            return Err(SettingError::Locked(reason.clone()));
        }
        let before = self.value_of(spec);
        let old = match value {
            Some(value) => {
                spec.check(&value).map_err(|reason| SettingError::Invalid {
                    key: key.to_owned(),
                    reason,
                })?;
                self.values.insert(key.to_owned(), value)
            }
            None => self.values.remove(key),
        };
        let changed = self.value_of(spec) != before;
        self.unsaved |= old.as_ref() != self.values.get(key);
        Ok(changed)
    }
}

fn find<'a>(specs: &'a [SettingSpec], key: &str) -> Result<&'a SettingSpec, SettingError> {
    specs
        .iter()
        .find(|spec| spec.key == key)
        .ok_or_else(|| SettingError::Unknown(key.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn specs() -> Vec<SettingSpec> {
        serde_json::from_value(json!([
            {"key": "on", "title": "On", "type": "toggle", "default": true},
            {"key": "size", "title": "Size", "type": "number", "min": 1, "max": 9, "default": 3},
            {"key": "mode", "title": "Mode", "type": "choice", "default": "a",
             "options": [{"value": "a", "label": "A"}, {"value": "b", "label": "B"}]},
            {"key": "tint", "title": "Tint", "type": "color", "default": "#112233"},
            {"key": "names", "title": "Names", "type": "list"},
            {"key": "text", "title": "Text", "type": "text"}
        ]))
        .unwrap()
    }

    #[test]
    fn values_are_checked_against_the_declaration() {
        let specs = specs();
        let mut values = Values::in_memory();
        for (key, bad) in [
            ("on", json!("yes")),
            ("size", json!(10)),
            ("mode", json!("c")),
            ("tint", json!("blue-ish")),
            ("names", json!([1])),
            ("text", json!(null)),
            ("text", json!("x".repeat(MAX_STRING + 1))),
        ] {
            let error = values.set(&specs, key, Some(bad)).unwrap_err();
            assert!(
                matches!(error, SettingError::Invalid { .. }),
                "{key}: {error}"
            );
        }
        assert!(matches!(
            values.get(&specs, "other"),
            Err(SettingError::Unknown(_))
        ));
        assert!(values.set(&specs, "size", Some(json!(4))).unwrap());
        assert!(!values.set(&specs, "size", Some(json!(4))).unwrap());
        assert_eq!(values.get(&specs, "size").unwrap(), json!(4));
        assert!(values.set(&specs, "size", None).unwrap());
        assert_eq!(values.get(&specs, "size").unwrap(), json!(3.0));
    }

    #[test]
    fn values_are_kept_and_stale_ones_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut specs = specs();
        let (mut values, _) = Values::open(path.clone());
        values.set(&specs, "names", Some(json!(["a"]))).unwrap();
        values.set(&specs, "size", Some(json!(9))).unwrap();
        assert!(!path.exists(), "writing is up to the caller");
        let (to, unsaved) = values.take_unsaved().unwrap();
        deck_core::fs::save_json(to, &unsaved).unwrap();
        assert!(values.take_unsaved().is_none());
        // A newer version of the extension narrows the range.
        let SettingValue::Number { max, .. } = &mut specs[1].kind else {
            panic!()
        };
        *max = 5.0;
        let (values, set_aside) = Values::open(path);
        assert!(set_aside.is_none());
        assert_eq!(values.get(&specs, "names").unwrap(), json!(["a"]));
        assert_eq!(values.get(&specs, "size").unwrap(), json!(3.0));
        assert_eq!(values.all(&specs).len(), 6);
    }

    #[test]
    fn damaged_values_are_kept_and_unreadable_ones_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{\"size\": 4").unwrap();
        let (mut values, set_aside) = Values::open(path.clone());
        let kept = set_aside.unwrap().kept;
        let specs = specs();
        values.set(&specs, "size", Some(json!(9))).unwrap();
        let (to, unsaved) = values.take_unsaved().unwrap();
        deck_core::fs::save_json(to, &unsaved).unwrap();
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "{\"size\": 4");

        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let (mut values, set_aside) = Values::open(path);
        assert!(set_aside.is_none());
        assert_eq!(values.get(&specs, "size").unwrap(), json!(3.0));
        let error = values.set(&specs, "size", Some(json!(9))).unwrap_err();
        assert!(matches!(error, SettingError::Locked(_)), "{error}");
        assert!(values.take_unsaved().is_none());
    }

    #[test]
    fn a_default_must_fit_and_descriptors_carry_the_kind() {
        let bad: SettingSpec = serde_json::from_value(
            json!({"key": "n", "title": "N", "type": "number", "min": 1, "max": 2, "default": 5}),
        )
        .unwrap();
        let error = bad.validate("settings[0]").unwrap_err().to_string();
        assert!(error.starts_with("settings[0].default"), "{error}");
        let descriptor = specs()[0].descriptor("demo");
        assert_eq!(descriptor.section, "ext.demo");
        assert_eq!(descriptor.kind, SettingKind::Toggle);
    }
}
