//! The whole way of a sound, through a real PipeWire: the soundboard plays it, and whoever records
//! from the default microphone of the system hears it.
//!
//! It changes the default devices, so it runs only in a session of its own:
//!
//! ```sh
//! crates/deck-routing/tests/private-pipewire.sh \
//!     cargo test -p rizzy-deck --test system_microphone -- --ignored
//! ```
#![cfg(target_os = "linux")]

use deck_audio::{Endpoint, SourceConfig, StreamState};
use deck_routing::MicrophoneState;
use rizzy_deck::services::Backends;
use rizzy_deck::services::headless::Headless;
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

struct Recorder(Child);

impl Recorder {
    /// A call that was not told which microphone to use.
    fn start(file: &Path) -> Self {
        let child = Command::new("pw-cat")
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

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_call_hears_the_soundboard() {
    assert!(
        std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some(),
        "this changes the default microphone: run it with private-pipewire.sh"
    );
    for (name, class) in [
        ("test.mic", "Audio/Source/Virtual"),
        ("test.out", "Audio/Sink"),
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
    run("pactl", &["set-default-source", "test.mic"]);
    run("pactl", &["set-default-sink", "test.out"]);
    eventually("the default", || default_source() == "test.mic");

    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = Backends {
        routing: Some(Arc::new(|| {
            Ok(deck_routing::open_backend(deck_routing::DEFAULT_NAMESPACE).unwrap())
        })),
        audio: Some(Arc::new(|| Ok(Box::new(deck_audio::SystemBackend::new())))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    let services = app.services.clone();
    eventually("the takeover", || {
        services.routing.system_microphone().state == MicrophoneState::Active
    });
    assert_eq!(default_source(), "rizzy_deck.microphone");
    let inherited = services.routing.system_microphone().inherited.unwrap();
    assert_eq!(inherited.name, "test.mic");

    // Nothing is chosen anywhere: a sound is played, and the call hears it.
    let tone = folder.path().join("tone.wav");
    write_tone(&tone, 660.0, 30);
    let pad = services.soundpad.pad().unwrap();
    let board = pad.library(|library| library.current_board().id.clone());
    let sound = pad.import_files(&board, [tone]).remove(0).unwrap();
    let file = folder.path().join("call.raw");
    let call = Recorder::start(&file);
    pad.trigger(&sound).unwrap();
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
    for name in ["test.mic", "test.out"] {
        run("pw-cli", &["destroy", name]);
    }
}
