//! Routes: the sound of one thing sent to another, next to the mixer.
//!
//! A route is an [`AudioRoute`] in the settings of the routing. The router of `deck-routing` makes
//! it and says how it is doing; on Linux that is all there is to it, as the audio system carries the
//! sound. What it cannot carry, this service does ([`CarryJob`]): on Windows and macOS every route,
//! and on Linux the monitor mix and the soundboard, which are on no device of their own. Each has a
//! small engine of its own for that ([`deck_audio::Relay`]), so that a route neither waits for the
//! mixer nor is part of it.
//!
//! The routes belong to the mixer all the same: they stop with it, and with the virtual audio
//! devices, because those are what they are made of.
//!
//! Besides the volume of each there is one level and one mute for all of them: those of the mixer channel
//! that is [outside](deck_audio::SourceConfig::is_outside) of the mixes. [`Audio::tell_route_master`] hands
//! them to the router.
//!
//! That channel has effects as well, one setting for all routes. Where this service carries a route, they are
//! a part of that. On Linux it takes the sound from the output of the route to a second one while there are
//! any ([`CarryEffects::Detour`](deck_routing::CarryEffects::Detour)), which costs a delay of
//! [`EFFECTS_DELAY_MS`] or so. If that does not work, the route goes on without effects and has a warning.
//!
//! | Command | Does |
//! |---|---|
//! | `mixer.route.<id>.toggle` | Switches a route on or off |
//! | `mixer.route.<id>.toggle_mute` | Silences a route, or lets it sound again |

mod commands;
mod relays;

use super::diagnostics::Diagnostics;
use super::state::{ServiceError, ServiceId, lock};
use super::{
    Audio, AudioNews, AudioSettings, Factory, Lifecycle, Notifier, Routing, RoutingServiceError,
    STOP_LIMIT, sentence,
};
use deck_audio::Meter;
use deck_core::bus::Bus;
use deck_core::command::CommandRegistry;
use deck_core::flume::{self, Receiver, Selector};
use deck_core::platform::PlatformError;
use deck_core::settings::{Section as _, SettingsError, SettingsStore};
use deck_routing::{
    AudioRoute, MAX_ROUTE_VOLUME, RouteDestination, RouteState, RouteStatus, RouterEvent,
    RoutingConfig, RoutingError,
};
use relays::Relays;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How much later a route is heard while it has effects, in milliseconds and besides the delay of the effects
/// themselves: a recording and a playback more. Measured with `private_the_routes_have_effects` in
/// `tests/system_microphone.rs`. `None` where it is no later than without them.
pub const EFFECTS_DELAY_MS: Option<u32> = if cfg!(target_os = "linux") {
    Some(80)
} else {
    None
};

/// How often to look at effects that are about to start, as the sound is without them until then.
const SOON: Duration = Duration::from_millis(50);
/// How often levels are sent.
const METER_INTERVAL: Duration = Duration::from_millis(1000 / deck_audio::METER_RATE as u64);
/// How often everything else is looked after.
const TICK: Duration = Duration::from_millis(250);

/// How a route is doing, for the user.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RouteHealth {
    /// It is switched off, or all routes are.
    #[default]
    Off,
    /// The source is heard at the destination.
    Active,
    /// It starts when this is there: "Discord to record".
    Waiting(String),
    /// It does not work.
    Failed {
        /// Why.
        problem: String,
        /// What the user can do about it.
        fix: Option<String>,
    },
}

impl RouteHealth {
    /// The health of a route that the router refuses.
    pub fn failed(error: &RoutingError) -> Self {
        let (problem, fix) = match error {
            RoutingError::Unsupported(PlatformError::Unsupported { feature, hint, .. }) => (
                format!("this system does not support {feature}"),
                Some(sentence(hint)),
            ),
            RoutingError::Permission { what, hint } => {
                (format!("Rizzy Deck may not {what}"), Some(sentence(hint)))
            }
            other => (other.to_string(), None),
        };
        Self::Failed {
            problem: sentence(&problem),
            fix,
        }
    }
}

/// A route and how it is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInfo {
    /// The route itself.
    pub route: AudioRoute,
    /// What to call it.
    pub title: String,
    /// The name of its source.
    pub source: String,
    /// The name of its destination.
    pub destination: String,
    /// How it is doing.
    pub health: RouteHealth,
    /// Something the user may not want, although it works.
    pub warning: Option<String>,
    /// Why the effects of the App Router are not heard on it, although there are some. It is in
    /// [`Self::warning`], too.
    pub effects_problem: Option<String>,
    /// What applications call the virtual microphone, if that is the destination.
    pub microphone: Option<String>,
}

/// Why a route was not changed.
#[derive(Debug, thiserror::Error)]
pub enum RouteError {
    /// The routing does not run, or refuses the route.
    #[error(transparent)]
    Routing(#[from] RoutingServiceError),
    /// The settings did not take it.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// It was removed.
    #[error("there is no such route any more")]
    Unknown,
}

impl From<RoutingError> for RouteError {
    fn from(error: RoutingError) -> Self {
        Self::Routing(error.into())
    }
}

/// The levels of the routes that sound, by their ids.
pub type RouteMeters = BTreeMap<String, Meter>;

struct Inner {
    settings: SettingsStore,
    routing: Routing,
    audio: Audio,
    diagnostics: Diagnostics,
    news: Bus<()>,
    meters: Bus<Arc<RouteMeters>>,
    strip: Bus<Meter>,
    /// What does not work with a sound that this service carries.
    problems: Mutex<Problems>,
}

/// What does not work with the part of the routes that this service does, by their ids.
#[derive(Debug, Default, Clone, PartialEq)]
struct Problems {
    routes: BTreeMap<String, RouteHealth>,
    /// The effects do not work, and the route is heard without them.
    effects: BTreeMap<String, String>,
}

/// The routes. Clones share them; any thread may use them.
#[derive(Clone)]
pub struct Routes(Arc<Inner>);

impl Routes {
    pub(super) fn new(
        settings: &SettingsStore,
        routing: &Routing,
        audio: &Audio,
        diagnostics: &Diagnostics,
    ) -> Self {
        Self(Arc::new(Inner {
            settings: settings.clone(),
            routing: routing.clone(),
            audio: audio.clone(),
            diagnostics: diagnostics.clone(),
            // One message says it all, however many changes it stands for.
            news: Bus::with_capacity(1),
            meters: Bus::with_capacity(4),
            strip: Bus::with_capacity(4),
            problems: Mutex::default(),
        }))
    }

    /// Follows the routes from now on. `open` opens the devices of the sounds that this service
    /// carries; without it there are none.
    pub(super) fn start(
        &self,
        open: Option<Factory<Box<dyn deck_audio::Backend>>>,
        registry: &CommandRegistry,
        notifier: &Notifier,
        lifecycle: &Lifecycle,
    ) {
        let changes = self.0.settings.subscribe();
        let events = self.0.routing.subscribe();
        let news = self.0.audio.subscribe();
        let mut commands = commands::Commands::new(self.clone(), registry, notifier);
        commands.sync(&self.config());
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("audio routes".into())
            .spawn(move || this.run(open, commands, &changes, &events, &news, &ended));
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Routing, STOP_LIMIT, move || {
            drop(quit);
            match worker {
                Ok(worker) => {
                    if worker.join().is_err() {
                        log::error!("the thread of the audio routes panicked");
                    }
                }
                Err(error) => log::error!("the audio routes had no thread: {error}"),
            }
            *lock(&this.0.problems) = Problems::default();
        });
    }

    fn run(
        &self,
        open: Option<Factory<Box<dyn deck_audio::Backend>>>,
        mut commands: commands::Commands,
        changes: &Receiver<deck_core::settings::SettingsChange>,
        events: &Receiver<RouterEvent>,
        news: &Receiver<AudioNews>,
        ended: &Receiver<()>,
    ) {
        enum Next {
            Settings(String),
            Router(RouterEvent),
            Audio(AudioNews),
            End,
        }
        let mut relays = Relays::new(open);
        loop {
            let (meters, strip) = (&self.0.meters, &self.0.strip);
            let watched = meters.subscriber_count() + strip.subscriber_count() > 0;
            let pause = match watched {
                true => METER_INTERVAL,
                false if relays.has_effects_soon() => SOON,
                false => TICK,
            };
            let next = Selector::new()
                .recv(ended, |_| Next::End)
                .recv(changes, |change| {
                    change.map_or(Next::End, |change| Next::Settings(change.section))
                })
                .recv(events, |event| event.map_or(Next::End, Next::Router))
                .recv(news, |news| news.map_or(Next::End, Next::Audio))
                .wait_timeout(pause);
            let is_news = match next {
                Ok(Next::End) => break,
                Ok(Next::Settings(section)) if section == RoutingConfig::NAME => {
                    commands.sync(&self.config());
                    true
                }
                Ok(Next::Settings(section)) => section == AudioSettings::NAME,
                Ok(Next::Router(RouterEvent::RoutesChanged)) => true,
                Ok(Next::Audio(AudioNews::EngineRestarted)) => {
                    // The sounds that were taken from the old one have ended.
                    relays.forget_deck_sounds();
                    false
                }
                Ok(Next::Router(_) | Next::Audio(_)) | Err(_) => false,
            };
            let router = self.0.routing.with_router(|router| {
                let statuses = router.route_statuses();
                (router.carry_jobs(), statuses)
            });
            let (jobs, statuses) = router.unwrap_or_default();
            let buses = statuses.into_iter().filter_map(|(id, status)| {
                let is_active = status.state == RouteState::Active;
                Some((id, status.bus.filter(|_| is_active && watched)?))
            });
            relays.follow(&self.0.audio, jobs, buses.collect(), watched);
            let ready = relays.effects_ready();
            // Without a router nobody asks for them.
            let _ = (self.0.routing).with_router(|router| router.set_effects_ready(ready));
            let problems = Problems {
                routes: relays.problems(&self.config()),
                effects: relays.effect_problems(),
            };
            let is_different = {
                let mut known = lock(&self.0.problems);
                let is_different = *known != problems;
                *known = problems;
                is_different
            };
            if is_news || is_different {
                self.0.news.publish(());
            }
            if watched {
                let levels = relays.meters();
                strip.publish(together(&levels));
                meters.publish(Arc::new(levels));
            }
        }
    }

    fn config(&self) -> RoutingConfig {
        self.0.settings.get()
    }

    /// Whether routes can be made here at all, and if not, why.
    pub fn status(&self) -> Result<(), ServiceError> {
        self.0.routing.status()
    }

    /// Every route and how it is doing. Cheap.
    pub fn list(&self) -> Vec<RouteInfo> {
        let config = self.config();
        let statuses = self.0.routing.with_router(|router| router.route_statuses());
        let mut statuses = statuses.unwrap_or_default();
        let problems = lock(&self.0.problems).clone();
        let info = |route: &AudioRoute| {
            let status = statuses.remove(&route.id).unwrap_or_default();
            let effects_problem = problems.effects.get(&route.id).cloned();
            RouteInfo {
                title: route.title(&config),
                source: route.source_label(&config),
                destination: route.destination_label(),
                health: health(route, &status, problems.routes.get(&route.id)),
                warning: match (status.warning, &effects_problem) {
                    (Some(one), Some(other)) => Some(format!("{one} {other}")),
                    (one, other) => one.or_else(|| other.clone()),
                },
                effects_problem,
                microphone: status.microphone,
                route: route.clone(),
            }
        };
        config.routes.iter().map(info).collect()
    }

    /// A message when [`Self::list`] is different.
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.news.subscribe()
    }

    /// The levels of the routes, 30 times per second for as long as the receiver exists. Only then
    /// they are measured.
    pub fn subscribe_meters(&self) -> Receiver<Arc<RouteMeters>> {
        self.0.meters.subscribe()
    }

    /// The level of everything that the routes carry together, behind the fader of the channel for them in the
    /// mixer, 30 times per second for as long as the receiver exists.
    ///
    /// On Linux each route is measured by a small audio engine of its own meanwhile, so have the receiver only
    /// while somebody looks at the meter and at least one route is on.
    pub fn subscribe_strip_meter(&self) -> Receiver<Meter> {
        self.0.strip.subscribe()
    }

    /// What would become of a route. An error says why it cannot be, a loop above all. Blocks while
    /// the router is busy, so not on the main thread.
    pub fn check(&self, route: &AudioRoute) -> Result<RouteStatus, RoutingServiceError> {
        let routing = &self.0.routing;
        Ok(routing.with_router(|router| router.check_route(route))??)
    }

    /// Adds a route after it was [checked](Self::check), or changes the one with its id. A new one
    /// has no id yet. Returns the id. Blocks like the check.
    pub fn save(&self, mut route: AudioRoute) -> Result<String, RouteError> {
        self.check(&route)?;
        self.0.settings.update::<RoutingConfig>(|config| {
            if route.id.is_empty() {
                route.id = free_id(config, &route.title(config));
            }
            match config.routes.iter_mut().find(|known| known.id == route.id) {
                Some(known) => *known = route.clone(),
                None => config.routes.push(route.clone()),
            }
        })?;
        Ok(route.id)
    }

    fn change<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut AudioRoute) -> T,
    ) -> Result<T, RouteError> {
        let mut result = None;
        self.0.settings.update::<RoutingConfig>(|config| {
            let route = config.routes.iter_mut().find(|route| route.id == id);
            result = route.map(change);
        })?;
        result.ok_or(RouteError::Unknown)
    }

    /// Switches a route on or off, or the other way with `None`. Returns whether it is on.
    pub fn set_enabled(&self, id: &str, on: Option<bool>) -> Result<bool, RouteError> {
        self.change(id, |route| {
            route.enabled = on.unwrap_or(!route.enabled);
            route.enabled
        })
    }

    /// Silences a route or lets it sound, or the other way with `None`. Returns whether it is muted.
    pub fn set_muted(&self, id: &str, muted: Option<bool>) -> Result<bool, RouteError> {
        let known = self.find(id).ok_or(RouteError::Unknown)?;
        let muted = muted.unwrap_or(!known.muted);
        // First, so that the router has nothing to begin anew when the settings change.
        self.try_level(id, known.volume, muted);
        self.change(id, |route| route.muted = muted)?;
        Ok(muted)
    }

    /// Lets a route sound at this volume, in percent, without keeping it: for a slider that moves.
    pub fn try_volume(&self, id: &str, volume: u16) {
        if let Some(known) = self.find(id) {
            self.try_level(id, volume, known.muted);
        }
    }

    /// Sets the volume of a route, in percent.
    pub fn set_volume(&self, id: &str, volume: u16) -> Result<(), RouteError> {
        let volume = volume.min(MAX_ROUTE_VOLUME);
        self.try_volume(id, volume);
        self.change(id, |route| route.volume = volume)
    }

    fn try_level(&self, id: &str, volume: u16, muted: bool) {
        // Without a router there is nothing that sounds.
        let _ = (self.0.routing).with_router(|router| router.set_route_level(id, volume, muted));
    }

    /// Sends the same to the left and the right, or not.
    pub fn set_mono(&self, id: &str, mono: bool) -> Result<(), RouteError> {
        self.change(id, |route| route.mono = mono)
    }

    /// Whether the source is still heard where it usually plays.
    pub fn set_audible(&self, id: &str, keep: bool) -> Result<(), RouteError> {
        self.change(id, |route| route.keep_audible = keep)
    }

    /// Whether the application at the end of a route goes on hearing its own microphone, too.
    pub fn set_keep_microphone(&self, id: &str, keep: bool) -> Result<(), RouteError> {
        self.change(id, |route| {
            if let RouteDestination::App {
                keep_microphone, ..
            } = &mut route.destination
            {
                *keep_microphone = keep;
            }
        })
    }

    /// Gives a route a name, or with an empty one the names of its ends.
    pub fn rename(&self, id: &str, name: &str) -> Result<(), RouteError> {
        self.change(id, |route| route.name = name.trim().to_owned())
    }

    /// Removes a route. Returns it and its place, for [`Self::restore`].
    pub fn remove(&self, id: &str) -> Result<(usize, AudioRoute), RouteError> {
        let mut gone = None;
        self.0.settings.update::<RoutingConfig>(|config| {
            let at = config.routes.iter().position(|route| route.id == id);
            gone = at.map(|at| (at, config.routes.remove(at)));
        })?;
        gone.ok_or(RouteError::Unknown)
    }

    /// Brings a removed route back to its place.
    pub fn restore(&self, at: usize, route: AudioRoute) -> Result<(), RouteError> {
        self.0.settings.update::<RoutingConfig>(|config| {
            if config.routes.iter().all(|known| known.id != route.id) {
                let at = at.min(config.routes.len());
                config.routes.insert(at, route);
            }
        })?;
        Ok(())
    }

    fn find(&self, id: &str) -> Option<AudioRoute> {
        let routes = self.config().routes;
        routes.into_iter().find(|route| route.id == id)
    }

    /// What is known to be wrong with the devices of routes, besides the routes themselves.
    pub fn problems(&self) -> Vec<super::Diagnostic> {
        self.0.diagnostics.of(ServiceId::Routing)
    }
}

/// One level for all routes: the loudest peak on each side, and the power of all of them.
fn together(meters: &RouteMeters) -> Meter {
    let mut all = Meter::default();
    for one in meters.values() {
        for side in 0..2 {
            all.peak[side] = all.peak[side].max(one.peak[side]);
            all.rms[side] = all.rms[side].hypot(one.rms[side]);
        }
        all.clipped += one.clipped;
    }
    all
}

/// How a route is doing, from what the router says and what is wrong with the part of it that this
/// service does.
fn health(route: &AudioRoute, status: &RouteStatus, carried: Option<&RouteHealth>) -> RouteHealth {
    match &status.state {
        _ if !route.enabled => RouteHealth::Off,
        RouteState::Off => RouteHealth::Off,
        RouteState::Waiting(what) => RouteHealth::Waiting(what.clone()),
        RouteState::Failed(error) => RouteHealth::failed(error),
        RouteState::Active => carried.cloned().unwrap_or(RouteHealth::Active),
    }
}

/// An id that no route has, made from what it is called.
fn free_id(config: &RoutingConfig, title: &str) -> String {
    let mut base = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "route" } else { base };
    std::iter::once(base.to_owned())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|id| config.routes.iter().all(|route| route.id != *id))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_routing::{AppRef, DeckSound, RouteSource};

    fn route(id: &str) -> AudioRoute {
        AudioRoute::new(
            id,
            RouteSource::Deck {
                sound: DeckSound::Soundboard,
            },
            RouteDestination::App {
                app: AppRef {
                    name: "Discord".into(),
                    binary: String::new(),
                    ..AppRef::default()
                },
                keep_microphone: false,
            },
        )
    }

    #[test]
    fn ids_say_what_the_route_is_and_are_unique() {
        let mut config = RoutingConfig::default();
        assert_eq!(
            free_id(&config, "Götterdämmerung to X!"),
            "g-tterd-mmerung-to-x"
        );
        assert_eq!(free_id(&config, "音"), "route");
        config.routes = vec![route("a-to-b"), route("a-to-b-2")];
        assert_eq!(free_id(&config, "A to B"), "a-to-b-3");
    }

    #[test]
    fn the_routes_have_one_level_together() {
        let meter = |peak, rms, clipped| Meter { peak, rms, clipped };
        assert_eq!(together(&RouteMeters::new()), Meter::default());
        let all = together(&RouteMeters::from([
            ("a".into(), meter([0.5, 0.25], [0.3, 0.0], 1)),
            ("b".into(), meter([0.1, 0.75], [0.4, 0.2], 2)),
        ]));
        assert_eq!((all.peak, all.clipped), ([0.5, 0.75], 3));
        assert!((all.rms[0] - 0.5).abs() < 1e-6 && (all.rms[1] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn a_route_is_as_well_as_its_weakest_part() {
        let mut route = route("1");
        let mut status = RouteStatus {
            state: RouteState::Active,
            ..Default::default()
        };
        let problem = RouteHealth::Waiting("its audio device".into());
        assert_eq!(health(&route, &status, None), RouteHealth::Active);
        assert_eq!(health(&route, &status, Some(&problem)), problem);
        status.state = RouteState::Failed(RoutingError::Unsupported(PlatformError::unsupported(
            "recording a program",
            "update to macOS 14.2 or newer",
        )));
        let RouteHealth::Failed { problem, fix } = health(&route, &status, None) else {
            panic!("it does not work");
        };
        assert!(problem.contains("recording a program"), "{problem}");
        assert_eq!(fix.as_deref(), Some("Update to macOS 14.2 or newer."));
        route.enabled = false;
        assert_eq!(health(&route, &status, None), RouteHealth::Off);
    }
}
