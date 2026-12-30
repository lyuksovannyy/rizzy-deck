//! Drives the page App Router the way a user does, over applications that are made up. What is in its view
//! of the routes is in `routes.rs`.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/sound.rs"]
mod sound;

use deck_core::command::Invocation;
use deck_core::media::AudioFormat;
use deck_routing::{
    AppRef, AudioRoute, CablePair, DeckSound, DeviceRef, RouteDestination, RouteDevice, RouteSource,
};
use deck_routing::{
    DefaultRules, Direction, MatchField, RouteMode, RoutingConfig, RoutingRule, RuleOwner,
    default_rules,
};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window, px, size};
use menu::Menus;
use rizzy_deck::pages::app_router::apps::{AppStreams, Reason};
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
use std::time::{Duration, Instant};

fn start(folder: &Path) -> (Headless, FakeSound) {
    start_with(folder, |_| {})
}

fn start_with(folder: &Path, change: impl FnOnce(&FakeSound)) -> (Headless, FakeSound) {
    let mut app = Headless::prepare(folder).unwrap();
    let sound = FakeSound::with_links();
    change(&sound);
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
        Self::open_with(cx, folder, |_| {})
    }

    fn open_with(cx: &mut TestAppContext, folder: &Path, change: impl FnOnce(&FakeSound)) -> Self {
        let (app, sound) = start_with(folder, change);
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
        "media",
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

fn channel(id: &str) -> DeviceRef {
    DeviceRef::Channel(id.into())
}

/// Every kind of rule that an older version or a person with an editor could have saved.
fn every_kind() -> Vec<RoutingRule> {
    let plays = |pattern: &str, device: &str| RoutingRule::playback(pattern, channel(device));
    let off = RoutingRule {
        enabled: false,
        ..plays("*chrom*", "browser")
    };
    vec![
        plays("Spotify", "music"),
        plays("  Firefox ", "browser"),
        off,
        plays("Steam", "game").with_children(),
        plays("PEAK.exe", "game").with_field(MatchField::Name),
        plays("java", "game").with_field(MatchField::Binary),
        plays("Communication", "voice-chat").with_field(MatchField::Role),
        plays("*soundcloud*", "music").with_field(MatchField::Media),
        plays("Celeste", "game").copying(),
        RoutingRule::playback("Alarm", DeviceRef::Default),
        RoutingRule::playback("Zoom", DeviceRef::Device("alsa.gone".into())),
        plays("Old", "gone"),
        RoutingRule::recording("OBS", DeviceRef::Microphone),
        RoutingRule::recording("*discord*", DeviceRef::Microphone).copying(),
        plays("*", "system"),
    ]
}

/// The view of the applications in a window with room for all of it.
struct Apps {
    stage: Stage,
    menus: Menus,
}

impl Apps {
    fn open(cx: &mut TestAppContext, folder: &Path, rules: Vec<RoutingRule>) -> Self {
        let stage = Stage::open(cx, folder);
        let set = |config: &mut RoutingConfig| {
            config.rules = rules;
            // Most tests are about the rules of the user.
            config.default_rules.enabled = Some(false);
        };
        stage.services().settings.update(set).unwrap();
        stage.go_to(cx, "apps");
        cx.simulate_window_resize(stage.window, size(px(1080.0), px(4800.0)));
        stage.wait_for(cx, "device-music");
        let menus = Menus(stage.window);
        Self { stage, menus }
    }

    fn rules(&self) -> Vec<RoutingRule> {
        self.stage.config().rules
    }

    fn patterns(&self) -> Vec<String> {
        self.rules().into_iter().map(|rule| rule.pattern).collect()
    }

    fn click(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) {
        self.stage.act(cx, |window, cx| window.click(id, cx));
    }

    fn label(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) -> Option<String> {
        self.stage.act(cx, |window, _| {
            let element = window.try_find(id)?;
            element.label().map(str::to_owned)
        })
    }

    fn has_focus(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) -> bool {
        self.stage.act(cx, |window, _| {
            let element = window.try_find(id);
            element.and_then(|element| element.focused()) == Some(true)
        })
    }

    fn streams(&self, cx: &TestAppContext) -> Vec<AppStreams> {
        let apps = (self.stage.page).read_with(cx, |page, _| page.apps().clone());
        apps.read_with(cx, |apps, _| apps.streams().to_vec())
    }

    /// Waits until an application is as `is_so` wants it.
    fn wait_for(
        &self,
        cx: &mut TestAppContext,
        name: &str,
        is_so: impl Fn(&AppStreams) -> bool,
    ) -> AppStreams {
        let mut found = None;
        settle(cx, name, |cx| {
            let streams = self.streams(cx).into_iter();
            found = streams
                .into_iter()
                .find(|app| app.name == name && is_so(app));
            found.is_some()
        });
        self.stage.act(cx, |_, _| {});
        found.unwrap()
    }
}

#[gpui_kit::test]
fn every_kind_of_rule_is_shown_and_saved_as_it_was(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules = every_kind();
    let apps = Apps::open(cx, folder.path(), rules.clone());
    // The devices start closed, and each has a row that counts its rules.
    assert!(!apps.stage.shows(cx, "rule"));
    for (index, rule) in rules.iter().enumerate() {
        assert_eq!(apps.label(cx, ("rule", index)), None);
        let row: &'static str = match &rule.target {
            DeviceRef::Channel(id) => format!("device-{id}").leak(),
            device => format!("device-{device}").leak(),
        };
        assert!(apps.stage.shows(cx, row), "{row}");
    }
    let devices = [
        "device-game",
        "device-music",
        "device-browser",
        "device-voice-chat",
        "device-system",
        "device-microphone",
        "device-default",
        "device-device:alsa.gone",
        "device-gone",
    ];
    for device in devices {
        apps.click(cx, device);
    }
    for (index, rule) in rules.iter().enumerate() {
        assert!(apps.label(cx, ("rule", index)).is_some(), "{rule:?}");
        apps.click(cx, ("rule", index));
        assert!(apps.stage.shows(cx, "rule-editor"), "{rule:?}");
        apps.click(cx, "rule-save");
        assert!(!apps.stage.shows(cx, "rule-editor"), "{rule:?}");
        assert!(apps.has_focus(cx, ("rule", index)), "{rule:?}");
        assert_eq!(apps.rules(), rules, "{rule:?}");
    }

    let label = |cx: &mut TestAppContext, index: usize| apps.label(cx, ("rule", index)).unwrap();
    assert!(label(cx, 3).starts_with("Steam, and what it starts."));
    assert!(label(cx, 2).ends_with("Your rule, off"));
    assert!(label(cx, 13).contains("Records \u{b7} Copy"));
    assert!(label(cx, 14).starts_with("Every application, "));
}

#[gpui_kit::test]
fn rules_are_changed_with_the_keyboard_alone(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules: Vec<_> = (["Spotify", "Tidal", "Deezer", "Elisa", "Amarok"].iter())
        .map(|name| RoutingRule::playback(*name, channel("music")))
        .collect();
    let apps = Apps::open(cx, folder.path(), rules.clone());
    let press = |cx: &mut TestAppContext, keys: &[&str]| {
        for key in keys {
            apps.stage.press(cx, key);
        }
    };
    apps.stage.go_to(cx, "apps/device/channel:game");
    assert!(apps.has_focus(cx, "device-game"));
    // Its rules are open by now: only the button for the first one.
    press(cx, &["left", "down"]);
    assert!(apps.has_focus(cx, "device-music"));
    assert!(apps.label(cx, ("rule", 0_usize)).is_none());
    press(cx, &["right", "right"]);
    assert!(apps.has_focus(cx, ("rule", 0_usize)));

    // Three beside each other.
    for (key, at) in [
        ("right", 1_usize),
        ("down", 4),
        ("up", 1),
        ("end", 4),
        ("home", 0),
        ("down", 3),
    ] {
        press(cx, &[key]);
        if key != "end" {
            assert!(apps.has_focus(cx, ("rule", at)), "{key} to {at}");
        } else {
            assert!(apps.has_focus(cx, "add-rule-channel:music"));
        }
    }
    press(cx, &["home", "up"]);
    assert!(apps.has_focus(cx, "device-music"));
    press(cx, &["down", "space"]);
    assert!(!apps.rules()[0].enabled);
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
    press(cx, &["space"]);
    assert_eq!(apps.rules(), rules);
    let items = [
        "Turn off",
        "Edit\u{2026}",
        "Move to",
        "Check this rule first",
        "Duplicate\u{2026}",
        "Remove",
    ];
    apps.menus.check_keys(cx, &items);

    // The name, and a way out without a change.
    press(cx, &["enter"]);
    assert!(apps.has_focus(cx, "rule-name"));
    apps.stage.act(cx, |window, cx| window.input("x", cx));
    press(cx, &["escape"]);
    assert_eq!(apps.rules(), rules);
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
    press(cx, &["enter", "end"]);
    apps.stage.act(cx, |window, cx| window.input("*", cx));
    press(cx, &["enter"]);
    assert_eq!(apps.patterns()[0], "Spotify*");
    assert!(apps.has_focus(cx, ("rule", 0_usize)));

    // The next one gets the keyboard, and the bar brings the rule back.
    press(cx, &["right", "delete"]);
    assert_eq!(apps.patterns(), ["Spotify*", "Deezer", "Elisa", "Amarok"]);
    assert!(apps.has_focus(cx, ("rule", 1_usize)));
    assert_eq!(
        apps.label(cx, "undo-bar").as_deref(),
        Some("Removed the rule for Tidal")
    );
    apps.click(cx, "undo-removal");
    assert_eq!(apps.patterns()[1], "Tidal");
    assert!(apps.has_focus(cx, ("rule", 1_usize)));

    // Another device, by the menu. It opens and leads there.
    press(cx, &["shift-f10"]);
    apps.menus.choose(cx, "Check this rule first");
    assert_eq!(apps.patterns()[..2], ["Tidal", "Spotify*"]);
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
    press(cx, &["shift-f10", "down", "down", "down", "right"]);
    apps.menus.choose(cx, "Game");
    assert_eq!(apps.rules()[0].target, channel("game"));
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
    press(cx, &["escape"]);
    assert!(apps.has_focus(cx, "device-game"));
    press(cx, &["left"]);
    assert!(apps.label(cx, ("rule", 0_usize)).is_none());
}

#[gpui_kit::test]
fn a_rule_is_made_where_it_belongs(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let every = RoutingRule::playback("*", channel("system"));
    let apps = Apps::open(cx, folder.path(), vec![every.clone()]);
    apps.stage.sound.play("Celeste");
    apps.wait_for(cx, "Celeste", |_| true);
    // The keyboard is at no device, so it is for the first one.
    apps.stage.press(cx, "ctrl-n");
    assert!(apps.has_focus(cx, "rule-name"));
    assert_eq!(apps.label(cx, "rule-matches"), None);
    apps.click(cx, "rule-save");
    assert_eq!(apps.rules().len(), 1, "without a name there is no rule");
    apps.stage.act(cx, |window, cx| window.input("cel*", cx));
    assert_eq!(
        apps.label(cx, "rule-matches").as_deref(),
        Some("Matches now: Celeste")
    );
    // What was typed stays when another one is wanted.
    apps.stage.press(cx, "ctrl-n");
    apps.click(cx, "device-game");
    assert!(apps.stage.shows(cx, "rule-editor"));
    apps.click(cx, "device-system");
    apps.click(cx, ("rule", 0_usize));
    assert!(apps.has_focus(cx, "rule-name"));
    apps.stage.act(cx, |window, cx| window.input("x", cx));
    assert_eq!(
        apps.label(cx, "rule-matches").as_deref(),
        Some("Nothing that plays now matches.")
    );
    apps.stage.press(cx, "backspace");
    apps.stage.press(cx, "enter");
    let new = RoutingRule::playback("cel*", channel("game"));
    assert_eq!(apps.rules(), [new.clone(), every.clone()]);
    assert!(apps.has_focus(cx, ("rule", 0_usize)));

    // A launcher, by its short form, from the button of a device.
    apps.click(cx, "device-music");
    apps.click(cx, "add-rule-channel:music");
    apps.stage.act(cx, |window, cx| window.input("steam/*", cx));
    apps.click(cx, "rule-save");
    let steam = RoutingRule::playback("steam", channel("music")).with_children();
    assert_eq!(apps.rules(), [new.clone(), steam.clone(), every.clone()]);

    // The microphone is recorded from.
    apps.click(cx, "device-microphone");
    apps.click(cx, "add-rule-microphone");
    assert!(apps.stage.shows(cx, "rule-direction"));
    apps.stage.act(cx, |window, cx| window.input("OBS", cx));
    apps.stage.press(cx, "enter");
    let obs = RoutingRule::recording("OBS", DeviceRef::Microphone);
    // Before the launcher, which is for more.
    assert_eq!(apps.rules()[1], obs);

    // A copy of a rule is made only when it is saved.
    apps.menus.take(cx, ("rule", 0_usize), "Duplicate\u{2026}");
    assert_eq!(apps.rules().len(), 4);
    apps.click(cx, "rule-copy");
    apps.click(cx, "rule-save");
    let copy = new.copying();
    assert_eq!(apps.rules().len(), 5);
    assert_eq!(apps.rules()[2], copy);
}

/// What the editor changes is changed elsewhere on the page all the while.
#[gpui_kit::test]
fn an_edited_rule_is_the_same_whatever_else_happens(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rule = |name: &str, device: &str| RoutingRule::playback(name, channel(device));
    let (firefox, zoom) = (rule("Firefox", "browser"), rule("Zoom", "browser"));
    let apps = Apps::open(cx, folder.path(), vec![zoom.clone(), firefox.clone()]);
    apps.stage.sound.play("Firefox");
    let playing = apps.wait_for(cx, "Firefox", |app| app.pinned && app.device.is_some());
    let view = (apps.stage.page).read_with(cx, |page, _| page.apps().clone());
    apps.click(cx, "device-browser");

    // The other one goes and comes back. The one that is edited is no tile meanwhile.
    apps.click(cx, ("rule", 1_usize));
    apps.menus.take(cx, ("rule", 0_usize), "Remove");
    assert!(!apps.stage.shows(cx, "rule"));
    assert_eq!(apps.label(cx, ("rule", 0_usize)), None);
    apps.click(cx, "undo-removal");
    assert_eq!(apps.rules(), [zoom.clone(), firefox.clone()]);
    let label = apps.label(cx, ("rule", 0_usize));
    assert!(label.is_some_and(|label| label.starts_with("Zoom")));
    assert_eq!(apps.label(cx, ("rule", 1_usize)), None);
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
    // A pin puts a rule before both.
    apps.stage.sound.play("Celeste");
    let celeste = apps.wait_for(cx, "Celeste", |app| app.device.is_some());
    view.update(cx, |view, cx| view.set_pinned(&celeste, true, cx));
    assert_eq!(apps.patterns(), ["Celeste", "Zoom", "Firefox"]);
    assert!(apps.label(cx, ("rule", 1_usize)).is_some());
    assert_eq!(apps.label(cx, ("rule", 2_usize)), None);

    // The application is sent somewhere else, which changes the rule. The editor changes something else.
    view.update(cx, |view, cx| view.send_to(&playing, channel("music"), cx));
    assert_eq!(apps.rules()[2].target, channel("music"));
    assert!(apps.stage.shows(cx, "rule-editor"));
    apps.click(cx, "rule-copy");
    apps.click(cx, "rule-save");
    let changed = rule("Firefox", "music").copying();
    assert_eq!(apps.rules()[1..], [zoom.clone(), changed.clone()]);
    assert!(apps.has_focus(cx, ("rule", 2_usize)));

    // A rule that goes takes an editor along in which nothing was changed.
    let set = |rules: Vec<RoutingRule>| {
        let settings = &apps.stage.services().settings;
        settings
            .update(|config: &mut RoutingConfig| config.rules = rules)
            .unwrap();
    };
    apps.click(cx, ("rule", 2_usize));
    set(vec![zoom.clone()]);
    cx.run_until_parked();
    assert!(!apps.stage.shows(cx, "rule-editor"));
    // What was typed is kept, and saved as another rule.
    apps.click(cx, ("rule", 0_usize));
    apps.stage.press(cx, "end");
    apps.stage.act(cx, |window, cx| window.input("*", cx));
    set(Vec::new());
    cx.run_until_parked();
    apps.stage.act(cx, |_, _| {});
    assert_eq!(apps.label(cx, "rule-editor").as_deref(), Some("New rule"));
    apps.click(cx, "rule-save");
    assert_eq!(apps.rules(), [rule("Zoom*", "browser")]);
}

/// A rule that works is not called useless because of what plays at the moment.
#[gpui_kit::test]
fn a_rule_that_waits_for_another_is_not_in_trouble(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules = vec![
        RoutingRule::playback("PEAK", channel("game")),
        RoutingRule::playback("Steam", channel("game")).with_children(),
    ];
    let apps = Apps::open(cx, folder.path(), rules);
    let sound = &apps.stage.sound;
    let steam = sound.start_program("steam", None);
    let game = sound.start_program("PEAK", Some(steam));
    sound.play_from(game, "PEAK");
    let peak = apps.wait_for(cx, "PEAK", |app| app.reason.is_some());
    assert_eq!(peak.reason, Some(Reason::Rule(RuleOwner::User(0))));
    apps.click(cx, "device-game");
    let says = apps.label(cx, ("rule", 1_usize)).unwrap();
    assert!(says.ends_with("Your rule, now PEAK comes first"), "{says}");
    // The same for a default.
    apps.set_defaults(cx, Some(true));
    let says = apps.label(cx, "rule-game.steam").unwrap();
    assert!(!says.contains("Your rule comes first: PEAK"), "{says}");
}

/// Nothing is said to be sorted where the system cannot move anything.
#[gpui_kit::test]
fn default_rules_claim_nothing_where_they_can_do_nothing(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open_with(cx, folder.path(), FakeSound::forbid_moves);
    let turn_on = |config: &mut RoutingConfig| config.default_rules.enabled = Some(true);
    stage.services().settings.update(turn_on).unwrap();
    stage.go_to(cx, "apps");
    cx.simulate_window_resize(stage.window, size(px(1080.0), px(1600.0)));
    stage.wait_for(cx, "default-rules");
    let label = stage.act(cx, |window, _| {
        window.find("default-rules").label().map(str::to_owned)
    });
    let label = label.unwrap();
    assert!(label.contains("they do nothing"), "{label}");
    assert!(!label.contains("by themselves"), "{label}");
}

#[gpui_kit::test]
fn a_name_is_chosen_from_a_list(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let apps = Apps::open(cx, folder.path(), Vec::new());
    apps.stage.sound.play_as("PEAK.exe", "wine64-preloader");
    apps.wait_for(cx, "PEAK.exe", |_| true);
    apps.click(cx, "add-rule");
    apps.click(cx, "rule-names");
    assert!(apps.stage.shows(cx, "choices"));
    apps.stage.act(cx, |window, cx| window.input("pea", cx));
    apps.stage.press(cx, "enter");
    assert!(!apps.stage.shows(cx, "choices"));
    assert!(apps.has_focus(cx, "rule-name"));
    apps.stage.press(cx, "enter");
    assert_eq!(apps.patterns(), ["PEAK"]);
}

#[gpui_kit::test]
fn an_application_says_why_it_is_where_it_is(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules = vec![
        RoutingRule::playback("Alarm", DeviceRef::Default),
        RoutingRule::playback("*tidal*", channel("music")),
        RoutingRule::playback("Tidal", channel("game")),
    ];
    let apps = Apps::open(cx, folder.path(), rules);
    for device in ["device-music", "device-game", "device-default"] {
        apps.click(cx, device);
    }
    for app in ["Tidal", "Alarm", "Celeste"] {
        apps.stage.sound.play(app);
    }
    let tidal = apps.wait_for(cx, "Tidal", |app| app.reason.is_some());
    assert_eq!(tidal.reason, Some(Reason::Rule(RuleOwner::User(1))));
    assert_eq!(tidal.device, Some(channel("music")));
    // Its own rule stands behind another one, so it keeps nothing.
    assert!(!tidal.pinned);
    let alarm = apps.wait_for(cx, "Alarm", |app| app.reason.is_some());
    assert_eq!(alarm.reason, Some(Reason::Rule(RuleOwner::User(0))));
    assert_eq!(apps.wait_for(cx, "Celeste", |_| true).reason, None);
    let says = |cx: &mut TestAppContext, index: usize| apps.label(cx, ("rule", index)).unwrap();
    assert!(says(cx, 1).ends_with("Your rule, plays"), "{}", says(cx, 1));
    let behind = "Another rule comes first: *tidal*";
    assert!(says(cx, 2).ends_with(behind), "{}", says(cx, 2));

    // From the application to its rule.
    apps.click(cx, "device-music");
    assert!(apps.label(cx, ("rule", 1_usize)).is_none());
    let index = apps.streams(cx).iter().position(|app| app.name == "Tidal");
    apps.menus
        .take(cx, ("app", index.unwrap()), "Show its rule");
    assert!(apps.has_focus(cx, ("rule", 1_usize)));

    // A hand goes first.
    let page = apps.stage.page.clone();
    let view = page.read_with(cx, |page, _| page.apps().clone());
    view.update(cx, |view, cx| view.send_to(&tidal, channel("browser"), cx));
    let moved = apps.wait_for(cx, "Tidal", |app| app.reason == Some(Reason::Hand));
    assert_eq!(moved.device, Some(channel("browser")));
    settle(cx, "the rule at rest", |cx| {
        says(cx, 1).ends_with("Your rule")
    });
}

#[gpui_kit::test]
fn streams_at_several_devices_have_a_row_each(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let title = |title: &str, device: &str| {
        RoutingRule::playback(title, channel(device)).with_field(MatchField::Media)
    };
    let rules = vec![
        title("*soundcloud*", "music"),
        title("*youtube*", "browser"),
    ];
    let apps = Apps::open(cx, folder.path(), rules);
    let sound = &apps.stage.sound;
    let song = sound.play("Firefox");
    let video = sound.play("Firefox");
    sound.title(song, "Night Drive | SoundCloud");
    sound.title(video, "News - YouTube");
    let firefox = apps.wait_for(cx, "Firefox", |app| {
        let at = |device: &str| app.parts.iter().any(|p| p.device == Some(channel(device)));
        at("music") && at("browser")
    });
    assert_eq!(firefox.target, "2 devices");
    assert_eq!((firefox.device, firefox.reason), (None, None));
    let reasons: Vec<_> = firefox.parts.iter().map(|part| part.reason).collect();
    assert_eq!(
        reasons,
        [
            Some(Reason::Rule(RuleOwner::User(0))),
            Some(Reason::Rule(RuleOwner::User(1)))
        ]
    );
    let row = |cx: &mut TestAppContext, id: u64| apps.label(cx, ("stream", id));
    assert_eq!(row(cx, song.0).as_deref(), Some("Night Drive | SoundCloud"));

    // One of them alone goes to the other.
    apps.menus.right_click(cx, ("stream", song.0));
    assert_eq!(apps.menus.items(cx).len(), 3);
    apps.stage.press(cx, "escape");
    apps.stage.act(cx, |window, cx| {
        window.within(("stream", song.0)).click("target", cx);
    });
    apps.menus.choose(cx, "Browser");
    let together = apps.wait_for(cx, "Firefox", |app| app.parts.is_empty());
    assert_eq!(together.device, Some(channel("browser")));
    assert!(row(cx, song.0).is_none());
}

#[gpui_kit::test]
fn what_a_launcher_starts_is_kept_in_a_channel(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let apps = Apps::open(cx, folder.path(), Vec::new());
    let sound = &apps.stage.sound;
    let steam = sound.start_program("steam", None);
    let game = sound.start_program("PEAK.exe", Some(steam));
    sound.play_from(game, "PEAK.exe");
    let peak = apps.wait_for(cx, "PEAK.exe", |app| app.launcher.is_some());
    assert_eq!((peak.launcher, peak.reason), (Some("Steam"), None));
    let view = (apps.stage.page).read_with(cx, |page, _| page.apps().clone());
    view.update(cx, |view, cx| view.send_to(&peak, channel("game"), cx));
    apps.wait_for(cx, "PEAK.exe", |app| app.device == Some(channel("game")));
    let item = "Always play what Steam starts here";
    apps.menus.take(cx, ("app", 0_usize), item);
    let rule = RoutingRule::playback("Steam", channel("game")).with_children();
    assert_eq!(apps.rules(), std::slice::from_ref(&rule));
    assert!(apps.has_focus(cx, ("rule", 0_usize)));

    // Another one that it starts goes there by itself.
    let other = sound.start_program("Celeste", Some(steam));
    sound.play_from(other, "Celeste");
    let celeste = apps.wait_for(cx, "Celeste", |app| app.reason.is_some());
    assert_eq!(celeste.reason, Some(Reason::Rule(RuleOwner::User(0))));
    assert_eq!(celeste.device, Some(channel("game")));
}

#[gpui_kit::test]
fn rules_stay_in_sight_without_the_devices(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules = vec![RoutingRule::playback("Spotify", channel("music"))];
    let apps = Apps::open(cx, folder.path(), rules);
    apps.click(cx, "device-music");
    let turn_off = |config: &mut RoutingConfig| config.enabled = false;
    apps.stage.services().settings.update(turn_off).unwrap();
    settle(cx, "the end of the devices", |cx| {
        !apps.stage.shows(cx, "device-game")
    });
    apps.click(cx, ("rule", 0_usize));
    apps.click(cx, "rule-device");
    apps.menus.choose(cx, "Game");
    apps.click(cx, "rule-save");
    let rule = apps.rules().remove(0);
    assert_eq!((rule.target, rule.mode), (channel("game"), RouteMode::Move));
    assert_eq!(rule.direction, Direction::Playback);
    // The device has gone with its last rule, and the keyboard is not lost.
    assert!(!apps.stage.shows(cx, "device-music"));
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
    apps.stage.press(cx, "delete");
    assert!(apps.rules().is_empty());
    apps.click(cx, "undo-removal");
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
}

#[gpui_kit::test]
fn the_page_scrolls_to_the_rule_that_the_keyboard_is_at(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules: Vec<_> = (0..12)
        .map(|n| RoutingRule::playback(format!("Game {n}"), channel("game")))
        .collect();
    let apps = Apps::open(cx, folder.path(), rules);
    // The defaults stand behind them, by name.
    let games = default_rules().filter(|rule| rule.channel == "game");
    let last = games.max_by_key(|rule| rule.title.to_lowercase()).unwrap();
    let last = gpui_kit::SharedString::from(format!("rule-{}", last.id));
    // The second one is a narrow page, with one rule below the other.
    for width in [900.0, 420.0] {
        cx.simulate_window_resize(apps.stage.window, size(px(width), px(360.0)));
        apps.stage.go_to(cx, "apps/device/channel:game");
        apps.stage.press(cx, "down");
        let is_in_sight = |cx: &mut TestAppContext, id: gpui_kit::ElementId| {
            let index = id.clone();
            apps.stage.act(cx, |window, _| {
                let (list, rule) = (window.find("apps-list"), window.find(id));
                let (list, place) = (list.bounds(), rule.bounds());
                assert_eq!(rule.focused(), Some(true), "{width}: {index:?}");
                place.top() >= list.top() - px(1.0) && place.bottom() <= list.bottom() + px(1.0)
            })
        };
        assert!(is_in_sight(cx, ("rule", 0_usize).into()), "{width}");
        apps.stage.press(cx, "end");
        apps.stage.press(cx, "left");
        assert!(is_in_sight(cx, last.clone().into()), "{width}");
        apps.stage.press(cx, "home");
        assert!(is_in_sight(cx, ("rule", 0_usize).into()), "{width}");
    }
}

#[gpui_kit::test]
fn a_route_goes_before_a_rule(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules = vec![RoutingRule::playback("Celeste", channel("game"))];
    let apps = Apps::open(cx, folder.path(), rules);
    apps.stage.sound.play("Celeste");
    apps.wait_for(cx, "Celeste", |app| {
        app.reason == Some(Reason::Rule(RuleOwner::User(0)))
    });
    let source = RouteSource::App {
        app: AppRef {
            name: "Celeste".into(),
            ..AppRef::default()
        },
        title: None,
    };
    let destination = RouteDestination::Output {
        device: RouteDevice::default(),
    };
    let mut route = AudioRoute::new("", source, destination);
    route.keep_audible = false;
    let id = apps.stage.services().routes.save(route).unwrap();
    apps.wait_for(cx, "Celeste", |app| app.reason == Some(Reason::Route));
    apps.stage.services().routes.remove(&id).unwrap();
    apps.wait_for(cx, "Celeste", |app| {
        app.reason == Some(Reason::Rule(RuleOwner::User(0)))
    });
}

impl Apps {
    fn defaults(&self) -> DefaultRules {
        self.stage.config().default_rules
    }

    fn set_defaults(&self, cx: &mut TestAppContext, enabled: Option<bool>) {
        let set = |config: &mut RoutingConfig| config.default_rules.enabled = enabled;
        self.stage.services().settings.update(set).unwrap();
        cx.run_until_parked();
        self.stage.act(cx, |_, _| {});
    }

    /// How many default rules are on.
    fn count(&self) -> usize {
        let known = self.defaults();
        default_rules().filter(|rule| known.is_on(rule)).count()
    }
}

#[gpui_kit::test]
fn the_default_rules_are_offered_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let apps = Apps::open(cx, folder.path(), Vec::new());
    apps.set_defaults(cx, None);
    let sound = &apps.stage.sound;
    let steam = sound.start_program("steam", None);
    sound.play_from(steam, "Steam");
    let own = apps.wait_for(cx, "Steam", |_| true);
    assert_eq!(
        (own.device, own.reason),
        (Some(DeviceRef::Device("test.speakers".into())), None)
    );
    apps.stage.wait_for(cx, "defaults-offer");
    // They are in sight, and off.
    assert!(!apps.stage.shows(cx, "default-rules"));
    apps.click(cx, "device-game");
    let says = |cx: &mut TestAppContext, id: &'static str| apps.label(cx, id).unwrap();
    assert_eq!(
        says(cx, "rule-game.steam"),
        "Steam, and its games. Default, off"
    );

    apps.click(cx, "defaults-on");
    assert_eq!(apps.count(), default_rules().count());
    assert!(!apps.stage.shows(cx, "defaults-offer"));
    assert!(apps.has_focus(cx, "device-game"));
    // What it says itself counts as a game, too.
    let steam = apps.wait_for(cx, "Steam", |app| app.device == Some(channel("game")));
    let by = Some(Reason::Rule(RuleOwner::Default("game.steam")));
    assert_eq!(steam.reason, by);
    settle(cx, "the rule at work", |cx| {
        says(cx, "rule-game.steam").ends_with("Default, plays")
    });

    // The answer "no" is kept as well, and there is a switch for another one.
    apps.set_defaults(cx, None);
    apps.click(cx, "defaults-later");
    assert_eq!(apps.defaults().enabled, Some(false));
    assert!(!apps.stage.shows(cx, "defaults-offer"));
    assert_eq!(apps.count(), 0);
    apps.stage.act(cx, |window, cx| {
        window.within("default-rules").click("default-rules-on", cx);
    });
    assert_eq!(apps.count(), default_rules().count());

    // Without devices they could do nothing, so nobody asks.
    apps.set_defaults(cx, None);
    assert!(apps.stage.shows(cx, "defaults-offer"));
    let turn_off = |config: &mut RoutingConfig| config.enabled = false;
    apps.stage.services().settings.update(turn_off).unwrap();
    settle(cx, "the end of the offer", |cx| {
        !apps.stage.shows(cx, "defaults-offer")
    });
}

#[gpui_kit::test]
fn default_rules_are_changed_like_others(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let apps = Apps::open(cx, folder.path(), Vec::new());
    apps.set_defaults(cx, Some(true));
    let all = apps.count();
    let press = |cx: &mut TestAppContext, keys: &[&str]| {
        for key in keys {
            apps.stage.press(cx, key);
        }
    };
    apps.click(cx, "device-music");
    let spotify = "rule-music.spotify";
    apps.click(cx, spotify);
    assert!(apps.has_focus(cx, "rule-name"));
    // Nothing is changed, so it stays what it is.
    press(cx, &["enter"]);
    assert_eq!(
        apps.defaults(),
        DefaultRules {
            enabled: Some(true),
            ..DefaultRules::default()
        }
    );
    assert!(apps.rules().is_empty() && apps.has_focus(cx, spotify));

    // Off and on again. It is not removed.
    for keys in [["space", "space"], ["delete", "space"]] {
        press(cx, &keys[..1]);
        assert!(apps.defaults().off.contains("music.spotify") && apps.count() == all - 1);
        assert!(apps.label(cx, spotify).unwrap().ends_with("Default, off"));
        assert!(apps.has_focus(cx, spotify));
        press(cx, &["delete"]);
        press(cx, &keys[1..]);
        assert_eq!(apps.count(), all);
    }

    // Another device, and back.
    let items = ["Turn off", "Edit\u{2026}", "Move to", "Duplicate\u{2026}"];
    apps.menus.check_keys(cx, &items);
    press(cx, &["shift-f10", "down", "down", "down", "right"]);
    apps.menus.choose(cx, "Game");
    let moved = || apps.defaults().moved.get("music.spotify").cloned();
    assert_eq!(moved(), Some(channel("game")));
    assert!(apps.has_focus(cx, spotify));
    apps.menus.take(cx, spotify, "Reset to default");
    assert_eq!(moved(), None);
    assert!(apps.has_focus(cx, spotify));
    press(cx, &["enter"]);
    apps.click(cx, "rule-device");
    apps.menus.choose(cx, "Browser");
    apps.click(cx, "rule-save");
    assert_eq!(moved(), Some(channel("browser")));
    assert!(apps.rules().is_empty());

    // Another name makes it a rule of the user's.
    press(cx, &["enter", "end"]);
    apps.stage.act(cx, |window, cx| window.input("*", cx));
    press(cx, &["enter"]);
    assert_eq!(
        apps.rules(),
        [RoutingRule::playback("Spotify*", channel("browser"))]
    );
    assert!(apps.has_focus(cx, ("rule", 0_usize)));
    assert!(apps.defaults().off.contains("music.spotify"));

    // Those of one device, by its menu.
    let off = "Turn off its default rules";
    apps.menus.take(cx, "device-game", off);
    let games = default_rules()
        .filter(|rule| rule.channel == "game")
        .count();
    assert_eq!(apps.count(), all - 1 - games);
    // When all are off, only what was switched on is.
    apps.set_defaults(cx, Some(false));
    apps.menus
        .take(cx, "device-game", "Turn on its default rules");
    assert_eq!(apps.count(), games);
    apps.menus.take(cx, "default-rules", "Turn on each of them");
    assert_eq!(apps.count(), all);
}

#[gpui_kit::test]
fn a_rule_of_the_user_goes_before_a_default(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let rules = vec![
        RoutingRule::playback("Spotify", channel("game")),
        RoutingRule::playback("*", channel("system")),
    ];
    let apps = Apps::open(cx, folder.path(), rules);
    apps.set_defaults(cx, Some(true));
    for app in ["Spotify", "Brave", "Alarm"] {
        apps.stage.sound.play(app);
    }
    let at = |cx: &mut TestAppContext, name: &str, device: &str| {
        let app = apps.wait_for(cx, name, |app| app.device == Some(channel(device)));
        app.reason
    };
    let own = |index| Some(Reason::Rule(RuleOwner::User(index)));
    assert_eq!(at(cx, "Spotify", "game"), own(0));
    let brave = Some(Reason::Rule(RuleOwner::Default("browser.brave")));
    assert_eq!(at(cx, "Brave", "browser"), brave);
    assert_eq!(at(cx, "Alarm", "system"), own(1));
    apps.click(cx, "device-music");
    let says = |cx: &mut TestAppContext, id: &'static str| apps.label(cx, id).unwrap();
    let behind = "Your rule comes first: Spotify";
    assert!(says(cx, "rule-music.spotify").ends_with(behind));

    // From an application to the default that has put it there.
    let index = apps.streams(cx).iter().position(|app| app.name == "Brave");
    let app = ("app", index.unwrap());
    apps.menus.take(cx, app, "Show its rule");
    assert!(apps.has_focus(cx, "rule-browser.brave"));
    // The default of the system has to be chosen by hand then.
    apps.stage
        .act(cx, |window, cx| window.within(app).click("target", cx));
    apps.menus.choose(cx, "System default");
    let moved = apps.wait_for(cx, "Brave", |app| app.reason == Some(Reason::Hand));
    assert_eq!(
        moved.device,
        Some(DeviceRef::Device("test.speakers".into()))
    );
}

/// Somebody new has the default rules, and somebody who had a mixer is asked.
#[gpui_kit::test]
fn only_a_new_installation_starts_with_the_default_rules(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let first = Stage::open(cx, folder.path());
    let enabled = |stage: &Stage| stage.config().default_rules.enabled;
    settle(cx, "the first start", |_| enabled(&first).is_some());
    assert_eq!(enabled(&first), Some(true));

    let folder = tempfile::tempdir().unwrap();
    let paths = deck_core::paths::Paths::with_root(folder.path());
    let mixer = deck_audio::MixerConfig::file(&paths);
    std::fs::create_dir_all(mixer.parent().unwrap()).unwrap();
    std::fs::write(
        &mixer,
        serde_json::to_string(&deck_audio::MixerConfig::default()).unwrap(),
    )
    .unwrap();
    let old = Stage::open(cx, folder.path());
    settle(cx, "the mixer", |_| old.services().audio.mixer().is_ok());
    assert_eq!(enabled(&old), None);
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

/// Windows: devices come from cables only. One that the program does not know is marked by its two ends.
#[gpui_kit::test]
fn a_pair_is_marked_as_a_cable_and_used(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open_with(cx, folder.path(), |sound| {
        sound.forbid_devices();
        let play = sound.plug_in_output("play", "Play");
        sound.set_format(play, AudioFormat::new(44_100, 2));
        sound.plug_in_microphone("record", "Record");
    });
    let alone = |config: &mut RoutingConfig| {
        config.default_rules.enabled = Some(false);
        config.channels.clear();
    };
    stage.services().settings.update(alone).unwrap();
    stage.go_to(cx, "apps");
    cx.simulate_window_resize(stage.window, size(px(1080.0), px(2400.0)));
    stage.wait_for(cx, "missing-cables");
    let menus = Menus(stage.window);
    let click = |cx: &mut TestAppContext, id: &'static str| {
        stage.act(cx, |window, cx| window.click(id, cx));
    };
    // Nothing is marked before both ends are chosen.
    click(cx, "mark-cable");
    click(cx, "cable-output");
    menus.choose(cx, "Play");
    click(cx, "mark-cable");
    assert_eq!(stage.config().marked_cables, []);
    click(cx, "cable-input");
    menus.choose(cx, "Record");
    click(cx, "mark-cable");
    let pair = CablePair {
        output: "Play".into(),
        input: "Record".into(),
    };
    assert_eq!(stage.config().marked_cables, std::slice::from_ref(&pair));
    let microphone = |direction| {
        let node = (stage.services().routing).resolve(&DeviceRef::Microphone, direction);
        node.map(|node| node.name)
    };
    settle(cx, "the microphone", |_| {
        microphone(Direction::Playback).as_deref() == Some("play")
            && microphone(Direction::Recording).as_deref() == Some("record")
    });

    // One is there and two are needed.
    assert!(stage.shows(cx, "missing-cables"));
    // Before it stands one in the settings that is gone, which is shown below it.
    let gone = CablePair {
        output: "Gone Out".into(),
        input: "Gone In".into(),
    };
    let add = |config: &mut RoutingConfig| config.marked_cables.insert(0, gone);
    stage.services().settings.update(add).unwrap();
    let entry = ("marked-cable-entry", 1_usize);
    settle(cx, "both pairs", |cx| {
        stage.act(cx, |window, _| window.try_find(entry).is_some())
    });
    // What is above it changes with the devices, and it moves until that is over.
    let mut last = (None, Instant::now());
    settle(cx, "a list that stands still", |cx| {
        let place = stage.act(cx, |window, _| window.find(entry).bounds());
        if last.0 != Some(place) {
            last = (Some(place), Instant::now());
        }
        last.1.elapsed() > Duration::from_millis(500)
    });
    let entries = [("marked-cable-entry", 0_usize), entry];
    for entry in entries {
        menus.check(cx, entry, &["Remove mark"]);
    }
    menus.take(cx, entries[0], "Remove mark");
    assert_eq!(stage.config().marked_cables, [pair]);
    // The other one with the keyboard alone, which gets to the button at its end.
    let is_reached = (0..200).any(|_| {
        stage.press(cx, "tab");
        stage.press(cx, "shift-f10");
        let items = menus.items(cx);
        if !items.is_empty() {
            stage.press(cx, "escape");
        }
        items == ["Remove mark"]
    });
    assert!(is_reached);
    menus.check_keys(cx, &["Remove mark"]);
    for key in ["shift-f10", "down", "enter"] {
        stage.press(cx, key);
    }
    assert_eq!(stage.config().marked_cables, []);
    settle(cx, "the end of the microphone", |_| {
        microphone(Direction::Playback).is_none()
    });
}

/// VoiceMeeter carries sound only as it is set up, so the user says that it is a cable.
#[gpui_kit::test]
fn voicemeeter_is_used_after_the_user_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (output, input) = (
        "Voicemeeter Input (VB-Audio Voicemeeter VAIO)",
        "Voicemeeter Output (VB-Audio Voicemeeter VAIO)",
    );
    let stage = Stage::open_with(cx, folder.path(), |sound| {
        sound.forbid_devices();
        sound.plug_in_output("vm-in", output);
        sound.plug_in_microphone("vm-out", input);
    });
    let alone = |config: &mut RoutingConfig| {
        config.default_rules.enabled = Some(false);
        config.channels.clear();
    };
    stage.services().settings.update(alone).unwrap();
    stage.go_to(cx, "apps");
    cx.simulate_window_resize(stage.window, size(px(1080.0), px(2400.0)));
    let entry = ("offered-cable-entry", 0_usize);
    let shows =
        |cx: &mut TestAppContext| stage.act(cx, |window, _| window.try_find(entry).is_some());
    settle(cx, "the offer", shows);
    let microphone = || {
        let routing = &stage.services().routing;
        let node = routing.resolve(&DeviceRef::Microphone, Direction::Playback);
        node.map(|node| node.name)
    };
    assert_eq!(microphone(), None);
    Menus(stage.window).take(cx, entry, "Use as a cable");
    let pair = CablePair {
        output: output.into(),
        input: input.into(),
    };
    assert_eq!(stage.config().marked_cables, [pair]);
    settle(cx, "the microphone", |_| {
        microphone().as_deref() == Some("vm-in")
    });
    settle(cx, "the end of the offer", |cx| !shows(cx));
}

/// Where the system creates the devices, nobody needs to know of cables.
#[gpui_kit::test]
fn cables_are_not_shown_where_they_are_not_needed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let apps = Apps::open(cx, folder.path(), Vec::new());
    assert!(!apps.stage.shows(cx, "missing-cables"));
    assert!(!apps.stage.shows(cx, "mark-cable"));
}
