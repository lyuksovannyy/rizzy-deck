//! Which application goes where.

use crate::graph::{Direction, Graph, Node, NodeId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// What a rule compares with its pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchField {
    /// The application's name or its executable.
    #[default]
    App,
    /// Only the application's name: "Spotify".
    Name,
    /// Only the executable, with or without ".exe": "spotify".
    Binary,
    /// The media role the application declares: "Music", "Game", "Communication".
    Role,
    /// The title of what is playing.
    Media,
}

/// Compares names without regard to case; `*` stands for any text and `?` for any character.
pub fn matches_pattern(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.trim().to_lowercase().chars().collect();
    let text: Vec<char> = text.trim().to_lowercase().chars().collect();
    if pattern.is_empty() {
        return false;
    }
    let (mut p, mut t) = (0, 0);
    // Where to go on when the text after the last star does not fit.
    let mut retry: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == '*' {
            retry = Some((p, t));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if let Some((star, from)) = retry {
            p = star + 1;
            t = from + 1;
            retry = Some((star, from + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// A device by its place in the deck, so that rules survive renaming and work on every system.
///
/// In settings it is a string: "default", "stream", "microphone", "channel:music",
/// "device:alsa_output.usb-...".
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DeviceRef {
    /// The system's default device.
    Default,
    /// A mixer channel, by id.
    Channel(String),
    /// The stream mix.
    Stream,
    /// The deck's microphone. For playback this is the side to play into, for recording the side
    /// applications record from.
    Microphone,
    /// The deck's copy of what plays outside its channels.
    Desktop,
    /// The deck's copy of what one application plays, by the application's name.
    App(String),
    /// Any device, by name or description.
    Device(String),
}

impl fmt::Display for DeviceRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::Channel(id) => write!(f, "channel:{id}"),
            Self::Stream => f.write_str("stream"),
            Self::Microphone => f.write_str("microphone"),
            Self::Desktop => f.write_str("desktop"),
            Self::App(name) => write!(f, "app:{name}"),
            Self::Device(name) => write!(f, "device:{name}"),
        }
    }
}

/// A text that names no device.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a device: use default, stream, microphone, channel:<id> or device:<name>")]
pub struct ParseDeviceError(pub String);

impl FromStr for DeviceRef {
    type Err = ParseDeviceError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(match text.split_once(':') {
            Some(("channel", id)) if !id.is_empty() => Self::Channel(id.to_owned()),
            Some(("app", name)) if !name.is_empty() => Self::App(name.to_owned()),
            Some(("device", name)) if !name.is_empty() => Self::Device(name.to_owned()),
            None if text == "default" => Self::Default,
            None if text == "stream" => Self::Stream,
            None if text == "microphone" => Self::Microphone,
            None if text == "desktop" => Self::Desktop,
            _ => return Err(ParseDeviceError(text.to_owned())),
        })
    }
}

impl Serialize for DeviceRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DeviceRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// How a stream gets to the device of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteMode {
    /// It leaves the device it was on.
    #[default]
    Move,
    /// It stays where it is and goes there as well. Needs
    /// [`Capabilities::port_links`](crate::Capabilities::port_links).
    Copy,
}

/// A persistent routing rule: "Spotify -> Music".
///
/// Of the rules that move a stream, the first that matches counts. Rules that copy add up. A rule
/// that moves to [`DeviceRef::Default`] leaves the stream where the system puts it, which exempts an
/// application from the rules below.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingRule {
    /// Off rules are kept but do nothing.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Whether it is about what applications play or what they record.
    #[serde(default)]
    pub direction: Direction,
    /// What to compare.
    #[serde(default)]
    pub field: MatchField,
    /// What to compare with; see [`matches_pattern`]. "*" matches every application.
    pub pattern: String,
    /// Move or copy.
    #[serde(default)]
    pub mode: RouteMode,
    /// Where to.
    pub target: DeviceRef,
}

fn yes() -> bool {
    true
}

impl RoutingRule {
    /// A rule that moves what an application plays.
    pub fn playback(pattern: impl Into<String>, target: DeviceRef) -> Self {
        Self {
            enabled: true,
            direction: Direction::Playback,
            field: MatchField::App,
            pattern: pattern.into(),
            mode: RouteMode::Move,
            target,
        }
    }

    /// A rule that makes an application record from another device.
    pub fn recording(pattern: impl Into<String>, target: DeviceRef) -> Self {
        Self {
            direction: Direction::Recording,
            ..Self::playback(pattern, target)
        }
    }

    /// Makes the rule compare something else.
    pub fn with_field(self, field: MatchField) -> Self {
        Self { field, ..self }
    }

    /// Makes the rule copy instead of move.
    pub fn copying(self) -> Self {
        Self {
            mode: RouteMode::Copy,
            ..self
        }
    }

    /// Whether the rule is about this stream.
    pub fn matches(&self, node: &Node) -> bool {
        if !self.enabled || node.stream_direction() != Some(self.direction) {
            return false;
        }
        let is = |text: &str| matches_pattern(&self.pattern, text);
        let binary = |b: &str| is(b) || strip_exe(b).is_some_and(is);
        match self.field {
            MatchField::App => is(&node.app.name) || binary(&node.app.binary),
            MatchField::Name => is(&node.app.name),
            MatchField::Binary => binary(&node.app.binary),
            MatchField::Role => is(&node.media_role),
            MatchField::Media => is(&node.media_name),
        }
    }
}

fn strip_exe(binary: &str) -> Option<&str> {
    let at = binary.len().checked_sub(4)?;
    let suffix = binary.get(at..)?;
    suffix.eq_ignore_ascii_case(".exe").then(|| &binary[..at])
}

/// Something the rules ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlannedRoute {
    /// The application's stream.
    pub stream: NodeId,
    /// The device.
    pub device: NodeId,
    /// Move or copy.
    pub mode: RouteMode,
    /// Playback or recording.
    pub direction: Direction,
}

/// Whether rules may touch a stream at all: not the deck's own ones (its mixer plays into the
/// channels, so capturing it would feed back) and not the insides of filters.
pub fn is_routable(node: &Node, own_process: u32) -> bool {
    node.stream_direction().is_some()
        && node.app.process_id != Some(own_process)
        && node.owner.is_none()
        && !node.is_filter
}

/// What the rules ask for in this graph, whether or not it is already so.
///
/// `resolve` finds the device of a reference. Rules whose device is missing are skipped, so the next
/// matching rule counts. A stream that records what a sink plays (a screen recorder, for example)
/// is only touched by a rule that names it, not by a pattern of nothing but stars.
pub fn plan_routes(
    graph: &Graph,
    rules: &[RoutingRule],
    own_process: u32,
    resolve: impl Fn(&DeviceRef, Direction) -> Option<NodeId>,
) -> Vec<PlannedRoute> {
    let mut planned = Vec::new();
    let streams = graph.nodes.values().filter(|n| is_routable(n, own_process));
    for stream in streams {
        let mut moved = false;
        for rule in rules.iter().filter(|r| r.matches(stream)) {
            let catch_all = rule.pattern.trim().chars().all(|c| c == '*');
            if (stream.captures_monitor && catch_all) || (moved && rule.mode == RouteMode::Move) {
                continue;
            }
            if rule.target == DeviceRef::Default && rule.mode == RouteMode::Move {
                moved = true;
                continue;
            }
            let Some(device) = resolve(&rule.target, rule.direction) else {
                log::debug!("no device for the rule {} -> {}", rule.pattern, rule.target);
                continue;
            };
            moved |= rule.mode == RouteMode::Move;
            let route = PlannedRoute {
                stream: stream.id,
                device,
                mode: rule.mode,
                direction: rule.direction,
            };
            if !planned.contains(&route) {
                planned.push(route);
            }
        }
    }
    planned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::NodeClass;
    use crate::graph::tests::add_node;

    #[test]
    fn patterns() {
        for (pattern, text, expected) in [
            ("Spotify", "spotify", true),
            (" spotify ", "Spotify", true),
            ("spot", "spotify", false),
            ("spot*", "Spotify", true),
            ("*chrom*", "Google Chrome", true),
            ("*a*b", "xaybzb", true),
            ("*a*b", "xaybz", false),
            ("d?scord", "Discord", true),
            ("*", "anything", true),
            ("*", "", true),
            ("", "", false),
            ("ÄPP*", "äpp one", true),
        ] {
            assert_eq!(matches_pattern(pattern, text), expected, "{pattern} {text}");
        }
    }

    #[test]
    fn device_references_round_trip() {
        for text in [
            "default",
            "stream",
            "microphone",
            "channel:music",
            "device:a:b",
        ] {
            assert_eq!(text.parse::<DeviceRef>().unwrap().to_string(), text);
        }
        for bad in ["", "music", "channel:", "sink:x"] {
            assert!(bad.parse::<DeviceRef>().is_err(), "{bad}");
        }
    }

    #[test]
    fn fields() {
        let mut graph = Graph::default();
        let id = add_node(&mut graph, 1, "Spotify AB", NodeClass::PlaybackStream, &[]);
        let node = graph.nodes.get_mut(&id).unwrap();
        node.app.binary = "Spotify.EXE".into();
        node.media_role = "Music".into();
        let rule = |pattern: &str, field| {
            RoutingRule::playback(pattern, DeviceRef::Default)
                .with_field(field)
                .matches(node)
        };
        assert!(rule("spotify", MatchField::App));
        assert!(rule("spotify.exe", MatchField::Binary));
        assert!(!rule("spotify", MatchField::Name));
        assert!(rule("spotify ab", MatchField::Name));
        assert!(rule("music", MatchField::Role));
        assert!(!rule("spotify", MatchField::Media));
        assert!(!RoutingRule::recording("spotify", DeviceRef::Default).matches(node));
        let off = RoutingRule {
            enabled: false,
            ..RoutingRule::playback("*", DeviceRef::Default)
        };
        assert!(!off.matches(node));
    }

    fn channel(id: &str) -> DeviceRef {
        DeviceRef::Channel(id.into())
    }

    fn resolve(device: &DeviceRef, _: Direction) -> Option<NodeId> {
        match device {
            DeviceRef::Channel(id) => id.parse().ok().map(NodeId),
            DeviceRef::Microphone => Some(NodeId(99)),
            _ => None,
        }
    }

    #[test]
    fn the_first_move_wins_and_copies_add_up() {
        let mut graph = Graph::default();
        let app = add_node(&mut graph, 1, "App", NodeClass::PlaybackStream, &[]);
        let rules = [
            RoutingRule::playback("app", DeviceRef::Stream), // cannot be resolved
            RoutingRule::playback("app", channel("50")),
            RoutingRule::playback("*", channel("51")),
            RoutingRule::playback("*", DeviceRef::Microphone).copying(),
            RoutingRule::playback("app", DeviceRef::Microphone).copying(),
        ];
        let exempt = [
            RoutingRule::playback("app", DeviceRef::Default),
            rules[2].clone(),
        ];
        assert!(plan_routes(&graph, &exempt, 0, resolve).is_empty());
        let plan = plan_routes(&graph, &rules, 0, resolve);
        let plan: Vec<_> = plan
            .iter()
            .map(|r| (r.stream, r.device.0, r.mode))
            .collect();
        assert_eq!(
            plan,
            [(app, 50, RouteMode::Move), (app, 99, RouteMode::Copy)]
        );
    }

    #[test]
    fn own_streams_filters_and_monitor_recordings_are_left_alone() {
        let mut graph = Graph::default();
        let mut add = |id, change: fn(&mut Node)| {
            let id = add_node(&mut graph, id, "App", NodeClass::RecordingStream, &[]);
            change(graph.nodes.get_mut(&id).unwrap());
        };
        add(1, |n| n.app.process_id = Some(7));
        add(2, |n| n.is_filter = true);
        add(3, |n| n.captures_monitor = true);
        add(4, |_| {});
        let all = [RoutingRule::recording("*", channel("50"))];
        let streams = |rules: &[_]| -> Vec<u64> {
            let plan = plan_routes(&graph, rules, 7, resolve);
            plan.iter().map(|r| r.stream.0).collect()
        };
        assert_eq!(streams(&all), [4]);
        let named = [RoutingRule::recording("app", channel("50"))];
        assert_eq!(streams(&named), [3, 4]);
    }
}
