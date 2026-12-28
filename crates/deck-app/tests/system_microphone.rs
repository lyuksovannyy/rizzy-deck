//! The whole way of a sound, through a real PipeWire: the soundboard plays it, and whoever records
//! from the default microphone of the system hears it. And the other way: what an application plays
//! into a channel of the mixer is heard in the user's headphones.
//!
//! It changes the default devices, so it runs only in a session of its own:
//!
//! ```sh
//! crates/deck-routing/tests/private-pipewire.sh \
//!     cargo test -p rizzy-deck --test system_microphone -- --ignored --test-threads 1
//! ```
#![cfg(target_os = "linux")]

use deck_audio::{
    ChannelId, DeviceId, DeviceSelection, Endpoint, MixId, SourceConfig, StreamState,
};
use deck_core::command::Invocation;
use deck_dsp::{ChainHandle, GainParams};
use deck_routing::{
    AppRef, AudioRoute, DeckSound, DeviceRef, MicrophoneState, RouteDestination, RouteDevice,
    RouteSource, RoutingConfig, RoutingRule,
};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{
    AudioSettings, Backends, ChainTarget, RouteHealth, RouteInfo, ServiceId,
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;

fn run(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn default_source() -> String {
    run("pactl", &["get-default-source"])
}

#[track_caller]
fn eventually(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A stereo WAV file with a tone.
fn write_tone(file: &Path, frequency: f32, seconds: u32) {
    let samples = (0..RATE * seconds).flat_map(|i| {
        let phase = i as f32 * frequency / RATE as f32;
        let sample = (phase.fract() * std::f32::consts::TAU).sin() * 0.4;
        [((sample * 32_767.0) as i16).to_le_bytes(); 2]
    });
    let data: Vec<u8> = samples.flatten().collect();
    let length = data.len() as u32;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + length).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 4).to_le_bytes());
    wav.extend(4_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(length.to_le_bytes());
    wav.extend(data);
    std::fs::write(file, wav).unwrap();
}

/// A program that runs until this is dropped.
struct Recorder(Child);

impl Recorder {
    /// A call that was not told which microphone to use.
    fn start(file: &Path) -> Self {
        Self::on(file, None)
    }

    fn on(file: &Path, target: Option<&str>) -> Self {
        let child = Command::new("pw-cat")
            .args(target.into_iter().flat_map(|target| ["--target", target]))
            .args(["--record", "--raw", "--format", "f32", "--channels", "2"])
            .args([
                "--rate",
                "48000",
                "-P",
                "{ \"application.name\": \"Call\" }",
            ])
            .arg(file)
            .stdin(Stdio::null())
            .spawn();
        Self(child.unwrap())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The frequency and the level of the last half second.
fn analyze(file: &Path) -> (f32, f32) {
    let bytes = std::fs::read(file).unwrap();
    let frames = bytes.as_chunks::<8>().0.iter();
    let left: Vec<f32> = frames
        .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
        .collect();
    let half = RATE as usize / 2;
    assert!(left.len() > half, "only {} frames", left.len());
    let tail = &left[left.len() - half..];
    let rising = tail.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
    let mean_square = tail.iter().map(|s| s * s).sum::<f32>() / half as f32;
    (rising.count() as f32 * 2.0, (mean_square * 2.0).sqrt())
}

/// Devices of a computer, which go again with this.
struct Devices(Vec<&'static str>);

impl Devices {
    fn new() -> Self {
        Self::with(&[])
    }

    /// The same with some more, by their names and classes.
    fn with(others: &[(&'static str, &'static str)]) -> Self {
        assert!(
            std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some(),
            "this changes the default microphone: run it with private-pipewire.sh"
        );
        let devices = [
            ("test.mic", "Audio/Source/Virtual"),
            ("test.out", "Audio/Sink"),
        ];
        let devices = [&devices, others].concat();
        for (name, class) in &devices {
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
        run("pactl", &["set-default-source", "test.mic"]);
        run("pactl", &["set-default-sink", "test.out"]);
        eventually("the default", || default_source() == "test.mic");
        Self(devices.into_iter().map(|(name, _)| name).collect())
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        for name in &self.0 {
            let _ = Command::new("pw-cli").args(["destroy", name]).status();
        }
    }
}

/// The audio system of the session.
fn backends(app: &Headless) -> Backends {
    Backends {
        routing: Some(Arc::new(|| {
            Ok(deck_routing::open_backend(deck_routing::DEFAULT_NAMESPACE).unwrap())
        })),
        audio: Some(Arc::new(|| Ok(Box::new(deck_audio::SystemBackend::new())))),
        ..app.backends()
    }
}

/// The application with the audio system of the session.
fn start(folder: &Path) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
    let backends = backends(&app);
    app.run(backends).unwrap();
    app
}

/// Plays a tone with the soundboard.
fn play(app: &Headless, folder: &Path, seconds: u32) {
    let tone = folder.join(format!("tone{seconds}.wav"));
    write_tone(&tone, 660.0, seconds);
    let pad = app.services.soundboard.pad().unwrap();
    let board = pad.library(|library| library.current_board().id.clone());
    let sound = pad.import_files(&board, [tone]).remove(0).unwrap();
    pad.trigger(&sound).unwrap();
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_call_hears_the_soundboard() {
    let _devices = Devices::new();
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let services = app.services.clone();
    eventually("the takeover", || {
        services.routing.system_microphone().state == MicrophoneState::Active
    });
    assert_eq!(default_source(), "rizzy_deck.microphone");
    let inherited = services.routing.system_microphone().inherited.unwrap();
    assert_eq!(inherited.name, "test.mic");

    // Nothing is chosen anywhere: a sound is played, and the call hears it.
    let file = folder.path().join("call.raw");
    let call = Recorder::start(&file);
    play(&app, folder.path(), 30);
    let mixer = services.audio.mixer().unwrap();
    // The channel that follows the default input records the real one meanwhile.
    let channels = mixer.config().channels;
    let microphone = channels.iter().find(|channel| channel.name == "Microphone");
    let microphone = microphone.unwrap();
    assert_eq!(microphone.source, SourceConfig::default_input());
    let status = || mixer.stream_status(Endpoint::Channel(microphone.id)).state;
    eventually(
        "recording the microphone",
        || matches!(status(), StreamState::Running { name, .. } if name == "test.mic"),
    );
    std::thread::sleep(Duration::from_secs(3));
    drop(call);
    let (frequency, level) = analyze(&file);
    assert!(
        (frequency - 660.0).abs() <= 6.0,
        "{frequency} Hz at {level}"
    );
    assert!(level > 0.05, "{level}");

    app.services.shutdown();
    assert_eq!(default_source(), "test.mic");
}

/// How loud a tone is in the last half second, whatever else there is.
fn level_of(file: &Path, frequency: f32) -> f32 {
    let bytes = std::fs::read(file).unwrap();
    let frames = bytes.as_chunks::<8>().0;
    let half = RATE as usize / 2;
    assert!(frames.len() > half, "only {} frames", frames.len());
    let (mut re, mut im) = (0.0_f64, 0.0_f64);
    for (at, frame) in frames[frames.len() - half..].iter().enumerate() {
        let sample = f64::from(f32::from_le_bytes(frame[..4].try_into().unwrap()));
        let phase = at as f64 * f64::from(frequency) / f64::from(RATE) * std::f64::consts::TAU;
        re += sample * phase.cos();
        im += sample * phase.sin();
    }
    (re.hypot(im) * 2.0 / half as f64) as f32
}

/// The user speaks into the real microphone, with a tone of 220 Hz.
fn speak(folder: &Path) -> Recorder {
    let tone = folder.join("voice.raw");
    let samples = (0..RATE * 60).flat_map(|i| {
        let phase = i as f32 * 220.0 / RATE as f32;
        [((phase.fract() * std::f32::consts::TAU).sin() * 0.3).to_le_bytes(); 2]
    });
    std::fs::write(&tone, samples.flatten().collect::<Vec<_>>()).unwrap();
    let voice = Command::new("pw-cat")
        .args(["--playback", "--raw", "--format", "f32", "--channels", "2"])
        .args(["--rate", "48000", "--target", "0", "-P"])
        .arg("{ node.name = voice, node.autoconnect = false }")
        .arg(&tone)
        .stdin(Stdio::null())
        .spawn();
    let voice = Recorder(voice.unwrap());
    for side in ["FL", "FR"] {
        let ports = [
            format!("voice:output_{side}"),
            format!("test.mic:input_{side}"),
        ];
        eventually("the voice", || {
            let link = Command::new("pw-link").args(&ports).output().unwrap();
            link.status.success()
        });
    }
    voice
}

/// The mute of the desktop is for the voice. Sounds reach the call, and everybody sees the mute.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_muted_user_still_sends_sounds() {
    let _devices = Devices::new();
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let services = app.services.clone();
    let is_active = || services.routing.system_microphone().state == MicrophoneState::Active;
    eventually("the takeover", is_active);
    let _voice = speak(folder.path());
    let hear = |name: &str| {
        let file = folder.path().join(name);
        let call = Recorder::start(&file);
        std::thread::sleep(Duration::from_secs(2));
        drop(call);
        [220.0, 660.0].map(|frequency| level_of(&file, frequency) > 0.02)
    };
    let is_muted = |name: &str| run("pactl", &["get-source-mute", name]) == "Mute: yes";
    let ours = "rizzy_deck.microphone";
    // Keeps the way open, as a call does.
    let _call = Recorder::start(&folder.path().join("whole.raw"));
    assert_eq!(hear("open"), [true, false], "the voice");

    for (round, blocks) in [(0, false), (1, true), (2, false)] {
        let setting = "routing.sounds_while_muted";
        services.settings.set_value(setting, !blocks).unwrap();
        run("pactl", &["set-source-mute", "@DEFAULT_SOURCE@", "1"]);
        eventually("the mute of the real one", || is_muted("test.mic"));
        if round == 2 {
            // A microphone that does not stay muted is no way in.
            run("pactl", &["set-source-mute", "test.mic", "0"]);
        }
        play(&app, folder.path(), 3 + round);
        std::thread::sleep(Duration::from_millis(500));
        let heard = hear(&format!("muted{round}"));
        assert_eq!(heard, [false, !blocks], "round {round}");
        assert!(is_muted(ours), "as the desktop shows");
        assert_eq!(is_muted("test.mic"), round != 2);
        assert_eq!(services.routing.microphone_mute().blocks_sounds, blocks);
        run("pactl", &["set-source-mute", "@DEFAULT_SOURCE@", "0"]);
        eventually("the end", || !is_muted(ours) && !is_muted("test.mic"));
        std::thread::sleep(Duration::from_millis(3_000));
        assert_eq!(hear(&format!("open{round}")), [true, false]);
    }
    app.services.shutdown();
}

/// Whoever quits while muted is muted in the system after that, and whoever is not is not.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_the_end_leaves_the_user_as_muted_as_before() {
    let _devices = Devices::new();
    let folder = tempfile::tempdir().unwrap();
    let is_muted = |name: &str| run("pactl", &["get-source-mute", name]) == "Mute: yes";
    for (starts_muted, ends_muted) in [(false, true), (true, true), (true, false), (false, false)] {
        assert_eq!(is_muted("test.mic"), starts_muted);
        let app = start(folder.path());
        let routing = app.services.routing.clone();
        eventually("the takeover", || {
            routing.system_microphone().state == MicrophoneState::Active
                && routing.microphone_mute().is_muted == starts_muted
        });
        let _call = Recorder::start(&folder.path().join("call.raw"));
        std::thread::sleep(Duration::from_secs(1));
        if starts_muted != ends_muted {
            assert_eq!(routing.mute_microphone(None).unwrap(), ends_muted);
        }
        let started = Instant::now();
        app.services.shutdown();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert_eq!(default_source(), "test.mic");
        assert_eq!(is_muted("test.mic"), ends_muted, "from {starts_muted}");
        let left = run("pactl", &["list", "short", "sources"]);
        assert!(!left.contains("rizzy_deck"), "{left}");
    }
}

/// A noise filter that records the default input is the microphone of the mixer. Nobody hears a sound
/// again and again, and the user hears why the deck is not the microphone of the system.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_filter_in_the_mixer_makes_no_echo() {
    let _devices = Devices::new();
    let source =
        "{ media.class = Audio/Source, node.name = denoised, node.description = denoised }";
    let filter = Command::new("pw-loopback")
        .args(["--playback-props", source])
        .stdin(Stdio::null())
        .spawn();
    let _filter = Recorder(filter.unwrap());
    eventually("the filter", || {
        run("pactl", &["list", "short", "sources"]).contains("denoised")
    });
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let services = app.services.clone();
    let state = || services.routing.system_microphone().state;
    eventually("the takeover", || state() == MicrophoneState::Active);

    let mixer = services.audio.mixer().unwrap();
    let channels = mixer.config().channels;
    let voice = channels.iter().find(|channel| channel.name == "Microphone");
    let voice = voice.unwrap().id;
    let device = DeviceSelection::Id(DeviceId::new("pulseaudio:denoised"));
    let file = folder.path().join("call.raw");
    let call = Recorder::start(&file);
    play(&app, folder.path(), 1);
    mixer
        .set_source(voice, SourceConfig::Device { device })
        .unwrap();
    let is_refused = || {
        matches!(state(), MicrophoneState::Failed(why)
            if why.contains("denoised records from the system microphone itself"))
    };
    eventually("the refusal", is_refused);
    assert_eq!(default_source(), "test.mic");
    let known = services.diagnostics.of(ServiceId::Routing);
    assert!(
        known
            .iter()
            .any(|problem| problem.problem.contains("denoised"))
    );
    // The call is back on the real microphone. The filter works in the mixer for whoever takes the
    // deck's by its name, which is when the mixer opens its inputs.
    let by_name = folder.path().join("by-name.raw");
    let other = Recorder::on(&by_name, Some("rizzy_deck.microphone"));
    let status = || mixer.stream_status(Endpoint::Channel(voice)).state;
    eventually(
        "recording the filter",
        || matches!(status(), StreamState::Running { name, .. } if name == "denoised"),
    );
    // It hears a sound once, too.
    play(&app, folder.path(), 2);
    std::thread::sleep(Duration::from_secs(5));
    drop((call, other));
    for file in [&file, &by_name] {
        let (frequency, level) = analyze(file);
        assert!(level < 0.001, "{frequency} Hz at {level}");
    }
    services.shutdown();

    // The same from the start.
    let app = start(folder.path());
    let services = app.services.clone();
    let state = || services.routing.system_microphone().state;
    eventually("the refusal", || {
        matches!(state(), MicrophoneState::Failed(_))
    });
    let by_name = folder.path().join("by-name-again.raw");
    let call = Recorder::on(&by_name, Some("rizzy_deck.microphone"));
    play(&app, folder.path(), 1);
    std::thread::sleep(Duration::from_secs(5));
    drop(call);
    let (frequency, level) = analyze(&by_name);
    assert!(level < 0.001, "{frequency} Hz at {level}");
    services.shutdown();
    assert_eq!(default_source(), "test.mic");
}

/// How long PipeWire waits for a recording to run before it drops it without a word, and some more.
const FORGOTTEN: Duration = Duration::from_secs(40);

/// An application that plays a tone of 440 Hz to the default output, or wherever it is sent.
fn application(folder: &Path, name: &str) -> Recorder {
    let tone = folder.join("application.wav");
    if !tone.exists() {
        write_tone(&tone, 440.0, 60);
    }
    let client = Command::new("paplay")
        .arg(format!("--client-name={name}"))
        .arg(&tone)
        .stdin(Stdio::null())
        .spawn();
    Recorder(client.unwrap())
}

/// The channel of the mixer for the applications that are sent to this one of the routing.
fn channel_of(app: &Headless, id: &str) -> Option<ChannelId> {
    let mixer = app.services.audio.mixer().ok()?;
    let mut channels = mixer.config().channels.into_iter().map(|c| c.id);
    channels.find(|channel| app.services.audio.app_channel(*channel).as_deref() == Some(id))
}

/// Starts an application that a rule sends to a channel, and asserts that the channel measures it and
/// that it comes out of the headphones.
#[track_caller]
fn assert_is_heard(app: &Headless, folder: &Path, client: &str, channel: &str, when: &str) {
    let id = channel_of(app, channel).unwrap();
    let playing = application(folder, client);
    std::thread::sleep(Duration::from_secs(2));
    let file = folder.join("headphones.raw");
    let recorder = Command::new("parec")
        .args(["-d", "test.out.monitor", "--raw", "--format=float32le"])
        .args(["--rate=48000", "--channels=2", "--latency-msec=20"])
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&file).unwrap())
        .spawn();
    let recorder = Recorder(recorder.unwrap());
    std::thread::sleep(Duration::from_secs(2));
    let mixer = app.services.audio.mixer().unwrap();
    let meters = mixer.meters().channels;
    let meter = meters.iter().find(|(known, _)| *known == id);
    let peak = meter.map_or(0.0, |(_, meter)| meter.peak[0]);
    let state = mixer.stream_status(Endpoint::Channel(id)).state;
    drop((recorder, playing));
    let (frequency, level) = analyze(&file);
    println!(
        "{when}: {channel} measures {peak:.3}, the headphones play {frequency} Hz at {level:.3}"
    );
    assert!(
        peak > 0.3 && level > 0.3 && (frequency - 440.0).abs() <= 6.0,
        "{when}: {channel} measures {peak}, the headphones play {frequency} Hz at \
         {level}, {state:?}"
    );
}

/// An application that a rule sends to a channel is heard, however late it begins to play and
/// whatever happened to the mixer and to the sound servers before.
#[test]
#[ignore = "needs the session of private-pipewire.sh, and takes some minutes"]
fn private_an_application_in_a_channel_is_heard() {
    let _devices = Devices::new();
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    let app = start(folder);
    let services = &app.services;
    let settings = &services.settings;
    settings
        .update::<RoutingConfig>(|routing| {
            for (client, channel) in [("Talk", "voice-chat"), ("Late", "late")] {
                let target = DeviceRef::Channel(channel.into());
                routing.rules.push(RoutingRule::playback(client, target));
            }
        })
        .unwrap();
    let is_open = |channel: &str| {
        let Some(id) = channel_of(&app, channel) else {
            return false;
        };
        let mixer = services.audio.mixer().unwrap();
        let state = mixer.stream_status(Endpoint::Channel(id)).state;
        matches!(state, StreamState::Running { .. })
    };
    let hear = |when: &str| assert_is_heard(&app, folder, "Talk", "voice-chat", when);
    let meters = services.audio.subscribe_meters();
    eventually("the channel", || is_open("voice-chat"));
    std::thread::sleep(FORGOTTEN);
    hear("long after the start");
    std::thread::sleep(Duration::from_secs(12));
    hear("after the devices have gone to sleep");
    drop(meters);
    std::thread::sleep(Duration::from_secs(12));
    let _meters = services.audio.subscribe_meters();
    hear("after the mixer page was closed and opened");

    // Another output, and back.
    let mixer = services.audio.mixer().unwrap();
    let to = |device| mixer.select_output(MixId::Monitor, device).unwrap();
    to(DeviceSelection::Id(DeviceId::new("pulseaudio:test.out")));
    hear("with a chosen output");
    to(DeviceSelection::Default);

    // A new engine, and a new channel in it.
    let enable = |on| settings.update::<AudioSettings>(|audio| audio.enabled = on);
    enable(false).unwrap();
    eventually("the end of the mixer", || services.audio.mixer().is_err());
    enable(true).unwrap();
    eventually("the next mixer", || services.audio.mixer().is_ok());
    assert_eq!(services.audio.add_app_channel("Late").unwrap(), "late");
    eventually("the channels", || is_open("voice-chat") && is_open("late"));
    std::thread::sleep(FORGOTTEN);
    hear("after the mixer was started again");
    assert_is_heard(&app, folder, "Late", "late", "in a channel that is new");
    let late = channel_of(&app, "late").unwrap();
    services.audio.remove_channel(late).unwrap();
    eventually("the end of the channel", || {
        !run("pactl", &["list", "short", "sinks"]).contains("channel.late")
    });
    hear("after another channel was removed");

    // Servers that end and come back.
    let control = std::env::var("RIZZY_PRIVATE_CONTROL").unwrap();
    for server in ["wireplumber", "pipewire-pulse"] {
        run(&control, &["stop", server]);
        std::thread::sleep(Duration::from_secs(2));
        // It leaves the server running, whose output must not be waited for.
        let status = Command::new(&control).args(["start", server]).status();
        assert!(status.unwrap().success());
        std::thread::sleep(Duration::from_secs(5));
        run("pactl", &["set-default-sink", "test.out"]);
        eventually("the channel again", || is_open("voice-chat"));
        std::thread::sleep(FORGOTTEN);
        hear(&format!("after {server} was started again"));
    }
    app.services.shutdown();
}

/// The first start with a mixer from before the two channels of the soundboard became one.
#[test]
#[ignore = "needs the session of private-pipewire.sh, and takes a minute"]
fn private_an_application_is_heard_in_a_mixer_from_before() {
    let _devices = Devices::new();
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    let paths = deck_core::paths::Paths::with_root(folder);
    paths.create_all().unwrap();
    let old = r#"{ "version": 2, "next_channel_id": 4, "channels": [
        { "id": 1, "name": "Microphone", "source": { "type": "device", "device": "default" },
          "to_microphone": true },
        { "id": 2, "name": "Soundboard (Me)",
          "source": { "type": "push", "key": "soundboard.monitor" } },
        { "id": 3, "name": "Soundboard (Microphone)", "to_microphone": true,
          "source": { "type": "push", "key": "soundboard.stream" } } ] }"#;
    std::fs::write(paths.config_dir.join("mixer.json"), old).unwrap();
    let app = start(folder);
    let rule = RoutingRule::playback("Talk", DeviceRef::Channel("voice-chat".into()));
    let settings = &app.services.settings;
    settings
        .update::<RoutingConfig>(|routing| routing.rules.push(rule))
        .unwrap();
    let _meters = app.services.audio.subscribe_meters();
    let mixer = app.services.audio.mixer().unwrap();
    // The other outputs are found by themselves; this one was not chosen in the old file.
    mixer
        .select_output(MixId::Monitor, DeviceSelection::Default)
        .unwrap();
    eventually("the channel", || channel_of(&app, "voice-chat").is_some());
    let names = mixer.config().channels.into_iter().map(|c| c.name);
    assert_eq!(names.filter(|n| n.starts_with("Soundboard")).count(), 1);
    std::thread::sleep(FORGOTTEN);
    assert_is_heard(&app, folder, "Talk", "voice-chat", "with an old mixer");
    app.services.shutdown();
}

/// Records what an output plays.
fn record_output(name: &str, file: &Path) -> Recorder {
    let recorder = Command::new("parec")
        .args(["-d", &format!("{name}.monitor"), "--raw"])
        .args(["--format=float32le", "--rate=48000", "--channels=2"])
        .arg("--latency-msec=20")
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(file).unwrap())
        .spawn();
    Recorder(recorder.unwrap())
}

/// The channel of the routes sets the level of one that the audio server carries by links and of one that
/// the application plays into its output, each once. While it is muted no route is heard, not even for the
/// moment between the start and the first word of the mixer.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_the_routes_have_one_level_and_mute() {
    let _devices = Devices::with(&[("test.far", "Audio/Sink")]);
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    let paths = deck_core::paths::Paths::with_root(folder);
    paths.create_all().unwrap();
    let muted = r#"{ "version": 2, "next_channel_id": 4, "channels": [
        { "id": 1, "name": "Soundboard", "source": { "type": "push", "key": "soundboard" } },
        { "id": 2, "name": "App Router", "muted": true,
          "source": { "type": "push", "key": "app-router" } } ] }"#;
    std::fs::write(paths.config_dir.join("mixer.json"), muted).unwrap();
    let to_far = || RouteDestination::Output {
        device: RouteDevice {
            name: Some("test.far".into()),
            label: "Far".into(),
        },
    };
    let talk = RouteSource::App {
        app: AppRef {
            name: "Talk".into(),
            ..AppRef::default()
        },
        title: None,
    };
    let sounds = RouteSource::Deck {
        sound: DeckSound::Soundboard,
    };
    let mut app = Headless::prepare(folder).unwrap();
    app.services
        .settings
        .update::<RoutingConfig>(|routing| {
            routing.routes = vec![
                AudioRoute::new("talk", talk, to_far()),
                AudioRoute::new("sounds", sounds, to_far()),
            ];
        })
        .unwrap();
    let _playing = application(folder, "Talk");

    // Twice: with the file as it is, and as the first run has left it.
    for round in 0..2 {
        if round > 0 {
            app = Headless::prepare(folder).unwrap();
        }
        let whole = folder.join(format!("whole{round}.raw"));
        let recorder = record_output("test.far", &whole);
        app.run(backends(&app)).unwrap();
        let services = app.services.clone();
        play(&app, folder, 30 + round);
        eventually("the routes", || {
            let routes = services.routes.list();
            routes.len() == 2 && routes.iter().all(|r| r.health == RouteHealth::Active)
        });
        std::thread::sleep(Duration::from_secs(3));
        drop(recorder);
        let bytes = std::fs::read(&whole).unwrap();
        let samples = bytes.as_chunks::<4>().0.iter().copied();
        let loudest = samples
            .map(f32::from_le_bytes)
            .fold(0.0_f32, |a, b| a.max(b.abs()));
        println!("muted, round {round}: {} bytes, {loudest}", bytes.len());
        assert!(bytes.len() > 8 * RATE as usize, "it was recorded");
        assert!(loudest < 1e-5, "round {round}: {loudest}");

        let run = |id: &str| {
            let invocation = Invocation::new(format!("mixer.channel.app-router.{id}"));
            services.commands.invoke(&invocation).unwrap();
        };
        let meters = services.routes.subscribe_strip_meter();
        let hear = |name: &str| {
            std::thread::sleep(Duration::from_secs(1));
            meters.try_iter().for_each(drop);
            let file = folder.join(format!("{name}{round}.raw"));
            let recorder = record_output("test.far", &file);
            std::thread::sleep(Duration::from_secs(2));
            drop(recorder);
            let peak = meters.try_iter().last().map_or(0.0, |meter| meter.peak[0]);
            // Both tones have a level of 0.4. Taken together, as they are not steady enough to tell apart.
            let (_, level) = analyze(&file);
            println!("{name}, round {round}: {level}, the meter shows {peak}");
            (level, peak)
        };
        run("unmute");
        let near = |a: f32, b: f32| (a - b).abs() < 0.02 * b;
        let (open, peak) = hear("open");
        assert!(
            near(open, 0.4 * 2.0_f32.sqrt()) && near(peak, 0.4),
            "{open}"
        );
        for _ in 0..3 {
            run("volume_down");
        }
        // 6 dB, for both. With 12 for the one that the application carries it would be 0.395.
        let (quiet, quiet_peak) = hear("quiet");
        assert!(near(quiet / open, 0.501), "{quiet} of {open}");
        assert!(near(quiet_peak / peak, 0.501), "{quiet_peak} of {peak}");
        for _ in 0..3 {
            run("volume_up");
        }
        run("mute");
        let (level, peak) = hear("muted");
        assert!(level < 1e-5 && peak < 1e-5, "{level}, {peak}");
        app.services.save_settings();
        app.services.shutdown();
    }
}

/// A voice in the channel of a game: heard while it is on, with no click on the way there and back, and its
/// noise ends with the game.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_voice_changes_a_game() {
    let _devices = Devices::new();
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    let app = start(folder);
    let services = &app.services;
    let target = DeviceRef::Channel("game".into());
    let rule = RoutingRule::playback("Celeste", target);
    let add = |routing: &mut RoutingConfig| routing.rules.push(rule);
    services.settings.update::<RoutingConfig>(add).unwrap();
    eventually("the channel", || channel_of(&app, "game").is_some());
    let game = channel_of(&app, "game").unwrap();
    let voice = &services.voice;
    let playing = application(folder, "Celeste");
    std::thread::sleep(Duration::from_secs(3));

    let hear = |name: &str| {
        let file = folder.join(format!("{name}.raw"));
        let recorder = record_output("test.out", &file);
        std::thread::sleep(Duration::from_millis(1_500));
        (recorder, file)
    };
    // Between two samples that are next to each other. A tone of 740 Hz at this level has 0.04.
    let step = |file: &Path| {
        let bytes = std::fs::read(file).unwrap();
        let frames = bytes.as_chunks::<8>().0.iter();
        let left: Vec<f32> = frames
            .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
            .collect();
        // The recording begins in the middle of the tone.
        let steps = left[RATE as usize / 2..].windows(2);
        steps
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, |a, b| a.max(b))
    };
    let (recorder, file) = hear("before");
    drop(recorder);
    let before = (analyze(&file), step(&file));

    voice.choose("Chipmunk").unwrap();
    voice.off().unwrap();
    let (recorder, file) = hear("on");
    voice.set_on(game, true).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    drop(recorder);
    let on = (analyze(&file), step(&file));

    let (recorder, file) = hear("off");
    voice.set_on(game, false).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    drop(recorder);
    let off = (analyze(&file), step(&file));
    println!("before {before:?}, on {on:?}, off {off:?}");
    let ((frequency, _), _) = before;
    assert!((frequency - 440.0).abs() <= 6.0, "{frequency}");
    // Nine semitones higher.
    let ((frequency, level), highest) = on;
    assert!((frequency - 740.0).abs() <= 12.0 && level > 0.2, "{on:?}");
    assert!(highest < 0.08, "{on:?}");
    let ((frequency, _), highest) = off;
    assert!((frequency - 440.0).abs() <= 6.0, "{off:?}");
    assert!(highest < 0.08, "{off:?}");

    voice.set_on(game, true).unwrap();
    voice.choose("Radio").unwrap();
    drop(playing);
    std::thread::sleep(Duration::from_secs(1));
    let (recorder, file) = hear("noise");
    drop(recorder);
    let (_, noise) = analyze(&file);
    std::thread::sleep(Duration::from_secs(4));
    let (recorder, file) = hear("silence");
    drop(recorder);
    let (_, silence) = analyze(&file);
    println!("the noise has {noise}, and later {silence}");
    assert!(noise > 1e-4 && silence < 1e-6, "{noise}, {silence}");
    app.services.shutdown();
}

/// The effects of the channel of the routes, switched while two routes play: one that the audio server carries
/// and one that the application plays into its output. No hole that is long, nothing while they are muted, and
/// the two do not come out at each other's destination. It prints how late the effects are.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_the_routes_have_effects() {
    let _devices = Devices::with(&[("test.far", "Audio/Sink"), ("test.near", "Audio/Sink")]);
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    let to = |name: &str| RouteDestination::Output {
        device: RouteDevice {
            name: Some(name.into()),
            label: name.into(),
        },
    };
    let talk = RouteSource::App {
        app: AppRef {
            name: "Talk".into(),
            ..AppRef::default()
        },
        title: None,
    };
    let sounds = RouteSource::Deck {
        sound: DeckSound::Soundboard,
    };
    let app = start(folder);
    let services = &app.services;
    services
        .settings
        .update::<RoutingConfig>(|routing| {
            routing.routes = vec![
                AudioRoute::new("talk", talk, to("test.far")),
                AudioRoute::new("sounds", sounds, to("test.near")),
            ];
        })
        .unwrap();
    let playing = application(folder, "Talk");
    play(&app, folder, 120);
    let is_active = || {
        let routes = services.routes.list();
        let is_well =
            |route: &RouteInfo| route.health == RouteHealth::Active && route.warning.is_none();
        routes.len() == 2 && routes.iter().all(is_well)
    };
    eventually("the routes", is_active);
    std::thread::sleep(Duration::from_secs(1));

    let target = ChainTarget::Channel(services.audio.routes_channel().unwrap());
    let set = |gain_db: f32, on: bool| {
        let edit = |chain: &mut ChainHandle| {
            let effect = GainParams { gain_db };
            match chain.nodes().first().map(|node| node.id) {
                Some(id) => chain.set_config(id, effect.into()).unwrap(),
                None => {
                    chain.add(effect).unwrap();
                }
            }
            chain.set_enabled(on);
        };
        services.audio.with_chain(target, edit).unwrap();
    };
    // Both destinations over a change.
    let hear = |name: &str, change: &dyn Fn()| {
        let files = ["far", "near"].map(|end| folder.join(format!("{name}-{end}.raw")));
        let recorders = [("test.far", &files[0]), ("test.near", &files[1])]
            .map(|(output, file)| record_output(output, file));
        std::thread::sleep(Duration::from_millis(1_500));
        change();
        std::thread::sleep(Duration::from_secs(4));
        drop(recorders);
        files.map(|file| {
            let (frequency, level) = analyze(&file);
            let left = left_of(&file);
            // The recording begins in the middle of the tone.
            let left = &left[RATE as usize / 2..];
            let steps = left.windows(2).map(|w| (w[1] - w[0]).abs());
            let step = steps.fold(0.0f32, f32::max);
            let mut hole = 0;
            let mut longest = 0;
            for sample in left {
                hole = if sample.abs() < 1e-4 { hole + 1 } else { 0 };
                longest = longest.max(hole);
            }
            let hole = longest as f32 * 1_000.0 / RATE as f32;
            println!("{name}: {frequency} Hz at {level}, a step of {step}, {hole} ms of silence");
            (file, level, hole)
        })
    };
    // A computer that is busy leaves gaps in any recording, so this is less strict than it could be.
    let near = |a: f32, b: f32| (a - b).abs() < 0.1 * b;
    let check = |heard: [(PathBuf, f32, f32); 2], level: f32| {
        for ((file, _, hole), [own, other]) in
            heard.into_iter().zip([[440.0, 660.0], [660.0, 440.0]])
        {
            let (own, other) = (usual_level(&file, own), usual_level(&file, other));
            assert!(near(own, level), "{own} instead of {level}");
            assert!(other < 0.1 * level, "{other} of the other route");
            assert!(hole < 300.0, "{hole} ms");
        }
    };
    check(hear("none", &|| {}), 0.4);
    check(hear("on", &|| set(-12.0, true)), 0.1);
    check(hear("edited", &|| set(-6.0, true)), 0.2);
    let run = |id: &str| {
        let invocation = Invocation::new(format!("mixer.channel.app-router.{id}"));
        services.commands.invoke(&invocation).unwrap();
    };
    for _ in 0..3 {
        run("volume_down");
    }
    check(hear("quieter", &|| {}), 0.1);
    run("mute");
    std::thread::sleep(Duration::from_millis(500));
    for (_, level, _) in hear("muted", &|| {}) {
        assert!(level < 1e-6, "{level}");
    }
    run("unmute");
    for _ in 0..3 {
        run("volume_up");
    }
    check(hear("off", &|| set(-6.0, false)), 0.4);
    check(hear("on again", &|| set(-6.0, true)), 0.2);
    assert!(is_active());

    // How late the effects are: both ways of one sound in one recording, on its two sides.
    drop(playing);
    let bursts = folder.join("bursts.wav");
    write_bursts(&bursts, 20);
    let _playing = Recorder(
        Command::new("paplay")
            .arg("--client-name=Talk")
            .arg(&bursts)
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    eventually("the route", is_active);
    for on in [false, true] {
        set(0.0, on);
        std::thread::sleep(Duration::from_secs(3));
        let file = folder.join(format!("delay-{on}.raw"));
        let probe = r#"{ "node.name": "Probe", "node.autoconnect": false }"#;
        let recorder = Recorder(
            Command::new("pw-cat")
                .args(["--record", "--raw", "--format", "f32", "--channels", "2"])
                .args(["--rate", "48000", "-P", probe])
                .arg(&file)
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let ports = || run_quietly("pw-link", &["--input"]);
        eventually("the probe", || ports().contains("Probe:input_FR"));
        run_quietly("pw-link", &["Talk:output_FL", "Probe:input_FL"]);
        run_quietly("pw-link", &["test.far:monitor_FL", "Probe:input_FR"]);
        std::thread::sleep(Duration::from_secs(5));
        drop(recorder);
        let bytes = std::fs::read(&file).unwrap();
        let sides = [0, 4].map(|at| {
            let frames = bytes.as_chunks::<8>().0.iter();
            let side: Vec<f32> = frames
                .map(|frame| f32::from_le_bytes(frame[at..at + 4].try_into().unwrap()))
                .collect();
            onsets(&side)
        });
        // Each burst with the nearest one on the other side.
        let delays: Vec<f32> = (sides[0].iter())
            .filter_map(|start| {
                let late = sides[1].iter().map(|other| *other as f32 - *start as f32);
                let late = late.min_by(|a, b| a.abs().total_cmp(&b.abs()))?;
                Some(late * 1_000.0 / RATE as f32)
            })
            .collect();
        println!("effects {on}: late by {delays:?} ms");
        assert!(delays.len() >= 3);
        let highest = delays.iter().copied().fold(0.0f32, f32::max);
        match on {
            false => assert!(highest < 15.0, "{highest}"),
            true => assert!(highest < 100.0, "{highest}"),
        }
    }
    app.services.shutdown();
}

fn run_quietly(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// How loud a tone usually is in the last second, which a few gaps do not change.
fn usual_level(file: &Path, frequency: f32) -> f32 {
    // Whole waves of every tone here.
    let part = RATE as usize / 20;
    let left = left_of(file);
    let last = &left[left.len() - part * 20..];
    let mut levels: Vec<f32> = (last.chunks(part))
        .map(|part| {
            let waves = part.iter().enumerate().map(|(at, sample)| {
                let phase = at as f32 * frequency / RATE as f32;
                let (sin, cos) = (phase.fract() * std::f32::consts::TAU).sin_cos();
                (sample * sin, sample * cos)
            });
            let (re, im) = waves.fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
            f32::hypot(re, im) * 2.0 / part.len() as f32
        })
        .collect();
    levels.sort_by(f32::total_cmp);
    levels[levels.len() / 2]
}

fn left_of(file: &Path) -> Vec<f32> {
    let bytes = std::fs::read(file).unwrap();
    let frames = bytes.as_chunks::<8>().0.iter();
    frames
        .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
        .collect()
}

/// Where a sound begins after a tenth of a second of silence.
fn onsets(samples: &[f32]) -> Vec<usize> {
    let mut quiet = 0;
    let mut found = Vec::new();
    for (at, sample) in samples.iter().enumerate() {
        if sample.abs() < 0.01 {
            quiet += 1;
            continue;
        }
        if quiet > RATE / 10 {
            found.push(at);
        }
        quiet = 0;
    }
    found
}

/// A tone for a tenth of each second.
fn write_bursts(file: &Path, seconds: u32) {
    write_tone(file, 1_000.0, seconds);
    let mut wav = std::fs::read(file).unwrap();
    for (at, frame) in wav[44..].chunks_mut(4).enumerate() {
        if at as u32 % RATE > RATE / 10 {
            frame.fill(0);
        }
    }
    std::fs::write(file, wav).unwrap();
}
