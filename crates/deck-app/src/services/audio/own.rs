//! Keeps the mixer from recording its own microphone.
//!
//! The deck's microphone is the default input of the system while the mixer runs, so "the default
//! input" would be the mixer's own output. [`Guarded`] is the only way in which the engine sees the
//! audio system, and in it the deck's devices are never the default input, nor can the deck's
//! microphone be opened. It does not matter when the system changes its default, or what a
//! configuration says: "the default input" always means a real microphone here, by its identity.
//!
//! An input that is made by a program, such as a noise filter, may record the default input itself.
//! While the deck's microphone is heard in it, it cannot be opened for the microphone mix.

use super::is_named;
use crate::services::state::lock;
use deck_audio::{
    AudioError, Backend, CaptureSink, DeviceId, DeviceInfo, DeviceList, Direction, OpenStream,
    PlaybackFeed, StreamRequest,
};
use deck_core::media::AudioFormat;
use deck_routing::{DEFAULT_NAMESPACE, DeckDevice, RealMicrophone, RoutingConfig};
use std::sync::{Arc, Mutex};

/// What is known about the deck's devices, for [`Guarded`].
#[derive(Debug, Default)]
pub(super) struct OwnInputs(Mutex<Known>);

#[derive(Debug, Default)]
struct Known {
    /// The names of all of the deck's devices, inside and on the outside.
    own: Vec<String>,
    /// The internal names of both sides of its microphone, which may be an installed cable.
    microphone: Vec<String>,
    /// The microphone that the deck's stands for.
    inherited: Option<RealMicrophone>,
    /// Inputs that are recorded, but not for the microphone mix.
    apart: Vec<String>,
}

/// Whether the deck's microphone is heard in the input of this name.
pub(super) type Hears = Box<dyn Fn(&str) -> bool + Send>;

impl OwnInputs {
    /// Says which inputs no call hears, whatever is in them.
    pub fn set_apart(&self, names: Vec<String>) {
        lock(&self.0).apart = names;
    }

    pub fn set(
        &self,
        own: Vec<String>,
        microphone: Vec<String>,
        inherited: Option<RealMicrophone>,
    ) {
        let mut known = lock(&self.0);
        known.own = own;
        known.microphone = microphone;
        known.inherited = inherited;
    }

    /// The internal names of the deck's microphone, which may be an installed cable.
    pub fn microphone(&self) -> Vec<String> {
        lock(&self.0).microphone.clone()
    }

    /// Whether recording this device records the microphone mix.
    fn is_own_microphone(&self, id: &DeviceId) -> bool {
        let name = id.name();
        // "x.monitor" records what is played into "x".
        let name = name.strip_suffix(".monitor").unwrap_or(name);
        let is_made = || {
            // Known without asking anybody, for a device that an earlier run has left.
            let config = RoutingConfig::default();
            let mut specs = config.device_specs(DEFAULT_NAMESPACE).into_iter();
            specs.any(|(device, spec)| {
                let microphone = [DeckDevice::Microphone, DeckDevice::MicrophoneFeed];
                microphone.contains(&device) && spec.name == name
            })
        };
        lock(&self.0).microphone.iter().any(|own| own == name) || is_made()
    }

    /// Whether this is one of the deck's devices.
    pub fn is_own(&self, device: &DeviceInfo) -> bool {
        let prefix = RoutingConfig::default().device_specs(DEFAULT_NAMESPACE);
        let mut made = prefix
            .iter()
            .filter_map(|(_, spec)| spec.name.split('.').next());
        let start = device.id.name().split('.').next();
        made.any(|own| Some(own) == start)
            || is_named(device, &lock(&self.0).own)
            || self.is_own_microphone(&device.id)
    }
}

/// An audio system in which the deck's microphone is never the default input and cannot be recorded.
pub(super) struct Guarded {
    inner: Box<dyn Backend>,
    own: Arc<OwnInputs>,
    hears: Hears,
    /// The default input that was a real one.
    last: Option<DeviceId>,
}

impl Guarded {
    pub fn new(inner: Box<dyn Backend>, own: Arc<OwnInputs>, hears: Hears) -> Self {
        Self {
            inner,
            own,
            hears,
            last: None,
        }
    }

    /// Whether an input may be recorded.
    fn allow(&self, id: &DeviceId) -> Result<(), AudioError> {
        let why = if self.own.is_own_microphone(id) {
            "this is Rizzy Deck's own microphone, and recording it would make an echo: choose a \
             real one"
        } else if !lock(&self.own.0).apart.iter().any(|name| name == id.name())
            && (self.hears)(id.name())
        {
            "this records Rizzy Deck's own microphone, which would make an echo"
        } else {
            return Ok(());
        };
        Err(AudioError::InvalidValue(why.into()))
    }

    /// The input that "the default input" means.
    fn default_input(&mut self, devices: &DeviceList) -> Option<DeviceId> {
        let inputs = || devices.of(Direction::Input);
        let inherited = lock(&self.own.0).inherited.clone();
        if let Some(inherited) = inherited {
            let same = |device: &&DeviceInfo| device.id.name() == inherited.name;
            match inputs().find(same) {
                Some(device) if !self.own.is_own(device) => return Some(device.id.clone()),
                // It is unplugged, and the user wants no other.
                None if !inherited.is_present => return None,
                _ => {}
            }
        }
        let default = devices.default_device(Direction::Input);
        if let Some(device) = default.filter(|device| !self.own.is_own(device)) {
            self.last = Some(device.id.clone());
            return self.last.clone();
        }
        default?;
        // The deck's own. This lasts for the moment until the routing says what it stands for.
        let real = |device: &&DeviceInfo| !device.is_loopback && !self.own.is_own(device);
        let last = self.last.as_ref();
        let last = last.and_then(|id| devices.find(Direction::Input, id));
        let device = last.filter(real).or_else(|| inputs().find(real));
        device.map(|device| device.id.clone())
    }
}

impl Backend for Guarded {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        let mut devices = self.inner.devices()?;
        let default = self.default_input(&devices);
        for device in &mut devices.0 {
            if device.direction == Direction::Input {
                device.is_default = Some(&device.id) == default.as_ref();
            }
        }
        Ok(devices)
    }

    fn may_pause(&self, device: &DeviceInfo) -> bool {
        self.inner.may_pause(device)
    }

    fn is_delivering(&self, id: &DeviceId) -> bool {
        self.inner.is_delivering(id)
    }

    fn format(&mut self, id: &DeviceId, direction: Direction) -> Result<AudioFormat, AudioError> {
        self.inner.format(id, direction)
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        self.allow(id)?;
        self.inner.open_input(id, request, sink)
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        self.inner.open_output(id, request, feed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_audio::{AudioEngine, DeviceSelection, EngineConfig, SourceConfig};
    use std::time::{Duration, Instant};

    const MICROPHONE: &str = "pulseaudio:rizzy_deck.microphone";
    const FEED: &str = "pulseaudio:rizzy_deck.microphone_feed.monitor";
    const CABLE: &str = "wasapi:cable";

    /// Inputs of which one is the default, and what was opened.
    #[derive(Clone, Default)]
    struct System {
        inputs: Vec<(&'static str, bool)>,
        default: Option<&'static str>,
        opened: Arc<Mutex<Vec<String>>>,
    }

    impl Backend for System {
        fn devices(&mut self) -> Result<DeviceList, AudioError> {
            let inputs = self.inputs.iter().map(|(id, is_loopback)| DeviceInfo {
                id: DeviceId::new(*id),
                name: (*id).into(),
                direction: Direction::Input,
                is_default: self.default == Some(*id),
                is_loopback: *is_loopback,
                format: None,
            });
            Ok(DeviceList(inputs.collect()))
        }

        fn format(&mut self, _: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
            Ok(EngineConfig::default().format)
        }

        fn open_input(
            &mut self,
            id: &DeviceId,
            _: StreamRequest,
            _: CaptureSink,
        ) -> Result<OpenStream, AudioError> {
            lock(&self.opened).push(id.as_str().to_owned());
            Ok(OpenStream::new(()))
        }

        fn open_output(
            &mut self,
            id: &DeviceId,
            _: StreamRequest,
            _: PlaybackFeed,
        ) -> Result<OpenStream, AudioError> {
            Err(AudioError::DeviceNotFound(id.clone()))
        }
    }

    fn microphone(name: &str, is_present: bool) -> RealMicrophone {
        RealMicrophone {
            name: name.into(),
            label: name.into(),
            is_present,
            is_muted: false,
        }
    }

    /// The small generator that every combination is drawn with.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (self.0 >> 33) as usize % limit
        }

        fn pick<T: Clone>(&mut self, from: &[T]) -> T {
            from[self.below(from.len())].clone()
        }
    }

    /// Whatever the system has as its default, whatever the routing has said or not said yet, and
    /// whatever a channel is set to: the deck's microphone is never opened.
    #[test]
    fn no_configuration_records_the_decks_own_microphone() {
        let ids = [
            ("pulseaudio:shure", false),
            ("pulseaudio:webcam", false),
            ("pulseaudio:denoised", false),
            ("pulseaudio:speakers.monitor", true),
            (MICROPHONE, false),
            (FEED, true),
            ("pulseaudio:rizzy_deck.channel.music.monitor", true),
            (CABLE, false),
        ];
        let own = [MICROPHONE, FEED, CABLE];
        let mut random = Random(7);
        let (mut opened, mut refused) = (0, 0);
        for _ in 0..20_000 {
            let mut inputs = ids.to_vec();
            inputs.retain(|_| random.below(4) > 0);
            let default = random.pick(&ids).0;
            let is_there = |id: &str| inputs.iter().any(|(input, _)| *input == id);
            let system = System {
                default: Some(default).filter(|id| is_there(id)),
                inputs: inputs.clone(),
                opened: Arc::default(),
            };
            let inputs = Arc::new(OwnInputs::default());
            let inherited = match random.below(4) {
                0 => None,
                // Even something that is not a real microphone.
                _ => Some(microphone(
                    random.pick(&["shure", "webcam", "rizzy_deck.microphone", "gone"]),
                    random.below(2) == 0,
                )),
            };
            // The names of a cable are known from the routing, which is asked before the start.
            inputs.set(Vec::new(), vec!["cable".into()], inherited);
            // A filter records the deck or not, and is there for a call or not.
            let (is_heard, is_apart) = (random.below(2) == 0, random.below(2) == 0);
            if is_apart {
                inputs.set_apart(vec!["denoised".into()]);
            }
            let hears: Hears = Box::new(move |name| is_heard && name == "denoised");
            let mut guarded = Guarded::new(Box::new(system.clone()), inputs, hears);
            let devices = guarded.devices().unwrap();
            assert!(
                devices
                    .of(Direction::Input)
                    .filter(|d| d.is_default)
                    .count()
                    <= 1
            );
            let selection = match random.below(4) {
                0 => DeviceSelection::Default,
                1 => DeviceSelection::DefaultLoopback,
                2 => DeviceSelection::None,
                _ => DeviceSelection::Id(DeviceId::new(random.pick(&ids).0)),
            };
            let device = devices.resolve(Direction::Input, &selection).cloned();
            if selection == DeviceSelection::Default
                && let Some(device) = &device
            {
                assert!(!device.id.as_str().contains("rizzy_deck"), "{device:?}");
                assert_ne!(device.id.as_str(), CABLE);
            }
            if let Some(device) = device {
                let rejected = guarded.allow(&device.id).is_err();
                let echoes = is_heard && !is_apart && device.id.name() == "denoised";
                assert_eq!(rejected, echoes || own.contains(&device.id.as_str()));
                refused += u32::from(rejected);
                opened += u32::from(!rejected);
            }
        }
        assert!(opened > 1000 && refused > 1000, "{opened} {refused}");
    }

    #[test]
    fn the_default_input_is_the_one_the_deck_stands_for() {
        let inputs = vec![
            ("pulseaudio:webcam", false),
            ("pulseaudio:shure", false),
            (MICROPHONE, false),
        ];
        let system = |default| System {
            default: Some(default),
            inputs: inputs.clone(),
            opened: Arc::default(),
        };
        let own = Arc::new(OwnInputs::default());
        let system_now = Box::new(system("pulseaudio:shure"));
        let mut guarded = Guarded::new(system_now, own.clone(), Box::new(|_| false));
        let default = |guarded: &mut Guarded| {
            let devices = guarded.devices().unwrap();
            let device = devices.default_device(Direction::Input);
            device.map(|device| device.id.name().to_owned())
        };
        assert_eq!(default(&mut guarded).as_deref(), Some("shure"));
        // The deck's becomes the default, and nobody has said yet what it stands for.
        guarded.inner = Box::new(system(MICROPHONE));
        assert_eq!(default(&mut guarded).as_deref(), Some("shure"));
        let inherit = |microphone| own.set(Vec::new(), Vec::new(), Some(microphone));
        inherit(microphone("webcam", true));
        assert_eq!(default(&mut guarded).as_deref(), Some("webcam"));
        // The user keeps to one that is unplugged.
        inherit(microphone("headset", false));
        assert_eq!(default(&mut guarded), None);
    }

    /// The same through the engine, with a channel that follows the default input.
    #[test]
    fn the_engine_opens_the_real_microphone() {
        let system = System {
            default: Some(MICROPHONE),
            inputs: vec![(MICROPHONE, false), ("pulseaudio:shure", false)],
            opened: Arc::default(),
        };
        let guarded = Guarded::new(
            Box::new(system.clone()),
            Arc::default(),
            Box::new(|_| false),
        );
        let engine = AudioEngine::start_with(EngineConfig::default(), Box::new(guarded)).unwrap();
        let mixer = engine.handle();
        for source in [
            SourceConfig::default_input(),
            SourceConfig::Device {
                device: DeviceSelection::Id(DeviceId::new(MICROPHONE)),
            },
        ] {
            let channel = deck_audio::ChannelConfig::new("x", source);
            mixer.add_channel(channel).unwrap();
        }
        let until = Instant::now() + Duration::from_secs(5);
        while lock(&system.opened).is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*lock(&system.opened), ["pulseaudio:shure"]);
    }
}
