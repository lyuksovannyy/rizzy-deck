//! The sounds that this service carries itself, and the meters.

use super::{RouteHealth, RouteMeters};
use crate::services::{Audio, Factory, sentence};
use deck_audio::{
    DeviceId, DeviceSelection, Processor, Relay, RelayInput, RelayLevel, RelayProblem,
};
use deck_routing::{
    AudioRoute, CarryEffects, CarryInput, CarryJob, RouteDestination, RouteSource, RoutingConfig,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// How long to wait before something that did not start is tried again.
const RETRY: Duration = Duration::from_secs(1);
/// How long a device may take to appear before its absence is a problem.
const PATIENCE: Duration = Duration::from_secs(5);

/// A relay, or why there is none.
struct Carried {
    job: CarryJob,
    since: Instant,
    relay: Result<Relay, (RelayProblem, Instant)>,
    /// The sound has got through the relay.
    was_open: bool,
}

impl Carried {
    fn problem(&self) -> Option<RelayProblem> {
        match &self.relay {
            Ok(relay) => relay.problem(),
            Err((problem, _)) => Some(problem.clone()),
        }
    }

    /// Whether the sound gets through.
    fn works(&self) -> bool {
        self.was_open && self.problem().is_none()
    }
}

/// The id of a route, and whether it is the detour through the effects: a route may have both.
type Key = (String, bool);

fn is_detour(job: &CarryJob) -> bool {
    job.effects == CarryEffects::Detour
}

/// The relays that run.
pub(super) struct Relays {
    open: Option<Factory<Box<dyn deck_audio::Backend>>>,
    carried: BTreeMap<Key, Carried>,
    /// What only measures: the output of a route that the audio system carries.
    measured: BTreeMap<String, (String, Option<Relay>, Instant)>,
}

/// Whether two jobs differ in their levels at most.
fn is_same_way(a: &CarryJob, b: &CarryJob) -> bool {
    let is_same = a.inputs == b.inputs && a.besides == b.besides && a.output == b.output;
    is_same && a.effects == b.effects
}

fn level_of(job: &CarryJob) -> RelayLevel {
    let (before, behind) = job.factors();
    RelayLevel {
        before,
        behind,
        mono: job.mono,
    }
}

impl Relays {
    pub(super) fn new(open: Option<Factory<Box<dyn deck_audio::Backend>>>) -> Self {
        Self {
            open,
            carried: BTreeMap::new(),
            measured: BTreeMap::new(),
        }
    }

    /// Ends what was taken from the mixer, to take it anew.
    pub(super) fn forget_deck_sounds(&mut self) {
        let is_deck = |input: &CarryInput| matches!(input, CarryInput::Deck(_));
        (self.carried).retain(|_, carried| !carried.job.inputs.iter().any(is_deck));
    }

    /// Carries these jobs and no others, and measures these outputs, by the ids of the routes.
    pub(super) fn follow(
        &mut self,
        audio: &Audio,
        jobs: Vec<CarryJob>,
        buses: BTreeMap<String, String>,
        watched: bool,
    ) {
        self.carried.retain(|(id, _), carried| {
            let mut jobs = jobs.iter();
            jobs.any(|job| job.route == *id && is_same_way(job, &carried.job))
        });
        let is_broken = |carried: &Carried| {
            let relay = carried.relay.as_ref();
            relay.is_ok_and(Relay::has_broken_effects)
        };
        if self.carried.values().any(is_broken) {
            // First, so that the next relay does not have them.
            audio.drop_route_effects();
            self.carried.retain(|_, carried| !is_broken(carried));
        }
        for job in jobs {
            let key = (job.route.clone(), is_detour(&job));
            let known = self.carried.remove(&key);
            let since = known
                .as_ref()
                .map_or_else(Instant::now, |known| known.since);
            let mut was_open = known.as_ref().is_some_and(|known| known.was_open);
            let relay = match known.map(|known| known.relay) {
                // What has ended is asked for again: a channel of the mixer is another one after it
                // was switched off and on.
                Some(Ok(relay)) if !relay.has_ended() => Ok(relay),
                Some(Err((problem, at))) if at.elapsed() < RETRY => Err((problem, at)),
                _ => {
                    was_open = false;
                    self.carry(audio, &job)
                        .map_err(|problem| (problem, Instant::now()))
                }
            };
            if let Ok(relay) = &relay {
                relay.set_level(level_of(&job));
                // What the detour plays is measured behind it.
                relay.set_metering(watched && !is_detour(&job));
                was_open |= relay.is_open();
            }
            let carried = Carried {
                job,
                since,
                relay,
                was_open,
            };
            self.carried.insert(key, carried);
        }

        (self.measured).retain(|id, (bus, ..)| buses.get(id) == Some(bus));
        for (id, bus) in buses {
            let known = self.measured.get(&id);
            if known.is_none_or(|(_, relay, at)| relay.is_none() && at.elapsed() > RETRY) {
                let device = DeviceId::new(format!("pulseaudio:{bus}.monitor"));
                let input = RelayInput::Device(DeviceSelection::Id(device));
                let relay = self.relay(
                    vec![input],
                    Vec::new(),
                    DeviceSelection::None,
                    RelayLevel::default(),
                    &mut || None,
                );
                let relay = relay
                    .inspect_err(|error| log::warn!("a route has no meter: {error}"))
                    .ok();
                self.measured.insert(id, (bus, relay, Instant::now()));
            }
        }
    }

    fn relay(
        &self,
        inputs: Vec<RelayInput>,
        besides: Vec<RelayInput>,
        output: DeviceSelection,
        level: RelayLevel,
        effects: &mut dyn FnMut() -> Option<Box<dyn Processor>>,
    ) -> Result<Relay, String> {
        let open = self.open.as_ref().ok_or("there are no audio devices")?;
        let backend = open().map_err(|error| error.to_string())?;
        Relay::start(backend, inputs, besides, output, level, effects)
            .map_err(|error| error.to_string())
    }

    fn carry(&self, audio: &Audio, job: &CarryJob) -> Result<Relay, RelayProblem> {
        let missing = |input| RelayProblem {
            input,
            is_missing: true,
            reason: "the audio system does not list the device".to_owned(),
        };
        let input = |(at, input): (usize, &CarryInput)| {
            let device = match input {
                CarryInput::Deck(sound) => {
                    let sound = audio.open_sound(sound).map_err(|error| RelayProblem {
                        reason: error.to_string(),
                        ..missing(Some(at))
                    })?;
                    return Ok(RelayInput::Fed(sound));
                }
                CarryInput::Program(program) => {
                    DeviceId::new(format!("wasapi-process:{}", program.to_lowercase()))
                }
                CarryInput::Device { name, side } => {
                    (audio.input_of(name, *side)).ok_or_else(|| missing(Some(at)))?
                }
            };
            Ok::<_, RelayProblem>(RelayInput::Device(DeviceSelection::Id(device)))
        };
        let all = job.inputs.iter().chain(&job.besides).enumerate();
        let mut inputs: Vec<RelayInput> = all.map(input).collect::<Result<_, _>>()?;
        let besides = inputs.split_off(job.inputs.len());
        let output = audio.output_of(&job.output).ok_or_else(|| missing(None))?;
        let mut effects = || match job.effects {
            CarryEffects::None => None,
            CarryEffects::Inside | CarryEffects::Detour => audio.route_processor(),
        };
        let relay = self.relay(
            inputs,
            besides,
            DeviceSelection::Id(output),
            level_of(job),
            &mut effects,
        );
        relay.map_err(|reason| RelayProblem {
            input: None,
            is_missing: false,
            reason,
        })
    }

    /// What does not work, by the id of the route.
    pub(super) fn problems(&self, config: &RoutingConfig) -> BTreeMap<String, RouteHealth> {
        let problem = |((id, is_detour), carried): (&Key, &Carried)| {
            let problem = carried.problem().filter(|_| !is_detour)?;
            let route = config.routes.iter().find(|route| route.id == *id)?;
            // The devices of a route are made a moment before they can be opened.
            let health = match carried.since.elapsed() < PATIENCE {
                true => RouteHealth::Waiting("its audio devices".to_owned()),
                false => {
                    log::debug!("the route {id} is not carried: {problem:?}");
                    explain(route, &carried.job, &problem, config)
                }
            };
            Some((id.clone(), health))
        };
        self.carried.iter().filter_map(problem).collect()
    }

    fn detours(&self) -> impl Iterator<Item = (&String, &Carried)> {
        let detours = self.carried.iter().filter(|((_, is_detour), _)| *is_detour);
        detours.map(|((id, _), carried)| (id, carried))
    }

    /// The routes whose sound gets through the effects on a way of its own.
    pub(super) fn effects_ready(&self) -> BTreeSet<String> {
        let ready = self.detours().filter(|(_, carried)| carried.works());
        ready.map(|(id, _)| id.clone()).collect()
    }

    /// Whether one of these ways should be there in a moment.
    pub(super) fn has_effects_soon(&self) -> bool {
        let mut detours = self.detours();
        detours.any(|(_, carried)| !carried.works() && carried.since.elapsed() < PATIENCE)
    }

    /// Why a route has no effects although there are some, by its id.
    pub(super) fn effect_problems(&self) -> BTreeMap<String, String> {
        let late = (self.detours()).filter(|(_, carried)| carried.since.elapsed() >= PATIENCE);
        let problem = |(id, carried): (&String, &Carried)| {
            let problem = carried.problem()?;
            let text = format!(
                "The effects of the App Router do not work here, so this is heard without them: {}",
                problem.reason
            );
            Some((id.clone(), sentence(&text)))
        };
        late.filter_map(problem).collect()
    }

    /// The levels now.
    pub(super) fn meters(&self) -> RouteMeters {
        let measured = self.measured.iter();
        let measured = measured.filter_map(|(id, (_, relay, _))| Some((id, relay.as_ref()?)));
        let carried = self.carried.iter();
        let carried = carried.filter(|((_, is_detour), _)| !is_detour);
        let carried =
            carried.filter_map(|((id, _), carried)| Some((id, carried.relay.as_ref().ok()?)));
        // The output of a route has its volume in it, which a relay into it has not.
        let all = carried.chain(measured);
        all.map(|(id, relay)| (id.clone(), relay.meter())).collect()
    }
}

/// Says what does not work in the words of the user: by the ends of the route, not by the devices
/// that it is made of.
fn explain(
    route: &AudioRoute,
    job: &CarryJob,
    problem: &RelayProblem,
    config: &RoutingConfig,
) -> RouteHealth {
    const AGAIN: &str = "Switch the route off and on again.";
    let (what, fix) = match problem.input {
        None => match &route.destination {
            RouteDestination::Output { device } => (
                match device.name {
                    None => "The sound cannot be played to the default output".to_owned(),
                    Some(_) => {
                        let label = route.destination_label();
                        format!("The sound cannot be played to {label}")
                    }
                },
                "Connect it, or choose another output.",
            ),
            _ => {
                let label = route.destination_label();
                (format!("The sound does not get to {label}"), AGAIN)
            }
        },
        Some(at) if at >= job.inputs.len() => (
            "Your microphone cannot be recorded".to_owned(),
            "Connect it, or choose another default microphone in the settings of the system.",
        ),
        Some(_) => {
            let source = route.source_label(config);
            match &route.source {
                RouteSource::App { .. } => (format!("{source} cannot be recorded"), AGAIN),
                RouteSource::Input { .. } => (
                    format!("{source} cannot be recorded"),
                    "Connect it, or choose another source.",
                ),
                RouteSource::Output { .. } => (
                    format!("{source} cannot be recorded"),
                    "Connect the output, or choose another source.",
                ),
                RouteSource::Deck { .. } => (
                    format!("{source} is not in the mixer"),
                    "Switch it on there, or choose another source.",
                ),
            }
        }
    };
    let (problem, fix) = match problem.is_missing {
        true => (sentence(&what), fix.to_owned()),
        // Then connecting it does not help, and what the system says may.
        false => (
            sentence(&format!("{what}: {}", problem.reason)),
            AGAIN.to_owned(),
        ),
    };
    RouteHealth::Failed {
        problem,
        fix: Some(fix),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_routing::{AppRef, DeckSound, Direction, RouteDevice, RouteMaster};

    #[test]
    fn problems_are_told_by_the_ends_of_the_route() {
        let config = RoutingConfig::default();
        let source = RouteSource::Deck {
            sound: DeckSound::Channel("game".into()),
        };
        let output = |name: Option<&str>| RouteDestination::Output {
            device: RouteDevice {
                name: name.map(str::to_owned),
                label: "Desk Speakers".into(),
            },
        };
        let job = CarryJob {
            route: "loop".into(),
            inputs: vec![CarryInput::Program("game.exe".into())],
            besides: vec![CarryInput::Device {
                name: "mic".into(),
                side: Direction::Recording,
            }],
            output: "rizzy_deck.route.loop".into(),
            volume: 100,
            muted: false,
            mono: false,
            master: RouteMaster::default(),
            effects: CarryEffects::Inside,
        };
        let say = |destination, input, is_missing| {
            let route = AudioRoute::new("loop", source.clone(), destination);
            let problem = RelayProblem {
                input,
                is_missing,
                reason: "rizzy_deck.route.loop is not connected".into(),
            };
            match explain(&route, &job, &problem, &config) {
                RouteHealth::Failed { problem, fix } => format!("{problem} {}", fix.unwrap()),
                other => panic!("{other:?}"),
            }
        };
        let call = RouteDestination::App {
            app: AppRef {
                name: "Discord".into(),
                binary: String::new(),
                ..AppRef::default()
            },
            keep_microphone: true,
        };
        assert_eq!(
            say(output(None), None, true),
            "The sound cannot be played to the default output. Connect it, or choose another output."
        );
        let text = say(output(Some("desk")), None, true);
        assert!(text.contains("played to Desk Speakers."), "{text}");
        let text = say(call.clone(), None, true);
        assert!(
            text.starts_with("The sound does not get to Discord."),
            "{text}"
        );
        let text = say(call.clone(), Some(0), true);
        assert!(
            text.starts_with("Game channel is not in the mixer."),
            "{text}"
        );
        let text = say(call, Some(1), true);
        assert!(text.starts_with("Your microphone cannot"), "{text}");
        // What the system says is told where it is not only that something is missing.
        let text = say(output(None), None, false);
        assert!(text.contains("is not connected"), "{text}");
    }
}
