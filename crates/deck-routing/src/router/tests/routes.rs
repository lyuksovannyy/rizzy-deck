//! Audio routes, with an audio server in memory.

use super::*;
use crate::route::{
    AppRef, AudioRoute, CarryEffects, CarryInput, DeckSound, MixerEnd, MixerPath, RouteDestination,
    RouteDevice, RouteMaster, RouteSource, RouteState,
};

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

fn output(name: Option<&str>) -> RouteSource {
    RouteSource::Output {
        device: device(name),
    }
}

fn device(name: Option<&str>) -> RouteDevice {
    RouteDevice {
        name: name.map(str::to_owned),
        label: String::new(),
    }
}

fn to_app(name: &str, keep_microphone: bool) -> RouteDestination {
    RouteDestination::App {
        app: app(name),
        keep_microphone,
    }
}

fn to_output(name: &str) -> RouteDestination {
    RouteDestination::Output {
        device: device(Some(name)),
    }
}

fn to_microphone(name: &str) -> RouteDestination {
    RouteDestination::Microphone { name: name.into() }
}

/// The microphone of the system stays as it is. Both together are in the tests of that.
fn with(routes: Vec<AudioRoute>) -> RoutingConfig {
    RoutingConfig {
        routes,
        system_microphone: false,
        ..RoutingConfig::default()
    }
}

fn state(router: &Router, id: &str) -> RouteState {
    router.route_statuses().remove(id).unwrap().state
}

fn waits(router: &Router, id: &str) -> bool {
    matches!(state(router, id), RouteState::Waiting(_))
}

/// The names of what a node is linked to.
pub(super) fn after(fake: &Fake, node: &str) -> BTreeSet<String> {
    let graph = fake.live.get();
    let links = graph.links.iter();
    let links = links.filter(|link| graph.nodes[&link.output_node].name == node);
    links
        .map(|link| graph.nodes[&link.input_node].name.clone())
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_game_is_the_microphone_of_a_call() {
    let fake = Fake::new();
    let before = fake.live.get();
    let mut route = AudioRoute::new("1", plays("Game"), to_app("Call", false));
    let router = start(&fake, with(vec![route.clone()]));
    let what = RouteState::Waiting("Game to play something".into());
    assert_eq!(state(&router, "1"), what);
    fake.add("Game", NodeClass::PlaybackStream);
    router.reconcile();
    assert_eq!(
        state(&router, "1"),
        RouteState::Waiting("Call to record".into())
    );
    assert_eq!(
        after(&fake, "Game"),
        set(&["speakers"]),
        "nobody listens yet"
    );

    let call = fake.add("Call", NodeClass::RecordingStream);
    router.reconcile();
    assert_eq!(state(&router, "1"), RouteState::Active);
    // It is heard as before, and besides goes to the call, which does not hear its microphone.
    assert_eq!(after(&fake, "Game"), set(&["speakers", "test.route.1"]));
    assert_eq!(after(&fake, "test.route.1"), set(&["test.input.for_call"]));
    assert_eq!(fake.device_of(call), ["test.input.for_call"]);

    // Both are started again.
    fake.change(|g| {
        for name in ["Game", "Call"] {
            let id = g.node_by_name(name).unwrap().id;
            remove_node(g, id);
        }
    });
    eventually(|| waits(&router, "1"));
    fake.add("Call", NodeClass::RecordingStream);
    fake.add("Game", NodeClass::PlaybackStream);
    eventually(|| state(&router, "1") == RouteState::Active);

    route.enabled = false;
    assert_eq!(reconfigure(&router, |c| c.routes = vec![route]), []);
    assert_eq!(state(&router, "1"), RouteState::Off);
    assert_eq!(after(&fake, "Game"), set(&["speakers"]));
    assert_eq!(after(&fake, "mic"), set(&["Call"]));
    assert!(
        !router
            .devices()
            .keys()
            .any(|d| matches!(d, DeckDevice::Route(_)))
    );
    drop(router);
    let after = fake.live.get();
    let names = |g: &Graph| g.nodes.values().map(|n| n.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&after)[..2], names(&before)[..]);
    assert_eq!(after.nodes.len(), 4);
}

#[test]
fn an_application_can_hear_its_microphone_as_well() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("Call", NodeClass::RecordingStream);
    let route = AudioRoute::new("1", plays("Game"), to_app("Call", true));
    let router = start(&fake, with(vec![route]));
    assert_eq!(state(&router, "1"), RouteState::Active);
    assert_eq!(after(&fake, "mic"), set(&["Call"]));
    assert_eq!(after(&fake, "test.route.1"), set(&["Call"]));
    // The user picks another microphone in the call: the route is not disturbed.
    assert_eq!(router.shutdown(), []);
    assert_eq!(after(&fake, "mic"), set(&["Call"]));
    assert_eq!(after(&fake, "Game"), set(&["speakers"]));
}

#[test]
fn a_source_can_leave_its_usual_output() {
    let fake = Fake::new();
    fake.add("headphones", NodeClass::Sink);
    let browser = fake.add("Browser", NodeClass::PlaybackStream);
    let mut route = AudioRoute::new("1", plays("Browser"), to_output("headphones"));
    route.keep_audible = false;
    // A rule has something else in mind, and so had the user.
    let config = RoutingConfig {
        rules: vec![RoutingRule::playback("browser", music())],
        ..RoutingConfig::default()
    };
    let router = start(&fake, config);
    let channel = DeviceRef::Channel("game".into());
    router.move_stream(browser, Some(&channel)).unwrap();
    assert_eq!(fake.device_of(browser), ["test.channel.game"]);
    assert_eq!(reconfigure(&router, |c| c.routes = vec![route.clone()]), []);
    assert_eq!(fake.device_of(browser), ["test.route.1"]);
    assert_eq!(after(&fake, "test.route.1"), set(&["headphones"]));
    assert_eq!(state(&router, "1"), RouteState::Active);

    // Without the destination nothing is taken away.
    let headphones = fake.live.get().node_by_name("headphones").unwrap().id;
    fake.change(|g| remove_node(g, headphones));
    eventually(|| fake.device_of(browser) == ["test.channel.game"]);
    assert!(waits(&router, "1"));
    fake.add("headphones", NodeClass::Sink);
    eventually(|| fake.device_of(browser) == ["test.route.1"]);

    route.keep_audible = true;
    assert_eq!(reconfigure(&router, |c| c.routes = vec![route]), []);
    eventually(|| after(&fake, "Browser") == set(&["test.channel.game", "test.route.1"]));
    assert_eq!(reconfigure(&router, |c| c.routes.clear()), []);
    assert_eq!(fake.device_of(browser), ["test.channel.game"]);
}

#[test]
fn a_stream_that_the_user_takes_away_stays_there_and_is_heard_in_the_route() {
    let fake = Fake::new();
    fake.add("headphones", NodeClass::Sink);
    let other = fake.add("other", NodeClass::Sink);
    let browser = fake.add("Browser", NodeClass::PlaybackStream);
    let mut route = AudioRoute::new("1", plays("Browser"), to_output("headphones"));
    route.keep_audible = false;
    let router = start(&fake, with(vec![route]));
    assert_eq!(fake.device_of(browser), ["test.route.1"]);
    fake.move_stream(browser, Some(other)).unwrap();
    for _ in 0..3 {
        assert_eq!(router.reconcile(), []);
        assert_eq!(after(&fake, "Browser"), set(&["other", "test.route.1"]));
    }
    // The same through the mixer of the deck.
    router.move_stream(browser, Some(&music())).unwrap();
    router.reconcile();
    let both = set(&["test.channel.music", "test.route.1"]);
    assert_eq!(after(&fake, "Browser"), both);
    assert_eq!(state(&router, "1"), RouteState::Active);
}

#[test]
fn virtual_microphones_are_shared_by_name() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("Music", NodeClass::PlaybackStream);
    let first = AudioRoute::new("1", plays("Game"), to_microphone("Radio"));
    let second = AudioRoute::new("2", plays("Music"), to_microphone("Radio"));
    let similar = AudioRoute::new("3", plays("Music"), to_microphone("RADIO"));
    let router = start(&fake, with(vec![first, second, similar]));
    let radio = fake
        .live
        .get()
        .node_by_name("test.input.radio")
        .cloned()
        .unwrap();
    assert_eq!(radio.description, "Radio");
    assert!(radio.is_source());
    for id in ["1", "2"] {
        assert_eq!(
            after(&fake, &format!("test.route.{id}")),
            set(&["test.input.radio"])
        );
        assert_eq!(state(&router, id), RouteState::Active);
    }
    assert_eq!(after(&fake, "test.route.3"), set(&["test.input.radio_2"]));
    let status = &router.route_statuses()["1"];
    assert_eq!(status.microphone.as_deref(), Some("Radio"));
    assert_eq!(status.bus.as_deref(), Some("test.route.1"));

    assert_eq!(reconfigure(&router, |c| c.routes[0].enabled = false), []);
    assert!(fake.live.get().node_by_name("test.input.radio").is_some());
    assert_eq!(reconfigure(&router, |c| c.routes[1].enabled = false), []);
    assert!(fake.live.get().node_by_name("test.input.radio").is_none());
    // The others keep their names, or whoever records from them would lose them.
    assert_eq!(state(&router, "3"), RouteState::Active);
    assert_eq!(after(&fake, "test.route.3"), set(&["test.input.radio_2"]));
}

#[test]
fn the_bus_has_the_volume() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("headphones", NodeClass::Sink);
    let mut route = AudioRoute::new("1", plays("Game"), to_output("headphones"));
    route.volume = 50;
    let router = start(&fake, with(vec![route]));
    let volume = || {
        fake.live
            .get()
            .node_by_name("test.route.1")
            .unwrap()
            .volume
            .unwrap()
    };
    assert_eq!((volume().level, volume().muted), (0.5, false));
    router.set_route_level("1", 900, true);
    eventually(|| volume().muted && volume().level == 2.0);
    assert_eq!(router.config().routes[0].volume, 200);
    // Somebody turns it down in the mixer of the system.
    let bus = fake.live.get().node_by_name("test.route.1").unwrap().id;
    fake.set_volume(bus, 0.1).unwrap();
    router.reconcile();
    assert_eq!(volume().level, 0.1);
    // Both sides in one ear are twice as much.
    assert_eq!(reconfigure(&router, |c| c.routes[0].mono = true), []);
    assert!((volume().level - 2.0 * 0.7937).abs() < 1e-3);
    let graph = fake.live.get();
    let headphones = graph.node_by_name("headphones").unwrap().id;
    assert_eq!(graph.links_between(bus, headphones).count(), 4);
}

/// The strip of all routes: on top of the volume of each, once, and not a reason to begin anew.
#[test]
fn all_routes_have_one_level_and_mute_together() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("Music", NodeClass::PlaybackStream);
    fake.add("headphones", NodeClass::Sink);
    let sounds = RouteSource::Deck {
        sound: DeckSound::Soundboard,
    };
    let mut quiet = AudioRoute::new("1", plays("Game"), to_output("headphones"));
    quiet.volume = 50;
    let mut folded = AudioRoute::new("2", plays("Music"), to_output("headphones"));
    folded.mono = true;
    let carried = AudioRoute::new("3", sounds, to_output("headphones"));
    let mut config = with(vec![quiet, folded, carried]);
    // Known before there is any route, so that none is heard for a moment.
    config.route_master = RouteMaster::new(-6.0, true);
    let router = start(&fake, config);
    let volume = |id: &str| {
        let graph = fake.live.get();
        let bus = graph.node_by_name(&format!("test.route.{id}")).unwrap();
        bus.volume.unwrap()
    };
    let expect = |factor: f32, muted: bool| {
        eventually(|| {
            let volumes = ["1", "2", "3"].map(volume);
            let wanted = [0.5, 0.7937, 1.0].map(|level| level * factor);
            let mut both = volumes.iter().zip(wanted);
            both.all(|(volume, wanted)| {
                volume.muted == muted && (volume.level - wanted).abs() < 1e-3
            })
        });
    };
    expect(0.7943, true);
    let job = router.carry_jobs().pop().unwrap();
    assert_eq!(job.level(), 1.0, "the bus has it already");

    router.set_route_master(RouteMaster::new(-6.0, false));
    expect(0.7943, false);
    // An edit of a rule changes the configuration as a whole.
    let rule = RoutingRule::playback("Game", DeviceRef::Channel("game".into()));
    assert_eq!(reconfigure(&router, |c| c.rules.push(rule)), []);
    expect(0.7943, false);
    router.set_route_master(RouteMaster::default());
    expect(1.0, false);
    router.set_route_master(RouteMaster::new(12.0, false));
    eventually(|| volume("3").level > 1.58);
    assert!((volume("2").level - 1.585 * 0.7937).abs() < 1e-3);
    router.set_route_master(RouteMaster::new(f32::NEG_INFINITY, false));
    expect(0.0, false);
}

#[test]
fn one_stream_is_followed_when_its_title_changes() {
    let fake = Fake::new();
    fake.add("headphones", NodeClass::Sink);
    let title = |id: NodeId, title: &str| {
        fake.change(|g| g.nodes.get_mut(&id).unwrap().media_name = title.into());
    };
    let song = fake.add("Browser", NodeClass::PlaybackStream);
    let film = fake.add("Browser", NodeClass::PlaybackStream);
    title(song, "Song");
    title(film, "Film");
    let source = RouteSource::App {
        app: app("Browser"),
        title: Some("Song".into()),
    };
    let route = AudioRoute::new("1", source, to_output("headphones"));
    let router = start(&fake, with(vec![route]));
    let heard = |id| {
        let graph = fake.live.get();
        let bus = graph.node_by_name("test.route.1").unwrap().id;
        graph.links_between(id, bus).next().is_some()
    };
    assert!(heard(song) && !heard(film));
    title(song, "Next song");
    router.reconcile();
    assert!(heard(song) && !heard(film));
    fake.change(|g| remove_node(g, song));
    eventually(|| waits(&router, "1"));
    title(film, "Song");
    eventually(|| heard(film));
}

#[test]
fn routes_in_a_circle_are_refused() {
    let fake = Fake::new();
    fake.add("headphones", NodeClass::Sink);
    let there = AudioRoute::new("1", output(Some("speakers")), to_output("headphones"));
    let back = AudioRoute::new("2", output(Some("headphones")), to_output("speakers"));
    let own = AudioRoute::new("3", output(None), to_output("speakers"));
    let router = start(&fake, with(vec![there]));
    let refused = |route: &AudioRoute| match router.check_route(route) {
        Err(RoutingError::Feedback(text)) => text,
        other => panic!("{other:?}"),
    };
    // It says what would be heard, by which way, and how to get out of it.
    let text = "this would howl: headphones \u{2192} speakers \u{2192} headphones. Choose another \
                output, or switch off the route \u{201c}Sound of speakers to headphones\u{201d}";
    assert_eq!(refused(&back), text);
    let text = "this would send the sound of the default output (speakers) back to itself and \
                howl. Choose another output";
    assert_eq!(refused(&own), text);
    // Whoever puts it into the settings all the same.
    let errors = reconfigure(&router, |c| c.routes.push(back.clone()));
    assert!(
        matches!(&errors[..], [RoutingError::Feedback(_)]),
        "{errors:?}"
    );
    assert_eq!(state(&router, "1"), RouteState::Active);
    assert!(matches!(state(&router, "2"), RouteState::Failed(_)));
    assert_eq!(after(&fake, "test.route.2"), set(&[]));
    // It works as soon as the other one is off.
    assert_eq!(reconfigure(&router, |c| c.routes[0].enabled = false), []);
    assert_eq!(state(&router, "2"), RouteState::Active);
}

#[test]
fn circles_through_the_mixer_and_filters_are_found() {
    let fake = Fake::new();
    let channel = RouteDevice {
        name: Some("test.channel.music".into()),
        label: "Music".into(),
    };
    let path = |from: MixerEnd, to: MixerEnd| MixerPath { from, to };
    let mix = || MixerEnd::Sound(DeckSound::Stream);
    let music = || MixerEnd::Sound(DeckSound::Channel("music".into()));
    let sink = |name: &str| MixerEnd::Device(name.into(), Direction::Playback);
    let config = RoutingConfig {
        stream_device: true,
        mixer_paths: vec![
            path(sink("test.channel.music"), music()),
            path(music(), mix()),
            path(mix(), sink("test.stream")),
        ],
        ..RoutingConfig::default()
    };
    let router = start(&fake, config);
    let sound = |sound| RouteSource::Deck { sound };
    let into_music = RouteDestination::Output { device: channel };
    let looped = AudioRoute::new("1", sound(DeckSound::Stream), into_music.clone());
    let Err(RoutingError::Feedback(text)) = router.check_route(&looped) else {
        panic!("it is a loop");
    };
    // By the names that people know, not by ids.
    assert_eq!(
        text,
        "this would howl: Stream mix \u{2192} Music channel \u{2192} Stream mix. Choose another \
         output, or take the Music channel out of the stream mix"
    );
    let fine = AudioRoute::new("1", sound(DeckSound::Microphone), into_music);
    assert!(router.check_route(&fine).is_ok());

    // An echo canceller: what goes into it comes out of it.
    let input = fake.add("echo in", NodeClass::Sink);
    let out = fake.add("echo out", NodeClass::PlaybackStream);
    fake.change(|g| {
        for id in [input, out] {
            let node = g.nodes.get_mut(&id).unwrap();
            node.is_filter = true;
            node.link_group = Some("echo".into());
        }
    });
    let echo = AudioRoute::new("1", output(Some("speakers")), to_output("echo in"));
    assert!(matches!(
        router.check_route(&echo),
        Err(RoutingError::Feedback(_))
    ));
}

#[test]
fn an_application_does_not_hear_itself() {
    let fake = Fake::new();
    fake.add("Call", NodeClass::PlaybackStream);
    fake.add("Game", NodeClass::PlaybackStream);
    let hears = fake.add("Call", NodeClass::RecordingStream);
    let router = start(&fake, with(Vec::new()));
    let itself = AudioRoute::new("1", plays("Call"), to_app("Call", false));
    assert!(router.check_route(&itself).is_err());
    // Everything that is heard has what the others in the call say.
    let everything = AudioRoute::new("1", output(None), to_app("Call", false));
    let status = router.check_route(&everything).unwrap();
    assert!(status.warning.unwrap().contains("Call"));
    let game = AudioRoute::new("1", plays("Game"), to_app("Call", false));
    assert_eq!(router.check_route(&game).unwrap().warning, None);

    // The user chooses the virtual microphone in the call by themselves.
    let radio = AudioRoute::new("1", plays("Call"), to_microphone("Radio"));
    assert_eq!(reconfigure(&router, |c| c.routes = vec![radio]), []);
    let radio = fake.live.get().node_by_name("test.input.radio").unwrap().id;
    fake.move_stream(hears, Some(radio)).unwrap();
    eventually(|| matches!(state(&router, "1"), RouteState::Failed(_)));
    assert_eq!(after(&fake, "test.route.1"), set(&[]));
    fake.move_stream(hears, None).unwrap();
    eventually(|| state(&router, "1") == RouteState::Active);
}

#[test]
fn the_sounds_of_the_deck() {
    let fake = Fake::new();
    fake.add("Call", NodeClass::RecordingStream);
    let sound =
        |id: &str, sound| AudioRoute::new(id, RouteSource::Deck { sound }, to_app("Call", true));
    let config = RoutingConfig {
        stream_device: true,
        mixer_paths: vec![MixerPath {
            from: MixerEnd::Sound(DeckSound::Stream),
            to: MixerEnd::Device("test.stream".into(), Direction::Playback),
        }],
        ..with(vec![
            sound("1", DeckSound::Stream),
            sound("2", DeckSound::Soundboard),
            sound("3", DeckSound::Channel("music".into())),
            sound("4", DeckSound::Channel("gone".into())),
        ])
    };
    let router = Router::start(fake.clone(), config, options()).unwrap();
    assert_eq!(router.reconcile().len(), 1);
    assert_eq!(after(&fake, "test.stream"), set(&["test.route.1"]));
    assert_eq!(after(&fake, "test.channel.music"), set(&["test.route.3"]));
    assert!(matches!(state(&router, "4"), RouteState::Failed(_)));
    // No device has the soundboard, so the application plays it into the bus.
    let jobs = router.carry_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].inputs, [CarryInput::Deck(DeckSound::Soundboard)]);
    assert_eq!(jobs[0].output, "test.route.2");
    assert_eq!(state(&router, "2"), RouteState::Active);
}

#[test]
fn a_link_that_others_remove_again_and_again_is_given_up() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("headphones", NodeClass::Sink);
    let route = AudioRoute::new("1", plays("Game"), to_output("headphones"));
    let router = start(&fake, with(vec![route]));
    let cut = || {
        fake.change(|g| {
            let bus = g.node_by_name("test.route.1").unwrap().id;
            g.links.retain(|link| link.output_node != bus);
        });
        router.reconcile();
    };
    cut();
    assert_eq!(state(&router, "1"), RouteState::Active, "made again");
    for _ in 0..3 {
        cut();
    }
    let is_given_up = || matches!(state(&router, "1"), RouteState::Failed(_));
    assert!(is_given_up());
    // A fader that moves does not try again, and a change of the settings does.
    let events = router.subscribe();
    for step in 1..20 {
        router.set_route_master(RouteMaster::new(-step as f32, false));
        router.reconcile();
        assert!(is_given_up(), "at -{step} dB");
    }
    let is_failure = |event| matches!(event, RouterEvent::Failed { .. });
    assert!(!events.try_iter().any(is_failure), "and is not told again");
    router.set_config(router.config());
    eventually(|| state(&router, "1") == RouteState::Active);
}

#[test]
fn routes_end_with_routing_and_come_back_with_the_server() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    let route = AudioRoute::new("1", plays("Game"), to_microphone("Radio"));
    let router = start(&fake, with(vec![route]));
    let events = router.subscribe();
    fake.crash();
    eventually(|| waits(&router, "1"));
    assert!(events.try_iter().any(|e| e == RouterEvent::RoutesChanged));
    fake.boot();
    fake.add("Game", NodeClass::PlaybackStream);
    eventually(|| state(&router, "1") == RouteState::Active);

    assert_eq!(reconfigure(&router, |c| c.enabled = false), []);
    assert_eq!(state(&router, "1"), RouteState::Off);
    assert_eq!(after(&fake, "Game"), set(&["speakers"]));
    assert!(router.devices().is_empty());
}

/// Windows: no links and no virtual devices of our own.
#[test]
fn routes_without_links_are_carried() {
    let fake = Fake::with(Capabilities {
        move_playback: true,
        move_recording: true,
        moves_whole_process: true,
        ..Capabilities::none()
    });
    fake.add("headphones", NodeClass::Sink);
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("Call", NodeClass::RecordingStream);
    let mut config = with(vec![AudioRoute::new(
        "1",
        plays("Game"),
        to_output("headphones"),
    )]);
    config.channels.clear();
    config.microphone_device = false;
    config.stream_device = false;
    let router = start(&fake, config);
    let job = router.carry_jobs().pop().unwrap();
    assert_eq!(job.inputs, [CarryInput::Program("game".into())]);
    assert_eq!(job.output, "headphones");
    assert_eq!(state(&router, "1"), RouteState::Active);

    // For a microphone it takes a cable.
    let errors = reconfigure(&router, |c| {
        c.routes[0].destination = to_app("Call", true);
    });
    assert!(
        matches!(&errors[..], [RoutingError::Unsupported(_)]),
        "{errors:?}"
    );
    assert!(router.carry_jobs().is_empty());
    fake.add("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink);
    fake.add("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source);
    eventually(|| state(&router, "1") == RouteState::Active);
    let job = router.carry_jobs().pop().unwrap();
    let microphone = CarryInput::Device {
        name: "mic".into(),
        side: Direction::Recording,
    };
    assert_eq!(job.effects, CarryEffects::Inside);
    // The application applies the level of all routes with that of the route, once.
    router.set_route_master(RouteMaster::new(-6.0, false));
    eventually(|| (router.carry_jobs()[0].level() - 0.7943).abs() < 1e-3);
    router.set_route_master(RouteMaster::new(-6.0, true));
    eventually(|| router.carry_jobs()[0].level() == 0.0);
    router.set_route_master(RouteMaster::default());
    // It is not for the volume and the mute of the route.
    assert_eq!(job.inputs, [CarryInput::Program("game".into())]);
    assert_eq!(job.besides, [microphone]);
    assert!(job.output.starts_with("CABLE Input"));
    assert_eq!(
        after(&fake, "CABLE Output (VB-Audio Virtual Cable)"),
        set(&["Call"])
    );

    // Two routes into one application share its cable, and the microphone is in it once.
    fake.add("Music", NodeClass::PlaybackStream);
    let second = AudioRoute::new("2", plays("Music"), to_app("Call", true));
    assert_eq!(reconfigure(&router, |c| c.routes.push(second)), []);
    let jobs = router.carry_jobs();
    assert_eq!(jobs[0].output, jobs[1].output);
    assert_eq!((jobs[0].besides.len(), jobs[1].besides.len()), (1, 0));
    assert_eq!(reconfigure(&router, |c| c.routes[0].enabled = false), []);
    assert_eq!(router.carry_jobs()[0].besides.len(), 1);

    assert_eq!(reconfigure(&router, |c| c.routes.clear()), []);
    eventually(|| after(&fake, "mic") == set(&["Call"]));
}

/// Windows: a channel that is not there has no sound.
#[test]
fn a_channel_that_is_off_is_not_carried() {
    let fake = Fake::with(Capabilities::none());
    fake.add("headphones", NodeClass::Sink);
    fake.add("cable", NodeClass::Sink);
    let source = RouteSource::Deck {
        sound: DeckSound::Channel("music".into()),
    };
    let mut config = with(vec![AudioRoute::new("1", source, to_output("headphones"))]);
    config.channels.retain(|channel| channel.id == "music");
    config.channels[0].device = Some("cable".into());
    config.microphone_device = false;
    config.stream_device = false;
    let router = start(&fake, config);
    assert_eq!(state(&router, "1"), RouteState::Active);
    assert_eq!(router.carry_jobs().len(), 1);
    reconfigure(&router, |c| c.channels[0].enabled = false);
    let RouteState::Failed(error) = state(&router, "1") else {
        panic!("{:?}", state(&router, "1"));
    };
    assert!(error.to_string().contains("Music"), "{error}");
    assert!(router.carry_jobs().is_empty());
    reconfigure(&router, |c| c.channels.clear());
    assert!(matches!(state(&router, "1"), RouteState::Failed(_)));
}

/// Windows: the desktop is what the other programs play, wherever that is.
#[test]
fn the_sound_of_programs_is_not_that_of_an_output() {
    let fake = Fake::new();
    fake.add("Call", NodeClass::PlaybackStream);
    fake.add("Call", NodeClass::RecordingStream);
    let mix = || MixerEnd::Sound(DeckSound::Stream);
    let config = RoutingConfig {
        mixer_paths: vec![MixerPath {
            from: MixerEnd::Programs,
            to: mix(),
        }],
        ..RoutingConfig::default()
    };
    let router = start(&fake, config);
    let stream = || RouteSource::Deck {
        sound: DeckSound::Stream,
    };
    let to_default = RouteDestination::Output {
        device: device(None),
    };
    let route = AudioRoute::new("1", stream(), to_default);
    assert_eq!(router.check_route(&route).unwrap().warning, None);
    // The others in a call are in it all the same.
    let call = AudioRoute::new("1", stream(), to_app("Call", true));
    let warning = router.check_route(&call).unwrap().warning.unwrap();
    assert!(warning.contains("others hear themselves"), "{warning}");
}

/// Discord, whose streams are not called Discord, and not even alike.
#[test]
fn an_application_is_followed_by_its_program() {
    let fake = Fake::new();
    let add = |name: &str, class| {
        let id = fake.add(name, class);
        fake.change(|g| {
            let app = &mut g.nodes.get_mut(&id).unwrap().app;
            (app.name, app.binary) = (name.to_owned(), "Discord".to_owned());
        });
        id
    };
    add("discord", NodeClass::PlaybackStream);
    add("Chromium", NodeClass::PlaybackStream);
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("headphones", NodeClass::Sink);
    let discord = AppRef {
        name: "Discord".into(),
        binary: "discord".into(),
        ..AppRef::default()
    };
    let of_all = RouteSource::App {
        app: discord.clone(),
        title: None,
    };
    let into = RouteDestination::App {
        app: discord,
        keep_microphone: false,
    };
    let itself = AudioRoute::new("3", of_all.clone(), into.clone());
    let router = start(
        &fake,
        with(vec![
            AudioRoute::new("1", of_all, to_output("headphones")),
            AudioRoute::new("2", plays("Game"), into),
        ]),
    );
    for name in ["discord", "Chromium"] {
        assert!(after(&fake, name).contains("test.route.1"), "{name}");
    }
    assert_eq!(
        state(&router, "2"),
        RouteState::Waiting("Discord to record".into())
    );
    add("WEBRTC VoiceEngine", NodeClass::RecordingStream);
    eventually(|| state(&router, "2") == RouteState::Active);
    let Err(RoutingError::Feedback(text)) = router.check_route(&itself) else {
        panic!("it would hear itself");
    };
    assert!(text.starts_with("Discord would hear itself"), "{text}");
}

/// The session manager puts a stream where it was the last time.
fn restore(fake: &Fake, stream: NodeId, device: &str) {
    let device = fake.live.get().node_by_name(device).unwrap().id;
    fake.move_stream(stream, Some(device)).unwrap();
}

#[test]
fn a_restarted_application_is_heard_where_the_route_says_now() {
    let fake = Fake::new();
    fake.add("headphones", NodeClass::Sink);
    let mut route = AudioRoute::new("1", plays("Game"), to_output("headphones"));
    route.keep_audible = false;
    let router = start(&fake, with(vec![route.clone()]));
    let game = fake.add("Game", NodeClass::PlaybackStream);
    eventually(|| fake.device_of(game) == ["test.route.1"]);
    fake.change(|g| remove_node(g, game));
    eventually(|| waits(&router, "1"));

    route.keep_audible = true;
    assert_eq!(reconfigure(&router, |c| c.routes = vec![route.clone()]), []);
    let game = fake.add("Game", NodeClass::PlaybackStream);
    restore(&fake, game, "test.route.1");
    eventually(|| after(&fake, "Game") == set(&["speakers", "test.route.1"]));
    assert_eq!(fake.live.get().node(game).unwrap().target, None);
    // The worker makes the links first, and says how the route is doing at the end of its round.
    eventually(|| state(&router, "1") == RouteState::Active);

    // Neither does another application belong there.
    let other = fake.add("Browser", NodeClass::PlaybackStream);
    restore(&fake, other, "test.route.1");
    eventually(|| after(&fake, "Browser") == set(&["speakers"]));

    // One that insists is not fought forever.
    for _ in 0..5 {
        restore(&fake, other, "test.route.1");
        router.reconcile();
    }
    assert_eq!(fake.device_of(other), ["test.route.1"]);
}

#[test]
fn a_restarted_call_does_not_keep_a_microphone_without_sound() {
    let fake = Fake::new();
    let call = fake.add("Call", NodeClass::RecordingStream);
    fake.add("Game", NodeClass::PlaybackStream);
    let route = AudioRoute::new("1", plays("Game"), to_app("Call", false));
    let radio = AudioRoute::new("2", plays("Game"), to_microphone("Radio"));
    let router = start(&fake, with(vec![route, radio]));
    assert_eq!(fake.device_of(call), ["test.input.for_call"]);
    fake.change(|g| {
        for name in ["Game", "Call"] {
            let id = g.node_by_name(name).unwrap().id;
            remove_node(g, id);
        }
    });
    eventually(|| waits(&router, "1"));
    // The game is not there, so the call is to hear the user.
    let call = fake.add("Call", NodeClass::RecordingStream);
    restore(&fake, call, "test.input.for_call");
    eventually(|| fake.device_of(call) == ["mic"]);
    // A microphone with a name of its own is for everybody who chooses it.
    let other = fake.add("Recorder", NodeClass::RecordingStream);
    restore(&fake, other, "test.input.radio");
    router.reconcile();
    assert_eq!(fake.device_of(other), ["test.input.radio"]);
}

#[test]
fn the_silence_takes_what_has_no_output() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    let to_default = RouteDestination::Output {
        device: device(None),
    };
    let stream = RouteSource::Input {
        device: device(None),
    };
    let route = AudioRoute::new("1", plays("Game"), to_microphone("Radio"));
    let router = start(
        &fake,
        with(vec![route, AudioRoute::new("2", stream, to_default)]),
    );
    let devices = router.devices();
    let priority = |device: &DeckDevice| devices[device].spec.priority;
    let silence = priority(&DeckDevice::Silence);
    for device in devices.keys().filter(|d| **d != DeckDevice::Silence) {
        assert!(priority(device) < silence, "{device:?}");
    }
    assert_eq!(state(&router, "2"), RouteState::Active);
    // The last output is unplugged, and the system takes what is left. That is not an output.
    fake.change(|g| {
        let speakers = g.node_by_name("speakers").unwrap().id;
        remove_node(g, speakers);
        g.defaults.sink = Some("test.silence".into());
    });
    let waiting = RouteState::Waiting("an output to be connected".into());
    eventually(|| state(&router, "2") == waiting);
    assert_eq!(reconfigure(&router, |c| c.routes.clear()), []);
    assert!(!router.devices().contains_key(&DeckDevice::Silence));
}

#[test]
fn no_route_is_made_without_the_silence() {
    let fake = Fake::new();
    fake.add("headphones", NodeClass::Sink);
    let router = start(&fake, with(Vec::new()));
    let error = RoutingError::Invalid("no room".into());
    fake.failures.lock().push(error.clone());
    let route = AudioRoute::new("1", output(None), to_output("headphones"));
    let errors = reconfigure(&router, |c| c.routes.push(route));
    assert_eq!(errors, std::slice::from_ref(&error));
    assert_eq!(state(&router, "1"), RouteState::Failed(error));
    let is_bus = |device: &DeckDevice| matches!(device, DeckDevice::Route(_));
    assert!(!router.devices().keys().any(is_bus));
    assert_eq!(reconfigure(&router, |_| {}), []);
    assert_eq!(state(&router, "1"), RouteState::Active);
}

/// macOS: the output of the route is a tap.
#[test]
fn routes_with_taps() {
    use super::taps::{Mac, music_only};
    let mac = Mac::new(Some(true));
    let mut route = AudioRoute::new("1", plays("App"), to_output("speakers"));
    route.destination = RouteDestination::Output {
        device: device(Some("other")),
    };
    let mut config = music_only();
    config.routes = vec![route.clone()];
    add_node(&mut mac.system.lock(), 2, "other", NodeClass::Sink, &[]);
    mac.poll();
    let router = Router::start(mac.clone(), config, options()).unwrap();
    assert_eq!(router.reconcile(), []);
    let job = router.carry_jobs().pop().unwrap();
    let tap = CarryInput::Device {
        name: "test.route.1".into(),
        side: Direction::Playback,
    };
    assert_eq!(job.inputs, [tap]);
    assert_eq!(mac.plays_on(), "speakers", "a copy");
    route.keep_audible = false;
    assert_eq!(reconfigure(&router, |c| c.routes = vec![route.clone()]), []);
    assert_eq!(mac.plays_on(), "test.route.1");

    route.destination = to_app("Call", false);
    let errors = reconfigure(&router, |c| c.routes = vec![route]);
    assert!(
        matches!(&errors[..], [RoutingError::Unsupported(_)]),
        "{errors:?}"
    );
    assert_eq!(mac.plays_on(), "speakers");
}

/// While there are effects, the application takes the sound from one output of a route to another. The
/// destination hears the first until that works, and again when it does not any more.
#[test]
fn effects_are_a_detour_that_never_makes_a_route_silent() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("headphones", NodeClass::Sink);
    let mut route = AudioRoute::new("1", plays("Game"), to_output("headphones"));
    route.volume = 50;
    let mut config = with(vec![route]);
    config.route_master = RouteMaster::new(-6.0, false);
    let router = start(&fake, config);
    let level = |name: &str| {
        let node = fake.live.get().node_by_name(name).cloned();
        node.and_then(|node| node.volume)
            .map(|volume| (volume.level, volume.muted))
    };
    let is = |name: &str, wanted: f32, muted: bool| {
        level(name).is_some_and(|(level, is)| (level - wanted).abs() < 1e-3 && is == muted)
    };
    const BUS: &str = "test.route.1";
    const BEHIND: &str = "test.route.1.effects";
    assert!(is(BUS, 0.5 * 0.7943, false) && level(BEHIND).is_none());
    assert!(router.carry_jobs().is_empty());

    router.set_route_effects(true);
    eventually(|| router.carry_jobs().len() == 1);
    let job = router.carry_jobs().pop().unwrap();
    let bus = CarryInput::Device {
        name: BUS.into(),
        side: Direction::Playback,
    };
    assert_eq!(
        (job.inputs, job.output.as_str(), job.effects),
        (vec![bus], BEHIND, CarryEffects::Detour)
    );
    assert_eq!((job.volume, job.master), (100, RouteMaster::default()));
    assert_eq!(after(&fake, BUS), set(&["headphones"]), "nobody does it");
    assert!(is(BUS, 0.5 * 0.7943, false));
    assert_eq!(state(&router, "1"), RouteState::Active);

    let ready = |ids: &[&str]| router.set_effects_ready(set(ids));
    ready(&["1", "another"]);
    eventually(|| after(&fake, BEHIND) == set(&["headphones"]));
    assert_eq!(after(&fake, BUS), set(&[]));
    // The volume of the route is before the effects, the level of all behind them.
    assert!(is(BUS, 0.5, false) && is(BEHIND, 0.7943, false));
    eventually(|| router.route_statuses()["1"].bus.as_deref() == Some(BEHIND));
    assert_eq!(state(&router, "1"), RouteState::Active);
    // Together no more than 200 %, as without effects.
    router.set_route_master(RouteMaster::new(12.0, false));
    router.set_route_level("1", 160, false);
    eventually(|| is(BUS, 1.6, false) && is(BEHIND, 1.25, false));
    // An echo ends with the mute of the route.
    router.set_route_level("1", 160, true);
    eventually(|| is(BUS, 1.6, true) && is(BEHIND, 1.25, true));
    router.set_route_level("1", 0, false);
    eventually(|| is(BUS, 0.0, false) && is(BEHIND, 0.0, false));
    router.set_route_level("1", 100, false);
    router.set_route_master(RouteMaster::new(-6.0, true));
    eventually(|| is(BUS, 1.0, false) && is(BEHIND, 0.7943, true));

    ready(&[]);
    eventually(|| after(&fake, BUS) == set(&["headphones"]));
    assert_eq!(after(&fake, BEHIND), set(&[]));
    assert!(is(BUS, 0.7943, true));
    ready(&["1"]);
    eventually(|| after(&fake, BEHIND) == set(&["headphones"]));
    router.set_route_effects(false);
    eventually(|| after(&fake, BUS) == set(&["headphones"]));
    assert!(router.carry_jobs().is_empty());
    eventually(|| level(BEHIND).is_none());

    // What worked before is not taken for granted.
    router.set_route_effects(true);
    eventually(|| router.carry_jobs().len() == 1);
    router.reconcile();
    assert_eq!(after(&fake, BUS), set(&["headphones"]));
}

/// The way through the effects is one of the route: a circle is found all the same, and the call is not
/// warned of its own route.
#[test]
fn effects_do_not_hide_a_circle() {
    let fake = Fake::new();
    fake.add("Game", NodeClass::PlaybackStream);
    fake.add("Call", NodeClass::RecordingStream);
    let source = output(Some("speakers"));
    let first = AudioRoute::new("1", source, to_app("Call", false));
    let sounds = RouteSource::Deck {
        sound: DeckSound::Soundboard,
    };
    let second = AudioRoute::new("2", sounds, to_app("Call", false));
    let mut config = with(vec![first, second]);
    config.route_effects = true;
    let router = start(&fake, config);
    router.set_effects_ready(set(&["1", "2"]));
    for id in ["1", "2"] {
        let behind = format!("test.route.{id}.effects");
        eventually(|| after(&fake, &behind) == set(&["test.input.for_call"]));
        eventually(|| state(&router, id) == RouteState::Active);
        assert_eq!(router.route_statuses()[id].warning, None);
    }
    // The sound of the deck is played into the first output, and that recorded for the second.
    let jobs = router.carry_jobs();
    let of_second = jobs.iter().filter(|job| job.route == "2");
    let ways: Vec<_> = of_second
        .map(|job| (job.output.as_str(), job.effects))
        .collect();
    assert_eq!(
        ways,
        [
            ("test.route.2", CarryEffects::None),
            ("test.route.2.effects", CarryEffects::Detour)
        ]
    );
    // What the call hears back into what the first route takes.
    let back = AudioRoute::new(
        "3",
        RouteSource::Input {
            device: device(Some("test.input.for_call")),
        },
        to_output("speakers"),
    );
    assert!(matches!(
        router.check_route(&back),
        Err(RoutingError::Feedback(_))
    ));
}
