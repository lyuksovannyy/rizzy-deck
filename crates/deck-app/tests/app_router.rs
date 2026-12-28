//! Drives the page App Router the way a user does, over applications that are made up. What is in its view
//! of the routes is in `routes.rs`.

#[path = "support/sound.rs"]
mod sound;

use deck_core::command::Invocation;
use deck_routing::{AudioRoute, DeckSound, DeviceRef, RouteDestination, RouteDevice, RouteSource};
use deck_routing::{RoutingConfig, RoutingRule};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window, px, size};
use rizzy_deck::pages::app_router::{AppRouterPage, View};
use rizzy_deck::pages::diagnostics::DiagnosticsPage;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::pages::{self, Page};
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{Backends, Diagnostic, Request, ServiceId, Services};
use rizzy_deck::shell::MainWindow;
use sound::RoutesAudio;
use std::path::Path;
use std::sync::Arc;

fn start(folder: &Path) -> (Headless, FakeSound) {
    let mut app = Headless::prepare(folder).unwrap();
    let sound = FakeSound::with_links();
    let system = sound.clone();
    let backends = Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(|| Ok(Box::new(RoutesAudio::default())))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    (app, sound)
}

/// The application with made-up devices, at the page.
struct Stage {
    app: Headless,
    sound: FakeSound,
    page: Entity<AppRouterPage>,
    window: AnyWindowHandle,
}

fn act<R>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let result = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let result = f(window, cx);
            window.render_frame(cx);
            result
        })
        .unwrap();
    cx.run_until_parked();
    result
}

impl Stage {
    fn open(cx: &mut TestAppContext, folder: &Path) -> Self {
        let (app, sound) = start(folder);
        app.install(cx);
        let (page, window) = app.open_page::<AppRouterPage>(cx);
        Self {
            app,
            sound,
            page,
            window,
        }
    }

    fn services(&self) -> &Services {
        &self.app.services
    }

    fn view(&self, cx: &TestAppContext) -> View {
        self.page.read_with(cx, |page, _| page.view())
    }

    fn act<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        act(cx, self.window, f)
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.act(cx, |window, _| window.try_find(id).is_some())
    }

    fn wait_for(&self, cx: &mut TestAppContext, id: &'static str) {
        settle(cx, id, |cx| self.shows(cx, id));
    }

    fn has_editor(&self, cx: &TestAppContext) -> bool {
        self.page
            .read_with(cx, |page, cx| page.routes().read(cx).editor().is_some())
    }

    /// Follows a link to a part of the page.
    fn go_to(&self, cx: &mut TestAppContext, part: &str) {
        self.services().request(link(part));
        cx.run_until_parked();
        self.act(cx, |_, _| {});
    }

    fn config(&self) -> RoutingConfig {
        self.services().settings.get()
    }

    fn save(&self, channel: &str) -> String {
        let source = RouteSource::Deck {
            sound: DeckSound::Channel(channel.into()),
        };
        let destination = RouteDestination::Output {
            device: RouteDevice::default(),
        };
        let route = AudioRoute::new("", source, destination);
        self.services().routes.save(route).unwrap()
    }
}

fn link(part: &str) -> Request {
    Request::OpenAt {
        page: AppRouterPage::ID.into(),
        part: part.into(),
    }
}

/// The page in the main window, if it is this one.
fn shown<P: Page>(cx: &TestAppContext, window: AnyWindowHandle) -> Option<Entity<P>> {
    let root = window.downcast::<Root>()?;
    let main = root.read_with(cx, |root, _| root.view().clone()).ok()?;
    let main = main.downcast::<MainWindow>().ok()?;
    let view = main.read_with(cx, |main, _| main.current_view())?;
    view.downcast::<P>().ok()
}

fn run(services: &Services, id: &str) {
    services.commands.invoke(&Invocation::new(id)).unwrap();
}

#[test]
fn the_page_stands_under_the_soundboard() {
    let ids = pages::all().iter().map(|page| page.id);
    // It is between the two, in a build that has it.
    let ids: Vec<&str> = ids.filter(|id| *id != "songs").collect();
    let top = [
        "recorder",
        "mixer",
        "voice_changer",
        "soundboard",
        "app_router",
    ];
    assert_eq!(ids[..top.len()], top);
}

#[gpui_kit::test]
fn the_page_opens_at_the_routes_and_remembers_its_view(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path());
    assert_eq!(stage.view(cx), View::Routes);
    stage.wait_for(cx, "add-first-route");
    // The choice between the views has the keyboard.
    stage.press(cx, "right");
    assert_eq!(stage.view(cx), View::Apps);
    stage.wait_for(cx, "devices-enabled");
    assert!(!stage.shows(cx, "add-route"));

    run(stage.services(), "mixer.open");
    settle(cx, "the mixer", |cx| {
        shown::<MixerPage>(cx, stage.window).is_some()
    });
    run(stage.services(), "app_router.open");
    settle(cx, "the page again", |cx| {
        shown::<AppRouterPage>(cx, stage.window).is_some()
    });
    assert_eq!(stage.view(cx), View::Apps);
    assert!(stage.shows(cx, "devices-enabled"));
}

#[gpui_kit::test]
fn a_key_adds_a_route_where_routes_are(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path());
    stage.wait_for(cx, "add-first-route");
    stage.press(cx, "ctrl-n");
    assert!(stage.has_editor(cx));
    let editor = |cx: &TestAppContext| {
        let routes = stage.page.read_with(cx, |page, _| page.routes().clone());
        routes.read_with(cx, |routes, _| routes.editor().map(|e| e.entity_id()))
    };
    // What is being made is not thrown away.
    let first = editor(cx);
    stage.press(cx, "ctrl-n");
    stage.go_to(cx, "routes/add");
    assert_eq!(editor(cx), first);
    stage.press(cx, "escape");
    assert!(!stage.has_editor(cx));

    stage.go_to(cx, "apps");
    stage.press(cx, "ctrl-n");
    stage.go_to(cx, "routes");
    assert!(!stage.has_editor(cx));
}

#[gpui_kit::test]
fn links_lead_to_parts_of_the_page(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path());
    let ids = ["game", "music", "browser", "system"].map(|channel| stage.save(channel));
    stage.services().request(Request::OpenPage("mixer".into()));
    settle(cx, "the mixer", |cx| {
        shown::<MixerPage>(cx, stage.window).is_some()
    });

    // A route gets the keyboard, also below what says that nothing sounds.
    let turn_off = |config: &mut RoutingConfig| config.enabled = false;
    stage.services().settings.update(turn_off).unwrap();
    cx.simulate_window_resize(stage.window, size(px(900.0), px(300.0)));
    settle(cx, "the routes", |cx| {
        let routes = stage.page.read_with(cx, |page, _| page.routes().clone());
        routes.read_with(cx, |routes, _| routes.routes().len()) == ids.len()
    });
    let last = ids.len() - 1;
    stage.go_to(cx, &format!("routes/{}", ids[last]));
    assert!(shown::<AppRouterPage>(cx, stage.window).is_some());
    assert_eq!(stage.view(cx), View::Routes);
    assert!(stage.shows(cx, "resume"));
    stage.act(cx, |window, _| {
        let row = window.find(("route", last));
        assert_eq!(row.focused(), Some(true));
        let list = window.find("routes-list").bounds();
        assert!(row.bounds().bottom() <= list.bottom() + px(1.0));
        assert!(window.find(("route", 0_usize)).bounds().top() < list.top());
    });

    // A device is scrolled to, once it is known which there are.
    let turn_on = |config: &mut RoutingConfig| config.enabled = true;
    stage.services().settings.update(turn_on).unwrap();
    stage.go_to(cx, "apps/device/channel:system");
    assert_eq!(stage.view(cx), View::Apps);
    settle(cx, "the row of the device", |cx| {
        stage.act(cx, |window, _| {
            let Some(row) = window.try_find("device-system") else {
                return false;
            };
            let list = window.find("apps-list").bounds();
            let row = row.bounds();
            row.top() >= list.top() - px(1.0) && row.bottom() <= list.bottom() + px(1.0)
        })
    });

    // Parts that are not there: the page opens, and what is open there stays.
    for part in [
        "",
        "nowhere",
        "apps/device/",
        "apps/device/nonsense",
        "apps/x",
    ] {
        stage.go_to(cx, part);
        assert_eq!(stage.view(cx), View::Apps, "{part}");
    }
    stage.go_to(cx, "routes/gone");
    assert_eq!(stage.view(cx), View::Routes);
    assert!(!stage.has_editor(cx));
    // A link counts once.
    run(stage.services(), "app_router.open");
    stage.go_to(cx, "routes/add");
    assert!(stage.has_editor(cx));
}

#[gpui_kit::test]
fn a_link_works_without_a_window(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path());
    app.install(cx);
    let page = |cx: &mut TestAppContext| {
        let window = cx.windows().into_iter().next()?;
        shown::<AppRouterPage>(cx, window)
    };
    // The second one comes while the window opens.
    app.services.request(link("routes"));
    app.services.request(link("apps"));
    settle(cx, "the window", |cx| page(cx).is_some());
    let view = |cx: &mut TestAppContext| page(cx).unwrap().read_with(cx, |page, _| page.view());
    assert_eq!(view(cx), View::Apps);

    // It is over with the window.
    app.services.request(Request::HideAll);
    settle(cx, "the end of the window", |cx| cx.windows().is_empty());
    app.services.request(Request::ShowWindow);
    settle(cx, "another window", |cx| page(cx).is_some());
    assert_eq!(view(cx), View::Routes);
    app.services.request(Request::HideAll);
    settle(cx, "its end", |cx| cx.windows().is_empty());
    app.services.request(link("nowhere"));
    settle(cx, "the page alone", |cx| page(cx).is_some());
    assert_eq!(view(cx), View::Routes);
}

#[gpui_kit::test]
fn the_settings_lead_to_the_view_that_edits_them(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path());
    for (setting, id, view) in [
        ("routing.rules", "open-routing.rules", View::Apps),
        ("routing.routes", "open-routing.routes", View::Routes),
        ("routing.channels", "open-routing.channels", View::Apps),
    ] {
        let id_of = Some(setting.to_owned());
        stage.services().request(Request::OpenSetting(id_of));
        settle(cx, "the settings", |cx| {
            shown::<SettingsPage>(cx, stage.window).is_some() && stage.shows(cx, id)
        });
        stage.act(cx, |window, cx| {
            let label = window.find(id).label().map(str::to_owned);
            assert!(label.is_some_and(|label| label.ends_with(": Edit in App Router")));
            window.click(id, cx);
        });
        settle(cx, setting, |cx| {
            shown::<AppRouterPage>(cx, stage.window).is_some()
        });
        assert_eq!(stage.view(cx), view, "{setting}");
    }
}

#[gpui_kit::test]
fn problems_of_the_routing_lead_to_where_they_are_told(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path());
    let report = |key: &'static str| {
        let problem = Diagnostic::warning(ServiceId::Routing, key, "it was refused");
        stage.services().diagnostics.report(problem);
    };
    report("failed:make the audio route \u{201c}x\u{201d}");
    report("failed:create Rizzy Deck: Music");
    let open_list = |cx: &mut TestAppContext| {
        stage.app.open_page::<DiagnosticsPage>(cx);
        settle(cx, "the problems", |cx| stage.shows(cx, "open-Routing"));
    };
    open_list(cx);
    stage.act(cx, |window, cx| window.click("open-Routing", cx));
    settle(cx, "the page", |cx| {
        shown::<AppRouterPage>(cx, stage.window).is_some()
    });
    assert_eq!(stage.view(cx), View::Apps);
    open_list(cx);
    stage.act(cx, |window, cx| window.click("open-page", cx));
    settle(cx, "the page again", |cx| {
        shown::<AppRouterPage>(cx, stage.window).is_some()
    });
    assert_eq!(stage.view(cx), View::Routes);
}

#[gpui_kit::test]
fn a_new_rule_stands_before_one_for_every_application(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path());
    let music = DeviceRef::Channel("music".into());
    let rules = ["Zoom", "*"].map(|name| RoutingRule::playback(name, music.clone()));
    let set = |config: &mut RoutingConfig| config.rules = rules.into();
    stage.services().settings.update(set).unwrap();
    // A game in Wine, with a rule as the user types it.
    stage.sound.play_as("PEAK.exe", "wine64-preloader");
    stage.go_to(cx, "apps");
    cx.simulate_window_resize(stage.window, size(px(1080.0), px(1600.0)));
    stage.wait_for(cx, "add-rule");
    stage.act(cx, |window, cx| window.click("add-rule", cx));
    stage.act(cx, |window, cx| window.input("PEAK", cx));
    stage.press(cx, "enter");
    let patterns = || -> Vec<String> {
        let rules = stage.config().rules.into_iter();
        rules.map(|rule| rule.pattern).collect()
    };
    assert_eq!(patterns(), ["Zoom", "PEAK", "*"]);

    // The pin of the game knows that rule, and takes it away.
    settle(cx, "the game", |cx| {
        let apps = stage.page.read_with(cx, |page, _| page.apps().clone());
        apps.read_with(cx, |apps, _| {
            let mut streams = apps.streams().iter();
            streams.any(|app| app.name == "PEAK.exe" && app.pinned && app.device.is_some())
        })
    });
    stage.act(cx, |window, cx| {
        window.within(("app", 0_usize)).click("pin", cx);
    });
    assert_eq!(patterns(), ["Zoom", "*"]);
}

/// Copies the files of a version that had the routes in the Mixer.
fn old_files(to: &Path) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/app_router");
    for file in [
        "config/settings.toml",
        "data/macros/macro_7a01.json",
        "data/radial/menus.json",
    ] {
        let to = to.join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(from.join(file), to).unwrap();
    }
}

#[gpui_kit::test]
fn what_an_older_version_saved_works_on(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    old_files(folder.path());
    let stage = Stage::open(cx, folder.path());
    let (services, keys) = (stage.services(), &stage.app.keys);
    let route = || stage.config().routes[0].clone();
    assert_eq!(route().volume, 80);
    assert_eq!(stage.config().rules.len(), 2);
    assert_eq!(
        stage.config().default_sink,
        Some(DeviceRef::Channel("music".into()))
    );
    let ids = ["mixer.open", "mixer.route.celeste-to-discord.toggle"];
    assert!(keys.wait_for(|bound| {
        let has = |id: &&str| bound.iter().any(|spec| spec.id == format!("command:{id}"));
        ids.iter().all(has)
    }));

    // The shortcut, the macro and the radial menu switch the route.
    assert!(!route().enabled);
    keys.press("command:mixer.route.celeste-to-discord.toggle");
    settle(cx, "the shortcut", |_| route().enabled);
    keys.press("macros:macro_7a01");
    settle(cx, "the macro", |_| route().muted);
    let menus = services.radial.library().menus.clone();
    let slots = menus[0].pages[0].slots.iter();
    let actions: Vec<_> = slots.flatten().map(|item| item.action.clone()).collect();
    services.commands.invoke(&actions[0]).unwrap();
    settle(cx, "the radial menu", |_| !route().enabled);

    // The mixer is still where it was.
    keys.press("command:mixer.open");
    settle(cx, "the mixer", |cx| {
        shown::<MixerPage>(cx, stage.window).is_some()
    });
    stage.go_to(cx, "routes/celeste-to-discord");
    stage.act(cx, |window, _| {
        let row = window.find(("route", 0_usize));
        assert_eq!(row.label(), Some("Celeste to Discord"));
        assert_eq!(row.focused(), Some(true));
    });
}
