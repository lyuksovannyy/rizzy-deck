//! Tests against a running PipeWire, with real streams of `pw-cat`.
//!
//! They are ignored by default. The ones that only add devices of their own are safe in the session
//! of someone who is listening to something:
//!
//! ```sh
//! cargo test -p deck-routing --test pipewire -- --ignored --skip private_
//! ```
//!
//! The ones that change the default devices, mute the microphone or touch every application fail
//! there. They need the throwaway session of a script:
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
        ..RouterOptions::default()
    }
}

/// The default configuration, without the change of the system's microphone, which would reach
/// whoever is listening.
fn settings() -> RoutingConfig {
    RoutingConfig {
        system_microphone: false,
        ..RoutingConfig::default()
    }
}

/// Fails outside of the throwaway session: a test that did nothing must not look like one that
/// passed.
#[track_caller]
fn require_private() {
    assert!(
        std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some(),
        "this test changes the audio session, so it runs only in one of its own:\n  \
         crates/deck-routing/tests/private-pipewire.sh cargo test -p deck-routing --test pipewire \
         -- --ignored --test-threads 1"
    );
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

    /// One that the session manager does not connect to anything.
    fn unconnected(app: &str, file: &Path) -> Self {
        let properties =
            format!("{{ \"application.name\": \"{app}\", \"node.autoconnect\": false }}");
        let child = Command::new("pw-cat")
            .args(["--playback", "--raw", "--format", "f32", "--channels", "2"])
            .args(["--rate", "48000", "--target", "0", "-P", &properties])
            .arg(file)
            .stdin(Stdio::null())
            .spawn();
        Self(child.expect("pw-cat is installed"))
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
        ..settings()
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
    let program = stream.app.program.as_deref().and_then(Path::file_name);
    assert!(program.is_some_and(|file| file.to_string_lossy().starts_with("pw-")));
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
        ..settings()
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
    router.set_config(settings());
    eventually("the move back", || on(&ruled, &game));
}

/// A script stands in for the launcher, and its child for the game.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_rule_for_a_launcher_moves_what_it_starts() {
    use std::io::BufRead as _;
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let sine = dir.path().join("sine.raw");
    write_sine(&sine, 440.0, 0.1, 30.0);
    let script = dir.path().join("rizzy-launcher.sh");
    let play = "pw-cat --playback --raw --format f32 --channels 2 --rate 48000";
    let play =
        format!(r#"{play} -P '{{ "application.name": "Rizzy Game" }}' "$1" & echo $!; wait"#);
    std::fs::write(&script, play).unwrap();

    let backend = open("rizzy-test-launcher");
    // Somewhere else to play.
    let hardware = speakers(backend.as_ref());
    let rule = RoutingRule::playback("rizzy-launcher", DeviceRef::Channel("game".into()));
    let config = RoutingConfig {
        rules: vec![rule.with_children()],
        ..settings()
    };
    let options = options("rizzy-test-launcher");
    let router = Router::start(backend.clone(), config.clone(), options).unwrap();
    assert_eq!(router.reconcile(), []);
    let game = DeviceRef::Channel("game".into());
    let game = router.resolve(&game, Direction::Playback).unwrap().id;

    let launcher = Command::new("sh")
        .args([&script, &sine])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn();
    let mut launcher = Stream(launcher.unwrap());
    let output = launcher.0.stdout.take().unwrap();
    let mut line = String::new();
    std::io::BufReader::new(output)
        .read_line(&mut line)
        .unwrap();
    let child: u32 = line.trim().parse().unwrap();
    let on_game = || {
        let graph = backend.graph();
        let mut streams = graph.streams(Direction::Playback);
        let stream = streams.find(|n| n.app.process_id == Some(child))?.id;
        Some(graph.devices_of(stream).contains(&game))
    };
    eventually("the move", || on_game().filter(|on| *on));

    // The launcher ends, and the rule is changed: the game is still known.
    drop(launcher);
    let mut off = config.clone();
    off.rules[0].enabled = false;
    router.set_config(off);
    eventually("the way back", || on_game().filter(|on| !on));
    router.set_config(config);
    eventually("the second move", || on_game().filter(|on| *on));
    let _ = Command::new("kill").arg(child.to_string()).status();
    assert_eq!(router.shutdown(), []);
    backend.remove_device(&hardware).unwrap();
}

/// A script stands in for Steam. What it starts has a name that no rule knows.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_the_default_rules_sort_what_plays() {
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let sine = dir.path().join("sine.raw");
    write_sine(&sine, 440.0, 0.1, 30.0);
    let script = dir.path().join("steam");
    let play = "pw-cat --playback --raw --format f32 --channels 2 --rate 48000";
    let play = format!(r#"{play} -P '{{ "application.name": "Rizzy Game" }}' "$1" & wait"#);
    std::fs::write(&script, play).unwrap();

    let backend = open("rizzy-test-defaults");
    let hardware = speakers(backend.as_ref());
    let mut config = RoutingConfig {
        channels: RoutingConfig::default().channels,
        ..settings()
    };
    config.rules = vec![RoutingRule::playback(
        "*",
        DeviceRef::Channel("system".into()),
    )];
    let options = options("rizzy-test-defaults");
    let router = Router::start(backend.clone(), config.clone(), options).unwrap();
    assert_eq!(router.reconcile(), []);
    let launcher = Command::new("sh")
        .args([&script, &sine])
        .stdin(Stdio::null())
        .spawn();
    let launcher = Stream(launcher.unwrap());
    let _spotify = Stream::new("--playback", "Spotify", None, &sine);
    let _other = Stream::new("--playback", "Rizzy Other", None, &sine);
    let is_at = |app: &str, channel: &str| {
        let device = DeviceRef::Channel(channel.into());
        let device = router.resolve(&device, Direction::Playback)?.id;
        let graph = backend.graph();
        let mut streams = graph.streams(Direction::Playback);
        let stream = streams.find(|node| node.app.name == app)?.id;
        (graph.devices_of(stream) == [device].into()).then_some(())
    };
    for app in ["Rizzy Game", "Spotify", "Rizzy Other"] {
        eventually("the rule for everything", || is_at(app, "system"));
    }
    config.default_rules.enabled = Some(true);
    router.set_config(config);
    eventually("the game", || is_at("Rizzy Game", "game"));
    eventually("the music", || is_at("Spotify", "music"));
    assert_eq!(is_at("Rizzy Other", "system"), Some(()));
    let _ = Command::new("pkill")
        .args(["-P", &launcher.0.id().to_string()])
        .status();
    assert_eq!(router.shutdown(), []);
    backend.remove_device(&hardware).unwrap();
}

/// Leaves devices behind. Only does so for the test below.
#[test]
#[ignore = "a helper of another test"]
fn crash() {
    if std::env::var_os("RIZZY_TEST_CRASH").is_some() {
        let backend = open("rizzy-test-crash");
        let config = settings();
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
    fn missing<T>(result: Result<T>) -> bool {
        matches!(result, Err(RoutingError::NotFound(_)))
    }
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
    require_private();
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
        ..settings()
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
    require_private();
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
        ..settings()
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
    router.set_config(settings());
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

/// Stops or starts a server of the throwaway session.
fn control(action: &str, server: &str) {
    let script = std::env::var_os("RIZZY_PRIVATE_CONTROL").expect("set by the script");
    let status = Command::new(script).args([action, server]).status();
    assert!(status.unwrap().success(), "{action} {server}");
}

/// Creates a sink that stands for the hardware and makes it the default.
fn speakers(backend: &dyn RoutingBackend) -> VirtualDevice {
    let spec = DeviceSpec::stereo("test.speakers", "Speakers", Direction::Playback);
    let device = backend.create_device(&spec).unwrap();
    backend
        .set_default(Direction::Playback, Some("test.speakers"))
        .unwrap();
    device
}

fn names_of(graph: &Graph, stream: NodeId) -> Vec<String> {
    let devices = graph.devices_of(stream);
    devices
        .iter()
        .map(|d| graph.nodes[d].name.clone())
        .collect()
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_streams_stay_on_their_channels() {
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let silence = dir.path().join("silence.raw");
    write_sine(&silence, 440.0, 0.0, 60.0);
    let backend = open("rizzy-test-stay");
    let hardware = speakers(backend.as_ref());
    let system = || DeviceRef::Channel("system".into());
    let config = RoutingConfig {
        default_sink: Some(system()),
        rules: vec![RoutingRule::playback("Ruled", system())],
        ..settings()
    };
    let router = Router::start(backend.clone(), config, options("rizzy-test-stay")).unwrap();
    assert_eq!(router.reconcile(), []);
    let on = |stream: &Stream, device: &str| {
        let id = stream.node(backend.as_ref()).id;
        let name = format!("rizzy_test_stay.{device}");
        (names_of(&backend.snapshot().unwrap(), id) == [name]).then_some(())
    };
    let change = |change: &dyn Fn(&mut RoutingConfig)| {
        let mut config = router.config();
        change(&mut config);
        router.set_config(config);
        assert_eq!(router.reconcile(), []);
    };

    // It is on the rule's device already, but only because that is the default.
    let ruled = Stream::new("--playback", "Ruled", None, &silence);
    let id = ruled.node(backend.as_ref()).id;
    eventually("the rule", || {
        let target = backend.graph().node(id)?.target.clone();
        target.map(drop)
    });
    backend
        .set_default(Direction::Playback, Some("test.speakers"))
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(on(&ruled, "channel.system"), Some(()));

    // A channel made anew takes its streams along.
    let manual = Stream::new("--playback", "Manual", None, &silence);
    let id = manual.node(backend.as_ref()).id;
    let music = DeviceRef::Channel("music".into());
    router.move_stream(id, Some(&music)).unwrap();
    change(&|c| c.channels[1].name = "Tunes".into());
    eventually("following the channel", || on(&manual, "channel.music"));

    // A move to the microphone survives the end of a copy to it.
    change(&|c| {
        c.auto_capture = true;
        c.rules
            .push(RoutingRule::playback("Copied", DeviceRef::Microphone));
    });
    let copied = Stream::new("--playback", "Copied", None, &silence);
    eventually("the move", || on(&copied, "microphone_feed"));
    change(&|c| c.auto_capture = false);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(on(&copied, "microphone_feed"), Some(()));

    drop((ruled, manual, copied));
    assert_eq!(router.shutdown(), []);
    backend.set_default(Direction::Playback, None).unwrap();
    backend.remove_device(&hardware).unwrap();
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_stream_without_links_holds_nothing_up() {
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let silence = dir.path().join("silence.raw");
    write_sine(&silence, 440.0, 0.0, 30.0);
    let backend = open("rizzy-test-idle");
    let music = DeviceRef::Channel("music".into());
    let config = RoutingConfig {
        rules: vec![RoutingRule::playback("*", music)],
        ..settings()
    };
    let router = Router::start(backend.clone(), config, options("rizzy-test-idle")).unwrap();
    assert_eq!(router.reconcile(), []);
    let events = router.subscribe();
    let idle = Stream::unconnected("Idle", &silence);
    eventually("being told where to go", || {
        let graph = backend.graph();
        let mut streams = graph.streams(Direction::Playback);
        streams.find(|s| s.app.name == "Idle" && s.target.is_some())?;
        Some(())
    });
    let started = Instant::now();
    let _playing = Stream::new("--playback", "Playing", None, &silence);
    let next = || events.recv_timeout(Duration::from_secs(10)).unwrap();
    let mut news = std::iter::repeat_with(next);
    // The rule is about the idle one as well.
    let event = news
        .find(|event| *event != RouterEvent::WhyChanged)
        .unwrap();
    assert!(matches!(&event, RouterEvent::Routed { app, .. } if app == "Playing"));
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    drop(idle);
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_everything_comes_back_after_a_restart() {
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let silence = dir.path().join("silence.raw");
    write_sine(&silence, 440.0, 0.0, 60.0);
    let backend = open("rizzy-test-restart");
    let hardware = speakers(backend.as_ref());
    let config = RoutingConfig {
        rules: vec![RoutingRule::playback(
            "Player",
            DeviceRef::Channel("music".into()),
        )],
        ..settings()
    };
    let start = |config| {
        let options = options("rizzy-test-restart");
        Router::start(backend.clone(), config, options).unwrap()
    };
    // Before there is a session manager.
    control("stop", "wireplumber");
    eventually("the end of the session manager", || {
        (!backend.graph().has_session_manager).then_some(())
    });
    let router = start(config);
    let started = Instant::now();
    let errors = router.reconcile();
    assert!(matches!(&errors[..], [RoutingError::Unavailable(_)]));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(router.devices().is_empty());
    control("start", "wireplumber");
    let complete = || (router.devices().len() == 8).then_some(());
    eventually("devices with a session manager", complete);
    let is_routed = |player: &Stream| {
        let id = player.node(backend.as_ref()).id;
        let names = names_of(&backend.graph(), id);
        (names == ["rizzy_test_restart.channel.music"]).then_some(())
    };
    let player = Stream::new("--playback", "Player", None, &silence);
    eventually("the rule", || is_routed(&player));

    // A new session manager.
    control("stop", "wireplumber");
    eventually("the end of the session manager", || {
        (!backend.graph().has_session_manager).then_some(())
    });
    control("start", "wireplumber");
    eventually("another session manager", || {
        backend.graph().has_session_manager.then_some(())
    });
    std::thread::sleep(Duration::from_secs(1));
    eventually("the rule with a new session manager", || is_routed(&player));
    assert_eq!(router.reconcile(), []);
    drop(player);

    // A new server.
    for server in ["pipewire-pulse", "wireplumber", "pipewire"] {
        control("stop", server);
    }
    eventually("the end of the server", || {
        router.devices().is_empty().then_some(())
    });
    for server in ["pipewire", "wireplumber", "pipewire-pulse"] {
        control("start", server);
        std::thread::sleep(Duration::from_millis(300));
    }
    eventually("devices on the new server", complete);
    eventually("a state without errors", || {
        router.reconcile().is_empty().then_some(())
    });
    let ids = [Direction::Playback, Direction::Recording]
        .map(|d| router.resolve(&DeviceRef::Microphone, d).unwrap().id);
    assert!(backend.snapshot().unwrap().is_linked(ids[0], ids[1]));
    let player = Stream::new("--playback", "Player", None, &silence);
    eventually("the rule on the new server", || is_routed(&player));
    drop(player);
    assert_eq!(router.shutdown(), []);
    assert_eq!(devices_named("rizzy_test_restart"), [""; 0]);
    backend.set_default(Direction::Playback, None).unwrap();
    // It went away with the old server.
    backend.remove_device(&hardware).unwrap();
}

/// Changes volumes with whatever tool there is. The test below hides one.
#[test]
#[ignore = "a helper of another test"]
fn volumes_without_wpctl() {
    if std::env::var_os("RIZZY_TEST_NO_WPCTL").is_none() {
        return;
    }
    assert!(Command::new("wpctl").output().is_err(), "it is hidden");
    let dir = tempfile::tempdir().unwrap();
    let silence = dir.path().join("silence.raw");
    write_sine(&silence, 440.0, 0.0, 20.0);
    let backend = open("rizzy-test-pactl");
    assert!(backend.capabilities().device_volume);
    let sink = DeviceSpec::stereo("rizzy_test_pactl.sink", "Sink", Direction::Playback);
    let source = DeviceSpec::stereo("rizzy_test_pactl.mic", "Mic", Direction::Recording);
    let devices = [sink, source].map(|s| backend.create_device(&s).unwrap());
    let [sink, source] = devices.each_ref().map(|d| d.spec.name.as_str());
    let player = Stream::new("--playback", "Player", Some(sink), &silence);
    let file = dir.path().join("recording.raw");
    let recorder = Stream::new("--record", "Recorder", Some(source), &file);
    let streams = [&player, &recorder].map(|s| s.node(backend.as_ref()).id);
    for node in devices.iter().map(|d| d.node).chain(streams) {
        backend.set_volume(node, 1.5).unwrap();
        backend.set_mute(node, true).unwrap();
        let volume = || backend.snapshot().unwrap().nodes[&node].volume.unwrap();
        assert!((volume().level - 1.5).abs() < 0.01, "{:?}", volume());
        assert!(volume().muted);
        backend.set_mute(node, false).unwrap();
        assert!(!volume().muted);
    }
    for device in &devices {
        backend.remove_device(device).unwrap();
    }
}

#[test]
#[ignore = "needs PipeWire"]
fn volumes_work_with_pactl_alone() {
    // A PATH with links to everything else that the backend and the test need.
    let dir = tempfile::tempdir().unwrap();
    let path = std::env::var_os("PATH").unwrap();
    for tool in [
        "pw-dump",
        "pw-cli",
        "pw-link",
        "pw-metadata",
        "pw-cat",
        "pactl",
    ] {
        let mut files = std::env::split_paths(&path).map(|d| d.join(tool));
        let file = files.find(|f| f.is_file()).expect(tool);
        std::os::unix::fs::symlink(file, dir.path().join(tool)).unwrap();
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "volumes_without_wpctl", "--ignored"])
        .env("PATH", dir.path())
        .env("RIZZY_TEST_NO_WPCTL", "1")
        .status();
    assert!(status.unwrap().success());
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_the_desktop_is_what_plays_outside_the_channels() {
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let [loud, other] = [("loud", 440.0), ("other", 1_000.0)].map(|(name, frequency)| {
        let file = dir.path().join(name);
        write_sine(&file, frequency, 0.5, 30.0);
        file
    });
    let backend = open("rizzy-test-desktop");
    let hardware = speakers(backend.as_ref());
    let config = RoutingConfig {
        desktop_device: true,
        rules: vec![RoutingRule::playback(
            "Mixed",
            DeviceRef::Channel("music".into()),
        )],
        ..settings()
    };
    let router = Router::start(backend.clone(), config, options("rizzy-test-desktop")).unwrap();
    assert_eq!(router.reconcile(), []);
    let game = Stream::new("--playback", "Game", None, &loud);
    let mixed = Stream::new("--playback", "Mixed", None, &other);
    let names = |stream: &Stream| {
        let id = stream.node(backend.as_ref()).id;
        names_of(&backend.graph(), id)
    };
    eventually("the copy", || {
        let names = names(&game);
        let all = ["test.speakers", "rizzy_test_desktop.desktop"];
        (names.len() == 2 && all.iter().all(|n| names.iter().any(|m| m == n))).then_some(())
    });
    eventually("only the channel", || {
        (names(&mixed) == ["rizzy_test_desktop.channel.music"]).then_some(())
    });
    let recording = dir.path().join("recording");
    let target = "rizzy_test_desktop.desktop.monitor";
    let sink = Command::new("parec")
        .args([
            "--raw",
            "--format=float32le",
            "--channels=2",
            "--rate=48000",
        ])
        .args(["--latency-msec=50", &format!("--device={target}")])
        .stdout(std::fs::File::create(&recording).unwrap())
        .spawn();
    let mut recorder = sink.expect("parec is installed");
    std::thread::sleep(Duration::from_secs(2));
    recorder.kill().unwrap();
    recorder.wait().unwrap();
    let (frequency, amplitude) = analyze(&recording);
    assert!((frequency - 440.0).abs() < 5.0, "{frequency}");
    assert!((amplitude - 0.5).abs() < 0.05, "{amplitude}");

    router.set_config(settings());
    eventually("the end of the copy", || {
        (names(&game) == ["test.speakers"]).then_some(())
    });
    drop((game, mixed));
    assert_eq!(router.shutdown(), []);
    backend.set_default(Direction::Playback, None).unwrap();
    backend.remove_device(&hardware).unwrap();
}

fn route(id: &str, source: RouteSource, destination: RouteDestination) -> AudioRoute {
    AudioRoute::new(id, source, destination)
}

fn app(name: &str) -> AppRef {
    AppRef {
        name: name.into(),
        binary: String::new(),
        ..AppRef::default()
    }
}

fn plays(name: &str) -> RouteSource {
    RouteSource::App {
        app: app(name),
        title: None,
    }
}

/// Two tones, two devices and a router, in the throwaway session.
struct Stage {
    dir: tempfile::TempDir,
    backend: Arc<dyn RoutingBackend>,
    router: Router,
    hardware: Vec<VirtualDevice>,
}

const GAME: f32 = 440.0;
const VOICE: f32 = 1_000.0;

impl Stage {
    fn new(namespace: &str) -> Self {
        require_private();
        let dir = tempfile::tempdir().unwrap();
        write_sine(&dir.path().join("game"), GAME, 0.5, 60.0);
        write_sine(&dir.path().join("voice"), VOICE, 0.25, 60.0);
        let backend = open(namespace);
        let device = |name: &str, direction| {
            let spec = DeviceSpec::stereo(format!("test.{name}"), name, direction);
            backend.create_device(&spec).unwrap()
        };
        let hardware = vec![
            speakers(backend.as_ref()),
            device("headphones", Direction::Playback),
            device("mic", Direction::Recording),
        ];
        backend
            .set_default(Direction::Recording, Some("test.mic"))
            .unwrap();
        let config = RoutingConfig {
            channels: Vec::new(),
            microphone_device: false,
            stream_device: false,
            ..RoutingConfig::default()
        };
        let router = Router::start(backend.clone(), config, options(namespace)).unwrap();
        assert_eq!(router.reconcile(), []);
        Self {
            dir,
            backend,
            router,
            hardware,
        }
    }

    /// Speaks into the microphone: a null source has inputs.
    fn voice(&self) -> Stream {
        let voice = Stream::unconnected("Voice", &self.dir.path().join("voice"));
        let pid = voice.0.id();
        let node = eventually("the voice", || {
            let graph = self.backend.graph();
            let mut streams = graph.streams(Direction::Playback);
            let node = streams.find(|n| n.app.process_id == Some(pid))?.id;
            (!graph.ports_of(node, PortDirection::Output).is_empty()).then_some(node)
        });
        self.backend
            .link_nodes(node, self.hardware[2].node)
            .unwrap();
        voice
    }

    fn game(&self) -> Stream {
        Stream::new("--playback", "Game", None, &self.dir.path().join("game"))
    }

    fn call(&self, name: &str) -> Recorder {
        let file = self.dir.path().join(format!("{name}.raw"));
        Recorder {
            _stream: Stream::new("--record", "Call", None, &file),
            file,
        }
    }

    /// What a device plays or records.
    fn listen(&self, device: &str) -> Vec<f32> {
        let file = self.dir.path().join("listen.raw");
        let recorder = Command::new("parec")
            .args(["--raw", "--format=float32le", "--channels=2"])
            .args(["--rate=48000", "--latency-msec=50"])
            .arg(format!("--device={device}"))
            .stdout(std::fs::File::create(&file).unwrap())
            .spawn();
        let mut recorder = recorder.expect("parec is installed");
        std::thread::sleep(Duration::from_millis(1500));
        recorder.kill().unwrap();
        recorder.wait().unwrap();
        tail(&file)
    }

    fn set(&self, routes: Vec<AudioRoute>) {
        let config = RoutingConfig {
            routes,
            ..self.router.config()
        };
        self.router.set_config(config);
        assert_eq!(self.router.reconcile(), []);
    }

    fn wait_for(&self, id: &str, wanted: RouteState) {
        eventually(&format!("{wanted:?}"), || {
            (self.router.route_statuses().get(id)?.state == wanted).then_some(())
        });
    }

    fn end(self) {
        assert_eq!(self.router.shutdown(), []);
        for direction in [Direction::Playback, Direction::Recording] {
            self.backend.set_default(direction, None).unwrap();
        }
        for device in &self.hardware {
            self.backend.remove_device(device).unwrap();
        }
    }
}

struct Recorder {
    _stream: Stream,
    file: std::path::PathBuf,
}

impl Recorder {
    /// What it has heard lately.
    fn hears(&self) -> Vec<f32> {
        std::thread::sleep(Duration::from_millis(1200));
        tail(&self.file)
    }
}

/// The left side of the last half second of a stereo recording.
fn tail(file: &Path) -> Vec<f32> {
    let bytes = std::fs::read(file).unwrap();
    let frames = bytes.as_chunks::<8>().0;
    let left = frames
        .iter()
        .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()));
    let half = RATE as usize / 2;
    let left: Vec<f32> = left.collect();
    assert!(left.len() > half, "only {} frames", left.len());
    left[left.len() - half..].to_vec()
}

/// How loud one frequency is in a sound that may have others.
fn tone(sound: &[f32], frequency: f32) -> f32 {
    let step = std::f64::consts::TAU * f64::from(frequency) / f64::from(RATE);
    let (mut sin, mut cos) = (0.0, 0.0);
    for (i, sample) in sound.iter().enumerate() {
        let phase = step * i as f64;
        sin += f64::from(*sample) * phase.sin();
        cos += f64::from(*sample) * phase.cos();
    }
    (2.0 * sin.hypot(cos) / sound.len() as f64) as f32
}

#[track_caller]
fn assert_tone(sound: &[f32], frequency: f32, amplitude: f32) {
    let heard = tone(sound, frequency);
    let margin = 0.01 + amplitude * 0.03;
    assert!(
        (heard - amplitude).abs() < margin,
        "{frequency} Hz: {heard} instead of {amplitude}"
    );
}

/// A game in a call, in place of the microphone and together with it.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_route_goes_into_the_microphone_of_an_application() {
    let stage = Stage::new("rizzy-test-route-app");
    let _voice = stage.voice();
    let _game = stage.game();
    let call = stage.call("call");
    let sound = call.hears();
    assert_tone(&sound, VOICE, 0.25);
    assert_tone(&sound, GAME, 0.0);

    let to_call = |keep_microphone| RouteDestination::App {
        app: app("Call"),
        keep_microphone,
    };
    let mut game = route("game", plays("Game"), to_call(false));
    stage.set(vec![game.clone()]);
    stage.wait_for("game", RouteState::Active);
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.5);
    assert_tone(&sound, VOICE, 0.0);
    // The game is heard as before.
    assert_tone(&stage.listen("test.speakers.monitor"), GAME, 0.5);

    game.destination = to_call(true);
    stage.set(vec![game.clone()]);
    stage.wait_for("game", RouteState::Active);
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.5);
    assert_tone(&sound, VOICE, 0.25);

    // Volumes are cubic.
    game.volume = 50;
    stage.set(vec![game.clone()]);
    assert_tone(&call.hears(), GAME, 0.0625);
    game.muted = true;
    stage.set(vec![game.clone()]);
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.0);
    assert_tone(&sound, VOICE, 0.25);
    // Both sides are the same, so together they are as loud as each.
    (game.muted, game.volume, game.mono) = (false, 100, true);
    stage.set(vec![game.clone()]);
    assert_tone(&call.hears(), GAME, 0.5);

    game.enabled = false;
    stage.set(vec![game]);
    stage.wait_for("game", RouteState::Off);
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.0);
    assert_tone(&sound, VOICE, 0.25);
    drop(call);
    stage.end();
    assert_eq!(devices_named("rizzy_test_route_app"), [""; 0]);
}

/// Another output, in addition to the usual one and instead of it, also when the application is
/// started again.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_route_goes_to_another_output() {
    let stage = Stage::new("rizzy-test-route-out");
    let headphones = RouteDestination::Output {
        device: RouteDevice {
            name: Some("test.headphones".into()),
            label: "Headphones".into(),
        },
    };
    let mut out = route("out", plays("Game"), headphones);
    stage.set(vec![out.clone()]);
    let waiting = RouteState::Waiting("Game to play something".into());
    stage.wait_for("out", waiting.clone());
    let hear = || {
        let on = |device: &str| tone(&stage.listen(&format!("test.{device}.monitor")), GAME);
        [on("speakers"), on("headphones")]
    };
    let near = |heard: [f32; 2], wanted: [f32; 2]| {
        let fits = heard.iter().zip(wanted).all(|(h, w)| (h - w).abs() < 0.02);
        assert!(fits, "{heard:?} instead of {wanted:?}");
    };
    let game = stage.game();
    stage.wait_for("out", RouteState::Active);
    near(hear(), [0.5, 0.5]);

    out.keep_audible = false;
    stage.set(vec![out.clone()]);
    stage.wait_for("out", RouteState::Active);
    near(hear(), [0.0, 0.5]);

    drop(game);
    stage.wait_for("out", waiting.clone());
    let game = stage.game();
    stage.wait_for("out", RouteState::Active);
    near(hear(), [0.0, 0.5]);

    out.keep_audible = true;
    stage.set(vec![out.clone()]);
    near(hear(), [0.5, 0.5]);

    // Changed while the application does not run. The session manager still remembers the bus.
    out.keep_audible = false;
    stage.set(vec![out.clone()]);
    near(hear(), [0.0, 0.5]);
    drop(game);
    stage.wait_for("out", waiting);
    out.keep_audible = true;
    stage.set(vec![out]);
    let _game = stage.game();
    stage.wait_for("out", RouteState::Active);
    near(hear(), [0.5, 0.5]);
    stage.set(Vec::new());
    near(hear(), [0.5, 0.0]);
    stage.end();
    assert_eq!(devices_named("rizzy_test_route_out"), [""; 0]);
}

/// The last output is unplugged. What the computer plays has to go somewhere, and that must not be
/// the call.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_nothing_else_gets_into_a_call_without_an_output() {
    let stage = Stage::new("rizzy-test-route-unplug");
    let _game = stage.game();
    let voice = stage.dir.path().join("voice");
    let browser = Stream::new("--playback", "Browser", None, &voice);
    let call = stage.call("call");
    let to_call = RouteDestination::App {
        app: app("Call"),
        keep_microphone: false,
    };
    stage.set(vec![route("game", plays("Game"), to_call)]);
    stage.wait_for("game", RouteState::Active);
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.5);
    assert_tone(&sound, VOICE, 0.0);

    for output in &stage.hardware[..2] {
        stage.backend.remove_device(output).unwrap();
    }
    let silence = "rizzy_test_route_unplug.silence";
    eventually("the silence as the default", || {
        (stage.backend.graph().defaults.sink.as_deref() == Some(silence)).then_some(())
    });
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.5);
    assert_tone(&sound, VOICE, 0.0);
    let node = browser.node(stage.backend.as_ref());
    assert_eq!(names_of(&stage.backend.graph(), node.id), [silence]);
    // It is not only so at the end: nothing of it was heard in between.
    let bytes = std::fs::read(&call.file).unwrap();
    let left = bytes.as_chunks::<8>().0.iter();
    let left: Vec<f32> = left
        .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
        .collect();
    let since_the_route = &left[left.len() - (RATE * 2.4) as usize..];
    for (i, part) in since_the_route.as_chunks::<4_800>().0.iter().enumerate() {
        assert!(tone(part, VOICE) < 0.01, "part {i}: {}", tone(part, VOICE));
    }

    // A new output is chosen again.
    let again = speakers(stage.backend.as_ref());
    eventually("the new output", || {
        let on = names_of(&stage.backend.graph(), node.id);
        (on == ["test.speakers"]).then_some(())
    });
    drop((call, browser));
    stage.backend.remove_device(&again).unwrap();
    stage.end();
    assert_eq!(devices_named("rizzy_test_route_unplug"), [""; 0]);
}

/// A virtual microphone that applications choose, fed by an input device and by what an output
/// plays.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_routes_share_a_virtual_microphone() {
    let stage = Stage::new("rizzy-test-route-mic");
    let _voice = stage.voice();
    let _game = stage.game();
    let radio = || RouteDestination::Microphone {
        name: "My Radio".into(),
    };
    let device = RouteDevice::default;
    let input = route("mic", RouteSource::Input { device: device() }, radio());
    let mut output = route("out", RouteSource::Output { device: device() }, radio());
    stage.set(vec![input, output.clone()]);
    for id in ["mic", "out"] {
        stage.wait_for(id, RouteState::Active);
    }
    let graph = stage.backend.snapshot().unwrap();
    let microphone = graph.device(Direction::Recording, "My Radio").unwrap();
    assert!(microphone.is_source());
    let sound = stage.listen(&microphone.name);
    assert_tone(&sound, VOICE, 0.25);
    assert_tone(&sound, GAME, 0.5);
    output.enabled = false;
    let routes = [stage.router.config().routes[0].clone(), output];
    stage.set(routes.to_vec());
    let sound = stage.listen(&microphone.name);
    assert_tone(&sound, VOICE, 0.25);
    assert_tone(&sound, GAME, 0.0);
    stage.end();
    assert_eq!(devices_named("rizzy_test_route_mic"), [""; 0]);
}

/// Leaves a route behind. Only does so for the test below.
#[test]
#[ignore = "a helper of another test"]
fn crash_with_a_route() {
    if std::env::var_os("RIZZY_TEST_CRASH").is_some() {
        let namespace = "rizzy-test-route-crash";
        let to_call = RouteDestination::App {
            app: app("Call"),
            keep_microphone: false,
        };
        let config = RoutingConfig {
            channels: Vec::new(),
            microphone_device: false,
            stream_device: false,
            routes: vec![route("1", plays("Game"), to_call)],
            ..RoutingConfig::default()
        };
        let router = Router::start(open(namespace), config, options(namespace)).unwrap();
        eventually("the route", || {
            let _ = router.reconcile();
            (router.route_statuses().get("1")?.state == RouteState::Active).then_some(())
        });
        std::process::abort();
    }
}

#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_route_ends_with_the_next_start_after_a_crash() {
    let stage = Stage::new("rizzy-test-route-survivor");
    let _voice = stage.voice();
    let _game = stage.game();
    let call = stage.call("call");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_with_a_route", "--ignored", "--nocapture"])
        .env("RIZZY_TEST_CRASH", "1")
        .output()
        .unwrap();
    let namespace = "rizzy_test_route_crash";
    // The silence, the bus and the virtual microphone.
    let left = devices_named(namespace);
    assert_eq!(left.len(), 3, "{left:?} {output:?}");
    // The links are PipeWire's own, so the sound goes on without the program.
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.5);
    assert_tone(&sound, VOICE, 0.0);

    open("rizzy-test-route-crash").reclaim_stale().unwrap();
    assert_eq!(devices_named(namespace), [""; 0]);
    let sound = call.hears();
    assert_tone(&sound, GAME, 0.0);
    assert_tone(&sound, VOICE, 0.25);
    drop(call);
    stage.end();
}

/// A microphone that another program has made, as far as the router can tell.
struct Foreign(&'static str);

impl Foreign {
    fn source(name: &'static str) -> Self {
        let properties = format!(
            "{{ factory.name = support.null-audio-sink, node.name = {name}, \
             node.description = {name}, media.class = Audio/Source/Virtual, object.linger = true, \
             audio.position = [ FL FR ] }}"
        );
        Self::ask(&["create-node", "adapter", &properties]);
        Self(name)
    }

    fn ask(args: &[&str]) {
        let status = Command::new("pw-cli")
            .args(args)
            .stdout(Stdio::null())
            .status();
        assert!(status.unwrap().success(), "{args:?}");
    }
}

impl Drop for Foreign {
    fn drop(&mut self) {
        Self::ask(&["destroy", self.0]);
    }
}

/// Somebody in a call hears the soundboard without choosing a microphone. The tone goes where the
/// mixer plays its microphone mix.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_the_microphone_of_the_system_is_the_decks() {
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let backend = open("rizzy-test-system-mic");
    let microphones = ["test.mic", "test.headset", "test.webcam"].map(Foreign::source);
    for microphone in &microphones {
        eventually("the microphone", || {
            backend.graph().node_by_name(microphone.0).map(|_| ())
        });
    }
    let choose = |name| backend.set_default(Direction::Recording, name).unwrap();
    choose(Some("test.mic"));

    // Some applications were there before. WirePlumber takes one that asks for the very device that
    // is the default for one that follows the default (`linking.follow-default-target`), so only
    // the one that asks for another stays where it is.
    let record = |app: &str, target: Option<&str>| {
        let file = dir.path().join(format!("{app}.raw"));
        let stream = Stream::new("--record", app, target, &file);
        (stream.node(backend.as_ref()).id, stream, file)
    };
    let early = record("Early", None);
    let named = record("Named", Some("test.mic"));
    let pinned = record("Pinned", Some("test.webcam"));
    let hears = |id: NodeId, name: &str| {
        let graph = backend.graph();
        (names_of(&graph, id) == [name]).then_some(())
    };
    eventually("recording", || hears(early.0, "test.mic"));

    let state_file = dir.path().join("defaults.json");
    let new = |config: RoutingConfig| {
        let options = RouterOptions {
            state_file: Some(state_file.clone()),
            ..options("rizzy-test-system-mic")
        };
        let router = Router::start(backend.clone(), config, options).unwrap();
        assert_eq!(router.reconcile(), []);
        router
    };
    let config = RoutingConfig {
        channels: Vec::new(),
        ..RoutingConfig::default()
    };
    let router = new(config.clone());
    const OURS: &str = "rizzy_test_system_mic.microphone";
    let source = || {
        let graph = backend.snapshot().unwrap();
        graph.defaults.source.unwrap_or_default()
    };
    assert_eq!(source(), OURS);
    let status = router.system_microphone();
    assert_eq!(status.state, MicrophoneState::Active);
    assert_eq!(status.inherited.unwrap().name, "test.mic");
    // The PulseAudio protocol, which most applications speak, says the same.
    let pactl = Command::new("pactl").arg("get-default-source").output();
    if let Ok(answer) = pactl {
        assert_eq!(String::from_utf8_lossy(&answer.stdout).trim(), OURS);
    }

    // Both that record from the default hear the microphone mix.
    eventually("following the default", || hears(early.0, OURS));
    eventually("following the default", || hears(named.0, OURS));
    let feed = router.resolve(&DeviceRef::Microphone, Direction::Playback);
    let feed = feed.unwrap();
    let sine = dir.path().join("sine.raw");
    write_sine(&sine, 660.0, 0.4, 60.0);
    let player = Stream::new("--playback", "Soundboard", Some(&feed.name), &sine);
    player.node(backend.as_ref());
    let call = record("Call", None);
    assert_eq!(hears(call.0, OURS), Some(()));
    std::thread::sleep(Duration::from_millis(1500));
    drop(call.1);
    let (frequency, amplitude) = analyze(&call.2);
    assert!((frequency - 660.0).abs() <= 4.0, "{frequency} Hz");
    assert!((amplitude - 0.4).abs() < 0.01, "{amplitude}");
    let (frequency, _) = analyze(&early.2);
    assert!((frequency - 660.0).abs() <= 4.0, "{frequency} Hz");

    // The one that insists is listed, and moved only on request.
    let direct = || router.system_microphone().direct;
    eventually("the list", || (direct().len() == 1).then_some(()));
    assert_eq!(direct()[0].app, "Pinned");
    assert_eq!(hears(pinned.0, "test.webcam"), Some(()));
    router.set_config(RoutingConfig {
        move_direct_recorders: true,
        ..config.clone()
    });
    eventually("the move", || hears(pinned.0, OURS));
    router.set_config(config.clone());
    eventually("the move back", || hears(pinned.0, "test.webcam"));

    // The user picks another one in the settings of the system.
    choose(Some("test.headset"));
    eventually("inheriting the headset", || {
        let inherited = router.system_microphone().inherited?;
        (inherited.name == "test.headset" && source() == OURS).then_some(())
    });

    // At the end everything is as the user left it.
    assert_eq!(router.shutdown(), []);
    assert_eq!(source(), "test.headset");
    eventually("the real one again", || hears(early.0, "test.headset"));
    assert!(!state_file.exists());

    // A run that is killed leaves a note, and the next one repairs it.
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "killed_with_the_microphone", "--ignored"])
        .env("RIZZY_TEST_KILLED", &state_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    assert!(!status.unwrap().success());
    assert!(state_file.exists());
    let configured = || backend.snapshot().unwrap().configured_defaults.source;
    eventually("the stale default", || {
        (configured()? == OURS).then_some(())
    });
    drop(new(RoutingConfig {
        system_microphone: false,
        ..config
    }));
    assert_eq!(configured().as_deref(), Some("test.headset"));
    assert_eq!(source(), "test.headset");
    drop((early.1, named.1, pinned.1, player));
    choose(None);
}

/// A noise filter as other programs make it: it records something and is an input itself.
fn filter(name: &str, target: Option<&str>) -> Stream {
    let source =
        format!("{{ media.class = Audio/Source, node.name = {name}, node.description = {name} }}");
    let mut command = Command::new("pw-loopback");
    command.args(["--playback-props", &source]);
    if let Some(target) = target {
        command.args(["--capture", target]);
    }
    let child = command.stdin(Stdio::null()).spawn();
    Stream(child.expect("pw-loopback is installed"))
}

/// The mixer records a filter, and that records the default input or a microphone of its own.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_filter_does_not_make_an_echo() {
    require_private();
    let backend = open("rizzy-test-echo");
    let microphones = ["test.mic", "test.webcam"].map(Foreign::source);
    let ours = "rizzy_test_echo.microphone";
    let feed = "rizzy_test_echo.microphone_feed";
    let node = |name: &str| backend.graph().node_by_name(name).cloned();
    let choose = |name| backend.set_default(Direction::Recording, name).unwrap();
    for microphone in &microphones {
        eventually("the microphone", || node(microphone.0));
    }
    choose(Some("test.mic"));
    let follower = filter("follower", None);
    let pinned = filter("pinned", Some("test.webcam"));
    let hears = |to: &str, from: &str| {
        let graph = backend.graph();
        let [from, to] = [from, to].map(|name| graph.node_by_name(name).map(|n| n.id));
        from.zip(to)
            .is_some_and(|(from, to)| graph.is_heard_in(from, to))
    };
    eventually("the filters", || {
        (hears("follower", "test.mic") && hears("pinned", "test.webcam")).then_some(())
    });
    let source = || backend.snapshot().unwrap().defaults.source;
    let records = |name: &str| RoutingConfig {
        channels: Vec::new(),
        recorded: vec![DeviceRef::Device(name.into())],
        ..RoutingConfig::default()
    };
    let start = |name: &str| {
        Router::start(backend.clone(), records(name), options("rizzy-test-echo")).unwrap()
    };
    let is_refused = |router: &Router| {
        matches!(router.system_microphone().state, MicrophoneState::Failed(why)
            if why.contains("follower"))
    };
    let router = start("follower");
    // At no moment is there an echo.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !is_refused(&router) {
        assert!(
            Instant::now() < deadline,
            "{:?}",
            router.system_microphone()
        );
        assert!(!(hears(ours, feed) && hears("follower", ours)));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(source().as_deref(), Some("test.mic"));
    eventually("the sound again", || hears(ours, feed).then_some(()));
    drop(router);

    let router = start("pinned");
    eventually("the takeover", || {
        (router.system_microphone().state == MicrophoneState::Active).then_some(())
    });
    assert_eq!(source().as_deref(), Some(ours));
    assert!(hears(ours, feed) && !hears("pinned", ours));
    // The user goes over to the other one.
    router.set_config(records("follower"));
    eventually("the refusal", || is_refused(&router).then_some(()));
    assert_eq!(source().as_deref(), Some("test.mic"));
    assert_eq!(router.shutdown(), []);
    drop((follower, pinned));
    choose(None);
}

/// The headset that the user has chosen is connected after the start, and its mute goes with it.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_the_chosen_microphone_comes_later() {
    require_private();
    let backend = open("rizzy-test-later");
    let mic = Foreign::source("test.mic");
    eventually("the microphone", || {
        backend.graph().node_by_name("test.mic").map(|_| ())
    });
    let choose = |name| backend.set_default(Direction::Recording, name).unwrap();
    choose(Some("test.headset"));
    eventually("the other one", || {
        (backend.graph().defaults.source.as_deref() == Some("test.mic")).then_some(())
    });
    let config = RoutingConfig {
        channels: Vec::new(),
        ..RoutingConfig::default()
    };
    let start = || {
        let router = Router::start(backend.clone(), config.clone(), options("rizzy-test-later"));
        let router = router.unwrap();
        assert_eq!(router.reconcile(), []);
        router
    };
    let router = start();
    let inherits = |router: &Router, name: &str| {
        let inherited = router.system_microphone().inherited;
        inherited.is_some_and(|m| m.name == name).then_some(())
    };
    eventually("the other one", || inherits(&router, "test.mic"));
    let headset = Foreign::source("test.headset");
    eventually("the headset", || inherits(&router, "test.headset"));
    let graph = backend.snapshot().unwrap();
    assert_eq!(
        graph.defaults.source.as_deref(),
        Some("rizzy_test_later.microphone")
    );

    // Muted in this run, and unmuted in the next.
    let is_muted = |is: bool| {
        eventually("the mute", || {
            let graph = backend.graph();
            let muted = |name| graph.node_by_name(name)?.volume.map(|v| v.muted);
            let both = ["rizzy_test_later.microphone", "test.headset"].map(muted);
            (both == [Some(is); 2]).then_some(())
        });
    };
    is_muted(false);
    let microphone = MicControl::new(backend.as_ref());
    assert!(microphone.toggle().unwrap());
    is_muted(true);
    assert_eq!(router.shutdown(), []);
    let graph = backend.snapshot().unwrap();
    assert_eq!(graph.defaults.source.as_deref(), Some("test.headset"));
    assert!(
        graph
            .node_by_name("test.headset")
            .unwrap()
            .volume
            .unwrap()
            .muted
    );
    let router = start();
    is_muted(true);
    assert!(!microphone.toggle().unwrap());
    is_muted(false);
    assert_eq!(router.shutdown(), []);
    drop((mic, headset));
    choose(None);
}

/// Ends without cleaning up. Only does so for the test above.
#[test]
#[ignore = "a helper of another test"]
fn killed_with_the_microphone() {
    if let Some(file) = std::env::var_os("RIZZY_TEST_KILLED") {
        require_private();
        let options = RouterOptions {
            state_file: Some(file.into()),
            ..options("rizzy-test-system-mic")
        };
        let config = RoutingConfig {
            channels: Vec::new(),
            ..RoutingConfig::default()
        };
        let backend = open("rizzy-test-system-mic");
        let router = Router::start(backend, config, options).unwrap();
        assert_eq!(router.reconcile(), []);
        std::process::abort();
    }
}

/// A media player with a sound of its own, which notes when it is asked to pause.
struct Player {
    process: Child,
    log: std::path::PathBuf,
    app: String,
}

impl Player {
    fn new(app: &str, file: &Path, dir: &Path) -> Self {
        let log = dir.join(format!("{app}.log"));
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/media-player.py");
        let process = Command::new("python3")
            .args([script, app])
            .arg(&log)
            .args(["--playback", "--raw", "--format", "f32", "--channels", "2"])
            .args(["--rate", "48000", "-P"])
            .arg(format!("{{ \"application.name\": \"{app}\" }}"))
            .arg(file)
            .spawn();
        let player = Self {
            process: process.expect("python3 is installed"),
            log,
            app: app.to_owned(),
        };
        eventually("the player", || {
            player.notes().contains("ready").then_some(())
        });
        player
    }

    fn notes(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn pauses(&self) -> usize {
        self.notes().matches("Pause").count()
    }

    /// What it plays to, in the order of the names.
    fn outputs(&self, backend: &dyn RoutingBackend) -> Vec<String> {
        let graph = backend.graph();
        let mut streams = graph.streams(Direction::Playback);
        let stream = streams.find(|node| node.app.name == self.app);
        let mut names = stream.map_or_else(Vec::new, |stream| names_of(&graph, stream.id));
        names.sort();
        names
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // Not `kill`, which would leave the process with the sound.
        let _ = Command::new("kill")
            .arg(self.process.id().to_string())
            .status();
        let _ = self.process.wait();
    }
}

/// WirePlumber pauses the media players that play into an output when that is removed, also if it is
/// only one of several. Nothing that the deck does with its devices may look like that.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_players_are_not_paused() {
    const NAMESPACE: &str = "rizzy-test-players";
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let sound = dir.path().join("sound");
    write_sine(&sound, 440.0, 0.5, 180.0);
    let backend = open(NAMESPACE);
    let hardware = speakers(backend.as_ref());
    let player = Player::new("Player", &sound, dir.path());
    let plays_to = |what: &str, wanted: &[&str]| {
        eventually(what, || {
            (player.outputs(backend.as_ref()) == wanted).then_some(())
        });
    };
    let check = |what: &str| {
        // The session manager would have asked by then.
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(player.pauses(), 0, "paused by {what}");
    };
    plays_to("the start", &["test.speakers"]);
    let [desktop, channel] =
        ["desktop", "channel.music"].map(|name| format!("rizzy_test_players.{name}"));
    let both = [desktop.as_str(), "test.speakers"];

    // A run that crashed while the player was in a channel, and in the copy of the desktop.
    let helper = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_with_a_player", "--ignored"])
        .env("RIZZY_TEST_CRASH", "1")
        .status();
    assert!(!helper.unwrap().success(), "it was to be killed");
    plays_to("what the crash left", &[&channel]);
    let router = Router::start(backend.clone(), settings(), options(NAMESPACE)).unwrap();
    assert_eq!(router.reconcile(), []);
    plays_to("the way back after the crash", &["test.speakers"]);
    check("the next start after a crash");
    let change = |change: &dyn Fn(&mut RoutingConfig)| {
        let mut config = router.config();
        change(&mut config);
        router.set_config(config);
    };

    // The meter of the desktop's sound comes and goes with a tab of the recorder.
    let heard = dir.path().join("heard");
    let speakers = record("test.speakers.monitor", &heard);
    std::thread::sleep(Duration::from_secs(1));
    change(&|c| c.desktop_device = true);
    plays_to("the copy", &both);
    let meter = record(&format!("{desktop}.monitor"), Path::new("/dev/null"));
    check("the copy");
    drop(meter);
    change(&|c| c.desktop_device = false);
    plays_to("the end of the copy", &["test.speakers"]);
    check("the end of the copy");
    let sink = backend.graph().node_by_name(&desktop).map(|n| n.serial);
    assert!(sink.is_some(), "the sink stays for a while");
    for _ in 0..5 {
        change(&|c| c.desktop_device = true);
        std::thread::sleep(Duration::from_millis(120));
        change(&|c| c.desktop_device = false);
        std::thread::sleep(Duration::from_millis(80));
    }
    check("quick changes of the tab");
    let again = backend.graph().node_by_name(&desktop).map(|n| n.serial);
    assert_eq!(again, sink, "it is the same sink");
    plays_to("the end of the last copy", &["test.speakers"]);
    std::thread::sleep(Duration::from_secs(11));
    assert!(backend.graph().node_by_name(&desktop).is_none());
    check("the end of the sink");
    drop(speakers);
    assert_no_gap(&heard);

    // Everything else that takes a sink away.
    let rule = RoutingRule::playback("Player", DeviceRef::Channel("music".into()));
    change(&|c| c.rules = vec![rule.clone()]);
    plays_to("the move", &[&channel]);
    let before = backend.graph().node_by_name(&channel).unwrap().serial;
    change(&|c| c.channels[1].name = "Tunes".into());
    eventually("the channel with another name", || {
        let node = backend.graph().node_by_name(&channel)?.clone();
        (node.serial != before).then_some(())
    });
    plays_to("the move to the new one", &[&channel]);
    check("another name of the channel");
    change(&|c| c.enabled = false);
    plays_to("the way back", &["test.speakers"]);
    eventually("the end of the channels", || {
        backend
            .graph()
            .node_by_name(&channel)
            .is_none()
            .then_some(())
    });
    check("the end of the mixer");
    change(&|c| {
        c.enabled = true;
        c.desktop_device = true;
        c.app_devices = vec!["Player".into()];
    });
    let app = "rizzy_test_players.app.player";
    plays_to("the move and the copy", &[app, &channel]);
    assert_eq!(router.shutdown(), []);
    plays_to("the way back", &["test.speakers"]);
    check("the end of the program");
    assert_eq!(devices_named("rizzy_test_players"), [""; 0]);

    // The proof that a pause would have been seen.
    backend.set_default(Direction::Playback, None).unwrap();
    let id = hardware.node.to_string();
    let destroyed = Command::new("pw-cli").args(["destroy", &id]).status();
    assert!(destroyed.unwrap().success());
    eventually("the pause", || (player.pauses() > 0).then_some(()));
}

/// The user has sent these players into the channels, so nobody but the deck takes them out, and the
/// session manager puts them back. All of them together may not take longer than one.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_stubborn_players_do_not_hold_up_the_end() {
    const NAMESPACE: &str = "rizzy-test-stubborn";
    const CHANNELS: [&str; 4] = ["system", "game", "voice", "music"];
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let sound = dir.path().join("sound");
    write_sine(&sound, 440.0, 0.5, 120.0);
    let backend = open(NAMESPACE);
    let hardware = speakers(backend.as_ref());
    let names = ["One", "Two", "Three", "Four"];
    let players = names.map(|name| Player::new(name, &sound, dir.path()));
    let config = RoutingConfig {
        channels: CHANNELS
            .iter()
            .map(|id| deck_routing::ChannelConfig::new(*id, *id))
            .collect(),
        ..settings()
    };
    for limit in [Duration::from_secs(4), Duration::from_millis(200)] {
        let router = Router::start(backend.clone(), config.clone(), options(NAMESPACE)).unwrap();
        assert_eq!(router.reconcile(), []);
        for (player, id) in players.iter().zip(CHANNELS) {
            let channel = format!("rizzy_test_stubborn.channel.{id}");
            let stream = eventually("the stream", || {
                let graph = backend.graph();
                let mut streams = graph.streams(Direction::Playback);
                let stream = streams.find(|node| node.app.name == player.app)?;
                Some(stream.id)
            });
            let device = backend.graph().node_by_name(&channel).unwrap().id;
            backend.move_stream(stream, Some(device)).unwrap();
            eventually("the move", || {
                (player.outputs(backend.as_ref()) == [channel.as_str()]).then_some(())
            });
        }
        let started = std::time::Instant::now();
        let errors = router.shutdown_within(limit);
        let took = started.elapsed();
        eprintln!("{} players, {limit:?}: {took:?}, {errors:?}", players.len());
        assert!(took < Duration::from_millis(4500), "{took:?}");
        eventually("the end of the devices", || {
            devices_named("rizzy_test_stubborn")
                .is_empty()
                .then_some(())
        });
        if limit > Duration::from_secs(1) {
            assert_eq!(errors, []);
            std::thread::sleep(Duration::from_millis(1500));
            let pauses = players.iter().map(Player::pauses);
            assert_eq!(pauses.collect::<Vec<_>>(), [0; 4]);
        }
    }
    drop(players);
    backend.remove_device(&hardware).unwrap();
}

/// Plays into a channel and the copies until it is killed.
#[test]
#[ignore = "a helper of another test"]
fn crash_with_a_player() {
    const NAMESPACE: &str = "rizzy-test-players";
    if std::env::var_os("RIZZY_TEST_CRASH").is_none() {
        return;
    }
    require_private();
    let backend = open(NAMESPACE);
    let rule = RoutingRule::playback("Player", DeviceRef::Channel("music".into()));
    let config = RoutingConfig {
        rules: vec![rule],
        ..settings()
    };
    let router = Router::start(backend.clone(), config, options(NAMESPACE)).unwrap();
    assert_eq!(router.reconcile(), []);
    eventually("the move", || {
        let graph = backend.graph();
        let channel = graph.node_by_name("rizzy_test_players.channel.music")?.id;
        let into = graph.links.iter().find(|l| l.input_node == channel);
        into.map(drop)
    });
    std::process::abort();
}

/// Records from a source, like the mixer does.
fn record(device: &str, file: &Path) -> Stream {
    let child = Command::new("parec")
        .args([
            "--raw",
            "--format=float32le",
            "--channels=2",
            "--rate=48000",
        ])
        .args(["--latency-msec=20", &format!("--device={device}")])
        .stdout(std::fs::File::create(file).unwrap())
        .spawn();
    Stream(child.expect("parec is installed"))
}

/// Checks that a tone in a recording is never silent for 20 ms.
fn assert_no_gap(file: &Path) {
    let bytes = std::fs::read(file).unwrap();
    let left = bytes.as_chunks::<8>().0.iter();
    let left: Vec<f32> = left
        .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
        .collect();
    assert!(
        left.len() > RATE as usize * 10,
        "only {} frames",
        left.len()
    );
    // The start of the recording is not at stake.
    let parts = left[RATE as usize / 4..].as_chunks::<960>().0;
    for (at, part) in parts.iter().enumerate() {
        let peak = part
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.4, "silent {} ms after the start", at * 20);
    }
}

/// Whether a device is marked as muted, as everybody sees it.
fn is_muted(backend: &dyn RoutingBackend, name: &str) -> bool {
    let graph = backend.snapshot().unwrap();
    let node = graph.node_by_name(name);
    node.unwrap_or_else(|| panic!("{name} is not there"))
        .volume
        .unwrap()
        .muted
}

/// The router may have lost sight of its microphone while that let sound through a mute, when the
/// connection was gone for a moment. The next one who uses it knows nothing of that.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_microphone_that_is_found_again_is_silent_while_muted() {
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let backend = open("rizzy-test-found");
    let spec = DeviceSpec::stereo("rizzy_test_found.mic", "Found", Direction::Recording);
    let device = backend.create_device(&spec).unwrap();
    let sine = dir.path().join("sine");
    write_sine(&sine, 440.0, 0.4, 60.0);
    let player = Stream::unconnected("Player", &sine);
    let output = eventually("the player", || {
        let graph = backend.graph();
        let mut nodes = graph.nodes.values();
        let node = nodes.find(|n| n.app.process_id == Some(player.0.id()))?;
        (pair_ports(&graph, node.id, device.node).len() == 2).then_some(node.id)
    });
    backend.link_nodes(output, device.node).unwrap();
    let hear = |name: &str| {
        let file = dir.path().join(name);
        let recorder = record(&spec.name, &file);
        std::thread::sleep(Duration::from_millis(1500));
        drop(recorder);
        tail(&file)
    };
    backend.set_mute(device.node, true).unwrap();
    assert_tone(&hear("muted"), 440.0, 0.0);
    backend
        .set_sounds_through_mute(device.node, Some(1.0))
        .unwrap();
    assert_tone(&hear("open"), 440.0, 0.4);
    assert_eq!(backend.create_device(&spec).unwrap(), device, "the same");
    assert!(is_muted(backend.as_ref(), &spec.name));
    assert_tone(&hear("found"), 440.0, 0.0);
    drop(player);
    backend.remove_device(&device).unwrap();
}

/// Copies of what plays come, stay for a while and come back while the user is muted. Sounds go on, and
/// when the program ends, with much time or little, the real microphone is as the user wants it.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_mute_lasts_through_copies_and_the_end() {
    const NAMESPACE: &str = "rizzy-test-mute-end";
    const OURS: &str = "rizzy_test_mute_end.microphone";
    const DESKTOP: &str = "rizzy_test_mute_end.desktop";
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let backend = open(NAMESPACE);
    let hardware = speakers(backend.as_ref());
    let microphone = Foreign::source("test.mic");
    eventually("the microphone", || {
        backend.graph().node_by_name(microphone.0).map(drop)
    });
    let choose = |name| backend.set_default(Direction::Recording, name).unwrap();
    choose(Some("test.mic"));
    let sine = dir.path().join("sine");
    write_sine(&sine, 660.0, 0.4, 120.0);
    let player = Player::new("Player", &sine, dir.path());
    let source = || backend.snapshot().unwrap().defaults.source;
    let id = |name: &str| backend.graph().node_by_name(name).map(|node| node.id);

    for (limit, is_late, ends_muted) in [
        (Duration::from_secs(4), false, true),
        (Duration::from_millis(200), false, true),
        (Duration::from_secs(4), true, true),
        (Duration::from_secs(4), true, false),
        (Duration::from_millis(200), true, true),
        (Duration::from_millis(200), true, false),
    ] {
        let what = format!("{limit:?} {is_late} {ends_muted}");
        let config = RoutingConfig {
            channels: Vec::new(),
            ..RoutingConfig::default()
        };
        let router = Router::start(backend.clone(), config, options(NAMESPACE)).unwrap();
        eventually("the takeover", || {
            let state = router.system_microphone().state;
            (state == MicrophoneState::Active).then_some(())
        });
        let user = || {
            let mute = router.microphone_mute();
            (mute.is_muted, mute.blocks_sounds)
        };
        let copy = |is_wanted: bool| {
            let mut config = router.config();
            config.desktop_device = is_wanted;
            router.set_config(config);
            let wanted: &[&str] = match is_wanted {
                true => &[DESKTOP, "test.speakers"],
                false => &["test.speakers"],
            };
            eventually("the copy", || {
                (player.outputs(backend.as_ref()) == wanted).then_some(())
            });
        };
        // The user changes the mute right before the end, or long before.
        if !is_late || !ends_muted {
            copy(true);
            let sink = id(DESKTOP);
            copy(false);
            assert_eq!(router.mute_microphone(None), Ok(true));
            eventually("the mute", || {
                (is_muted(backend.as_ref(), "test.mic") && user() == (true, false)).then_some(())
            });
            router.hold_voice(true);
            copy(true);
            assert_eq!(id(DESKTOP), sink, "{what}: the same sink");
            assert!(!is_muted(backend.as_ref(), DESKTOP), "{what}");
            let feed = router.resolve(&DeviceRef::Microphone, Direction::Playback);
            let sound = Stream::new("--playback", "Pads", Some(&feed.unwrap().name), &sine);
            sound.node(backend.as_ref());
            let file = dir.path().join("call");
            let call = record(OURS, &file);
            std::thread::sleep(Duration::from_millis(1500));
            drop((call, sound));
            assert_tone(&tail(&file), 660.0, 0.4);
            assert!(is_muted(backend.as_ref(), OURS), "{what}");
        }
        // One that is still there at the end.
        copy(true);
        copy(false);
        if is_late {
            backend.set_mute(id(OURS).unwrap(), ends_muted).unwrap();
        }
        let started = Instant::now();
        let errors = router.shutdown_within(limit);
        let took = started.elapsed();
        eprintln!("{what}: {took:?} {errors:?}");
        assert!(took < Duration::from_millis(4500), "{what}: {took:?}");
        assert_eq!(source().as_deref(), Some("test.mic"), "{what}");
        let left = is_muted(backend.as_ref(), "test.mic");
        assert_eq!(left, ends_muted, "{what}");
        eventually("the end of the devices", || {
            devices_named("rizzy_test_mute_end")
                .is_empty()
                .then_some(())
        });
        assert_eq!(player.pauses(), 0, "{what}");
        let microphone = id("test.mic").unwrap();
        backend.set_mute(microphone, false).unwrap();
    }
    drop((player, microphone));
    choose(None);
    backend.remove_device(&hardware).unwrap();
}

/// Another name for all devices: the outputs have to be empty before the next ones are made, which takes a
/// while. Whoever is muted in that time stays muted with the new microphone.
#[test]
#[ignore = "needs the session of private-pipewire.sh"]
fn private_a_mute_while_the_devices_are_made_anew_counts() {
    const NAMESPACE: &str = "rizzy-test-mute-anew";
    const OURS: &str = "rizzy_test_mute_anew.microphone";
    require_private();
    let dir = tempfile::tempdir().unwrap();
    let backend = open(NAMESPACE);
    let hardware = speakers(backend.as_ref());
    let microphone = Foreign::source("test.mic");
    eventually("the microphone", || {
        backend.graph().node_by_name(microphone.0).map(drop)
    });
    let choose = |name| backend.set_default(Direction::Recording, name).unwrap();
    choose(Some("test.mic"));
    let sine = dir.path().join("sine");
    write_sine(&sine, 660.0, 0.4, 120.0);
    let player = Player::new("Player", &sine, dir.path());
    let config = RoutingConfig {
        rules: vec![RoutingRule::playback(
            "Player",
            DeviceRef::Channel("music".into()),
        )],
        ..RoutingConfig::default()
    };
    let router = Router::start(backend.clone(), config, options(NAMESPACE)).unwrap();
    let serial = || backend.graph().node_by_name(OURS).map(|node| node.serial);
    for (delay, by_desktop) in [(0, false), (100, false), (300, false), (300, true)] {
        let what = format!("{delay} ms, by the desktop: {by_desktop}");
        eventually("the takeover", || {
            let is_active = router.system_microphone().state == MicrophoneState::Active;
            let outputs = player.outputs(backend.as_ref());
            (is_active && outputs == ["rizzy_test_mute_anew.channel.music"]).then_some(())
        });
        let before = serial();
        let mut config = router.config();
        config.device_prefix.push('!');
        router.set_config(config);
        std::thread::sleep(Duration::from_millis(delay));
        let started = Instant::now();
        if by_desktop {
            let args = ["set-source-mute", "@DEFAULT_SOURCE@", "1"];
            assert!(Command::new("pactl").args(args).status().unwrap().success());
        } else {
            assert_eq!(router.mute_microphone(Some(true)), Ok(true), "{what}");
            assert!(router.microphone_mute().is_muted, "{what}");
            assert!(is_muted(backend.as_ref(), "test.mic"), "{what}");
        }
        eprintln!("{what}: muted after {:?}", started.elapsed());
        eventually("the new microphone", || {
            serial().filter(|now| Some(*now) != before)
        });
        eventually("the mute", || {
            let names = [OURS, "test.mic"];
            let mut muted = names.iter().map(|name| is_muted(backend.as_ref(), name));
            muted.all(|is_muted| is_muted).then_some(())
        });
        std::thread::sleep(Duration::from_millis(500));
        assert!(is_muted(backend.as_ref(), OURS), "{what}");
        assert_eq!(router.mute_microphone(None), Ok(false), "{what}");
        eventually("the end of the mute", || {
            let is_off = !is_muted(backend.as_ref(), "test.mic");
            (is_off && !router.microphone_mute().is_muted).then_some(())
        });
    }
    assert_eq!(player.pauses(), 0);
    assert_eq!(router.shutdown(), []);
    drop((player, microphone));
    choose(None);
    backend.remove_device(&hardware).unwrap();
}
