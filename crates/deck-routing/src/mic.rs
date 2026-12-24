//! Which applications hear the microphone, in pushie's notation.
//!
//! A rule list names applications by a part of their name or executable. `discord` lets an
//! application hear the microphone at the given volume and `!discord` silences it. `all` and `!all`
//! cover everything no other rule names. A rule that names an application beats the catch-all, and
//! if one both silences and allows an application, it is silenced. Applications no rule covers hear
//! the microphone.
//!
//! - `!vesktop, all`: everyone hears the microphone except Vesktop.
//! - `discord, !all`: only Discord hears it.
//!
//! Only streams that record from the microphone are touched. One that records what a sink plays
//! belongs to a screen recorder and carries the sound of other applications.

use crate::backend::RoutingBackend;
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Node, NodeId};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

/// A parsed list of microphone rules. In settings and macros it is a list of strings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "Vec<String>", into = "Vec<String>")]
pub struct MicRules {
    rules: Vec<(String, bool)>,
}

impl MicRules {
    /// Reads rules, one per item. Empty items are skipped.
    pub fn new<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Self {
        let parse = |item: S| {
            let item = item.as_ref().trim();
            let (name, allow) = match item.strip_prefix('!') {
                Some(name) => (name, false),
                None => (item, true),
            };
            let name = name.trim().to_lowercase();
            (!name.is_empty()).then_some((name, allow))
        };
        Self {
            rules: items.into_iter().filter_map(parse).collect(),
        }
    }

    /// Whether there are no rules, so that everyone hears the microphone.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether an application hears the microphone.
    pub fn allows(&self, app_name: &str, binary: &str) -> bool {
        let (app_name, binary) = (app_name.to_lowercase(), binary.to_lowercase());
        let named = |allow: bool| {
            self.rules.iter().any(|(name, a)| {
                *a == allow
                    && name != "all"
                    && (app_name.contains(name.as_str()) || binary.contains(name.as_str()))
            })
        };
        let mutes_all = || self.rules.iter().any(|(name, a)| !a && name == "all");
        !named(false) && (named(true) || !mutes_all())
    }

    /// The level for every stream that records from `microphone`: `level`, or 0 if it is silenced.
    pub fn plan(&self, graph: &Graph, microphone: NodeId, level: f32) -> Vec<(NodeId, f32)> {
        let records_mic = |stream: &&Node| {
            let devices = graph.devices_of(stream.id);
            // Unlinked: it may well record from the microphone next.
            !stream.captures_monitor && (devices.is_empty() || devices.contains(&microphone))
        };
        let own = std::process::id();
        graph
            .streams(Direction::Recording)
            .filter(|s| s.app.process_id != Some(own) && !s.is_filter)
            .filter(records_mic)
            .map(|s| {
                let name = if s.app.name.is_empty() {
                    &s.name
                } else {
                    &s.app.name
                };
                let allowed = self.allows(name, &s.app.binary);
                (s.id, if allowed { level } else { 0.0 })
            })
            .collect()
    }
}

impl From<Vec<String>> for MicRules {
    fn from(items: Vec<String>) -> Self {
        Self::new(items)
    }
}

impl From<MicRules> for Vec<String> {
    fn from(rules: MicRules) -> Self {
        let text = |(name, allow): (String, bool)| if allow { name } else { format!("!{name}") };
        rules.rules.into_iter().map(text).collect()
    }
}

impl FromStr for MicRules {
    type Err = Infallible;

    /// Reads rules separated by commas.
    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        Ok(Self::new(text.split(',')))
    }
}

impl fmt::Display for MicRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&Vec::from(self.clone()).join(", "))
    }
}

/// Controls a microphone: what macros need.
///
/// Without [`with_device`](Self::with_device) this is the default source at the time of each call.
#[derive(Clone, Copy)]
pub struct MicControl<'a> {
    backend: &'a dyn RoutingBackend,
    device: Option<NodeId>,
}

impl<'a> MicControl<'a> {
    /// Controls the default microphone.
    pub fn new(backend: &'a dyn RoutingBackend) -> Self {
        let device = None;
        Self { backend, device }
    }

    /// Controls this microphone instead.
    pub fn with_device(self, device: NodeId) -> Self {
        let device = Some(device);
        Self { device, ..self }
    }

    /// The microphone, with its present volume.
    pub fn node(&self) -> Result<Node> {
        // A polled graph may be older than a change made in another program.
        let graph = if self.backend.capabilities().live_events {
            self.backend.graph()
        } else {
            Arc::new(self.backend.snapshot()?)
        };
        let node = match self.device {
            Some(id) => graph.node(id),
            None => graph.default_device(Direction::Recording),
        };
        node.cloned()
            .ok_or_else(|| RoutingError::NotFound("a microphone".to_owned()))
    }

    /// Whether it is muted.
    pub fn is_muted(&self) -> Result<bool> {
        Ok(self.node()?.volume.is_some_and(|v| v.muted))
    }

    /// Mutes or unmutes it.
    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.backend.set_mute(self.node()?.id, muted)
    }

    /// Mutes it if it is on and the other way round. Returns whether it is muted now.
    pub fn toggle(&self) -> Result<bool> {
        let node = self.node()?;
        let muted = !node.volume.is_some_and(|v| v.muted);
        self.backend.set_mute(node.id, muted)?;
        Ok(muted)
    }

    /// Sets its level; 1.0 is 100 percent.
    pub fn set_volume(&self, level: f32) -> Result<()> {
        self.backend.set_volume(self.node()?.id, level)
    }

    /// Changes its level by `delta`, within what is allowed. Returns the new level.
    pub fn adjust_volume(&self, delta: f32) -> Result<f32> {
        let node = self.node()?;
        let max = self.backend.capabilities().max_device_level;
        let current = node.volume.map_or(1.0, |v| v.level);
        let level = (current + delta).clamp(0.0, max);
        self.backend.set_volume(node.id, level)?;
        Ok(level)
    }

    /// Sets the level of the microphone and of every application that records from it: `level`, or 0
    /// for those the rules silence. Applies once, to the applications that record now. Returns how
    /// many of them were set.
    ///
    /// pushie passes its volume to `pactl` as a linear factor; convert one from a pushie macro with
    /// [`linear_to_level`](crate::linear_to_level). 0 and 1 are the same on both scales.
    pub fn apply_rules(&self, rules: &MicRules, level: f32) -> Result<usize> {
        let node = self.node()?;
        self.backend.set_volume(node.id, level)?;
        let graph = self.backend.graph();
        let mut count = 0;
        let mut failure = None;
        for (stream, level) in rules.plan(&graph, node.id, level) {
            match self.backend.set_volume(stream, level) {
                Ok(()) => count += 1,
                // It may have ended in the meantime.
                Err(_) if self.backend.snapshot()?.node(stream).is_none() => {}
                Err(error) => failure = Some(error),
            }
        }
        failure.map_or(Ok(count), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::NodeClass;
    use crate::graph::tests::{add_node, link};

    #[test]
    fn pushie_rules() {
        let allows = |rules: &str, app: &str, binary: &str| {
            rules.parse::<MicRules>().unwrap().allows(app, binary)
        };
        assert!(allows("discord, !all", "Discord", "discord"));
        assert!(!allows("discord, !all", "OBS", "obs"));
        assert!(allows("!vesktop, all", "Discord", "discord"));
        assert!(!allows("!vesktop, all", "Chromium", "vesktop.bin"));
        assert!(!allows("!discord, discord", "Discord", ""), "mute wins");
        assert!(allows("!obs", "Discord", ""), "not covered");
        assert!(allows("", "Discord", ""));
        assert!(allows("!all, DISC", "Discord", ""), "part of a name");
    }

    #[test]
    fn rules_print_and_serialize_as_a_list() {
        let rules: MicRules = " !Vesktop ,, discord , !, all".parse().unwrap();
        assert_eq!(rules.to_string(), "!vesktop, discord, all");
        let json = serde_json::to_string(&rules).unwrap();
        assert_eq!(json, r#"["!vesktop","discord","all"]"#);
        assert_eq!(serde_json::from_str::<MicRules>(&json).unwrap(), rules);
    }

    #[test]
    fn only_streams_on_the_microphone_are_planned() {
        let mut g = Graph::default();
        let mic = add_node(&mut g, 1, "mic", NodeClass::Source, &["MONO"]);
        let other = add_node(&mut g, 2, "line", NodeClass::Source, &["MONO"]);
        let mut app = |id, name, source: Option<NodeId>| {
            let app = add_node(&mut g, id, name, NodeClass::RecordingStream, &["MONO"]);
            if let Some(source) = source {
                link(&mut g, source, app);
            }
            app
        };
        let discord = app(3, "Discord", Some(mic));
        let obs = app(4, "OBS", Some(mic));
        app(5, "Line", Some(other));
        let waiting = app(6, "Waiting", None);
        let screen = app(7, "Screen", Some(mic));
        g.nodes.get_mut(&screen).unwrap().captures_monitor = true;
        let rules: MicRules = "discord, !all".parse().unwrap();
        assert_eq!(
            rules.plan(&g, mic, 1.2),
            [(discord, 1.2), (obs, 0.0), (waiting, 0.0)]
        );
    }
}
