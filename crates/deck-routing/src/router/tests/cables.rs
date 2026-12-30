//! Virtual cables where the system cannot create devices, as on Windows: the pairs that the user marks,
//! and what is said when there are too few.

use super::*;
use crate::config::{ChannelConfig, MissingCables};
use crate::device::CablePair;
use crate::route::{AppRef, AudioRoute, RouteDestination, RouteDevice, RouteSource, RouteState};
use crate::router::microphone::best;

fn windows() -> Capabilities {
    Capabilities {
        move_playback: true,
        move_recording: true,
        moves_whole_process: true,
        ..Capabilities::none()
    }
}

fn pair(output: &str, input: &str) -> CablePair {
    CablePair {
        output: output.into(),
        input: input.into(),
    }
}

fn app(name: &str) -> AppRef {
    AppRef {
        name: name.into(),
        ..AppRef::default()
    }
}

fn into_call(id: &str) -> AudioRoute {
    let source = RouteSource::App {
        app: app("Game"),
        title: None,
    };
    let destination = RouteDestination::App {
        app: app("Call"),
        keep_microphone: false,
    };
    AudioRoute::new(id, source, destination)
}

fn state(router: &Router) -> RouteState {
    router.route_statuses()["1"].state.clone()
}

/// Neither rules nor channels, nor the microphone of the system.
fn bare() -> RoutingConfig {
    let mut config = RoutingConfig {
        system_microphone: false,
        ..RoutingConfig::default()
    };
    config.channels.clear();
    config
}

/// One after the other: the microphone comes first, then the stream output, and a route gets the rest.
#[test]
fn marked_pairs_are_used_like_known_cables() {
    let fake = Fake::with(windows());
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("Call", NodeClass::RecordingStream);
    let names = ["One", "Two", "Three", "Four"];
    let outputs = names.map(|name| {
        fake.add(&format!("{name} Record"), NodeClass::Source);
        fake.add(&format!("{name} Play"), NodeClass::Sink)
    });
    let (router, _) = quiet(&fake);
    router.set_config(RoutingConfig {
        routes: vec![into_call("1")],
        ..bare()
    });
    router.reconcile();
    let name = |device: DeviceRef, direction| router.resolve(&device, direction).map(|n| n.name);
    let playback = Direction::Playback;
    assert_eq!(name(DeviceRef::Microphone, playback), None);
    assert!(matches!(state(&router), RouteState::Failed(_)));

    let errors = reconfigure(&router, |config| {
        config.marked_cables = names
            .map(|name| pair(&format!("{name} Play"), &format!("{name} Record")))
            .into();
    });
    assert_eq!(errors, []);
    assert_eq!(
        name(DeviceRef::Microphone, playback).as_deref(),
        Some("One Play")
    );
    assert_eq!(
        name(DeviceRef::Microphone, Direction::Recording).as_deref(),
        Some("One Record")
    );
    assert_eq!(
        name(DeviceRef::Stream, playback).as_deref(),
        Some("Two Play")
    );
    eventually(|| state(&router) == RouteState::Active);
    assert_eq!(router.carry_jobs()[0].output, "Three Play");
    assert_eq!(
        routes::after(&fake, "Three Record"),
        BTreeSet::from(["Call".to_owned()])
    );
    let taken = || router.route_statuses()["1"].cables.clone();
    assert_eq!(taken(), outputs[2..3]);
    // The game is moved into another one, where nobody hears it.
    let errors = reconfigure(&router, |config| config.routes[0].keep_audible = false);
    assert_eq!(errors, []);
    assert_eq!(taken(), outputs[2..]);
}

#[test]
fn marking_a_pair_leaves_the_known_cable_to_the_microphone() {
    let fake = Fake::with(windows());
    fake.add("Play", NodeClass::Sink);
    fake.add("Record", NodeClass::Source);
    fake.add("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink);
    fake.add("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source);
    let mut config = bare();
    config.marked_cables = vec![pair("Play", "Record")];
    let router = start(&fake, config);
    let name = |device| router.resolve(&device, Direction::Playback).map(|n| n.name);
    assert!(name(DeviceRef::Microphone).is_some_and(|name| name.starts_with("CABLE")));
    assert_eq!(name(DeviceRef::Stream).as_deref(), Some("Play"));
}

/// Its input has no voice in it, so another real one comes first when the user's is gone.
#[test]
fn a_marked_pair_is_no_microphone_of_the_user() {
    let fake = Fake::with(Capabilities {
        set_defaults: true,
        ..windows()
    });
    fake.add("Play", NodeClass::Sink);
    let record = fake.add("Record", NodeClass::Source);
    fake.change(|graph| {
        if let Some(node) = graph.nodes.get_mut(&record) {
            node.priority = i64::MAX;
        }
    });
    let mut config = bare();
    config.marked_cables = vec![pair("Play", "Record")];
    let ours = Node::new(NodeId(0), NodeClass::Source);
    let graph = fake.snapshot().unwrap();
    let first = |config: &RoutingConfig| {
        let node = best(&graph, Direction::Recording, &ours.name, config);
        node.map(|node| node.name.clone())
    };
    assert_eq!(first(&config).as_deref(), Some("mic"));
    config.marked_cables.clear();
    assert_eq!(first(&config).as_deref(), Some("Record"));
}

#[test]
fn too_few_cables_are_counted() {
    let fake = Fake::with(windows());
    let missing = |config: &RoutingConfig| {
        config.missing_cables(&fake.snapshot().unwrap(), &fake.capabilities())
    };
    let mut config = bare();
    let text = missing(&config).unwrap().to_string();
    assert_eq!(
        text,
        "No virtual cable is installed, and 2 are needed: for the virtual microphone and the stream \
         output."
    );
    fake.add("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink);
    fake.add("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source);
    fake.add("Play", NodeClass::Sink);
    fake.add("Record", NodeClass::Source);

    // A channel counts once something is moved into it.
    config.channels = vec![
        ChannelConfig::new("tools", "Tools"),
        ChannelConfig::new("other", "Other"),
    ];
    config.rules = vec![RoutingRule::playback(
        "Game",
        DeviceRef::Channel("tools".into()),
    )];
    // Two routes into one application share a cable.
    config.routes = vec![into_call("1"), into_call("2")];
    let found = missing(&config).unwrap();
    assert_eq!(found.installed, 1);
    assert_eq!(
        found.to_string(),
        "1 virtual cable is installed, and 4 are needed: for the virtual microphone, the stream output, \
         the channel Tools and the route into Call."
    );
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("Call", NodeClass::RecordingStream);
    let (router, _) = quiet(&fake);
    router.set_config(config.clone());
    let error = router.reconcile();
    let error = error.iter().map(ToString::to_string).collect::<String>();
    assert!(error.contains("4 are needed"), "{error}");
    assert!(error.contains(MissingCables::CHOICES), "{error}");
    config.routes[0].enabled = false;
    config.routes[1].destination = RouteDestination::Output {
        device: RouteDevice::default(),
    };
    assert_eq!(missing(&config).unwrap().users.len(), 3);
    config.routes[1].keep_audible = false;
    assert_eq!(missing(&config).unwrap().users.len(), 4);
    config.routes.clear();

    // Another sound card needs none, and a pair is one more.
    config.channels[0].device = Some("speakers".into());
    assert_eq!(missing(&config).unwrap().users.len(), 2);
    config.marked_cables = vec![pair("Play", "Record")];
    assert_eq!(missing(&config), None);
    config.channels[0].device = None;
    config.stream_device = false;
    assert_eq!(missing(&config), None);

    // Systems that create devices need no cables.
    assert_eq!(
        RoutingConfig::default().missing_cables(&fake.snapshot().unwrap(), &able()),
        None
    );
}

fn able() -> Capabilities {
    Capabilities {
        virtual_sinks: true,
        ..windows()
    }
}
