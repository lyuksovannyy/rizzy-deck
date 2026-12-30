//! Routes: the sound of one thing, sent to another, next to the mixer.
//!
//! A [`RoutingRule`](crate::RoutingRule) says into which device an application plays. An
//! [`AudioRoute`] says who else hears a sound: a game in a voice call as its microphone, a browser
//! tab on a second output. It has a source, a destination, a volume and a mute of its own.
//!
//! # How it is done with PipeWire
//!
//! Every route has a small virtual output of its own, its *bus*. The source is linked to the bus, and
//! the monitor of the bus to the destination. All of it are native links between ports:
//!
//! ```text
//! Firefox (each stream) -> bus of the route (volume, mute) -> Discord's input
//! ```
//!
//! - **No delay.** Links are followed within one cycle of the audio server. A `module-loopback` or
//!   `pw-loopback` would be a pair of streams with a buffer between them, some 20 ms or more.
//! - **No dependence on this program's threads.** The server does the mixing, so a route goes on
//!   while the mixer of the deck is busy. Only the deck's own sounds that no device carries (the
//!   monitor mix and the soundboard) are played into the bus by the application.
//! - **A place for the volume.** A link has none. The volume of the bus is that of the route, and the
//!   volume of the application at its usual output is not touched. The bus also is what the meter
//!   records.
//! - **An owner.** Both ends of a bare link belong to others, so nothing would tell after a crash
//!   which links to remove. A bus carries the [`OwnerTag`](crate::OwnerTag) of the deck, like its
//!   other devices, and its links end with it.
//!
//! A bus is an output like any other, so the session manager might make it the default when the last
//! real one is unplugged, and a call would hear everything that plays. While there are routes there
//! is a silent output as well, which it prefers ([`DeckDevice::Silence`](crate::DeckDevice)).
//!
//! An application that is to hear the source *instead of* its microphone is moved to a virtual
//! microphone that hears the bus, because the session manager would restore links that are cut by
//! hand. One that is to hear it *besides* its microphone is linked to the bus as well.
//!
//! The effects of all routes are the one thing that the server cannot do. While there are any, the
//! application records the bus and plays it, with the effects, into a second one that takes the place of
//! the first towards the destination:
//!
//! ```text
//! Firefox -> bus (volume) -> effects in this program -> second bus (level of all, mute) -> Discord's input
//! ```
//!
//! That has a delay, and needs this program. So the first bus is linked to the destination until the way
//! through the effects works, and again when it does not any more.
//!
//! # Elsewhere
//!
//! Windows and macOS have no links. There a route is a [`CarryJob`]: the application records the
//! source and plays it to the destination. See the modules of their backends for what is possible.

mod plan;

use crate::config::{DeckDevice, RoutingConfig};
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Node, NodeId, level_to_linear};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

pub(crate) use plan::{Need, Planned, Stop, World, plan};

/// The loudest a route can be, in percent.
pub const MAX_ROUTE_VOLUME: u16 = 200;

/// Programs that run others, or that anybody uses to play something: many applications have the
/// executable of one of these, so it does not tell which one it is. Without the digits of a version
/// at the end, and written like [`plain`] does.
const HOSTS: [&str; 33] = [
    "wine",
    "winepreloader",
    "wine64preloader",
    "proton",
    "electron",
    "java",
    "javaw",
    "python",
    "pythonw",
    "node",
    "nodejs",
    "bun",
    "deno",
    "mono",
    "dotnet",
    "ruby",
    "perl",
    "lua",
    "luajit",
    "gjs",
    "webkitwebprocess",
    "qtwebengineprocess",
    "msedgewebview",
    "gstlaunch",
    "pwcat",
    "pwplay",
    "pwrecord",
    "pacat",
    "paplay",
    "parec",
    "parecord",
    "aplay",
    "arecord",
];

/// Programs that start others, as [`plain`] writes them.
const STARTERS: [&str; 10] = [
    "flatpak",
    "snap",
    "steam",
    "sh",
    "bash",
    "env",
    "gtklaunch",
    "xdgopen",
    "lutris",
    "explorer",
];

/// The letters and digits of a name: "Signal Desktop" and "signal-desktop.exe" are the same.
fn plain(name: &str) -> String {
    let name = name.trim().to_lowercase();
    let short = name.strip_suffix(".exe").unwrap_or(&name);
    let letters: String = short.chars().filter(|c| c.is_alphanumeric()).collect();
    if letters.is_empty() { name } else { letters }
}

/// Whether the name of an executable, as [`plain`] writes it, says nothing about the application.
fn is_host(binary: &str) -> bool {
    let program = binary.trim_end_matches(|c: char| c.is_ascii_digit());
    HOSTS.contains(&binary) || HOSTS.contains(&program)
}

/// Names an application by what its streams say about it, so that it is found again after a restart.
///
/// Its executable is what counts. The names of its streams do not: Discord plays as "Chromium" and
/// records as "WEBRTC VoiceEngine". Only where the executable is one that runs many applications,
/// such as that of Wine, and where it is not known, the name decides.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppRef {
    /// What to call it: "Spotify".
    pub name: String,
    /// The name of its executable: "spotify". May be empty, such as for a name that was typed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub binary: String,
    /// The program that the menu of the system starts it with, for an application that has not been
    /// heard yet. That may be a script, so a stream that has another executable can belong to it, too.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub starter: String,
}

impl AppRef {
    /// The application of a stream.
    pub fn of(stream: &Node) -> Self {
        let name = match stream.app.name.is_empty() {
            true => stream.label(),
            false => &stream.app.name,
        };
        Self {
            name: name.to_owned(),
            binary: stream.app.binary.clone(),
            starter: String::new(),
        }
    }

    /// Whether a stream belongs to it.
    pub fn matches(&self, stream: &Node) -> bool {
        self.is_same(&Self::of(stream))
    }

    /// Whether both are the same application.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self.program(), other.program()) {
            (Some(a), Some(b)) => a == b,
            // Two that the same host runs, or one that says nothing but its name.
            _ => {
                let (a, b) = (plain(&self.binary), plain(&other.binary));
                let other_host = !a.is_empty() && !b.is_empty() && a != b;
                !other_host && {
                    let others = other.names();
                    self.names().iter().any(|name| others.contains(name))
                }
            }
        }
    }

    /// The executable, if that tells which application it is.
    fn program(&self) -> Option<String> {
        let binary = plain(&self.binary);
        (!binary.is_empty() && !is_host(&binary)).then_some(binary)
    }

    /// Everything that it may be called.
    fn names(&self) -> Vec<String> {
        let starter = plain(&self.starter);
        let is_other = is_host(&starter) || STARTERS.contains(&starter.as_str());
        let starter = (!is_other).then_some(starter);
        let names = [Some(plain(&self.name)), self.program(), starter];
        let names = names.into_iter().flatten();
        names.filter(|name| !name.is_empty()).collect()
    }

    /// Whether its executable tells which application it is, whatever its streams are called.
    pub fn has_own_program(&self) -> bool {
        self.program().is_some()
    }

    /// The same text for everything that [is the same](Self::is_same), as far as one can tell.
    pub(crate) fn key(&self) -> String {
        self.program().unwrap_or_else(|| plain(&self.name))
    }

    /// The name to show.
    pub fn label(&self) -> &str {
        match self.name.trim().is_empty() {
            true => &self.binary,
            false => self.name.trim(),
        }
    }
}

/// A device at one end of a route.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RouteDevice {
    /// Its [`Node::name`]. `None` is the default device of the system, whichever that is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What to call it while it is not there.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
}

impl RouteDevice {
    /// A device of the graph.
    pub fn of(device: &Node) -> Self {
        Self {
            name: Some(device.name.clone()),
            label: device.label().to_owned(),
        }
    }
}

/// A sound that Rizzy Deck makes itself.
///
/// In settings it is a string: "stream", "monitor", "microphone", "soundboard", "channel:music".
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeckSound {
    /// The stream mix.
    Stream,
    /// The monitor mix: what the user hears.
    Monitor,
    /// The microphone with its effects.
    Microphone,
    /// The sounds of the soundboard.
    Soundboard,
    /// What applications play into a mixer channel, by the id of the channel.
    Channel(String),
}

impl DeckSound {
    /// What people call it.
    pub fn label(&self, config: &RoutingConfig) -> String {
        match self {
            Self::Stream => "Stream mix".to_owned(),
            Self::Monitor => "Monitor mix".to_owned(),
            Self::Microphone => "Microphone with effects".to_owned(),
            Self::Soundboard => "Soundboard".to_owned(),
            Self::Channel(id) => {
                let channel = config.channels.iter().find(|channel| channel.id == *id);
                let name = channel.map_or(id, |channel| &channel.name);
                format!("{name} channel")
            }
        }
    }
}

impl fmt::Display for DeckSound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stream => f.write_str("stream"),
            Self::Monitor => f.write_str("monitor"),
            Self::Microphone => f.write_str("microphone"),
            Self::Soundboard => f.write_str("soundboard"),
            Self::Channel(id) => write!(f, "channel:{id}"),
        }
    }
}

/// A text that names no sound of the deck.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a sound: use stream, monitor, microphone, soundboard or channel:<id>")]
pub struct ParseSoundError(pub String);

impl FromStr for DeckSound {
    type Err = ParseSoundError;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        Ok(match text {
            "stream" => Self::Stream,
            "monitor" => Self::Monitor,
            "microphone" => Self::Microphone,
            "soundboard" => Self::Soundboard,
            _ => match text.strip_prefix("channel:") {
                Some(id) if !id.is_empty() => Self::Channel(id.to_owned()),
                _ => return Err(ParseSoundError(text.to_owned())),
            },
        })
    }
}

impl Serialize for DeckSound {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DeckSound {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// Where the sound of a route comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RouteSource {
    /// What an application plays.
    App {
        /// Which one.
        app: AppRef,
        /// Only the stream with this title, such as one tab of a browser. It is followed for as
        /// long as it exists, also when its title changes, and found by the title again after that.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// What a microphone or another input records.
    Input {
        /// Which one.
        #[serde(default)]
        device: RouteDevice,
    },
    /// Everything that plays on an output.
    Output {
        /// Which one.
        #[serde(default)]
        device: RouteDevice,
    },
    /// A sound of Rizzy Deck.
    Deck {
        /// Which one.
        sound: DeckSound,
    },
}

/// Who hears the sound of a route.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RouteDestination {
    /// An application that records, as if the sound came from its microphone.
    App {
        /// Which one.
        app: AppRef,
        /// Whether it goes on hearing its own microphone, too.
        #[serde(default)]
        keep_microphone: bool,
    },
    /// A virtual microphone with this name, which any application can choose. Routes with the same
    /// name share it.
    Microphone {
        /// What applications call it.
        name: String,
    },
    /// Speakers, headphones or any other output.
    Output {
        /// Which one.
        #[serde(default)]
        device: RouteDevice,
    },
}

/// Starts the names of the virtual microphones that are for one application alone.
pub(crate) const APP_MICROPHONE: &str = "app:";

impl RouteDestination {
    /// Names the virtual microphone it needs, if it needs one.
    pub(crate) fn microphone(&self) -> Option<String> {
        match self {
            Self::App {
                app,
                keep_microphone: false,
            } => Some(format!("{APP_MICROPHONE}{}", app.key())),
            Self::Microphone { name } => Some(format!("name:{}", name.trim())),
            _ => None,
        }
    }
}

fn yes() -> bool {
    true
}

fn full() -> u16 {
    100
}

/// The sound of a source, sent to a destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioRoute {
    /// Tells it from the others; stays the same.
    pub id: String,
    /// What the user calls it. Empty for "source to destination".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Whether it is on.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Its volume in percent of a volume slider, up to [`MAX_ROUTE_VOLUME`].
    #[serde(default = "full")]
    pub volume: u16,
    /// Sends silence.
    #[serde(default)]
    pub muted: bool,
    /// Sends the same to the left and the right.
    #[serde(default)]
    pub mono: bool,
    /// Whether an application is still heard where it usually plays. Only for a source that is an
    /// application; anything else is always heard as before.
    #[serde(default = "yes")]
    pub keep_audible: bool,
    /// Where the sound comes from.
    pub source: RouteSource,
    /// Who hears it.
    pub destination: RouteDestination,
}

impl AudioRoute {
    /// A route that is on, at full volume, and leaves the source as it is.
    pub fn new(id: impl Into<String>, source: RouteSource, destination: RouteDestination) -> Self {
        Self {
            id: id.into(),
            name: String::new(),
            enabled: true,
            volume: full(),
            muted: false,
            mono: false,
            keep_audible: true,
            source,
            destination,
        }
    }

    /// The name of its source. `channels` names mixer channels by their ids.
    pub fn source_label(&self, config: &RoutingConfig) -> String {
        match &self.source {
            RouteSource::App { app, title: None } => app.label().to_owned(),
            RouteSource::App {
                app,
                title: Some(title),
            } => format!("{title} ({})", app.label()),
            RouteSource::Input { device } => device_label(device, "Default input"),
            RouteSource::Output { device } => {
                format!("Sound of {}", device_label(device, "the default output"))
            }
            RouteSource::Deck { sound } => sound.label(config),
        }
    }

    /// The name of its destination.
    pub fn destination_label(&self) -> String {
        match &self.destination {
            RouteDestination::App { app, .. } => app.label().to_owned(),
            RouteDestination::Microphone { name } => name.trim().to_owned(),
            RouteDestination::Output { device } => device_label(device, "Default output"),
        }
    }

    /// Names who needs a cable for its destination, where devices cannot be created.
    pub(crate) fn cable_user(&self) -> Option<String> {
        match &self.destination {
            RouteDestination::App { app, .. } => Some(format!("{APP_MICROPHONE}{}", app.key())),
            destination => destination.microphone(),
        }
    }

    /// What to call it: its name, or what it connects.
    pub fn title(&self, config: &RoutingConfig) -> String {
        match self.name.trim() {
            "" => format!(
                "{} to {}",
                self.source_label(config),
                self.destination_label()
            ),
            name => name.to_owned(),
        }
    }

    /// What is wrong with it, whatever devices and applications there are. `others` are the routes
    /// it is added to; the one with its own id does not count.
    pub fn check(&self, others: &[Self]) -> Result<()> {
        let invalid = |text: &str| Err(RoutingError::Invalid(text.to_owned()));
        if let RouteDestination::Microphone { name } = &self.destination
            && name.trim().is_empty()
        {
            return invalid("the virtual microphone needs a name");
        }
        let is_nobody = |app: &AppRef| app.label().trim().is_empty();
        let nobody = match (&self.source, &self.destination) {
            (RouteSource::App { app, .. }, _) if is_nobody(app) => true,
            (_, RouteDestination::App { app, .. }) => is_nobody(app),
            _ => false,
        };
        if nobody {
            return invalid("the route does not say which application");
        }
        if self.volume > MAX_ROUTE_VOLUME {
            return invalid("the volume of a route is at most 200 percent");
        }
        if let (
            RouteSource::App { app, title: None },
            RouteDestination::App {
                app: destination, ..
            },
        ) = (&self.source, &self.destination)
            && app.is_same(destination)
        {
            return Err(own_sound(app.label()));
        }
        let is_same = |other: &&Self| {
            other.id != self.id
                && other.source == self.source
                && same_place(&other.destination, &self.destination)
        };
        if others.iter().any(|other| is_same(&other)) {
            return invalid("there is a route from here to there already");
        }
        Ok(())
    }
}

/// Whether two routes end at the same place, in whatever way.
fn same_place(a: &RouteDestination, b: &RouteDestination) -> bool {
    match (a, b) {
        (RouteDestination::App { app: a, .. }, RouteDestination::App { app: b, .. }) => {
            a.is_same(b)
        }
        (RouteDestination::Microphone { name: a }, RouteDestination::Microphone { name: b }) => {
            a.trim() == b.trim()
        }
        (a, b) => a == b,
    }
}

fn device_label(device: &RouteDevice, default: &str) -> String {
    match &device.name {
        None => default.to_owned(),
        Some(name) if device.label.is_empty() => name.clone(),
        Some(_) => device.label.clone(),
    }
}

/// The error for an application that would record itself.
pub(crate) fn own_sound(app: &str) -> RoutingError {
    RoutingError::Feedback(format!(
        "{app} would hear itself: in a call, the others would hear their own voices. Choose a \
         single stream of {app} as the source instead"
    ))
}

/// How a route is doing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RouteState {
    /// It is switched off, or all routes are.
    #[default]
    Off,
    /// The source is heard at the destination.
    Active,
    /// Something is not there yet, and the route starts when it is: "Discord to record".
    Waiting(String),
    /// It does not work.
    Failed(RoutingError),
}

/// A route as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RouteStatus {
    /// How it is doing.
    pub state: RouteState,
    /// Something the user may not want, although it works.
    pub warning: Option<String>,
    /// The [`Node::name`] of the output that has the sound of the route, for its meter. `None` where
    /// a [`CarryJob`] measures it.
    pub bus: Option<String>,
    /// What applications call the virtual microphone, if that is the destination.
    pub microphone: Option<String>,
    /// The outputs of the installed virtual cables that it takes, where devices cannot be created.
    pub cables: Vec<NodeId>,
}

/// Something that a [`CarryJob`] records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CarryInput {
    /// A sound the application makes.
    Deck(DeckSound),
    /// What a program plays, by the name of its executable (Windows).
    Program(String),
    /// What a device records, or with [`Direction::Playback`] what is played into it.
    Device {
        /// Its [`Node::name`].
        name: String,
        /// Its side.
        side: Direction,
    },
}

/// One level and mute for every [`AudioRoute`], on top of the volume that each has of its own.
///
/// In whole numbers, because the [`RoutingConfig`](crate::RoutingConfig) that it is in can be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RouteMaster {
    /// The gain in tenths of a decibel. [`i32::MIN`] is silence.
    pub centibels: i32,
    /// No route is heard.
    pub muted: bool,
}

impl RouteMaster {
    /// This gain, in decibels. [`f32::NEG_INFINITY`] is silence.
    pub fn new(gain_db: f32, muted: bool) -> Self {
        Self {
            // The conversion ends at the smallest number.
            centibels: (gain_db * 10.0).round() as i32,
            muted,
        }
    }

    /// The level and mute of a route that has these itself. The level is that of a volume slider (see
    /// [`level_to_linear`](crate::level_to_linear)), and no more than [`MAX_ROUTE_VOLUME`], which is what
    /// PipeWire does, so that every system sounds the same.
    pub fn apply(self, level: f32, muted: bool) -> (f32, bool) {
        // A volume slider is cubic: a third of the decibels.
        let factor = 10.0_f32.powf(self.centibels as f32 / 600.0);
        let highest = f32::from(MAX_ROUTE_VOLUME) / 100.0;
        ((level * factor).min(highest), muted || self.muted)
    }

    /// What is left to do for `level` behind something that has the volume `volume` already. Both are those
    /// of volume sliders.
    pub(crate) fn rest(volume: f32, level: f32) -> f32 {
        // An effect may have a noise of its own, which is not to be heard at a volume of 0.
        if volume > 0.0 { level / volume } else { 0.0 }
    }
}

/// The part of a route that the audio system cannot do: somebody has to record the inputs and play
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryJob {
    /// The id of the route.
    pub route: String,
    /// What to record, at the level of the route.
    pub inputs: Vec<CarryInput>,
    /// What to record besides, as it is: the volume, the mute and the mono switch of the route are
    /// not for it. The microphone of an application that goes on hearing it.
    pub besides: Vec<CarryInput>,
    /// The [`Node::name`] of the output to play into.
    pub output: String,
    /// The volume of the route, in percent of a volume slider. [`Self::level`] is what to play it at.
    pub volume: u16,
    /// Whether the route is muted.
    pub muted: bool,
    /// Play the same on both sides.
    pub mono: bool,
    /// The level of all routes. Where the audio system applies that, this one changes nothing.
    pub master: RouteMaster,
    /// Whether the effects of all routes are for these inputs.
    pub effects: CarryEffects,
}

/// What a [`CarryJob`] has to do with the effects of all routes. They come behind the volume of the route and
/// before the level of all routes, and are not for what is heard [besides](CarryJob::besides).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CarryEffects {
    /// Nothing.
    #[default]
    None,
    /// The sound passes them on its way.
    Inside,
    /// The job is there for nothing else: it takes the sound from one output of the route to the other.
    /// The router uses that way once [`Router::set_effects_ready`](crate::Router::set_effects_ready) has
    /// the route.
    Detour,
}

impl CarryJob {
    /// The volume to play the inputs at before the effects, and the level behind those, both as linear
    /// factors. A mute is in the second, so that nothing is left of an echo either.
    pub fn factors(&self) -> (f32, f32) {
        let volume = f32::from(self.volume) / 100.0;
        let behind = match self.master.apply(volume, self.muted) {
            (_, true) => 0.0,
            (level, false) => RouteMaster::rest(volume, level),
        };
        (level_to_linear(volume), level_to_linear(behind))
    }

    /// The level of a volume slider to play the inputs at; 0 if they are not to be heard.
    pub fn level(&self) -> f32 {
        let level = f32::from(self.volume) / 100.0;
        match self.master.apply(level, self.muted) {
            (_, true) => 0.0,
            (level, false) => level,
        }
    }
}

/// One end of a [`MixerPath`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MixerEnd {
    /// A sound that the mixer makes.
    Sound(DeckSound),
    /// A device by its [`Node::name`]: what it records, or with [`Direction::Playback`] an output,
    /// which can be recorded, too.
    Device(String, Direction),
    /// What every other application plays, on whatever output. Nothing goes there.
    Programs,
}

/// A way that sound takes through the mixer, which the audio system does not see. Without them,
/// routes that feed back through the mixer would not be noticed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MixerPath {
    /// Where it comes from.
    pub from: MixerEnd,
    /// Where it goes.
    pub to: MixerEnd,
}

/// The devices of a route: its bus, and the virtual microphone it needs. Behind effects it has another
/// bus, [`DeckDevice::RouteEffects`].
pub(crate) fn devices(route: &AudioRoute) -> (DeckDevice, Option<DeckDevice>) {
    let microphone = route.destination.microphone();
    (
        DeckDevice::Route(route.id.clone()),
        microphone.map(DeckDevice::RouteMicrophone),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, binary: &str) -> AppRef {
        AppRef {
            name: name.into(),
            binary: binary.into(),
            starter: String::new(),
        }
    }

    fn from_app(app: AppRef) -> RouteSource {
        RouteSource::App { app, title: None }
    }

    fn to_app(app: AppRef) -> RouteDestination {
        RouteDestination::App {
            app,
            keep_microphone: false,
        }
    }

    #[test]
    fn the_level_of_all_routes_comes_on_top_of_each() {
        let apply = |db, level| RouteMaster::new(db, false).apply(level, false).0;
        let is_near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        for level in [0.0, 0.5, 1.0, 2.0] {
            assert_eq!(RouteMaster::default().apply(level, false), (level, false));
            assert_eq!(apply(f32::NEG_INFINITY, level), 0.0);
        }
        // Decibels add up, whatever the volume is: half the sound, twice.
        let gain = |level: f32| 20.0 * crate::level_to_linear(level).log10();
        for (db, level) in [(-6.0, 1.0), (-0.1, 0.5), (3.5, 0.8), (-40.0, 1.6)] {
            assert!(is_near(gain(apply(db, level)), gain(level) + db), "{db}");
        }
        // A route at 126 % can become 12 dB louder, and none more than one at 200 %.
        assert!(is_near(apply(12.0, 1.26), 1.997));
        assert_eq!(apply(12.0, 1.3), 2.0);
        assert_eq!(apply(12.0, 2.0), 2.0);

        let muted = RouteMaster::new(-6.0, true);
        assert!(muted.apply(1.0, false).1);
        assert!(RouteMaster::default().apply(1.0, true).1);
    }

    #[test]
    fn the_effects_are_between_the_volume_and_the_level_of_all() {
        let mut job = CarryJob {
            route: "1".into(),
            inputs: Vec::new(),
            besides: Vec::new(),
            output: String::new(),
            volume: 50,
            muted: false,
            mono: false,
            master: RouteMaster::new(-6.0, false),
            effects: CarryEffects::Inside,
        };
        let is_near = |job: &CarryJob, before: f32, behind: f32| {
            let is = job.factors();
            let whole = level_to_linear(job.level());
            assert!((is.0 * is.1 - whole).abs() < 1e-4, "{is:?}");
            assert!((is.0 - before).abs() < 1e-3, "{is:?}");
            assert!((is.1 - behind).abs() < 1e-3, "{is:?}");
        };
        is_near(&job, 0.125, 0.501);
        job.muted = true;
        is_near(&job, 0.125, 0.0);
        job.muted = false;
        (job.volume, job.master) = (200, RouteMaster::new(12.0, false));
        is_near(&job, 8.0, 1.0);
        job.volume = 0;
        is_near(&job, 0.0, 0.0);
    }

    #[test]
    fn applications_are_told_apart_by_their_programs() {
        // What Discord calls its streams.
        let discord = app("Discord", "Discord");
        for name in ["WEBRTC VoiceEngine", "Chromium", "discord"] {
            assert!(discord.is_same(&app(name, "Discord")), "{name}");
            assert!(app(name, "discord.exe").is_same(&app("Chromium", "Discord")));
        }
        assert!(!discord.is_same(&app("Chromium", "signal-desktop")));
        assert!(!app("Chromium", "vesktop").is_same(&app("Chromium", "chromium")));
        // A name that was typed, and a stream that does not tell its program.
        assert!(app("discord", "").is_same(&app("WEBRTC VoiceEngine", "Discord")));
        assert!(app("Signal Desktop", "").is_same(&app("Chromium", "signal-desktop")));
        assert!(app("Chromium", "vesktop").is_same(&app("Chromium", "")));
        assert!(!app("Celeste", "").is_same(&discord));
        // From the menu of the system: by its name, or by the program that starts it.
        let from_menu = |name: &str, starter: &str| AppRef {
            starter: starter.into(),
            ..app(name, "")
        };
        let signal = app("Chromium", "signal-desktop");
        assert!(from_menu("Signal", "signal-desktop").is_same(&signal));
        let chrome = app("Google Chrome", "chrome");
        assert!(from_menu("Google Chrome", "google-chrome-stable").is_same(&chrome));
        assert!(!from_menu("Signal", "flatpak").is_same(&from_menu("Slack", "flatpak")));
        assert!(!from_menu("Celeste", "steam").is_same(&app("Steam", "steam")));
        assert!(!app("", "").is_same(&app("", "")));
        assert_eq!(app("", "mpv").label(), "mpv");
    }

    #[test]
    fn a_program_that_runs_others_does_not_say_which() {
        for host in [
            "wine64-preloader",
            "electron",
            "electron37",
            "python3.12",
            "java",
        ] {
            let one = app("Celeste.exe", host);
            assert!(!one.has_own_program(), "{host}");
            assert!(one.is_same(&app("celeste", host)), "{host}");
            assert!(!one.is_same(&app("Stardew Valley", host)), "{host}");
            assert!(app("Celeste", "").is_same(&one), "{host}");
            assert!(!app(host, "").is_same(&one), "{host}");
            assert!(!one.is_same(&app("Celeste.exe", "celeste-linux")), "{host}");
        }
    }

    #[test]
    fn one_application_has_one_microphone() {
        let to = |name, binary| to_app(app(name, binary)).microphone();
        assert_eq!(
            to("Chromium", "Discord"),
            to("WEBRTC VoiceEngine", "discord")
        );
        assert_ne!(to("A.exe", "wine"), to("B.exe", "wine"));
    }

    #[test]
    fn routes_are_named_after_their_ends() {
        let config = RoutingConfig::default();
        let source = |sound| RouteSource::Deck { sound };
        let mut route = AudioRoute::new(
            "1",
            source(DeckSound::Channel("music".into())),
            to_app(app("Discord", "discord")),
        );
        assert_eq!(route.title(&config), "Music channel to Discord");
        route.source = RouteSource::App {
            app: app("Firefox", "firefox"),
            title: Some("A song".into()),
        };
        route.destination = RouteDestination::Output {
            device: RouteDevice::default(),
        };
        assert_eq!(route.title(&config), "A song (Firefox) to Default output");
        route.name = " Radio ".into();
        assert_eq!(route.title(&config), "Radio");
    }

    #[test]
    fn mistakes_are_found_without_an_audio_system() {
        let good = AudioRoute::new(
            "1",
            from_app(app("Game", "game")),
            to_app(app("Discord", "discord")),
        );
        assert_eq!(good.check(&[]), Ok(()));
        assert_eq!(good.check(std::slice::from_ref(&good)), Ok(()), "itself");
        let twin = AudioRoute {
            id: "2".into(),
            destination: RouteDestination::App {
                app: app("Discord", "discord"),
                keep_microphone: true,
            },
            ..good.clone()
        };
        assert!(twin.check(std::slice::from_ref(&good)).is_err());

        let with = |change: fn(&mut AudioRoute)| {
            let mut route = good.clone();
            change(&mut route);
            route.check(&[])
        };
        assert!(with(|r| r.volume = 201).is_err());
        assert!(with(|r| r.destination = to_app(app(" ", ""))).is_err());
        let blank = with(|r| r.destination = RouteDestination::Microphone { name: " ".into() });
        assert!(blank.is_err());
        let itself = with(|r| r.destination = to_app(app("Game", "game")));
        assert!(matches!(itself, Err(RoutingError::Feedback(_))));
        // One tab into the call of another.
        let tab = with(|r| {
            r.source = RouteSource::App {
                app: app("Firefox", "firefox"),
                title: Some("Music".into()),
            };
            r.destination = to_app(app("Firefox", "firefox"));
        });
        assert_eq!(tab, Ok(()));
    }

    #[test]
    fn a_route_in_a_file() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct File {
            routes: Vec<AudioRoute>,
        }
        let text = r#"
            [[routes]]
            id = "game-to-discord"
            source = { type = "app", app = { name = "Game", binary = "game" } }
            destination = { type = "app", app = { name = "Discord" } }

            [[routes]]
            id = "2"
            volume = 50
            source = { type = "deck", sound = "channel:music" }
            destination = { type = "microphone", name = "Radio" }

            [[routes]]
            id = "3"
            source = { type = "output" }
            destination = { type = "output", device = { name = "headphones" } }
        "#;
        let file: File = deck_core::toml::from_str(text).unwrap();
        let first = &file.routes[0];
        assert!(first.enabled && first.keep_audible && first.volume == 100);
        assert_eq!(
            file.routes[1].source,
            RouteSource::Deck {
                sound: DeckSound::Channel("music".into())
            }
        );
        let written = deck_core::toml::to_string(&file).unwrap();
        assert_eq!(deck_core::toml::from_str::<File>(&written).unwrap(), file);
        for bad in ["", "channel:", "mix"] {
            assert!(bad.parse::<DeckSound>().is_err(), "{bad}");
        }
    }
}
