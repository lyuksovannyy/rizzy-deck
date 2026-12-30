//! The mixer channel of the routes, which gives all of them one level and mute: what it does, and its strip
//! on the Mixer page.
//!
//! With real sound it is tried in `system_microphone.rs`.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/sound.rs"]
mod sound;

use deck_audio::gain::MIN_DB;
use deck_audio::{ChannelConfig, MixId, MixerConfig, ROUTES_KEY, SPLIT_KEY};
use deck_core::command::{Invocation, category};
use deck_core::flume;
use deck_core::fs::load_json;
use deck_core::paths::Paths;
use deck_core::serde_json::{Value, json};
use deck_dsp::{ChainHandle, EffectConfig, EffectKind, GainParams};
use deck_routing::{
    AppRef, AudioRoute, CarryInput, DeckSound, DeviceRef, Graph, RouteDestination, RouteDevice,
    RouteSource, RoutingBackend as _, RoutingConfig, RoutingRule,
};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, Focusable as _, InputEvent as _, KeyUpEvent,
    Keystroke, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, Window, point, px, size,
};
use menu::Menus;
use rizzy_deck::pages::app_router::{AppRouterPage, View};
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::mixer::router_strip::RouterStrip;
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{Backends, ChainTarget, Request, RouteHealth, tap_id};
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
    app.without_default_rules().unwrap();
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
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "for Linux: the mixer of the test knows its channels by the names of PulseAudio"
)]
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
    // Not one reading alone: a computer that is busy leaves gaps in a sound as well.
    eventually("silence", || {
        meters.try_iter().for_each(drop);
        (0..20).all(|_| peak() == 0.0)
    });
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

fn gain(gain_db: f32) -> EffectConfig {
    GainParams { gain_db }.into()
}

const BEHIND: &str = "rizzy_deck.route.celeste_to_discord.effects";

/// Whether something hears the output with this name.
fn is_heard(sound: &FakeSound, name: &str) -> bool {
    let graph = sound.graph();
    let node = graph.node_by_name(name).map(|node| node.id);
    node.is_some_and(|id| graph.links.iter().any(|link| link.output_node == id))
}

/// While there are any, a route takes the way through them, also after a restart. Otherwise it has none of
/// the delay.
#[test]
fn the_effects_of_the_channel_are_on_every_route() {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    eventually("the route", || is_heard(&sound, BUS));
    assert!(sound.graph().node_by_name(BEHIND).is_none());
    let target = ChainTarget::Channel(channel(&app, ROUTES_KEY).id);
    let chain = |app: &Headless, edit: &dyn Fn(&mut ChainHandle)| {
        app.services.audio.with_chain(target, edit).unwrap();
    };
    chain(&app, &|chain| {
        chain.add(gain(-6.0)).unwrap();
    });
    let through = |sound: &FakeSound| is_heard(sound, BEHIND) && !is_heard(sound, BUS);
    let past = |sound: &FakeSound| is_heard(sound, BUS) && !is_heard(sound, BEHIND);
    eventually("the way through the effects", || through(&sound));
    let route = &app.services.routes.list()[0];
    assert_eq!(
        (&route.health, &route.warning),
        (&RouteHealth::Active, &None)
    );

    // Each kind of off.
    let bypass = |on| {
        move |chain: &mut ChainHandle| {
            let id = chain.nodes()[0].id;
            chain.set_bypassed(id, on).unwrap();
        }
    };
    chain(&app, &bypass(true));
    eventually("the direct way", || past(&sound));
    chain(&app, &bypass(false));
    eventually("the way through the effects again", || through(&sound));
    run(&app, "toggle_effects");
    eventually("the direct way", || past(&sound));
    let args = json!({"channel": "App Router", "on": true});
    invoke(&app, "mixer.set_effects", args).unwrap();
    eventually("the way through the effects again", || through(&sound));
    app.services.save_settings();
    drop(app);

    let (app, sound) = start(folder.path());
    eventually("the way after a restart", || through(&sound));
    assert_eq!(channel(&app, ROUTES_KEY).id, routes_id(target));
}

fn routes_id(target: ChainTarget) -> deck_audio::ChannelId {
    match target {
        ChainTarget::Channel(id) => id,
        ChainTarget::Mix(_) => unreachable!(),
    }
}

/// The second output of this route is not among the audio devices. The route is heard and says what is missing.
#[test]
fn effects_that_do_not_work_leave_the_route_as_it_was() {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    let mut route = into_the_call();
    route.id = "unknown".into();
    app.services.routes.save(route).unwrap();
    let id = channel(&app, ROUTES_KEY).id;
    let audio = &app.services.audio;
    audio
        .with_chain(ChainTarget::Channel(id), |chain| chain.add(gain(-6.0)))
        .unwrap()
        .unwrap();
    let route = || app.services.routes.list().remove(0);
    eventually("the warning", || route().warning.is_some());
    let warning = route().warning.unwrap();
    assert!(warning.contains("heard without them"), "{warning}");
    assert_eq!(route().health, RouteHealth::Active);
    assert!(is_heard(&sound, "rizzy_deck.route.unknown"));
    run(&app, "toggle_effects");
    eventually("the end of the warning", || route().warning.is_none());
}

/// The strip, which has the effects, says so, and its effects are not told to cost a delay that nobody has.
#[gpui_kit::test]
fn the_strip_says_that_its_effects_are_not_heard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    let mut route = into_the_call();
    route.id = "unknown".into();
    app.services.routes.save(route).unwrap();
    let target = ChainTarget::Channel(channel(&app, ROUTES_KEY).id);
    let stage = show(app, cx);
    let audio = &stage.app.services.audio;
    let add = |chain: &mut ChainHandle| chain.add(gain(-6.0)).map(drop);
    audio.with_chain(target, add).unwrap().unwrap();
    stage.settle_line(cx, "1 without effects");
    stage.click(cx, "effects");
    let has = |cx: &mut TestAppContext, label: &str| {
        stage.act(cx, |window, _| {
            let all = window.elements().into_iter();
            all.filter_map(|element| element.label().map(str::to_owned))
                .any(|known| known == label)
        })
    };
    assert!(has(cx, "1 route is heard without them"));
    stage.press(cx, &["escape"]);
    run(&stage.app, "toggle_effects");
    stage.settle_line(cx, "1 route");
}

/// Where the application carries a route, the effects are a part of that, and nothing starts anew for them.
#[test]
fn carried_routes_pass_the_effects() {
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
    // The sound rises and falls, all of it within some seconds.
    let loudest = || {
        // The meter falls slowly from what was before.
        std::thread::sleep(Duration::from_secs(2));
        meters.try_iter().for_each(drop);
        let until = Instant::now() + Duration::from_secs(3);
        let mut loudest = 0.0f32;
        while Instant::now() < until {
            let level = meters.recv_timeout(Duration::from_secs(5)).unwrap();
            loudest = loudest.max(level.peak[0]);
        }
        loudest
    };
    eventually("a sound", || {
        meters
            .try_iter()
            .last()
            .is_some_and(|level| level.peak[0] > 0.01)
    });
    let open = loudest();
    let target = ChainTarget::Channel(channel(&app, ROUTES_KEY).id);
    let edit = |gain_db| {
        services.audio.with_chain(target, |chain| {
            let id = chain.nodes().first().map(|node| node.id);
            match id {
                Some(id) => chain.set_config(id, gain(gain_db)).unwrap(),
                None => {
                    chain.add(gain(gain_db)).unwrap();
                }
            }
        })
    };
    edit(-20.0).unwrap();
    let quiet = loudest();
    assert!((quiet / open - 0.1).abs() < 0.04, "{quiet} of {open}");
    edit(0.0).unwrap();
    let again = loudest();
    assert!((again / open - 1.0).abs() < 0.3, "{again} of {open}");
    assert!(services.routes.list()[0].warning.is_none());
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
        [
            "mute",
            "toggle_effects",
            "toggle_mute",
            "unmute",
            "volume_down",
            "volume_up"
        ]
    );
    let by_number = format!("mixer.channel.{id}.");
    assert!(!all.iter().any(|c| c.id.as_str().starts_with(&by_number)));

    let before = services.audio.config().unwrap();
    for (command, args, why) in [
        ("mixer.set_solo", json!({}), "the App Router has no solo"),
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

    // Its effects run on the routes, and not in the mixer.
    let mixer = services.audio.mixer().unwrap();
    let target = ChainTarget::Channel(id);
    services
        .audio
        .with_chain(target, |chain| chain.add(gain(-6.0)))
        .unwrap()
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

/// The Mixer page with the strip of the routes.
struct Stage {
    app: Headless,
    page: Entity<MixerPage>,
    window: AnyWindowHandle,
}

fn show(app: Headless, cx: &mut TestAppContext) -> Stage {
    app.install(cx);
    let (page, window) = app.open_page::<MixerPage>(cx);
    let stage = Stage { app, page, window };
    settle(cx, "the strips", |cx| stage.order(cx).len() >= 8);
    stage
}

fn click_label(window: &mut Window, label: &str, cx: &mut App) {
    let at = window.find_by_label(label).bounds().center();
    window.pointer_move(at, None, cx);
    window.pointer_down(at, MouseButton::Left, cx);
    window.pointer_up(at, MouseButton::Left, cx);
}

impl Stage {
    fn act<T>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        let result = cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let result = f(window, cx);
                window.render_frame(cx);
                result
            })
            .unwrap();
        cx.run_until_parked();
        result
    }

    fn press(&self, cx: &mut TestAppContext, keys: &[&'static str]) {
        for key in keys {
            self.act(cx, |window, cx| window.press(key, cx));
        }
    }

    fn channel(&self) -> ChannelConfig {
        channel(&self.app, ROUTES_KEY)
    }

    fn strip(&self) -> (&'static str, u64) {
        ("strip", self.channel().id.0)
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        let strip = self.strip();
        self.act(cx, |window, cx| window.within(strip).click(id, cx));
    }

    fn has(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        let strip = self.strip();
        self.act(cx, |window, _| window.within(strip).try_find(id).is_some())
    }

    fn router(&self, cx: &TestAppContext) -> Option<Entity<RouterStrip>> {
        let channels = |page: &MixerPage| page.channels().clone();
        let channels = self.page.read_with(cx, |page, _| channels(page));
        channels.read_with(cx, |channels, _| channels.router().cloned())
    }

    fn is_measuring(&self, cx: &TestAppContext) -> bool {
        let router = self.router(cx).unwrap();
        router.read_with(cx, |router, _| router.is_measuring())
    }

    /// The strips on the page by the names of their channels, from the left or from the top.
    fn order(&self, cx: &mut TestAppContext) -> Vec<String> {
        let channels = self
            .app
            .services
            .audio
            .config()
            .map(|config| config.channels);
        self.act(cx, |window, _| {
            let mut shown: Vec<_> = (channels.unwrap_or_default().into_iter())
                .filter_map(|channel| {
                    let strip = window.try_find(("strip", channel.id.0))?;
                    let at = strip.bounds().origin;
                    Some((f32::from(at.x) + f32::from(at.y), channel.name))
                })
                .collect();
            shown.sort_by(|a, b| a.0.total_cmp(&b.0));
            shown.into_iter().map(|(_, name)| name).collect()
        })
    }

    fn place(&self) -> usize {
        let channels = self.app.services.audio.config().unwrap().channels;
        let place = channels
            .iter()
            .position(|channel| channel.source.is_outside());
        place.unwrap()
    }

    /// The line of the strip, once it is this.
    fn settle_line(&self, cx: &mut TestAppContext, line: &str) {
        let expected = format!("{line}. Open the App Router");
        let strip = self.strip();
        settle(cx, line, |cx| {
            self.act(cx, |window, _| {
                window.within(strip).find("routes").label() == Some(&expected)
            })
        });
    }

    fn focus(&self, cx: &mut TestAppContext) {
        let router = self.router(cx).unwrap();
        self.act(cx, |window, cx| router.focus_handle(cx).focus(window, cx));
    }

    fn focused(&self, cx: &mut TestAppContext) -> Option<String> {
        let channels = self.app.services.audio.config().unwrap().channels;
        // What gives the keyboard to a strip waits for a frame.
        self.act(cx, |_, _| {});
        self.act(cx, |window, _| {
            let mut names = channels.into_iter();
            let has_it = |channel: &ChannelConfig| {
                let strip = window.try_find(("strip", channel.id.0));
                strip.is_some_and(|strip| strip.focused() == Some(true))
            };
            Some(names.find(has_it)?.name)
        })
    }

    /// The page App Router in the same window, once it is there.
    fn app_router(&self, cx: &mut TestAppContext) -> Entity<AppRouterPage> {
        cx.run_until_parked();
        self.app.open_page::<AppRouterPage>(cx).0
    }

    fn resize(&self, cx: &mut TestAppContext, width: f32, height: f32) {
        cx.simulate_window_resize(self.window, size(px(width), px(height)));
        for _ in 0..2 {
            self.act(cx, |_, _| {});
        }
    }
}

/// The channel behind that of the routes. A new mixer on Windows has one more than the others.
const BEHIND_IT: &str = if cfg!(windows) { "Desktop" } else { "Game" };

/// Behind the soundboard, with one fader of its own and nothing that is about the mixes.
#[gpui_kit::test]
fn the_strip_stands_behind_the_soundboard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    let stage = show(app, cx);
    assert_eq!(
        stage.order(cx)[..4],
        ["Microphone", "Soundboard", "App Router", BEHIND_IT]
    );
    stage.settle_line(cx, "1 route");
    for (id, is_there) in [
        ("fader", true),
        ("mute", true),
        ("monitor-fader", false),
        ("stream-fader", false),
        ("link", false),
        ("solo", false),
        ("to-microphone", false),
        ("effects", true),
        ("voice", false),
        ("add-route", false),
    ] {
        assert_eq!(stage.has(cx, id), is_there, "{id}");
    }

    // The faders of all strips stand on one line.
    let own = stage.strip();
    let other = ("strip", channel(&stage.app, SPLIT_KEY).id.0);
    let [own, other] = stage.act(cx, |window, _| {
        let own = window.within(own).find("fader").bounds();
        [own, window.within(other).find("monitor-fader").bounds()]
    });
    assert_eq!((own.top(), own.bottom()), (other.top(), other.bottom()));

    eventually_bus(&sound, 1.0, false);
    stage.click(cx, "fader");
    stage.press(cx, &["down", "down", "down"]);
    assert_eq!(stage.channel().monitor.gain_db, -3.0);
    assert_eq!(stage.channel().stream.gain_db, -3.0);
    eventually_bus(&sound, 10.0_f32.powf(-3.0 / 60.0), false);
    stage.click(cx, "level");
    stage.act(cx, |window, cx| window.input("-60", cx));
    stage.press(cx, &["enter"]);
    eventually_bus(&sound, 0.1, false);
    stage.press(cx, &["m"]);
    eventually_bus(&sound, 0.1, true);
    stage.click(cx, "mute");
    eventually_bus(&sound, 0.1, false);

    // No key does what the strip cannot.
    let before = stage.app.services.audio.config().unwrap();
    stage.focus(cx);
    stage.press(cx, &["shift-m", "v", "shift-v", "s", "l", "delete"]);
    assert_eq!(stage.app.services.audio.config().unwrap(), before);
    assert!(stage.page.read_with(cx, |page, _| page.effects().is_none()));
}

/// It is there all the same, and what is set stays for the first route.
#[gpui_kit::test]
fn without_routes_it_offers_the_first_one(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    let stage = show(app, cx);
    for (width, height) in [(1080.0, 720.0), (600.0, 1400.0)] {
        stage.resize(cx, width, height);
        stage.settle_line(cx, "No routes");
        assert!(stage.has(cx, "add-route"));
        let strip = stage.strip();
        let [strip, button] = stage.act(cx, |window, _| {
            let button = window.within(strip).find("add-route").bounds();
            [window.find(strip).bounds(), button]
        });
        assert!(strip.left() < button.left() && button.right() < strip.right());
        assert!(!stage.is_measuring(cx));
    }
    stage.click(cx, "mute");
    stage.click(cx, "add-route");
    let page = stage.app_router(cx);
    settle(cx, "the editor", |cx| {
        let routes = page.read_with(cx, |page, _| page.routes().clone());
        routes.read_with(cx, |routes, _| routes.editor().is_some())
    });

    stage.app.services.routes.save(into_the_call()).unwrap();
    eventually_bus(&sound, 1.0, true);
}

/// The line is about all of them, and leads to where they are.
#[gpui_kit::test]
fn its_line_says_how_the_routes_are_doing(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    let services = app.services.clone();
    let routes = &services.routes;
    routes.save(into_the_call()).unwrap();
    routes.save(sounds_to(RouteDevice::default())).unwrap();
    let stage = show(app, cx);
    stage.settle_line(cx, "2 routes");
    routes.set_enabled("sounds", Some(false)).unwrap();
    stage.settle_line(cx, "1 of 2 on");
    assert!(stage.is_measuring(cx));
    routes
        .set_enabled("celeste-to-discord", Some(false))
        .unwrap();
    stage.settle_line(cx, "0 of 2 on");
    assert!(!stage.is_measuring(cx), "there is nothing to measure");
    routes.set_enabled("sounds", Some(true)).unwrap();
    // The channel for music is in the monitor mix, which would be played into it.
    let circle = AudioRoute::new(
        "circle",
        RouteSource::Deck {
            sound: DeckSound::Monitor,
        },
        RouteDestination::Output {
            device: RouteDevice {
                name: Some("rizzy_deck.channel.music".into()),
                label: "Music".into(),
            },
        },
    );
    services
        .settings
        .update::<RoutingConfig>(|config| config.routes.push(circle))
        .unwrap();
    stage.settle_line(cx, "1 does not work");
    let set = |on| {
        let settings = &services.settings;
        settings
            .update::<RoutingConfig>(|config| config.enabled = on)
            .unwrap();
    };
    set(false);
    stage.settle_line(cx, "Off");
    set(true);
    stage.settle_line(cx, "1 does not work");

    stage.click(cx, "routes");
    let page = stage.app_router(cx);
    assert_eq!(page.read_with(cx, |page, _| page.view()), View::Routes);
}

/// Measuring starts an audio engine for each route, so only what is seen is measured.
#[gpui_kit::test]
fn it_measures_only_while_it_is_seen(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    let stage = show(app, cx);
    stage.settle_line(cx, "1 route");
    assert!(stage.is_measuring(cx));

    // Far away, at the other end of the strips.
    stage.resize(cx, 820.0, 520.0);
    let mixer = stage.app.services.audio.mixer().unwrap();
    mixer.move_channel(stage.channel().id, 99).unwrap();
    settle(cx, "the end of the measuring", |cx| {
        stage.act(cx, |_, _| {});
        !stage.is_measuring(cx)
    });
    let center = stage.act(cx, |window, _| window.find("strips").bounds().center());
    let scroll = |cx: &mut TestAppContext, by: f32| {
        stage.act(cx, |window, cx| {
            window.pointer_move(center, None, cx);
            let event = ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(by), px(0.0))),
                ..Default::default()
            };
            window.dispatch_event(event.to_platform_input(), cx);
        });
        stage.act(cx, |_, _| {});
    };
    scroll(cx, -9000.0);
    assert!(stage.is_measuring(cx));
    scroll(cx, 9000.0);
    assert!(!stage.is_measuring(cx));
    scroll(cx, -9000.0);
    assert!(stage.is_measuring(cx));
    let strip = stage.router(cx).unwrap();
    stage.app_router(cx);
    assert!(!strip.read_with(cx, |strip, _| strip.is_measuring()));
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_the_strip(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    let stage = show(app, cx);
    let (strip, menus) = (stage.strip(), Menus(stage.window));
    stage.click(cx, "channel-menu");
    let items = menus.items(cx);
    stage.press(cx, &["escape"]);
    let items: Vec<_> = items.iter().map(String::as_str).collect();
    assert_eq!(
        items,
        [
            "Open App Router",
            "Open Apps",
            "Add route\u{2026}",
            "Rename\u{2026}",
            "Icon",
            "Color",
            "Effects",
            "Mute",
            "Set to 0 dB",
            "Move left",
            "Move right",
            "Hide from the Mixer",
        ]
    );
    menus.check(cx, strip, &items);
    stage.act(cx, |window, _| {
        assert_eq!(window.find(strip).focused(), Some(true), "it is selected");
    });
    menus.check_keys(cx, &items);

    menus.take(cx, strip, "Mute");
    assert!(stage.channel().muted);
    menus.take(cx, strip, "Mute");
    assert!(!stage.channel().muted);
    stage.click(cx, "fader");
    stage.press(cx, &["down"]);
    menus.take(cx, strip, "Set to 0 dB");
    assert_eq!(stage.channel().monitor.gain_db, 0.0);
    eventually_bus(&sound, 1.0, false);
    menus.take(cx, strip, "Move right");
    assert_eq!(stage.place(), 3);
    menus.take(cx, strip, "Move left");
    assert_eq!(stage.place(), 2);
    menus.take(cx, strip, "Rename\u{2026}");
    stage.press(cx, &["secondary-a"]);
    stage.act(cx, |window, cx| window.input("Past the mixer", cx));
    stage.press(cx, &["enter"]);
    assert_eq!(stage.channel().name, "Past the mixer");

    menus.take(cx, strip, "Add route\u{2026}");
    let page = stage.app_router(cx);
    settle(cx, "the editor", |cx| {
        let routes = page.read_with(cx, |page, _| page.routes().clone());
        routes.read_with(cx, |routes, _| routes.editor().is_some())
    });
}

/// From the head of the page, with the mouse and the keyboard, and from the menu of the strip.
#[gpui_kit::test]
fn the_mixer_leads_to_the_applications(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    let stage = show(app, cx);
    let view = |cx: &mut TestAppContext| {
        let page = stage.app_router(cx);
        let view = page.read_with(cx, |page, _| page.view());
        page.update(cx, |page, cx| page.show(View::Routes, cx));
        stage.app.open_page::<MixerPage>(cx);
        view
    };
    for width in [1080.0, 520.0] {
        stage.resize(cx, width, 1400.0);
        stage.act(cx, |window, cx| {
            let label = window.find("open-apps").label().map(str::to_owned);
            assert_eq!(label.as_deref(), Some("Apps: open the App Router"));
            window.click("open-apps", cx);
        });
        assert_eq!(view(cx), View::Apps, "{width}");
    }
    stage.resize(cx, 1080.0, 1400.0);

    let mut presses = 0;
    while stage.act(cx, |window, _| window.find("open-apps").focused()) != Some(true) {
        stage.press(cx, &["shift-tab"]);
        presses += 1;
        assert!(presses < 40, "the keyboard does not reach it");
    }
    stage.act(cx, |window, cx| {
        window.press("enter", cx);
        let keystroke = Keystroke::parse("enter").unwrap();
        window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
    });
    assert_eq!(view(cx), View::Apps);

    Menus(stage.window).take(cx, stage.strip(), "Open Apps");
    assert_eq!(view(cx), View::Apps);
}

/// With the keys of the other strips, and past it.
#[gpui_kit::test]
fn it_is_moved_like_the_others(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    let stage = show(app, cx);
    stage.focus(cx);
    stage.press(cx, &["left"]);
    assert_eq!(stage.focused(cx).as_deref(), Some("Soundboard"));
    stage.press(cx, &["alt-right"]);
    let first = |cx: &mut TestAppContext| stage.order(cx)[..4].join(", ");
    assert_eq!(
        first(cx),
        format!("Microphone, App Router, Soundboard, {BEHIND_IT}")
    );
    stage.press(cx, &["left"]);
    assert_eq!(stage.focused(cx).as_deref(), Some("App Router"));
    stage.press(cx, &["alt-left"]);
    assert_eq!(
        first(cx),
        format!("App Router, Microphone, Soundboard, {BEHIND_IT}")
    );
    assert_eq!(stage.focused(cx).as_deref(), Some("App Router"));
    stage.press(cx, &["alt-left"]);
    assert_eq!(stage.place(), 0);

    // Its strip lies on its side with the others.
    stage.resize(cx, 600.0, 1400.0);
    assert_eq!(
        first(cx),
        format!("App Router, Microphone, Soundboard, {BEHIND_IT}")
    );
    stage.press(cx, &["alt-down", "down"]);
    assert_eq!(
        first(cx),
        format!("Microphone, App Router, Soundboard, {BEHIND_IT}")
    );
    assert_eq!(stage.focused(cx).as_deref(), Some("Soundboard"));
}

/// The level and the mute go on, the others move past it, and the button that adds a channel has it.
#[gpui_kit::test]
fn a_hidden_strip_comes_back(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    let stage = show(app, cx);
    let menus = Menus(stage.window);
    let add = |cx: &mut TestAppContext| {
        stage.act(cx, |window, cx| window.click("add-channel", cx));
        menus.items(cx)
    };
    assert!(!add(cx).iter().any(|item| item == "App Router"));
    stage.press(cx, &["escape"]);
    let strip = stage.strip();
    menus.take(cx, strip, "Mute");
    menus.take(cx, strip, "Hide from the Mixer");
    assert!(stage.channel().hidden && stage.channel().muted);
    assert!(stage.router(cx).is_none());
    assert_eq!(stage.focused(cx).as_deref(), Some(BEHIND_IT));
    eventually_bus(&sound, 1.0, true);
    let shown = stage.order(cx);
    assert_eq!(shown[..3], ["Microphone", "Soundboard", BEHIND_IT]);
    // One step on the page, whatever is hidden between them.
    stage.press(cx, &["alt-left"]);
    assert_eq!(
        stage.order(cx)[..3],
        ["Microphone", BEHIND_IT, "Soundboard"]
    );

    // A link to it leads to the page alone.
    let link = |part: String| {
        let page = "mixer".into();
        stage.app.services.request(Request::OpenAt { page, part });
    };
    link(format!("channel/{}", stage.channel().id));
    cx.run_until_parked();
    assert_eq!(stage.focused(cx), None);

    assert!(add(cx).iter().any(|item| item == "App Router"));
    menus.choose(cx, "App Router");
    assert!(!stage.channel().hidden && stage.channel().muted);
    assert_eq!(stage.focused(cx).as_deref(), Some("App Router"));

    link(format!("channel/{}/effects", stage.channel().id));
    cx.run_until_parked();
    assert!(stage.page.read_with(cx, |page, _| page.effects().is_some()));
}

/// The button, the key and the menu open the same, and the button says how many there are.
#[gpui_kit::test]
fn the_effects_are_opened_from_the_strip(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    let stage = show(app, cx);
    let (strip, menus) = (stage.strip(), Menus(stage.window));
    let target = ChainTarget::Channel(stage.channel().id);
    let close = |cx: &mut TestAppContext| {
        let effects = stage.page.read_with(cx, |page, _| page.effects().cloned());
        let effects = effects.expect("the effects are open");
        assert_eq!(effects.read_with(cx, |effects, _| effects.target()), target);
        stage.press(cx, &["escape"]);
        assert!(stage.page.read_with(cx, |page, _| page.effects().is_none()));
        assert_eq!(stage.focused(cx).as_deref(), Some("App Router"));
    };
    for width in [1080.0, 600.0] {
        stage.resize(cx, width, 1400.0);
        stage.click(cx, "effects");
        close(cx);
        stage.press(cx, &["e"]);
        close(cx);
        menus.take(cx, strip, "Effects");
        close(cx);
    }

    stage.click(cx, "effects");
    let effects = stage.page.read_with(cx, |page, _| page.effects().cloned());
    let effects = effects.unwrap();
    effects.update(cx, |effects, cx| effects.add(EffectKind::Gain, cx));
    // The level before the effects is that of each route.
    let has_input = stage.act(cx, |window, _| window.try_find("input").is_some());
    assert!(!has_input);
    let audio = &stage.app.services.audio;
    let count = audio.with_chain(target, |chain| chain.nodes().len());
    assert_eq!(count.unwrap(), 1);
    stage.press(cx, &["escape"]);
    let router = stage.router(cx).unwrap();
    assert_eq!(router.read_with(cx, |router, _| router.effects()), 1);
    run(&stage.app, "toggle_effects");
    settle(cx, "no effects", |cx| {
        router.read_with(cx, |router, _| router.effects()) == 0
    });
}

/// The strip may be hidden, so the page of the routes says why there is no sound.
#[gpui_kit::test]
fn the_page_of_the_routes_ends_the_mute(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path());
    app.services.routes.save(into_the_call()).unwrap();
    let stage = show(app, cx);
    let mixer = stage.app.services.audio.mixer().unwrap();
    mixer.set_hidden(stage.channel().id, true).unwrap();
    stage.app_router(cx);
    let state = |cx: &mut TestAppContext| {
        stage.act(cx, |window, _| {
            let label = window.within(("route", 0usize)).find("route-state");
            let has_button = window.try_find("unmute-routes").is_some();
            (label.label().unwrap_or_default().to_owned(), has_button)
        })
    };
    settle(cx, "the route", |cx| {
        let (label, has_button) = state(cx);
        label.starts_with("Active") && !has_button
    });
    run(&stage.app, "mute");
    settle(cx, "the note", |cx| {
        let (label, has_button) = state(cx);
        label.starts_with("Muted in the Mixer") && has_button
    });
    eventually_bus(&sound, 1.0, true);
    // While the devices are off, that is what has to be said.
    let set = |on| {
        let settings = &stage.app.services.settings;
        settings
            .update::<RoutingConfig>(|config| config.enabled = on)
            .unwrap();
    };
    set(false);
    settle(cx, "the other note", |cx| !state(cx).1);
    set(true);
    settle(cx, "the note again", |cx| state(cx).1);
    stage.act(cx, |window, cx| click_label(window, "Unmute", cx));
    assert!(!channel(&stage.app, ROUTES_KEY).muted);
    settle(cx, "the end of the note", |cx| {
        let (label, has_button) = state(cx);
        label.starts_with("Active") && !has_button
    });
    eventually_bus(&sound, 1.0, false);
}
