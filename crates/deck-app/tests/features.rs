//! What pages build on: the seams for them, and the stand-ins for devices.

use deck_capture::{NotShared, PickTarget, SourceSpec};
use deck_core::color::Rgb;
use deck_core::flume::Receiver;
use deck_core::keys::Key;
use deck_core::media::{SourceId, SourceInfo};
use deck_core::shortcut::Shortcut;
use deck_input::SimulatedEvent;
use deck_macros::{Action, Macro};
use deck_recorder::Scene;
use deck_routing::Direction;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, IntoElement, Render, TestAppContext,
    Window, div,
};
use rizzy_deck::pages::ai::AiPage;
use rizzy_deck::pages::app_router::AppRouterPage;
use rizzy_deck::pages::clipboard::ClipboardPage;
use rizzy_deck::pages::extensions::ExtensionsPage;
use rizzy_deck::pages::macros::MacrosPage;
use rizzy_deck::pages::recorder::RecorderPage;
use rizzy_deck::pages::shortcuts::ShortcutsPage;
use rizzy_deck::pages::{Page, PageEntry};
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::headless::{Answer, FakeSound, Headless, settle};
use rizzy_deck::services::{
    Backends, BindingId, CameraError, CameraScene, CameraSettings, MediaError, Request,
    ServiceError, ServiceId, VideoSource,
};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::ui::{ShortcutField, ShortcutFieldEvent};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn keys(text: &str) -> Shortcut {
    text.parse().unwrap()
}

#[track_caller]
fn soon(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn next<T>(items: &Receiver<T>) -> T {
    items.recv_timeout(Duration::from_secs(20)).unwrap()
}

// The stand-ins.

#[test]
fn tests_never_write_into_the_users_folders() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let recorder: deck_recorder::RecorderSettings = app.services.settings.get();
    assert_eq!(recorder.output_folder(), folder.path().join("recordings"));
}

#[test]
fn screens_windows_and_cameras_show_a_pattern() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let media = &app.services.media;
    soon("the list", || {
        let sources = media.sources();
        let has = |id: &str| sources.iter().any(|source| source.info.id.as_str() == id);
        has("display:test") && has("window:test") && has("camera:test")
    });
    let window = media.open_video(&"window:test".into()).unwrap();
    let frame = next(window.items());
    assert_eq!((frame.width(), frame.height()), (320, 240));
    drop(window);

    let picked = SourceId::from("display:gone");
    assert!(matches!(
        media.open_video(&picked).map(drop),
        Err(MediaError::NotFound(_))
    ));
    let picker = rizzy_deck::services::Media::new_picker_id(PickTarget::Any);
    // Nobody has asked for it, so the desktop does not either.
    assert_eq!(
        media.open_video(&picker).map(drop),
        Err(MediaError::NotChosen)
    );
    app.screens.answer(Answer::Cancel);
    let shown = deck_recorder::SourceSpec::Display { id: picker.clone() };
    media.ask(&shown);
    let declined = MediaError::NotShared(NotShared::Declined);
    assert_eq!(media.open_video(&picker).map(drop), Err(declined.clone()));
    app.screens.answer(Answer::Choose);
    assert_eq!(media.open_video(&picker).map(drop), Err(declined));
    assert_eq!(app.screens.asks(), 1);
    soon("the end of the question", || !media.is_asking(&shown));
    media.ask(&shown);
    next(media.open_video(&picker).unwrap().items());
    assert_eq!(app.screens.asks(), 2);
    media.forget_choice(&picker).unwrap();
    assert_eq!(app.screens.forgotten(), [picker.as_str()]);
    assert!(matches!(
        app.screens.opened().last(),
        Some(SourceSpec::Picker { .. })
    ));
}

#[test]
fn the_virtual_camera_is_off_until_the_service_runs_and_then_a_pretended_one() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let off = ServiceError::Off(ServiceId::VirtualCamera);
    assert!(matches!(
        app.services.camera.start(),
        Err(CameraError::Service(error)) if error == off
    ));
    assert!(app.services.camera.backends().is_empty());

    let backends = app.backends();
    app.run(backends).unwrap();
    let camera = &app.services.camera;
    assert_eq!(camera.backends().len(), 1);
    app.camera.refuse(Some("the module is not loaded"));
    let refused = camera.start().unwrap_err().to_string();
    assert!(refused.contains("not loaded"), "{refused}");
    assert!(!camera.is_on());
    app.camera.refuse(None);

    // The picture of the recorder.
    camera.start().unwrap();
    soon("a picture", || app.camera.frames() > 0);
    let pattern = VideoSource::Capture(SourceSpec::TestPattern {
        size: deck_capture::Size::new(64, 32),
    });
    let pattern = app.services.media.open_video_source(pattern).unwrap();
    let (frames, _, open) = pattern.into_parts();
    camera.start_with(frames).unwrap();
    soon("the other picture", || {
        let frame = app.camera.last_frame();
        frame.is_some_and(|frame| (frame.width(), frame.height()) == (64, 32))
    });
    // The camera that shows this picture is not to be in it, whatever name its device goes by.
    let link = folder.path().join("camera-link");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/dev/null", &link).unwrap();
    let source = |id: &str| {
        let spec = SourceSpec::Camera { id: id.into() };
        deck_capture::CaptureSource {
            info: SourceInfo::new(id, spec.kind(), "Rizzy Deck Camera"),
            spec,
            size: None,
            formats: Vec::new(),
        }
    };
    let ids = ["/dev/null", link.to_str().unwrap(), "/dev/zero"];
    app.screens.list(ids.map(source).into(), Vec::new());
    let media = &app.services.media;
    media.refresh();
    let is_listed = |id: &str| {
        let sources = media.sources();
        sources
            .iter()
            .any(|source| source.info.id.as_str().contains(id))
    };
    soon("the other camera", || is_listed("/dev/zero"));
    if cfg!(unix) {
        assert!(!is_listed("/dev/null") && !is_listed("camera-link"));
        let own = VideoSource::Capture(SourceSpec::Camera {
            id: "/dev/null".into(),
        });
        let opened = media.open_video_source(own).map(drop);
        assert_eq!(opened, Err(MediaError::OwnCamera));
    }
    app.camera.watch(2);
    assert_eq!(camera.status().unwrap().consumers, Some(2));

    app.camera.fail("unplugged");
    soon("the end", || !camera.is_on());
    assert!(!app.camera.is_open());
    // It shows nothing any more.
    assert!(is_listed("/dev/null"));
    let found = app.services.diagnostics.of(ServiceId::VirtualCamera);
    assert!(found[0].problem.contains("unplugged"));

    drop(open);
    camera.start().unwrap();
    app.services.shutdown();
    assert!(!app.camera.is_open());
    assert!(matches!(
        camera.start(),
        Err(CameraError::Service(ServiceError::Stopped(_)))
    ));
}

#[test]
fn a_virtual_camera_that_is_on_follows_its_settings() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let (camera, settings) = (&app.services.camera, &app.services.settings);
    let width = |width: u32| {
        settings
            .update::<CameraSettings>(|settings| settings.width = width)
            .unwrap();
    };
    camera.start().unwrap();
    // Typed in steps, of which only the last counts.
    for step in [1, 12, 128, 1280] {
        width(step.max(16));
    }
    soon("the new width", || {
        app.camera
            .config()
            .is_some_and(|config| config.width == 1280)
    });
    assert!(camera.is_on());
    // Nothing about the picture: it goes on as it is.
    soon("a picture", || app.camera.frames() > 0);
    let frames = app.camera.frames();
    settings
        .update::<CameraSettings>(|settings| settings.start_on_launch = true)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert!(app.camera.frames() >= frames);
    // One that is off stays off.
    camera.stop();
    width(640);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert!(!camera.is_on() && !app.camera.is_open());
}

#[test]
fn the_virtual_camera_can_show_a_scene_of_its_own() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let camera = &app.services.camera;
    let recorder = app.services.recorder.handle().unwrap();
    let mut scenes = recorder.scenes();
    let mut add = |name: &str, color: [u8; 3]| {
        let mut scene = Scene::new(name);
        let [red, green, blue] = color;
        scene.background = Rgb::new(red, green, blue);
        scenes.scenes.push(scene.clone());
        scene.id
    };
    let (red, blue) = (add("Red", [255, 0, 0]), add("Blue", [0, 0, 255]));
    scenes.active = red.clone();
    recorder.set_scenes(scenes.clone()).unwrap();

    // Blue, green and red of a pixel in the middle.
    let shows = |wanted: [bool; 3]| {
        app.camera.last_frame().is_some_and(|frame| {
            let middle = frame.data().len() / 8 * 4;
            let pixel = &frame.data()[middle..middle + 3];
            pixel.iter().map(|value| *value > 128).eq(wanted)
        })
    };
    let (is_red, is_blue) = ([false, false, true], [true, false, false]);
    assert_eq!(camera.scene(), CameraScene::Active);
    camera.start().unwrap();
    soon("the scene that is on", || shows(is_red));
    let config = app.camera.config();
    camera.set_scene(Some(&blue)).unwrap();
    assert_eq!(camera.scene(), CameraScene::Own(blue.clone()));
    soon("the other scene", || shows(is_blue));
    // Whatever is on in the recorder.
    assert_eq!(recorder.scenes().active, red);

    // One that is gone is not a black picture.
    scenes.scenes.retain(|scene| scene.id != blue);
    recorder.set_scenes(scenes).unwrap();
    soon("the scene that is left", || shows(is_red));
    assert_eq!(camera.scene(), CameraScene::Missing(blue.clone()));
    camera.set_scene(None).unwrap();
    assert_eq!(camera.scene(), CameraScene::Active);
    assert!(camera.is_on() && app.camera.config() == config);
}

#[test]
fn macros_stay_inside_the_test() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let mut desk = Macro::new("Desk");
    desk.press = vec![
        Action::OpenUrl {
            url: "https://example.com/".into(),
        },
        Action::RunProgram {
            program: "rm".into(),
            args: vec!["everything".into()],
            wait: true,
        },
        Action::SetClipboard {
            text: "copied".into(),
        },
    ];
    let id = desk.id.clone();
    app.services.macros.save(desk).unwrap();
    app.services
        .macros
        .engine()
        .unwrap()
        .run(id.as_str())
        .unwrap();
    soon("the macro", || app.copied.list() == ["copied"]);
    assert_eq!(app.opened.list(), ["https://example.com/", "rm everything"]);
}

#[test]
fn changes_of_the_audio_graph_are_announced() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let routing = app.services.routing.clone();
    // Works before the service runs, and hears of the first graph.
    let changes = routing.subscribe_graph();
    assert!(changes.is_empty());
    let sound = FakeSound::default();
    let system = sound.clone();
    let backends = Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    next(&changes);
    let has_player = || {
        let graph = routing.graph().unwrap();
        graph
            .nodes
            .values()
            .any(|node| node.stream_direction() == Some(Direction::Playback))
    };
    assert!(!has_player());
    let player = sound.play("Spotify");
    while !has_player() {
        next(&changes);
    }
    sound.stop(player);
    while has_player() {
        next(&changes);
    }
}

// Pages.

#[gpui_kit::test]
fn a_page_opens_over_running_services(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let (_page, window) = app.open_page::<ShortcutsPage>(cx);
    let (_, again) = app.open_page::<ShortcutsPage>(cx);
    assert_eq!(window, again);
}

type Calls = Rc<RefCell<Vec<(&'static str, bool)>>>;

struct Seen(Calls);

impl gpui_kit::Global for Seen {}

/// A page that writes down when it is seen.
struct Probe<const FIRST: bool>;

impl<const FIRST: bool> Page for Probe<FIRST> {
    const ID: &'static str = if FIRST { "first" } else { "second" };
    const TITLE: &'static str = Self::ID;
    const ICON: &'static str = "search";

    fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        let calls = cx.global::<Seen>().0.clone();
        calls.borrow_mut().push((Self::ID, visible));
    }
}

impl<const FIRST: bool> Render for Probe<FIRST> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[gpui_kit::test]
fn a_page_hears_when_it_is_seen(cx: &mut TestAppContext) {
    static FIRST: PageEntry = PageEntry::of::<Probe<true>>();
    static SECOND: PageEntry = PageEntry::of::<Probe<false>>();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::prepare(folder.path()).unwrap();
    app.install(cx);
    let calls = Calls::default();
    cx.update(|cx| cx.set_global(Seen(calls.clone())));
    let mut main = None;
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(1000.0), gpui_kit::px(700.0)),
        |window, cx| {
            let view = cx.new(|cx| MainWindow::new(&FIRST, window, cx));
            main = Some(view.clone());
            Root::new(view, window, cx)
        },
    );
    let main = main.unwrap();
    let mut open = |page: &'static PageEntry| {
        window
            .update(cx, |_, window, cx| {
                main.update(cx, |main, cx| main.open(page, window, cx));
            })
            .unwrap();
        std::mem::take(&mut *calls.borrow_mut())
    };
    // The window opened with it, and opening it again changes nothing.
    assert_eq!(open(&FIRST), [("first", true)]);
    assert_eq!(open(&SECOND), [("first", false), ("second", true)]);
    assert_eq!(open(&FIRST), [("second", false), ("first", true)]);
}

// Shortcuts.

type Heard = Rc<RefCell<Vec<ShortcutFieldEvent>>>;

fn open_field(
    cx: &mut TestAppContext,
    own: BindingId,
) -> (Entity<ShortcutField>, AnyWindowHandle, Heard) {
    let mut field = None;
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(400.0), gpui_kit::px(200.0)),
        |window, cx| {
            let view = cx.new(|cx| ShortcutField::new("Talk", None, window, cx).belonging_to(own));
            field = Some(view.clone());
            Root::new(view, window, cx)
        },
    );
    let field = field.unwrap();
    let heard = Heard::default();
    let sink = heard.clone();
    cx.update(|cx| {
        cx.subscribe(&field, move |_, event, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });
    (field, window.into(), heard)
}

fn act(cx: &mut TestAppContext, window: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_shortcut_field_records_in_the_whole_system(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let owner = app.services.shortcuts.owner("test");
    owner.register("talk", keys("F13"), "Push to talk").unwrap();
    owner.register("other", keys("F14"), "Other").unwrap();
    let own = BindingId::Owned {
        owner: "test".into(),
        id: "talk".into(),
    };
    let (field, window, heard) = open_field(cx, own);
    act(cx, window, |window, cx| window.click("record", cx));
    assert!(field.read_with(cx, |field, _| field.is_recording()));

    // The keys of another binding are refused, and the recording goes on.
    settle(cx, "the recording", |_| {
        app.keys.finish_capture(Ok(keys("F14")))
    });
    settle(cx, "the refusal", |cx| {
        field.read_with(cx, |field, _| field.error().is_some())
    });
    assert!(matches!(
        &heard.borrow_mut().pop(),
        Some(ShortcutFieldEvent::Taken { shortcut, by })
            if *shortcut == keys("F14") && by.title == "Other"
    ));
    // Its own are not: they are free to take.
    settle(cx, "the second recording", |_| {
        app.keys.finish_capture(Ok(keys("F13")))
    });
    settle(cx, "the shortcut", |cx| {
        field.read_with(cx, |field, _| field.value() == Some(keys("F13")))
    });
    assert_eq!(
        *heard.borrow(),
        [ShortcutFieldEvent::Changed(Some(keys("F13")))]
    );
    field.read_with(cx, |field, _| {
        assert!(!field.is_recording());
        assert_eq!(field.error(), None);
    });
    act(cx, window, |window, cx| window.click("clear", cx));
    assert_eq!(
        heard.borrow().last(),
        Some(&ShortcutFieldEvent::Changed(None))
    );
}

// The palette.

fn palette(cx: &mut TestAppContext) -> Option<(Entity<PaletteView>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<PaletteView>().ok()?, window))
    })
}

#[gpui_kit::test]
fn a_macro_types_after_the_palette_is_gone(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let mut hello = Macro::new("Hello World");
    hello.press = vec![Action::KeyTap {
        key: Key::H,
        modifiers: Default::default(),
        hold_ms: None,
    }];
    app.services.macros.save(hello).unwrap();
    soon("the command", || {
        let commands = app.services.commands.list();
        commands
            .iter()
            .any(|command| command.title == "Run Hello World")
    });
    app.services.request(Request::ShowPalette);
    settle(cx, "the palette", |cx| palette(cx).is_some());
    let (view, window) = palette(cx).unwrap();
    act(cx, window, |window, cx| {
        view.update(cx, |view, cx| view.set_query("run hello world", window, cx));
    });
    settle(cx, "the row", |cx| {
        view.read_with(cx, |view, _| {
            view.selected_row()
                .is_some_and(|row| row.title == "Run Hello World")
        })
    });
    act(cx, window, |window, cx| window.press("enter", cx));

    // The palette is gone, but the window behind it has not got the keyboard back yet.
    assert!(palette(cx).is_none());
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(app.typed.events(), []);

    cx.executor().advance_clock(Duration::from_millis(100));
    settle(cx, "the macro", |_| {
        app.typed
            .events()
            .contains(&SimulatedEvent::Key(Key::H, false))
    });
}

// What every page has in common.

/// Opens a page, looks at it once `ready` is there, and hands the window to `check`.
fn on_page<P: Page, R>(
    app: &mut Headless,
    ready: &'static str,
    cx: &mut TestAppContext,
    check: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let (_, window) = app.open_page::<P>(cx);
    settle(cx, ready, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(ready).is_some()
        })
        .unwrap()
    });
    cx.update_window(window, |_, window, cx| check(window, cx))
        .unwrap()
}

#[gpui_kit::test]
fn every_page_that_cannot_work_offers_to_restart(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = Backends {
        recorder: false,
        macros: None,
        ai: None,
        extensions: None,
        ..app.backends()
    };
    app.run(backends).unwrap();
    app.install(cx);
    let requests = app.requests.clone();
    let restart = |window: &mut Window, cx: &mut App| {
        window.click("restart", cx);
        // Before the application itself takes it.
        assert!((requests.try_iter()).any(|request| matches!(request, Request::Restart)));
    };
    on_page::<RecorderPage, _>(&mut app, "unavailable", cx, restart);
    on_page::<MacrosPage, _>(&mut app, "unavailable", cx, restart);
    on_page::<ExtensionsPage, _>(&mut app, "unavailable", cx, restart);
    on_page::<AiPage, _>(&mut app, "unavailable", cx, |window, cx| {
        window.find("open-settings-file");
        restart(window, cx);
    });
}

#[gpui_kit::test]
fn the_views_of_a_page_are_always_at_the_same_place(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let at =
        |id: &'static str| move |window: &mut Window, _: &mut App| window.find(id).bounds().origin;
    let id = "app-router-view";
    let router = on_page::<AppRouterPage, _>(&mut app, id, cx, at(id));
    let id = "clipboard-views";
    let clipboard = on_page::<ClipboardPage, _>(&mut app, id, cx, at(id));
    assert_eq!(router, clipboard);
}
