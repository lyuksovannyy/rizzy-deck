//! The mixer channel of the routes, which gives all of them one level and mute. The Mixer page has no strip
//! for it yet, so these tests ask for the channel and use its commands.
//!
//! With real sound it is tried in `system_microphone.rs`.

#[path = "support/sound.rs"]
mod sound;

use deck_audio::gain::MIN_DB;
use deck_audio::{ChannelConfig, MixId, MixerConfig, ROUTES_KEY, SPLIT_KEY};
use deck_core::command::{Invocation, category};
use deck_core::flume;
use deck_core::fs::load_json;
use deck_core::paths::Paths;
use deck_core::serde_json::{Value, json};
use deck_routing::{
    AppRef, AudioRoute, CarryInput, DeckSound, DeviceRef, Graph, RouteDestination, RouteDevice,
    RouteSource, RoutingBackend as _, RoutingConfig, RoutingRule,
};
use gpui_kit::TestAppContext;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::services::headless::{FakeSound, Headless};
use rizzy_deck::services::{Backends, ChainTarget, RouteHealth, tap_id};
use sound::RoutesAudio;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const COMMAND: &str = "mixer.channel.app-router";

fn backends(app: &Headless, sound: &FakeSound) -> Backends {
    let system = sound.clone();
    Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(|| Ok(Box::new(RoutesAudio::default())))),
        ..app.backends()
    }
}

/// The application with the channel of the routes, and with a game that a call can hear.
fn start_with(folder: &Path, sound: &FakeSound) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
    app.services.audio.offer_routes();
    let backends = backends(&app, sound);
    app.run(backends).unwrap();
    eventually("the channels", || {
        (app.services.audio.told_config()).is_ok_and(|config| config.channels.len() >= 8)
    });
    app
}

fn start(folder: &Path) -> (Headless, FakeSound) {
    let sound = FakeSound::with_links();
    sound.play("Celeste");
    sound.play("Discord");
    sound.record("Discord");
    let app = start_with(folder, &sound);
    (app, sound)
}

#[track_caller]
fn eventually(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn run(app: &Headless, action: &str) {
    let invocation = Invocation::new(format!("{COMMAND}.{action}"));
    app.services.commands.invoke(&invocation).unwrap();
}

fn invoke(app: &Headless, id: &str, args: Value) -> Result<(), String> {
    let invocation = Invocation::with_args(id, args);
    let result = app.services.commands.invoke(&invocation);
    result.map_err(|error| error.to_string())
}

fn channel(app: &Headless, key: &str) -> ChannelConfig {
    let mixer = app.services.audio.mixer().unwrap();
    let id = mixer.channel_for_key(key).unwrap();
    mixer.channel(id).unwrap()
}

fn named(name: &str) -> AppRef {
    AppRef {
        name: name.into(),
        ..AppRef::default()
    }
}

/// The game into the call.
fn into_the_call() -> AudioRoute {
    AudioRoute::new(
        "celeste-to-discord",
        RouteSource::App {
            app: named("Celeste"),
            title: None,
        },
        RouteDestination::App {
            app: named("Discord"),
            keep_microphone: false,
        },
    )
}

fn sounds_to(device: RouteDevice) -> AudioRoute {
    let sound = DeckSound::Soundboard;
    let destination = RouteDestination::Output { device };
    AudioRoute::new("sounds", RouteSource::Deck { sound }, destination)
}

const BUS: &str = "rizzy_deck.route.celeste_to_discord";

/// The level and mute of the output that the route is made of.
fn bus(graph: &Graph) -> Option<(f32, bool)> {
    let volume = graph.node_by_name(BUS)?.volume?;
    Some((volume.level, volume.muted))
}

fn eventually_bus(sound: &FakeSound, level: f32, muted: bool) {
    eventually(&format!("{level} on the bus, muted: {muted}"), || {
        bus(&sound.graph()).is_some_and(|(is, mute)| mute == muted && (is - level).abs() < 1e-3)
    });
}

fn heard_by_the_call(graph: &Graph) -> bool {
    let Some(bus) = graph.node_by_name(BUS) else {
        return false;
    };
    graph.links.iter().any(|link| link.output_node == bus.id)
}

/// A mixer from before there was such a channel gets one behind the soundboard, and nothing else in it
/// changes. Then the place is the user's.
#[test]
fn an_older_mixer_gets_the_channel_once() {
    let folder = tempfile::tempdir().unwrap();
    let paths = Paths::with_root(folder.path());
    paths.create_all().unwrap();
    let file = MixerConfig::file(&paths);
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/voice/config/mixer.json"
    );
    std::fs::copy(fixture, &file).unwrap();
    let old = MixerConfig::load(&file).unwrap();
    let names = |config: &MixerConfig| -> Vec<String> {
        let channels = config.channels.iter();
        channels.map(|channel| channel.name.clone()).collect()
    };

    let (app, _sound) = start(folder.path());
    let mixer = app.services.audio.mixer().unwrap();
    let config = mixer.config();
    assert_eq!(
        names(&config)[..4],
        ["Microphone", "Soundboard", "App Router", "Game"]
    );
    for channel in &old.channels {
        assert_eq!(config.channel(channel.id), Some(channel));
    }
    let routes = channel(&app, ROUTES_KEY);
    assert_eq!(routes.id.0, 8, "an id that no channel had");
    assert_eq!(app.services.audio.routes_channel(), Some(routes.id));
    assert_eq!((routes.monitor.gain_db, routes.muted), (0.0, false));

    mixer.move_channel(routes.id, 0).unwrap();
    mixer.set_name(routes.id, "Past the mixer").unwrap();
    mixer.set_fader(routes.id, MixId::Monitor, -6.0).unwrap();
    mixer.set_hidden(routes.id, true).unwrap();
    drop(app);
    let (app, _sound) = start(folder.path());
    let config = app.services.audio.config().unwrap();
    assert_eq!(config.channels.len(), 8);
    let again = &config.channels[0];
    assert_eq!(
        (again.id, again.name.as_str()),
        (routes.id, "Past the mixer")
    );
    assert!(again.hidden && again.stream.gain_db == -6.0);
}

/// Without being asked the application leaves the mixer as it is.
#[test]
fn nobody_gets_the_channel_before_there_is_a_strip_for_it() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    eventually("the mixer", || app.services.audio.mixer().is_ok());
    assert_eq!(app.services.audio.routes_channel(), None);
}

/// It is on top of the volume of the route, and an edit of the settings does not end it.
#[test]
fn all_routes_follow_the_channel() {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    let services = &app.services;
    let mut route = into_the_call();
    route.volume = 50;
    services.routes.save(route).unwrap();
    let is_active = || services.routes.list()[0].health == RouteHealth::Active;
    eventually("the route", is_active);
    eventually_bus(&sound, 0.5, false);

    invoke(
        &app,
        "mixer.set_volume",
        json!({"channel": "App Router", "db": -6}),
    )
    .unwrap();
    eventually_bus(&sound, 0.5 * 0.7943, false);
    assert_eq!(channel(&app, ROUTES_KEY).stream.gain_db, -6.0);
    run(&app, "toggle_mute");
    eventually_bus(&sound, 0.5 * 0.7943, true);

    // Each of these is a new configuration for the router.
    services
        .routes
        .set_volume("celeste-to-discord", 100)
        .unwrap();
    eventually_bus(&sound, 0.7943, true);
    let rule = RoutingRule::playback("Spotify", DeviceRef::Channel("music".into()));
    services
        .settings
        .update::<RoutingConfig>(|config| config.rules.push(rule))
        .unwrap();
    let router =
        |f: fn(&deck_routing::Router) -> RoutingConfig| services.routing.with_router(f).unwrap();
    eventually("the rule", || {
        router(deck_routing::Router::config).rules.len() == 1
    });
    services
        .routing
        .with_router(|router| router.reconcile())
        .unwrap();
    assert!(bus(&sound.graph()).unwrap().1);
    eventually_bus(&sound, 0.7943, true);

    run(&app, "unmute");
    for _ in 0..3 {
        run(&app, "volume_up");
    }
    eventually_bus(&sound, 1.0, false);
    // Whoever moves the fader without a word about it is noticed as well.
    let (mixer, id) = (
        services.audio.mixer().unwrap(),
        channel(&app, ROUTES_KEY).id,
    );
    mixer.set_fader(id, MixId::Stream, MIN_DB).unwrap();
    eventually_bus(&sound, 0.0, false);
    // A route that is muted stays so.
    services
        .routes
        .set_muted("celeste-to-discord", Some(true))
        .unwrap();
    mixer.set_fader(id, MixId::Monitor, 0.0).unwrap();
    eventually_bus(&sound, 1.0, true);
}

/// The router makes the routes before the mixer runs. It knows of the mute by then.
#[test]
fn a_muted_channel_is_not_heard_at_the_start() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    invoke(
        &app,
        "mixer.set_volume",
        json!({"channel": "app-router", "db": -12}),
    )
    .unwrap();
    run(&app, "mute");
    app.services.save_settings();
    drop(app);

    let sound = FakeSound::with_links();
    sound.play("Celeste");
    sound.record("Discord");
    let app = Headless::prepare(folder.path()).unwrap();
    let (go, wait) = flume::bounded::<()>(0);
    let backends = Backends {
        // The mixer hangs, until `go` is dropped.
        audio: Some(Arc::new(move || {
            let _ = wait.recv();
            Ok(Box::new(RoutesAudio::default()))
        })),
        ..backends(&app, &sound)
    };
    app.services.start(backends);
    eventually("the route", || heard_by_the_call(&sound.graph()));
    assert!(app.services.audio.mixer().is_err());
    let level = 10.0_f32.powf(-12.0 / 60.0);
    eventually_bus(&sound, level, true);
    drop(go);
    eventually("the mixer", || app.services.audio.mixer().is_ok());
    eventually_bus(&sound, level, true);
    run(&app, "unmute");
    eventually_bus(&sound, level, false);
}

/// Where the application carries a route itself, the channel is in what it plays, and the level of all
/// routes says so.
#[test]
fn carried_routes_follow_the_channel_and_are_measured() {
    let folder = tempfile::tempdir().unwrap();
    let app = start_with(folder.path(), &FakeSound::default());
    let sound = DeckSound::Channel("music".into());
    let destination = RouteDestination::Output {
        device: RouteDevice::default(),
    };
    let route = AudioRoute::new("music", RouteSource::Deck { sound }, destination);
    let services = &app.services;
    services.routes.save(route).unwrap();
    let meters = services.routes.subscribe_strip_meter();
    let peak = || meters.recv_timeout(Duration::from_secs(5)).unwrap().peak[0];
    eventually("a sound", || peak() > 0.01);
    run(&app, "mute");
    let is_told = |router: &deck_routing::Router| router.carry_jobs()[0].level() == 0.0;
    eventually("the mute", || {
        services.routing.with_router(is_told).unwrap()
    });
    // Not one reading alone: a sound that is late leaves a gap as well.
    eventually("silence", || {
        meters.try_iter().for_each(drop);
        (0..10).all(|_| peak() == 0.0)
    });
    assert!((0..20).all(|_| peak() == 0.0), "it stays silent");
    run(&app, "unmute");
    eventually("a sound again", || peak() > 0.01);
}

/// On Linux the sound of the soundboard goes into the output of the route, which has the level.
#[test]
fn what_is_carried_into_a_bus_has_the_level_once() {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    let services = &app.services;
    services
        .settings
        .update::<RoutingConfig>(|config| config.routes.push(sounds_to(RouteDevice::default())))
        .unwrap();
    invoke(
        &app,
        "mixer.set_volume",
        json!({"channel": "App Router", "db": -6}),
    )
    .unwrap();
    eventually("the level", || {
        let graph = sound.graph();
        let bus = graph.node_by_name("rizzy_deck.route.sounds");
        let volume = bus.and_then(|bus| bus.volume);
        volume.is_some_and(|volume| (volume.level - 0.7943).abs() < 1e-3)
    });
    let jobs = || {
        let jobs = services.routing.with_router(|router| router.carry_jobs());
        jobs.unwrap()
    };
    // The router tells of them after it has set the levels.
    eventually("the part of the application", || !jobs().is_empty());
    let jobs = jobs();
    assert_eq!(jobs[0].inputs, [CarryInput::Deck(DeckSound::Soundboard)]);
    assert_eq!(jobs[0].level(), 1.0);
}

/// What a channel of the mixes has and this one has not is neither offered nor done.
#[test]
fn it_takes_no_part_in_the_mixes() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    let services = &app.services;
    let id = channel(&app, ROUTES_KEY).id;
    let all = services.commands.list();
    let mut own: Vec<&str> = (all.iter())
        .filter_map(|command| command.id.as_str().strip_prefix(COMMAND)?.strip_prefix('.'))
        .collect();
    own.sort_unstable();
    assert_eq!(
        own,
        ["mute", "toggle_mute", "unmute", "volume_down", "volume_up"]
    );
    let by_number = format!("mixer.channel.{id}.");
    assert!(!all.iter().any(|c| c.id.as_str().starts_with(&by_number)));

    let before = services.audio.config().unwrap();
    for (command, args, why) in [
        ("mixer.set_solo", json!({}), "the App Router has no solo"),
        (
            "mixer.set_effects",
            json!({}),
            "the App Router has no effects yet",
        ),
        (
            "mixer.set_mute",
            json!({"mix": "stream"}),
            "the App Router is in no mix",
        ),
        (
            "mixer.set_volume",
            json!({"mix": "monitor", "db": 0}),
            "the App Router is in no mix",
        ),
        (
            "mixer.adjust_volume",
            json!({"mix": "microphone", "db": 1}),
            "the App Router is in no mix",
        ),
    ] {
        let mut args = args;
        args["channel"] = json!("App Router");
        let error = invoke(&app, command, args).unwrap_err();
        assert!(error.contains(why), "{command}: {error}");
    }
    assert_eq!(services.audio.config().unwrap(), before);

    let sources = services.audio.tap_sources();
    assert!(
        sources
            .iter()
            .any(|source| source.id == tap_id(channel(&app, SPLIT_KEY).id))
    );
    assert!(!sources.iter().any(|source| source.id == tap_id(id)));
    assert!(
        !services
            .voice
            .channels()
            .iter()
            .any(|(known, _)| *known == id)
    );

    // Effects can be put down for later, and do not run.
    let mixer = services.audio.mixer().unwrap();
    let target = ChainTarget::Channel(id);
    services
        .audio
        .with_chain(target, |chain| chain.is_enabled())
        .unwrap();
    assert_eq!(mixer.processor_latency(id), Some(0));
}

/// A channel that the user has called the same goes before, as it was there first.
#[test]
fn a_name_means_the_channel_that_had_it() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    let mixer = app.services.audio.mixer().unwrap();
    let theirs = channel(&app, SPLIT_KEY).id;
    mixer.set_name(theirs, "App Router").unwrap();
    let mute = |name: &str| {
        let args = json!({"channel": name, "muted": true});
        invoke(&app, "mixer.set_mute", args).unwrap();
        [theirs, channel(&app, ROUTES_KEY).id].map(|id| mixer.channel(id).unwrap().muted)
    };
    assert_eq!(mute("App Router"), [true, false]);
    assert_eq!(mute("app-router"), [true, true]);
}

/// The palette and the list of shortcuts have the routes and the voices apart from the mixer.
#[test]
fn routes_and_voices_have_groups_of_their_own() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    let group = |id: &str| {
        let all = app.services.commands.list();
        let command = all.iter().find(|command| command.id.as_str() == id);
        command.map(|command| command.category.clone())
    };
    let route = "mixer.route.celeste-to-discord.toggle";
    eventually("the command", || group(route).is_some());
    assert_eq!(group(route).unwrap(), category::ROUTER);
    for id in ["voice.set", "voice.toggle", "voice.set.robot"] {
        assert_eq!(group(id).unwrap(), category::VOICE, "{id}");
    }
    let own = format!("{COMMAND}.toggle_mute");
    assert_eq!(group(&own).unwrap(), category::MIXER);
}

/// What is saved is what the next version reads, and an older one sees a channel without a sound.
#[test]
fn the_file_has_a_channel_like_any_other() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    run(&app, "mute");
    drop(app);
    let paths = Paths::with_root(folder.path());
    let file: Value = load_json(MixerConfig::file(&paths)).unwrap();
    assert_eq!(file["version"], 2);
    let channels = file["channels"].as_array().unwrap();
    let source = json!({"type": "push", "key": "app-router"});
    let found = channels.iter().find(|channel| channel["source"] == source);
    let found = found.unwrap();
    assert_eq!(found["muted"], true);
    assert!(found.get("hidden").is_none());
}

/// It would be a strip with two faders that do the same and a solo that does nothing.
#[gpui_kit::test]
fn the_mixer_page_does_not_draw_it_as_a_strip(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    let services = app.services.clone();
    app.install(cx);
    let (page, _window) = app.open_page::<MixerPage>(cx);
    cx.run_until_parked();
    let shown = page.read_with(cx, |page, cx| {
        let strips = page.channels().read(cx).strips().iter();
        strips.map(|strip| strip.read(cx).id()).collect::<Vec<_>>()
    });
    let routes = services.audio.routes_channel().unwrap();
    let all = services.audio.config().unwrap().channels;
    let others: Vec<_> = (all.iter().map(|channel| channel.id))
        .filter(|id| *id != routes)
        .collect();
    assert_eq!(shown, others);
}
