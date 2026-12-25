//! Microphone actions: muting, and per-app capture volumes in pushie's rule syntax.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// What to do with the microphone's mute switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MicMute {
    /// Mute it.
    On,
    /// Unmute it.
    Off,
    /// Change it to the other state.
    #[default]
    Toggle,
}

/// Who a [`MicRule`] is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MicTarget {
    /// Every app that no other rule names.
    All,
    /// Apps whose name or executable contains this text, ignoring case.
    App(String),
}

/// One rule: "app" hears the microphone, "!app" does not, "all" and "!all" are for everyone else.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct MicRule {
    /// Whether the app is silenced.
    pub mute: bool,
    /// Which apps.
    pub target: MicTarget,
}

/// A microphone rule without a name in it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} names no app; write \"discord\", \"!discord\", \"all\" or \"!all\"")]
pub struct ParseMicRuleError(pub String);

impl FromStr for MicRule {
    type Err = ParseMicRuleError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let trimmed = text.trim();
        let (mute, name) = match trimmed.strip_prefix('!') {
            Some(name) => (true, name.trim()),
            None => (false, trimmed),
        };
        let target = if name.is_empty() {
            return Err(ParseMicRuleError(text.to_owned()));
        } else if name.eq_ignore_ascii_case("all") {
            MicTarget::All
        } else {
            MicTarget::App(name.to_owned())
        };
        Ok(Self { mute, target })
    }
}

impl fmt::Display for MicRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match &self.target {
            MicTarget::All => "all",
            MicTarget::App(name) => name,
        };
        write!(f, "{}{name}", if self.mute { "!" } else { "" })
    }
}

impl From<MicRule> for String {
    fn from(rule: MicRule) -> Self {
        rule.to_string()
    }
}

impl TryFrom<String> for MicRule {
    type Error = ParseMicRuleError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

/// Who hears the microphone, and how loud it is.
///
/// The host sets the microphone's own volume to [`volume`](Self::volume) and then, for every stream
/// that captures from that microphone, the volume [`volume_for`](Self::volume_for) gives. It must
/// leave capture streams of other devices alone: those that record what the speakers play belong to
/// screen recorders and carry other apps' sound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MicRules {
    /// The rules, in any order.
    #[serde(default)]
    pub rules: Vec<MicRule>,
    /// The volume of the apps that hear the microphone: a linear factor, 1.0 is unchanged.
    #[serde(default = "full_volume")]
    pub volume: f64,
}

fn full_volume() -> f64 {
    1.0
}

impl Default for MicRules {
    fn default() -> Self {
        Self {
            rules: vec![MicRule {
                mute: false,
                target: MicTarget::All,
            }],
            volume: full_volume(),
        }
    }
}

impl MicRules {
    /// Rules from their text form.
    pub fn parse<S: AsRef<str>>(
        rules: impl IntoIterator<Item = S>,
        volume: f64,
    ) -> Result<Self, ParseMicRuleError> {
        let rules = rules
            .into_iter()
            .map(|rule| rule.as_ref().parse())
            .collect::<Result<_, _>>()?;
        Ok(Self { rules, volume })
    }

    /// Whether an app is silenced. `name` is what the app calls its stream, `executable` its
    /// process name; either may be empty.
    ///
    /// A rule that names the app beats "all" and "!all", so "discord, !all" lets only Discord
    /// listen and "all, !discord" everyone else. An app that is both allowed and silenced by name
    /// is silenced. An app no rule covers hears the microphone.
    pub fn silences(&self, name: &str, executable: &str) -> bool {
        let names = [name.to_lowercase(), executable.to_lowercase()];
        let named = |mute: bool| {
            self.rules.iter().any(|rule| match &rule.target {
                MicTarget::App(app) if rule.mute == mute => {
                    let app = app.to_lowercase();
                    names.iter().any(|name| name.contains(&app))
                }
                _ => false,
            })
        };
        named(true)
            || (!named(false)
                && self
                    .rules
                    .iter()
                    .any(|rule| rule.mute && rule.target == MicTarget::All))
    }

    /// The capture volume of an app: 0 when it is [silenced](Self::silences).
    pub fn volume_for(&self, name: &str, executable: &str) -> f64 {
        if self.silences(name, executable) {
            0.0
        } else {
            self.volume
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Volumes of OBS and Discord under some rules, as in pushie's test_mic_rules.py.
    fn volumes(rules: &[&str]) -> (f64, f64) {
        let rules = MicRules::parse(rules, 0.8).unwrap();
        (
            rules.volume_for("OBS", "obs"),
            rules.volume_for("Chromium", "Discord"),
        )
    }

    #[test]
    fn rules_resolve_like_pushie() {
        assert_eq!(volumes(&["!obs"]), (0.0, 0.8));
        assert_eq!(volumes(&["all"]), (0.8, 0.8));
        assert_eq!(volumes(&["!vesktop", "discord", "all"]), (0.8, 0.8));
        assert_eq!(volumes(&["discord", "!all"]), (0.0, 0.8));
        assert_eq!(volumes(&["all", "!discord"]), (0.8, 0.0));
        assert_eq!(volumes(&["!all"]), (0.0, 0.0));
        assert_eq!(volumes(&["discord", "!disc"]), (0.8, 0.0));
        assert_eq!(volumes(&["obs"]), (0.8, 0.8));
        assert_eq!(volumes(&[]), (0.8, 0.8));
    }

    #[test]
    fn rules_round_trip_as_text() {
        for (text, canonical) in [
            ("discord", "discord"),
            (" ! OBS ", "!OBS"),
            ("ALL", "all"),
            ("!All", "!all"),
        ] {
            assert_eq!(text.parse::<MicRule>().unwrap().to_string(), canonical);
        }
        for text in ["", " ", "!", "! "] {
            assert!(text.parse::<MicRule>().is_err());
        }
        let rules = MicRules::parse(["all", "!discord"], 1.0).unwrap();
        let json = serde_json::to_value(&rules).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "rules": ["all", "!discord"], "volume": 1.0 })
        );
        assert_eq!(serde_json::from_value::<MicRules>(json).unwrap(), rules);
    }
}
