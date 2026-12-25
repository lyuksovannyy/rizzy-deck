//! The sounds that this service carries itself, and the meters.

use super::{RouteHealth, RouteMeters};
use crate::services::{Audio, Factory, sentence};
use deck_audio::{DeviceId, DeviceSelection, Relay, RelayInput};
use deck_routing::{CarryInput, CarryJob, level_to_linear};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long to wait before something that did not start is tried again.
const RETRY: Duration = Duration::from_secs(1);
/// How long a device may take to appear before its absence is a problem.
const PATIENCE: Duration = Duration::from_secs(5);

/// A relay, or why there is none.
struct Carried {
    job: CarryJob,
    since: Instant,
    relay: Result<Relay, (String, Instant)>,
}

/// The relays that run.
pub(super) struct Relays {
    open: Option<Factory<Box<dyn deck_audio::Backend>>>,
    carried: BTreeMap<String, Carried>,
    /// What only measures: the output of a route that the audio system carries.
    measured: BTreeMap<String, (String, Option<Relay>, Instant)>,
}

/// Whether two jobs differ in their levels at most.
fn is_same_way(a: &CarryJob, b: &CarryJob) -> bool {
    a.inputs == b.inputs && a.output == b.output
}

fn set_level(relay: &Relay, job: &CarryJob) {
    let gain = match job.muted {
        true => 0.0,
        false => level_to_linear(f32::from(job.volume) / 100.0),
    };
    relay.set_level(gain, job.mono);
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
        self.carried.retain(|id, carried| {
            let mut jobs = jobs.iter();
            jobs.any(|job| job.route == *id && is_same_way(job, &carried.job))
        });
        for job in jobs {
            let known = self.carried.remove(&job.route);
            let since = known
                .as_ref()
                .map_or_else(Instant::now, |known| known.since);
            let relay = match known.map(|known| known.relay) {
                Some(Ok(relay)) => Ok(relay),
                Some(Err((problem, at))) if at.elapsed() < RETRY => Err((problem, at)),
                _ => self
                    .carry(audio, &job)
                    .map_err(|problem| (problem, Instant::now())),
            };
            if let Ok(relay) = &relay {
                set_level(relay, &job);
                relay.set_metering(watched);
            }
            let carried = Carried { job, since, relay };
            self.carried.insert(carried.job.route.clone(), carried);
        }

        (self.measured).retain(|id, (bus, ..)| buses.get(id) == Some(bus));
        for (id, bus) in buses {
            let known = self.measured.get(&id);
            if known.is_none_or(|(_, relay, at)| relay.is_none() && at.elapsed() > RETRY) {
                let device = DeviceId::new(format!("pulseaudio:{bus}.monitor"));
                let input = RelayInput::Device(DeviceSelection::Id(device));
                let relay = self.relay(vec![input], DeviceSelection::None);
                let relay = relay
                    .inspect_err(|error| log::warn!("a route has no meter: {error}"))
                    .ok();
                self.measured.insert(id, (bus, relay, Instant::now()));
            }
        }
    }

    fn relay(&self, inputs: Vec<RelayInput>, output: DeviceSelection) -> Result<Relay, String> {
        let open = self.open.as_ref().ok_or("there are no audio devices")?;
        let backend = open().map_err(|error| error.to_string())?;
        Relay::start(backend, inputs, output).map_err(|error| error.to_string())
    }

    fn carry(&self, audio: &Audio, job: &CarryJob) -> Result<Relay, String> {
        let missing = |name: &str| format!("the audio device {name} is not there");
        let input = |input: &CarryInput| {
            let device = match input {
                CarryInput::Deck(sound) => {
                    let sound = audio.open_sound(sound).map_err(|error| error.to_string())?;
                    return Ok(RelayInput::Fed(sound));
                }
                CarryInput::Program(program) => {
                    DeviceId::new(format!("wasapi-process:{}", program.to_lowercase()))
                }
                CarryInput::Device { name, side } => {
                    (audio.input_of(name, *side)).ok_or_else(|| missing(name))?
                }
            };
            Ok::<_, String>(RelayInput::Device(DeviceSelection::Id(device)))
        };
        let inputs = job.inputs.iter().map(input).collect::<Result<_, _>>()?;
        let output = (audio.output_of(&job.output)).ok_or_else(|| missing(&job.output))?;
        self.relay(inputs, DeviceSelection::Id(output))
    }

    /// What does not work, by the id of the route.
    pub(super) fn problems(&self) -> BTreeMap<String, RouteHealth> {
        let problem = |(id, carried): (&String, &Carried)| {
            let problem = match &carried.relay {
                Ok(relay) => relay.problem()?,
                Err((problem, _)) => problem.clone(),
            };
            // The devices of a route are made a moment before they can be opened.
            let health = match carried.since.elapsed() < PATIENCE {
                true => RouteHealth::Waiting("its audio devices".to_owned()),
                false => RouteHealth::Failed {
                    problem: sentence(&problem),
                    fix: None,
                },
            };
            Some((id.clone(), health))
        };
        self.carried.iter().filter_map(problem).collect()
    }

    /// The levels now.
    pub(super) fn meters(&self) -> RouteMeters {
        let measured = self.measured.iter();
        let measured = measured.filter_map(|(id, (_, relay, _))| Some((id, relay.as_ref()?)));
        let carried = self.carried.iter();
        let carried = carried.filter_map(|(id, carried)| Some((id, carried.relay.as_ref().ok()?)));
        // The output of a route has its volume in it, which a relay into it has not.
        let all = carried.chain(measured);
        all.map(|(id, relay)| (id.clone(), relay.meter())).collect()
    }
}
