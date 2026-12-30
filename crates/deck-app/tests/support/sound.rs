//! Audio devices that exist only in this process, for the tests and the screenshots of the mixer.
#![allow(dead_code, reason = "each user needs a part of it")]

use deck_audio::{
    AudioError, Backend, CaptureSink, DeviceId, DeviceInfo, DeviceList, DeviceSelection, Direction,
    MixId, OpenStream, PlaybackFeed, SourceConfig, StreamRequest,
};
use deck_core::flume;
use deck_core::media::AudioFormat;
use rizzy_deck::services::{ServiceError, ServiceId, Services};
use std::time::{Duration, Instant};

/// The outputs that exist, and how loud the applications in them are.
const CHANNELS: [(&str, &str, f32); 5] = [
    ("game", "Game", 0.5),
    ("music", "Music", 0.9),
    ("browser", "Browser", 0.25),
    ("voice_chat", "Voice Chat", 0.4),
    ("system", "System", 0.0),
];
/// How the names of the deck's own devices start.
const NAMESPACE: &str = "rizzy_deck";
const BLOCK: Duration = Duration::from_millis(10);

/// The input that hears what plays in the output `name`, as each system calls it: a monitor of PulseAudio on
/// Linux, and elsewhere something whose id ends with the name.
fn heard_in(name: &str) -> DeviceId {
    DeviceId::new(match cfg!(target_os = "linux") {
        true => format!("pulseaudio:{name}.monitor"),
        false => format!("test:tap/{name}"),
    })
}

/// A microphone, an interface and two outputs. The inputs produce a tone that rises and falls.
#[derive(Default)]
pub struct FakeAudio;

fn device(id: &str, name: &str, direction: Direction, is_default: bool) -> DeviceInfo {
    DeviceInfo {
        id: DeviceId::new(format!("test:{id}")),
        name: name.into(),
        direction,
        is_default,
        is_loopback: false,
        format: None,
    }
}

/// Calls `tick` every ten milliseconds until the stream is dropped.
fn run(mut tick: impl FnMut(Duration) + Send + 'static) -> OpenStream {
    let (alive, ended) = flume::bounded::<()>(0);
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut blocks = 0;
        while !matches!(ended.try_recv(), Err(flume::TryRecvError::Disconnected)) {
            blocks += 1;
            tick(start.elapsed());
            std::thread::sleep((BLOCK * blocks).saturating_sub(start.elapsed()));
        }
    });
    OpenStream::new(alive)
}

impl Backend for FakeAudio {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        let mut devices = vec![
            device("shure", "Shure MV7", Direction::Input, true),
            device("line", "Scarlett 2i2 Line In", Direction::Input, false),
            device("headphones", "Headphones", Direction::Output, true),
            device("speakers", "Desk Speakers", Direction::Output, false),
            DeviceInfo {
                id: DeviceId::new(format!("pulseaudio:{NAMESPACE}.microphone_feed")),
                name: "Rizzy Deck Microphone Feed".into(),
                ..device("", "", Direction::Output, false)
            },
            DeviceInfo {
                id: DeviceId::new(format!("pulseaudio:{NAMESPACE}.stream")),
                name: "Rizzy Deck Stream".into(),
                ..device("", "", Direction::Output, false)
            },
            DeviceInfo {
                id: DeviceId::new(format!("pulseaudio:{NAMESPACE}.microphone")),
                name: "Rizzy Deck Microphone".into(),
                ..device("", "", Direction::Input, false)
            },
            DeviceInfo {
                is_loopback: true,
                ..device(
                    "headphones",
                    "Monitor of Headphones",
                    Direction::Input,
                    false,
                )
            },
        ];
        // What applications play into the channels comes back from these.
        devices.extend(CHANNELS.map(|(id, name, _)| DeviceInfo {
            id: heard_in(&format!("{NAMESPACE}.channel.{id}")),
            name: format!("Monitor of Rizzy Deck: {name}"),
            is_loopback: true,
            ..device("", "", Direction::Input, false)
        }));
        if cfg!(not(target_os = "linux")) {
            // One for everything that plays.
            devices.push(DeviceInfo {
                id: DeviceId::new(deck_audio::DESKTOP_SOUND),
                name: "Desktop".into(),
                is_loopback: true,
                ..device("", "", Direction::Input, false)
            });
        }
        Ok(DeviceList(devices))
    }

    fn format(&mut self, _: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
        Ok(AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        })
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        mut sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        let rate = request.format.sample_rate as f32;
        let frames = (rate * BLOCK.as_secs_f32()) as usize;
        let channel = CHANNELS
            .iter()
            .position(|(channel, ..)| id.as_str().contains(&format!(".channel.{channel}")));
        let loudness = channel.map_or(1.0, |index| CHANNELS[index].2);
        let slow = 1.3 + channel.unwrap_or_default() as f32 * 0.4;
        let mut time = 0usize;
        let mut block = Vec::with_capacity(frames * 2);
        Ok(run(move |now| {
            block.clear();
            for _ in 0..frames {
                let t = time as f32 / rate;
                let level = 0.12 + 0.3 * (t * slow).sin().abs();
                // Something like a voice: a few harmonics.
                let sample = (1..=12).map(|n| {
                    let n = n as f32;
                    (t * 180.0 * n * std::f32::consts::TAU).sin() / n
                });
                let sample = sample.sum::<f32>() * level * loudness * 0.6;
                block.extend([sample, sample * 0.9]);
                time += 1;
            }
            sink.write(&block, now, BLOCK, |sample| sample);
        }))
    }

    fn open_output(
        &mut self,
        _: &DeviceId,
        request: StreamRequest,
        mut feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        let frames = (request.format.sample_rate as f32 * BLOCK.as_secs_f32()) as usize;
        let mut block = vec![0.0; frames * usize::from(request.format.channels)];
        Ok(run(move |now| feed.fill(&mut block, now, BLOCK)))
    }
}

/// The same devices with those of some routes, which on a real computer appear with them: an output
/// that a route is made of, and the input with what plays there.
#[derive(Default)]
pub struct RoutesAudio(FakeAudio);

/// The routes, by the names of their devices, whose outputs [`RoutesAudio`] has.
const ROUTES: [&str; 5] = [
    "celeste_to_discord",
    "soundboard_to_discord",
    "firefox_to_desk_speakers",
    "shure_mv7_to_podcast_microphone",
    "spotify_to_podcast_microphone",
];

impl Backend for RoutesAudio {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        let mut devices = self.0.devices()?;
        // The output that `FakeSound` has.
        devices.0.push(DeviceInfo {
            id: DeviceId::new("pulseaudio:test.speakers"),
            ..device("", "Test Speakers", Direction::Output, false)
        });
        // With the second output, which a route has while there are effects.
        let outputs = ROUTES
            .iter()
            .flat_map(|route| [(*route).to_owned(), format!("{route}.effects")]);
        for route in outputs {
            let node = format!("{NAMESPACE}.route.{route}");
            devices.0.push(DeviceInfo {
                id: DeviceId::new(format!("pulseaudio:{node}")),
                name: format!("Rizzy Deck Route: {route}"),
                ..device("", "", Direction::Output, false)
            });
            devices.0.push(DeviceInfo {
                id: heard_in(&node),
                name: format!("Monitor of Rizzy Deck Route: {route}"),
                is_loopback: true,
                ..device("", "", Direction::Input, false)
            });
        }
        Ok(devices)
    }

    fn format(&mut self, id: &DeviceId, side: Direction) -> Result<AudioFormat, AudioError> {
        self.0.format(id, side)
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        self.0.open_input(id, request, sink)
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        self.0.open_output(id, request, feed)
    }
}

/// What a computer without a sound system says.
pub fn no_audio() -> ServiceError {
    ServiceError::unavailable(ServiceId::Audio, "PipeWire does not answer")
        .with_fix("Start it with: systemctl --user start pipewire wireplumber")
}

/// Gives the mixer some life: levels, mutes, colors, and tones in the channels of the
/// applications, which have no device here.
pub fn fill_mixer(services: &Services) -> Result<(), Box<dyn std::error::Error>> {
    use deck_core::accent::Accent;
    let until = Instant::now() + Duration::from_secs(10);
    // The service adds its channels a moment after the start.
    let mixer = loop {
        let mixer = services.audio.mixer()?;
        if mixer.config().channels.len() >= 8 {
            break mixer;
        }
        if Instant::now() > until {
            return Err("the channels did not appear".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let channels = mixer.config().channels;
    let find = |name: &str| {
        let channel = channels.iter().find(|channel| channel.name == name);
        channel
            .map(|channel| channel.id)
            .ok_or(format!("no {name}"))
    };
    let device = DeviceSelection::Id(DeviceId::new("test:speakers"));
    mixer.select_output(MixId::Stream, device)?;
    for (name, monitor, stream, color) in [
        ("Microphone", 0.0, 0.0, None),
        ("Game", -8.0, -14.5, Some(Accent::Orange)),
        ("Music", -18.0, -24.0, Some(Accent::Pink)),
        ("Browser", -6.0, -12.0, Some(Accent::Blue)),
        ("Voice Chat", 0.0, -3.0, Some(Accent::Purple)),
    ] {
        let id = find(name)?;
        mixer.set_fader(id, MixId::Monitor, monitor)?;
        mixer.set_fader(id, MixId::Stream, stream)?;
        mixer.set_color(id, color.map(|color| color.color(true)))?;
    }
    mixer.set_send_muted(find("Browser")?, MixId::Stream, true)?;
    mixer.set_linked(find("Music")?, true)?;
    mixer.set_solo(find("Game")?, false)?;
    Ok(())
}

/// Lets a channel sound without a device.
pub fn tone(frequency: f64, level_db: f32) -> SourceConfig {
    SourceConfig::Tone {
        frequency,
        level_db,
    }
}
