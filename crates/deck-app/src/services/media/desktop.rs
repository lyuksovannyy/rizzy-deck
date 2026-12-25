//! The sound of the computer itself: everything that plays on the output the user hears.
//!
//! It is taken where the sound system gives out what an output plays, as the monitors of PipeWire
//! and PulseAudio do. The mixer plays there as well, so the soundpad and applications in its monitor
//! mix are in it. It has a small engine of its own, and works while the mixer is off.

use super::{Inner, MediaError};
use crate::services::state::{ServiceError, ServiceId, lock};
use deck_audio::{
    AudioEngine, AudioEvent, Backend, ChannelConfig, ChannelId, DeviceId, DeviceInfo, DeviceList,
    DeviceSelection, Direction, EngineConfig, MixerConfig, MixerHandle, SourceConfig, TapPoint,
};
use deck_core::flume::{self, Sender};
use deck_core::media::{AudioRx, SourceId, SourceInfo, SourceKind};
use deck_routing::{DEFAULT_NAMESPACE, RoutingConfig};
use std::time::{Duration, Instant};

/// The id of this source.
const ID: &str = "desktop:sound";
/// How long the sound system may take to list its devices.
const LISTED_WITHIN: Duration = Duration::from_secs(3);

/// Whether this system can have it. On Windows the mixer has a channel for it instead, which leaves
/// this program out, and macOS records no outputs without a driver.
pub(super) const fn is_offered() -> bool {
    cfg!(target_os = "linux")
}

pub(super) fn is_desktop(id: &SourceId) -> bool {
    id.as_str() == ID
}

pub(super) fn info() -> SourceInfo {
    SourceInfo::new(ID, SourceKind::SystemAudio, "Desktop Sound")
        .with_detail("Everything you hear, with the soundpad")
}

/// The source while it is open.
pub(super) struct Desktop {
    pub chunks: AudioRx,
    /// Ends the engine.
    pub guard: Sender<()>,
}

/// Starts it for the services.
pub(super) fn open(inner: &Inner) -> Result<Desktop, MediaError> {
    let system = lock(&inner.sound_system).clone();
    let backend = system.ok_or(ServiceError::Off(ServiceId::Audio))?()?;
    let (audio, settings) = (inner.audio.clone(), inner.settings.clone());
    let heard = move |devices: &DeviceList| {
        let own = settings
            .get::<RoutingConfig>()
            .device_specs(DEFAULT_NAMESPACE);
        let is_own = |device: &DeviceInfo| {
            own.iter()
                .any(|(_, spec)| device.id.name() == spec.name || device.name == spec.description)
        };
        let monitor = audio.config().map(|config| config.monitor.device);
        heard_output(devices, is_own, &monitor.unwrap_or_default()).cloned()
    };
    start(backend, heard)
}

/// The output the user hears: the default one. If that is one of the deck's own, whose sound goes
/// through the mixer, it is the one the monitor mix plays on.
fn heard_output<'a>(
    devices: &'a DeviceList,
    is_own: impl Fn(&DeviceInfo) -> bool,
    monitor: &DeviceSelection,
) -> Option<&'a DeviceInfo> {
    let default = devices.default_device(Direction::Output);
    default
        .filter(|device| !is_own(device))
        .or_else(|| devices.resolve(Direction::Output, monitor))
        .filter(|device| !is_own(device))
}

/// The input that records what an output plays.
fn recording_of(output: &DeviceInfo, devices: &DeviceList) -> Option<DeviceId> {
    let monitor = format!("{}.monitor", output.id);
    let mut inputs = devices.of(Direction::Input).filter(|d| d.is_loopback);
    let found = inputs.find(|d| d.id == output.id || d.id.as_str() == monitor);
    found.map(|device| device.id.clone())
}

fn start(
    backend: Box<dyn Backend>,
    heard: impl Fn(&DeviceList) -> Option<DeviceInfo> + Send + 'static,
) -> Result<Desktop, MediaError> {
    let failed = |error: deck_audio::AudioError| MediaError::Failed(error.to_string());
    let engine = AudioEngine::start_with(EngineConfig::default(), backend).map_err(failed)?;
    let mixer = engine.handle();
    let events = mixer.subscribe();
    let mut config = MixerConfig::default();
    config.monitor.device = DeviceSelection::None;
    config.stream.device = DeviceSelection::None;
    mixer.apply_config(config).map_err(failed)?;
    let channel = ChannelConfig::new("Desktop", SourceConfig::None);
    let channel = mixer.add_channel(channel).map_err(failed)?;

    let until = Instant::now() + LISTED_WITHIN;
    let mut playing = loop {
        let devices = mixer.devices();
        let output = heard(&devices);
        if let Some(input) = output.as_ref().and_then(|o| recording_of(o, &devices)) {
            listen(&mixer, channel, &input).map_err(failed)?;
            break input;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(MediaError::Failed(match output {
                Some(output) => format!(
                    "The sound system does not give out what \"{}\" plays. That takes PipeWire or \
                     PulseAudio.",
                    output.name
                ),
                None => "There is no output whose sound could be recorded.".to_owned(),
            }));
        }
        let _ = events.recv_timeout(left);
    };
    let tap = mixer.tap(TapPoint::ChannelPreFader(channel));
    let chunks = tap.map_err(failed)?.into_receiver();

    let (guard, ended) = flume::bounded::<()>(0);
    let follow = move || {
        // Goes with this thread, which ends when the source is closed or the engine broke.
        let _engine = engine;
        enum Next {
            Devices,
            Other,
            End,
        }
        loop {
            let next = flume::Selector::new()
                .recv(&ended, |_| Next::End)
                .recv(&events, |event| match event {
                    Ok(AudioEvent::DevicesChanged(_) | AudioEvent::DefaultChanged { .. }) => {
                        Next::Devices
                    }
                    Ok(AudioEvent::EngineFailed) | Err(_) => Next::End,
                    Ok(_) => Next::Other,
                })
                .wait();
            match next {
                Next::End => return,
                Next::Other => {}
                Next::Devices => {
                    let devices = mixer.devices();
                    // Without an output there is nothing to hear until there is one again.
                    let output = heard(&devices);
                    let input = output.and_then(|output| recording_of(&output, &devices));
                    if let Some(input) = input.filter(|input| *input != playing) {
                        if let Err(error) = listen(&mixer, channel, &input) {
                            log::warn!("the sound of the desktop stays at {playing}: {error}");
                            continue;
                        }
                        log::info!("the sound of the desktop comes from {input} now");
                        playing = input;
                    }
                }
            }
        }
    };
    let spawned = std::thread::Builder::new()
        .name("desktop sound".into())
        .spawn(follow);
    spawned.map_err(|error| MediaError::Failed(error.to_string()))?;
    Ok(Desktop { chunks, guard })
}

fn listen(
    mixer: &MixerHandle,
    channel: ChannelId,
    input: &DeviceId,
) -> Result<(), deck_audio::AudioError> {
    let device = DeviceSelection::Id(input.clone());
    mixer.set_source(channel, SourceConfig::Device { device })
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_audio::{AudioError, CaptureSink, OpenStream, PlaybackFeed, StreamRequest};
    use deck_core::media::AudioFormat;
    use std::sync::{Arc, Mutex};

    fn device(id: &str, direction: Direction, is_default: bool) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId::new(format!("pulseaudio:{id}")),
            name: id.to_uppercase(),
            direction,
            is_default,
            is_loopback: id.ends_with(".monitor"),
            format: None,
        }
    }

    /// Two outputs with their monitors, and the output of the deck that applications play into.
    fn devices(default: &str) -> DeviceList {
        let outputs = ["speakers", "headphones", "deck"];
        let outputs = outputs.map(|id| device(id, Direction::Output, id == default));
        let inputs = [
            "mic",
            "speakers.monitor",
            "headphones.monitor",
            "deck.monitor",
        ];
        let inputs = inputs.map(|id| device(id, Direction::Input, id == "mic"));
        DeviceList(outputs.into_iter().chain(inputs).collect())
    }

    fn is_own(device: &DeviceInfo) -> bool {
        device.name == "DECK"
    }

    #[test]
    fn it_is_what_the_user_hears() {
        let recorded = |default: &str, monitor: DeviceSelection| {
            let devices = devices(default);
            let output = heard_output(&devices, is_own, &monitor)?;
            Some(recording_of(output, &devices)?.name().to_owned())
        };
        let id = |id: &str| DeviceSelection::Id(DeviceId::new(format!("pulseaudio:{id}")));
        let default = || DeviceSelection::Default;
        assert_eq!(recorded("speakers", default()).unwrap(), "speakers.monitor");
        // The mixer plays elsewhere, but everything else does not.
        let elsewhere = recorded("speakers", id("headphones"));
        assert_eq!(elsewhere.unwrap(), "speakers.monitor");
        // Everything goes through the mixer. Its own output would leave out the soundpad.
        let routed = recorded("deck", id("headphones"));
        assert_eq!(routed.unwrap(), "headphones.monitor");
        assert_eq!(recorded("deck", default()), None);
        assert_eq!(recorded("deck", id("deck")), None);
        assert_eq!(recorded("nothing", default()), None);
    }

    #[test]
    fn an_output_nothing_records_is_no_source() {
        let mut devices = devices("speakers");
        devices.0.retain(|device| !device.is_loopback);
        let output = heard_output(&devices, is_own, &DeviceSelection::Default);
        assert_eq!(recording_of(output.unwrap(), &devices), None);
    }

    /// The default output can be changed, and every input has a sound of its own level.
    struct Fake(Arc<Mutex<&'static str>>);

    impl Backend for Fake {
        fn devices(&mut self) -> Result<DeviceList, AudioError> {
            Ok(devices(&self.0.lock().unwrap()))
        }

        fn format(&mut self, _: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
            Ok(AudioFormat::STEREO_48K)
        }

        fn open_input(
            &mut self,
            id: &DeviceId,
            _: StreamRequest,
            mut sink: CaptureSink,
        ) -> Result<OpenStream, AudioError> {
            let level = match id.name() {
                "speakers.monitor" => 0.25,
                "headphones.monitor" => 0.5,
                other => panic!("{other} was recorded"),
            };
            let (alive, ended) = flume::bounded::<()>(0);
            std::thread::spawn(move || {
                let block = Duration::from_millis(10);
                let begun = Instant::now();
                while ended.recv_timeout(block) == Err(flume::RecvTimeoutError::Timeout) {
                    sink.write(&[level; 960], begun.elapsed(), block, |sample: f32| sample);
                }
            });
            Ok(OpenStream::new(alive))
        }

        fn open_output(
            &mut self,
            id: &DeviceId,
            _: StreamRequest,
            _: PlaybackFeed,
        ) -> Result<OpenStream, AudioError> {
            panic!("something played on {id}")
        }
    }

    /// Listens to the default output for a second. Plays and keeps nothing.
    #[test]
    #[ignore = "needs a sound server with an output"]
    fn the_real_output_gives_its_sound() {
        let heard = |devices: &DeviceList| {
            heard_output(devices, |_| false, &DeviceSelection::Default).cloned()
        };
        let desktop = start(Box::new(deck_audio::CpalBackend::new()), heard).unwrap();
        let mut length = Duration::ZERO;
        while length < Duration::from_secs(1) {
            let chunk = desktop
                .chunks
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            let frames = chunk.samples().len() / usize::from(chunk.format().channels.max(1));
            length += Duration::from_secs(1) * frames as u32 / chunk.format().sample_rate;
        }
    }

    #[test]
    fn it_follows_the_output() {
        let default = Arc::new(Mutex::new("speakers"));
        let heard = |devices: &DeviceList| {
            heard_output(devices, is_own, &DeviceSelection::Default).cloned()
        };
        let desktop = start(Box::new(Fake(default.clone())), heard).unwrap();
        let wait_for = |level: f32| {
            let until = Instant::now() + Duration::from_secs(20);
            loop {
                let chunk = desktop.chunks.recv_timeout(Duration::from_secs(5)).unwrap();
                let samples = chunk.samples();
                if samples.iter().all(|sample| (sample - level).abs() < 0.01) {
                    return;
                }
                assert!(Instant::now() < until, "still {samples:?}");
            }
        };
        wait_for(0.25);
        *default.lock().unwrap() = "headphones";
        wait_for(0.5);
        // Closing it ends the engine, and with it the sound.
        drop(desktop.guard);
        let until = Instant::now() + Duration::from_secs(5);
        while desktop.chunks.recv_timeout(Duration::from_secs(1))
            != Err(flume::RecvTimeoutError::Disconnected)
        {
            assert!(Instant::now() < until, "it goes on");
        }
    }
}
