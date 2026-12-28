//! Which application goes where.

use crate::defaults::ActiveDefault;
use crate::family::{Family, StreamFamilies, kinship};
use crate::graph::{Direction, Graph, Node, NodeId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// What a rule compares with its pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchField {
    /// The application's name or its executable.
    #[default]
    App,
    /// Only the application's name, with or without ".exe": "Spotify".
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
    /// Also what the application starts: a launcher and its games. Only for a rule that compares names or
    /// executables. An older version takes it for a rule for the application alone.
    #[serde(default, skip_serializing_if = "is_false")]
    pub with_children: bool,
}

fn yes() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !value
}

/// A stream with what is known about it, for asking whether a rule is about it.
#[derive(Debug, Clone, Copy)]
pub struct Subject<'a> {
    /// The stream.
    pub node: &'a Node,
    /// Where its process comes from; see [`Router::families`](crate::Router::families). Without it, a rule
    /// for a launcher finds only the launcher, and what is in its sandbox.
    pub family: Option<&'a Family>,
}

impl<'a> Subject<'a> {
    /// A stream, with its family if that is known.
    pub fn new(node: &'a Node, families: &'a StreamFamilies) -> Self {
        Self {
            node,
            family: families.get(&node.id).map(|family| &**family),
        }
    }
}

impl<'a> From<&'a Node> for Subject<'a> {
    fn from(node: &'a Node) -> Self {
        Self { node, family: None }
    }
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
            with_children: false,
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

    /// Makes the rule count for what the application starts as well.
    pub fn with_children(self) -> Self {
        Self {
            with_children: true,
            ..self
        }
    }

    /// Whether the rule is about this stream.
    pub fn matches<'a>(&self, stream: impl Into<Subject<'a>>) -> bool {
        let Subject { node, family } = stream.into();
        if !self.enabled || node.stream_direction() != Some(self.direction) {
            return false;
        }
        self.names(node) || self.started(node, family)
    }

    /// Whether what it compares fits the stream itself.
    fn names(&self, node: &Node) -> bool {
        let is = |text: &str| matches_pattern(&self.pattern, text);
        // Programs in Wine are often called like their file.
        let is_program = |name: &str| is(name) || strip_exe(name).is_some_and(is);
        match self.field {
            MatchField::App => is_program(&node.app.name) || is_program(&node.app.binary),
            MatchField::Name => is_program(&node.app.name),
            MatchField::Binary => is_program(&node.app.binary),
            MatchField::Role => is(&node.media_role),
            MatchField::Media => is(&node.media_name),
        }
    }

    /// Whether the rule is for a launcher that has started the application of the stream.
    fn started(&self, node: &Node, family: Option<&Family>) -> bool {
        let is = |text: &str| matches_pattern(&self.pattern, text);
        self.kind() == RuleKind::Launcher && kinship(&node.app, family, is).is_some()
    }

    /// How narrow the rule is.
    pub fn kind(&self) -> RuleKind {
        match self.field {
            _ if self.is_for_all() => RuleKind::Everything,
            MatchField::App | MatchField::Name | MatchField::Binary if self.with_children => {
                RuleKind::Launcher
            }
            MatchField::App | MatchField::Name | MatchField::Binary => RuleKind::App,
            MatchField::Role => RuleKind::Role,
            MatchField::Media => RuleKind::Title,
        }
    }

    /// Whether the pattern is nothing but stars.
    pub fn is_for_all(&self) -> bool {
        let pattern = self.pattern.trim();
        !pattern.is_empty() && pattern.chars().all(|c| c == '*')
    }

    /// Whether a rule behind this one never decides anything, whatever plays: this one takes all of its
    /// streams. That is only said where the two rules alone tell it, so `false` means nothing.
    pub fn hides(&self, later: &RoutingRule) -> bool {
        let both_move = self.mode == RouteMode::Move && later.mode == RouteMode::Move;
        if !self.enabled || !both_move || self.direction != later.direction {
            return false;
        }
        if self.is_for_all() && self.field == MatchField::App {
            // A recorder of the screen is only for a rule that names it.
            return self.direction == Direction::Playback || later.is_for_all();
        }
        let covers = self.field == later.field
            || (self.field == MatchField::App
                && matches!(later.field, MatchField::Name | MatchField::Binary));
        let is_same = self.pattern.trim().to_lowercase() == later.pattern.trim().to_lowercase();
        // Without a star the later one is about a single name, which this one may fit as well.
        let name = later.pattern.trim();
        let is_name = !name.contains(['*', '?'])
            // As above.
            && (self.direction == Direction::Playback || !self.is_for_all());
        let fits = |text: &str| matches_pattern(&self.pattern, text);
        let is_app = !matches!(later.field, MatchField::Role | MatchField::Media);
        // That name may be the one of a file, and be written with or without its end.
        let short = strip_exe(name).filter(|_| is_app);
        let takes_name = is_name && (fits(name) || short.is_some_and(fits));
        let takes_games = self.with_children || later.kind() != RuleKind::Launcher;
        covers && (is_same || takes_name) && takes_games
    }

    /// Where to put this rule into a list, so that no rule of a wider kind hides it: before the first
    /// one of those, and behind everything else. The list itself may have any order.
    pub fn place_in(&self, rules: &[RoutingRule]) -> usize {
        let kind = self.kind();
        let wider = rules.iter().position(|rule| rule.kind() > kind);
        wider.unwrap_or(rules.len())
    }
}

/// The name of a program without ".exe", if it has that.
pub fn strip_exe(name: &str) -> Option<&str> {
    let name = name.trim();
    let at = name.len().checked_sub(4)?;
    let suffix = name.get(at..)?;
    suffix.eq_ignore_ascii_case(".exe").then(|| &name[..at])
}

/// How narrow a rule is, the narrowest first. It follows from the rule and is never saved.
///
/// It says where a new rule goes in the list ([`RoutingRule::place_in`]). Which rule decides is a
/// matter of the order of the list alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RuleKind {
    /// A site in a tab of a browser. No rule is of this kind yet.
    Tab,
    /// The title of what plays.
    Title,
    /// One application, by its name or its executable.
    App,
    /// An application with everything that it starts.
    Launcher,
    /// The media role that applications declare.
    Role,
    /// Every application.
    Everything,
}

/// Whose rule it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleOwner {
    /// The user's, by its place in [`RoutingConfig::rules`](crate::RoutingConfig::rules).
    User(usize),
    /// One that comes with the program, by its id; see [`default_rule`](crate::default_rule).
    Default(&'static str),
}

/// A rule in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRule {
    /// Whose it is. `None` for what the deck needs for itself, which only copies.
    pub owner: Option<RuleOwner>,
    /// The rule.
    pub rule: RoutingRule,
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

/// What the rules say about the streams of a graph.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Decision {
    /// What they ask for, whether or not it is already so.
    pub planned: Vec<PlannedRoute>,
    /// The rule that decides where a stream plays or records. That may be one that leaves it where the
    /// system puts it, for which nothing is planned. Rules that copy decide nothing.
    pub why: BTreeMap<NodeId, RuleOwner>,
}

/// Applies the rules to the streams of a graph.
///
/// `resolve` finds the device of a reference. Rules whose device is missing are skipped, so the next
/// matching rule counts. A stream that records what a sink plays (a screen recorder, for example)
/// is only touched by a rule that names it, not by a pattern of nothing but stars or by one for the
/// launcher that has started it.
///
/// `defaults` count for a stream that no rule moves, and before a rule for every application: otherwise one
/// such rule would hide them all. Of those that are about a stream, one for the application goes before one for
/// its launcher, and that before one for a media role. The nearest launcher counts.
///
/// `families` says what the launcher rules need to know; see [`Router::families`](crate::Router::families).
pub fn decide(
    graph: &Graph,
    families: &StreamFamilies,
    rules: &[ActiveRule],
    defaults: &[ActiveDefault],
    own_process: u32,
    resolve: impl Fn(&DeviceRef, Direction) -> Option<NodeId>,
) -> Decision {
    let mut decision = Decision::default();
    let streams = graph.nodes.values().filter(|n| is_routable(n, own_process));
    for stream in streams {
        let mut moved = false;
        let subject = Subject::new(stream, families);
        // The rule that comes with the program, and its device, if it does not leave the stream alone.
        let by_default = || {
            let found = defaults.iter().filter_map(|active| {
                let nearness = active.rule.nearness(subject)?;
                let device = match &active.target {
                    DeviceRef::Default => None,
                    // A channel that is not there is no problem.
                    target => Some(resolve(target, Direction::Playback)?),
                };
                let owner = RuleOwner::Default(&active.rule.id);
                Some(((active.rule.kind(), nearness), (Some(owner), device)))
            });
            found.min_by_key(|(order, _)| *order).map(|(_, it)| it)
        };
        let plan = |device, mode| PlannedRoute {
            stream: stream.id,
            device,
            mode,
            direction: stream.stream_direction().unwrap_or_default(),
        };
        for ActiveRule { owner, rule } in rules.iter().filter(|r| r.rule.matches(subject)) {
            let is_move = rule.mode == RouteMode::Move;
            let is_named = !rule.is_for_all() && rule.names(stream);
            if (stream.captures_monitor && !is_named) || (moved && is_move) {
                continue;
            }
            let device = match rule.target {
                DeviceRef::Default if is_move => None,
                _ => match resolve(&rule.target, rule.direction) {
                    Some(device) => Some(device),
                    None => {
                        log::debug!("no device for the rule {} -> {}", rule.pattern, rule.target);
                        continue;
                    }
                },
            };
            let own = (*owner, device);
            let (owner, device) = match is_move && rule.is_for_all() {
                true => by_default().unwrap_or(own),
                false => own,
            };
            if is_move {
                moved = true;
                decision.why.extend(owner.map(|owner| (stream.id, owner)));
            }
            let route = device.map(|device| plan(device, rule.mode));
            if let Some(route) = route.filter(|route| !decision.planned.contains(route)) {
                decision.planned.push(route);
            }
        }
        if !moved && let Some((owner, device)) = by_default() {
            decision.why.extend(owner.map(|owner| (stream.id, owner)));
            let route = device.map(|device| plan(device, RouteMode::Move));
            decision.planned.extend(route);
        }
    }
    decision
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
                .matches(&*node)
        };
        assert!(rule("spotify", MatchField::App));
        assert!(rule("spotify.exe", MatchField::Binary));
        assert!(!rule("spotify", MatchField::Name));
        assert!(rule("spotify ab", MatchField::Name));
        assert!(rule("music", MatchField::Role));
        assert!(!rule("spotify", MatchField::Media));
        assert!(!RoutingRule::recording("spotify", DeviceRef::Default).matches(&*node));
        let off = RoutingRule {
            enabled: false,
            ..RoutingRule::playback("*", DeviceRef::Default)
        };
        assert!(!off.matches(&*node));
    }

    #[test]
    fn a_rule_can_hide_a_later_one() {
        let rule = |pattern: &str| RoutingRule::playback(pattern, DeviceRef::Stream);
        assert!(rule("Spotify").hides(&rule(" spotify ")));
        assert!(rule("*").hides(&rule("Spotify")));
        assert!(!rule("Spotify").hides(&rule("*")));
        assert!(rule("Spot*").hides(&rule("Spotify")));
        assert!(rule("PEAK").hides(&rule("peak.exe")));
        assert!(!rule("Spotify").hides(&rule("Spot*")));
        assert!(
            !rule("*fox").hides(&rule("*fire*")),
            "not told by these alone"
        );
        let title = |pattern: &str| rule(pattern).with_field(MatchField::Media);
        assert!(!title("setup").hides(&title("setup.exe")));
        let by_name = rule("Spotify").with_field(MatchField::Name);
        assert!(rule("Spotify").hides(&by_name));
        assert!(!by_name.hides(&rule("Spotify")));
        // The games are left.
        assert!(!rule("Steam").hides(&rule("Steam").with_children()));
        assert!(rule("Steam").with_children().hides(&rule("Steam")));
        // Copies add up, and what is off or about recordings is something else.
        assert!(!rule("*").copying().hides(&rule("Spotify")));
        assert!(!rule("*").hides(&rule("Spotify").copying()));
        let recording = |pattern: &str| RoutingRule::recording(pattern, DeviceRef::Microphone);
        assert!(!rule("*").hides(&recording("OBS")));
        assert!(!recording("*").hides(&recording("OBS")));
        assert!(recording("*").hides(&recording("*")));
        let off = RoutingRule {
            enabled: false,
            ..rule("*")
        };
        assert!(!off.hides(&rule("Spotify")));
    }

    #[test]
    fn exe_is_left_out_of_names_and_executables() {
        let mut graph = Graph::default();
        let id = add_node(&mut graph, 1, "PEAK.exe", NodeClass::PlaybackStream, &[]);
        let node = graph.nodes.get_mut(&id).unwrap();
        node.app.binary = "wine64-preloader".into();
        let matches = |pattern: &str, field| {
            RoutingRule::playback(pattern, DeviceRef::Stream)
                .with_field(field)
                .matches(&*node)
        };
        for pattern in ["PEAK", "peak", "PEAK.exe", "p?ak"] {
            assert!(matches(pattern, MatchField::App), "{pattern}");
            assert!(matches(pattern, MatchField::Name), "{pattern}");
            assert!(!matches(pattern, MatchField::Binary), "{pattern}");
        }
        assert!(!matches("peak.", MatchField::App));
        for (name, short) in [
            ("Game.EXE", Some("Game")),
            ("é.exe", Some("é")),
            ("exe", None),
            ("aé.xe", None),
            ("Game.exe.bak", None),
        ] {
            assert_eq!(strip_exe(name), short, "{name}");
        }
    }

    #[test]
    fn a_new_rule_goes_before_the_wider_ones() {
        let rule = |pattern: &str, field| {
            RoutingRule::playback(pattern, DeviceRef::Stream).with_field(field)
        };
        let title = rule("*SoundCloud*", MatchField::Media);
        let app = rule("Firefox", MatchField::App);
        let role = rule("Game", MatchField::Role);
        let all = rule(" * ", MatchField::App);
        let launcher = rule("Steam", MatchField::App).with_children();
        let kinds = [&title, &app, &launcher, &role, &all].map(|rule| rule.kind());
        use RuleKind::{App, Everything, Launcher, Role, Tab, Title};
        assert_eq!(kinds, [Title, App, Launcher, Role, Everything]);
        // Nothing is started by a title, a role or everything.
        let plain = [&title, &role, &all].map(|rule| rule.clone().with_children().kind());
        assert_eq!(plain, [Title, Role, Everything]);
        assert!([Tab, Title, App, Launcher, Role, Everything].is_sorted());
        for field in [MatchField::Name, MatchField::Binary] {
            assert_eq!(rule("Firefox", field).kind(), App);
        }
        // Whatever it compares, it fits everything. An empty pattern fits nothing.
        assert_eq!(rule("**", MatchField::Role).kind(), Everything);
        assert_eq!(rule("", MatchField::App).kind(), App);

        let list = [app.clone(), role.clone(), all.clone()];
        assert_eq!(title.place_in(&list), 0);
        assert_eq!(app.place_in(&list), 1, "behind those of its own kind");
        assert_eq!(launcher.place_in(&list), 1);
        assert_eq!(app.place_in(&[launcher]), 0);
        assert_eq!(role.place_in(&list), 2);
        assert_eq!(all.place_in(&list), 3);
        assert_eq!(all.place_in(&[]), 0);
        // In a list with an order of the user's own, nothing wider may come first.
        assert_eq!(app.place_in(&[all, title, app.clone()]), 0);
    }

    /// Whatever the kinds of two rules, the first in the list decides.
    #[test]
    fn the_order_of_the_list_decides_between_all_kinds() {
        let mut graph = Graph::default();
        let id = add_node(&mut graph, 1, "Firefox", NodeClass::PlaybackStream, &[]);
        let node = graph.nodes.get_mut(&id).unwrap();
        node.media_name = "Night Drive | SoundCloud".into();
        node.media_role = "Music".into();
        let kinds = [
            ("*soundcloud*", MatchField::Media),
            ("firefox", MatchField::App),
            ("Firefox", MatchField::Name),
            ("firefox", MatchField::Binary),
            ("music", MatchField::Role),
            ("*", MatchField::App),
        ];
        for (first, second) in kinds.iter().flat_map(|a| kinds.iter().map(move |b| (a, b))) {
            let rules = [(first, "50"), (second, "51")].map(|((pattern, field), device)| {
                RoutingRule::playback(*pattern, channel(device)).with_field(*field)
            });
            let decision = decide(
                &graph,
                &StreamFamilies::new(),
                &active(&rules),
                &[],
                0,
                resolve,
            );
            let devices: Vec<_> = decision.planned.iter().map(|r| r.device.0).collect();
            assert_eq!(devices, [50], "{first:?} before {second:?}");
            assert_eq!(decision.why, [(id, RuleOwner::User(0))].into());
        }
    }

    #[test]
    fn copies_and_the_rules_of_the_deck_decide_nothing() {
        let mut graph = Graph::default();
        let app = add_node(&mut graph, 1, "App", NodeClass::PlaybackStream, &[]);
        let mut rules = active(&[RoutingRule::playback("app", channel("50")).copying()]);
        rules.push(ActiveRule {
            owner: None,
            rule: RoutingRule::playback("*", DeviceRef::Microphone).copying(),
        });
        let decision = decide(&graph, &StreamFamilies::new(), &rules, &[], 0, resolve);
        assert_eq!(decision.planned.len(), 2);
        assert!(decision.planned.iter().all(|route| route.stream == app));
        assert!(decision.why.is_empty());
    }

    /// The rules of a user.
    fn active(rules: &[RoutingRule]) -> Vec<ActiveRule> {
        let config = crate::RoutingConfig {
            rules: rules.to_vec(),
            ..crate::RoutingConfig::default()
        };
        config.active_rules()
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
        let decision = decide(
            &graph,
            &StreamFamilies::new(),
            &active(&exempt),
            &[],
            0,
            resolve,
        );
        assert!(decision.planned.is_empty());
        assert_eq!(decision.why, [(app, RuleOwner::User(0))].into());
        let decision = decide(
            &graph,
            &StreamFamilies::new(),
            &active(&rules),
            &[],
            0,
            resolve,
        );
        // Not the first one, whose device is missing.
        assert_eq!(decision.why, [(app, RuleOwner::User(1))].into());
        let plan: Vec<_> = decision
            .planned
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
            let decision = decide(
                &graph,
                &StreamFamilies::new(),
                &active(rules),
                &[],
                7,
                resolve,
            );
            let streams: Vec<_> = decision.planned.iter().map(|r| r.stream).collect();
            assert_eq!(decision.why.into_keys().collect::<Vec<_>>(), streams);
            streams.iter().map(|id| id.0).collect()
        };
        assert_eq!(streams(&all), [4]);
        let named = [RoutingRule::recording("app", channel("50"))];
        assert_eq!(streams(&named), [3, 4]);
    }
}
