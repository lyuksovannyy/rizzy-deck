//! Virtual audio devices, per-application stream routing and microphone rules.
//!
//! This crate changes the audio graph of the operating system: which devices exist, which
//! application plays into which of them, and who hears the microphone. It moves no audio itself;
//! `deck-audio` plays and records through the devices made here.
//!
//! # Design
//!
//! - [`RoutingBackend`] is the audio system of one OS: a [`Graph`] of nodes, ports and links with
//!   change events, and operations to change it. [`Capabilities`] tells the UI what works.
//!   [`open_backend`] opens the one for this machine.
//! - [`Router`] keeps the graph the way a [`RoutingConfig`] (settings section "routing") wants it:
//!   it creates the devices of the deck, applies [`RoutingRule`]s to streams as they appear, sets
//!   the default devices, and puts everything back when dropped. [`Router::why`] says which rule has
//!   put a stream where it is.
//! - A rule can be about an application and what it starts ([`RoutingRule::with_children`]): a launcher and
//!   its games. [`Router::families`] and [`launcher_of`] say what an application was started by.
//! - [`default_rules`] come with the program: games, browsers, music and calls go to their channels. What the
//!   user has changed about them is in [`DefaultRules`].
//! - The router also makes the deck's microphone the default input of the system, and says which
//!   real microphone the mixer has to record instead ([`Router::system_microphone`]).
//! - [`MicControl`] and [`MicRules`] are the microphone actions of macros, with pushie's rules.
//! - An [`AudioRoute`] sends the sound of one thing to another: of an application, a device or the
//!   deck itself into the input of an application, a virtual microphone or an output. The [`Router`]
//!   keeps them, too, and refuses those that would feed back.
//! - Devices carry an [`OwnerTag`]. What a crashed run left behind is found by it at the next start.
//!
//! # The deck's devices
//!
//! | Device | Kind | Use |
//! |---|---|---|
//! | "Rizzy Deck: Game", "... Music" and so on | sink | Applications play into it; the mixer records its monitor. |
//! | "Rizzy Deck Stream" | sink | The mixer plays the stream mix; streaming software records its monitor. |
//! | "Rizzy Deck Microphone Feed" | sink | The mixer plays the processed microphone. |
//! | "Rizzy Deck Microphone" | source | Hears the feed. Applications pick it as their microphone. |
//! | "Rizzy Deck Route: ..." | sink | The bus of an [`AudioRoute`]: its volume, mute and meter. |
//! | a name of the user, "Rizzy Deck for Discord" | source | Hears the routes that end there. |
//!
//! [`Router::resolve`] gives the node of each, so that the mixer need not know their names.
//!
//! # Platforms
//!
//! | | Linux (PipeWire) | Windows 10 and 11 | macOS |
//! |---|---|---|---|
//! | Status | main target, run and tested | written in full, not run on this OS yet | written in full, not run on this OS yet |
//! | Virtual devices | yes | needs a driver: installed cables such as VB-CABLE are used by themselves, and any other pair of an output and an input that the user marks ([`CablePair`]) | mixer channels through process taps (14.6); a microphone or an output for others needs a driver: BlackHole or similar is used; aggregate and multi-output devices can be created |
//! | Move applications | each stream | each process, through an undocumented interface | each process, into mixer channels (14.6) |
//! | What an application starts | by its sandbox, parents, environment and folder | by its parents and folder | by its folder, bundle id and parents |
//! | Links, copies | yes | no | no |
//! | Routes | links in the audio server | a [`CarryJob`] for the application: it records a program or a device and plays it | a [`CarryJob`], with process taps (14.6) for applications; no other microphone for an application |
//! | Application volume | 0 to 200 % | 0 to 100 % | with the fader of the mixer channel |
//! | Device volume | 0 to 200 % | 0 to 100 % | 0 to 100 %, where the device has one |
//! | Default devices | yes, restored on exit | yes, through an undocumented interface | yes |
//! | Changes | as they happen | polled | polled |
//!
//! VoiceMeeter is recognized and never chosen by itself: its devices carry sound only while VoiceMeeter
//! runs, and its own settings decide what is heard where. Whoever has set that up marks its output and
//! input as a cable.
//!
//! The modules of the backends say how each works and why. On any other system [`open_backend`]
//! returns an `Unsupported` error.
//!
//! # Example
//!
//! ```no_run
//! use deck_routing::*;
//!
//! let backend = open_backend(DEFAULT_NAMESPACE)?;
//! let config = RoutingConfig {
//!     rules: vec![RoutingRule::playback("Spotify", DeviceRef::Channel("music".into()))],
//!     ..RoutingConfig::default()
//! };
//! let router = Router::start(backend, config, RouterOptions::default())?;
//! for error in router.reconcile() {
//!     eprintln!("{error}");
//! }
//! let muted = MicControl::new(router.backend().as_ref()).toggle()?;
//! println!("microphone muted: {muted}");
//! # Ok::<(), RoutingError>(())
//! ```

#![warn(missing_docs)]

mod backend;
mod config;
mod defaults;
mod device;
mod error;
mod family;
mod graph;
mod live;
mod mic;
mod ownership;
mod route;
mod router;
mod rules;
#[cfg(any(target_os = "macos", test))]
mod side;
#[cfg(any(target_os = "macos", test))]
mod taps;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

pub use backend::{GraphEvent, MoveOutcome, RoutingBackend, open_backend};
pub use config::{ChannelConfig, DeckDevice, MissingCables, RoutingConfig};
pub use defaults::{
    ActiveDefault, DefaultRule, DefaultRules, default_rule, default_rules, is_browser,
};
pub use device::{
    AggregateSpec, CablePair, Capabilities, DeviceSpec, VirtualCable, VirtualDevice,
    VirtualProduct, detect_cables, virtual_product,
};
pub use error::{Result, RoutingError};
pub use family::{
    Family, Kinship, LAUNCHERS, Launcher, Process, Processes, StreamFamilies, launcher_of,
    system_processes,
};
pub use graph::{
    AppInfo, Defaults, Direction, Graph, GraphChange, Link, Node, NodeClass, NodeId, NodeState,
    Port, PortDirection, PortId, Volume, level_to_linear, linear_to_level, pair_ports,
};
pub use mic::{MicControl, MicRules};
pub use ownership::{DEFAULT_NAMESPACE, OwnerTag, ParseOwnerError, stale_devices};
pub use route::{
    AppRef, AudioRoute, CarryEffects, CarryInput, CarryJob, DeckSound, MAX_ROUTE_VOLUME, MixerEnd,
    MixerPath, ParseSoundError, RouteDestination, RouteDevice, RouteMaster, RouteSource,
    RouteState, RouteStatus,
};
pub use router::{
    DirectRecorder, MicrophoneMute, MicrophoneState, MovedBy, RealMicrophone, Router, RouterEvent,
    RouterOptions, SystemMicrophone,
};
pub use rules::{
    ActiveRule, Decision, DeviceRef, MatchField, ParseDeviceError, PlannedRoute, RouteMode,
    RoutingRule, RuleKind, RuleOwner, Subject, decide, is_routable, matches_pattern, strip_exe,
};
