//! Tests against a running PipeWire, with real streams of `pw-cat`.
//!
//! They are ignored by default. The ones that only add devices of their own are safe in the session
//! of someone who is listening to something:
//!
//! ```sh
//! cargo test -p deck-routing --test pipewire -- --ignored
//! ```
//!
//! The ones that change the default devices, mute the microphone or touch every application do
//! nothing there. They need the throwaway session of a script:
//!
//! ```sh
//! crates/deck-routing/tests/private-pipewire.sh \
//!     cargo test -p deck-routing --test pipewire -- --ignored --test-threads 1
//! ```
#![cfg(target_os = "linux")]

use deck_routing::*;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: f32 = 48_000.0;

fn open(namespace: &str) -> Arc<dyn RoutingBackend> {
    open_backend(namespace).expect("PipeWire is running")
}

fn options(namespace: &str) -> RouterOptions {
    RouterOptions {
        namespace: namespace.into(),
        state_file: None,
    }
}

/// Whether this is the throwaway session.
fn is_private() -> bool {
    let private = std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some();
    if !private {
        eprintln!("skipped: run it with tests/private-pipewire.sh");
    }
    private
}

#[track_caller]
fn eventually<T>(what: &str, find: impl Fn() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(found) = find() {
            return found;
        }
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A program that plays or records, killed when dropped.
struct Stream(Child);

impl Stream {
    fn new(mode: &str, app: &str, target: Option<&str>, file: &Path) -> Self {
        let properties = format!("{{ \"application.name\": \"{app}\" }}");
        let mut command = Command::new("pw-cat");
        command
            .args([mode, "--raw", "--format", "f32", "--channels", "2"])
            .args(["--rate", "48000", "-P", &properties]);
        if let Some(target) = target {
            command.args(["--target", target]);
        }
        command.arg(file).stdin(Stdio::null());
        Self(command.spawn().expect("pw-cat is installed"))
    }

    fn node(&self, backend: &dyn RoutingBackend) -> Node {
        let pid = self.0.id();
        eventually("the stream", || {
            let graph = backend.graph();
            let node = graph.nodes.values().find(|n| {
                n.app.process_id == Some(pid)
                    && n.stream_direction().is_some()
                    && !graph.devices_of(n.id).is_empty()
            });
            node.cloned()
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Writes stereo samples of a sine wave.
fn write_sine(file: &Path, frequency: f32, amplitude: f32, seconds: f32) {
    let frames = (RATE * seconds) as usize;
    let sample = |i: usize| {
        let phase = i as f32 * frequency / RATE;
        (phase.fract() * std::f32::consts::TAU).sin() * amplitude
    };
    let bytes = (0..frames).flat_map(|i| [sample(i).to_le_bytes(); 2]);
    std::fs::write(file, bytes.flatten().collect::<Vec<_>>()).unwrap();
}

/// The frequency and amplitude of the last half second of a stereo recording.
fn analyze(file: &Path) -> (f32, f32) {
    let bytes = std::fs::read(file).unwrap();
    let left: Vec<f32> = bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
        .collect();
    let half = RATE as usize / 2;
    assert!(left.len() > half, "only {} frames", left.len());
    let tail = &left[left.len() - half..];
    let rising = tail.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
    let mean_square = tail.iter().map(|s| s * s).sum::<f32>() / half as f32;
    (rising.count() as f32 * 2.0, (mean_square * 2.0).sqrt())
}

fn devices_named(prefix: &str) -> Vec<String> {
    let graph = open("observer").snapshot().unwrap();
    let names = graph.nodes.values().map(|n| n.name.clone());
    names.filter(|n| n.starts_with(prefix)).collect()
}

/// What the crate is for: an application plays into a channel, is moved, and a recording from the
/// virtual microphone holds its sound.
#[test]
#[ignore = "needs PipeWire"]
fn sound_goes_from_an_application_to_the_virtual_microphone() {
    let dir = tempfile::tempdir().unwrap();
    let backend = open("rizzy-test-sound");
    let config = RoutingConfig {
        device_prefix: "Rizzy Test".into(),
        ..RoutingConfig::default()
    };
    let router = Router::start(backend.clone(), config, options("rizzy-test-sound")).unwrap();
    assert_eq!(router.reconcile(), []);
    assert_eq!(router.devices().len(), 8);

    // What applications see, from a fresh look at the server.
    let graph = backend.snapshot().unwrap();
    let microphone = graph.node_by_name("rizzy_test_sound.microphone").unwrap();
    assert_eq!(microphone.description, "Rizzy Test Microphone");
    assert_eq!(microphone.class, NodeClass::Source);
    assert!(microphone.is_virtual);
    let channel = |id: &str| DeviceRef::Channel(id.into());
    let node = |device: &DeviceRef| router.resolve(device, Direction::Playback).unwrap();
    let (game, music) = (node(&channel("game")), node(&channel("music")));
    let feed = node(&DeviceRef::Microphone);
    assert!(graph.is_linked(feed.id, microphone.id));

    let sine = dir.path().join("sine.raw");
    write_sine(&sine, 440.0, 0.5, 20.0);
    let player = Stream::new("--playback", "Rizzy Player", Some(&game.name), &sine);
    let stream = player.node(backend.as_ref());
    assert_eq!(stream.app.name, "Rizzy Player");
    assert_eq!(stream.app.binary, "pw-cat");
    assert!(backend.snapshot().unwrap().is_linked(stream.id, game.id));

    router
        .move_stream(stream.id, Some(&channel("music")))
        .unwrap();
    let graph = backend.snapshot().unwrap();
    assert!(graph.is_linked(stream.id, music.id));
    assert!(!graph.is_linked(stream.id, game.id));

    // The mixer would do this part; here the channel goes straight to the microphone.
    backend.link_nodes(music.id, feed.id).unwrap();
    let record = |level: f32| {
        backend.set_volume(stream.id, level).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let file = dir.path().join("recording.raw");
        let recorder = Stream::new("--record", "Rizzy Recorder", Some(&microphone.name), &file);
        let node = recorder.node(backend.as_ref());
        assert!(backend.graph().is_linked(microphone.id, node.id));
        assert!(!node.captures_monitor);
        std::thread::sleep(Duration::from_millis(1200));
        drop(recorder);
        analyze(&file)
    };
    let (frequency, amplitude) = record(1.0);
    assert!((frequency - 440.0).abs() <= 4.0, "{frequency} Hz");
    assert!((amplitude - 0.5).abs() < 0.01, "{amplitude}");
    // 120 percent is 1.2 cubed.
    let (_, amplitude) = record(1.2);
    assert!((amplitude - 0.5 * 1.728).abs() < 0.01, "{amplitude}");
    // The channel's own volume counts as well.
    backend.set_volume(music.id, 0.5).unwrap();
    let (_, amplitude) = record(1.0);
    assert!((amplitude - 0.0625).abs() < 0.005, "{amplitude}");
    backend.set_mute(music.id, true).unwrap();
    let (_, amplitude) = record(1.0);
    assert!(amplitude < 1e-4, "{amplitude}");

    backend.unlink_nodes(music.id, feed.id).unwrap();
    assert!(!backend.snapshot().unwrap().is_linked(music.id, feed.id));
    drop(player);
    assert_eq!(router.shutdown(), []);
    assert_eq!(devices_named("rizzy_test_sound"), [""; 0]);
}

#[test]
#[ignore = "needs PipeWire"]
fn a_rule_moves_a_stream_when_it_appears() {
    let dir = tempfile::tempdir().unwrap();
    let silence = dir.path().join("silence.raw");
    write_sine(&silence, 440.0, 0.0, 20.0);
    let backend = open("rizzy-test-rule");
    let config = RoutingConfig {
        rules: vec![RoutingRule::playback(
            "rizzy r*",
            DeviceRef::Channel("music".into()),
        )],
        ..RoutingConfig::default()
    };
    let router = Router::start(backend.clone(), config, options("rizzy-test-rule")).unwrap();
    assert_eq!(router.reconcile(), []);
    let node = |id: &str| {
        let device = DeviceRef::Channel(id.into());
        router.resolve(&device, Direction::Playback).unwrap()
    };
    let (game, music) = (node("game"), node("music"));
    let on = |stream: &Stream, device: &Node| {
        let id = stream.node(backend.as_ref()).id;
        backend.graph().is_linked(id, device.id).then_some(())
    };
    let ruled = Stream::new("--playback", "Rizzy Ruled", Some(&game.name), &silence);
    let other = Stream::new("--playback", "Rizzy Other", Some(&game.name), &silence);
    eventually("the move", || on(&ruled, &music));
    assert_eq!(on(&other, &game), Some(()));
    // Without the rule it goes back to where it wanted to be.
    router.set_config(RoutingConfig::default());
    eventually("the move back", || on(&ruled, &game));
}

/// Leaves devices behind. Only does so for the test below.
#[test]
#[ignore = "a helper of another test"]
fn crash() {
    if std::env::var_os("RIZZY_TEST_CRASH").is_some() {
        let backend = open("rizzy-test-crash");
        let config = RoutingConfig::default();
        let router = Router::start(backend, config, options("rizzy-test-crash")).unwrap();
        assert_eq!(router.reconcile(), []);
        std::process::abort();
    }
}

#[test]
#[ignore = "needs PipeWire"]
fn devices_of_a_crashed_process_are_removed() {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash", "--ignored"])
        .env("RIZZY_TEST_CRASH", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
    assert_eq!(devices_named("rizzy_test_crash").len(), 8);
    // Another namespace has no business with them.
    assert_eq!(open("rizzy-test-other").reclaim_stale().unwrap(), [""; 0]);
    let backend = open("rizzy-test-crash");
    assert_eq!(backend.reclaim_stale().unwrap().len(), 8);
    assert_eq!(devices_named("rizzy_test_crash"), [""; 0]);

    // A device that is in use by its owner stays.
    let spec = DeviceSpec::stereo("rizzy_test_crash.x", "X", Direction::Playback);
    let device = backend.create_device(&spec).unwrap();
    assert_eq!(backend.create_device(&spec).unwrap(), device);
    assert_eq!(backend.reclaim_stale().unwrap(), [""; 0]);
    let taken = open("rizzy-test-other").create_device(&spec);
    assert!(matches!(taken, Err(RoutingError::NameTaken { .. })));
    backend.remove_device(&device).unwrap();
    backend.remove_device(&device).unwrap();
}

#[test]
#[ignore = "needs PipeWire"]
fn mistakes_are_errors() {
    let backend = open("rizzy-test-errors");
    let nowhere = NodeId(4_000_000);
    let missing = |result: Result<()>| matches!(result, Err(RoutingError::NotFound(_)));
    assert!(missing(backend.set_volume(nowhere, 1.0)));
    assert!(missing(backend.set_mute(nowhere, true)));
    assert!(missing(backend.move_stream(nowhere, None)));
    assert!(missing(
        backend.link_ports(PortId(4_000_000), PortId(4_000_001))
    ));
    assert_eq!(
        backend.unlink_ports(PortId(4_000_000), PortId(4_000_001)),
        Ok(())
    );
    let spec = DeviceSpec::stereo("rizzy_test_errors.x", "X", Direction::Playback);
    let device = backend.create_device(&spec).unwrap();
    for level in [2.5, -0.1, f32::NAN] {
        let result = backend.set_volume(device.node, level);
        assert!(matches!(result, Err(RoutingError::Invalid(_))), "{level}");
    }
    assert!(backend.move_stream(device.node, None).is_err());
    // The session manager does not remember what a device of ours was set to.
    backend.set_volume(device.node, 0.3).unwrap();
    backend.set_mute(device.node, true).unwrap();
    backend.remove_device(&device).unwrap();
    let device = backend.create_device(&spec).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let volume = backend.snapshot().unwrap().nodes[&device.node].volume;
    let full = Volume {
        level: 1.0,
        muted: false,
    };
    assert_eq!(volume, Some(full));
    backend.remove_device(&device).unwrap();
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_defaults_are_set_and_restored() {
    if !is_private() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let silence = dir.path().join("silence.raw");
    write_sine(&silence, 440.0, 0.0, 20.0);
    let backend = open("rizzy-test-defaults");
    // Stands for the hardware.
    let speakers = DeviceSpec::stereo("test.speakers", "Speakers", Direction::Playback);
    let microphone = DeviceSpec::stereo("test.mic", "Mic", Direction::Recording);
    let hardware = [&speakers, &microphone].map(|s| backend.create_device(s).unwrap());
    backend
        .set_default(Direction::Playback, Some("test.speakers"))
        .unwrap();
    let player = Stream::new("--playback", "Rizzy Player", None, &silence);
    let on = |device: &str| {
        let stream = player.node(backend.as_ref());
        let graph = backend.graph();
        let device = graph.node_by_name(device)?;
        graph.is_linked(stream.id, device.id).then_some(())
    };
    eventually("playing on the speakers", || on("test.speakers"));

    let config = RoutingConfig {
        default_sink: Some(DeviceRef::Channel("system".into())),
        default_source: Some(DeviceRef::Microphone),
        ..RoutingConfig::default()
    };
    let router = Router::start(
        backend.clone(),
        config,
        RouterOptions {
            state_file: Some(dir.path().join("defaults.json")),
            ..options("rizzy-test-defaults")
        },
    )
    .unwrap();
    assert_eq!(router.reconcile(), []);
    let graph = backend.snapshot().unwrap();
    let system = "rizzy_test_defaults.channel.system";
    assert_eq!(graph.defaults.sink.as_deref(), Some(system));
    let ours = Some("rizzy_test_defaults.microphone");
    assert_eq!(graph.defaults.source.as_deref(), ours);
    eventually("following the default", || on(system));

    assert_eq!(router.shutdown(), []);
    let graph = backend.snapshot().unwrap();
    let sink = Some("test.speakers");
    assert_eq!(graph.configured_defaults.sink.as_deref(), sink);
    assert_eq!(graph.defaults.sink.as_deref(), sink);
    assert_eq!(graph.configured_defaults.source, None);
    eventually("playing on the speakers again", || on("test.speakers"));
    drop(player);
    backend.set_default(Direction::Playback, None).unwrap();
    for device in &hardware {
        backend.remove_device(device).unwrap();
    }
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_microphone_rules_and_automatic_modes() {
    if !is_private() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let silence = dir.path().join("silence.raw");
    write_sine(&silence, 440.0, 0.0, 30.0);
    let backend = open("rizzy-test-mic");
    let hardware = DeviceSpec::stereo("test.mic", "Mic", Direction::Recording);
    let hardware = backend.create_device(&hardware).unwrap();
    let speakers = DeviceSpec::stereo("test.speakers", "Speakers", Direction::Playback);
    let speakers = backend.create_device(&speakers).unwrap();
    backend
        .set_default(Direction::Recording, Some("test.mic"))
        .unwrap();
    backend
        .set_default(Direction::Playback, Some("test.speakers"))
        .unwrap();

    let microphone = MicControl::new(backend.as_ref());
    assert_eq!(microphone.node().unwrap().id, hardware.node);
    assert_eq!(microphone.toggle(), Ok(true));
    assert_eq!(microphone.toggle(), Ok(false));
    microphone.set_volume(1.5).unwrap();
    let level = |id| backend.snapshot().unwrap().nodes[&id].volume.unwrap().level;
    assert!((level(hardware.node) - 1.5).abs() < 0.01);

    let app = |name: &str| {
        let file = dir.path().join(name);
        let stream = Stream::new("--record", name, None, &file);
        let id = stream.node(backend.as_ref()).id;
        (stream, id)
    };
    let (_discord, discord) = app("Discord");
    let (_vesktop, vesktop) = app("Vesktop");
    let rules: MicRules = "!vesktop, all".parse().unwrap();
    assert_eq!(microphone.apply_rules(&rules, 1.1), Ok(2));
    assert!((level(discord) - 1.1).abs() < 0.01);
    assert_eq!(level(vesktop), 0.0);
    let rules: MicRules = "vesktop, !all".parse().unwrap();
    microphone.apply_rules(&rules, 1.0).unwrap();
    assert_eq!(level(discord), 0.0);
    assert!((level(vesktop) - 1.0).abs() < 0.01);

    let player = Stream::new("--playback", "Player", None, &silence);
    let player = (player.node(backend.as_ref()).id, player);
    let config = RoutingConfig {
        auto_capture: true,
        auto_streaming: true,
        ..RoutingConfig::default()
    };
    let router = Router::start(backend.clone(), config, options("rizzy-test-mic")).unwrap();
    assert_eq!(router.reconcile(), []);
    let id = |direction| {
        router
            .resolve(&DeviceRef::Microphone, direction)
            .unwrap()
            .id
    };
    let (feed, ours) = (id(Direction::Playback), id(Direction::Recording));
    let graph = backend.snapshot().unwrap();
    assert!(graph.is_linked(player.0, feed) && graph.is_linked(player.0, speakers.node));
    for app in [discord, vesktop] {
        assert!(graph.is_linked(ours, app) && graph.is_linked(hardware.node, app));
    }
    router.set_config(RoutingConfig::default());
    eventually("undoing the links", || {
        let graph = backend.graph();
        let links =
            graph.devices_of(player.0).contains(&feed) || graph.devices_of(discord).contains(&ours);
        (!links).then_some(())
    });
    let graph = backend.snapshot().unwrap();
    assert!(graph.is_linked(player.0, speakers.node));
    assert!(graph.is_linked(hardware.node, discord));
    drop(router);
    drop(player);
    for direction in [Direction::Playback, Direction::Recording] {
        backend.set_default(direction, None).unwrap();
    }
    backend.remove_device(&hardware).unwrap();
    backend.remove_device(&speakers).unwrap();
}
