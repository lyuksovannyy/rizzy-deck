//! The settings of the routing engine.

use crate::defaults::{ActiveDefault, DefaultRules};
use crate::device::{CablePair, Capabilities, DeviceSpec, VirtualCable, find_cables};
use crate::graph::{Direction, Graph};
use crate::route::{AudioRoute, MixerPath, RouteDestination, RouteMaster, RouteSource};
use crate::rules::{ActiveRule, DeviceRef, RoutingRule, RuleOwner};
use deck_core::settings::{Section, SettingDescriptor, SettingKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// A mixer channel that applications can play into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelConfig {
    /// A short id for rules and device names: "game".
    pub id: String,
    /// The name to show: "Game".
    pub name: String,
    /// Whether its device exists.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// An existing device to use instead of creating a virtual one, by name or description; see
    /// [`Graph::device`](crate::Graph::device). On Windows and macOS, where devices need a driver,
    /// this is the only way to have channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

fn yes() -> bool {
    true
}

impl ChannelConfig {
    /// A channel with its own virtual device.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            enabled: true,
            device: None,
        }
    }
}

/// Settings section "routing": devices, rules and defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    /// Whether to create devices and apply rules at all.
    pub enabled: bool,
    /// What the names of the devices start with: "Rizzy Deck".
    pub device_prefix: String,
    /// The mixer channels.
    pub channels: Vec<ChannelConfig>,
    /// Create the "Rizzy Deck Stream" sink.
    pub stream_device: bool,
    /// Create the "Rizzy Deck Microphone" source.
    pub microphone_device: bool,
    /// An existing sink to use as the stream target instead. Without it, where devices need a
    /// driver, an installed virtual cable that the microphone does not use is detected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_endpoint: Option<String>,
    /// An existing sink that feeds the microphone, for systems that need a driver ("CABLE Input").
    /// Without it an installed virtual cable is detected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub microphone_sink: Option<String>,
    /// The source on the other side of it ("CABLE Output").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub microphone_source: Option<String>,
    /// Outputs and inputs that the user has marked as the ends of a cable. They are used like the
    /// cables of known products, which are found by themselves; see [`RoutingConfig::cables`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub marked_cables: Vec<CablePair>,
    /// Rules, in order of precedence.
    pub rules: Vec<RoutingRule>,
    /// What the user has decided about the [`default_rules`](crate::default_rules), which come after those.
    pub default_rules: DefaultRules,
    /// Send what every application plays to the microphone as well.
    pub auto_capture: bool,
    /// Give the deck's microphone to every application that records, besides its own source.
    pub auto_streaming: bool,
    /// Sounds that are sent from one place to another, next to the mixer.
    pub routes: Vec<AudioRoute>,
    /// The level of all routes together. Not a setting: whoever has the mixer says so, and changes it with
    /// [`Router::set_route_master`](crate::Router::set_route_master).
    #[serde(skip)]
    pub route_master: RouteMaster,
    /// Whether the sound of all routes passes effects. Not a setting: whoever has the effects says so, and
    /// changes it with [`Router::set_route_effects`](crate::Router::set_route_effects). Where the audio
    /// system carries the routes, each has a second output for that; see [`DeckDevice::RouteEffects`].
    #[serde(skip)]
    pub route_effects: bool,
    /// The ways of sound through the mixer, for telling which routes would feed back. Not a setting:
    /// whoever runs the mixer says so.
    #[serde(skip)]
    pub mixer_paths: Vec<MixerPath>,
    /// Create a sink with a copy of everything that plays outside the mixer channels, for whoever
    /// records the desktop. Not a setting: it exists while somebody records from it, and for a
    /// moment longer, with nothing in it.
    #[serde(skip)]
    pub desktop_device: bool,
    /// Applications whose sound is wanted apart, by name: each gets a sink with a copy of what it
    /// plays, wherever that goes. Not a setting: whoever records them asks for it.
    #[serde(skip)]
    pub app_devices: Vec<String>,
    /// The default output while Rizzy Deck runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_sink: Option<DeviceRef>,
    /// The default input while Rizzy Deck runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_source: Option<DeviceRef>,
    /// Put the previous defaults back on exit.
    pub restore_defaults: bool,
    /// Make the deck's microphone the default input of the system for as long as it exists. The
    /// microphone that was the default is the mixer's to use; see
    /// [`Router::system_microphone`](crate::Router::system_microphone).
    pub system_microphone: bool,
    /// When another microphone becomes the default of the system meanwhile, use that one from then
    /// on. Otherwise the first one stays in use.
    pub follow_system_microphone: bool,
    /// The one that stays in use, by [`Node::name`](crate::Node::name), also in the next run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_microphone: Option<String>,
    /// Move the applications that record from a real microphone by name to the deck's as well.
    pub move_direct_recorders: bool,
    /// Be the microphone of the system although no real microphone is heard in it. The router does
    /// not look at this: whoever has the mixer decides before.
    pub sounds_only: bool,
    /// Muting the microphone mutes the user, and what else goes into the deck's microphone is still
    /// heard: the soundboard and routes. Otherwise nothing is.
    pub sounds_while_muted: bool,
    /// What is recorded for the deck's microphone: names of inputs, and [`DeviceRef::Default`] for
    /// the inherited one. If the deck's microphone is heard in one of them, everybody would hear an
    /// echo, so it stays silent then and is not the default. Not a setting: the mixer says so.
    #[serde(skip)]
    pub recorded: Vec<DeviceRef>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        let channels = [
            ("game", "Game"),
            ("music", "Music"),
            ("browser", "Browser"),
            ("voice-chat", "Voice Chat"),
            ("system", "System"),
        ];
        Self {
            enabled: true,
            device_prefix: "Rizzy Deck".to_owned(),
            channels: channels.map(|(id, n)| ChannelConfig::new(id, n)).into(),
            stream_device: true,
            microphone_device: true,
            stream_endpoint: None,
            microphone_sink: None,
            microphone_source: None,
            marked_cables: Vec::new(),
            rules: Vec::new(),
            default_rules: DefaultRules::default(),
            auto_capture: false,
            auto_streaming: false,
            routes: Vec::new(),
            route_master: RouteMaster::default(),
            route_effects: false,
            mixer_paths: Vec::new(),
            desktop_device: false,
            app_devices: Vec::new(),
            default_sink: None,
            default_source: None,
            restore_defaults: true,
            system_microphone: true,
            follow_system_microphone: true,
            fixed_microphone: None,
            move_direct_recorders: false,
            sounds_only: false,
            sounds_while_muted: true,
            recorded: vec![DeviceRef::Default],
        }
    }
}

/// There are fewer virtual cables than are needed; see [`RoutingConfig::missing_cables`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingCables {
    /// How many can be used.
    pub installed: usize,
    /// What needs one each: "the virtual microphone", "the channel Game".
    pub users: Vec<String>,
}

impl MissingCables {
    /// Where to get more.
    pub const CHOICES: &'static str = "To get more: VB-CABLE is one cable, and its packs A+B and C+D add \
        two each (https://vb-audio.com/Cable/). Another product does as well. If it is not found by itself, \
        mark its output and its input as a cable under App Router, Apps. Or switch off there what you do \
        not need";
}

impl std::fmt::Display for MissingCables {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.installed {
            0 => f.write_str("No virtual cable is installed")?,
            1 => f.write_str("1 virtual cable is installed")?,
            count => write!(f, "{count} virtual cables are installed")?,
        }
        match self.users.len() {
            1 => f.write_str(", and 1 is needed: for ")?,
            count => write!(f, ", and {count} are needed: for ")?,
        }
        match &self.users[..] {
            [] => Ok(()),
            [one] => write!(f, "{one}."),
            [rest @ .., last] => write!(f, "{} and {last}.", rest.join(", ")),
        }
    }
}

/// A device of the deck.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckDevice {
    /// A sink that nobody hears, for as long as there are routes. When the last real output is
    /// unplugged, the system makes another sink the default by itself, and everything that plays goes
    /// there. That must not be a [`Self::Route`], or the people in a call would hear it. The first
    /// one, so that it is the last to be removed.
    Silence,
    /// The sink of a mixer channel, by its id. The mixer records its monitor.
    Channel(String),
    /// The sink with the stream mix, for streaming software to record.
    Stream,
    /// The sink the mixer plays the processed microphone into.
    MicrophoneFeed,
    /// The source other applications pick as their microphone.
    Microphone,
    /// The sink with what plays outside the channels; see [`RoutingConfig::desktop_device`].
    Desktop,
    /// The sink that an [`AudioRoute`] passes through, by its id.
    Route(String),
    /// The sink that the sound of an [`AudioRoute`] passes after its effects, by the id of the route. The
    /// application records the sink of the route and plays into this one. Only while there are effects.
    RouteEffects(String),
    /// The source that an [`AudioRoute`] is heard from, by the name or the application it is for.
    RouteMicrophone(String),
    /// The sink with what one application plays, by its name; see [`RoutingConfig::app_devices`].
    App(String),
}

impl DeckDevice {
    /// How rules and settings refer to it. Both sides of the microphone are
    /// [`DeviceRef::Microphone`]. Nothing refers to the devices of a route.
    pub fn reference(&self) -> Option<DeviceRef> {
        Some(match self {
            Self::Channel(id) => DeviceRef::Channel(id.clone()),
            Self::Stream => DeviceRef::Stream,
            Self::MicrophoneFeed | Self::Microphone => DeviceRef::Microphone,
            Self::Desktop => DeviceRef::Desktop,
            Self::App(name) => DeviceRef::App(name.clone()),
            Self::Silence | Self::Route(_) | Self::RouteEffects(_) | Self::RouteMicrophone(_) => {
                return None;
            }
        })
    }
}

impl RoutingConfig {
    /// The virtual devices this configuration asks for, in the order to create them. `namespace`
    /// starts their internal names.
    pub fn device_specs(&self, namespace: &str) -> Vec<(DeckDevice, DeviceSpec)> {
        if !self.enabled {
            return Vec::new();
        }
        let namespace = node_name_part(namespace);
        let prefix = self.device_prefix.trim();
        let mut specs = Vec::new();
        let mut seen = BTreeSet::new();
        for channel in &self.channels {
            let id = node_name_part(&channel.id);
            let wanted = channel.enabled && channel.device.is_none() && !id.is_empty();
            if !wanted || !seen.insert(id.clone()) {
                continue;
            }
            specs.push((
                DeckDevice::Channel(channel.id.clone()),
                DeviceSpec::stereo(
                    format!("{namespace}.channel.{id}"),
                    format!("{prefix}: {}", channel.name),
                    Direction::Playback,
                ),
            ));
        }
        if self.stream_device && self.stream_endpoint.is_none() {
            let name = format!("{namespace}.stream");
            let description = format!("{prefix} Stream");
            let spec = DeviceSpec::stereo(name, description, Direction::Playback);
            specs.push((DeckDevice::Stream, spec));
        }
        let own_microphone = self.microphone_sink.is_none() && self.microphone_source.is_none();
        if self.microphone_device && own_microphone {
            for (device, suffix, title, direction) in [
                (
                    DeckDevice::MicrophoneFeed,
                    "microphone_feed",
                    "Microphone Feed",
                    Direction::Playback,
                ),
                (
                    DeckDevice::Microphone,
                    "microphone",
                    "Microphone",
                    Direction::Recording,
                ),
            ] {
                let name = format!("{namespace}.{suffix}");
                let spec = DeviceSpec::stereo(name, format!("{prefix} {title}"), direction);
                specs.push((device, spec));
            }
        }
        if self.desktop_device {
            let name = format!("{namespace}.desktop");
            let description = format!("{prefix} Desktop Audio");
            let spec = DeviceSpec::stereo(name, description, Direction::Playback);
            specs.push((DeckDevice::Desktop, spec));
        }
        for app in &self.app_devices {
            // Two names may differ only in what a node cannot be called.
            let id = node_name_part(app);
            let name = (1..)
                .map(|n| match n {
                    1 => format!("{namespace}.app.{id}"),
                    n => format!("{namespace}.app.{id}.{n}"),
                })
                .find(|name| !specs.iter().any(|(_, spec)| spec.name == *name))
                .unwrap_or_default();
            let spec =
                DeviceSpec::stereo(name, format!("{prefix}: only {app}"), Direction::Playback);
            specs.push((DeckDevice::App(app.clone()), spec));
        }
        self.route_specs(&namespace, prefix, &mut specs);
        specs
    }

    /// The virtual cables that are installed, usable ones first: those of known products and those that
    /// the user has marked.
    pub fn cables(&self, graph: &Graph) -> Vec<VirtualCable> {
        find_cables(graph, &self.marked_cables)
    }

    /// How many cables this configuration needs, if that is more than there are. `None` where the system
    /// can create devices.
    pub fn missing_cables(
        &self,
        graph: &Graph,
        capabilities: &Capabilities,
    ) -> Option<MissingCables> {
        if !self.enabled || capabilities.virtual_sinks {
            return None;
        }
        let mut cables = self.cables(graph);
        cables.retain(VirtualCable::is_usable);
        // Something else that was chosen, such as a second sound card, needs no cable.
        let needs = |name: &Option<String>| {
            let node = (name.as_deref()).and_then(|name| graph.device(Direction::Playback, name));
            node.is_none_or(|node| cables.iter().any(|cable| cable.sink == Some(node.id)))
        };
        let mut users = Vec::new();
        if self.microphone_device && needs(&self.microphone_sink) {
            users.push("the virtual microphone".to_owned());
        }
        if self.stream_device && needs(&self.stream_endpoint) {
            users.push("the stream output".to_owned());
        }
        let rules = self.active_rules().into_iter().map(|active| active.rule);
        let rules = rules.filter(|rule| rule.enabled).map(|rule| rule.target);
        let defaults = self.active_defaults().into_iter().map(|rule| rule.target);
        let targets: HashSet<DeviceRef> = (rules.chain(defaults))
            .chain(self.default_sink.clone())
            .collect();
        for channel in self.channels.iter().filter(|channel| channel.enabled) {
            let is_target = targets.contains(&DeviceRef::Channel(channel.id.clone()));
            if (is_target || channel.device.is_some()) && needs(&channel.device) {
                users.push(format!("the channel {}", channel.name));
            }
        }
        let mut seen = BTreeSet::new();
        for route in self.routes.iter().filter(|route| route.enabled) {
            // Routes into the same microphone share its cable.
            if let Some(user) = route.cable_user()
                && seen.insert(user)
            {
                users.push(format!("the route into {}", route.destination_label()));
            }
            if matches!(route.source, RouteSource::App { .. }) && !route.keep_audible {
                users.push(format!(
                    "taking {} off its output",
                    route.source_label(self)
                ));
            }
        }
        (users.len() > cables.len()).then_some(MissingCables {
            installed: cables.len(),
            users,
        })
    }

    /// Whether the deck's microphone is to be the default input. Another device that was chosen as
    /// the default input comes first.
    pub fn takes_microphone(&self) -> bool {
        let is_free = matches!(
            self.default_source,
            None | Some(DeviceRef::Default | DeviceRef::Microphone)
        );
        self.enabled && self.system_microphone && is_free
    }

    /// The rules in effect: the list, then what the automatic modes stand for.
    pub fn effective_rules(&self) -> Vec<RoutingRule> {
        let mut rules = self.rules.clone();
        if self.auto_capture {
            rules.push(RoutingRule::playback("*", DeviceRef::Microphone).copying());
        }
        if self.auto_streaming {
            rules.push(RoutingRule::recording("*", DeviceRef::Microphone).copying());
        }
        if self.desktop_device {
            rules.push(RoutingRule::playback("*", DeviceRef::Desktop).copying());
        }
        let apps = self.app_devices.iter();
        rules.extend(
            apps.map(|app| {
                RoutingRule::playback(app.as_str(), DeviceRef::App(app.clone())).copying()
            }),
        );
        rules
    }

    /// The [`effective_rules`](Self::effective_rules), each with whose it is.
    pub(crate) fn active_rules(&self) -> Vec<ActiveRule> {
        let rules = self.effective_rules().into_iter().enumerate();
        rules
            .map(|(index, rule)| ActiveRule {
                owner: (index < self.rules.len()).then_some(RuleOwner::User(index)),
                rule,
            })
            .collect()
    }

    /// The rules that come with the program, as far as they are in effect.
    pub fn active_defaults(&self) -> Vec<ActiveDefault> {
        match self.enabled {
            true => self.default_rules.active(),
            false => Vec::new(),
        }
    }

    /// Adds the devices of the routes that are on.
    fn route_specs(
        &self,
        namespace: &str,
        prefix: &str,
        specs: &mut Vec<(DeckDevice, DeviceSpec)>,
    ) {
        // Different names may look the same as the name of a node. The routes that are off count as
        // well, so that no device gets another name when one is switched.
        let mut taken: BTreeSet<String> = BTreeSet::new();
        let mut free = |name: String| {
            let numbered = (2..).map(|n| format!("{name}_{n}"));
            let mut names = std::iter::once(name.clone()).chain(numbered);
            let name = names.find(|name| !taken.contains(name)).unwrap_or(name);
            taken.insert(name.clone());
            name
        };
        let mut microphones: BTreeMap<DeckDevice, String> = BTreeMap::new();
        if self.routes.iter().any(|route| route.enabled) {
            let name = format!("{namespace}.silence");
            let description = format!("{prefix} Silence");
            let mut spec = DeviceSpec::stereo(name, description, Direction::Playback);
            spec.priority = 2;
            specs.push((DeckDevice::Silence, spec));
        }
        for route in &self.routes {
            let (bus, microphone) = crate::route::devices(route);
            let name = free(format!(
                "{namespace}{ROUTE_PART}{}",
                node_name_part(&route.id)
            ));
            let mut add = |device: DeckDevice, spec: DeviceSpec| {
                if route.enabled && !specs.iter().any(|(known, _)| *known == device) {
                    specs.push((device, spec));
                }
            };
            let description = format!("{prefix} Route: {}", route.title(self));
            if self.route_effects {
                // No other name can be this one: that of a route has no dot in it.
                let name = format!("{name}{EFFECTS_PART}");
                let description = format!("{description}, with effects");
                let spec = DeviceSpec::stereo(name, description, Direction::Playback);
                add(DeckDevice::RouteEffects(route.id.clone()), spec);
            }
            add(
                bus,
                DeviceSpec::stereo(name, description, Direction::Playback),
            );
            let Some(microphone) = microphone else {
                continue;
            };
            let label = route.destination_label();
            let part = node_name_part(&label);
            let (name, description) = match &route.destination {
                RouteDestination::Microphone { .. } => (format!("{namespace}.input.{part}"), label),
                _ => (
                    format!("{namespace}.input.for_{part}"),
                    format!("{prefix} for {label}"),
                ),
            };
            let name = microphones
                .entry(microphone.clone())
                .or_insert_with(|| free(name));
            let spec = DeviceSpec::stereo(name.clone(), description, Direction::Recording);
            add(microphone, spec);
        }
    }
}

/// What follows the namespace in the name of a route's bus.
const ROUTE_PART: &str = ".route.";

/// Ends the name of the output that a route has behind its effects.
const EFFECTS_PART: &str = ".effects";

/// Whether a device with this internal name is the bus of a route, before its effects or behind them.
pub(crate) fn is_route_name(name: &str) -> bool {
    name.contains(ROUTE_PART)
}

/// Whether a device with this internal name is the sink of a mixer channel.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_channel_name(name: &str) -> bool {
    name.contains(".channel.")
}

/// Keeps what is safe in the name of a node: no spaces, colons (which separate ports) or quotes.
fn node_name_part(text: &str) -> String {
    let safe = |c: char| match c {
        'a'..='z' | '0'..='9' | '_' => c,
        'A'..='Z' => c.to_ascii_lowercase(),
        _ => '_',
    };
    text.trim().chars().map(safe).collect()
}

impl Section for RoutingConfig {
    const NAME: &'static str = "routing";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        let toggle = |key, title| new(key, title, SettingKind::Toggle);
        vec![
            toggle("enabled", "Virtual audio devices")
                .with_description("Create the audio devices of Rizzy Deck and apply routing rules.")
                .with_keywords(["sink", "wave link", "routing"]),
            new("device_prefix", "Device name", SettingKind::Text)
                .with_description("What the names of these devices start with."),
            new("channels", "Mixer channels", SettingKind::Entries)
                .with_description("Each channel is an output that applications can play into."),
            toggle("stream_device", "Stream output")
                .with_description("An output with the mix for streaming software.")
                .with_keywords(["obs", "broadcast"]),
            toggle("microphone_device", "Virtual microphone")
                .with_description("A microphone with effects that other applications can pick.")
                .with_keywords(["mic", "voicemod", "input"]),
            toggle(
                "system_microphone",
                "Use Rizzy Deck Microphone as the system microphone",
            )
            .with_description(
                "Calls and games hear your effects and the soundboard with nothing to set up.",
            )
            .with_keywords(["default", "input", "call", "voice chat", "soundboard"]),
            toggle(
                "follow_system_microphone",
                "Follow the microphone of the system",
            )
            .with_description(
                "When you pick another microphone in the sound settings of the system, the mixer \
                 records that one. Off keeps the one it has.",
            )
            .with_keywords(["default", "headset"]),
            toggle(
                "move_direct_recorders",
                "Also move applications that record from my real microphone",
            )
            .with_description(
                "Applications that were set to your own microphone hear Rizzy Deck instead, until \
                 it quits.",
            )
            .with_keywords(["pinned", "voice chat", "obs"]),
            toggle("sounds_only", "System microphone with sounds only")
                .with_description(
                    "Rizzy Deck Microphone is the system microphone also when the mixer sends no \
                     real one to it, so calls do not hear you.",
                )
                .with_keywords(["default", "soundboard"]),
            toggle(
                "sounds_while_muted",
                "Sounds and routes stay on when the microphone is muted",
            )
            .with_description(match cfg!(target_os = "linux") {
                true => {
                    "Muting your microphone in the system mutes only your voice. Off silences sounds \
                     and routes with it. The mute button of a call always silences everything."
                }
                // A driver's device is silent while it is muted.
                false => {
                    "The microphone mute of Rizzy Deck mutes only your voice. Off silences sounds and \
                     routes with it. Muting the virtual microphone in the system, or yourself in a \
                     call, always silences everything."
                }
            })
            .with_keywords(["mute", "soundboard", "pads", "call", "push to talk", "audio links"]),
            new("stream_endpoint", "Stream device", SettingKind::Text)
                .with_description("An existing output to use as the stream output."),
            new(
                "microphone_sink",
                "Microphone cable input",
                SettingKind::Text,
            )
            .with_description("Where to play the microphone, such as CABLE Input.")
            .with_keywords(["vb-cable", "blackhole"]),
            new(
                "microphone_source",
                "Microphone cable output",
                SettingKind::Text,
            )
            .with_description("What applications record from, such as CABLE Output.")
            .with_keywords(["vb-cable", "blackhole"]),
            new("marked_cables", "Virtual cables", SettingKind::Entries)
                .with_description(
                    "Outputs and inputs that you marked as two ends of one cable, for products that \
                     are not found by themselves.",
                )
                .with_keywords(["vb-cable", "voicemeeter", "blackhole", "loopback"]),
            new("rules", "Routing rules", SettingKind::Entries)
                .with_description("Which application plays into which channel.")
                .with_keywords(["application", "spotify", "move"]),
            new("default_rules", "Default rules", SettingKind::Entries)
                .with_description(
                    "Rules that come with Rizzy Deck, for games, browsers, music and calls.",
                )
                .with_keywords(["application", "steam", "launcher", "browser"]),
            toggle("auto_capture", "Share all applications")
                .with_description("Send the sound of every application to the virtual microphone.")
                .with_keywords(["auto capture"]),
            toggle("auto_streaming", "Microphone for everyone")
                .with_description("Give the virtual microphone to every application that records.")
                .with_keywords(["auto streaming"]),
            new("routes", "Audio routes", SettingKind::Entries)
                .with_description("Sounds that are sent from one application or device to another.")
                .with_keywords(["loopback", "send", "virtual microphone", "stream"]),
            new("default_sink", "Default output", SettingKind::Text)
                .with_description("What applications play into by default while Rizzy Deck runs."),
            new("default_source", "Default input", SettingKind::Text).with_description(
                "What applications record from by default while Rizzy Deck runs.",
            ),
            toggle("restore_defaults", "Restore defaults on exit")
                .with_description("Put the previous default devices back when Rizzy Deck quits."),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::MatchField;
    use deck_core::settings::SettingsStore;

    #[test]
    fn default_devices() {
        let specs = RoutingConfig::default().device_specs("rizzy-deck");
        let names: Vec<_> = specs.iter().map(|(_, s)| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "rizzy_deck.channel.game",
                "rizzy_deck.channel.music",
                "rizzy_deck.channel.browser",
                "rizzy_deck.channel.voice_chat",
                "rizzy_deck.channel.system",
                "rizzy_deck.stream",
                "rizzy_deck.microphone_feed",
                "rizzy_deck.microphone",
            ]
        );
        let channels = names.iter().filter(|name| is_channel_name(name));
        assert_eq!(channels.count(), 5);
        assert_eq!(specs[3].1.description, "Rizzy Deck: Voice Chat");
        assert_eq!(specs[7].1.description, "Rizzy Deck Microphone");
        assert_eq!(specs[7].1.direction, Direction::Recording);
    }

    #[test]
    fn existing_devices_replace_virtual_ones() {
        let mut config = RoutingConfig {
            stream_endpoint: Some("x".into()),
            microphone_sink: Some("CABLE Input".into()),
            ..Default::default()
        };
        config.channels.truncate(3);
        config.channels[0].device = Some("speakers".into());
        config.channels[1].enabled = false;
        config
            .channels
            .push(ChannelConfig::new("BROWSER", "Same id"));
        let specs = config.device_specs("t");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].0, DeckDevice::Channel("browser".into()));
        config.enabled = false;
        assert!(config.device_specs("t").is_empty());
    }

    /// Settings from before cables could be marked have none, and are saved without them.
    #[test]
    fn old_settings_have_no_marked_cables() {
        let old: RoutingConfig = deck_core::toml::from_str("stream_device = false").unwrap();
        assert!(old.marked_cables.is_empty() && !old.stream_device);
        let text = deck_core::toml::to_string(&old).unwrap();
        assert!(!text.contains("marked_cables"), "{text}");
        let new = RoutingConfig {
            marked_cables: vec![CablePair {
                output: "Play".into(),
                input: "Record".into(),
            }],
            ..old
        };
        let text = deck_core::toml::to_string(&new).unwrap();
        let read: RoutingConfig = deck_core::toml::from_str(&text).unwrap();
        assert_eq!(read, new);
    }

    #[test]
    fn it_is_a_settings_section() {
        let store = SettingsStore::in_memory();
        store.register::<RoutingConfig>();
        assert_eq!(store.get::<RoutingConfig>(), RoutingConfig::default());
        let mut config = RoutingConfig {
            auto_capture: true,
            default_sink: Some(DeviceRef::Channel("system".into())),
            ..Default::default()
        };
        config.rules = vec![
            RoutingRule::playback("Spotify", DeviceRef::Channel("music".into())),
            RoutingRule::playback("Game", DeviceRef::Stream)
                .with_field(MatchField::Role)
                .copying(),
        ];
        store.set(&config).unwrap();
        assert_eq!(store.get::<RoutingConfig>(), config);
        assert_eq!(config.effective_rules().len(), 3);
        store
            .set_value("routing.default_sink", "device:speakers")
            .unwrap();
        assert!(store.set_value("routing.default_sink", "nonsense").is_err());
        for descriptor in RoutingConfig::descriptors() {
            let id = &descriptor.id;
            assert!(store.reset_value(id).is_ok(), "{id}");
        }
    }

    /// Rules that were saved before they had kinds do what they did, in the order of the list, and are
    /// saved as they were.
    #[test]
    fn saved_rules_keep_their_meaning() {
        use crate::graph::tests::add_node;
        use crate::graph::{Graph, NodeClass, NodeId};
        use crate::rules::{RouteMode, decide};
        let text = include_str!("../tests/fixtures/old-routing.toml");
        let config: RoutingConfig = deck_core::toml::from_str(text).unwrap();
        let old: deck_core::toml::Value = deck_core::toml::from_str(text).unwrap();
        let new = deck_core::toml::Value::try_from(&config).unwrap();
        assert_eq!(new["rules"], old["rules"]);

        // The place of each target in this list is the id of its device.
        let devices = ["game", "music", "browser", "voice_chat"];
        let resolve = |device: &DeviceRef, _| match device {
            DeviceRef::Channel(id) => {
                let place = devices.iter().position(|channel| channel == id)?;
                Some(NodeId(100 + place as u64))
            }
            DeviceRef::Stream => Some(NodeId(110)),
            DeviceRef::Microphone => Some(NodeId(120)),
            _ => None,
        };
        let plan = |app: &str, title: &str, role: &str, class: NodeClass| {
            let mut graph = Graph::default();
            let id = add_node(&mut graph, 1, app, class, &[]);
            let node = graph.nodes.get_mut(&id).unwrap();
            node.media_name = title.into();
            node.media_role = role.into();
            let families = Default::default();
            let decision = decide(&graph, &families, &config.active_rules(), &[], 0, resolve);
            let planned = decision.planned.iter();
            let steps: Vec<_> = planned.map(|r| (r.device.0, r.mode)).collect();
            (steps, decision.why.get(&id).copied())
        };
        let (moves, copies) = (RouteMode::Move, RouteMode::Copy);
        let user = |index| Some(RuleOwner::User(index));
        for (app, title, role, steps, why) in [
            ("Spotify", "", "Music", vec![(101, moves)], user(6)),
            ("Chromium", "SoundCloud", "", vec![(102, moves)], user(1)),
            ("Firefox", "A | SoundCloud", "", vec![(101, moves)], user(2)),
            // Behind the rule for everything, so it never decides.
            ("Firefox", "News", "", vec![(101, moves)], user(6)),
            ("PEAK", "", "Game", vec![(100, moves)], user(3)),
            (
                "Discord",
                "",
                "",
                vec![(110, copies), (101, moves)],
                user(6),
            ),
            ("Alarm", "", "", vec![], user(5)),
        ] {
            let found = plan(app, title, role, NodeClass::PlaybackStream);
            assert_eq!(found, (steps, why), "{app} {title}");
        }
        let recorder = |app| plan(app, "", "", NodeClass::RecordingStream);
        assert_eq!(recorder("obs"), (vec![(120, moves)], user(8)));
        assert_eq!(recorder("Discord"), (vec![], None));
    }

    /// A rule for a launcher is one more line in the file, and only there.
    #[test]
    fn a_rule_for_a_launcher_is_saved() {
        let rule = RoutingRule::playback("Steam", DeviceRef::Channel("game".into()));
        let config = RoutingConfig {
            rules: vec![rule.clone(), rule.with_children()],
            ..RoutingConfig::default()
        };
        let saved = deck_core::toml::Value::try_from(&config).unwrap();
        let rules = saved["rules"].as_array().unwrap();
        assert!(rules[0].get("with_children").is_none());
        assert_eq!(rules[1]["with_children"].as_bool(), Some(true));
        assert_eq!(saved.try_into::<RoutingConfig>().unwrap(), config);
    }

    #[test]
    fn a_short_rule_in_a_file_is_enough() {
        let text = r#"
            [[rules]]
            pattern = "spotify"
            target = "channel:music"
        "#;
        let config: RoutingConfig = deck_core::toml::from_str(text).unwrap();
        let expected = RoutingRule::playback("spotify", DeviceRef::Channel("music".into()));
        assert_eq!(config.rules, [expected]);
    }
}
