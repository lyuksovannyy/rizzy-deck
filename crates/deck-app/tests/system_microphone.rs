//! The whole way of a sound, through a real PipeWire: the soundboard plays it, and whoever records
//! from the default microphone of the system hears it.
//!
//! It changes the default devices, so it runs only in a session of its own:
//!
//! ```sh
//! crates/deck-routing/tests/private-pipewire.sh \
//!     cargo test -p rizzy-deck --test system_microphone -- --ignored --test-threads 1
//! ```
#![cfg(target_os = "linux")]

use deck_audio::{DeviceId, DeviceSelection, Endpoint, SourceConfig, StreamState};
use deck_routing::MicrophoneState;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{Backends, ServiceId};
use std::path::Path;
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
        assert!(
            std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some(),
            "this changes the default microphone: run it with private-pipewire.sh"
        );
        let devices = [
            ("test.mic", "Audio/Source/Virtual"),
            ("test.out", "Audio/Sink"),
        ];
        for (name, class) in devices {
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
        Self(devices.map(|(name, _)| name).into())
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        for name in &self.0 {
            let _ = Command::new("pw-cli").args(["destroy", name]).status();
        }
    }
}

/// The application with the audio system of the session.
fn start(folder: &Path) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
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
