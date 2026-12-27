//! Drives the routes of the Mixer page the way a user does, over applications that are made up.

#[path = "support/menu.rs"]
mod menu;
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
use menu::Menus;
use rizzy_deck::pages::app_router::routes::RoutesView;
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
    open_with(FakeSound::with_links(), folder, cx)
}

fn open_with(sound: FakeSound, folder: &Path, cx: &mut TestAppContext) -> Stage {
    let mut app = Headless::prepare(folder).unwrap();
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

    fn type_text(&self, cx: &mut TestAppContext, text: &'static str) {
        self.act(cx, |window, cx| window.input(text, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &'static str) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    /// Chooses an entry in the menu of a route.
    fn menu(&self, cx: &mut TestAppContext, route: usize, entry: &'static str) {
        self.control(cx, route, "route-menu");
        self.act(cx, |window, cx| {
            let entry = window.find_by_label(entry).bounds().center();
            click_at(window, entry, cx);
        });
    }

    /// The names of the entries in the open list, and the line below them.
    fn list(&self, cx: &mut TestAppContext) -> (Vec<String>, Option<String>) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            let entry = |index: usize| {
                let entry = window.try_find(("choice", index))?;
                entry.label().map(str::to_owned)
            };
            let entries = (0..).map_while(entry).collect();
            let note = window.try_find("note");
            (
                entries,
                note.and_then(|note| note.label().map(str::to_owned)),
            )
        })
        .unwrap()
    }

    /// Whether the editor has the keyboard itself.
    fn is_in_editor(&self, cx: &mut TestAppContext) -> bool {
        let handle = self.editor(cx, |editor| editor.focus_handle().clone());
        let handle = handle.expect("the editor is open");
        cx.update_window(self.window, |_, window, _| handle.is_focused(window))
            .unwrap()
    }

    fn settle_verdict(&self, cx: &mut TestAppContext) {
        settle(cx, "the answer of the router", |cx| {
            self.editor(cx, |editor| editor.is_ready()) == Some(true)
        });
    }

    fn settle_closed(&self, cx: &mut TestAppContext) {
        settle(cx, "the route", |cx| self.editor(cx, |_| ()).is_none());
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
        read: impl FnOnce(&rizzy_deck::pages::app_router::route_editor::RouteEditor) -> T,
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
    let refused = |editor: &rizzy_deck::pages::app_router::route_editor::RouteEditor| {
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
    // Nobody asked for that, so nothing is said about it.
    let (entries, note) = stage.list(cx);
    assert!(
        !entries.iter().any(|entry| entry == "Discord"),
        "{entries:?}"
    );
    assert_eq!(note, None);
    // Now they do. What is typed can only become the name of a microphone.
    stage.type_text(cx, "Discord");
    let (entries, note) = stage.list(cx);
    assert_eq!(entries, ["New microphone called “Discord”"]);
    let note = note.unwrap();
    assert!(
        note.starts_with("“Discord” is not offered. Discord would hear itself"),
        "{note}"
    );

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
    stage.menu(cx, 0, "Mono: the same on both sides");
    assert!(route().mono && !route().muted);
    settle(cx, "the level of mono", |_| {
        bus().is_some_and(|volume| volume.level < 0.8 && !volume.muted)
    });
    stage.menu(cx, 0, "Mono: the same on both sides");
    assert!(!route().mono);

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

/// Where there are no links the application carries the channel, which is another one each time it is
/// switched on.
#[gpui_kit::test]
fn a_carried_channel_sounds_again_after_it_was_off(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open_with(FakeSound::default(), folder.path(), cx);
    let id = stage.save(deck(DeckSound::Channel("music".into())), speakers());
    let levels = stage.services().routes.subscribe_meters();
    let sounds = || {
        let meters = levels.try_iter().last();
        let meter = meters.and_then(|meters| meters.get(&id).copied());
        meter.is_some_and(|meter| meter.peak[0] > 0.0)
    };
    settle(cx, "the music", |_| sounds());
    stage.settle_health(cx, "the sound", &RouteHealth::Active);
    let switch = |on: bool| {
        let settings = &stage.services().settings;
        settings
            .update::<RoutingConfig>(|config| {
                let mut channels = config.channels.iter_mut();
                channels.find(|c| c.id == "music").unwrap().enabled = on;
            })
            .unwrap();
    };
    switch(false);
    settle(cx, "the reason for the silence", |_| {
        matches!(&stage.routes()[0].health, RouteHealth::Failed { problem, .. }
            if problem.contains("Music"))
    });
    switch(true);
    settle(cx, "the music again", |_| sounds());
    stage.settle_health(cx, "the sound again", &RouteHealth::Active);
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
    assert_eq!(
        error.to_string(),
        "this would howl: Monitor mix → Music channel → Monitor mix. Choose another output, or take \
         the Music channel out of the monitor mix"
    );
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
    stage.menu(cx, 0, "Remove");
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

fn state(stage: &Stage, cx: &mut TestAppContext, route: usize) -> String {
    cx.update_window(stage.window, |_, window, cx| {
        window.render_frame(cx);
        let state = window.within(("route", route)).find("route-state");
        state.label().unwrap_or_default().to_owned()
    })
    .unwrap()
}

/// A call that has not begun: the application is not in the list, and its name is typed.
#[gpui_kit::test]
fn an_application_that_does_not_run_can_be_named(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.click(cx, "add-first-route");
    stage.settle_offers(cx);
    stage.type_and_take(cx, "celeste");
    stage.type_text(cx, "Signal Desktop");
    let (entries, _) = stage.list(cx);
    let app = "Application called “Signal Desktop”";
    assert_eq!(entries, [app, "New microphone called “Signal Desktop”"]);
    stage.press(cx, "enter");
    stage.settle_verdict(cx);
    let remarks = stage.editor(cx, |editor| editor.remarks()).unwrap();
    assert_eq!(remarks, ["It waits for Signal Desktop to record."]);
    stage.press(cx, "enter");
    stage.settle_closed(cx);
    let waiting = RouteHealth::Waiting("Signal Desktop to record".into());
    stage.settle_health(cx, "waiting", &waiting);
    // Its streams are called something else than the application.
    stage.sound.record("signal-desktop");
    stage.settle_health(cx, "the call", &RouteHealth::Active);
}

/// Everything that is installed is found, but does not fill the list before it is asked for.
#[gpui_kit::test]
fn installed_applications_are_found(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.app.install_apps(vec![
        installed("Signal", "signal-desktop"),
        installed("Discord", "discord"),
    ]);
    stage.sound.play("Spotify");
    stage.click(cx, "add-first-route");
    stage.settle_offers(cx);
    stage.type_and_take(cx, "celeste");
    let is_signal = |entry: &String| entry.contains("Signal");
    let (entries, _) = stage.list(cx);
    assert!(!entries.iter().any(is_signal), "{entries:?}");
    // The outputs are seen without scrolling past applications that do not record.
    assert_eq!(entries[..2], ["Discord", "New virtual microphone"]);
    assert_eq!(entries[2..], ["Default output", "Test Speakers", "Spotify"]);
    stage.type_and_take(cx, "sign");
    stage.settle_verdict(cx);
    stage.press(cx, "enter");
    stage.settle_closed(cx);
    assert_eq!(stage.routes()[0].destination, "Signal");
    stage.sound.record("signal-desktop");
    stage.settle_health(cx, "the call", &RouteHealth::Active);
}

fn installed(name: &str, program: &str) -> deck_palette::apps::App {
    use deck_palette::apps::{App, Launch};
    use deck_palette::open::CommandLine;
    App {
        id: format!("{program}.desktop"),
        name: name.into(),
        description: String::new(),
        keywords: Vec::new(),
        icon: None,
        path: None,
        launch: Launch::Command(CommandLine::new(program, Vec::<String>::new())),
        actions: Vec::new(),
    }
}

#[gpui_kit::test]
fn a_long_list_shows_the_other_kinds_as_well(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    for number in 10..40 {
        stage.sound.play(&format!("App {number}"));
    }
    stage.click(cx, "add-first-route");
    stage.settle_offers(cx);
    let (entries, _) = stage.list(cx);
    assert_eq!(entries[5], "Show all 32");
    assert_eq!(entries[6], "Microphone with effects");
    stage.act(cx, |window, cx| window.click(("choice", 5usize), cx));
    let (entries, _) = stage.list(cx);
    assert_eq!(entries[31], "Discord");
    assert!(!entries.iter().any(|entry| entry == "Show all 32"));
}

#[gpui_kit::test]
fn the_keyboard_stays_at_the_editor_and_its_route(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.save(deck(DeckSound::Stream), microphone("One"));
    settle(cx, "the route", |cx| {
        let view = stage.view(cx);
        view.read_with(cx, |view, _| view.routes().len() == 1)
    });
    // Escape closes the list, and a second one the editor.
    stage.click(cx, "add-route");
    stage.settle_offers(cx);
    assert!(stage.has(cx, "choices"));
    stage.press(cx, "escape");
    assert!(!stage.has(cx, "choices"));
    assert!(stage.is_in_editor(cx));
    stage.press(cx, "escape");
    assert_eq!(stage.editor(cx, |_| ()), None);
    // Back at the button that opened it.
    let is_at = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(stage.window, |_, window, cx| {
            window.render_frame(cx);
            window.find(id).focused() == Some(true)
        })
        .unwrap()
    };
    assert!(is_at(cx, "add-route"));

    // From the menu of a route it opens with the keyboard in it, too.
    stage.menu(cx, 0, "Change source or destination…");
    assert!(stage.is_in_editor(cx));
    stage.press(cx, "tab");
    assert!(is_at(cx, "route-source"));
    stage.press(cx, "escape");

    // After a route was made, Tab goes to its controls.
    stage.click(cx, "add-route");
    stage.settle_offers(cx);
    stage.type_and_take(cx, "celeste");
    stage.type_and_take(cx, "discord");
    stage.settle_verdict(cx);
    stage.press(cx, "enter");
    stage.settle_closed(cx);
    stage.press(cx, "tab");
    let is_there = cx
        .update_window(stage.window, |_, window, cx| {
            window.render_frame(cx);
            window.within(("route", 1usize)).find("volume").focused()
        })
        .unwrap();
    assert_eq!(is_there, Some(true));
}

/// What a route takes away is said, where it is chosen and where it is seen.
#[gpui_kit::test]
fn a_route_says_who_is_not_heard_any_more(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.click(cx, "add-first-route");
    stage.settle_offers(cx);
    stage.type_and_take(cx, "celeste");
    stage.type_and_take(cx, "discord");
    stage.settle_verdict(cx);
    // The user goes on being heard unless they say otherwise.
    let remarks = |cx: &mut TestAppContext| stage.editor(cx, |editor| editor.remarks()).unwrap();
    assert!(remarks(cx).is_empty());
    stage.click(cx, "keep-microphone");
    let lost = "Discord hears Celeste instead of your microphone: others will not hear you.";
    settle(cx, "the remark", |cx| remarks(cx) == [lost]);
    stage.click(cx, "route-save");
    stage.settle_closed(cx);
    stage.settle_health(cx, "the sound", &RouteHealth::Active);
    assert_eq!(state(&stage, cx, 0), "Active, in place of its microphone");
    stage.menu(cx, 0, "Discord hears your microphone, too");
    let is_kept = |stage: &Stage| {
        matches!(
            stage.config().routes[0].destination,
            RouteDestination::App {
                keep_microphone: true,
                ..
            }
        )
    };
    assert!(is_kept(&stage));
    settle(cx, "the microphone", |cx| {
        state(&stage, cx, 0) == "Active, together with its microphone"
    });
    stage.control(cx, 0, "audible");
    settle(cx, "the end of the sound here", |cx| {
        state(&stage, cx, 0).ends_with("You do not hear Celeste")
    });
}

/// Discord, by the names that its streams really have.
#[gpui_kit::test]
fn applications_are_called_what_people_call_them(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    stage.sound.play_as("Chromium", "vesktop");
    stage.sound.play_as("vesktop", "vesktop");
    stage.sound.record_as("WEBRTC VoiceEngine", "vesktop");
    stage
        .app
        .install_apps(vec![installed("Vesktop", "vesktop")]);
    stage.click(cx, "add-first-route");
    stage.settle_offers(cx);
    let titles = |cx: &mut TestAppContext| {
        stage.editor(cx, |editor| {
            let offers = editor.offers();
            let sources = offers.sources.iter();
            let destinations = offers.destinations.iter();
            (
                (sources.map(|offer| offer.choice.title.to_string())).collect::<Vec<_>>(),
                (destinations.map(|offer| offer.choice.title.to_string())).collect::<Vec<_>>(),
            )
        })
    };
    let (sources, destinations) = titles(cx).unwrap();
    for list in [&sources, &destinations] {
        let of_it = list.iter().filter(|title| title.as_str() == "Vesktop");
        assert_eq!(of_it.count(), 1, "{list:?}");
        assert!(
            !list.iter().any(|title| title == "WEBRTC VoiceEngine"),
            "{list:?}"
        );
    }
    assert_eq!(destinations[1], "Vesktop", "it records");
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

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_route(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = open(folder.path(), cx);
    let menus = Menus(stage.window);
    let app = deck_routing::AppRef {
        name: "Celeste".into(),
        binary: "celeste".into(),
        ..Default::default()
    };
    let source = RouteSource::App { app, title: None };
    stage.save(source.clone(), microphone("Podcast"));
    stage.save(source, microphone("Second"));
    settle(cx, "the routes", |cx| {
        let mut found = false;
        stage.act(cx, |window, _| {
            found = window.try_find(("route", 1_usize)).is_some();
        });
        found
    });
    let of_route = [
        "Turn off",
        "Mute",
        "Hear Celeste where it usually plays",
        "Mono: the same on both sides",
        "Rename\u{2026}",
        "Change source or destination\u{2026}",
        "Remove",
    ];
    for index in [0, 1] {
        stage.settle_health(cx, "the sound", &RouteHealth::Active);
        menus.check(cx, ("route", index as usize), &of_route);
    }
    menus.check_keys(cx, &of_route);
    stage.act(cx, |window, _| {
        let row = window.find(("route", 1_usize));
        assert_eq!(row.focused(), Some(true), "it is selected");
    });
    stage.control(cx, 0, "route-menu");
    assert_eq!(menus.items(cx), of_route);
    stage.press(cx, "escape");

    // What the row has buttons for, twice, so that it is as before.
    let state = || {
        let route = stage.config().routes[1].clone();
        (route.enabled, route.muted, route.keep_audible)
    };
    let before = state();
    for (item, back, then) in [
        ("Turn off", "Turn on", (!before.0, before.1, before.2)),
        ("Mute", "Mute", (before.0, !before.1, before.2)),
        (of_route[2], of_route[2], (before.0, before.1, !before.2)),
    ] {
        menus.take(cx, ("route", 1_usize), item);
        assert_eq!(state(), then, "{item}");
        menus.take(cx, ("route", 1_usize), back);
        assert_eq!(state(), before, "{back}");
    }
    let first = &stage.config().routes[0];
    assert!(first.enabled && !first.muted);

    menus.take(cx, ("route", 1_usize), of_route[3]);
    let mono = || {
        stage
            .config()
            .routes
            .iter()
            .map(|r| r.mono)
            .collect::<Vec<_>>()
    };
    assert_eq!(mono(), [false, true]);
    menus.take(cx, ("route", 1_usize), of_route[4]);
    stage.press(cx, "secondary-a");
    stage.type_and_take(cx, "Quiet");
    assert_eq!(stage.config().routes[1].name, "Quiet");
    menus.take(cx, ("route", 0_usize), "Remove");
    assert_eq!(stage.config().routes.len(), 1);
    stage.click(cx, "undo-removal");
    assert_eq!(stage.config().routes.len(), 2);
    menus.take(cx, ("route", 0_usize), of_route[5]);
    assert!(stage.editor(cx, |_| ()).is_some());
}
