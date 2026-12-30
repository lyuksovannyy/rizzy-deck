//! Listening to a source for recognizing a song: which devices are opened and closed for it, what it says when
//! there is no sound, and that the mixer and the media players go on. The sound is made here, and nobody is
//! asked for a song.
//!
//! The ignored tests need PipeWire's programs and a session of their own:
//!
//! ```sh
//! crates/deck-routing/tests/private-pipewire.sh \
//!     cargo test -p rizzy-deck --test listen -- --ignored --test-threads 1
//! ```

use deck_audio::{
    AudioError, Backend, CaptureSink, ChannelConfig, DeviceId, DeviceInfo, DeviceList,
    DeviceSelection, Direction, Endpoint, MixId, OpenStream, PlaybackFeed, SourceConfig,
    StreamRequest, StreamState,
};
use deck_core::flume;
use deck_core::media::{AudioFormat, SourceInfo, SourceKind};
use deck_songs::service::QUESTION_VERSION;
use deck_songs::{
    Access, Answer, Event, Limits, Outcome, Recognizer, Sample, Song, SongSettings, Sound,
    SoundError, SoundStatus, WHAT_I_HEAR, fake,
};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{Audio, AudioSettings, Backends, tap_id};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const SPEAKERS: &str = "test:speakers";
const HEADPHONES: &str = "test:headphones";
const MICROPHONE: &str = "test:microphone";
const BLOCK: Duration = Duration::from_millis(10);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[track_caller]
fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A computer with two outputs, whose sound can be recorded, and a microphone.
#[derive(Default)]
struct World {
    /// How many systems were made. The first is that of the mixer, if it runs.
    systems: usize,
    /// The streams that are open: whose they are, the device, and whether it records.
    open: Vec<(usize, String, bool)>,
    /// Everything that was ever opened.
    opened: Vec<(usize, String, bool)>,
    missing: Vec<&'static str>,
    /// Nothing can be recorded, for this reason.
    refuses: Option<fn() -> AudioError>,
    /// No sound of an output can be recorded.
    is_deaf: bool,
    is_silent: bool,
}

#[derive(Clone, Default)]
struct Computer(Arc<Mutex<World>>);

struct System {
    world: Arc<Mutex<World>>,
    number: usize,
}

struct Open(Arc<Mutex<World>>, (usize, String, bool));

impl Drop for Open {
    fn drop(&mut self) {
        let mut world = lock(&self.0);
        let place = world.open.iter().position(|open| *open == self.1);
        world.open.remove(place.unwrap());
    }
}

impl Computer {
    fn system(&self) -> System {
        let mut world = lock(&self.0);
        world.systems += 1;
        System {
            world: self.0.clone(),
            number: world.systems,
        }
    }

    /// What everybody but the mixer has opened since the start.
    fn opened_apart(&self) -> Vec<(String, bool)> {
        let world = lock(&self.0);
        let apart = world.opened.iter().filter(|(number, ..)| *number > 1);
        apart.map(|(_, id, input)| (id.clone(), *input)).collect()
    }

    fn open_now(&self) -> Vec<(usize, String, bool)> {
        lock(&self.0).open.clone()
    }

    fn start(&self, folder: &Path, with_mixer: bool) -> Headless {
        let mut app = Headless::prepare(folder).unwrap();
        let settings = &app.services.settings;
        settings.register::<AudioSettings>();
        settings
            .update::<AudioSettings>(|audio| audio.enabled = with_mixer)
            .unwrap();
        let this = self.clone();
        let backends = Backends {
            audio: Some(Arc::new(move || Ok(Box::new(this.system())))),
            ..app.backends()
        };
        app.run(backends).unwrap();
        app
    }
}

impl System {
    fn begin(&self, id: &DeviceId, is_input: bool) -> Open {
        let stream = (self.number, id.as_str().to_owned(), is_input);
        let mut world = lock(&self.world);
        world.open.push(stream.clone());
        world.opened.push(stream.clone());
        Open(self.world.clone(), stream)
    }
}

/// Calls `tick` every ten milliseconds until the stream is dropped.
fn run(open: Open, mut tick: impl FnMut(Duration) + Send + 'static) -> OpenStream {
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
    OpenStream::new((alive, open))
}

impl Backend for System {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        let world = lock(&self.world);
        let device = |id: &str, name: &str, direction, is_default, is_loopback| DeviceInfo {
            id: DeviceId::new(id),
            name: name.into(),
            direction,
            is_default,
            is_loopback,
            format: None,
        };
        let (input, output) = (Direction::Input, Direction::Output);
        let mut devices = vec![
            device(MICROPHONE, "Microphone", input, true, false),
            device(SPEAKERS, "Speakers", output, true, false),
            device(HEADPHONES, "Headphones", output, false, false),
            // An earlier run left it.
            device(
                "pulseaudio:rizzy_deck.microphone",
                "Rizzy Deck Microphone",
                input,
                false,
                false,
            ),
        ];
        if !world.is_deaf {
            devices.extend([
                device(SPEAKERS, "Sound of Speakers", input, false, true),
                device(HEADPHONES, "Sound of Headphones", input, false, true),
                // What "What I hear" is on macOS.
                device(deck_audio::DESKTOP_SOUND, "Sound", input, false, true),
            ]);
        }
        devices.retain(|device| !world.missing.contains(&device.id.as_str()));
        Ok(DeviceList(devices))
    }

    fn format(&mut self, _: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
        Ok(AudioFormat::new(16_000, 1))
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        mut sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        if let Some(refuses) = lock(&self.world).refuses {
            return Err(refuses());
        }
        let frames = request.format.frames_in(BLOCK);
        let sound = match lock(&self.world).is_silent {
            true => vec![0.0; frames],
            false => fake::music(Duration::from_secs(20)),
        };
        let mut block = 0;
        Ok(run(self.begin(id, true), move |now| {
            let start = block * frames % sound.len();
            sink.write(&sound[start..start + frames], now, BLOCK, |sample| sample);
            block += 1;
        }))
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        mut feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        let samples = request.format.frames_in(BLOCK) * usize::from(request.format.channels);
        let mut block = vec![0.0; samples];
        Ok(run(self.begin(id, false), move |now| {
            feed.fill(&mut block, now, BLOCK);
        }))
    }
}

/// Collects what comes from each tap for a time.
fn listen(sound: &mut dyn Sound, time: Duration) -> Vec<Sample> {
    let mut samples = vec![Sample::new(); sound.taps().len()];
    let end = Instant::now() + time;
    while Instant::now() < end {
        for (tap, sample) in sound.taps().iter().zip(&mut samples) {
            tap.try_iter().for_each(|chunk| sample.push(&chunk));
        }
        std::thread::sleep(BLOCK);
    }
    samples
}

#[track_caller]
fn open(audio: &Audio, source: &str) -> Box<dyn Sound> {
    let mut sound = audio.open_listener(source).unwrap();
    eventually("the opening", || sound.status() == SoundStatus::Open);
    sound
}

/// What [`Sound::status`] fails with.
#[track_caller]
fn failure(sound: &mut dyn Sound) -> SoundError {
    let mut error = None;
    eventually("the failure", || match sound.status() {
        SoundStatus::Failed(failed) => {
            error = Some(failed);
            true
        }
        _ => false,
    });
    error.unwrap()
}

fn what_plays() -> String {
    match cfg!(target_os = "macos") {
        true => deck_audio::DESKTOP_SOUND.into(),
        false => SPEAKERS.into(),
    }
}

fn input(id: &str) -> String {
    format!("mixer:input:{id}")
}

#[test]
fn what_plays_is_heard_with_the_mixer_off_and_no_output_is_opened() {
    let (computer, folder) = (Computer::default(), tempfile::tempdir().unwrap());
    let app = computer.start(folder.path(), false);
    let audio = &app.services.audio;
    assert!(audio.mixer().is_err());
    assert_eq!(lock(&computer.0).systems, 0, "nothing before it is asked");

    // Only a list, which opens nothing.
    let sources = audio.listen_sources();
    let expected = SourceInfo::new(input(MICROPHONE), SourceKind::Microphone, "Microphone");
    assert_eq!(sources, [expected.with_detail("Input")]);
    assert_eq!(computer.opened_apart(), []);
    lock(&computer.0).systems = 1;

    let mut sound = open(audio, WHAT_I_HEAR);
    let samples = listen(sound.as_mut(), Duration::from_secs(1));
    assert_eq!(samples.len(), 1);
    assert!(samples[0].duration() > Duration::from_millis(500));
    assert!(samples[0].level() > -30.0, "{} dB", samples[0].level());
    drop(sound);
    assert_eq!(computer.open_now(), [], "it closes with the listener");

    drop(open(audio, &input(MICROPHONE)));
    let opened = [(what_plays(), true), (MICROPHONE.into(), true)];
    assert_eq!(computer.opened_apart(), opened, "and never an output");

    let Err(error) = audio.open_listener("mixer:monitor") else {
        panic!("there is no mixer");
    };
    assert!(matches!(&error, SoundError::Gone(text) if text.contains("mixer")));
    app.services.shutdown();
    assert!(matches!(
        audio.open_listener(WHAT_I_HEAR),
        Err(SoundError::Device(_))
    ));
}

#[test]
fn the_mixer_goes_on_and_its_mix_counts_if_it_plays_elsewhere() {
    let (computer, folder) = (Computer::default(), tempfile::tempdir().unwrap());
    let app = computer.start(folder.path(), true);
    let audio = &app.services.audio;
    let mixer = audio.mixer().unwrap();
    let plays_on = |id: &str| {
        eventually("the output", || {
            let status = mixer.stream_status(Endpoint::Mix(MixId::Monitor));
            matches!(status.state, StreamState::Running { device, .. } if device.as_str() == id)
        });
    };
    // The default output. It is not chosen by its name, as it would be opened again for that.
    plays_on(SPEAKERS);
    let source = SourceConfig::Device {
        device: DeviceSelection::Id(DeviceId::new(MICROPHONE)),
    };
    let voice = mixer.add_channel(ChannelConfig::new("Voice", source));
    let voice = voice.unwrap();
    // A microphone is not heard by the user otherwise.
    mixer.set_hear_in_monitor(voice, true).unwrap();
    let of_mixer = || {
        let mut open = computer.open_now();
        open.retain(|(number, ..)| *number == 1);
        open.sort();
        open
    };
    let is_running = |id| {
        let state = mixer.stream_status(Endpoint::Channel(id)).state;
        matches!(state, StreamState::Running { .. })
    };
    // The levels keep it open, as a page does that shows them.
    let _meters = audio.subscribe_meters();
    // Also the channel that every new mixer has. Those of applications wait for devices that are not here.
    let channels = mixer.config().channels.into_iter();
    let recording = channels.filter(|c| c.id == voice || c.source == SourceConfig::default_input());
    let recording: Vec<_> = recording.map(|channel| channel.id).collect();
    eventually("the channels", || {
        recording.iter().all(|id| is_running(*id))
    });
    let (before, config) = (of_mixer(), mixer.config());
    let opened = lock(&computer.0).opened.len();

    // On macOS the sound of the others is without the mixer, wherever that plays.
    let on_default = 1 + usize::from(cfg!(target_os = "macos"));
    let sound = open(audio, WHAT_I_HEAR);
    assert_eq!(sound.taps().len(), on_default);
    drop(sound);
    // The channel has the microphone open, and so has the listener.
    let mut sound = open(audio, &input(MICROPHONE));
    assert!(
        !listen(sound.as_mut(), Duration::from_millis(500))[0]
            .duration()
            .is_zero()
    );
    drop(sound);
    let mut sound = open(audio, tap_id(voice).as_str());
    assert!(
        !listen(sound.as_mut(), Duration::from_millis(500))[0]
            .duration()
            .is_zero()
    );
    assert_eq!(of_mixer(), before);
    assert_eq!(mixer.config(), config);
    let new = lock(&computer.0).opened.len() - opened;
    assert_eq!(new, 2, "nothing of the mixer was opened again");
    drop(sound);

    let device = DeviceSelection::Id(DeviceId::new(HEADPHONES));
    mixer.select_output(MixId::Monitor, device).unwrap();
    plays_on(HEADPHONES);
    let mut sound = open(audio, WHAT_I_HEAR);
    let samples = listen(sound.as_mut(), Duration::from_secs(1));
    assert_eq!(samples.len(), 2, "the speakers and what the mixer plays");
    assert!(samples.iter().all(|sample| !sample.duration().is_zero()));
    // The end of the mixer is not the end of the speakers.
    let settings = &app.services.settings;
    settings
        .update::<AudioSettings>(|audio| audio.enabled = false)
        .unwrap();
    eventually("the end of the mixer", || audio.mixer().is_err());
    assert_eq!(sound.status(), SoundStatus::Open);
    assert!(
        !listen(sound.as_mut(), Duration::from_millis(500))[0]
            .duration()
            .is_zero()
    );
    drop(sound);
    assert_eq!(computer.open_now(), []);
}

#[test]
fn channels_are_offered_but_not_the_routes_and_the_desktop() {
    let (computer, folder) = (Computer::default(), tempfile::tempdir().unwrap());
    let app = computer.start(folder.path(), true);
    let audio = &app.services.audio;
    let mixer = audio.mixer().unwrap();
    let add = |name: &str, source| mixer.add_channel(ChannelConfig::new(name, source)).unwrap();
    let routes = add("App Router", SourceConfig::push(deck_audio::ROUTES_KEY));
    let tone = SourceConfig::Tone {
        frequency: 440.0,
        level_db: -20.0,
    };
    let tone = add("Tone", tone);
    let missing = SourceConfig::Device {
        device: DeviceSelection::Id(DeviceId::new("test:missing")),
    };
    let missing = add("Missing", missing);
    eventually("the devices", || !mixer.devices().0.is_empty());

    let sources = audio.listen_sources();
    let ids: Vec<&str> = sources.iter().map(|source| source.id.as_str()).collect();
    for offered in ["mixer:monitor", tap_id(tone).as_str(), &input(MICROPHONE)] {
        assert!(ids.contains(&offered), "{offered} in {ids:?}");
    }
    let hidden = [
        "mixer:desktop",
        tap_id(routes).as_str(),
        &input("pulseaudio:rizzy_deck.microphone"),
    ]
    .map(str::to_owned);
    for hidden in &hidden {
        assert!(!ids.contains(&hidden.as_str()), "{hidden} in {ids:?}");
    }
    let refused = |source: &str| match audio.open_listener(source) {
        Err(error) => error,
        Ok(_) => panic!("{source} was opened"),
    };
    assert!(matches!(refused(&hidden[0]), SoundError::Gone(_)));
    assert!(matches!(refused(&hidden[1]), SoundError::Unsupported(_)));
    assert!(matches!(refused("mixer:channel:99"), SoundError::Gone(_)));
    assert!(matches!(refused("nonsense"), SoundError::Gone(_)));
    // The virtual devices are off here.
    let app_source = refused("mixer:app:Firefox");
    assert!(matches!(
        app_source,
        SoundError::Unsupported(_) | SoundError::Gone(_)
    ));

    // A channel without a device is open at once, and one whose device is missing waits for it.
    let mut sound = audio.open_listener(tap_id(tone).as_str()).unwrap();
    assert_eq!(sound.status(), SoundStatus::Open);
    let mut waits = audio.open_listener(tap_id(missing).as_str()).unwrap();
    eventually(
        "the reason",
        || matches!(waits.status(), SoundStatus::Opening(reason) if reason.contains("not connected")),
    );
    mixer.remove_channel(tone).unwrap();
    let error = failure(sound.as_mut());
    assert!(matches!(&error, SoundError::Gone(text) if text.contains("\"Tone\"")));
    mixer.set_muted(missing, true).unwrap();
    assert!(matches!(
        refused(tap_id(missing).as_str()),
        SoundError::Device(_)
    ));
}

#[test]
fn a_channel_needs_the_permission_of_its_device() {
    let (computer, folder) = (Computer::default(), tempfile::tempdir().unwrap());
    lock(&computer.0).refuses = Some(|| AudioError::PermissionDenied {
        hint: "allow it".into(),
    });
    let app = computer.start(folder.path(), true);
    let audio = &app.services.audio;
    let mixer = audio.mixer().unwrap();
    for (device, needed, words) in [
        (MICROPHONE, Access::Input, "use this input"),
        (
            deck_audio::DESKTOP_SOUND,
            Access::OtherApps,
            "hear other applications",
        ),
    ] {
        let source = SourceConfig::Device {
            device: DeviceSelection::Id(DeviceId::new(device)),
        };
        let channel = mixer.add_channel(ChannelConfig::new("Channel", source));
        let mut sound = audio
            .open_listener(tap_id(channel.unwrap()).as_str())
            .unwrap();
        let error = failure(sound.as_mut());
        assert!(
            matches!(&error, SoundError::NoPermission(access, text)
                if *access == needed && text.contains(words)),
            "{device}: {error:?}"
        );
    }
}

#[test]
fn it_says_why_there_is_no_sound() {
    let (computer, folder) = (Computer::default(), tempfile::tempdir().unwrap());
    let app = computer.start(folder.path(), false);
    let audio = &app.services.audio;

    let mut sound = open(audio, &input(MICROPHONE));
    lock(&computer.0).missing = vec![MICROPHONE];
    assert!(matches!(failure(sound.as_mut()), SoundError::Gone(_)));
    drop(sound);
    let mut sound = audio.open_listener(&input(MICROPHONE)).unwrap();
    assert!(matches!(failure(sound.as_mut()), SoundError::Gone(_)));
    drop(sound);
    lock(&computer.0).missing.clear();

    lock(&computer.0).refuses = Some(|| AudioError::PermissionDenied {
        hint: "allow it in the settings".into(),
    });
    let microphone = input(MICROPHONE);
    for (source, needed) in [
        (WHAT_I_HEAR, Access::OtherApps),
        (&microphone, Access::Input),
    ] {
        let mut sound = audio.open_listener(source).unwrap();
        let error = failure(sound.as_mut());
        assert!(
            matches!(&error, SoundError::NoPermission(access, text)
                if *access == needed && text.ends_with(": allow it in the settings")),
            "{error:?}"
        );
    }
    // The answer to the system's question may still come.
    lock(&computer.0).refuses = Some(|| AudioError::PermissionPending { what: "listen" });
    let mut sound = audio.open_listener(WHAT_I_HEAR).unwrap();
    eventually(
        "the question",
        || matches!(sound.status(), SoundStatus::Opening(text) if text.contains("waiting for you")),
    );
    lock(&computer.0).refuses = None;
    eventually("the answer", || sound.status() == SoundStatus::Open);
    drop(sound);

    // Opening the deck's own microphone is refused, whoever asks.
    let own = input("pulseaudio:rizzy_deck.microphone");
    let mut sound = audio.open_listener(&own).unwrap();
    eventually(
        "the refusal",
        || matches!(sound.status(), SoundStatus::Opening(text) if text.contains("own microphone")),
    );
    drop(sound);

    lock(&computer.0).is_deaf = true;
    let mut sound = audio.open_listener(WHAT_I_HEAR).unwrap();
    if cfg!(target_os = "linux") {
        assert!(matches!(
            failure(sound.as_mut()),
            SoundError::Unsupported(_)
        ));
    } else {
        eventually(
            "the reason",
            || matches!(sound.status(), SoundStatus::Opening(text) if !text.contains("did not open")),
        );
    }
    drop(sound);
    assert_eq!(computer.open_now(), []);
}

/// From the sound of a device to the answer of a made-up service, in real time.
#[test]
fn a_song_is_recognized_from_what_plays() {
    let (computer, folder) = (Computer::default(), tempfile::tempdir().unwrap());
    let app = computer.start(folder.path(), false);
    let song = Song::new("Title", "Artist");
    let service = fake::FakeService::new([Ok(Answer::Song(Box::new(song.clone())))]);
    let recognizer = Recognizer::new(service.clone(), Limits::in_memory());
    let allowed = SongSettings {
        accepted: Some(QUESTION_VERSION),
        ..SongSettings::default()
    };
    let listen = |settings: &SongSettings| {
        let audio = app.services.audio.clone();
        recognizer.start(settings, move || audio.open_listener(WHAT_I_HEAR))
    };
    let outcome = |settings: &SongSettings| {
        let recognition = listen(settings).unwrap();
        let mut events = recognition.events().iter();
        let done = events.find_map(|event| match event {
            Event::Done(outcome) => Some(outcome),
            _ => None,
        });
        done.unwrap()
    };
    assert!(listen(&SongSettings::default()).is_err());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(lock(&computer.0).systems, 0, "nothing without a yes");

    assert_eq!(outcome(&allowed), Outcome::Found(Box::new(song)));
    let asked: Vec<_> = service
        .asked()
        .into_iter()
        .map(|(_, sound)| sound)
        .collect();
    assert_eq!(asked.len(), 1);
    assert!((5.0..6.0).contains(&asked[0].as_secs_f64()), "{asked:?}");
    assert_eq!(computer.open_now(), []);

    lock(&computer.0).is_silent = true;
    let Outcome::Failed { error, again } = outcome(&allowed) else {
        panic!("there was nothing to hear");
    };
    assert_eq!(error, deck_songs::RecognizeError::Silent);
    assert!(again.is_none());
    assert_eq!(service.asked().len(), 1);
    assert_eq!(computer.open_now(), []);
}

/// Through a real PipeWire, with a media player that notes when it is asked to pause.
#[cfg(target_os = "linux")]
mod private {
    use super::*;
    use std::process::{Child, Command};

    fn run(program: &str, args: &[&str]) -> String {
        let output = Command::new(program).args(args).output().unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// The outputs and the microphone of a computer. They go with the session.
    fn make_devices() {
        assert!(
            std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some(),
            "this changes the default output: run it with private-pipewire.sh"
        );
        for (name, class) in [
            ("test.out", "Audio/Sink"),
            ("test.other", "Audio/Sink"),
            ("test.mic", "Audio/Source/Virtual"),
        ] {
            let properties = format!(
                "{{ factory.name = support.null-audio-sink, node.name = {name}, \
                 node.description = {name}, media.class = {class}, object.linger = true, \
                 audio.position = [ FL FR ] }}"
            );
            run("pw-cli", &["create-node", "adapter", &properties]);
        }
        eventually("the devices", || {
            run("pactl", &["list", "short", "sources"]).contains("test.mic")
        });
        run("pactl", &["set-default-sink", "test.out"]);
        run("pactl", &["set-default-source", "test.mic"]);
    }

    struct Player(Child, std::path::PathBuf);

    impl Player {
        fn new(folder: &Path) -> Self {
            let (file, log) = (folder.join("music.raw"), folder.join("player.log"));
            let sound = fake::music(Duration::from_secs(120));
            let bytes: Vec<u8> = sound.iter().flat_map(|x| x.to_le_bytes()).collect();
            std::fs::write(&file, bytes).unwrap();
            let script = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../deck-routing/tests/media-player.py"
            );
            let player = Command::new("python3")
                .args([script, "Player"])
                .arg(&log)
                .args(["--playback", "--raw", "--format", "f32", "--channels", "1"])
                .args(["--rate", "16000", "-P"])
                .arg("{ \"application.name\": \"Player\" }")
                .arg(file)
                .spawn();
            let player = Self(player.unwrap(), log);
            eventually("the player", || player.notes().contains("ready"));
            player
        }

        fn notes(&self) -> String {
            std::fs::read_to_string(&self.1).unwrap_or_default()
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            // Not `kill`, which would leave the process with the sound.
            let id = self.0.id().to_string();
            let _ = Command::new("kill").arg(id).status();
            let _ = self.0.wait();
        }
    }

    fn start(folder: &Path, with_mixer: bool) -> Headless {
        let mut app = Headless::prepare(folder).unwrap();
        let settings = &app.services.settings;
        settings.register::<AudioSettings>();
        settings
            .update::<AudioSettings>(|audio| audio.enabled = with_mixer)
            .unwrap();
        let backends = Backends {
            routing: Some(Arc::new(|| {
                Ok(deck_routing::open_backend(deck_routing::DEFAULT_NAMESPACE).unwrap())
            })),
            audio: Some(Arc::new(|| Ok(Box::new(deck_audio::SystemBackend::new())))),
            ..app.backends()
        };
        app.run(backends).unwrap();
        app
    }

    /// Listens, and checks that it is the music, which has as many peaks as when it is made.
    #[track_caller]
    fn hear(audio: &Audio, source: &str) {
        let mut sound = open(audio, source);
        let samples = listen(sound.as_mut(), Duration::from_secs(3));
        let best = samples.iter().max_by_key(|sample| sample.duration());
        let best = best.unwrap();
        assert!(
            best.duration() > Duration::from_secs(2),
            "{source}: {best:?}"
        );
        assert!(best.level() > -40.0, "{source}: {}", best.level());
        assert!(best.signature().is_some(), "{source}");
    }

    #[test]
    #[ignore = "needs the session of private-pipewire.sh"]
    fn private_music_is_heard_and_nobody_is_paused() {
        make_devices();
        let folder = tempfile::tempdir().unwrap();
        let player = Player::new(folder.path());
        let outputs = || run("pactl", &["list", "short", "sinks"]);
        let playing = || {
            run("pactl", &["list", "short", "sink-inputs"])
                .lines()
                .count()
        };
        let recording = || run("pactl", &["list", "short", "source-outputs"]);
        eventually("the music", || playing() == 1);
        let check = |what: &str| {
            // The session manager would have asked by then.
            std::thread::sleep(Duration::from_millis(1500));
            assert!(!player.notes().contains("Pause"), "paused by {what}");
        };

        let home = folder.path().join("off");
        let app = start(&home, false);
        let before = outputs();
        assert_eq!(recording(), "");
        hear(&app.services.audio, WHAT_I_HEAR);
        eventually("the end of the recording", || recording().is_empty());
        let sources = app.services.audio.listen_sources();
        let ids: Vec<&str> = sources.iter().map(|source| source.id.as_str()).collect();
        assert_eq!(ids, ["mixer:input:pulseaudio:test.mic"]);
        // Nobody speaks, but it opens.
        let sound = open(&app.services.audio, ids[0]);
        assert!(recording().lines().count() == 1);
        drop(sound);
        let names = |text: &str| -> Vec<String> {
            let names = text.lines().filter_map(|line| line.split('\t').nth(1));
            names.map(str::to_owned).collect()
        };
        assert_eq!(names(&outputs()), names(&before), "no output is made");
        assert_eq!(playing(), 1, "and nothing is played");
        check("listening without the mixer");
        app.services.shutdown();
        drop(app);

        let app = start(&folder.path().join("on"), true);
        let audio = &app.services.audio;
        let mixer = audio.mixer().unwrap();
        let other = DeviceSelection::Id(DeviceId::new("pulseaudio:test.other"));
        mixer.select_output(MixId::Monitor, other).unwrap();
        let state = || mixer.stream_status(Endpoint::Mix(MixId::Monitor)).state;
        let is_on_other = || matches!(state(), StreamState::Running { device, .. } if device.name() == "test.other");
        eventually("the output", is_on_other);
        let sound = open(audio, WHAT_I_HEAR);
        assert_eq!(sound.taps().len(), 2);
        drop(sound);
        hear(audio, WHAT_I_HEAR);
        check("listening beside the mixer");

        let music = "mixer:app:Player";
        let is_offered = || {
            let sources = audio.listen_sources();
            sources.iter().any(|source| source.id.as_str() == music)
        };
        eventually("the application", is_offered);
        hear(audio, music);
        check("listening to it alone");
        // The output with the copy stays for a while.
        eventually("the end of the copy", || {
            !outputs().contains("rizzy_deck.app.")
        });
        check("the end of the copy");
        assert!(is_on_other());
        app.services.shutdown();
        check("the end of the mixer");
    }
}
