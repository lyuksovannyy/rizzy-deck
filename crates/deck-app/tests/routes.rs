//! Drives the routes of the Mixer page the way a user does, over applications that are made up.

#[path = "support/sound.rs"]
mod sound;

use deck_audio::MixId;
use deck_core::command::Invocation;
use deck_routing::{
    AudioRoute, DeckSound, Direction, Graph, RouteDestination, RouteDevice, RouteSource,
    RoutingBackend as _, RoutingConfig,
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window};
use rizzy_deck::pages::mixer::routes::RoutesView;
use rizzy_deck::pages::mixer::{MixerPage, Tab};
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{AudioSettings, Backends, RouteHealth, RouteInfo, Services};
use sound::RoutesAudio;
use std::path::Path;
use std::sync::Arc;

/// The application at the Routes view, with a game, a browser and a call.
struct Stage {
    app: Headless,
    sound: FakeSound,
    page: Entity<MixerPage>,
    window: AnyWindowHandle,
}

fn open(folder: &Path, cx: &mut TestAppContext) -> Stage {
    let mut app = Headless::prepare(folder).unwrap();
    let sound = FakeSound::with_links();
    let system = sound.clone();
    let backends = Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(|| Ok(Box::new(RoutesAudio::default())))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    sound.play("Celeste");
    sound.play("Discord");
    sound.record("Discord");
    app.install(cx);
    let (page, window) = app.open_page::<MixerPage>(cx);
    page.update(cx, |page, cx| page.open_tab(Tab::Routes, cx));
    cx.run_until_parked();
    Stage {
        app,
        sound,
        page,
        window,
    }
}

impl Stage {
    fn services(&self) -> &Services {
        &self.app.services
    }

    fn view(&self, cx: &TestAppContext) -> Entity<RoutesView> {
        self.page.read_with(cx, |page, _| page.routes().clone())
    }

    fn act(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App)) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    /// Clicks a control of a route.
    fn control(&self, cx: &mut TestAppContext, route: usize, id: &'static str) {
        self.act(cx, |window, cx| {
            window.within(("route", route)).click(id, cx);
        });
    }

    fn type_and_take(&self, cx: &mut TestAppContext, text: &'static str) {
        self.act(cx, |window, cx| window.input(text, cx));
        self.act(cx, |window, cx| window.press("enter", cx));
    }

    fn has(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .unwrap()
    }

    fn editor<T>(
        &self,
        cx: &TestAppContext,
        read: impl FnOnce(&rizzy_deck::pages::mixer::route_editor::RouteEditor) -> T,
    ) -> Option<T> {
        let view = self.view(cx);
        let editor = view.read_with(cx, |view, _| view.editor().cloned())?;
        Some(editor.read_with(cx, |editor, _| read(editor)))
    }

    fn settle_offers(&self, cx: &mut TestAppContext) {
        settle(cx, "looking for applications", |cx| {
            self.editor(cx, |editor| !editor.offers().sources.is_empty()) == Some(true)
        });
    }

    fn routes(&self) -> Vec<RouteInfo> {
        self.services().routes.list()
    }

    fn config(&self) -> RoutingConfig {
        self.services().settings.get()
    }

    fn save(&self, source: RouteSource, destination: RouteDestination) -> String {
        let route = AudioRoute::new("", source, destination);
        self.services().routes.save(route).unwrap()
    }

    fn settle_health(&self, cx: &mut TestAppContext, what: &str, health: &RouteHealth) {
        let view = self.view(cx);
        settle(cx, what, |cx| {
            view.read_with(cx, |view, _| {
                view.routes().first().map(|info| &info.health) == Some(health)
            })
        });
    }

    fn run(&self, id: &str) {
        self.services()
            .commands
            .invoke(&Invocation::new(id))
            .unwrap();
    }
}

fn deck(sound: DeckSound) -> RouteSource {
    RouteSource::Deck { sound }
}

fn microphone(name: &str) -> RouteDestination {
    RouteDestination::Microphone { name: name.into() }
}

fn speakers() -> RouteDestination {
    RouteDestination::Output {
        device: RouteDevice::default(),
    }
}

/// Everything that the sound of an application reaches through devices and links.
fn reaches(graph: &Graph, from: &str, to: &str) -> bool {
    let start = graph.streams(Direction::Playback);
    let mut found: Vec<_> = start.filter(|s| s.app.name == from).map(|s| s.id).collect();
    let mut at = 0;
    while let Some(node) = found.get(at).copied() {
        at += 1;
        for link in graph.links.iter().filter(|link| link.output_node == node) {
            if !found.contains(&link.input_node) {
                found.push(link.input_node);
            }
        }
    }
    let nodes = found.iter().filter_map(|id| graph.node(*id));
    nodes
        .filter(|node| !graph.streams(Direction::Playback).any(|s| s.id == node.id))
        .any(|node| node.app.name == to || node.name == to)
}

#[gpui_kit::test]
fn a_game_is_sent_into_a_call_with_the_keyboard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.click(cx, "add-first-route");
    stage.settle_offers(cx);
    stage.type_and_take(cx, "celeste");
    // The other list opens by itself.
    stage.type_and_take(cx, "discord");
    settle(cx, "the answer of the router", |cx| {
        stage.editor(cx, |editor| editor.is_ready()) == Some(true)
    });
    stage.act(cx, |window, cx| window.press("enter", cx));
    settle(cx, "the route", |cx| stage.editor(cx, |_| ()).is_none());
    stage.settle_health(cx, "the sound", &RouteHealth::Active);

    let info = stage.routes().remove(0);
    assert_eq!(info.title, "Celeste to Discord");
    assert_eq!(info.route.id, "celeste-to-discord");
    let graph = stage.sound.graph();
    assert!(reaches(&graph, "Celeste", "Discord"));
    assert!(
        reaches(&graph, "Celeste", "test.speakers"),
        "it is still heard"
    );
    // Nothing of it is left when the application quits.
    stage.services().shutdown();
    let graph = stage.sound.graph();
    assert!(graph.nodes.values().all(|node| !node.is_virtual));
    assert!(!reaches(&graph, "Celeste", "Discord"));
}

#[gpui_kit::test]
fn only_pairs_that_work_are_offered(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.click(cx, "add-first-route");
    stage.settle_offers(cx);
    stage.type_and_take(cx, "discord");
    let refused = |editor: &rizzy_deck::pages::mixer::route_editor::RouteEditor| {
        let offers = editor.offers().destinations.iter();
        let bad = offers.filter(|offer| offer.problem.is_some());
        bad.map(|offer| offer.choice.title.to_string())
            .collect::<Vec<_>>()
    };
    settle(cx, "looking for loops", |cx| {
        stage
            .editor(cx, refused)
            .is_some_and(|bad| bad == ["Discord"])
    });
    // It is not in the list, and what is typed becomes the name of a microphone.
    stage.act(cx, |window, cx| window.input("Discord", cx));
    let shown = cx
        .update_window(stage.window, |_, window, cx| {
            window.render_frame(cx);
            let first = window.find(("choice", 0usize)).label().map(str::to_owned);
            (first, window.find("note").label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(shown.0.as_deref(), Some("New microphone called “Discord”"));
    assert!(shown.1.unwrap().contains("Discord would hear itself"));

    // The router refuses it as well, whoever asks.
    let app = deck_routing::AppRef {
        name: "Discord".into(),
        binary: String::new(),
        ..Default::default()
    };
    let route = AudioRoute::new(
        "",
        RouteSource::App {
            app: app.clone(),
            title: None,
        },
        RouteDestination::App {
            app,
            keep_microphone: false,
        },
    );
    let error = stage.services().routes.save(route).unwrap_err();
    assert!(error.to_string().contains("would hear itself"), "{error}");
    let output = RouteSource::Output {
        device: RouteDevice::default(),
    };
    let howling = AudioRoute::new("", output, speakers());
    assert!(stage.services().routes.save(howling).is_err());
    assert!(stage.routes().is_empty());
}

#[gpui_kit::test]
fn the_controls_of_a_route(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    let app = deck_routing::AppRef {
        name: "Celeste".into(),
        binary: "celeste".into(),
        ..Default::default()
    };
    let source = RouteSource::App { app, title: None };
    let id = stage.save(source, microphone("Podcast"));
    stage.settle_health(cx, "the sound", &RouteHealth::Active);
    let bus = || {
        let graph = stage.sound.graph();
        let node = graph.node_by_name("rizzy_deck.route.celeste_to_podcast");
        node.and_then(|node| node.volume)
    };
    let route = || stage.config().routes[0].clone();

    stage.control(cx, 0, "mute");
    assert!(route().muted);
    settle(cx, "silence", |_| bus().is_some_and(|volume| volume.muted));
    stage.control(cx, 0, "mute");
    stage.control(cx, 0, "mono");
    assert!(route().mono && !route().muted);
    settle(cx, "the level of mono", |_| {
        bus().is_some_and(|volume| volume.level < 0.8 && !volume.muted)
    });
    stage.control(cx, 0, "mono");

    // The volume is heard at once and kept when it rests.
    stage.control(cx, 0, "volume");
    for _ in 0..3 {
        stage.act(cx, |window, cx| window.press("left", cx));
    }
    settle(cx, "keeping the volume", |cx| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        route().volume < 100
    });
    let wanted = f32::from(route().volume) / 100.0;
    settle(cx, "the volume", |_| {
        bus().is_some_and(|volume| (volume.level - wanted).abs() < 0.001)
    });

    stage.control(cx, 0, "audible");
    assert!(!route().keep_audible);
    settle(cx, "leaving the speakers", |_| {
        let graph = stage.sound.graph();
        !reaches(&graph, "Celeste", "test.speakers")
            && graph.node_by_name("rizzy_deck.input.podcast").is_some()
    });

    stage.control(cx, 0, "enabled");
    assert!(!route().enabled);
    stage.settle_health(cx, "the end", &RouteHealth::Off);
    settle(cx, "going back", |_| {
        reaches(&stage.sound.graph(), "Celeste", "test.speakers") && bus().is_none()
    });

    // By commands, which follow the routes.
    stage.run(&format!("mixer.route.{id}.toggle"));
    assert!(route().enabled);
    stage.run(&format!("mixer.route.{id}.toggle_mute"));
    assert!(route().muted);
    stage.services().routes.rename(&id, "Game sound").unwrap();
    let title = || {
        let id = format!("mixer.route.{id}.toggle");
        let command = stage.services().commands.get(id.as_str());
        command.map(|command| command.title)
    };
    settle(cx, "the new name", |_| {
        title().as_deref() == Some("Toggle Game sound")
    });
    let (at, gone) = stage.services().routes.remove(&id).unwrap();
    settle(cx, "the end of the command", |_| title().is_none());
    stage.services().routes.restore(at, gone).unwrap();
    settle(cx, "the command", |_| title().is_some());
}

#[gpui_kit::test]
fn a_route_follows_what_comes_and_goes(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    let app = |name: &str| deck_routing::AppRef {
        name: name.into(),
        binary: String::new(),
        ..Default::default()
    };
    let source = RouteSource::App {
        app: app("Firefox"),
        title: None,
    };
    let destination = RouteDestination::App {
        app: app("Discord"),
        keep_microphone: true,
    };
    stage.save(source, destination);
    let waiting = RouteHealth::Waiting("Firefox to play something".into());
    stage.settle_health(cx, "waiting", &waiting);
    let first = stage.sound.play("Firefox");
    stage.settle_health(cx, "the first song", &RouteHealth::Active);
    let second = stage.sound.play("Firefox");
    settle(cx, "both songs", |_| {
        let graph = stage.sound.graph();
        let heard = |id| graph.links.iter().filter(|l| l.output_node == id).count() == 4;
        heard(first) && heard(second)
    });
    stage.sound.stop(first);
    stage.sound.stop(second);
    stage.settle_health(cx, "the end of the songs", &waiting);
    stage.sound.play("Firefox");
    stage.settle_health(cx, "the restart", &RouteHealth::Active);

    // The mixer takes the routes with it, and the page says so.
    let settings = &stage.services().settings;
    settings
        .update::<AudioSettings>(|audio| audio.enabled = false)
        .unwrap();
    stage.settle_health(cx, "the pause", &RouteHealth::Off);
    settle(cx, "no devices", |_| {
        stage
            .sound
            .graph()
            .nodes
            .values()
            .all(|node| !node.is_virtual)
    });
    stage.click(cx, "resume");
    stage.settle_health(cx, "going on", &RouteHealth::Active);
}

#[gpui_kit::test]
fn the_soundboard_is_carried_by_the_application(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    let destination = RouteDestination::App {
        app: deck_routing::AppRef {
            name: "Discord".into(),
            binary: String::new(),
            ..Default::default()
        },
        keep_microphone: false,
    };
    let id = stage.save(deck(DeckSound::Soundboard), destination);
    assert_eq!(id, "soundboard-to-discord");
    stage.settle_health(cx, "the sound", &RouteHealth::Active);
    let jobs = (stage.services().routing)
        .with_router(|router| router.carry_jobs())
        .unwrap();
    assert_eq!(jobs.len(), 1);

    // One whose output cannot be opened says so instead of "Active".
    let id = stage.save(deck(DeckSound::Monitor), microphone("Nobody has this"));
    settle(cx, "the problem", |_| {
        let routes = stage.routes();
        let info = routes.iter().find(|info| info.route.id == id).unwrap();
        matches!(info.health, RouteHealth::Failed { .. })
    });
}

#[gpui_kit::test]
fn a_way_back_through_the_mixer_is_a_loop(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    let services = stage.services();
    // The channel for music is in the monitor mix, so that mix cannot be played into it.
    let music = RouteDestination::Output {
        device: RouteDevice {
            name: Some("rizzy_deck.channel.music".into()),
            label: "Music".into(),
        },
    };
    let route = |sound| AudioRoute::new("", deck(sound), music.clone());
    settle(cx, "the ways through the mixer", |_| {
        services.routes.check(&route(DeckSound::Monitor)).is_err()
    });
    let error = services.routes.save(route(DeckSound::Monitor)).unwrap_err();
    assert!(error.to_string().contains("howl"), "{error}");
    // The channel is not in the microphone.
    assert!(services.routes.check(&route(DeckSound::Microphone)).is_ok());
    let mixer = services.audio.mixer().unwrap();
    let channels = mixer.config().channels;
    let channel = channels
        .iter()
        .find(|channel| channel.name == "Music")
        .unwrap();
    mixer
        .set_send_muted(channel.id, MixId::Monitor, true)
        .unwrap();
    settle(cx, "the way to end", |_| {
        services.routes.check(&route(DeckSound::Monitor)).is_ok()
    });
}

#[gpui_kit::test]
fn a_removed_route_comes_back(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.save(deck(DeckSound::Stream), microphone("One"));
    stage.save(deck(DeckSound::Stream), microphone("Two"));
    settle(cx, "two routes", |cx| {
        let view = stage.view(cx);
        view.read_with(cx, |view, _| view.routes().len() == 2)
    });
    stage.control(cx, 0, "route-menu");
    stage.act(cx, |window, cx| {
        let entry = window.find_by_label("Remove").bounds().center();
        click_at(window, entry, cx);
    });
    let names = || -> Vec<String> {
        stage
            .routes()
            .into_iter()
            .map(|info| info.destination)
            .collect()
    };
    assert_eq!(names(), ["Two"]);
    assert!(stage.has(cx, "undo-bar"));
    stage.click(cx, "undo-removal");
    assert_eq!(names(), ["One", "Two"]);
}

fn click_at(window: &mut Window, position: gpui_kit::Point<gpui_kit::Pixels>, cx: &mut App) {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent};
    let (button, modifiers) = (MouseButton::Left, Default::default());
    let moved = MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers,
    };
    window.dispatch_event(moved.to_platform_input(), cx);
    window.render_frame(cx);
    let down = MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    };
    window.dispatch_event(down.to_platform_input(), cx);
    let up = MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    };
    window.dispatch_event(up.to_platform_input(), cx);
}
